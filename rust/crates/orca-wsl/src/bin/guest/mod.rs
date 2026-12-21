use orca_wsl::{Frame, READY};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    io::{self, Write},
    net::TcpListener,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
mod files;
mod hooks;

#[derive(Default)]
struct Relay {
    seq: u32,
    ack: u32,
    cache: VecDeque<Value>,
    views: HashMap<u32, std::sync::mpsc::Sender<Value>>,
}
type Shared = Arc<Mutex<Relay>>;
impl Relay {
    fn send(&mut self, value: Option<Value>) -> io::Result<()> {
        self.seq = self.seq.wrapping_add(1);
        Frame {
            seq: self.seq,
            ack: self.ack,
            data: value.map(|v| serde_json::to_vec(&v)).transpose()?,
        }
        .write(io::stdout().lock())
    }
    fn notify(&mut self, event: &Value) -> io::Result<()> {
        self.send(Some(
            json!({"jsonrpc":"2.0","method":"agent.hook","params":event}),
        ))
    }
    fn replay(&mut self) -> io::Result<Value> {
        for i in 0..self.cache.len() {
            let mut event = self.cache[i].clone();
            event["isReplay"] = true.into();
            self.notify(&event)?;
        }
        Ok(json!({"replayed":self.cache.len()}))
    }
}
fn lock(shared: &Shared) -> io::Result<std::sync::MutexGuard<'_, Relay>> {
    shared.lock().map_err(|_| io::Error::other("relay stopped"))
}

// src/wsl-guest/wsl-agent-hook-relay.ts:29-35,59-66,85-134
pub fn run() -> io::Result<()> {
    let home = PathBuf::from(env::var("HOME").map_err(io::Error::other)?);
    let token = env::var("ORCA_AGENT_HOOK_TOKEN").map_err(io::Error::other)?;
    let preferred = env::var("ORCA_AGENT_HOOK_PORT")
        .map_err(io::Error::other)?
        .parse::<u16>()
        .map_err(io::Error::other)?;
    if !home.is_absolute()
        || preferred == 0
        || token.is_empty()
        || !token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_+=./".contains(&c))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let key = env::var("ORCA_WSL_HOOK_INSTANCE")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let key = if key.is_empty()
        || key.len() > 64
        || key.starts_with('-')
        || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        format!("port{preferred}")
    } else {
        key
    };
    let listener = TcpListener::bind(("127.0.0.1", preferred)).or_else(|e| {
        if e.kind() == io::ErrorKind::AddrInUse {
            TcpListener::bind(("127.0.0.1", 0))
        } else {
            Err(e)
        }
    })?;
    let port = listener.local_addr()?.port();
    let dir = home
        .join(".orca-wsl/agent-hooks")
        .join(format!("instance-{key}"));
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let temp = dir.join(format!(".endpoint-{}", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    writeln!(
        f,
        "ORCA_AGENT_HOOK_PORT={port}\nORCA_AGENT_HOOK_TOKEN={token}\nORCA_AGENT_HOOK_ENV=remote\nORCA_AGENT_HOOK_VERSION=1\nORCA_AGENT_HOOK_TRANSPORT=raw-json-v1\nORCA_AGENT_HOOK_OPENCODE_TUI=1"
    )?;
    fs::rename(temp, dir.join("endpoint.env"))?;
    let shared = Shared::default();
    io::stdout().write_all(READY)?;
    io::stdout().flush()?;
    let listener = Arc::new(listener);
    for _ in 0..4 {
        let hooks = shared.clone();
        let listener = listener.clone();
        let token = token.clone();
        thread::Builder::new().spawn(move || {
            while let Ok((mut socket, _)) = listener.accept() {
                let limit = Some(Duration::from_secs(3));
                if socket.set_read_timeout(limit).is_err()
                    || socket.set_write_timeout(limit).is_err()
                {
                    continue;
                }
                let status =
                    hooks::receive(&mut socket, &token, &hooks).unwrap_or("400 Bad Request");
                if !status.is_empty() {
                    let _ = write!(
                        socket,
                        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                }
            }
        })?;
    }
    let ping = shared.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(5));
            if lock(&ping).and_then(|mut r| r.send(None)).is_err() {
                std::process::exit(1)
            }
        }
    });
    let mut input = io::stdin().lock();
    loop {
        let frame = match Frame::read(&mut input) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            other => other?,
        };
        lock(&shared)?.ack = frame.seq;
        let Some(data) = frame.data else { continue };
        let req: Value = serde_json::from_slice(&data)?;
        let Some(id) = req.get("id") else { continue };
        if req.get("method").is_none() {
            let mut relay = lock(&shared)?;
            if let Some(key) = id.as_u64().and_then(|n| u32::try_from(n).ok())
                && let Some(tx) = relay.views.remove(&key)
            {
                let _ = tx.send(req.get("result").cloned().unwrap_or(json!({})));
            }
            continue;
        }
        let result = match req["method"].as_str().unwrap_or_default() {
            "wslfs.home" => {
                json!({"ok":true,"home":home,"portFallback":port!=preferred,"boundPort":port})
            }
            "agent_hook.installPlugins" => {
                match files::plugins(&dir.join("overlays"), &req["params"]) {
                    Ok(result) => result,
                    Err(e) => {
                        lock(&shared)?.send(Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":e.to_string()}})))?;
                        continue;
                    }
                }
            }
            "preflight.detectAgents" => files::detect_agents(&req["params"]),
            "preflight.detectWindowsTerminalCapabilities" => {
                json!({"wslAvailable":false,"wslDistros":[],"pwshAvailable":false,"gitBashAvailable":false,"hostPlatform":"linux"})
            }
            "agent_hook.requestReplay" => lock(&shared)?.replay()?,
            method if method.starts_with("wslfs.") => {
                files::dispatch(&home, method, &req["params"]).unwrap_or_else(files::failure)
            }
            _ => {
                lock(&shared)?.send(Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})))?;
                continue;
            }
        };
        lock(&shared)?.send(Some(json!({"jsonrpc":"2.0","id":id,"result":result})))?;
    }
}
