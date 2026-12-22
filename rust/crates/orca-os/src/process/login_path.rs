//! Login-shell `PATH` capture using the bounded, session-isolated process runner.
//! Mirrors `src/main/startup/shell-environment/{login-shell-environment,shell-probe-lifetime}.ts`.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

#[cfg(unix)]
const PATH_START_MARKER: &str = "__ORCA_PATH_START__";
#[cfg(unix)]
const PATH_END_MARKER: &str = "__ORCA_PATH_END__";
pub const LOGIN_PATH_TIMEOUT: Duration = Duration::from_secs(5);

/// Returns the merged `PATH` (login shell first, then process `PATH`, absolute unique entries only).
/// Respects `ORCA_SKIP_LOGIN_SHELL_PATH` to skip probing.
#[must_use]
pub fn effective_path() -> Option<OsString> {
    let process_path = std::env::var_os("PATH");
    if std::env::var_os("ORCA_SKIP_LOGIN_SHELL_PATH").is_some() {
        return merge_paths(None, process_path.as_deref());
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

/// Merges two `PATH`-like values, keeping only absolute, unique directories in order.
#[must_use]
pub fn merge_paths(primary: Option<&OsStr>, secondary: Option<&OsStr>) -> Option<OsString> {
    let mut seen = HashSet::new();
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

/// Reads `$PATH` from the user's login shell in a detached session (`setsid`, no controlling TTY)
/// with bounded stdout draining and a timeout that kills its process group.
/// Passes `HISTFILE=/dev/null` so the probe never writes to shell history.
#[cfg(unix)]
#[must_use]
pub fn login_shell_path(timeout: Duration) -> Option<OsString> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && Path::new(s).is_absolute() && is_executable_file(Path::new(s)))
        .or_else(|| {
            ["/bin/zsh", "/bin/bash", "/bin/sh"]
                .into_iter()
                .find(|s| is_executable_file(Path::new(s)))
                .map(str::to_owned)
        })?;
    login_shell_path_with_shell(&shell, &[], timeout)
}

#[cfg(unix)]
#[must_use]
pub fn login_shell_path_with_shell(
    shell: &str,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<OsString> {
    let cmd = format!("printf '\\0{PATH_START_MARKER}\\0%s\\0{PATH_END_MARKER}\\0' \"$PATH\"");
    let mut spec = super::ProcessSpec::new(shell, ["-ilc", &cmd]);
    spec.new_session = true;
    spec.timeout = Some(timeout);
    spec.max_stdout_bytes = 256 * 1024;
    spec.max_stderr_bytes = 64 * 1024;
    spec.env.push(("HISTFILE".into(), "/dev/null".into()));
    for (k, v) in extra_env {
        spec.env.push(((*k).to_owned(), (*v).to_owned()));
    }
    let out = super::run_bounded_blocking(spec).ok()?;
    // Markers printed before exit remain usable even if an rc background child kept stdout open.
    if !out.timed_out && out.exit_code != Some(0) {
        return None;
    }
    parse_login_path_output(&out.stdout)
}

#[cfg(not(unix))]
#[must_use]
pub fn login_shell_path(_timeout: Duration) -> Option<OsString> {
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn bounded_runner_drains_over_200kb_without_deadlock() {
        let mut spec = super::super::ProcessSpec::new(
            "/bin/sh",
            [
                "-c",
                "yes 0123456789abcdef0123456789abcdef | head -c 262144",
            ],
        );
        spec.timeout = Some(Duration::from_secs(5));
        let out = super::super::run_bounded_blocking(spec).expect("run");
        assert!(!out.timed_out);
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout.len(), 262_144);
    }

    #[test]
    fn login_shell_path_handles_bg_child_holding_stdout_and_runs_in_new_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Fake shell rc leaves a background child holding stdout open after printing the markers.
        let pid_file = dir.path().join("holder.pid");
        let meta_file = dir.path().join("probe.meta");
        let script = format!(
            "#!/bin/sh\n\
             (sleep 30) &\n\
             echo $! > '{pid}'\n\
             ps -o pid=,pgid=,tty= -p $$ > '{meta}'\n\
             printf '\\0{PATH_START_MARKER}\\0/opt/orca-test-bin:/usr/bin\\0{PATH_END_MARKER}\\0'\n\
             exit 0\n",
            pid = pid_file.display(),
            meta = meta_file.display(),
        );
        let fake_shell = dir.path().join("fake-shell");
        std::fs::write(&fake_shell, script).expect("write");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_shell, std::fs::Permissions::from_mode(0o755))
            .expect("chmod");

        let start = Instant::now();
        let captured = login_shell_path_with_shell(
            fake_shell.to_str().expect("utf8"),
            &[("HOME", dir.path().to_str().expect("utf8"))],
            Duration::from_millis(500),
        );
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(3), "probe hung: {elapsed:?}");
        assert_eq!(
            captured.as_deref(),
            Some(OsStr::new("/opt/orca-test-bin:/usr/bin"))
        );

        // Probe must lead its own process group (from setsid) with no controlling terminal.
        let meta = std::fs::read_to_string(&meta_file).expect("meta");
        let parts: Vec<&str> = meta.split_whitespace().collect();
        assert_eq!(parts.len(), 3, "unexpected ps output: {meta:?}");
        let probe_pid: i32 = parts[0].parse().expect("probe pid");
        let probe_pgid: i32 = parts[1].parse().expect("probe pgid");
        let probe_tty = parts[2];
        assert_eq!(probe_pid, probe_pgid, "probe did not lead its own group");
        assert!(
            matches!(probe_tty, "?" | "??" | "-"),
            "probe unexpectedly had a controlling tty: {probe_tty:?}"
        );
        // SAFETY: getsid(0) queries our own session ID.
        let our_sid = unsafe { nix::libc::getsid(0) };
        assert_ne!(probe_pid, our_sid);

        // Background holder spawned by the fake rc must have been killed with the session group.
        let holder_pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("holder")
            .trim()
            .parse()
            .expect("parse holder");
        // SAFETY: signal 0 only checks existence.
        let alive = unsafe { nix::libc::kill(holder_pid, 0) == 0 };
        if alive {
            // Clean up only the test's own holder if somehow still alive.
            // SAFETY: `holder_pid` was spawned by this test above.
            unsafe {
                let _ = nix::libc::kill(holder_pid, nix::libc::SIGKILL);
            }
        }
        assert!(!alive, "rc background holder survived timeout kill");
    }
}
