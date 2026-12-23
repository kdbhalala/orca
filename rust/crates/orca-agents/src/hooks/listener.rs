//! Loopback HTTP listener with the wire contract of `server-lifecycle.ts`: same routes, token
//! header, metadata headers, body cap, request timeout and replies. Never logs bodies or tokens.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{CONTENT_TYPE, HeaderMap};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::Value;
use subtle::ConstantTimeEq as _;

use super::events::{HookEvent, Provider};
use crate::status::contracts::json_within;

pub const HOOK_BODY_MAX_BYTES: usize = 1_000_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const PANE_KEY_MAX: usize = 200;
const PROTOCOL_VERSION: &str = "1";
const TRANSPORT: &str = "raw-json-v1";

type Target = Arc<dyn Fn(HookEvent) + Send + Sync>;
type Panes = Arc<Mutex<HashMap<String, Target>>>;

pub struct HookListener {
    port: u16,
    token: String,
    dir: PathBuf,
    panes: Panes,
    accept: tokio::task::JoinHandle<()>,
}

/// Holds a terminal's pane key open; dropping it refuses further events.
pub struct HookPaneRegistration {
    key: String,
    target: Target,
    panes: Panes,
}

impl HookPaneRegistration {
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Takes the identity a surviving shell was started with.
    pub fn rebind(&mut self, key: &str) {
        if key.is_empty() || key.len() > PANE_KEY_MAX || key == self.key {
            return;
        }
        let mut panes = self.panes.lock().unwrap_or_else(PoisonError::into_inner);
        // Never take over another terminal's identity.
        if panes.contains_key(key) {
            return;
        }
        panes.remove(&self.key);
        key.clone_into(&mut self.key);
        panes.insert(self.key.clone(), Arc::clone(&self.target));
    }
}

impl Drop for HookPaneRegistration {
    fn drop(&mut self) {
        self.panes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl HookListener {
    /// Binds `127.0.0.1` and publishes the endpoint file under `data_dir/agent-hooks`.
    /// Must be called inside a tokio runtime.
    pub fn start(data_dir: &Path) -> io::Result<Self> {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        socket.set_nonblocking(true)?;
        let port = socket.local_addr()?.port();
        let token = uuid::Uuid::new_v4().to_string();
        let dir = data_dir.join("agent-hooks");
        publish(&dir, port, &token)?;
        let socket = tokio::net::TcpListener::from_std(socket)?;
        let panes = Panes::default();
        let accept = tokio::spawn(accept(socket, token.clone(), Arc::clone(&panes)));
        Ok(Self {
            port,
            token,
            dir,
            panes,
            accept,
        })
    }

    /// Issues a fresh pane identity whose events go to `target`.
    pub fn register(
        &self,
        target: impl Fn(HookEvent) + Send + Sync + 'static,
    ) -> HookPaneRegistration {
        let key = format!("{}:{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let target: Target = Arc::new(target);
        self.panes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), Arc::clone(&target));
        HookPaneRegistration {
            key,
            target,
            panes: Arc::clone(&self.panes),
        }
    }

    /// The `ORCA_AGENT_HOOK_*` variables for a new terminal.
    #[must_use]
    pub fn pty_env(&self) -> [(&'static str, String); 7] {
        [
            ("ORCA_AGENT_HOOK_PORT", self.port.to_string()),
            ("ORCA_AGENT_HOOK_TOKEN", self.token.clone()),
            ("ORCA_AGENT_HOOK_ENV", "production".to_owned()),
            ("ORCA_AGENT_HOOK_VERSION", PROTOCOL_VERSION.to_owned()),
            ("ORCA_AGENT_HOOK_TRANSPORT", TRANSPORT.to_owned()),
            ("ORCA_AGENT_HOOK_OPENCODE_TUI", "1".to_owned()),
            (
                "ORCA_AGENT_HOOK_ENDPOINT",
                self.endpoint_file().to_string_lossy().into_owned(),
            ),
        ]
    }

    #[must_use]
    pub fn endpoint_file(&self) -> PathBuf {
        self.dir.join(if cfg!(windows) {
            "endpoint.cmd"
        } else {
            "endpoint.env"
        })
    }

    /// Removes the endpoint files, unless a newer listener has replaced them.
    pub fn remove_endpoint(&self) {
        let ours = std::fs::read_to_string(self.endpoint_file())
            .is_ok_and(|text| text.contains(&self.token));
        if ours {
            let _ = std::fs::remove_file(self.endpoint_file());
            let _ = std::fs::remove_file(self.dir.join("endpoint.curl"));
        }
    }
}

impl Drop for HookListener {
    fn drop(&mut self) {
        self.accept.abort();
        self.remove_endpoint();
    }
}

fn publish(dir: &Path, port: u16, token: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    // Spool replay is not ported, and pane caches belong to the previous run.
    let _ = std::fs::remove_dir_all(dir.join("spool"));
    let _ = std::fs::remove_dir_all(dir.join("hook-metadata"));
    let (prefix, eol, name) = if cfg!(windows) {
        ("set ", "\r\n", "endpoint.cmd")
    } else {
        ("", "\n", "endpoint.env")
    };
    let curl = format!("header = \"X-Orca-Agent-Hook-Token: {token}\"{eol}");
    write_private(dir, "endpoint.curl", &curl)?;
    let mut lines: Vec<String> = [
        ("PORT", port.to_string()),
        ("TOKEN", token.to_owned()),
        ("ENV", "production".to_owned()),
        ("VERSION", PROTOCOL_VERSION.to_owned()),
        ("TRANSPORT", TRANSPORT.to_owned()),
        ("OPENCODE_TUI", "1".to_owned()),
    ]
    .iter()
    .map(|(key, value)| format!("{prefix}ORCA_AGENT_HOOK_{key}={value}"))
    .collect();
    if cfg!(windows) {
        lines.push("set \"ORCA_AGENT_HOOK_CURL_CONFIG=%~dp0endpoint.curl\"".to_owned());
    }
    lines.push(String::new());
    write_private(dir, name, &lines.join(eol))
}

fn write_private(dir: &Path, name: &str, content: &str) -> io::Result<()> {
    use std::io::Write as _;
    let tmp = dir.join(format!(".endpoint-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = options
        .open(&tmp)
        .and_then(|mut file| file.write_all(content.as_bytes()))
        .and_then(|()| std::fs::rename(&tmp, dir.join(name)));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

async fn accept(socket: tokio::net::TcpListener, token: String, panes: Panes) {
    let token: Arc<str> = token.into();
    loop {
        let Ok((stream, _)) = socket.accept().await else {
            // Out of descriptors: wait instead of spinning.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let _ = stream.set_nodelay(true);
        let (token, panes) = (Arc::clone(&token), Arc::clone(&panes));
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| {
                handle(request, Arc::clone(&token), Arc::clone(&panes))
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(REQUEST_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

fn reply(status: StatusCode) -> Response<Empty<Bytes>> {
    let mut response = Response::new(Empty::new());
    *response.status_mut() = status;
    response
}

/// An error closes the connection without a reply, as for an oversized or stalled body.
async fn handle(
    request: Request<Incoming>,
    token: Arc<str>,
    panes: Panes,
) -> io::Result<Response<Empty<Bytes>>> {
    if request.method() != Method::POST {
        return Ok(reply(StatusCode::NOT_FOUND));
    }
    let given = request.headers().get("x-orca-agent-hook-token");
    if !given.is_some_and(|v| bool::from(v.as_bytes().ct_eq(token.as_bytes()))) {
        return Ok(reply(StatusCode::FORBIDDEN));
    }
    let path = request.uri().path();
    let provider = match path {
        "/hook/claude" => Some(Provider::Claude),
        "/hook/codex" => Some(Provider::Codex),
        // Installed scripts of other agents and the statusline get today's reply and no effect.
        "/statusline/claude" => None,
        _ if path.starts_with("/hook/") => None,
        _ => return Ok(reply(StatusCode::NOT_FOUND)),
    };
    let (head, body) = request.into_parts();
    let body = tokio::time::timeout(
        REQUEST_TIMEOUT,
        Limited::new(body, HOOK_BODY_MAX_BYTES).collect(),
    )
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?
    .to_bytes();
    if let Some(provider) = provider
        && let Some((pane_key, payload)) = envelope(&head.headers, &body)
    {
        let target = panes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&pane_key)
            .map(Arc::clone);
        if let Some(target) = target {
            target(HookEvent { provider, payload });
        }
    }
    // Permission requests are not held: the neutral reply leaves the agent to ask as usual.
    Ok(reply(StatusCode::NO_CONTENT))
}

fn parse_json(text: &str) -> Option<Value> {
    let text = text.trim_start_matches('\u{feff}');
    json_within(text, 128 * 1024, 64)
        .then(|| serde_json::from_str(text).ok())
        .flatten()
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn decode(value: &str) -> Option<String> {
    let bytes = STANDARD_NO_PAD.decode(value.trim_end_matches('=')).ok()?;
    String::from_utf8(bytes).ok()
}

/// The pane key, tab id and hook payload from either transport: raw JSON with metadata headers,
/// or a form body. `None` when malformed or the identity does not agree with itself.
fn envelope(headers: &HeaderMap, body: &[u8]) -> Option<(String, Value)> {
    let body = std::str::from_utf8(body).ok()?;
    let base64 = header(headers, "x-orca-agent-hook-meta-encoding")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("base64"));
    let field = |name: &str| {
        header(headers, name).and_then(|v| {
            if base64 {
                decode(v)
            } else {
                Some(v.to_owned())
            }
        })
    };
    let packed = base64
        .then(|| header(headers, "x-orca-agent-hook-meta").and_then(decode))
        .flatten()
        .and_then(|meta| {
            let fields: Vec<&str> = meta.split('\x1f').collect();
            (fields.len() == 6).then(|| (fields[0].to_owned(), fields[1].to_owned()))
        });
    let (mut pane, mut tab) = packed.unwrap_or_else(|| {
        (
            field("x-orca-pane-key").unwrap_or_default(),
            field("x-orca-tab-id").unwrap_or_default(),
        )
    });
    let is_form = header(headers, CONTENT_TYPE.as_str())
        .is_some_and(|v| v.contains("application/x-www-form-urlencoded"));
    let payload = if is_form {
        let mut form = parse_form(body);
        pane = form.remove("paneKey").unwrap_or(pane);
        tab = form.remove("tabId").unwrap_or(tab);
        parse_json(&form.remove("payload")?)?
    } else if pane.is_empty() {
        // The JSON envelope form carries identity beside the payload.
        let mut record = parse_json(body)?;
        pane = record.get("paneKey")?.as_str()?.to_owned();
        tab = record
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let payload = record.get_mut("payload")?.take();
        match payload.as_str() {
            Some(text) => parse_json(text)?,
            None => payload,
        }
    } else {
        parse_json(body)?
    };
    let pane = pane.trim();
    let tab = tab.trim();
    let agrees = tab.is_empty() || pane.split_once(':').is_some_and(|(t, _)| t == tab);
    (payload.is_object() && !pane.is_empty() && pane.len() <= PANE_KEY_MAX && agrees)
        .then(|| (pane.to_owned(), payload))
}

fn parse_form(body: &str) -> HashMap<&str, String> {
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| matches!(*key, "paneKey" | "tabId" | "payload"))
        .map(|(key, value)| (key, percent_decode(value)))
        .collect()
}

fn percent_decode(value: &str) -> String {
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let mut rest = bytes.clone();
                let hex = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16));
                match (hex(rest.next()), hex(rest.next())) {
                    (Some(high), Some(low)) => {
                        out.push((high * 16 + low) as u8);
                        bytes = rest;
                    }
                    _ => out.push(b'%'),
                }
            }
            _ => out.push(byte),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
