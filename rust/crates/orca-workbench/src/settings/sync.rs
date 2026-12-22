//! orcad is the only writer of the profile database. The first frame reads it directly; every
//! change after that goes through orcad, and orcad says when anyone else changed it.

use std::path::{Path, PathBuf};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use orca_rpc::local_client::Client;
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;

use super::model::apply;

pub enum Command {
    /// `key` or `object.field` writes, saved together.
    Set(Vec<(String, Value)>),
    Reload,
    Flush(std::sync::mpsc::Sender<()>),
}

pub enum Event {
    Loaded(Map<String, Value>),
    /// The answer to one `Set`: exactly one of `Saved` or `Failed`, in order.
    Saved(Map<String, Value>),
    Failed(String),
    /// Nothing can be saved any more.
    Unavailable(String),
}

/// The stored settings without orcad; `Some(reason)` when a database exists but cannot be read.
#[must_use]
pub fn read(root: &Path) -> (Map<String, Value>, Option<String>) {
    let path = orca_state::profile_state_db_file(root, "default");
    if !path.is_file() {
        return (Map::new(), None);
    }
    let load = || -> Result<Map<String, Value>, String> {
        crate::catalog::runtime()?.block_on(async {
            let store = orca_state::ProfileStateStore::open_read_only(path, "default", false)
                .await
                .map_err(|e| e.to_string())?;
            let (_, settings) = store.read_settings().await.map_err(|e| e.to_string())?;
            let value = serde_json::to_value(settings.unwrap_or_default());
            match value.map_err(|e| e.to_string())? {
                Value::Object(map) => Ok(map),
                _ => Err("settings are not an object".into()),
            }
        })
    };
    match load() {
        Ok(map) => (map, None),
        Err(error) => (Map::new(), Some(error)),
    }
}

/// Starts the writer. It runs until the returned sender is dropped.
pub fn start(root: PathBuf) -> (mpsc::UnboundedSender<Command>, UnboundedReceiver<Event>) {
    let (commands, inbox) = mpsc::unbounded_channel();
    let (events, outbox) = unbounded();
    let own = commands.downgrade();
    std::thread::spawn(move || match crate::catalog::runtime() {
        Ok(rt) => rt.block_on(run(root, inbox, own, events)),
        Err(e) => {
            let _ = events.unbounded_send(Event::Unavailable(e));
        }
    });
    (commands, outbox)
}

async fn run(
    root: PathBuf,
    mut inbox: mpsc::UnboundedReceiver<Command>,
    own: mpsc::WeakUnboundedSender<Command>,
    events: UnboundedSender<Event>,
) {
    let client = match std::env::current_exe() {
        Ok(exe) => {
            let orcad = exe.with_file_name(format!("orcad{}", std::env::consts::EXE_SUFFIX));
            Client::ensure(&root, &orcad).await
        }
        Err(e) => Err(e),
    };
    let client = match client {
        Ok(client) => client,
        Err(e) => {
            let _ = events.unbounded_send(Event::Unavailable(format!("orcad is unavailable: {e}")));
            while let Some(command) = inbox.recv().await {
                if let Command::Flush(done) = command {
                    let _ = done.send(());
                }
            }
            return;
        }
    };
    tokio::spawn(watch(client.clone(), own, events.clone()));
    while let Some(command) = inbox.recv().await {
        let event = match command {
            Command::Set(writes) => match save(&client, writes).await {
                Ok(stored) => Event::Saved(stored),
                Err(message) => {
                    let _ = events.unbounded_send(Event::Failed(message));
                    // The write may have landed before the reply was lost.
                    match get(&client).await {
                        Ok(stored) => Event::Loaded(stored),
                        Err(_) => continue,
                    }
                }
            },
            Command::Reload => match get(&client).await {
                Ok(stored) => Event::Loaded(stored),
                // The last confirmed values stay; a dead orcad ends the watch too.
                Err(_) => continue,
            },
            Command::Flush(done) => {
                let _ = done.send(());
                continue;
            }
        };
        let _ = events.unbounded_send(event);
    }
}

/// Blocks on orcad's change ticks, one byte per settings write.
async fn watch(
    client: Client,
    reload: mpsc::WeakUnboundedSender<Command>,
    events: UnboundedSender<Event>,
) {
    let send = || reload.upgrade().map(|tx| tx.send(Command::Reload).is_ok());
    let failed = match client.open(json!({"watchSettings": true})).await {
        Ok((_, mut socket)) => {
            // Covers a write made before the subscription existed.
            send();
            let mut tick = [0; 1];
            while matches!(socket.read(&mut tick).await, Ok(n) if n > 0) {
                if send() != Some(true) {
                    return;
                }
            }
            "orcad disconnected".to_owned()
        }
        Err(e) => format!("orcad cannot report changes: {e}"),
    };
    let _ = events.unbounded_send(Event::Unavailable(failed));
}

async fn get(client: &Client) -> Result<Map<String, Value>, String> {
    object(client.call("settings.get", json!({})).await)
}

async fn save(client: &Client, writes: Vec<(String, Value)>) -> Result<Map<String, Value>, String> {
    // orcad replaces whole top-level keys, so object fields merge into what it holds now.
    let mut patch = if writes.iter().any(|(k, _)| k.contains('.')) {
        get(client).await?
    } else {
        Map::new()
    };
    apply(&mut patch, &writes);
    let changed: std::collections::HashSet<&str> = writes
        .iter()
        .map(|(k, _)| k.split_once('.').map_or(k.as_str(), |(object, _)| object))
        .collect();
    patch.retain(|k, _| changed.contains(k.as_str()));
    object(client.call("settings.update", Value::Object(patch)).await)
}

fn object(reply: std::io::Result<Value>) -> Result<Map<String, Value>, String> {
    match reply.map_err(|e| e.to_string())?["settings"].take() {
        Value::Object(map) => Ok(map),
        _ => Err("orcad sent no settings".into()),
    }
}
