//! Runtime RPC admission, transport and publication.
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, RwLock},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, mpsc};
pub mod desktop;
mod e2ee;
mod server;
pub use orca_mobile::desktop::HostKeys;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::secure;
mod ws;
pub use server::Server;

pub const DEFAULT_WS_PORT: u16 = 6768;
pub const DEV_PINNED_WS_PORT: u16 = 6769;
pub const WS_FALLBACK_LADDER_SIZE: u16 = 31;
/// Per-subscriber bounded stream queue depth before evicting a slow consumer.
pub const STREAM_QUEUE_CAPACITY: usize = 64;

/// Deterministic WebSocket fallback ports matching `wsFallbackPortLadder` in TS.
pub fn ws_fallback_port_ladder(preferred_port: u16) -> Vec<u16> {
    if preferred_port == 0 {
        return Vec::new();
    }
    let last = preferred_port.saturating_add(WS_FALLBACK_LADDER_SIZE);
    ((preferred_port.saturating_add(1))..=last)
        .filter(|&port| port != DEV_PINNED_WS_PORT)
        .collect()
}

// TODO(T02): move wire types to orca-core.
#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    Mobile,
    Runtime { desktop_control: bool },
    BotShare { bot_id: String, account_id: String },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub scope: Scope,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Caller {
    LocalCli,
    Desktop,
    Agent(String),
    Paired(Device),
}
#[derive(Serialize, Debug)]
pub struct RpcError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}
impl RpcError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct CallContext {
    pub transcript_hash_b64: Option<String>,
    pub is_token_auth: bool,
    pub client_capabilities: Vec<String>,
}

#[derive(Clone)]
pub struct BinarySink {
    channel: u32,
    tx: mpsc::Sender<Vec<u8>>,
}

impl BinarySink {
    pub fn new(channel: u32, tx: mpsc::Sender<Vec<u8>>) -> Self {
        Self { channel, tx }
    }

    pub fn channel(&self) -> u32 {
        self.channel
    }

    /// Wraps `payload` in a `0x6d` Data channel frame and queues it for sealing.
    pub fn send(&self, payload: &[u8]) -> bool {
        let Some(frame) = orca_mobile::channels::wrap_outbound(self.channel, payload) else {
            return false;
        };
        self.tx.try_send(frame).is_ok()
    }
}

pub enum DeviceKeyLookup {
    Found {
        device: Device,
        device_public_key_b64: String,
    },
    Unknown,
    NotKeyed,
    Refused,
    Unavailable,
}

pub trait Dispatch: Send + Sync + 'static {
    fn desktop(
        &self,
        _params: Value,
        _reader: impl tokio::io::AsyncRead + Unpin + Send,
        _writer: impl tokio::io::AsyncWrite + Unpin + Send,
        _reply: impl FnOnce(Value) -> String + Send,
    ) -> impl Future<Output = Result<(), RpcError>> + Send {
        async {
            Err(RpcError::new(
                "method_not_found",
                "Local terminals unavailable",
            ))
        }
    }
    fn call(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
    ) -> impl Future<Output = Result<Value, RpcError>> + Send;
    /// Same as `call` with per-connection E2EE context (transcript hash, auth kind, capabilities).
    fn call_with_context(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
        _ctx: CallContext,
    ) -> impl Future<Output = Result<Value, RpcError>> + Send {
        self.call(method, params, caller)
    }
    /// Subscribe to a streaming RPC method over WebSocket.
    /// Closing the returned receiver signals cancellation/disconnect to the producer.
    fn subscribe(
        &self,
        method: &str,
        _params: Value,
        _caller: Caller,
        _connection_id: &str,
        _request_id: &str,
    ) -> impl Future<Output = Result<mpsc::Receiver<Value>, RpcError>> + Send {
        let method = method.to_owned();
        async move {
            Err(RpcError::new(
                "method_not_supported",
                format!("Method {method} is not supported"),
            ))
        }
    }
    /// Subscribe with an optional binary channel sink when the request named `binaryChannel`.
    fn subscribe_with_binary(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
        connection_id: &str,
        request_id: &str,
        _binary: Option<BinarySink>,
    ) -> impl Future<Output = Result<mpsc::Receiver<Value>, RpcError>> + Send {
        self.subscribe(method, params, caller, connection_id, request_id)
    }
    /// Called with an authenticated inbound binary payload routed to `connection_id`.
    fn on_binary(&self, _connection_id: &str, _payload: &[u8]) {}
    /// Called when a WebSocket connection or binary channel closes so handlers release subscriptions.
    fn on_connection_closed(&self, _connection_id: &str) {}
    /// T17 must authorize the target resource for each share rule.
    fn allow_share(&self, _device: &Device, _rule: &str, _method: &str, _params: &Value) -> bool {
        false
    }
}
// TODO(T06): SQLite implementation preserving unreadable credentials.
pub trait DeviceRegistry: Send + Sync {
    fn authenticate(&self, token: &str) -> Option<Device>;
    /// Returns `None` when this host does not accept device-key authentication (`bad_auth`).
    fn lookup_device_key(&self, _device_id: &str) -> Option<DeviceKeyLookup> {
        None
    }
    /// Called after a valid device-key authentication succeeds (e.g. to retire a forked ticket).
    fn on_device_key_authenticated(&self, _device_id: &str) {}
}
#[derive(Default)]
pub struct MemoryRegistry(RwLock<HashMap<[u8; 32], Device>>);
pub fn token() -> io::Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("random source unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
impl MemoryRegistry {
    pub fn pair(&self, scope: Scope) -> io::Result<(Device, String)> {
        let d = Device {
            id: uuid::Uuid::new_v4().to_string(),
            scope,
        };
        let t = token()?;
        self.0
            .write()
            .map_err(|_| io::Error::other("registry unavailable"))?
            .insert(Sha256::digest(&t).into(), d.clone());
        Ok((d, t))
    }
    pub fn revoke(&self, id: &str) -> io::Result<()> {
        self.0
            .write()
            .map_err(|_| io::Error::other("registry unavailable"))?
            .retain(|_, d| d.id != id);
        Ok(())
    }
}
impl DeviceRegistry for MemoryRegistry {
    fn authenticate(&self, t: &str) -> Option<Device> {
        let key: [u8; 32] = Sha256::digest(t).into();
        self.0.read().ok()?.get(&key).cloned()
    }
}
// TODO(T18): seal frames and multiplex binary channels.
pub struct BinaryChannelFrame {
    pub channel: std::num::NonZeroU32,
    pub close: bool,
    pub payload: Vec<u8>,
}
pub enum E2eeFrame {
    Hello(Value),
    Ready(Value),
    Text(String),
    Binary(Vec<u8>),
}

type Rule = (&'static str, &'static str, bool, bool, bool, &'static str);
static RULES: &[Rule] = include!(concat!(env!("OUT_DIR"), "/rules.rs"));
const MAX: usize = 1 << 20;

pub(crate) enum DispatchOutcome {
    Reply(String),
    Stream {
        id: String,
        rx: mpsc::Receiver<Value>,
    },
}

struct State<D> {
    id: String,
    secret: String,
    devices: Arc<dyn DeviceRegistry>,
    mobile: Option<Arc<HostKeys>>,
    dispatch: D,
    pools: [Semaphore; 5],
}
fn field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty())
}
pub(crate) fn error(id: &str, runtime: &str, e: RpcError) -> Value {
    json!({"id":id,"ok":false,"error":e,"_meta":{"runtimeId":runtime}})
}
pub(crate) fn stream_frame(id: &str, runtime: &str, result: Value) -> String {
    json!({"id":id,"ok":true,"result":result,"streaming":true,"_meta":{"runtimeId":runtime}})
        .to_string()
}
impl<D: Dispatch> State<D> {
    fn authenticate_local(&self, v: &Value) -> Result<(), RpcError> {
        let t = field(v, "authToken")
            .ok_or_else(|| RpcError::new("unauthorized", "Missing auth token"))?;
        if !bool::from(t.as_bytes().ct_eq(self.secret.as_bytes())) {
            return Err(RpcError::new("unauthorized", "Invalid auth token"));
        }
        Ok(())
    }
    fn finalize_reply(&self, id: &str, result: Result<Value, RpcError>) -> String {
        let response = match result {
            Ok(result) => json!({"id":id,"ok":true,"result":result,"_meta":{"runtimeId":self.id}}),
            Err(e) => error(id, &self.id, e),
        }
        .to_string();
        if response.len() > 4 * MAX {
            error(
                id,
                &self.id,
                RpcError::new("reply_too_large", "RPC reply exceeds the maximum size"),
            )
            .to_string()
        } else {
            response
        }
    }

    async fn request(
        &self,
        bytes: &[u8],
        binding: Option<&mut Option<String>>,
        out: &mpsc::Sender<String>,
    ) -> String {
        match self.request_ws(bytes, binding, out, "local", false).await {
            DispatchOutcome::Reply(line) => line,
            DispatchOutcome::Stream { id, .. } => self.finalize_reply(
                &id,
                Err(RpcError::new(
                    "method_not_supported",
                    "Method requires a streaming transport",
                )),
            ),
        }
    }

    async fn request_ws(
        &self,
        bytes: &[u8],
        binding: Option<&mut Option<String>>,
        out: &mpsc::Sender<String>,
        connection_id: &str,
        e2ee: bool,
    ) -> DispatchOutcome {
        self.request_ws_ext(
            bytes,
            binding,
            None,
            CallContext::default(),
            None,
            out,
            connection_id,
            e2ee,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn request_ws_ext(
        &self,
        bytes: &[u8],
        binding: Option<&mut Option<String>>,
        pre_auth: Option<&Device>,
        call_ctx: CallContext,
        binary_sink: Option<BinarySink>,
        out: &mpsc::Sender<String>,
        connection_id: &str,
        e2ee: bool,
    ) -> DispatchOutcome {
        let parsed = serde_json::from_slice::<Value>(bytes);
        let v = parsed.as_ref().unwrap_or(&Value::Null);
        let id = field(v, "id").unwrap_or("unknown");
        if parsed.is_err() {
            return DispatchOutcome::Reply(self.finalize_reply(
                id,
                Err(RpcError::new("bad_request", "Invalid JSON request")),
            ));
        }
        match self
            .admit(
                v,
                binding,
                pre_auth,
                call_ctx,
                binary_sink,
                out,
                connection_id,
                e2ee,
            )
            .await
        {
            Ok(DispatchOutcome::Stream { id, rx }) => DispatchOutcome::Stream { id, rx },
            Ok(DispatchOutcome::Reply(line)) => DispatchOutcome::Reply(line),
            Err(e) => DispatchOutcome::Reply(self.finalize_reply(id, Err(e))),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn admit(
        &self,
        v: &Value,
        binding: Option<&mut Option<String>>,
        pre_auth: Option<&Device>,
        call_ctx: CallContext,
        binary_sink: Option<BinarySink>,
        out: &mpsc::Sender<String>,
        connection_id: &str,
        e2ee: bool,
    ) -> Result<DispatchOutcome, RpcError> {
        let id =
            field(v, "id").ok_or_else(|| RpcError::new("bad_request", "Missing request id"))?;
        let method =
            field(v, "method").ok_or_else(|| RpcError::new("bad_request", "Missing RPC method"))?;
        let ws = binding.is_some();
        let caller = if let Some(device) = pre_auth {
            if let Some(bound) = binding {
                if bound.as_ref().is_some_and(|b| b != &device.id) {
                    return Err(RpcError::new("unauthorized", "Device token mismatch"));
                }
                *bound = Some(device.id.clone());
            }
            Caller::Paired(device.clone())
        } else if let Some(bound) = binding {
            let t = field(v, "deviceToken")
                .ok_or_else(|| RpcError::new("unauthorized", "Missing device token"))?;
            let device = self
                .devices
                .authenticate(t)
                .ok_or_else(|| RpcError::new("unauthorized", "Invalid device token"))?;
            if !e2ee && self.mobile.is_some() && device.scope == Scope::Mobile {
                return Err(RpcError::new(
                    "forbidden",
                    "E2EE v2 required for mobile devices",
                ));
            }
            if bound.as_ref().is_some_and(|b| b != &device.id) {
                return Err(RpcError::new("unauthorized", "Device token mismatch"));
            }
            *bound = Some(device.id.clone());
            Caller::Paired(device)
        } else {
            self.authenticate_local(v)?;
            Caller::LocalCli
        };
        if v.get(orca_mobile::channels::REQUEST_FIELD).is_some() && binary_sink.is_none() {
            return Err(RpcError::new(
                "bad_request",
                "Binary channels are not available on this connection.",
            ));
        }
        let rule = RULES
            .binary_search_by_key(&method, |r| r.0)
            .ok()
            .map(|i| RULES[i]);
        if let Caller::Paired(d) = &caller {
            let allowed = match &d.scope {
                Scope::Mobile => rule.is_some_and(|r| r.2),
                Scope::Runtime { desktop_control } => rule.is_none_or(|r| match r.1 {
                    "workspace" | "settings-write" | "accounts-admin" | "skills-admin"
                    | "host-admin" | "device-self" => true,
                    "desktop-control" => *desktop_control,
                    _ => false,
                }),
                Scope::BotShare { .. } => rule.is_some_and(|r| {
                    r.3 && self.dispatch.allow_share(d, r.5, method, &v["params"])
                }),
            };
            if !allowed {
                return Err(RpcError::new(
                    "forbidden",
                    format!("Method '{method}' is not available to this client"),
                ));
            }
        }
        let rule = rule.ok_or_else(|| {
            RpcError::new("method_not_found", format!("Unknown method: {method}"))
        })?;
        let is_stream = rule.4;
        if is_stream && !ws {
            return Err(RpcError::new(
                "method_not_supported",
                format!("Method {method} requires a streaming transport"),
            ));
        }
        if !v["executionHost"].is_null() {
            return Err(RpcError::new("invalid_argument", "Invalid executionHost"));
        }
        let p = &v["params"];
        if is_stream {
            let rx = self
                .dispatch
                .subscribe_with_binary(method, p.clone(), caller, connection_id, id, binary_sink)
                .await?;
            return Ok(DispatchOutcome::Stream {
                id: id.to_owned(),
                rx,
            });
        }
        let classes: &[usize] = match method {
            "agent.wait" => &[1],
            "orchestration.ask" => &[0, 2, 3],
            "browser.clientHost.attach" => &[0, 2, 4],
            "terminal.wait" | "orchestration.workerStart" => &[0],
            "worktree.rm" if p["destroyHost"] == true => &[0],
            "terminal.send" if p["agentPrompt"] == true => &[0],
            "orchestration.check" if p["wait"] == true => &[0],
            "agent.launch" | "agent.launchReplay"
                if p.get("prompt").is_some() || p["target"]["kind"] == "create-worktree" =>
            {
                &[0]
            }
            "orchestration.dispatch"
                if p["inject"] == true
                    && p["to"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("orca_session_id:")) =>
            {
                &[0]
            }
            _ => &[],
        };
        let _permits = classes
            .iter()
            .map(|i| {
                self.pools[*i].try_acquire().map_err(|_| {
                    RpcError::new(
                        "runtime_busy",
                        "long-poll capacity reached; retry with backoff",
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let call = self
            .dispatch
            .call_with_context(method, p.clone(), caller, call_ctx);
        tokio::pin!(call);
        let result = loop {
            tokio::select! {
                r = &mut call => break r,
                _ = tokio::time::sleep(Duration::from_secs(10)), if !ws && classes.first() == Some(&0) => {
                    if out.try_send(r#"{"_keepalive":true}"#.into()).is_err() {
                        return Err(RpcError::new("runtime_busy", "slow client"));
                    }
                }
            }
        };
        Ok(DispatchOutcome::Reply(self.finalize_reply(id, result)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_ladder_matches_ts_and_skips_6769() {
        assert_eq!(ws_fallback_port_ladder(0), Vec::<u16>::new());
        let ladder = ws_fallback_port_ladder(DEFAULT_WS_PORT);
        assert!(!ladder.contains(&DEV_PINNED_WS_PORT));
        assert_eq!(ladder.first(), Some(&6770));
        assert_eq!(
            ladder.last(),
            Some(&(DEFAULT_WS_PORT + WS_FALLBACK_LADDER_SIZE))
        );
        assert_eq!(ladder.len(), (WS_FALLBACK_LADDER_SIZE - 1) as usize);
    }
}
pub mod local_client;
