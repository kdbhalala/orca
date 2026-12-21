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
mod server;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
mod ws;
pub use server::Server;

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
pub trait Dispatch: Send + Sync + 'static {
    fn call(
        &self,
        method: &str,
        params: Value,
        caller: Caller,
    ) -> impl Future<Output = Result<Value, RpcError>> + Send;
    /// T17 must authorize the target resource for each share rule.
    fn allow_share(&self, _device: &Device, _rule: &str, _method: &str, _params: &Value) -> bool {
        false
    }
}
// TODO(T06): SQLite implementation preserving unreadable credentials.
pub trait DeviceRegistry: Send + Sync {
    fn authenticate(&self, token: &str) -> Option<Device>;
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
struct State<D> {
    id: String,
    secret: String,
    devices: Arc<dyn DeviceRegistry>,
    dispatch: D,
    pools: [Semaphore; 5],
}
fn field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty())
}
pub(crate) fn error(id: &str, runtime: &str, e: RpcError) -> Value {
    json!({"id":id,"ok":false,"error":e,"_meta":{"runtimeId":runtime}})
}
impl<D: Dispatch> State<D> {
    async fn request(
        &self,
        bytes: &[u8],
        binding: Option<&mut Option<String>>,
        out: &mpsc::Sender<String>,
    ) -> String {
        let parsed = serde_json::from_slice::<Value>(bytes);
        let v = parsed.as_ref().unwrap_or(&Value::Null);
        let id = field(v, "id").unwrap_or("unknown");
        let result = if parsed.is_err() {
            Err(RpcError::new("bad_request", "Invalid JSON request"))
        } else {
            self.admit(v, binding, out).await
        };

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

    async fn admit(
        &self,
        v: &Value,
        binding: Option<&mut Option<String>>,
        out: &mpsc::Sender<String>,
    ) -> Result<Value, RpcError> {
        if field(v, "id").is_none() {
            return Err(RpcError::new("bad_request", "Missing request id"));
        }
        let method =
            field(v, "method").ok_or_else(|| RpcError::new("bad_request", "Missing RPC method"))?;
        let ws = binding.is_some();
        let caller = if let Some(bound) = binding {
            let t = field(v, "deviceToken")
                .ok_or_else(|| RpcError::new("unauthorized", "Missing device token"))?;
            let device = self
                .devices
                .authenticate(t)
                .ok_or_else(|| RpcError::new("unauthorized", "Invalid device token"))?;
            if bound.as_ref().is_some_and(|b| b != &device.id) {
                return Err(RpcError::new("unauthorized", "Device token mismatch"));
            }
            *bound = Some(device.id.clone());
            Caller::Paired(device)
        } else {
            let t = field(v, "authToken")
                .ok_or_else(|| RpcError::new("unauthorized", "Missing auth token"))?;
            if !bool::from(t.as_bytes().ct_eq(self.secret.as_bytes())) {
                return Err(RpcError::new("unauthorized", "Invalid auth token"));
            }
            Caller::LocalCli
        };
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
        if rule.4 && !ws {
            return Err(RpcError::new(
                "method_not_supported",
                format!("Method {method} requires a streaming transport"),
            ));
        }
        if !v["executionHost"].is_null() {
            return Err(RpcError::new("invalid_argument", "Invalid executionHost"));
        }
        let p = &v["params"];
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
        let call = self.dispatch.call(method, p.clone(), caller);
        tokio::pin!(call);
        loop {
            tokio::select! {r=&mut call=>return r,_=tokio::time::sleep(Duration::from_secs(10)),if !ws&&classes.first()==Some(&0)=>{if out.try_send(r#"{"_keepalive":true}"#.into()).is_err(){return Err(RpcError::new("runtime_busy","slow client"))}}}
        }
    }
}
