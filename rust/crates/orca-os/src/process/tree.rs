//! Verified process-tree termination.
//! Unix: the child leads its own process group and `killpg` reaches the tree.
//! Windows: the child joins a Job Object created WITHOUT `BREAKAWAY_OK`, so MSYS/Git Bash
//! children cannot escape it. Limit: a Unix daemon that calls `setsid` leaves the group.

use std::io;
use std::time::{Duration, Instant};

const VERIFY_DEADLINE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(5);

/// Outcome of a tree kill, proven by the OS rather than assumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillVerdict {
    /// No process of the tree remains.
    Exited,
    /// Some process was still alive when the deadline passed.
    StillAlive,
}

#[cfg(unix)]
pub struct TreeHandle {
    pgid: nix::unistd::Pid,
}

#[cfg(unix)]
impl TreeHandle {
    pub fn attach(child: &tokio::process::Child) -> io::Result<Self> {
        let pid = child
            .id()
            .and_then(|p| i32::try_from(p).ok())
            .ok_or_else(|| io::Error::other("child already exited"))?;
        Ok(Self {
            pgid: nix::unistd::Pid::from_raw(pid),
        })
    }

    pub fn terminate(&self) {
        // ESRCH only means the group is already gone.
        let _ = nix::sys::signal::killpg(self.pgid, nix::sys::signal::Signal::SIGKILL);
    }

    fn group_gone(&self) -> bool {
        matches!(
            nix::sys::signal::killpg(self.pgid, None),
            Err(nix::errno::Errno::ESRCH)
        )
    }
}

#[cfg(windows)]
pub struct TreeHandle {
    job: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: a Job Object handle is a process-wide kernel handle usable from any thread.
#[cfg(windows)]
unsafe impl Send for TreeHandle {}
// SAFETY: see above; the calls we make on it are thread-safe.
#[cfg(windows)]
unsafe impl Sync for TreeHandle {}

#[cfg(windows)]
impl TreeHandle {
    pub fn attach(child: &tokio::process::Child) -> io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        let process = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("child already exited"))?;
        // SAFETY: null attributes and name are valid; the result is checked.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = Self { job };
        // SAFETY: plain data struct; all-zero is valid. BREAKAWAY_OK is deliberately not set.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` outlives the call and the size matches its type.
        let ok = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both handles are live; `process` is owned by the tokio child.
        if unsafe { AssignProcessToJobObject(job, process.cast()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // Tokio closes the primary thread handle. Resume only after job assignment.
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
        }
        // SAFETY: the suspended child's process handle stays live throughout this call.
        let status = unsafe { NtResumeProcess(process) };
        if status < 0 {
            return Err(io::Error::other(format!(
                "NtResumeProcess failed: {status:#x}"
            )));
        }
        Ok(handle)
    }

    pub fn terminate(&self) {
        // SAFETY: `self.job` is a live job handle.
        unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1) };
    }

    fn group_gone(&self) -> bool {
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        // SAFETY: plain data struct; all-zero is valid.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `info` outlives the call and the size matches its type.
        let ok = unsafe {
            QueryInformationJobObject(
                self.job,
                JobObjectBasicAccountingInformation,
                std::ptr::addr_of_mut!(info).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        ok != 0 && info.ActiveProcesses == 0
    }
}

#[cfg(windows)]
impl Drop for TreeHandle {
    fn drop(&mut self) {
        // SAFETY: closed exactly once; KILL_ON_JOB_CLOSE reaps any leftover member.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.job) };
    }
}

impl TreeHandle {
    /// Polls until the OS reports no member left, or the deadline passes.
    /// On Unix, reap the root child first: an unreaped zombie still counts as a group member.
    pub async fn verify_gone(&self) -> KillVerdict {
        let deadline = Instant::now() + VERIFY_DEADLINE;
        loop {
            if self.group_gone() {
                return KillVerdict::Exited;
            }
            if Instant::now() >= deadline {
                return KillVerdict::StillAlive;
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Kills a process and its group (when `pid` leads its own process group) or just `pid`.
/// For interactive PTY shells whose jobs live in separate groups, use `pty_retire` instead.
#[cfg(unix)]
pub fn kill_process_tree(pid: u32) {
    let Ok(raw) = i32::try_from(pid) else {
        return;
    };
    if raw <= 1 {
        return;
    }
    let target = nix::unistd::Pid::from_raw(raw);
    if nix::unistd::getpgid(Some(target)) == Ok(target) {
        let _ = nix::sys::signal::killpg(target, nix::sys::signal::Signal::SIGKILL);
    } else {
        let _ = nix::sys::signal::kill(target, nix::sys::signal::Signal::SIGKILL);
    }
}

/// Kills a spawned PTY process and its descendants via Toolhelp32 snapshot.
#[cfg(windows)]
pub fn kill_process_tree(pid: u32) {
    if pid <= 1 {
        return;
    }
    let mut targets = super::table::read_process_table()
        .map(|rows| super::table::descendants(&rows, pid))
        .unwrap_or_default();
    targets.push(pid);
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    for p in targets {
        // SAFETY: plain Win32 call; handle is checked and closed immediately.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, p) };
        if !handle.is_null() {
            unsafe {
                let _ = TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
}
