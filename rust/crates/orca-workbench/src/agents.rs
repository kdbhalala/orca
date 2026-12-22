//! Installed TUI agent detection and direct executable resolution (no shell strings).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[cfg(unix)]
const PATH_START_MARKER: &str = "__ORCA_PATH_START__";
#[cfg(unix)]
const PATH_END_MARKER: &str = "__ORCA_PATH_END__";
const LOGIN_PATH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub binary: &'static str,
    pub default_args: &'static [&'static str],
}

/// Core agent catalog matching Electron's `TUI_AGENT_DISPLAY_NAMES` / `TUI_AGENT_CONFIG_SOURCE`.
pub const KNOWN_AGENTS: &[AgentSpec] = &[
    AgentSpec {
        id: "claude",
        display_name: "Claude",
        binary: "claude",
        default_args: &[],
    },
    AgentSpec {
        id: "codex",
        display_name: "Codex",
        binary: "codex",
        default_args: &[],
    },
    AgentSpec {
        id: "gemini",
        display_name: "Gemini",
        binary: "gemini",
        default_args: &[],
    },
    AgentSpec {
        id: "opencode",
        display_name: "OpenCode",
        binary: "opencode",
        default_args: &[],
    },
    AgentSpec {
        id: "opencode2",
        display_name: "OpenCode 2",
        binary: "opencode2",
        default_args: &["--standalone"],
    },
    AgentSpec {
        id: "pi",
        display_name: "Pi",
        binary: "pi",
        default_args: &[],
    },
    AgentSpec {
        id: "aider",
        display_name: "Aider",
        binary: "aider",
        default_args: &[],
    },
    AgentSpec {
        id: "cursor",
        display_name: "Cursor",
        binary: "cursor-agent",
        default_args: &[],
    },
    AgentSpec {
        id: "goose",
        display_name: "Goose",
        binary: "goose",
        default_args: &[],
    },
    AgentSpec {
        id: "amp",
        display_name: "Amp",
        binary: "amp",
        default_args: &[],
    },
    AgentSpec {
        id: "droid",
        display_name: "Droid",
        binary: "droid",
        default_args: &[],
    },
    AgentSpec {
        id: "grok",
        display_name: "Grok",
        binary: "grok",
        default_args: &[],
    },
    AgentSpec {
        id: "copilot",
        display_name: "GitHub Copilot",
        binary: "copilot",
        default_args: &[],
    },
    AgentSpec {
        id: "kimi",
        display_name: "Kimi",
        binary: "kimi",
        default_args: &[],
    },
    AgentSpec {
        id: "kiro",
        display_name: "Kiro",
        binary: "kiro-cli",
        default_args: &["chat", "--tui"],
    },
    AgentSpec {
        id: "qwen-code",
        display_name: "Qwen Code",
        binary: "qwen",
        default_args: &[],
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledAgent {
    pub spec: AgentSpec,
    pub path: PathBuf,
}

/// Returns known agents found as executable files on `PATH`.
/// On Unix, merges the login-shell `PATH` once (with a 5 s timeout) so Finder launches find user tools.
#[must_use]
pub fn detect_installed() -> Vec<InstalledAgent> {
    let path_var = effective_path();
    detect_installed_in_path(path_var.as_deref())
}

fn effective_path() -> Option<OsString> {
    let process_path = std::env::var_os("PATH");
    if std::env::var_os("ORCA_SKIP_LOGIN_SHELL_PATH").is_some() {
        return process_path;
    }
    let login = cached_login_shell_path();
    merge_paths(login.as_deref(), process_path.as_deref())
}

fn cached_login_shell_path() -> Option<OsString> {
    static LOGIN_PATH: OnceLock<Option<OsString>> = OnceLock::new();
    LOGIN_PATH
        .get_or_init(|| login_shell_path(LOGIN_PATH_TIMEOUT))
        .clone()
}

fn merge_paths(primary: Option<&OsStr>, secondary: Option<&OsStr>) -> Option<OsString> {
    let mut seen = std::collections::HashSet::new();
    let mut merged: Vec<PathBuf> = Vec::new();
    for source in [primary, secondary].into_iter().flatten() {
        for dir in std::env::split_paths(source) {
            if dir.is_absolute() && seen.insert(dir.clone()) {
                merged.push(dir);
            }
        }
    }
    if merged.is_empty() {
        None
    } else {
        std::env::join_paths(merged).ok()
    }
}

/// Reads `$PATH` from the user's login shell with a bounded timeout, matching Electron's marker framing.
/// Passes `HISTFILE=/dev/null` so the probe never writes to shell history.
#[cfg(unix)]
#[must_use]
pub fn login_shell_path(timeout: Duration) -> Option<OsString> {
    use std::process::{Command, Stdio};
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && Path::new(s).is_absolute() && is_executable_file(Path::new(s)))
        .or_else(|| {
            ["/bin/zsh", "/bin/bash", "/bin/sh"]
                .into_iter()
                .find(|s| is_executable_file(Path::new(s)))
                .map(str::to_owned)
        })?;
    let cmd = format!("printf '\\0{PATH_START_MARKER}\\0%s\\0{PATH_END_MARKER}\\0' \"$PATH\"");
    let mut child = Command::new(shell)
        .args(["-ilc", &cmd])
        .env("HISTFILE", "/dev/null")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_login_path_output(&output.stdout)
}

#[cfg(not(unix))]
#[must_use]
pub fn login_shell_path(_timeout: Duration) -> Option<OsString> {
    None
}

#[cfg(unix)]
fn parse_login_path_output(output: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStrExt;
    let start_tok = format!("\0{PATH_START_MARKER}\0");
    let end_tok = format!("\0{PATH_END_MARKER}\0");
    let start = output
        .windows(start_tok.len())
        .position(|w| w == start_tok.as_bytes())?;
    let body_start = start + start_tok.len();
    let rest = output.get(body_start..)?;
    let end = rest
        .windows(end_tok.len())
        .position(|w| w == end_tok.as_bytes())?;
    let path_bytes = &rest[..end];
    (!path_bytes.is_empty()).then(|| OsStr::from_bytes(path_bytes).to_os_string())
}

#[must_use]
pub fn detect_installed_in_path(path_var: Option<&OsStr>) -> Vec<InstalledAgent> {
    let Some(path_var) = path_var else {
        return Vec::new();
    };
    KNOWN_AGENTS
        .iter()
        .filter_map(|&spec| {
            let path = resolve_executable(spec.binary, path_var)?;
            Some(InstalledAgent { spec, path })
        })
        .collect()
}

/// Resolves a bare binary name through `path_var` without invoking a shell.
#[must_use]
pub fn resolve_executable(binary: &str, path_var: &OsStr) -> Option<PathBuf> {
    if binary.is_empty() || binary.contains(['/', '\\', '\0']) {
        return None;
    }
    for dir in std::env::split_paths(path_var) {
        if !dir.is_absolute() {
            continue;
        }
        #[cfg(unix)]
        {
            let candidate = dir.join(binary);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        #[cfg(windows)]
        {
            let exts = std::env::var_os("PATHEXT")
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_owned());
            let direct = dir.join(binary);
            if direct.is_file() {
                return Some(direct);
            }
            for ext in exts.split(';').filter(|e| !e.is_empty()) {
                let candidate = dir.join(format!("{binary}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_executable_files_without_path_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(resolve_executable("../sh", dir.path().as_os_str()).is_none());
        assert!(resolve_executable("a/b", dir.path().as_os_str()).is_none());
        assert!(resolve_executable("claude", OsStr::new("relative/bin:.")).is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let non_exec = dir.path().join("claude");
            std::fs::write(&non_exec, "#!/bin/sh\n").expect("write");
            std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644))
                .expect("chmod");
            assert!(detect_installed_in_path(Some(dir.path().as_os_str())).is_empty());

            std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            let found = detect_installed_in_path(Some(dir.path().as_os_str()));
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].spec.id, "claude");
            assert_eq!(found[0].path, non_exec);
        }
    }
}
