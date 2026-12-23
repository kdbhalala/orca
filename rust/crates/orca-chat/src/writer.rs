//! Coalesces item writes and commits them off the CLI's path.
use crate::translate::{Put, Translator};
use crate::{DATABASE_FILE, Error, now_ms, open, rows};
use orca_agents::claude::{ChatEvent, Translated};
use orca_db::{Db, DbConfig};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
    time::Duration,
};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

/// Deltas of this long share one transaction.
const COALESCE: Duration = Duration::from_millis(75);
const RETRY: Duration = Duration::from_secs(1);
/// Unwritten item bodies held while the disk is slow or full.
const MAX_PENDING_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub enum Decision {
    Allow,
    Deny(String),
    Answers(Value),
}

#[derive(Default)]
struct Pending {
    puts: Vec<(String, Put, usize)>,
    index: HashMap<(String, String), usize>,
    bytes: usize,
}

impl Pending {
    /// A newer revision of a waiting item replaces it in place. False when there is no room.
    fn push(&mut self, session: &str, put: Put) -> bool {
        let size = size(&put.body);
        let key = (session.to_owned(), put.id.clone());
        if let Some(&at) = self.index.get(&key) {
            let entry = &mut self.puts[at];
            self.bytes = self.bytes - entry.2 + size;
            entry.1.body = put.body;
            entry.2 = size;
            return true;
        }
        // A person's message is always kept.
        if self.bytes + size > MAX_PENDING_BYTES && put.body["role"] != "user" {
            return false;
        }
        self.bytes += size;
        self.index.insert(key, self.puts.len());
        self.puts.push((session.to_owned(), put, size));
        true
    }
}

fn size(value: &Value) -> usize {
    match value {
        Value::String(s) => s.len() + 16,
        Value::Array(list) => list.iter().map(size).sum::<usize>() + 16,
        Value::Object(map) => map.iter().map(|(k, v)| k.len() + size(v)).sum::<usize>() + 16,
        _ => 16,
    }
}

#[derive(Default)]
struct State {
    chats: HashMap<String, Translator>,
    pending: Pending,
    /// An item was dropped because the backlog was full.
    lost: bool,
}

type OnFailure = Box<dyn Fn(&str) + Send + Sync>;

pub(crate) struct Inner {
    pub(crate) db: Db,
    _lock: std::fs::File,
    state: Mutex<State>,
    wake: Arc<Notify>,
    urgent: Arc<Notify>,
    flushing: tokio::sync::Mutex<()>,
    committed: watch::Sender<u64>,
    failure: Mutex<Option<String>>,
    on_failure: OnceLock<OnFailure>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.wake.notify_one();
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
pub struct Journal {
    pub(crate) inner: Arc<Inner>,
}

impl Journal {
    /// Opens `dir`'s journal as its only writer and repairs what a crash left running.
    pub async fn open(dir: &Path) -> Result<Self, Error> {
        let owned = dir.to_path_buf();
        let lock = tokio::task::spawn_blocking(move || open::prepare(&owned))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??;
        let config = DbConfig {
            journal_size_limit_bytes: 128 * 1024 * 1024,
            ..DbConfig::default()
        };
        let db = Db::open(dir.join(DATABASE_FILE), config).await?;
        db.write_tx(|tx| Ok(rows::recover(tx, now_ms())?)).await?;
        let inner = Arc::new(Inner {
            db,
            _lock: lock,
            state: Mutex::default(),
            wake: Arc::default(),
            urgent: Arc::default(),
            flushing: Default::default(),
            committed: watch::Sender::new(0),
            failure: Mutex::new(None),
            on_failure: OnceLock::new(),
        });
        tokio::spawn(run(
            Arc::downgrade(&inner),
            inner.wake.clone(),
            inner.urgent.clone(),
        ));
        Ok(Self { inner })
    }

    /// Called with the session id when a write fails or an item is dropped.
    pub fn on_failure(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        let _ = self.inner.on_failure.set(Box::new(f));
    }

    /// The write error that is still unresolved.
    pub fn failure(&self) -> Option<String> {
        locked(&self.inner.failure).clone()
    }

    /// Changes after each commit.
    pub fn committed(&self) -> watch::Receiver<u64> {
        self.inner.committed.subscribe()
    }

    /// Registers a chat before its first item. `cwd` is what a resume needs.
    pub async fn chat(&self, session: &str, workspace: &str, cwd: &str) -> Result<(), Error> {
        let (id, workspace, cwd) = (session.to_owned(), workspace.to_owned(), cwd.to_owned());
        self.inner
            .db
            .write_tx(move |tx| {
                rows::register(tx, &id, &workspace)?;
                tx.execute(
                    "INSERT OR REPLACE INTO agent_session_store_meta(key,value) VALUES(?1,?2)",
                    [format!("orcad.chat.{id}"), json!({"cwd": cwd}).to_string()],
                )?;
                Ok(())
            })
            .await?;
        locked(&self.inner.state)
            .chats
            .entry(session.to_owned())
            .or_insert_with(|| Translator::new(session.to_owned()));
        Ok(())
    }

    /// Takes CLI events. Never waits for the disk.
    pub fn offer(&self, session: &str, events: &[Translated]) {
        let now = now_ms();
        let mut urgent = false;
        let mut dropped = false;
        {
            let mut state = locked(&self.inner.state);
            let State {
                chats,
                pending,
                lost,
            } = &mut *state;
            let Some(chat) = chats.get_mut(session) else {
                return;
            };
            let mut out = Vec::new();
            for (event, raw) in events {
                chat.apply(event, raw.as_ref(), now, &mut out);
                urgent |= matches!(
                    event,
                    ChatEvent::Ask { .. }
                        | ChatEvent::NotAnswered { .. }
                        | ChatEvent::TurnEnd { .. }
                        | ChatEvent::User { .. }
                        | ChatEvent::Ended { .. }
                );
            }
            for put in out {
                if !pending.push(session, put) {
                    dropped = !*lost;
                    *lost = true;
                }
            }
        }
        if dropped {
            self.inner.fail(
                session,
                "The chat journal is too far behind; items were lost",
            );
        }
        self.inner.wake.notify_one();
        if urgent {
            self.inner.urgent.notify_one();
        }
    }

    /// Commits the person's message before it goes to the CLI. On error it must not be sent.
    pub async fn user_message(&self, session: &str, id: &str, text: &str) -> Result<(), Error> {
        {
            let mut state = locked(&self.inner.state);
            let State { chats, pending, .. } = &mut *state;
            let chat = chats.get_mut(session).ok_or(Error::Unknown)?;
            let put = chat.user(id, id, text, now_ms());
            pending.push(session, put);
        }
        let result = self.flush().await;
        if result.is_err() {
            let mut state = locked(&self.inner.state);
            let State { chats, pending, .. } = &mut *state;
            if let Some(chat) = chats.get_mut(session) {
                chat.unsent(id);
            }
            let rest = std::mem::take(pending);
            for (s, put, _) in rest.puts {
                if put.id != crate::text::orca_key(id) {
                    pending.push(&s, put);
                }
            }
        }
        result
    }

    /// The CLI refused a saved message.
    pub fn unsent(&self, session: &str, id: &str) {
        let mut state = locked(&self.inner.state);
        let State { chats, pending, .. } = &mut *state;
        if let Some(chat) = chats.get_mut(session) {
            chat.unsent(id);
            pending.push(
                session,
                Put {
                    id: crate::text::orca_key(&format!("unsent:{id}")),
                    body: json!({"kind": "status", "tone": "error",
                        "text": "This message was not sent to Claude."}),
                    place: Default::default(),
                    at: now_ms(),
                },
            );
        }
        self.inner.wake.notify_one();
    }

    /// Records how an ask was answered, at once.
    pub async fn resolve(&self, session: &str, key: Uuid, decision: Decision) -> Result<(), Error> {
        {
            let mut state = locked(&self.inner.state);
            let State { chats, pending, .. } = &mut *state;
            let chat = chats.get_mut(session).ok_or(Error::Unknown)?;
            if let Some(put) = chat.resolve(key, &decision, now_ms()) {
                pending.push(session, put);
            }
        }
        self.flush().await
    }

    /// Commits everything that is waiting.
    pub async fn flush(&self) -> Result<(), Error> {
        self.inner.flush().await
    }

    pub async fn close(&self) -> Result<(), Error> {
        let result = self.flush().await;
        self.inner.db.clone().close().await?;
        result
    }
}

impl Inner {
    fn fail(&self, session: &str, why: &str) {
        *locked(&self.failure) = Some(why.to_owned());
        if let Some(f) = self.on_failure.get() {
            f(session);
        }
    }

    async fn flush(&self) -> Result<(), Error> {
        let _one = self.flushing.lock().await;
        let batch = {
            let mut state = locked(&self.state);
            let State {
                chats,
                pending,
                lost,
            } = &mut *state;
            let mut out = Vec::new();
            for (session, chat) in chats.iter_mut() {
                chat.streamed(&mut out);
                for put in out.drain(..) {
                    if !pending.push(session, put) {
                        *lost = true;
                    }
                }
            }
            std::mem::take(pending)
        };
        if batch.puts.is_empty() {
            return Ok(());
        }
        let batch = Arc::new(batch);
        let writing = batch.clone();
        let result = self
            .db
            .write_tx(move |tx| {
                let now = now_ms();
                let puts = &writing.puts;
                let mut at = 0;
                // Runs of one chat share its head.
                while at < puts.len() {
                    let session = &puts[at].0;
                    let run = puts[at..].iter().take_while(|p| p.0 == *session).count();
                    rows::apply(tx, session, puts[at..at + run].iter().map(|p| &p.1), now)?;
                    at += run;
                }
                Ok(())
            })
            .await;
        match result {
            Ok(()) => {
                if !locked(&self.state).lost {
                    *locked(&self.failure) = None;
                }
                self.committed.send_modify(|n| *n += 1);
                Ok(())
            }
            Err(e) => {
                let mut sessions: Vec<String> = Vec::new();
                if let Ok(batch) = Arc::try_unwrap(batch) {
                    let mut state = locked(&self.state);
                    let newer = std::mem::take(&mut state.pending);
                    // The failed batch goes first again; newer bodies replace its own.
                    for (session, put, _) in batch.puts.into_iter().chain(newer.puts) {
                        if !sessions.contains(&session) {
                            sessions.push(session.clone());
                        }
                        if !state.pending.push(&session, put) {
                            state.lost = true;
                        }
                    }
                }
                for session in &sessions {
                    self.fail(session, "The chat journal cannot be written");
                }
                Err(e.into())
            }
        }
    }
}

async fn run(inner: Weak<Inner>, wake: Arc<Notify>, urgent: Arc<Notify>) {
    loop {
        wake.notified().await;
        tokio::select! {
            _ = tokio::time::sleep(COALESCE) => {}
            _ = urgent.notified() => {}
        }
        let Some(journal) = inner.upgrade() else {
            return;
        };
        if let Err(e) = journal.flush().await {
            tracing_error(&e);
            tokio::time::sleep(RETRY).await;
            wake.notify_one();
        }
    }
}

/// SQLite errors name no content.
fn tracing_error(e: &Error) {
    eprintln!("chat journal write failed: {e}");
}
