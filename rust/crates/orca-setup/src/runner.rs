//! The runner file, the command typed into the setup terminal, and the hook variables.

use orca_pty::{PaneShell, setup_runner_command};
use std::path::Path;

use crate::yaml::js_trim;

/// `getSetupEnvVars`, for a git worktree.
#[must_use]
pub fn env_vars(root: &str, workspace: &str, workspace_id: &str) -> Vec<(String, String)> {
    let name = Path::new(workspace)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    [
        ("ORCA_ROOT_PATH", root),
        ("ORCA_WORKTREE_PATH", workspace),
        ("ORCA_WORKSPACE_NAME", &name),
        ("ORCA_WORKSPACE_ID", workspace_id),
        ("ORCA_WORKTREE_ID", workspace_id),
        ("CONDUCTOR_ROOT_PATH", root),
        ("CONDUCTOR_WORKSPACE_PATH", workspace),
        ("CONDUCTOR_WORKSPACE_NAME", &name),
        ("GHOSTX_ROOT_PATH", root),
        // Unattended scripts must not stop on a credential prompt.
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GCM_INTERACTIVE", "never"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

const POSIX_SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", "ksh", "ash"];

fn is_flag(token: &str, long: bool) -> bool {
    let Some(rest) = token.strip_prefix(['-', '+']) else {
        return false;
    };
    let rest = if long {
        match rest.strip_suffix('o') {
            Some(rest) => rest,
            None => return false,
        }
    } else if rest.is_empty() {
        return false;
    } else {
        rest
    };
    rest.chars().all(|c| "abefhkmnptuvxBCHP".contains(c))
}

/// `-n` (noexec) and `-t` (onecmd) skip body lines and still report success.
fn without_suppressing(flags: &str) -> Option<String> {
    let kept: String = flags.chars().filter(|c| !matches!(c, 'n' | 't')).collect();
    (kept.len() > 1).then_some(kept)
}

/// The `set` flags a `#!` line declares, since `bash <file>` ignores them.
fn shebang_options(first_line: &str) -> Vec<String> {
    let mut tokens = js_trim(first_line)
        .trim_start_matches("#!")
        .split_whitespace()
        .skip_while(|t| {
            let base = basename(t);
            base.is_empty() || base == "env" || base.starts_with('-')
        });
    let Some(interpreter) = tokens.next() else {
        return Vec::new();
    };
    if !POSIX_SHELLS.contains(&basename(interpreter).as_str()) {
        return Vec::new();
    }
    let tokens: Vec<&str> = tokens.collect();
    let mut options = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        if is_flag(token, true) {
            let name = tokens
                .get(i + 1)
                .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
            if let Some(name) = name {
                if matches!(*name, "noexec" | "onecmd") {
                    options.extend(without_suppressing(&token[..token.len() - 1]));
                } else {
                    options.extend(without_suppressing(token));
                    options.push((*name).to_owned());
                }
                i += 1;
            }
        } else if is_flag(token, false) {
            options.extend(without_suppressing(token));
        }
        i += 1;
    }
    options
}

fn basename(token: &str) -> String {
    let name = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_owned()
}

/// `buildPosixRunnerScript`.
#[must_use]
pub fn posix_script(script: &str) -> String {
    let first = script.split('\n').next().unwrap_or_default();
    let shebang = first.trim_start().starts_with("#!");
    let options = if shebang {
        shebang_options(first)
    } else {
        Vec::new()
    };
    let declared = if options.is_empty() {
        String::new()
    } else {
        format!("set {}\n", options.join(" "))
    };
    // A `#!` line that names no interpreter stays, as TypeScript.
    let parsed = shebang && js_trim(first).len() > 2;
    let body = if parsed {
        script.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        script
    };
    format!(
        "#!/usr/bin/env bash\nset -e\n{declared}{}\n",
        body.replace("\r\n", "\n")
    )
}

/// The runner this platform writes: its file extension and text.
#[must_use]
pub fn runner_file(script: &str) -> (&'static str, String) {
    if cfg!(windows) {
        ("cmd", crate::windows_runner::build(script))
    } else {
        ("sh", posix_script(script))
    }
}

/// The line typed into the setup terminal. The user's shell runs it, and a failure says its code.
/// `None` for a path no Windows shell can quote.
#[must_use]
pub fn launch_line(runner: &str, windows: bool) -> Option<String> {
    if windows {
        // Only a batch file on a drive: other paths get POSIX quoting, which cmd does not read.
        // PowerShell reads curly double quotes as quotes; `orca-pty` guards the rest.
        let b = runner.as_bytes();
        let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
        (drive
            && runner.ends_with(".cmd")
            && !runner.contains(['"', '\u{201c}', '\u{201d}', '\u{201e}', '\r', '\n']))
        .then(|| setup_runner_command(runner, PaneShell::Windows))
    } else {
        let quoted = runner.replace('\'', "'\\''");
        Some(format!(
            "bash -c 'bash \"$1\" || echo \"Setup failed with exit code $?\"' orca-setup '{quoted}'"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hostile_windows_path_never_reaches_shell_text() {
        for path in [r"C:\a&calc\s.cmd", r"C:\$(calc)\s.cmd", r"C:\%x%\s.cmd"] {
            let line = launch_line(path, true).expect("quotable");
            assert!(line.starts_with("powershell.exe -NoProfile") && !line.contains("calc"));
        }
        for path in [
            "C:\\a\u{201d};calc\\s.cmd",
            r"\\wsl.localhost\U\a&calc\s.cmd",
            "/a&calc/s.cmd",
            r"C:\a&calc\s.sh",
        ] {
            assert_eq!(launch_line(path, true), None, "{path}");
        }
    }

    #[test]
    fn runner_text_matches_typescript() {
        // Written by `buildPosixRunnerScript` and `buildWindowsRunnerScript` in node.
        let input = include_str!("../fixtures/runner-input.txt");
        assert_eq!(posix_script(input), include_str!("../fixtures/runner.sh"));
        assert_eq!(
            crate::windows_runner::build(input),
            include_str!("../fixtures/runner.cmd")
        );
        let shebang = "#!/usr/bin/env -S bash -euo pipefail -n\r\necho hi\r\n";
        assert_eq!(
            posix_script(shebang),
            "#!/usr/bin/env bash\nset -e\nset -euo pipefail\necho hi\n\n"
        );
    }
}
