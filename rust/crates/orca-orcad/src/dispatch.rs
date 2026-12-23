//! Phase 1 dispatcher: health, host, Phase 1 `orca-methods`, and live terminal RPC via `orca-daemon`.
use orca_core::models::{
    host::HostPlatformResult,
    terminal::{TerminalDisplayModeResult, TerminalSendReceipt, TerminalSendResult},
};
use orca_daemon::{Error as DaemonError, Frame, Registry, SessionId};
use orca_methods::{Deps, MethodRouter, WorkspaceCatalog};
use orca_mobile::{
    channels::CAPABILITY as BINARY_CHANNELS_CAPABILITY,
    device_key::{
        DEVICE_KEY_CAPABILITY, DEVICE_KEY_EPHEMERAL_CAPABILITY, DEVICE_LABEL_REFRESH_CAPABILITY,
        E2EE_V2_AES256GCM_CAPABILITY, E2EE_V2_TOKEN_CAPABILITIES_CAPABILITY,
    },
    store::PairingStore,
};
use orca_pty::{PtyEnvOptions, PtyOptions, ShellRequest, StartupDelivery};
use orca_rpc::{BinarySink, CallContext, Caller, Dispatch, RpcError, STREAM_QUEUE_CAPACITY};
use orca_state::ProfileStateStore;
use orca_terminal::OscEvent;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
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
    pub(crate) sessions: Registry,
    pub(crate) chats: orca_agents::claude::Sessions,
    methods: MethodRouter,
    catalog: WorkspaceCatalog,
    wrapper_dir: Option<PathBuf>,
    modes: Arc<Mutex<HashMap<SessionId, String>>>,
    subscriptions: Arc<Mutex<HashMap<String, ActiveSubscription>>>,
    binary_streams: Arc<Mutex<HashMap<String, (u32, SessionId)>>>,
    next_sub_seq: AtomicU64,
    next_stream_id: AtomicU32,
    /// Ticks after every settings write, whoever made it.
    pub(crate) settings_changed: tokio::sync::broadcast::Sender<()>,
    pairing: Option<Arc<PairingStore>>,
}

impl Orcad {
    pub async fn new(
        runtime_id: String,
        version: &'static str,
        state: Option<ProfileStateStore>,
        profile: Option<orca_methods::Profile>,
    ) -> Self {
        let mut deps = Deps::new(runtime_id.clone(), WorkspaceCatalog::new());
        if let Some(state) = state {
            match WorkspaceCatalog::from_state(state.clone()).await {
                Ok(catalog) => deps = Deps::new(runtime_id.clone(), catalog),
                Err(e) => tracing::warn!("workspace catalog unavailable: {e}"),
            }
            deps = deps.with_state(state);
        }
        if let Some(profile) = profile {
            deps.profile = profile;
        }
        let catalog = deps.catalog.clone();
        let mut methods = MethodRouter::new();
        orca_methods::register(&mut methods, deps);
        Self {
            runtime_id,
            version,
            sessions: Registry::default(),
            chats: Default::default(),
            methods,
            catalog,
            wrapper_dir: None,
            modes: Arc::default(),
            subscriptions: Arc::default(),
            binary_streams: Arc::default(),
            next_sub_seq: AtomicU64::new(1),
            next_stream_id: AtomicU32::new(1),
            settings_changed: tokio::sync::broadcast::Sender::new(4),
            pairing: None,
        }
    }

    pub fn with_pairing(mut self, store: Arc<PairingStore>) -> Self {
        self.pairing = Some(store);
        self
    }

    /// Folder for generated shell wrappers; without it shells start plain.
    pub fn with_shell_wrappers(mut self, dir: PathBuf) -> Self {
        self.wrapper_dir = Some(dir);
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

/// `env`, `envToDelete`, `command` and `shell` of a create request, checked for values that cannot spawn.
fn shell_request(p: &Value) -> Result<(ShellRequest, PtyEnvOptions), RpcError> {
    let invalid = |key: &str| RpcError::new("invalid_argument", format!("Invalid {key}"));
    let text = |key: &str| match &p[key] {
        Value::Null => Ok(None),
        Value::String(s) if !s.contains('\0') => Ok(Some(s.clone()).filter(|s| !s.is_empty())),
        _ => Err(invalid(key)),
    };
    let mut env = PtyEnvOptions {
        inherited: std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect(),
        ..Default::default()
    };
    match &p["env"] {
        Value::Null => {}
        Value::Object(map) => {
            for (key, value) in map {
                let value = value.as_str().ok_or_else(|| invalid("env"))?;
                if key.is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
                    return Err(invalid("env"));
                }
                env.requested.insert(key.clone(), value.to_owned());
            }
        }
        _ => return Err(invalid("env")),
    }
    match &p["envToDelete"] {
        Value::Null => {}
        Value::Array(keys) => {
            for key in keys {
                let key = key.as_str().ok_or_else(|| invalid("envToDelete"))?;
                env.delete.push(key.to_owned());
            }
        }
        _ => return Err(invalid("envToDelete")),
    }
    let mut request = ShellRequest {
        cwd: text("cwd")?.map(PathBuf::from),
        startup_command: text("command")?,
        ..Default::default()
    };
    // Like Electron, `shell` picks a Windows shell; other hosts use the login shell.
    if let Some(shell) = text("shell")?.filter(|_| cfg!(windows)) {
        let name = shell.to_ascii_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        if !matches!(
            name,
            "powershell" | "pwsh" | "cmd" | "wsl" | "bash" | "git-bash"
        ) {
            return Err(invalid("shell"));
        }
        request.shell_override = Some(format!("{name}.exe"));
    }
    Ok((request, env))
}

const SHELL_READY_TIMEOUT: Duration = Duration::from_secs(15);
/// The marker can precede the line editor's raw mode.
const READY_SETTLE: Duration = Duration::from_millis(30);

/// Type `input` once the shell is ready, or after the timeout when no marker arrives.
async fn type_when_ready(sessions: Registry, id: SessionId, input: Vec<u8>) {
    let Ok(mut attachment) = sessions.attach(id, Some(0)).await else {
        return;
    };
    let ready = async {
        while let Ok(Some(frame)) = attachment.recv().await {
            if let Frame::Output { events, .. } = frame
                && events.contains(&OscEvent::ShellReady)
            {
                tokio::time::sleep(READY_SETTLE).await;
                return;
            }
        }
    };
    if tokio::time::timeout(SHELL_READY_TIMEOUT, ready)
        .await
        .is_err()
    {
        tracing::warn!("terminal {id}: no shell-ready marker, typing the startup command anyway");
    }
    if let Err(e) = sessions.write(id, input).await {
        tracing::warn!("terminal {id}: startup command not delivered: {e}");
    }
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
        let (mut request, env) = shell_request(p)?;
        if request.cwd.is_none()
            && let Some(selector) = p["worktree"].as_str().filter(|s| !s.is_empty())
        {
            // A command must never run in the home folder because its workspace is unknown.
            let key = selector.strip_prefix("id:").unwrap_or(selector);
            let workspace = self
                .catalog
                .find_workspace(key)
                .or_else(|| self.catalog.find_workspace_by_path(Path::new(key)))
                .ok_or_else(|| {
                    RpcError::new(
                        "selector_not_found",
                        format!("Worktree not found: {selector}"),
                    )
                })?;
            request.cwd = Some(workspace.path);
        }
        request.wrapper_dir.clone_from(&self.wrapper_dir);
        let (cols, rows) = (dimension(p, "cols", 80)?, dimension(p, "rows", 24)?);
        let (opts, startup) =
            tokio::task::spawn_blocking(move || PtyOptions::from_shell(&request, &env, cols, rows))
                .await
                .map_err(|e| RpcError::new("internal_error", e.to_string()))?
                .map_err(|e| RpcError::new("terminal_error", e.to_string()))?;
        let title = opts
            .shell_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("shell")
            .to_owned();
        let id = self
            .sessions
            .create(opts, SCROLLBACK)
            .await
            .map_err(failure)?;
        match startup {
            StartupDelivery::Shell => {}
            StartupDelivery::Type(input) => {
                self.sessions.write(id, input).await.map_err(failure)?;
            }
            StartupDelivery::TypeWhenReady(input) => {
                tokio::spawn(type_when_ready(self.sessions.clone(), id, input));
            }
        }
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
        binary: Option<BinarySink>,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        let id = parse_handle(p)?;
        let use_binary = p["capabilities"]["terminalBinaryStream"] == 1 && binary.is_some();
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
        let subs = self.subscriptions.clone();
        let modes = self.modes.clone();
        let bin_streams = self.binary_streams.clone();
        let owner_conn = connection_id.to_owned();
        let owner_req = request_id.to_owned();
        if use_binary && let Some(sink) = binary {
            let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut map) = bin_streams.lock() {
                map.insert(owner_conn.clone(), (stream_id, id));
            }
            crate::binary_terminal::spawn(crate::binary_terminal::BinaryStreamArgs {
                attachment,
                sink,
                stream_id,
                session_id: id,
                initial_mode: mode,
                modes,
                bin_streams,
                sub_id,
                owner_conn,
                owner_req,
                cancel_rx,
                tx,
                release_sub: move |sid: &str, conn: &str, req: &str| {
                    if let Ok(mut map) = subs.lock()
                        && map
                            .get(sid)
                            .is_some_and(|e| e.connection_id == conn && e.request_id == req)
                    {
                        map.remove(sid);
                    }
                },
            });
            return Ok(rx);
        }
        let lines: Vec<String> = attachment
            .snapshot
            .snapshot_ansi
            .lines()
            .map(str::to_owned)
            .collect();
        let _ = tx.try_send(json!({
            "type": "scrollback", "lines": lines, "truncated": false,
            "serialized": attachment.snapshot.snapshot_ansi,
            "cols": attachment.snapshot.cols, "rows": attachment.snapshot.rows,
            "displayMode": mode, "seq": 0,
        }));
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
                                "type": "fit-override-changed", "mode": mode, "cols": cols, "rows": rows,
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

#[path = "desktop.rs"]
mod desktop;
impl Dispatch for Orcad {
    async fn desktop(
        &self,
        p: Value,
        r: impl tokio::io::AsyncRead + Unpin + Send,
        w: impl tokio::io::AsyncWrite + Unpin + Send,
        reply: impl FnOnce(Value) -> String + Send,
    ) -> Result<(), RpcError> {
        desktop::serve(self, p, r, w, reply).await
    }
    async fn call(&self, method: &str, params: Value, caller: Caller) -> Result<Value, RpcError> {
        self.call_with_context(method, params, caller, CallContext::default())
            .await
    }

    async fn call_with_context(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
        ctx: CallContext,
    ) -> Result<Value, RpcError> {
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
                "capabilities": [
                    "pairing.ticket-exchange.v1",
                    BINARY_CHANNELS_CAPABILITY,
                    DEVICE_KEY_CAPABILITY,
                    DEVICE_KEY_EPHEMERAL_CAPABILITY,
                    DEVICE_LABEL_REFRESH_CAPABILITY,
                    E2EE_V2_TOKEN_CAPABILITIES_CAPABILITY,
                    E2EE_V2_AES256GCM_CAPABILITY,
                ]
            })),
            "fullDiskAccessStatus" if matches!(caller, Caller::Desktop | Caller::LocalCli) => {
                tokio::task::spawn_blocking(|| json!(orca_os::macos_permissions::status()))
                    .await
                    .map_err(|_| RpcError::new("runtime_error", "Permission check failed"))
            }
            "host.platform" => to_value(&HostPlatformResult {
                platform: match std::env::consts::OS {
                    "macos" => "darwin",
                    "windows" => "win32",
                    other => other,
                }
                .into(),
            }),
            "pairing.exchangeTicket" => {
                if !ctx.is_token_auth {
                    return Err(RpcError::new("unauthorized", "unauthorized"));
                }
                self.exchange_ticket(&params, &caller)
            }
            "pairing.registerDeviceKey" => {
                crate::mobile::register_device_key(self.pairing.as_deref(), &params, &caller, &ctx)
            }
            "runtime.clientEvents.unsubscribe" => {
                Ok(json!({"unsubscribed": self.remove_subscription(&params)}))
            }
            m if m.starts_with("terminal.") || m.starts_with("session.tabs.") => {
                self.terminal(m, &params).await
            }
            _ => {
                let result = self.methods.dispatch(method, params, caller).await;
                if result.is_ok() && method.starts_with("settings.update") {
                    let _ = self.settings_changed.send(());
                }
                result
            }
        }
    }

    async fn subscribe(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
        connection_id: &str,
        request_id: &str,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        self.subscribe_with_binary(method, params, caller, connection_id, request_id, None)
            .await
    }

    async fn subscribe_with_binary(
        &self,
        method: &str,
        params: Value,
        _caller: Caller,
        connection_id: &str,
        request_id: &str,
        binary: Option<BinarySink>,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        match method {
            "terminal.subscribe" => {
                self.subscribe_terminal(&params, connection_id, request_id, binary)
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

    fn on_binary(&self, connection_id: &str, payload: &[u8]) {
        crate::binary_terminal::handle_input(
            &self.binary_streams,
            &self.sessions,
            connection_id,
            payload,
        );
    }

    fn on_connection_closed(&self, connection_id: &str) {
        if let Ok(mut map) = self.binary_streams.lock() {
            map.remove(connection_id);
        }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn held_command_is_typed_only_after_the_ready_marker() {
        let sessions = Registry::default();
        let script = "stty -echo; sleep 0.3; read -t 1 early; printf '\\033]777;orca-shell-ready\\007'; read late; echo \"[$early|$late]\"; sleep 5";
        let opts = PtyOptions {
            shell_path: "/bin/bash".into(),
            shell_args: vec!["-c".into(), script.into()],
            cwd: std::env::temp_dir(),
            env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
            cols: 80,
            rows: 24,
        };
        let id = sessions.create(opts, SCROLLBACK).await.expect("create");
        let mut view = sessions.attach(id, Some(0)).await.expect("attach");
        tokio::spawn(type_when_ready(sessions.clone(), id, b"go\r".to_vec()));
        let mut seen = String::new();
        while !seen.contains("[|go]") {
            let frame = tokio::time::timeout(Duration::from_secs(10), view.recv())
                .await
                .unwrap_or_else(|_| panic!("timeout: {seen:?}"));
            if let Ok(Some(Frame::Output { bytes, .. })) = frame {
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
        sessions.kill(id).await.expect("kill");
    }

    #[test]
    fn create_request_refuses_values_that_cannot_spawn() {
        for bad in [
            json!({"env": {"A=B": "x"}}),
            json!({"env": {"A": "x\0"}}),
            json!({"env": {"A": 1}}),
            json!({"command": "a\0"}),
            json!({"command": ["a"]}),
        ] {
            assert!(shell_request(&bad).is_err(), "{bad}");
        }
    }
}
