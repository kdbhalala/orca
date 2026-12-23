//! Session lifetime follows the daemon, independently of client connections.
use super::{Error, Event, Launch, Session};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

struct Entry {
    session: Session,
    events: Option<mpsc::Receiver<Event>>,
}

#[derive(Default)]
struct State {
    entries: HashMap<Uuid, Entry>,
    closing: bool,
}

#[derive(Clone, Default)]
pub struct Sessions {
    state: Arc<Mutex<State>>,
    launching: Arc<Mutex<()>>,
}

impl Sessions {
    pub async fn start(&self, launch: Launch) -> Result<Session, Error> {
        // Reject duplicate resumes before a second process can write the same transcript.
        let _guard = self.launching.lock().await;
        let id = launch.id;
        {
            let mut state = self.state.lock().await;
            state.entries.retain(|_, entry| !entry.session.is_closed());
            if state.closing || state.entries.contains_key(&id) {
                return Err(Error::Rejected);
            }
        }
        let (session, events) = Session::start(launch, std::env::current_exe()?).await?;
        let mut state = self.state.lock().await;
        if state.closing {
            drop(state);
            session.close().await?;
            return Err(Error::Rejected);
        }
        state.entries.insert(
            id,
            Entry {
                session: session.clone(),
                events: Some(events),
            },
        );
        Ok(session)
    }

    /// One daemon consumer owns the stream for the session lifetime.
    pub async fn take_events(&self, id: Uuid) -> Option<mpsc::Receiver<Event>> {
        self.state.lock().await.entries.get_mut(&id)?.events.take()
    }

    pub async fn close(&self, id: Uuid) -> Result<(), Error> {
        let _guard = self.launching.lock().await;
        let entry = self
            .state
            .lock()
            .await
            .entries
            .remove(&id)
            .ok_or(Error::Expired)?;
        entry.session.close().await
    }

    pub async fn shutdown(&self) -> Result<(), Error> {
        let mut state = self.state.lock().await;
        state.closing = true;
        let entries = std::mem::take(&mut state.entries);
        drop(state);
        let mut stops = tokio::task::JoinSet::new();
        for entry in entries.into_values() {
            stops.spawn(async move {
                let _events = entry.events;
                entry.session.close().await
            });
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
