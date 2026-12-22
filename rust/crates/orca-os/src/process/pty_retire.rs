//! Electron-compatible POSIX PTY process-tree retirement with identity checks.
//! Mirrors `src/main/pty/process-retirement/{posix-pty-root-hangup,pty-descendant-termination,pty-shell-job-preservation}.ts`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
/// Returns `false` when it could not observe the exit; `pid` may still be running then.
#[cfg(unix)]
#[must_use]
pub fn wait_no_reap(pid: u32) -> bool {
    let Ok(raw) = nix::libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw <= 1 {
        return false;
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
            return true;
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(nix::libc::EINTR) {
            continue;
        }
        return false;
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
    let mut spec = super::ProcessSpec::new(
        "ps",
        ["-ax", "-o", "pid=,ppid=,pgid=,tpgid=,stat=,tty=,lstart="],
    );
    spec.env.push(("LC_ALL".into(), "C".into()));
    spec.timeout = Some(PS_TIMEOUT);
    spec.max_stdout_bytes = 16 * 1024 * 1024;
    spec.max_stderr_bytes = 64 * 1024;
    let out = super::run_bounded_blocking(spec).ok()?;
    if out.timed_out || out.exit_code != Some(0) {
        return None;
    }
    Some(parse_ps_rows(&String::from_utf8_lossy(&out.stdout)))
}

#[cfg(unix)]
fn collect_sweep_for_root(
    root_pid: u32,
    preserve_background_jobs: bool,
    initial_rows: &[PosixProcRow],
    captured_at_ms: i64,
    our_pid: u32,
) -> (Option<DescendantSnapshot>, Vec<PosixProcRow>) {
    let snapshot = collect_descendants(root_pid, initial_rows, captured_at_ms);
    let (mut sweep, bg_pgids) = if preserve_background_jobs {
        exclude_shell_background_jobs(&snapshot)
    } else {
        (snapshot.descendants.clone(), HashSet::new())
    };
    if let Some(root) = &snapshot.root
        && has_controlling_tty(&root.tty)
        && !initial_rows
            .iter()
            .any(|r| r.pid == our_pid && r.tty == root.tty)
    {
        let mut seen: HashSet<u32> = sweep.iter().map(|r| r.pid).collect();
        seen.insert(root.pid);
        for row in initial_rows {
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
    (Some(snapshot), sweep)
}

#[cfg(unix)]
fn signal_verified_root(
    root_pid: u32,
    snapshot: Option<&DescendantSnapshot>,
    sweep: &[PosixProcRow],
    live_rows: Option<&[PosixProcRow]>,
    our_pid: u32,
) -> Vec<PosixProcRow> {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    let Ok(raw_root) = i32::try_from(root_pid) else {
        return Vec::new();
    };
    if raw_root <= 1 {
        return Vec::new();
    }
    let mut verified_out = Vec::new();
    if !sweep.is_empty()
        && let Some(live) = live_rows
    {
        let verified = live_identity_matches(sweep, live);
        let root_pgid = snapshot.and_then(|s| s.root.as_ref()).map(|r| r.pgid);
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
        verified_out = verified;
    }
    // Hang up the root shell alone so it runs EXIT traps and saves history.
    let _ = kill(Pid::from_raw(raw_root), Signal::SIGHUP);
    verified_out
}

/// Retires many POSIX PTY roots using ONE snapshot `ps` read and ONE verification `ps` read total.
/// Callers must hold each root's reap guard for the duration of this call.
#[cfg(unix)]
pub fn retire_posix_roots_batch(roots: &[(u32, bool)]) -> Vec<Vec<PosixProcRow>> {
    if roots.is_empty() {
        return Vec::new();
    }
    let our_pid = std::process::id();
    let initial_rows = read_posix_proc_table();
    let captured_at_ms = now_ms();
    let plans: Vec<(Option<DescendantSnapshot>, Vec<PosixProcRow>)> = roots
        .iter()
        .map(|&(pid, preserve_bg)| match initial_rows.as_deref() {
            Some(rows) if pid > 1 => {
                collect_sweep_for_root(pid, preserve_bg, rows, captured_at_ms, our_pid)
            }
            _ => (None, Vec::new()),
        })
        .collect();
    let need_verify = plans.iter().any(|(_, sweep)| !sweep.is_empty());
    let live_rows = if need_verify {
        read_posix_proc_table()
    } else {
        None
    };
    roots
        .iter()
        .zip(plans.iter())
        .map(|(&(pid, _), (snap, sweep))| {
            signal_verified_root(pid, snap.as_ref(), sweep, live_rows.as_deref(), our_pid)
        })
        .collect()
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
    if root_pid <= 1 {
        return None;
    }
    let our_pid = std::process::id();
    let initial_rows = read_posix_proc_table();
    let captured_at_ms = now_ms();
    let (snap, sweep) = match initial_rows.as_deref() {
        Some(rows) => collect_sweep_for_root(
            root_pid,
            preserve_background_jobs,
            rows,
            captured_at_ms,
            our_pid,
        ),
        None => (None, Vec::new()),
    };
    let live_rows = if !sweep.is_empty() {
        read_posix_proc_table()
    } else {
        None
    };
    let verified = signal_verified_root(
        root_pid,
        snap.as_ref(),
        &sweep,
        live_rows.as_deref(),
        our_pid,
    );
    snap.map(|s| (s, verified))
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
