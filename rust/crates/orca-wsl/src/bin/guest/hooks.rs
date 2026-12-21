use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{io::Read, net::TcpStream};

// src/wsl-guest/agent-hooks/server/agent-hook-request.ts:50-82
pub fn receive(stream: &mut TcpStream, token: &str, state: &Shared) -> io::Result<&'static str> {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut buffer = [0u8; 16384];
    let mut used = 0;
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut req = httparse::Request::new(&mut headers);
    loop {
        stream.set_read_timeout(Some(
            deadline.saturating_duration_since(std::time::Instant::now()),
        ))?;
        let count = stream.read(&mut buffer[used..])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        used += count;
        if buffer[..used].windows(4).any(|s| s == b"\r\n\r\n") {
            break;
        }
    }
    let httparse::Status::Complete(start) = req.parse(&buffer[..used]).map_err(io::Error::other)?
    else {
        return Ok("400 Bad Request");
    };
    let header = |name: &str| {
        req.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .unwrap_or_default()
    };
    if req.method != Some("POST") {
        return Ok("405 Method Not Allowed");
    }
    let len = header("content-length")
        .parse::<usize>()
        .map_err(io::Error::other)?;
    if len > 1024 * 1024 {
        return Ok("413 Payload Too Large");
    }
    let mut body = vec![0; len];
    let mut read = len.min(used - start);
    body[..read].copy_from_slice(&buffer[start..start + read]);
    while read < len {
        stream.set_read_timeout(Some(
            deadline.saturating_duration_since(std::time::Instant::now()),
        ))?;
        let n = stream.read(&mut body[read..])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        read += n;
    }
    if header("x-orca-agent-hook-token") != token {
        return Ok("403 Forbidden");
    }
    let source = req
        .path
        .unwrap_or_default()
        .split('?')
        .next()
        .and_then(|s| s.strip_prefix("/hook/"))
        .unwrap_or_default();
    let view = req.path == Some("/claude/agent-view");
    const SOURCES: &str = "claude codex qoder qoder-cn qwen-code codebuddy gemini antigravity amp opencode opencode2 mimo-code cursor pi omp prime-agent droid command-code grok copilot hermes devin kimi muse zcode dsh jcode kiro";
    if !view && !SOURCES.split_whitespace().any(|s| s == source) {
        return Ok("404 Not Found");
    }
    let raw: Value = serde_json::from_slice(&body)?;
    if view {
        let (tx, rx) = std::sync::mpsc::channel();
        let id;
        {
            let mut relay = lock(state)?;
            id = relay.seq.wrapping_add(1);
            relay.views.insert(id, tx);
            relay.send(Some(
                json!({"jsonrpc":"2.0","id":id,"method":"agent_hook.claudeAgentView","params":raw}),
            ))?;
        }
        let reply = rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|_| json!({}))
            .to_string();
        lock(state)?.views.remove(&id);
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        )?;
        return Ok("");
    }
    let b64 = header("x-orca-agent-hook-meta-encoding").eq_ignore_ascii_case("base64");
    let read = |name: &str| {
        let v = header(name);
        if b64 {
            STANDARD
                .decode(v)
                .ok()
                .and_then(|s| String::from_utf8(s).ok())
                .unwrap_or_default()
        } else {
            v.to_owned()
        }
    };
    let packed = read("x-orca-agent-hook-meta");
    let fields: Vec<_> = packed.split('\x1f').collect();
    let mut event = json!({"source":source,"connectionId":null});
    for (i, (key, name)) in [
        ("paneKey", "pane-key"),
        ("tabId", "tab-id"),
        ("launchToken", "launch-token"),
        ("worktreeId", "worktree-id"),
        ("env", "agent-hook-env"),
        ("version", "agent-hook-version"),
    ]
    .into_iter()
    .enumerate()
    {
        let value = if b64 && fields.len() == 6 {
            fields[i].to_owned()
        } else {
            read(&format!("x-orca-{name}"))
        };
        if !value.is_empty() {
            event[key] = value.into()
        } else if raw[key].is_string() {
            event[key] = raw[key].clone()
        }
    }
    if event["paneKey"].as_str().is_none_or(str::is_empty) {
        return Ok("204 No Content");
    }
    let payload = raw.get("payload").unwrap_or(&raw);
    let name = ["hook_event_name", "hookEventName", "hook_type", "hookType"]
        .iter()
        .find_map(|k| raw[*k].as_str().or_else(|| payload[*k].as_str()))
        .unwrap_or_default();
    event["hookEventName"] = name.into();
    let status = match name {
        "Stop" | "SessionEnd" | "TurnComplete" => "done",
        "PermissionRequest" => "blocked",
        "Notification" => "waiting",
        _ => payload["state"].as_str().unwrap_or("working"),
    };
    let prompt = payload["prompt"].as_str().unwrap_or_default();
    event["hasExplicitPrompt"] = (!prompt.is_empty()).into();
    event["payload"] = json!({"agentType":source,"state":status,"prompt":prompt});
    for (key, field) in [
        ("toolName", "tool_name"),
        ("lastAssistantMessage", "last_assistant_message"),
        ("model", "model"),
    ] {
        if let Some(s) = payload[field].as_str() {
            event["payload"][key] = s.into()
        }
    }
    let mut relay = lock(state)?;
    relay.notify(&event)?;
    relay.cache.retain(|p| p["paneKey"] != event["paneKey"]);
    if relay.cache.len() >= 64 {
        relay.cache.pop_front();
    }
    relay.cache.push_back(event);
    Ok("204 No Content")
}
