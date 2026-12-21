//! Port of native/journal-file-lock/main.c, same lock protocol so Electron Orca (which still
//! spawns the C helper) and Rust exclude each other and any SQLite connection on the same file.
//!
//! POSIX: a write lock (F_SETLK) on bytes 0x40000000..+512 of the main file, SQLite's pending,
//! reserved and shared bytes. Windows: a handle opened with only FILE_SHARE_DELETE. While held, no
//! SQLite connection can read or write the file. `retire` removes the main file, the -wal of
//! exactly the absorbed size and the -shm while still holding it.
//!
//! POSIX locks belong to the process: closing any other descriptor of the same file in this
//! process releases them. Do not open the locked file elsewhere in this process while held.

use std::fs::File;
use std::path::{Path, PathBuf};

/// Mirrors the helper's exit codes: 3 open/stat, 4 ineligible, 6 busy, 7 companions, 8 removal.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("lock {step} failed: {source}")]
    Os {
        step: &'static str,
        source: std::io::Error,
    },
    #[error("file is not eligible: needs a local, regular, single-link, non-symlink database")]
    Ineligible,
    #[error("lock held by another process")]
    Busy,
    #[error("companions still hold data (rollback journal, or a WAL of a different size)")]
    CompanionsPresent,
}

fn os(step: &'static str) -> impl FnOnce(std::io::Error) -> LockError {
    move |source| LockError::Os { step, source }
}

fn companion(main: &Path, suffix: &str) -> PathBuf {
    let mut name = main.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Absent is fine. Present must be a regular file, of exactly `size` bytes when `size` is given.
fn companion_ok(main: &Path, suffix: &str, size: Option<u64>) -> bool {
    match std::fs::symlink_metadata(companion(main, suffix)) {
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        Ok(meta) => meta.is_file() && size.is_none_or(|s| meta.len() == s),
    }
}

fn remove_companion(main: &Path, suffix: &str) -> Result<(), LockError> {
    match std::fs::remove_file(companion(main, suffix)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(os("unlink")(e)),
    }
}

/// A rollback journal of any size means an interrupted transaction: keep everything.
fn retire_allowed(main: &Path, wal_bytes: u64) -> Result<(), LockError> {
    let rollback_absent = matches!(
        std::fs::symlink_metadata(companion(main, "-journal")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    );
    if rollback_absent
        && companion_ok(main, "-wal", Some(wal_bytes))
        && companion_ok(main, "-shm", None)
    {
        Ok(())
    } else {
        Err(LockError::CompanionsPresent)
    }
}

/// The main-file lock, released on drop.
pub struct JournalLock {
    file: File,
    path: PathBuf,
}

/// `--check` mode: succeeds when the file could be locked here, without locking it.
pub fn check_eligible(path: &Path) -> Result<(), LockError> {
    platform::open(path, true).map(drop)
}

impl JournalLock {
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let file = platform::open(path, false)?;
        platform::lock(&file, path)?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }

    /// Removes the main file, a -wal of exactly `absorbed_wal_bytes` and the -shm while still
    /// holding the lock. Keeps everything when a rollback journal exists or the WAL size differs.
    pub fn retire(self, absorbed_wal_bytes: u64) -> Result<(), LockError> {
        platform::same_file(&self.file, &self.path)?;
        retire_allowed(&self.path, absorbed_wal_bytes)?;
        #[cfg(unix)]
        std::fs::remove_file(&self.path).map_err(os("unlink"))?;
        #[cfg(windows)]
        platform::unlink_main(self.file, &self.path)?;
        remove_companion(&self.path, "-wal")?;
        remove_companion(&self.path, "-shm")?;
        platform::sync_parent(&self.path)
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    pub fn open(path: &Path, check: bool) -> Result<File, LockError> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(!check)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(os("open"))?;
        if !is_local(&file).map_err(os("stat"))? {
            return Err(LockError::Ineligible);
        }
        let info = file.metadata().map_err(os("stat"))?;
        let named = std::fs::symlink_metadata(path).map_err(os("stat"))?;
        if !info.is_file()
            || info.nlink() != 1
            || info.dev() != named.dev()
            || info.ino() != named.ino()
        {
            return Err(LockError::Ineligible);
        }
        Ok(file)
    }

    #[cfg(target_os = "macos")]
    fn is_local(file: &File) -> std::io::Result<bool> {
        // SAFETY: zeroed statfs is a valid out buffer for fstatfs.
        let mut volume: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor is open for the duration of the call.
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut volume) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let name: Vec<u8> = volume
            .f_fstypename
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        Ok(name == b"apfs" || name == b"hfs")
    }

    #[cfg(not(target_os = "macos"))]
    fn is_local(file: &File) -> std::io::Result<bool> {
        // SAFETY: zeroed statfs is a valid out buffer for fstatfs.
        let mut volume: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor is open for the duration of the call.
        if unsafe { libc::fstatfs(file.as_raw_fd(), &mut volume) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // ext4, xfs, btrfs, zfs: the helper's allowlist.
        Ok(matches!(
            volume.f_type as u64,
            0xef53 | 0x5846_5342 | 0x9123_683e | 0x2fc1_2fc1
        ))
    }

    pub fn lock(file: &File, path: &Path) -> Result<(), LockError> {
        // SAFETY: zeroed flock is valid; every field the call reads is set below.
        let mut request: libc::flock = unsafe { std::mem::zeroed() };
        request.l_type = libc::F_WRLCK as _;
        request.l_whence = libc::SEEK_SET as _;
        request.l_start = 0x4000_0000;
        request.l_len = 512;
        // SAFETY: valid descriptor and a fully initialized flock.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &request) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(libc::EAGAIN | libc::EACCES) => LockError::Busy,
                _ => os("lock")(error),
            });
        }
        // The path may have been swapped between open and lock.
        same_file(file, path)
    }

    pub fn same_file(file: &File, path: &Path) -> Result<(), LockError> {
        let info = file.metadata().map_err(os("stat"))?;
        let named = std::fs::symlink_metadata(path).map_err(os("stat"))?;
        if info.dev() == named.dev() && info.ino() == named.ino() {
            Ok(())
        } else {
            Err(LockError::Ineligible)
        }
    }

    pub fn sync_parent(path: &Path) -> Result<(), LockError> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = File::open(parent).map_err(os("sync"))?;
        #[cfg(target_os = "macos")]
        {
            // SAFETY: valid descriptor; F_FULLFSYNC takes no argument.
            if unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_FULLFSYNC) } == 0 {
                return Ok(());
            }
        }
        dir.sync_all().map_err(os("sync"))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, GetDriveTypeW,
        GetFileInformationByHandle, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW,
        GetVolumePathNameW, SetFileInformationByHandle,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const DELETE: u32 = 0x0001_0000;
    const DRIVE_FIXED: u32 = 3;

    fn info(file: &File) -> std::io::Result<BY_HANDLE_FILE_INFORMATION> {
        // SAFETY: zeroed struct is a valid out buffer.
        let mut data: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: open handle, valid out pointer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut data) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(data)
    }

    /// NTFS on a fixed drive, like the helper.
    fn is_local_ntfs(file: &File) -> std::io::Result<bool> {
        let handle = file.as_raw_handle() as HANDLE;
        let mut final_path = vec![0u16; 32768];
        // SAFETY: buffer length matches the size passed.
        let len = unsafe {
            GetFinalPathNameByHandleW(handle, final_path.as_mut_ptr(), 32768, FILE_NAME_NORMALIZED)
        };
        if len == 0 || len >= 32768 {
            return Err(std::io::Error::last_os_error());
        }
        final_path[len as usize] = 0;
        let mut volume = vec![0u16; 261];
        // SAFETY: NUL-terminated input, 261-element output buffer.
        if unsafe { GetVolumePathNameW(final_path.as_ptr(), volume.as_mut_ptr(), 261) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut fs = [0u16; 32];
        // SAFETY: only the file-system-name buffer is requested.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let name: Vec<u16> = fs.iter().copied().take_while(|c| *c != 0).collect();
        // SAFETY: `volume` is NUL-terminated by GetVolumePathNameW.
        let drive = unsafe { GetDriveTypeW(volume.as_ptr()) };
        Ok(drive == DRIVE_FIXED && name == "NTFS".encode_utf16().collect::<Vec<_>>())
    }

    pub fn open(path: &Path, check: bool) -> Result<File, LockError> {
        let mut options = std::fs::OpenOptions::new();
        // Sharing only delete keeps every other opener, SQLite included, out while this is held.
        options
            .access_mode(if check { 0x80 } else { GENERIC_READ | DELETE })
            .share_mode(if check {
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
            } else {
                FILE_SHARE_DELETE
            })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let file = options.open(path).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
                LockError::Busy
            } else {
                os("open")(e)
            }
        })?;
        let data = info(&file).map_err(os("stat"))?;
        if data.nNumberOfLinks != 1
            || data.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
            || !is_local_ntfs(&file).map_err(os("stat"))?
        {
            return Err(LockError::Ineligible);
        }
        same_file(&file, path)?;
        Ok(file)
    }

    /// The handle is the lock; opening without sharing already excluded everyone else.
    pub fn lock(_file: &File, _path: &Path) -> Result<(), LockError> {
        Ok(())
    }

    pub fn same_file(file: &File, path: &Path) -> Result<(), LockError> {
        let held = info(file).map_err(os("stat"))?;
        let named = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(os("stat"))?;
        let current = info(&named).map_err(os("stat"))?;
        if held.dwVolumeSerialNumber == current.dwVolumeSerialNumber
            && held.nFileIndexHigh == current.nFileIndexHigh
            && held.nFileIndexLow == current.nFileIndexLow
        {
            Ok(())
        } else {
            Err(LockError::Ineligible)
        }
    }

    /// The held handle is the only one, so marking it delete-on-close then closing removes the file.
    pub fn unlink_main(file: File, _path: &Path) -> Result<(), LockError> {
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: open handle; struct size matches the class.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as HANDLE,
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(os("unlink")(std::io::Error::last_os_error()));
        }
        drop(file);
        Ok(())
    }

    /// NTFS journals the directory change; there is no portable directory fsync.
    pub fn sync_parent(_path: &Path) -> Result<(), LockError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    const HOLD_ENV: &str = "ORCA_DB_LOCK_HOLDER";

    /// Re-run this test binary as the lock holder in another process (POSIX locks do not
    /// conflict within one process). It prints "locked", then waits for stdin to close.
    #[test]
    fn lock_holder_child() {
        let Ok(path) = std::env::var(HOLD_ENV) else {
            return;
        };
        let _lock = JournalLock::acquire(Path::new(&path)).unwrap();
        println!("locked");
        std::io::stdout().flush().unwrap();
        let mut sink = String::new();
        let _ = std::io::stdin().read_line(&mut sink);
    }

    fn spawn_holder(path: &Path) -> (std::process::Child, std::process::ChildStdin) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lock::tests::lock_holder_child", "--nocapture"])
            .env(HOLD_ENV, path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
        for line in lines {
            if line.unwrap().trim() == "locked" {
                break;
            }
        }
        (child, stdin)
    }

    fn temp_db() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.db");
        std::fs::write(&path, b"x").unwrap();
        (dir, path)
    }

    #[test]
    fn second_process_is_refused_while_held_and_succeeds_after_release() {
        let (_dir, path) = temp_db();
        let (mut child, stdin) = spawn_holder(&path);
        assert!(matches!(JournalLock::acquire(&path), Err(LockError::Busy)));
        drop(stdin);
        child.wait().unwrap();
        JournalLock::acquire(&path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn held_lock_blocks_sqlite_in_another_process_view() {
        // The same byte range SQLite's own shared lock uses, so a connection sees BUSY.
        let (_dir, path) = temp_db();
        let db = path.with_file_name("s.db");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE t (a)")
            .unwrap();
        let (mut child, stdin) = spawn_holder(&db);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.busy_timeout(std::time::Duration::from_millis(0))
            .unwrap();
        let read: rusqlite::Result<i64> =
            conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0));
        assert!(read.is_err());
        drop(stdin);
        child.wait().unwrap();
        let read: i64 = conn
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(read, 0);
    }

    #[test]
    fn retire_removes_main_wal_of_exact_size_and_shm() {
        let (_dir, path) = temp_db();
        std::fs::write(companion(&path, "-wal"), [0u8; 10]).unwrap();
        std::fs::write(companion(&path, "-shm"), [0u8; 3]).unwrap();
        JournalLock::acquire(&path).unwrap().retire(10).unwrap();
        for suffix in ["", "-wal", "-shm"] {
            assert!(!companion(&path, suffix).exists());
        }
    }

    #[test]
    fn retire_keeps_everything_for_wrong_wal_size_or_rollback_journal() {
        let (_dir, path) = temp_db();
        std::fs::write(companion(&path, "-wal"), [0u8; 10]).unwrap();
        let lock = JournalLock::acquire(&path).unwrap();
        assert!(matches!(lock.retire(11), Err(LockError::CompanionsPresent)));
        assert!(path.exists() && companion(&path, "-wal").exists());

        std::fs::write(companion(&path, "-journal"), b"").unwrap();
        let lock = JournalLock::acquire(&path).unwrap();
        assert!(matches!(lock.retire(10), Err(LockError::CompanionsPresent)));
        assert!(path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_and_hardlink_are_ineligible() {
        let (dir, path) = temp_db();
        let link = dir.path().join("link.db");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(JournalLock::acquire(&link).is_err());
        let hard = dir.path().join("hard.db");
        std::fs::hard_link(&path, &hard).unwrap();
        assert!(matches!(check_eligible(&path), Err(LockError::Ineligible)));
    }

    /// Protocol compatibility with the C helper both ways, when a C compiler is present.
    #[cfg(unix)]
    #[test]
    fn interoperates_with_native_c_helper() {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../native/journal-file-lock/main.c");
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("jfl");
        let built = Command::new("cc").arg(&source).arg("-o").arg(&bin).output();
        let output = built.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let path = dir.path().join("j.db");
        std::fs::write(&path, b"x").unwrap();

        // Rust holds, C helper must report busy (exit 6).
        let lock = JournalLock::acquire(&path).unwrap();
        let status = Command::new(&bin)
            .arg(&path)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(6));
        drop(lock);

        // C helper holds, Rust must report busy.
        let mut child = Command::new(&bin)
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut first)
            .unwrap();
        assert_eq!(first.trim(), "locked");
        assert!(matches!(JournalLock::acquire(&path), Err(LockError::Busy)));
        drop(child.stdin.take());
        child.wait().unwrap();
        JournalLock::acquire(&path).unwrap();
    }
}
