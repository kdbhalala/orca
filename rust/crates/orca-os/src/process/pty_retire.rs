//! Electron-compatible POSIX PTY process-tree retirement with identity checks.
//! Mirrors `src/main/pty/process-retirement/{posix-pty-root-hangup,pty-descendant-termination,pty-shell-job-preservation}.ts`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Grace window for a root shell to run its EXIT traps and save history after SIGHUP.
pub const ROOT_SHELL_HANGUP_GRACE: Duration = Duration::from_millis(1_000);

#[cfg(unix)]
const PS_TIMEOUT: Duration = Duration::from_millis(1_000);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PosixProcRow {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// Foreground process group of the row's controlling terminal; `<= 0` when none.
    pub tpgid: i32,
    pub zombie: bool,
    pub tty: String,
    /// Verbatim `ps -o lstart=` value used for process identity matching.
    pub started_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DescendantSnapshot {
    pub root: Option<PosixProcRow>,
    pub descendants: Vec<PosixProcRow>,
    pub captured_at_ms: i64,
}

/// Parses `ps -ax -o pid=,ppid=,pgid=,tpgid=,stat=,tty=,lstart=` lines.
#[must_use]
pub fn parse_ps_rows(output: &str) -> Vec<PosixProcRow> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(pid_s), Some(ppid_s), Some(pgid_s), Some(tpgid_s), Some(stat_s), Some(tty_s)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let (Ok(pid), Ok(ppid), Ok(pgid), Ok(tpgid)) = (
            pid_s.parse::<u32>(),
            ppid_s.parse::<u32>(),
            pgid_s.parse::<u32>(),
            tpgid_s.parse::<i32>(),
        ) else {
            continue;
        };
        let started_at = parts.collect::<Vec<_>>().join(" ");
        if started_at.is_empty() {
            continue;
        }
        rows.push(PosixProcRow {
            pid,
            ppid,
            pgid,
            tpgid,
            zombie: stat_s.starts_with('Z'),
            tty: tty_s.to_owned(),
            started_at,
        });
    }
    rows
}

/// Collects transitive descendants of `root_pid` using cycle-safe BFS.
/// Missing, duplicate, or zombie roots cannot authorize ancestry and return empty.
#[must_use]
pub fn collect_descendants(
    root_pid: u32,
    rows: &[PosixProcRow],
    captured_at_ms: i64,
) -> DescendantSnapshot {
    let mut children: HashMap<u32, Vec<&PosixProcRow>> = HashMap::new();
    let mut root_row: Option<&PosixProcRow> = None;
    let mut duplicate_root = false;
    for row in rows {
        if row.pid == root_pid {
            duplicate_root = root_row.is_some();
            if root_row.is_none() {
                root_row = Some(row);
            }
            continue;
        }
        children.entry(row.ppid).or_default().push(row);
    }
    let Some(root) = root_row.filter(|r| !duplicate_root && !r.zombie) else {
        return DescendantSnapshot {
            root: None,
            descendants: Vec::new(),
            captured_at_ms,
        };
    };
    let mut descendants = Vec::new();
    let mut visited = HashSet::from([root_pid]);
    let mut queue = VecDeque::from([root_pid]);
    while let Some(pid) = queue.pop_front() {
        for child in children.get(&pid).map(Vec::as_slice).unwrap_or(&[]) {
            if visited.insert(child.pid) {
                descendants.push((*child).clone());
                queue.push_back(child.pid);
            }
        }
    }
    DescendantSnapshot {
        root: Some(root.clone()),
        descendants,
        captured_at_ms,
    }
}

/// Excludes shell-owned background job groups on graceful close, letting SIGHUP decide their fate.
/// Matches `excludeShellBackgroundJobs` in `pty-shell-job-preservation.ts`.
#[must_use]
pub fn exclude_shell_background_jobs(
    snapshot: &DescendantSnapshot,
) -> (Vec<PosixProcRow>, HashSet<u32>) {
    let Some(root) = &snapshot.root else {
        return (snapshot.descendants.clone(), HashSet::new());
    };
    let bg_pgids: HashSet<u32> = snapshot
        .descendants
        .iter()
        .filter(|row| {
            row.pid == row.pgid
                && row.ppid == root.pid
                && row.pgid != root.pgid
                && row.tpgid > 0
                && row.pgid as i32 != row.tpgid
        })
        .map(|row| row.pgid)
        .collect();
    if bg_pgids.is_empty() {
        return (snapshot.descendants.clone(), bg_pgids);
    }
    let sweep = snapshot
        .descendants
        .iter()
        .filter(|row| !bg_pgids.contains(&row.pgid))
        .cloned()
        .collect();
    (sweep, bg_pgids)
}

/// Returns rows from `recorded` still live in `live` with matching `started_at` and `pgid`.
/// Duplicate PIDs in `live` are ambiguous and rejected.
#[must_use]
pub fn live_identity_matches(
    recorded: &[PosixProcRow],
    live: &[PosixProcRow],
) -> Vec<PosixProcRow> {
    let expected: HashSet<u32> = recorded.iter().map(|r| r.pid).collect();
    let mut live_by_pid: HashMap<u32, Option<&PosixProcRow>> = HashMap::new();
    for row in live {
        if expected.contains(&row.pid) {
            live_by_pid
                .entry(row.pid)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(row));
        }
    }
    recorded
        .iter()
        .filter(|row| {
            matches!(
                live_by_pid.get(&row.pid).copied().flatten(),
                Some(cur) if !cur.zombie && cur.started_at == row.started_at && cur.pgid == row.pgid
            )
        })
        .cloned()
        .collect()
}

/// Blocks until `pid` exits WITHOUT reaping it (keeps PID reserved as a zombie on Unix).
#[cfg(unix)]
pub fn wait_no_reap(pid: u32) {
    let Ok(raw) = nix::libc::pid_t::try_from(pid) else {
        return;
    };
    if raw <= 1 {
        return;
    }
    loop {
        // SAFETY: `siginfo_t` is plain C data; all-zero is a valid initial buffer for `waitid`.
        let mut info: nix::libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: `raw` is a validated child PID (> 1) and `info` is a valid stack buffer.
        let rc = unsafe {
            nix::libc::waitid(
                nix::libc::P_PID,
                raw as nix::libc::id_t,
                &mut info,
                nix::libc::WEXITED | nix::libc::WNOWAIT,
            )
        };
        if rc == 0 {
            return;
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(nix::libc::EINTR) {
            continue;
        }
        return;
    }
}

#[cfg(unix)]
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(unix)]
pub fn read_posix_proc_table() -> Option<Vec<PosixProcRow>> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("ps")
        .args(["-ax", "-o", "pid=,ppid=,pgid=,tpgid=,stat=,tty=,lstart="])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + PS_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    output
        .status
        .success()
        .then(|| parse_ps_rows(&String::from_utf8_lossy(&output.stdout)))
}

#[cfg(unix)]
fn has_controlling_tty(tty: &str) -> bool {
    !tty.is_empty() && tty != "?" && tty != "??" && tty != "-"
}

/// Captures descendants and kills non-preserved jobs (including foreground jobs ignoring SIGHUP)
/// after verifying live process identity, then sends SIGHUP to `root_pid` alone so the shell
/// saves history and runs EXIT traps. Caller must hold the reap guard so `root_pid` stays live.
#[cfg(unix)]
pub fn retire_posix_pty_root_locked(
    root_pid: u32,
    preserve_background_jobs: bool,
) -> Option<(DescendantSnapshot, Vec<PosixProcRow>)> {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    let Ok(raw_root) = i32::try_from(root_pid) else {
        return None;
    };
    if raw_root <= 1 {
        return None;
    }
    let our_pid = std::process::id();
    let initial_rows = read_posix_proc_table();
    let snapshot = initial_rows
        .as_deref()
        .map(|rows| collect_descendants(root_pid, rows, now_ms()));
    let (mut sweep, bg_pgids) = match &snapshot {
        Some(snap) if preserve_background_jobs => exclude_shell_background_jobs(snap),
        Some(snap) => (snap.descendants.clone(), HashSet::new()),
        None => (Vec::new(), HashSet::new()),
    };

    // Include any non-preserved jobs attached to the root's controlling TTY (e.g. fg job ignoring SIGHUP).
    if let (Some(snap), Some(rows)) = (&snapshot, initial_rows.as_deref())
        && let Some(root) = &snap.root
        && has_controlling_tty(&root.tty)
        && !rows.iter().any(|r| r.pid == our_pid && r.tty == root.tty)
    {
        let mut seen: HashSet<u32> = sweep.iter().map(|r| r.pid).collect();
        seen.insert(root.pid);
        for row in rows {
            if row.tty == root.tty
                && !row.zombie
                && row.pid != our_pid
                && !bg_pgids.contains(&row.pgid)
                && seen.insert(row.pid)
            {
                sweep.push(row.clone());
            }
        }
    }

    // Re-read process table to verify live identity before signalling descendants.
    if !sweep.is_empty()
        && let Some(live) = read_posix_proc_table()
    {
        let verified = live_identity_matches(&sweep, &live);
        // Signal non-preserved jobs (separate process groups get SIGKILL so HUP-immune fg jobs die;
        // other descendants get SIGTERM first).
        let root_pgid = snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .map(|r| r.pgid);
        for row in &verified {
            if row.pid <= 1 || row.pid == root_pid || row.pid == our_pid {
                continue;
            }
            let Ok(p) = i32::try_from(row.pid) else {
                continue;
            };
            let sig = if Some(row.pgid) != root_pgid {
                Signal::SIGKILL
            } else {
                Signal::SIGTERM
            };
            let _ = kill(Pid::from_raw(p), sig);
        }
        sweep = verified;
    }

    // Hang up the root shell alone so it runs EXIT traps and saves history.
    let _ = kill(Pid::from_raw(raw_root), Signal::SIGHUP);

    snapshot.map(|snap| (snap, sweep))
}

/// Escalates a surviving root shell and any still-matching non-preserved descendants to SIGKILL.
/// Caller must re-check `!exited` while holding the reap guard before calling.
#[cfg(unix)]
pub fn force_kill_posix_pty_survivors_locked(root_pid: u32, recorded_descendants: &[PosixProcRow]) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    let Ok(raw_root) = i32::try_from(root_pid) else {
        return;
    };
    if raw_root <= 1 {
        return;
    }
    let our_pid = std::process::id();
    if !recorded_descendants.is_empty()
        && let Some(live) = read_posix_proc_table()
    {
        for row in live_identity_matches(recorded_descendants, &live) {
            if row.pid <= 1 || row.pid == root_pid || row.pid == our_pid {
                continue;
            }
            if let Ok(p) = i32::try_from(row.pid) {
                let _ = kill(Pid::from_raw(p), Signal::SIGKILL);
            }
        }
    }
    let _ = kill(Pid::from_raw(raw_root), Signal::SIGKILL);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, ppid: u32, pgid: u32, tpgid: i32, tty: &str, started: &str) -> PosixProcRow {
        PosixProcRow {
            pid,
            ppid,
            pgid,
            tpgid,
            zombie: false,
            tty: tty.to_owned(),
            started_at: started.to_owned(),
        }
    }

    #[test]
    fn excludes_only_shell_background_jobs_and_rejects_mismatched_identity() {
        let rows = vec![
            row(100, 1, 100, 200, "ttys009", "Mon Dec 22 10:00:00 2026"),
            // Foreground job in separate group (pgid == tpgid): must be killed.
            row(200, 100, 200, 200, "ttys009", "Mon Dec 22 10:00:01 2026"),
            // Background job in separate group (pgid != tpgid): preserved for SIGHUP.
            row(300, 100, 300, 200, "ttys009", "Mon Dec 22 10:00:02 2026"),
            // Grandchild of foreground job: must be killed.
            row(201, 200, 200, 200, "ttys009", "Mon Dec 22 10:00:01 2026"),
        ];
        let snap = collect_descendants(100, &rows, 1_000_000);
        let (sweep, bg) = exclude_shell_background_jobs(&snap);
        let sweep_pids: Vec<u32> = sweep.iter().map(|r| r.pid).collect();
        assert_eq!(sweep_pids, vec![200, 201]);
        assert!(bg.contains(&300));
        assert!(!bg.contains(&200));

        // Recycled PID with a different start time must NOT match.
        let mut live = rows.clone();
        live[1].started_at = "Mon Dec 22 10:00:09 2026".to_owned();
        let matched: Vec<u32> = live_identity_matches(&sweep, &live)
            .iter()
            .map(|r| r.pid)
            .collect();
        assert_eq!(matched, vec![201]);
    }
}
