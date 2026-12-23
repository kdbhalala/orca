//! Private `claudeChat.*` RPC. The catalog refuses it to mobile and bot-share callers.
use crate::chat_journal::ChatJournal;
use base64::{Engine, engine::general_purpose::STANDARD};
use orca_agents::claude::{Answer, Error, Image, Launch, Mode, Read, Sessions};
use orca_rpc::local_client::{MAX_IMAGE_BYTES, MAX_IMAGES};
use orca_rpc::{RpcError, STREAM_QUEUE_CAPACITY};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// Records are batched so that one frame stays small for every client.
const FRAME_BYTES: usize = 256 * 1024;

fn invalid(message: &str) -> RpcError {
    RpcError::new("invalid_argument", message)
}

/// Error texts are fixed: they never carry a prompt, reply, token or stderr.
fn failure(e: Error) -> RpcError {
    let code = match e {
        Error::Missing => "claude_missing",
        Error::TooOld => "claude_too_old",
        Error::SignedOut => "claude_signed_out",
        Error::Invalid => "invalid_argument",
        Error::Expired => "not_found",
        _ => "runtime_error",
    };
    RpcError::new(code, e.to_string())
}

/// Unknown fields are refused: a client cannot name an executable, arguments or environment.
fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|_| invalid("Invalid claudeChat parameters"))
}

fn mode(name: &str) -> Result<Mode, RpcError> {
    Ok(match name {
        "default" => Mode::Ask,
        "acceptEdits" => Mode::AcceptEdits,
        "auto" => Mode::Auto,
        "plan" => Mode::Plan,
        "bypassPermissions" => Mode::FullAccess,
        _ => return Err(invalid("Invalid permissionMode")),
    })
}

fn model(name: String) -> Result<String, RpcError> {
    if name.is_empty() || name.len() > 256 || name.contains('\0') {
        return Err(invalid("Invalid model"));
    }
    Ok(name)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Start {
    cwd: PathBuf,
    resume: Option<Uuid>,
    /// Groups chats in the list. Defaults to `cwd`.
    workspace_id: Option<String>,
    model: Option<String>,
    permission_mode: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Picture {
    media_type: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Send {
    session_id: Uuid,
    #[serde(default)]
    text: String,
    #[serde(default)]
    images: Vec<Picture>,
    #[serde(default)]
    steer: bool,
}

#[derive(Deserialize)]
#[serde(tag = "behavior", rename_all = "camelCase", deny_unknown_fields)]
enum Decision {
    #[serde(rename_all = "camelCase")]
    Allow {
        session_id: Uuid,
        ask_key: Uuid,
        updated_input: Option<Value>,
    },
    #[serde(rename_all = "camelCase")]
    Deny {
        session_id: Uuid,
        ask_key: Uuid,
        #[serde(default)]
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    Answers {
        session_id: Uuid,
        ask_key: Uuid,
        answers: Value,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    session_id: Uuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetModel {
    session_id: Uuid,
    model: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetMode {
    session_id: Uuid,
    mode: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Subscribe {
    session_id: Uuid,
    #[serde(default)]
    from_seq: u64,
    /// Follow the stored items after this sequence instead of the live events.
    after_sequence: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Chats {
    workspace_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct History {
    session_id: Uuid,
    before: Option<String>,
    limit: Option<usize>,
}

async fn start(chats: &Sessions, journal: &ChatJournal, p: Start) -> Result<Value, RpcError> {
    if !p.cwd.is_absolute() || !tokio::fs::metadata(&p.cwd).await.is_ok_and(|m| m.is_dir()) {
        return Err(invalid("cwd must be an existing absolute folder"));
    }
    let mut launch = Launch::new(p.cwd);
    if let Some(id) = p.resume {
        launch.id = id;
        launch.resume = true;
    }
    launch.model = p.model.map(model).transpose()?;
    if let Some(name) = p.permission_mode {
        launch.mode = mode(&name)?;
    }
    let cwd = launch.cwd.to_string_lossy().into_owned();
    let workspace = p.workspace_id.unwrap_or_else(|| cwd.clone());
    if workspace.is_empty() || workspace.len() > 4096 {
        return Err(invalid("Invalid workspaceId"));
    }
    // Registered before the CLI runs, so no event goes unstored.
    journal
        .open()
        .await?
        .chat(&launch.id.to_string(), &workspace, &cwd)
        .await
        .map_err(crate::chat_journal::failure)?;
    let daemon = std::env::current_exe()
        .map_err(|_| RpcError::new("runtime_error", "Cannot locate orcad"))?;
    let id = chats.start(launch, daemon).await.map_err(failure)?;
    Ok(json!({"sessionId": id}))
}

async fn answer(chats: &Sessions, journal: &ChatJournal, p: Decision) -> Result<(), RpcError> {
    let (session, key, answer) = match p {
        Decision::Allow {
            session_id,
            ask_key,
            updated_input,
        } => (
            session_id,
            ask_key,
            updated_input.map_or(Answer::Allow, Answer::Change),
        ),
        Decision::Deny {
            session_id,
            ask_key,
            message,
        } => (session_id, ask_key, Answer::Deny(message)),
        Decision::Answers {
            session_id,
            ask_key,
            answers,
        } => (session_id, ask_key, Answer::Questions(answers)),
    };
    let stored = match &answer {
        Answer::Allow | Answer::Change(_) => orca_chat::Decision::Allow,
        Answer::Deny(reason) => orca_chat::Decision::Deny(reason.clone()),
        Answer::Questions(answers) => orca_chat::Decision::Answers(answers.clone()),
    };
    chats
        .get(session)
        .map_err(failure)?
        .answer(key, answer)
        .await
        .map_err(failure)?;
    journal
        .open()
        .await?
        .resolve(&session.to_string(), key, stored)
        .await
        .map_err(crate::chat_journal::failure)
}

pub async fn call(
    chats: &Sessions,
    journal: &ChatJournal,
    method: &str,
    p: Value,
) -> Result<Value, RpcError> {
    use crate::chat_journal::failure as stored;
    let get = |id| chats.get(id).map_err(failure);
    match method {
        "claudeChat.start" => return start(chats, journal, parse(p)?).await,
        "claudeChat.send" => {
            let p: Send = parse(p)?;
            let images = p
                .images
                .into_iter()
                .map(|i| {
                    Ok(Image {
                        bytes: STANDARD
                            .decode(i.data)
                            .map_err(|_| invalid("Invalid image data"))?,
                        media_type: i.media_type,
                    })
                })
                .collect::<Result<Vec<_>, RpcError>>()?;
            if images.len() > MAX_IMAGES
                || images.iter().map(|i| i.bytes.len()).sum::<usize>() > MAX_IMAGE_BYTES
            {
                return Err(invalid("Too many or too large images"));
            }
            let session = get(p.session_id)?;
            let (chat, id) = (p.session_id.to_string(), Uuid::new_v4());
            let journal = journal.open().await?;
            // On disk before the CLI sees it: a message is never lost silently.
            journal
                .user_message(&chat, &id.to_string(), &p.text)
                .await
                .map_err(stored)?;
            if let Err(e) = session.send_as(id, &p.text, &images, p.steer).await {
                journal.unsent(&chat, &id.to_string());
                return Err(failure(e));
            }
            return Ok(json!({"messageId": id}));
        }
        "claudeChat.answer" => answer(chats, journal, parse(p)?).await?,
        "claudeChat.chats" => {
            let p: Chats = parse(p)?;
            return journal
                .open()
                .await?
                .chats(p.workspace_id)
                .await
                .map_err(stored);
        }
        "claudeChat.history" => {
            let p: History = parse(p)?;
            let before = p
                .before
                .map(|c| c.parse().map_err(|()| invalid("Invalid cursor")))
                .transpose()?;
            return journal
                .open()
                .await?
                .history(&p.session_id.to_string(), before, p.limit.unwrap_or(50))
                .await
                .map_err(stored);
        }
        "claudeChat.state" => {
            let p: Target = parse(p)?;
            return journal
                .open()
                .await?
                .state(&p.session_id.to_string())
                .await
                .map_err(stored);
        }
        "claudeChat.interrupt" => {
            let p: Target = parse(p)?;
            get(p.session_id)?.interrupt().await.map_err(failure)?;
        }
        "claudeChat.setModel" => {
            let p: SetModel = parse(p)?;
            let name = model(p.model)?;
            get(p.session_id)?.set_model(&name).await.map_err(failure)?;
        }
        "claudeChat.setPermissionMode" => {
            let p: SetMode = parse(p)?;
            let mode = mode(&p.mode)?;
            get(p.session_id)?.set_mode(mode).await.map_err(failure)?;
        }
        "claudeChat.close" => {
            let p: Target = parse(p)?;
            chats.close(p.session_id).await.map_err(failure)?;
        }
        "claudeChat.list" => {
            let sessions: Vec<Value> = chats
                .list()
                .into_iter()
                .map(|s| {
                    let log = s.log.snapshot();
                    json!({"sessionId": s.id, "cwd": s.cwd, "ended": log.ended,
                        "nextSeq": log.next, "openAsks": log.open_asks.len()})
                })
                .collect();
            return Ok(json!({"sessions": sessions}));
        }
        _ => {
            return Err(RpcError::new(
                "method_not_found",
                format!("Unknown method: {method}"),
            ));
        }
    }
    Ok(json!({}))
}

fn records(records: &[std::sync::Arc<str>]) -> Vec<Value> {
    records
        .iter()
        .filter_map(|r| serde_json::from_str(r).ok())
        .collect()
}

/// `chat.ready`, then `chat.events` batches. `chat.gap` says that records are gone.
pub fn subscribe(
    chats: &Sessions,
    journal: &ChatJournal,
    p: Value,
    subscription_id: String,
    mut cancel: oneshot::Receiver<()>,
) -> Result<mpsc::Receiver<Value>, RpcError> {
    let p: Subscribe = parse(p)?;
    if let Some(after) = p.after_sequence {
        return Ok(journal.follow(p.session_id, after, subscription_id, cancel));
    }
    let log = chats.log(p.session_id).map_err(failure)?;
    let (tx, rx) = mpsc::channel(STREAM_QUEUE_CAPACITY);
    tokio::spawn(async move {
        let mut changed = log.watch();
        let snapshot = log.snapshot();
        let ready = json!({"type": "chat.ready", "subscriptionId": subscription_id,
            "firstSeq": snapshot.first, "nextSeq": snapshot.next, "ended": snapshot.ended,
            "openAsks": records(&snapshot.open_asks)});
        let mut from = p.from_seq;
        let stream = async {
            tx.send(ready).await.ok()?;
            loop {
                changed.borrow_and_update();
                match log.read(from, FRAME_BYTES) {
                    Read::Gap { first, next } => {
                        from = first;
                        let gap = json!({"type": "chat.gap", "firstSeq": first, "nextSeq": next});
                        tx.send(gap).await.ok()?;
                    }
                    Read::Records(batch) if batch.is_empty() => {
                        let now = log.snapshot();
                        if !now.ended {
                            changed.changed().await.ok()?;
                        } else if from.max(now.first) >= now.next {
                            return Some(());
                        } // Else the last records arrived after the read.
                    }
                    Read::Records(batch) => {
                        let events = records(&batch);
                        from = events.last()?["seq"].as_u64()? + 1;
                        tx.send(json!({"type": "chat.events", "events": events}))
                            .await
                            .ok()?;
                    }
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
    Ok(rx)
}
