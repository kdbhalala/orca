//! Replays golden requests over the runtime's NDJSON socket (Unix socket or Windows named pipe).
//! The paired WebSocket path needs E2EE and is out of scope; see rust/spec/rpc/TRANSPORT.md section 4.
use crate::normalize::{compare, Level};
use crate::requests::{Expected, Request};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

pub struct Endpoint {
    pub path: String,
    pub token: String,
}

/// Reads `orca-runtime.json` (TRANSPORT.md section 1) and picks the local transport.
pub fn endpoint_from_metadata(file: &std::path::Path) -> Result<Endpoint, String> {
    let meta: Value =
        serde_json::from_str(&std::fs::read_to_string(file).map_err(|e| e.to_string())?)
            .map_err(|e| format!("bad metadata: {e}"))?;
    let path = meta["transports"]
        .as_array()
        .and_then(|t| {
            t.iter()
                .find(|t| matches!(t["kind"].as_str(), Some("unix" | "named-pipe")))
        })
        .or_else(|| {
            let single = &meta["transport"];
            matches!(single["kind"].as_str(), Some("unix" | "named-pipe")).then_some(single)
        })
        .and_then(|t| t["endpoint"].as_str())
        .ok_or("metadata has no unix or named-pipe transport")?;
    let token = meta["authToken"]
        .as_str()
        .ok_or("metadata has no authToken")?;
    Ok(Endpoint {
        path: path.into(),
        token: token.into(),
    })
}

#[cfg(unix)]
fn open(path: &str, timeout: Duration) -> std::io::Result<(Box<dyn BufRead>, Box<dyn Write>)> {
    let s = std::os::unix::net::UnixStream::connect(path)?;
    s.set_read_timeout(Some(timeout))?;
    Ok((Box::new(BufReader::new(s.try_clone()?)), Box::new(s)))
}

#[cfg(windows)]
fn open(path: &str, _timeout: Duration) -> std::io::Result<(Box<dyn BufRead>, Box<dyn Write>)> {
    // ponytail: no read timeout on named pipes; wrap in a thread if a hung server matters.
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    Ok((Box::new(BufReader::new(f.try_clone()?)), Box::new(f)))
}

/// Sends one request on a fresh connection and returns the reply frame with its own id.
pub fn call(ep: &Endpoint, req: &Request, id: &str, timeout: Duration) -> Result<Value, String> {
    let mut frame = req.frame.clone();
    frame.insert("id".into(), json!(id));
    frame.insert("authToken".into(), json!(ep.token));
    let (mut rd, mut wr) =
        open(&ep.path, timeout).map_err(|e| format!("connect {}: {e}", ep.path))?;
    let line = format!("{}\n", Value::Object(frame));
    wr.write_all(line.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    loop {
        let mut buf = String::new();
        if rd.read_line(&mut buf).map_err(|e| format!("read: {e}"))? == 0 {
            return Err("connection closed before a reply".into());
        }
        let trimmed = buf.trim();
        if trimmed.is_empty() {
            continue;
        }
        let v: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("bad reply frame: {e}"))?;
        if v.get("_keepalive").is_some() {
            continue;
        }
        if v["id"] == json!(id) || v["id"] == json!("unknown") {
            return Ok(v);
        }
        return Err(format!("reply id {} does not match {id}", v["id"]));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Match,
    Mismatch(String),
    Unjudged(&'static str),
    Error(String),
}

pub fn replay_one(ep: &Endpoint, req: &Request, level: Level, timeout: Duration) -> Outcome {
    let id = format!("golden-{}-{}", req.golden, req.name);
    let reply = match call(ep, req, &id, timeout) {
        Ok(r) => r,
        Err(e) => return Outcome::Error(e),
    };
    match &req.expected {
        Expected::Reply(want) => {
            compare(want, &reply, level).map_or(Outcome::Match, Outcome::Mismatch)
        }
        Expected::Unanswered => Outcome::Unjudged("scenario never answered this request"),
        Expected::Rejected => {
            Outcome::Unjudged("client rejected this call; no reply frame was scripted")
        }
    }
}
