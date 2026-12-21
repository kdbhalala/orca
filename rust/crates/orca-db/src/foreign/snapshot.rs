//! Ports chromium-cookie-snapshot.ts and browser-history-snapshot.ts.

use std::ffi::OsString;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, SystemTime};

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags};

use super::{ForeignError, Result};

const RETRY_DELAYS_MS: [u64; 5] = [0, 10, 25, 75, 200];
const TEMP_PREFIX: &str = "orca-foreign-db-";
const STALE_COPY: Duration = Duration::from_secs(10 * 60);
/// SQLite rolls a journal back only while its header holds this magic; commit zeroes it (pager.c).
const ROLLBACK_JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

/// Runs `read` on a consistent view of the database at `path` without writing to it or its
/// sidecars. `max_copy_bytes` bounds the temp copy a live WAL needs. `read` can run again when the
/// source changed underneath it, so it must not have side effects.
pub fn read_database<T>(
    path: &Path,
    max_copy_bytes: u64,
    mut read: impl FnMut(&Connection) -> Result<T>,
) -> Result<T> {
    let source = resolve(path)?;
    let mut last = ForeignError::Changed;
    for delay in RETRY_DELAYS_MS {
        std::thread::sleep(Duration::from_millis(delay));
        match attempt(&source, max_copy_bytes, &mut read) {
            Err(error @ (ForeignError::Changed | ForeignError::Busy)) => last = error,
            outcome => return outcome,
        }
    }
    Err(last)
}

fn attempt<T>(
    source: &Path,
    max_copy_bytes: u64,
    read: &mut impl FnMut(&Connection) -> Result<T>,
) -> Result<T> {
    let database = open_regular(source)?;
    let before = state(source)?;
    if hot_journal(source)? {
        return Err(ForeignError::Changed);
    }
    let unchanged = || -> Result<()> {
        if state(source)? == before && !hot_journal(source)? {
            Ok(())
        } else {
            Err(ForeignError::Changed)
        }
    };

    // An empty WAL holds no frames, so the main file alone is complete.
    if before.1.as_ref().is_none_or(|wal| wal.size == 0) {
        let result = open(&immutable_uri(source)?, OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .and_then(|conn| read(&conn));
        unchanged()?;
        return result;
    }

    let wal = match open_regular(&sidecar(source, "-wal")) {
        Err(ForeignError::NotFound) => return Err(ForeignError::Changed),
        wal => wal?,
    };
    let size = |file: &File| file.metadata().map(|m| m.len()).map_err(source_error);
    if size(&database)?.saturating_add(size(&wal)?) > max_copy_bytes {
        return Err(ForeignError::TooLarge {
            limit: max_copy_bytes,
        });
    }
    let dir = private_dir()?;
    let copy = dir.path().join("copy.db");
    // The mutable -shm is skipped: SQLite rebuilds it beside the copied WAL.
    copy_file(&database, &copy, max_copy_bytes)?;
    copy_file(&wal, &sidecar(&copy, "-wal"), max_copy_bytes)?;
    unchanged()?;
    // `conn` drops before `dir`, so Windows can delete the copy.
    let conn = open(&uri(&copy)?, OpenFlags::empty())?;
    read(&conn)
}

/// Resolves symlinked parent folders; a symlink at the database itself stays and is refused.
fn resolve(path: &Path) -> Result<PathBuf> {
    // Windows canonical paths are verbatim (`\\?\`), which SQLite URIs cannot carry.
    if cfg!(windows) {
        return Ok(path.to_path_buf());
    }
    let name = path.file_name().ok_or(ForeignError::NotRegularFile)?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Ok(parent.canonicalize().map_err(source_error)?.join(name))
}

fn source_error(error: io::Error) -> ForeignError {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ELOOP) {
        return ForeignError::NotRegularFile;
    }
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION: Chrome holds Cookies exclusively.
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(32 | 33)) {
        return ForeignError::Busy;
    }
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => ForeignError::NotFound,
        // Antivirus scans surface as access denied on Windows, and pass on retry.
        ErrorKind::PermissionDenied if cfg!(windows) => ForeignError::Busy,
        ErrorKind::PermissionDenied => ForeignError::PermissionDenied,
        ErrorKind::ResourceBusy => ForeignError::Busy,
        _ => ForeignError::Io(error),
    }
}

fn open_regular(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    // O_NONBLOCK keeps a FIFO planted at the path from blocking the open.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    if path.symlink_metadata().map_err(source_error)?.is_symlink() {
        return Err(ForeignError::NotRegularFile);
    }
    let file = options.open(path).map_err(source_error)?;
    if file.metadata().map_err(source_error)?.is_file() {
        Ok(file)
    } else {
        Err(ForeignError::NotRegularFile)
    }
}

#[derive(PartialEq)]
struct FileState {
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64, i64, i64),
}

impl FileState {
    fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            inode: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

/// The main file and its WAL. A missing main file is an error, a missing WAL is `None`.
fn state(source: &Path) -> Result<(FileState, Option<FileState>)> {
    let main = source.symlink_metadata().map_err(source_error)?;
    let wal = match sidecar(source, "-wal").symlink_metadata() {
        Ok(meta) => Some(FileState::of(&meta)),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(source_error(error)),
    };
    Ok((FileState::of(&main), wal))
}

fn hot_journal(source: &Path) -> Result<bool> {
    let mut journal = match open_regular(&sidecar(source, "-journal")) {
        Err(ForeignError::NotFound) => return Ok(false),
        journal => journal?,
    };
    let mut header = [0; ROLLBACK_JOURNAL_MAGIC.len()];
    match journal.read_exact(&mut header) {
        Ok(()) => Ok(header == ROLLBACK_JOURNAL_MAGIC),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(source_error(error)),
    }
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn private_dir() -> Result<tempfile::TempDir> {
    static SWEEP: Once = Once::new();
    SWEEP.call_once(sweep_stale_copies);
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMP_PREFIX);
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder.tempdir().map_err(ForeignError::Io)
}

/// Removes copies a crashed run left behind; they hold private data.
fn sweep_stale_copies() {
    let Ok(entries) = std::env::temp_dir().read_dir() else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX)
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > STALE_COPY));
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn copy_file(source: &File, target: &Path, limit: u64) -> Result<()> {
    #[cfg(target_os = "macos")]
    if clone_file(source, target) {
        return Ok(());
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut target = options.open(target).map_err(ForeignError::Io)?;
    // Linux turns this into copy_file_range, which reflinks where the filesystem can.
    let copied =
        io::copy(&mut source.take(limit.saturating_add(1)), &mut target).map_err(source_error)?;
    if copied > limit {
        return Err(ForeignError::TooLarge { limit });
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_file(source: &File, target: &Path) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let Ok(target) = std::ffi::CString::new(target.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `source` is an open descriptor and `target` a NUL-terminated path, both alive here.
    unsafe { libc::fclonefileat(source.as_raw_fd(), libc::AT_FDCWD, target.as_ptr(), 0) == 0 }
}

fn open(uri: &str, extra: OpenFlags) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI
            | extra,
    )?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    // In-memory temp storage keeps private rows out of spill files.
    conn.execute_batch(
        "PRAGMA query_only = ON; PRAGMA trusted_schema = OFF; PRAGMA temp_store = MEMORY;",
    )?;
    Ok(conn)
}

fn immutable_uri(path: &Path) -> Result<String> {
    Ok(uri(path)? + "?immutable=1")
}

fn uri(path: &Path) -> Result<String> {
    #[cfg(unix)]
    let raw = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let raw = windows_uri_path(path.to_str().ok_or(ForeignError::NotFound)?).into_bytes();
    let mut uri = String::from("file://");
    for byte in raw {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(byte.into());
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    Ok(uri)
}

/// `C:\a` becomes `/C:/a`; `\\wsl$\a` becomes `//wsl$/a` under an empty URI authority.
#[cfg(any(windows, test))]
fn windows_uri_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_become_sqlite_uri_paths() {
        assert_eq!(
            windows_uri_path(r"C:\Users\a\Cookies"),
            "/C:/Users/a/Cookies"
        );
        assert_eq!(
            windows_uri_path(r"\\wsl$\Ubuntu\x.db"),
            "//wsl$/Ubuntu/x.db"
        );
    }

    #[cfg(unix)]
    #[test]
    fn uri_escapes_query_and_fragment_characters() {
        assert_eq!(
            uri(Path::new("/a b/x?#%.db")).unwrap(),
            "file:///a%20b/x%3F%23%25.db"
        );
    }
}
