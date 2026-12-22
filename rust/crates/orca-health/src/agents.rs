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
        id: "claude-agent-teams",
        display_name: "Claude Agent Teams",
        binary: if cfg!(target_os = "linux") {
            "orca-ide"
        } else {
            "orca"
        },
        default_args: &["claude-teams"],
    },
    AgentSpec {
        id: "codebuddy",
        display_name: "CodeBuddy",
        binary: "codebuddy",
        default_args: &[],
    },
    AgentSpec {
        id: "openclaude",
        display_name: "OpenClaude",
        binary: "openclaude",
        default_args: &[],
    },
    AgentSpec {
        id: "codex",
        display_name: "Codex",
        binary: "codex",
        default_args: &[],
    },
    AgentSpec {
        id: "autohand",
        display_name: "Autohand Code",
        binary: "autohand",
        default_args: &[],
    },
    AgentSpec {
        id: "ante",
        display_name: "Ante",
        binary: "ante",
        default_args: &[],
    },
    AgentSpec {
        id: "trae",
        display_name: "Trae",
        binary: "traecli",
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
        id: "mimo-code",
        display_name: "MiMo Code",
        binary: "mimo",
        default_args: &[],
    },
    AgentSpec {
        id: "minimax-code",
        display_name: "MiniMax Code",
        binary: "mcode",
        default_args: &[],
    },
    AgentSpec {
        id: "pi",
        display_name: "Pi",
        binary: "pi",
        default_args: &[],
    },
    AgentSpec {
        id: "omp",
        display_name: "OMP",
        binary: "omp",
        default_args: &[],
    },
    AgentSpec {
        id: "prime-agent",
        display_name: "Prime Agent",
        binary: "prime-agent",
        default_args: &[],
    },
    AgentSpec {
        id: "qoder",
        display_name: "Qoder CLI",
        binary: "qodercli",
        default_args: &[],
    },
    AgentSpec {
        id: "qoder-cn",
        display_name: "Qoder CLI China",
        binary: "qoderclicn",
        default_args: &[],
    },
    AgentSpec {
        id: "gemini",
        display_name: "Gemini",
        binary: "gemini",
        default_args: &[],
    },
    AgentSpec {
        id: "antigravity",
        display_name: "Antigravity",
        binary: "agy",
        default_args: &[],
    },
    AgentSpec {
        id: "aider",
        display_name: "Aider",
        binary: "aider",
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
        id: "kilo",
        display_name: "Kilocode",
        binary: "kilo",
        default_args: &[],
    },
    AgentSpec {
        id: "kiro",
        display_name: "Kiro",
        binary: "kiro-cli",
        default_args: &["chat", "--tui"],
    },
    AgentSpec {
        id: "crush",
        display_name: "Charm",
        binary: "crush",
        default_args: &[],
    },
    AgentSpec {
        id: "aug",
        display_name: "Auggie",
        binary: "auggie",
        default_args: &[],
    },
    AgentSpec {
        id: "cline",
        display_name: "Cline",
        binary: "cline",
        default_args: &[],
    },
    AgentSpec {
        id: "freebuff",
        display_name: "Freebuff",
        binary: "freebuff",
        default_args: &[],
    },
    AgentSpec {
        id: "codebuff",
        display_name: "Codebuff",
        binary: "codebuff",
        default_args: &[],
    },
    AgentSpec {
        id: "command-code",
        display_name: "Command Code",
        binary: "command-code",
        default_args: &["--trust"],
    },
    AgentSpec {
        id: "continue",
        display_name: "Continue",
        binary: "cn",
        default_args: &[],
    },
    AgentSpec {
        id: "cursor",
        display_name: "Cursor",
        binary: "cursor-agent",
        default_args: &[],
    },
    AgentSpec {
        id: "droid",
        display_name: "Droid",
        binary: "droid",
        default_args: &[],
    },
    AgentSpec {
        id: "kimi",
        display_name: "Kimi",
        binary: "kimi",
        default_args: &[],
    },
    AgentSpec {
        id: "mistral-vibe",
        display_name: "Mistral Vibe",
        binary: "vibe",
        default_args: &[],
    },
    AgentSpec {
        id: "qwen-code",
        display_name: "Qwen Code",
        binary: "qwen",
        default_args: &[],
    },
    AgentSpec {
        id: "rovo",
        display_name: "Rovo Dev",
        binary: "acli",
        default_args: &["rovodev", "run"],
    },
    AgentSpec {
        id: "hermes",
        display_name: "Hermes",
        binary: "hermes",
        default_args: &["--tui"],
    },
    AgentSpec {
        id: "openclaw",
        display_name: "OpenClaw",
        binary: "openclaw",
        default_args: &[],
    },
    AgentSpec {
        id: "copilot",
        display_name: "GitHub Copilot",
        binary: "copilot",
        default_args: &[],
    },
    AgentSpec {
        id: "grok",
        display_name: "Grok",
        binary: "grok",
        default_args: &[],
    },
    AgentSpec {
        id: "muse",
        display_name: "Muse",
        binary: "muse",
        default_args: &["--trust-workspace"],
    },
    AgentSpec {
        id: "dsh",
        display_name: "DeepSeek Harness",
        binary: "dsh-tui",
        default_args: &["."],
    },
    AgentSpec {
        id: "zcode",
        display_name: "ZCode",
        binary: "zcode",
        default_args: &[],
    },
    AgentSpec {
        id: "devin",
        display_name: "Devin",
        binary: "devin",
        default_args: &[],
    },
    AgentSpec {
        id: "jcode",
        display_name: "Jcode",
        binary: "jcode",
        default_args: &[],
    },
    AgentSpec {
        id: "reasonix",
        display_name: "Reasonix",
        binary: "reasonix",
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
    let path_var = orca_os::process::effective_path();
    detect_installed_in_path(path_var.as_deref())
}

/// Reads `$PATH` from the user's login shell with a bounded timeout in a detached session.
#[must_use]
pub fn login_shell_path(timeout: Duration) -> Option<std::ffi::OsString> {
    orca_os::process::login_shell_path(timeout)
}

#[must_use]
pub fn detect_installed_in_path(path_var: Option<&OsStr>) -> Vec<InstalledAgent> {
    let Some(path_var) = path_var else {
        return Vec::new();
    };
    KNOWN_AGENTS
        .iter()
        .filter_map(|&spec| {
            if spec.id == "claude-agent-teams"
                && (cfg!(windows)
                    || std::env::var_os("WSL_DISTRO_NAME").is_some()
                    || resolve_executable("claude", path_var).is_none())
            {
                return None;
            }
            let path = commands(&spec).find_map(|name| resolve_executable(name, path_var))?;
            Some(InstalledAgent { spec, path })
        })
        .collect()
}

pub(super) fn commands(spec: &AgentSpec) -> impl Iterator<Item = &'static str> {
    let aliases: &[&str] = match spec.id {
        "claude-agent-teams" => &["orca-dev", "orca-ide"],
        "codebuddy" => &["cbc"],
        "qoder" => &["qoder"],
        "qoder-cn" => &["qodercn"],
        "kimi" => &["kimi-code"],
        "mistral-vibe" => &["mistral-vibe"],
        "dsh" => &["dst"],
        _ => &[],
    };
    std::iter::once(spec.binary).chain(aliases.iter().copied())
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
