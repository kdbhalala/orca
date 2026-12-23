//! The unattended archive run: capped output, a deadline, and a stop that takes the whole tree.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

/// `HOOK_TIMEOUT`, `HOOK_OUTPUT_LIMIT_BYTES`, `SIGTERM_GRACE_MS`.
pub const TIMEOUT: Duration = Duration::from_secs(120);
pub const OUTPUT_CAP: usize = 10 * 1024 * 1024;
const GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub success: bool,
    /// Only an observed exit has a code.
    pub exit_code: Option<i32>,
    pub output: String,
}

fn shell(script: &str) -> std::io::Result<(Command, Option<tempfile::TempDir>)> {
    #[cfg(unix)]
    {
        let bash = if Path::new("/bin/bash").exists() {
            "/bin/bash"
        } else {
            "bash"
        };
        let mut command = Command::new(bash);
        command.arg("-c").arg(crate::runner::posix_script(script));
        command.process_group(0);
        Ok((command, None))
    }
    #[cfg(windows)]
    {
        let mut command =
            Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
        // `cmd /c` ends at the first line break, so several lines need a file.
        let dir = if script.contains(['\r', '\n']) {
            let dir = tempfile::Builder::new().prefix("orca-hook-").tempdir()?;
            let runner = dir.path().join("runner.cmd");
            std::fs::write(&runner, crate::windows_runner::build(script))?;
            command.args(["/d", "/c"]).arg(runner);
            Some(dir)
        } else {
            command
                .args(["/d", "/s", "/c"])
                .raw_arg(format!("\"{script}\""));
            None
        };
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        Ok((command, dir))
    }
}

async fn read_capped(
    stream: Option<impl AsyncRead + Unpin>,
    out: &mut (Vec<u8>, bool),
    cap: usize,
) {
    let Some(mut stream) = stream else {
        return;
    };
    let mut chunk = [0; 8192];
    loop {
        let n = match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let take = n.min(cap - out.0.len());
        out.0.extend_from_slice(&chunk[..take]);
        out.1 |= take < n;
    }
}

/// The script's descendants, including ones that left its process group.
#[cfg(unix)]
fn tree(pid: u32) -> Vec<nix::unistd::Pid> {
    let listing = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let rows: Vec<(u32, u32)> = listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect();
    let mut found = vec![pid];
    let mut next = 0;
    while next < found.len() {
        for (child, parent) in &rows {
            if *parent == found[next] && !found.contains(child) {
                found.push(*child);
            }
        }
        next += 1;
    }
    found
        .into_iter()
        .skip(1)
        .filter_map(|p| i32::try_from(p).ok())
        .map(nix::unistd::Pid::from_raw)
        .collect()
}

/// TERM, a grace period, then KILL, and returns only once the script's group is gone.
/// `pid` is taken at spawn: a reaped child has none, while its group can still hold members.
async fn stop(child: &mut Child, pid: u32) {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, kill, killpg};
        let Ok(group) = i32::try_from(pid).map(nix::unistd::Pid::from_raw) else {
            return;
        };
        let mut members = tree(pid);
        let _ = killpg(group, Signal::SIGTERM);
        for p in &members {
            let _ = kill(*p, Signal::SIGTERM);
        }
        let deadline = tokio::time::Instant::now() + GRACE;
        while tokio::time::Instant::now() < deadline {
            let exited = child.try_wait().is_ok_and(|s| s.is_some());
            if exited
                && killpg(group, None).is_err()
                && members.iter().all(|p| kill(*p, None).is_err())
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        members.extend(tree(pid));
        let _ = killpg(group, Signal::SIGKILL);
        for p in &members {
            let _ = kill(*p, Signal::SIGKILL);
        }
        let _ = child.wait().await;
        for _ in 0..100 {
            if killpg(group, None).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    #[cfg(windows)]
    {
        tokio::time::sleep(Duration::ZERO).await;
        orca_os::process::kill_process_tree(pid);
        let _ = child.wait().await;
    }
}

fn failed(output: &str, message: String, exit_code: Option<i32>) -> Outcome {
    Outcome {
        success: false,
        exit_code,
        output: format!("{output}\n{message}").trim().to_owned(),
    }
}

/// Runs `script` in `cwd`. A message on `cancel`, or its sender going away, stops the tree.
pub async fn run(
    script: &str,
    cwd: &Path,
    env: &[(String, String)],
    timeout: Duration,
    cancel: oneshot::Receiver<()>,
) -> Outcome {
    let (mut command, _runner) = match shell(script) {
        Ok(shell) => shell,
        Err(e) => return failed("", e.to_string(), None),
    };
    command
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A hook is not a pane: it must not borrow the identity of the pane Orca started from.
    for key in [
        "ORCA_TERMINAL_HANDLE",
        "ORCA_PANE_KEY",
        "ORCA_TAB_ID",
        "ORCA_AGENT_LAUNCH_TOKEN",
        "ORCA_AGENT_PANE",
    ] {
        command.env_remove(key);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return failed("", e.to_string(), None),
    };
    let pid = child.id();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (mut out, mut err) = ((Vec::new(), false), (Vec::new(), false));
    enum End {
        Exit(Option<i32>),
        Timeout,
        Cancel,
    }
    let end = {
        // As Node's `close`: a child that keeps a pipe open still counts as running.
        let done = async {
            let (status, (), ()) = tokio::join!(
                child.wait(),
                read_capped(stdout, &mut out, OUTPUT_CAP),
                read_capped(stderr, &mut err, OUTPUT_CAP),
            );
            status.ok().and_then(|s| s.code())
        };
        tokio::select! {
            code = done => End::Exit(code),
            () = tokio::time::sleep(timeout) => End::Timeout,
            _ = cancel => End::Cancel,
        }
    };
    if !matches!(end, End::Exit(_)) {
        if let Some(pid) = pid {
            stop(&mut child, pid).await;
        }
    }
    let text = |(bytes, truncated): (Vec<u8>, bool)| {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if truncated {
            format!("{text}\n[output truncated at {OUTPUT_CAP} bytes]")
        } else {
            text
        }
    };
    let output = format!("{}\n{}", text(out), text(err));
    match end {
        End::Exit(Some(0)) => Outcome {
            success: true,
            exit_code: Some(0),
            output: output.trim().to_owned(),
        },
        End::Exit(Some(code)) => failed(
            &output,
            format!("Command failed with exit code {code}."),
            Some(code),
        ),
        End::Exit(None) => failed(
            &output,
            "Command was terminated without reporting an exit code.".into(),
            None,
        ),
        End::Timeout => failed(
            &output,
            format!("Hook timed out after {}ms.", timeout.as_millis()),
            None,
        ),
        End::Cancel => failed(&output, "Hook was cancelled.".into(), None),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn alive(pid: i32) -> bool {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
    }

    #[tokio::test]
    async fn a_timeout_or_cancel_kills_the_children_too() {
        let dir = tempfile::tempdir().unwrap();
        // The child ignores TERM, so only the KILL after the grace period ends it.
        let script = "(trap '' TERM; exec sleep 60) &\necho $! > pid\nwait";
        for cancel_it in [false, true] {
            let (send, receive) = oneshot::channel();
            let limit = if cancel_it {
                TIMEOUT
            } else {
                Duration::from_millis(500)
            };
            let (outcome, ()) = tokio::join!(run(script, dir.path(), &[], limit, receive), async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if cancel_it {
                    send.send(()).unwrap();
                } else {
                    std::mem::drop(tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        drop(send);
                    }));
                }
            });
            assert!(
                !outcome.success && outcome.exit_code.is_none(),
                "{outcome:?}"
            );
            let pid: i32 = std::fs::read_to_string(dir.path().join("pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            for _ in 0..100 {
                if !alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(!alive(pid), "child {pid} survived");
        }
    }

    #[tokio::test]
    async fn a_child_that_outlives_the_script_is_still_killed() {
        let dir = tempfile::tempdir().unwrap();
        let (_keep, receive) = oneshot::channel();
        // The shell exits at once; its child keeps the output pipe open.
        let script = "sleep 60 &\necho $! > pid";
        let limit = Duration::from_millis(500);
        let outcome = run(script, dir.path(), &[], limit, receive).await;
        assert!(!outcome.success, "{outcome:?}");
        let pid: i32 = std::fs::read_to_string(dir.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        for _ in 0..100 {
            if !alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive(pid), "child {pid} survived");
    }

    #[tokio::test]
    async fn an_early_failure_reports_its_code() {
        let dir = tempfile::tempdir().unwrap();
        let (_keep, receive) = oneshot::channel();
        let outcome = run("echo a\nexit 3\necho b", dir.path(), &[], TIMEOUT, receive).await;
        assert_eq!(outcome.exit_code, Some(3));
        assert!(outcome.output.starts_with('a') && !outcome.output.contains("\nb"));
    }
}
