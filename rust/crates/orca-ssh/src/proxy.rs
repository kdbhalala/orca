//! ProxyJump / ProxyCommand transport matching `src/main/ssh/system-transport/ssh-proxy-command.ts`.

use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::config::SshResolvedConfig;
use crate::error::SshError;
use crate::exec_wrap::quote_posix_shell;
use crate::types::SshTarget;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveProxy {
    ProxyCommand(String),
    JumpHost(String),
}

pub fn resolve_effective_proxy(
    target: &SshTarget,
    resolved: Option<&SshResolvedConfig>,
) -> Option<EffectiveProxy> {
    if target.is_openssh_config_backed()
        && let Some(r) = resolved
    {
        if let Some(cmd) = &r.proxy_command {
            return Some(EffectiveProxy::ProxyCommand(cmd.clone()));
        }
        return r.proxy_jump.clone().map(EffectiveProxy::JumpHost);
    }
    if let Some(cmd) = &target.proxy_command {
        return Some(EffectiveProxy::ProxyCommand(cmd.clone()));
    }
    if let Some(cmd) = resolved.and_then(|r| r.proxy_command.as_ref()) {
        return Some(EffectiveProxy::ProxyCommand(cmd.clone()));
    }
    target
        .jump_host
        .clone()
        .or_else(|| resolved.and_then(|r| r.proxy_jump.clone()))
        .map(EffectiveProxy::JumpHost)
}

/// Uses the final hop with `-W host:port` and passes preceding hops as `-J`.
pub fn jump_host_spawn_args(jump_host: &str, host: &str, port: u16) -> Vec<String> {
    let hops: Vec<&str> = jump_host
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let destination = hops.last().copied().unwrap_or(jump_host);
    let mut args = vec!["-W".to_string(), format!("{host}:{port}")];
    if hops.len() > 1 {
        args.push("-J".to_string());
        args.push(hops[..hops.len() - 1].join(","));
    }
    args.push("--".to_string());
    args.push(destination.to_string());
    args
}

#[cfg(windows)]
fn escape_proxy_token(value: &str) -> Result<String, SshError> {
    if value
        .chars()
        .any(|c| matches!(c, '"' | '%' | '&' | '|' | '<' | '>' | '^' | '\r' | '\n'))
    {
        return Err(SshError::Proxy(format!(
            "ProxyCommand value cannot be safely expanded on Windows: {value}"
        )));
    }
    Ok(format!("\"{value}\""))
}

#[cfg(not(windows))]
fn escape_proxy_token(value: &str) -> Result<String, SshError> {
    Ok(quote_posix_shell(value))
}

/// Single-pass `%h`/`%p`/`%r` expansion with platform shell escaping.
pub fn expand_proxy_command(
    template: &str,
    host: &str,
    port: u16,
    user: &str,
) -> Result<String, SshError> {
    let port_str = port.to_string();
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%'
            && let Some(&next) = chars.peek()
        {
            match next {
                'h' => {
                    chars.next();
                    out.push_str(&escape_proxy_token(host)?);
                    continue;
                }
                'p' => {
                    chars.next();
                    out.push_str(&escape_proxy_token(&port_str)?);
                    continue;
                }
                'r' => {
                    chars.next();
                    out.push_str(&escape_proxy_token(user)?);
                    continue;
                }
                _ => {}
            }
        }
        out.push(ch);
    }
    Ok(out)
}

/// Async bidirectional byte stream backed by a child process's stdin and stdout.
pub struct ProxyStream {
    stdin: ChildStdin,
    stdout: ChildStdout,
    _child: Child,
}

impl AsyncRead for ProxyStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for ProxyStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

pub fn spawn_proxy_stream(
    proxy: &EffectiveProxy,
    host: &str,
    port: u16,
    user: &str,
    ssh_binary: Option<&str>,
) -> Result<ProxyStream, SshError> {
    let mut cmd = match proxy {
        EffectiveProxy::JumpHost(jump) => {
            let program = ssh_binary
                .map(str::to_string)
                .or_else(|| {
                    std::env::var("ORCA_SYSTEM_SSH_PATH")
                        .ok()
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "ssh".to_string());
            let mut c = Command::new(program);
            c.args(jump_host_spawn_args(jump, host, port));
            c
        }
        EffectiveProxy::ProxyCommand(template) => {
            let expanded = expand_proxy_command(template, host, port, user)?;
            build_shell_command(&expanded)
        }
    };

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| SshError::Proxy(format!("failed to spawn proxy process: {e}")))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| SshError::Proxy("proxy stdin unavailable".to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SshError::Proxy("proxy stdout unavailable".to_string()))?;
    if let Some(stderr) = child.stderr.take() {
        // Drain stderr so a full pipe never deadlocks the proxy process.
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.is_empty() {
                    tracing::debug!(target: "orca_ssh::proxy", "{line}");
                }
            }
        });
    }

    Ok(ProxyStream {
        stdin,
        stdout,
        _child: child,
    })
}

#[cfg(windows)]
fn build_shell_command(expanded: &str) -> Command {
    let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
    let mut c = Command::new(comspec);
    c.args(["/d", "/s", "/c"]);
    c.raw_arg(format!("\"{expanded}\""));
    c
}

#[cfg(not(windows))]
fn build_shell_command(expanded: &str) -> Command {
    let mut c = Command::new("/bin/sh");
    c.args(["-c", expanded]);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_host_args_chain_multiple_hops() {
        assert_eq!(
            jump_host_spawn_args("bastion1, bastion2", "internal", 2222),
            vec!["-W", "internal:2222", "-J", "bastion1", "--", "bastion2"]
        );
        assert_eq!(
            jump_host_spawn_args("bastion", "internal", 22),
            vec!["-W", "internal:22", "--", "bastion"]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn proxy_command_expands_tokens_safely_in_one_pass() {
        let out = expand_proxy_command("nc %h %p # %r", "host.example", 2222, "a'b").unwrap();
        assert_eq!(out, "nc 'host.example' '2222' # 'a'\\''b'");
    }
}
