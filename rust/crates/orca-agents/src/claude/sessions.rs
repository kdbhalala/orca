//! Session lifetime follows the daemon, independently of client connections.
use super::{Error, Launch, Log, Session, Translated, Translator};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Bounds the memory of replay buffers; ended sessions make room first.
const MAX_SESSIONS: usize = 32;

enum Slot {
    /// Holds the id while a CLI starts or stops, so that no second writer can start.
    Busy,
    Open(Session),
}

struct Entry {
    slot: Slot,
    log: Arc<Log>,
    cwd: PathBuf,
}

#[derive(Default)]
struct State {
    entries: HashMap<Uuid, Entry>,
    closing: bool,
}

pub struct Listed {
    pub id: Uuid,
    pub cwd: PathBuf,
    pub log: Arc<Log>,
}

/// Sees each session's events before the replay log does. It must not block.
pub type Tap = Arc<dyn Fn(Uuid, &[Translated]) + Send + Sync>;

#[derive(Clone, Default)]
pub struct Sessions {
    state: Arc<Mutex<State>>,
    tap: Arc<OnceLock<Tap>>,
}

impl Sessions {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_tap(&self, tap: Tap) {
        let _ = self.tap.set(tap);
    }

    /// `daemon` is the orcad executable that supervises the CLI.
    pub async fn start(&self, launch: Launch, daemon: PathBuf) -> Result<Uuid, Error> {
        let id = launch.id;
        let log = self.reserve(&launch)?;
        let this = self.clone();
        let tap = self.tap.clone();
        // A caller that goes away must not leave the id reserved.
        tokio::spawn(async move {
            let (tx, mut rx) = mpsc::channel(32);
            tokio::spawn(async move {
                let mut translator = Translator::default();
                while let Some(event) = rx.recv().await {
                    let events = translator.translate(event);
                    if let Some(tap) = tap.get() {
                        tap(id, &events);
                    }
                    log.push(events);
                }
            });
            let session = match Session::start_into(launch, daemon, tx).await {
                Ok(session) => session,
                Err(e) => {
                    this.state().entries.remove(&id);
                    return Err(e);
                }
            };
            {
                let mut state = this.state();
                if !state.closing
                    && let Some(entry) = state.entries.get_mut(&id)
                {
                    entry.slot = Slot::Open(session);
                    return Ok(id);
                }
            }
            session.close().await?;
            Err(Error::Rejected)
        })
        .await
        .map_err(|_| Error::Startup)?
    }

    fn reserve(&self, launch: &Launch) -> Result<Arc<Log>, Error> {
        let mut state = self.state();
        let first = match state.entries.get(&launch.id) {
            Some(Entry {
                slot: Slot::Open(s),
                log,
                ..
            }) if s.is_closed() => log.next(),
            Some(_) => return Err(Error::Rejected),
            None => 1,
        };
        if state.closing {
            return Err(Error::Rejected);
        }
        if state.entries.len() >= MAX_SESSIONS && first == 1 {
            let ended = state
                .entries
                .iter()
                .find(|(_, e)| matches!(&e.slot, Slot::Open(s) if s.is_closed()))
                .map(|(id, _)| *id)
                .ok_or(Error::Rejected)?;
            state.entries.remove(&ended);
        }
        let log = Arc::new(Log::new(first));
        state.entries.insert(
            launch.id,
            Entry {
                slot: Slot::Busy,
                log: log.clone(),
                cwd: launch.cwd.clone(),
            },
        );
        Ok(log)
    }

    pub fn get(&self, id: Uuid) -> Result<Session, Error> {
        match self.state().entries.get(&id) {
            Some(Entry {
                slot: Slot::Open(s),
                ..
            }) => Ok(s.clone()),
            _ => Err(Error::Expired),
        }
    }

    pub fn log(&self, id: Uuid) -> Result<Arc<Log>, Error> {
        self.state()
            .entries
            .get(&id)
            .map(|e| e.log.clone())
            .ok_or(Error::Expired)
    }

    pub fn list(&self) -> Vec<Listed> {
        self.state()
            .entries
            .iter()
            .map(|(id, e)| Listed {
                id: *id,
                cwd: e.cwd.clone(),
                log: e.log.clone(),
            })
            .collect()
    }

    pub async fn close(&self, id: Uuid) -> Result<(), Error> {
        let session = {
            let mut state = self.state();
            let entry = state.entries.get_mut(&id).ok_or(Error::Expired)?;
            match std::mem::replace(&mut entry.slot, Slot::Busy) {
                Slot::Open(s) => s,
                Slot::Busy => return Err(Error::Expired),
            }
        };
        let result = session.close().await;
        self.state().entries.remove(&id);
        match result {
            // It had already ended.
            Err(Error::Closed) => Ok(()),
            other => other,
        }
    }

    pub async fn shutdown(&self) -> Result<(), Error> {
        let entries = {
            let mut state = self.state();
            state.closing = true;
            std::mem::take(&mut state.entries)
        };
        let mut stops = tokio::task::JoinSet::new();
        for entry in entries.into_values() {
            if let Slot::Open(session) = entry.slot {
                stops.spawn(async move { session.close().await });
            }
        }
        let mut result = Ok(());
        while let Some(outcome) = stops.join_next().await {
            if !matches!(outcome, Ok(Ok(()) | Err(Error::Closed))) {
                result = Err(Error::Shutdown)
            }
        }
        result
    }
}
