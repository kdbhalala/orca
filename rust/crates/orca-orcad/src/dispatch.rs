//! Phase 1 dispatcher: health, host, Phase 1 `orca-methods`, and live terminal RPC via `orca-daemon`.
use orca_core::models::{
    host::HostPlatformResult,
    terminal::{TerminalDisplayModeResult, TerminalSendReceipt, TerminalSendResult},
};
use orca_daemon::{Error as DaemonError, Frame, Registry, SessionId};
use orca_methods::{Deps, MethodRouter, WorkspaceCatalog};
use orca_mobile::store::PairingStore;
use orca_pty::PtyOptions;
use orca_rpc::{Caller, Dispatch, RpcError, STREAM_QUEUE_CAPACITY};
use orca_state::ProfileStateStore;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::{mpsc, oneshot};

const SCROLLBACK: usize = 5000;
const PROTOCOL_VERSION: u32 = 3;

struct ActiveSubscription {
    connection_id: String,
    request_id: String,
    cancel: oneshot::Sender<()>,
}

pub struct Orcad {
    runtime_id: String,
    version: &'static str,
    sessions: Registry,
    methods: MethodRouter,
    modes: Arc<Mutex<HashMap<SessionId, String>>>,
    subscriptions: Arc<Mutex<HashMap<String, ActiveSubscription>>>,
    next_sub_seq: AtomicU64,
    pairing: Option<Arc<PairingStore>>,
}

impl Orcad {
    pub async fn new(
        runtime_id: String,
        version: &'static str,
        state: Option<ProfileStateStore>,
    ) -> Self {
        let mut deps = Deps::new(runtime_id.clone(), WorkspaceCatalog::new());
        if let Some(state) = state {
            match WorkspaceCatalog::from_state(state.clone()).await {
                Ok(catalog) => deps = Deps::new(runtime_id.clone(), catalog),
                Err(e) => tracing::warn!("workspace catalog unavailable: {e}"),
            }
            deps = deps.with_state(state);
        }
        let mut methods = MethodRouter::new();
        orca_methods::register(&mut methods, deps);
        Self {
            runtime_id,
            version,
            sessions: Registry::default(),
            methods,
            modes: Arc::default(),
            subscriptions: Arc::default(),
            next_sub_seq: AtomicU64::new(1),
            pairing: None,
        }
    }

    pub fn with_pairing(mut self, store: Arc<PairingStore>) -> Self {
        self.pairing = Some(store);
        self
    }

    fn exchange_ticket(&self, params: &Value, caller: &Caller) -> Result<Value, RpcError> {
        let (Some(store), Caller::Paired(device)) = (&self.pairing, caller) else {
            return Err(RpcError::new(
                "runtime_error",
                "pairing_ticket_exchange_unavailable",
            ));
        };
        let token = params["deviceToken"]
            .as_str()
            .filter(|t| !t.is_empty() && t.len() <= 512)
            .ok_or_else(|| RpcError::new("invalid_argument", "Invalid deviceToken"))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        store
            .exchange(&device.id, token, now)
            .map(|()| json!({}))
            .map_err(|e| RpcError::new("runtime_error", format!("{e:?}")))
    }

    fn track_subscription(
        &self,
        sub_id: String,
        connection_id: &str,
        request_id: &str,
    ) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut subs) = self.subscriptions.lock() {
            subs.insert(
                sub_id,
                ActiveSubscription {
                    connection_id: connection_id.to_owned(),
                    request_id: request_id.to_owned(),
                    cancel: tx,
                },
            );
        }
        rx
    }

    fn remove_subscription(&self, p: &Value) -> bool {
        let sub_id = p.get("subscriptionId").and_then(Value::as_str);
        let req_id = p.get("requestId").and_then(Value::as_str);
        let Ok(mut subs) = self.subscriptions.lock() else {
            return false;
        };
        if let Some(req) = req_id {
            let key = subs
                .iter()
                .find(|(_, entry)| entry.request_id == req)
                .map(|(k, _)| k.clone());
            if let Some(k) = key
                && let Some(entry) = subs.remove(&k)
            {
                let _ = entry.cancel.send(());
                return true;
            }
            return false;
        }
        if let Some(id) = sub_id
            && let Some(entry) = subs.remove(id)
        {
            let _ = entry.cancel.send(());
            return true;
        }
        false
    }
}

fn handle(id: SessionId) -> String {
    format!("terminal-{id}")
}

fn parse_handle(p: &Value) -> Result<SessionId, RpcError> {
    p["terminal"]
        .as_str()
        .and_then(|h| h.strip_prefix("terminal-"))
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| RpcError::new("invalid_argument", "Invalid terminal handle"))
}

fn failure(e: DaemonError) -> RpcError {
    match e {
        DaemonError::Closed => RpcError::new("terminal_not_found", "Terminal is not running"),
        DaemonError::Dimensions => RpcError::new("invalid_argument", "Unsupported terminal size"),
        other => RpcError::new("terminal_error", other.to_string()),
    }
}

fn dimension(p: &Value, key: &str, default: u16) -> Result<u16, RpcError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| RpcError::new("invalid_argument", format!("Invalid {key}"))),
    }
}

fn default_shell() -> (String, Vec<String>) {
    if cfg!(windows) {
        let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
        return (shell, vec![]);
    }
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    (shell, vec!["-l".into()])
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, RpcError> {
    serde_json::to_value(v).map_err(|e| RpcError::new("internal_error", e.to_string()))
}

fn current_mode(modes: &Mutex<HashMap<SessionId, String>>, id: SessionId) -> String {
    modes
        .lock()
        .ok()
        .and_then(|m| m.get(&id).cloned())
        .unwrap_or_else(|| "auto".into())
}

impl Orcad {
    async fn create(&self, p: &Value) -> Result<(SessionId, String), RpcError> {
        let cwd = p["cwd"]
            .as_str()
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(PathBuf::from)
            })
            .unwrap_or_else(std::env::temp_dir);
        let (shell_path, shell_args) = default_shell();
        let title = shell_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("shell")
            .to_owned();
        let opts = PtyOptions {
            shell_path,
            shell_args,
            cwd,
            env: std::env::vars().collect(),
            cols: dimension(p, "cols", 80)?,
            rows: dimension(p, "rows", 24)?,
        };
        let id = self
            .sessions
            .create(opts, SCROLLBACK)
            .await
            .map_err(failure)?;
        Ok((id, title))
    }

    async fn tail(&self, id: SessionId, limit: Option<usize>) -> Result<Value, RpcError> {
        let attachment = self.sessions.attach(id, Some(0)).await.map_err(failure)?;
        let lines: Vec<String> = attachment
            .snapshot
            .snapshot_ansi
            .lines()
            .map(str::to_owned)
            .collect();
        attachment.detach();
        let skip = limit.map_or(0, |l| lines.len().saturating_sub(l));
        Ok(json!({"terminal": {
            "handle": handle(id), "status": "running",
            "tail": &lines[skip..], "truncated": skip > 0, "nextCursor": null
        }}))
    }

    async fn subscribe_terminal(
        &self,
        p: &Value,
        connection_id: &str,
        request_id: &str,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        let id = parse_handle(p)?;
        let mut attachment = self
            .sessions
            .attach(id, Some(SCROLLBACK))
            .await
            .map_err(failure)?;
        let sub_id = match p["client"]["id"].as_str().filter(|s| !s.is_empty()) {
            Some(client_id) => format!("{}:{client_id}", handle(id)),
            None => handle(id),
        };
        let mut cancel_rx = self.track_subscription(sub_id.clone(), connection_id, request_id);
        let (tx, rx) = mpsc::channel(STREAM_QUEUE_CAPACITY);
        let mode = current_mode(&self.modes, id);
        let lines: Vec<String> = attachment
            .snapshot
            .snapshot_ansi
            .lines()
            .map(str::to_owned)
            .collect();
        let snapshot_frame = json!({
            "type": "scrollback",
            "lines": lines,
            "truncated": false,
            "serialized": attachment.snapshot.snapshot_ansi,
            "cols": attachment.snapshot.cols,
            "rows": attachment.snapshot.rows,
            "displayMode": mode,
            "seq": 0,
        });
        let _ = tx.try_send(snapshot_frame);

        let subs = self.subscriptions.clone();
        let modes = self.modes.clone();
        let owner_conn = connection_id.to_owned();
        let owner_req = request_id.to_owned();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    _ = &mut cancel_rx => break,
                    frame = attachment.recv() => match frame {
                        Ok(Some(Frame::Output { bytes, .. })) => {
                            let chunk = String::from_utf8_lossy(&bytes).into_owned();
                            if tx.try_send(json!({"type": "data", "chunk": chunk})).is_err() {
                                break;
                            }
                        }
                        Ok(Some(Frame::Resized { cols, rows })) => {
                            let mode = current_mode(&modes, id);
                            if tx.try_send(json!({
                                "type": "fit-override-changed",
                                "mode": mode,
                                "cols": cols,
                                "rows": rows,
                            })).is_err() {
                                break;
                            }
                        }
                        Ok(Some(Frame::Exit(_))) | Ok(None) | Err(_) => break,
                    }
                }
            }
            attachment.detach();
            if let Ok(mut map) = subs.lock()
                && map
                    .get(&sub_id)
                    .is_some_and(|e| e.connection_id == owner_conn && e.request_id == owner_req)
            {
                map.remove(&sub_id);
            }
            let _ = tx.try_send(json!({"type": "end"}));
        });
        Ok(rx)
    }

    async fn subscribe_client_events(
        &self,
        connection_id: &str,
        request_id: &str,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        let seq = self.next_sub_seq.fetch_add(1, Ordering::Relaxed);
        let sub_id = format!("runtime-client-events-{connection_id}-{seq}");
        let cancel_rx = self.track_subscription(sub_id.clone(), connection_id, request_id);
        let (tx, rx) = mpsc::channel(STREAM_QUEUE_CAPACITY);
        let _ = tx.try_send(json!({
            "type": "ready",
            "subscriptionId": sub_id,
            "snapshot": {
                "sshStates": [],
                "botQueueFollowUps": false,
                "nativeChatQueueFollowUps": Value::Null,
                "nativeChatCiResultLines": Value::Null,
            }
        }));
        let subs = self.subscriptions.clone();
        let owner_conn = connection_id.to_owned();
        let owner_req = request_id.to_owned();
        tokio::spawn(async move {
            tokio::select! {
                _ = tx.closed() => {},
                _ = cancel_rx => {},
            }
            if let Ok(mut map) = subs.lock()
                && map
                    .get(&sub_id)
                    .is_some_and(|e| e.connection_id == owner_conn && e.request_id == owner_req)
            {
                map.remove(&sub_id);
            }
            let _ = tx.try_send(json!({"type": "end"}));
        });
        Ok(rx)
    }

    async fn terminal(&self, method: &str, p: &Value) -> Result<Value, RpcError> {
        match method {
            "terminal.create" | "session.tabs.createTerminal" => {
                let (id, title) = self.create(p).await?;
                if method == "terminal.create" {
                    return Ok(json!({"terminal": {"handle": handle(id), "title": title}}));
                }
                Ok(json!({"tab": {
                    "id": format!("tab-{id}"), "isActive": true,
                    "terminal": handle(id), "title": title, "type": "terminal"
                }}))
            }
            "terminal.list" | "session.tabs.list" => {
                let mut ids = self.sessions.list().await;
                ids.sort_unstable();
                if method == "session.tabs.list" {
                    let tabs: Vec<Value> = ids
                        .iter()
                        .map(|id| {
                            json!({
                                "id": format!("tab-{id}"), "terminal": handle(*id), "type": "terminal"
                            })
                        })
                        .collect();
                    return Ok(json!({"tabs": tabs}));
                }
                let terminals: Vec<Value> = ids
                    .iter()
                    .map(|id| {
                        json!({
                            "handle": handle(*id), "connected": true, "writable": true
                        })
                    })
                    .collect();
                Ok(
                    json!({"terminals": terminals, "totalCount": terminals.len(), "truncated": false}),
                )
            }
            "terminal.send" => {
                let id = parse_handle(p)?;
                let mut text = p["text"].as_str().unwrap_or_default().to_owned();
                if p["enter"] == true {
                    text.push('\r');
                }
                let written = text.len();
                self.sessions
                    .write(id, text.into_bytes())
                    .await
                    .map_err(failure)?;
                to_value(&TerminalSendResult {
                    send: TerminalSendReceipt {
                        accepted: true,
                        extra: [
                            ("handle".to_owned(), json!(handle(id))),
                            ("bytesWritten".to_owned(), json!(written)),
                        ]
                        .into(),
                    },
                })
            }
            "terminal.read" => {
                let limit = p["limit"].as_u64().and_then(|n| usize::try_from(n).ok());
                self.tail(parse_handle(p)?, limit).await
            }
            "terminal.resizeForClient" => {
                let id = parse_handle(p)?;
                let (cols, rows) = (dimension(p, "cols", 80)?, dimension(p, "rows", 24)?);
                self.sessions
                    .resize(id, cols, rows)
                    .await
                    .map_err(failure)?;
                Ok(json!({"handle": handle(id), "cols": cols, "rows": rows}))
            }
            "terminal.close" | "terminal.stop" | "terminal.stopExact" => {
                let id = parse_handle(p)?;
                self.sessions.kill(id).await.map_err(failure)?;
                Ok(json!({"handle": handle(id), "closed": true}))
            }
            "terminal.unsubscribe" => Ok(json!({"unsubscribed": self.remove_subscription(p)})),
            "terminal.setDisplayMode" | "terminal.getDisplayMode" => {
                let id = parse_handle(p)?;
                if !self.sessions.list().await.contains(&id) {
                    return Err(failure(DaemonError::Closed));
                }
                if method == "terminal.setDisplayMode" {
                    let mode = p["mode"]
                        .as_str()
                        .ok_or_else(|| RpcError::new("invalid_argument", "Invalid mode"))?;
                    if let Ok(mut modes) = self.modes.lock() {
                        modes.insert(id, mode.to_owned());
                    }
                }
                to_value(&TerminalDisplayModeResult {
                    mode: current_mode(&self.modes, id),
                })
            }
            _ => Err(not_found(method)),
        }
    }
}

fn not_found(method: &str) -> RpcError {
    RpcError::new("method_not_found", format!("Unknown method: {method}"))
}

impl Dispatch for Orcad {
    async fn call(&self, method: &str, params: Value, caller: Caller) -> Result<Value, RpcError> {
        match method {
            "status.get" if params["probe"] == true => {
                Ok(json!({"runtimeId": self.runtime_id, "graphStatus": "ready"}))
            }
            "status.get" => Ok(json!({
                "ok": true,
                "runtimeId": self.runtime_id,
                "graphStatus": "ready",
                "appVersion": self.version,
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": ["pairing.ticket-exchange.v1"]
            })),
            "host.platform" => to_value(&HostPlatformResult {
                platform: match std::env::consts::OS {
                    "macos" => "darwin",
                    "windows" => "win32",
                    other => other,
                }
                .into(),
            }),
            "pairing.exchangeTicket" => self.exchange_ticket(&params, &caller),
            "runtime.clientEvents.unsubscribe" => {
                Ok(json!({"unsubscribed": self.remove_subscription(&params)}))
            }
            m if m.starts_with("terminal.") || m.starts_with("session.tabs.") => {
                self.terminal(m, &params).await
            }
            _ => self.methods.dispatch(method, params, caller).await,
        }
    }

    async fn subscribe(
        &self,
        method: &str,
        params: Value,
        _caller: Caller,
        connection_id: &str,
        request_id: &str,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        match method {
            "terminal.subscribe" => {
                self.subscribe_terminal(&params, connection_id, request_id)
                    .await
            }
            "runtime.clientEvents.subscribe" => {
                self.subscribe_client_events(connection_id, request_id)
                    .await
            }
            _ => Err(RpcError::new(
                "method_not_supported",
                format!("Method {method} is not yet implemented"),
            )),
        }
    }

    fn on_connection_closed(&self, connection_id: &str) {
        if let Ok(mut subs) = self.subscriptions.lock() {
            let keys: Vec<String> = subs
                .iter()
                .filter(|(_, entry)| entry.connection_id == connection_id)
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                if let Some(entry) = subs.remove(&key) {
                    let _ = entry.cancel.send(());
                }
            }
        }
    }
}
