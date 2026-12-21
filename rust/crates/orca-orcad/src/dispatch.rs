//! Phase 1 dispatcher: health, host and terminal session methods through `orca-daemon`.
use orca_core::models::{
    host::HostPlatformResult,
    terminal::{TerminalDisplayModeResult, TerminalSendReceipt, TerminalSendResult},
};
use orca_daemon::{Error as DaemonError, Registry, SessionId};
use orca_pty::PtyOptions;
use orca_rpc::{Caller, Dispatch, RpcError};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Mutex};

const SCROLLBACK: usize = 5000;
const PROTOCOL_VERSION: u32 = 3;

pub struct Orcad {
    runtime_id: String,
    version: &'static str,
    sessions: Registry,
    modes: Mutex<HashMap<SessionId, String>>,
}

impl Orcad {
    pub fn new(runtime_id: String, version: &'static str) -> Self {
        Self {
            runtime_id,
            version,
            sessions: Registry::default(),
            modes: Mutex::default(),
        }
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

    fn mode(&self, id: SessionId) -> String {
        self.modes
            .lock()
            .ok()
            .and_then(|m| m.get(&id).cloned())
            .unwrap_or_else(|| "auto".into())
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
                    let tabs: Vec<Value> = ids.iter().map(|id| json!({
                        "id": format!("tab-{id}"), "terminal": handle(*id), "type": "terminal"
                    })).collect();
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
                    mode: self.mode(id),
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
    async fn call(&self, method: &str, params: Value, _: Caller) -> Result<Value, RpcError> {
        match method {
            "status.get" if params["probe"] == true => {
                Ok(json!({"runtimeId": self.runtime_id, "graphStatus": "ready"}))
            }
            "status.get" => Ok(json!({
                "runtimeId": self.runtime_id, "graphStatus": "ready",
                "appVersion": self.version, "protocolVersion": PROTOCOL_VERSION,
                "capabilities": []
            })),
            "host.platform" => to_value(&HostPlatformResult {
                platform: match std::env::consts::OS {
                    "macos" => "darwin",
                    "windows" => "win32",
                    other => other,
                }
                .into(),
            }),
            m if m.starts_with("terminal.") || m.starts_with("session.tabs.") => {
                self.terminal(m, &params).await
            }
            _ => Err(not_found(method)),
        }
    }
}
