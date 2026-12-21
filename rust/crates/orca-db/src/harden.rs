use std::path::{Path, PathBuf};

/// Restricts a database and its sidecars to the owning user. Port of
/// src/main/sqlite/harden-database-files.ts. Best effort like the TS: network filesystems may
/// reject chmod, and hardening must not stop startup. Returns how many existing files failed.
pub fn harden_database_files(db_path: &Path) -> usize {
    let mut failed = 0;
    for path in database_files(db_path) {
        if path.exists() && harden_one(&path).is_err() {
            failed += 1;
        }
    }
    failed
}

pub(crate) fn database_files(db_path: &Path) -> [PathBuf; 3] {
    let with = |suffix: &str| {
        let mut name = db_path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    [db_path.to_path_buf(), with("-wal"), with("-shm")]
}

/// Creates the file as 0o600 up front, so there is no window with umask-derived modes. SQLite
/// gives `-wal` and `-shm` the main file's mode.
pub(crate) fn create_private_file(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.create_new(true).open(path) {
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    #[cfg(windows)]
    harden_one(path)?;
    #[cfg(unix)]
    let _ = harden_one(path);
    Ok(())
}

#[cfg(unix)]
fn harden_one(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Owner-only protected DACL: one allow entry for the current user, inheritance blocked.
#[cfg(windows)]
fn harden_one(path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::Authorization::{SE_FILE_OBJECT, SetNamedSecurityInfoW};
    use windows_sys::Win32::Security::{
        ACL, ACL_REVISION, AddAccessAllowedAce, DACL_SECURITY_INFORMATION, GetLengthSid,
        GetTokenInformation, InitializeAcl, PROTECTED_DACL_SECURITY_INFORMATION, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let last_error = std::io::Error::last_os_error;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: valid out pointer; the token handle is closed below on every path.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(last_error());
    }
    let result = (|| {
        let mut needed = 0u32;
        // SAFETY: size probe with a null buffer, as the API documents.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
        // u64 backing keeps the TOKEN_USER and ACL buffers 8-byte aligned.
        let mut user = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        // SAFETY: buffer holds `needed` bytes.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                user.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(last_error());
        }
        // SAFETY: GetTokenInformation(TokenUser) filled a TOKEN_USER at the buffer start.
        let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        // SAFETY: `sid` came from the token above.
        let sid_len = unsafe { GetLengthSid(sid) } as usize;
        // ACL header (8) + ACCESS_ALLOWED_ACE header and mask (8) + SID.
        let acl_len = (8 + 8 + sid_len).next_multiple_of(4);
        let mut acl = vec![0u64; acl_len.div_ceil(8)];
        let acl_ptr: *mut ACL = acl.as_mut_ptr().cast();
        // SAFETY: `acl` is at least `acl_len` bytes, 8-aligned.
        if unsafe { InitializeAcl(acl_ptr, acl_len as u32, ACL_REVISION) } == 0 {
            return Err(last_error());
        }
        // SAFETY: ACL was initialized with room for this one entry.
        if unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, sid) } == 0 {
            return Err(last_error());
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: NUL-terminated path; ACL stays alive across the call.
        let status = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr().cast_mut(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl_ptr,
                std::ptr::null_mut(),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(status as i32))
        }
    })();
    // SAFETY: `token` was opened above and is closed exactly once.
    unsafe { CloseHandle(token) };
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn hardens_db_and_sidecars_to_0600_and_skips_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("x.db");
        for suffix in ["", "-wal"] {
            let path = dir.path().join(format!("x.db{suffix}"));
            std::fs::write(&path, b"x").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert_eq!(harden_database_files(&db), 0);
        for suffix in ["", "-wal"] {
            let mode = std::fs::metadata(dir.path().join(format!("x.db{suffix}")))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(!dir.path().join("x.db-shm").exists());
    }
}
