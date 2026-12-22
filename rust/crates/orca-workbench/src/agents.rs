//! Installed TUI agent detection and direct executable resolution (no shell strings).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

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

/// Returns known agents found as executable files on the effective `PATH`.
/// On Unix, merges the login-shell `PATH` once (detached session, 5 s timeout, `HISTFILE=/dev/null`).
#[must_use]
pub fn detect_installed() -> Vec<InstalledAgent> {
    let path_var = orca_terminal_view::effective_path();
    detect_installed_in_path(path_var.as_deref())
}

/// Reads `$PATH` from the user's login shell with a bounded timeout in a detached session.
#[must_use]
pub fn login_shell_path(timeout: Duration) -> Option<std::ffi::OsString> {
    orca_terminal_view::login_shell_path(timeout)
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
