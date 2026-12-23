//! Whether an agent's CLI is on this computer, and which Claude it is.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::claude::{Version, parse_version};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The first word of a configured command, quotes included.
fn first_word(command: &str) -> Option<&str> {
    let command = command.trim();
    match command.chars().next()? {
        quote @ ('"' | '\'') => command[1..].split(quote).next(),
        _ => command.split_whitespace().next(),
    }
}

/// `binary` on `path`, or where the user's command override points.
pub(super) fn find(
    binary: &str,
    override_command: Option<&str>,
    path: Option<&OsStr>,
    home: &Path,
) -> Option<PathBuf> {
    let word = override_command.and_then(first_word);
    if let Some(word) = word.filter(|w| w.contains(['/', '\\'])) {
        let expanded = word
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(word), |rest| home.join(rest));
        return (expanded.is_absolute() && is_executable(&expanded)).then_some(expanded);
    }
    let names = [Some(binary), word];
    names.into_iter().flatten().find_map(|name| {
        std::env::split_paths(path?)
            .map(|dir| dir.join(name))
            .find(|file| is_executable(file))
    })
}

/// `claude --version`; `None` when it does not answer in time.
pub(super) fn claude_version(executable: &Path, home: &Path) -> Option<Version> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let mut command = tokio::process::Command::new(executable);
    command
        .arg("--version")
        .current_dir(home)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("ORCA_") {
            command.env_remove(name);
        }
    }
    // Version-manager shims need their own folder on PATH.
    if let (Some(dir), Some(path)) = (executable.parent(), std::env::var_os("PATH")) {
        let dirs = std::iter::once(dir.to_owned()).chain(std::env::split_paths(&path));
        if let Ok(joined) = std::env::join_paths(dirs) {
            command.env("PATH", joined);
        }
    }
    let output = runtime
        .block_on(async { tokio::time::timeout(PROBE_TIMEOUT, command.output()).await })
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    output.status.success().then(|| parse_version(&text))?
}
