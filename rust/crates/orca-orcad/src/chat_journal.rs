//! The daemon's one chat journal, opened on first use, and the stream that follows it.
use orca_agents::claude::{ChatEvent, Sessions};
use orca_chat::{DATABASE_FILE, Error, Journal};
use orca_rpc::{RpcError, STREAM_QUEUE_CAPACITY};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{OnceCell, mpsc, oneshot};
use uuid::Uuid;

/// Error texts name no content.
pub fn failure(e: Error) -> RpcError {
    let code = match e {
        Error::Unknown => "not_found",
        Error::Locked => "chat_journal_locked",
        Error::Schema(_) | Error::Legacy => "chat_journal_unsupported",
        _ => "chat_journal_failed",
    };
    RpcError::new(code, e.to_string())
}

#[derive(Clone, Default)]
pub struct ChatJournal {
    root: Option<Arc<PathBuf>>,
    sessions: Sessions,
    cell: Arc<OnceCell<Journal>>,
}

impl ChatJournal {
    pub fn new(root: PathBuf, sessions: Sessions) -> Self {
        Self {
            root: Some(Arc::new(root)),
            sessions,
            cell: Arc::default(),
        }
    }

    /// A failed open is retried by the next call.
    pub async fn open(&self) -> Result<Journal, RpcError> {
        let root = self
            .root
            .clone()
            .ok_or_else(|| RpcError::new("chat_journal_failed", "No chat journal"))?;
        self.cell
            .get_or_try_init(|| async {
                let journal = Journal::open(&root).await?;
                // Weak paths only: the tap must not keep the journal's owner alive.
                let tapped = journal.clone();
                self.sessions.set_tap(Arc::new(move |id, events| {
                    tapped.offer(&id.to_string(), events)
                }));
                let sessions = self.sessions.clone();
                journal.on_failure(move |session| {
                    let log = session.parse().ok().and_then(|id| sessions.log(id).ok());
                    if let Some(log) = log {
                        let event = ChatEvent::Error {
                            kind: json!("journalWriteFailed"),
                            status: Value::Null,
                        };
                        log.push(vec![(event, None)]);
                    }
                });
                Ok::<_, Error>(journal)
            })
            .await
            .cloned()
            .map_err(failure)
    }

    pub fn recover_in_background(&self) {
        let exists = self
            .root
            .as_ref()
            .is_some_and(|r| r.join(DATABASE_FILE).exists());
        if exists {
            let this = self.clone();
            tokio::spawn(async move {
                if let Err(e) = this.open().await {
                    tracing::warn!("chat journal unavailable: {}", e.message);
                }
            });
        }
    }

    pub async fn close(&self) {
        if let Some(journal) = self.cell.get()
            && let Err(e) = journal.close().await
        {
            tracing::error!("chat journal close failed: {e}");
        }
    }

    /// `chat.items` batches after `after`. An item can repeat: keep its newest revision.
    pub fn follow(
        &self,
        session: Uuid,
        after: i64,
        subscription_id: String,
        mut cancel: oneshot::Receiver<()>,
    ) -> mpsc::Receiver<Value> {
        let (tx, rx) = mpsc::channel(STREAM_QUEUE_CAPACITY);
        let this = self.clone();
        tokio::spawn(async move {
            let stream = async {
                let journal = match this.open().await {
                    Ok(journal) => journal,
                    Err(e) => return tx.send(error(&e.message)).await.ok(),
                };
                // Watched before the first read: a commit in between is not missed.
                let mut committed = journal.committed();
                let ready = json!({"type": "chat.ready", "subscriptionId": subscription_id,
                    "afterSequence": after});
                tx.send(ready).await.ok()?;
                let mut from = after;
                loop {
                    committed.borrow_and_update();
                    let mut batch = match journal.changes(&session.to_string(), from).await {
                        Ok(batch) => batch,
                        Err(e) => return tx.send(error(&e.to_string())).await.ok(),
                    };
                    let reached = batch["sequence"].as_i64()?;
                    let more = batch["more"] == true;
                    if reached > from {
                        from = reached;
                        batch["type"] = json!("chat.items");
                        tx.send(batch).await.ok()?;
                    }
                    if !more {
                        committed.changed().await.ok()?;
                    }
                }
            };
            tokio::select! {
                _ = stream => {}
                _ = &mut cancel => {}
                _ = tx.closed() => {}
            }
            let _ = tx.send(json!({"type": "end"})).await;
        });
        rx
    }
}

fn error(message: &str) -> Value {
    json!({"type": "chat.journalError", "message": message})
}
