use super::{Error, Secret};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // Only LocalAlloc results enter this wrapper.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn wide(path: &Path) -> Result<Vec<u16>, Error> {
    let mut w: Vec<_> = path.as_os_str().encode_wide().collect();
    if w.contains(&0) {
        return Err(Error::File);
    }
    w.push(0);
    Ok(w)
}

struct User(Vec<u64>);
impl User {
    fn current() -> Result<Self, Error> {
        // OwnedHandle closes the token. TOKEN_USER points into the aligned buffer.
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(Error::File);
            }
            let token = OwnedHandle::from_raw_handle(token);
            let mut len = 0;
            GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            if GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buf.as_mut_ptr().cast(),
                len,
                &mut len,
            ) == 0
            {
                return Err(Error::File);
            }
            Ok(Self(buf))
        }
    }
    fn sid(&self) -> PSID {
        // The token buffer stays live for every use of this pointer.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
    fn descriptor(&self, dir: bool) -> Result<Local, Error> {
        // SID conversion returns a NUL-terminated ASCII string and an allocated descriptor.
        unsafe {
            let mut ptr = null_mut();
            if ConvertSidToStringSidA(self.sid(), &mut ptr) == 0 {
                return Err(Error::File);
            }
            let _owned = Local(ptr.cast());
            let sid = std::ffi::CStr::from_ptr(ptr.cast())
                .to_str()
                .map_err(|_| Error::File)?;
            let flags = if dir { "OICI" } else { "" };
            let sddl =
                format!("O:{sid}D:P(A;{flags};FA;;;SY)(A;{flags};FA;;;BA)(A;{flags};FA;;;{sid})\0");
            let mut sd = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorA(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(Error::File);
            }
            Ok(Local(sd))
        }
    }
    fn check(&self, file: &File, dir: bool) -> Result<(), Error> {
        let meta = file.metadata().map_err(|_| Error::File)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || meta.is_dir() != dir {
            return Err(Error::File);
        }
        if self.secure(file, dir)? {
            return Ok(());
        }
        let sd = self.descriptor(dir)?;
        // Reopen the same object for WRITE_DAC only when repair is necessary.
        unsafe {
            let h = ReOpenFile(
                file.as_raw_handle(),
                WRITE_DAC,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            );
            if h == INVALID_HANDLE_VALUE {
                return Err(Error::File);
            }
            let handle = OwnedHandle::from_raw_handle(h);
            let (mut present, mut acl, mut defaulted) = (0, null_mut(), 0);
            if GetSecurityDescriptorDacl(sd.0, &mut present, &mut acl, &mut defaulted) == 0
                || present == 0
                || acl.is_null()
                || SetSecurityInfo(
                    handle.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    acl,
                    null_mut(),
                ) != ERROR_SUCCESS
            {
                return Err(Error::File);
            }
        }
        self.secure(file, dir)?.then_some(()).ok_or(Error::File)
    }
    fn secure(&self, file: &File, dir: bool) -> Result<bool, Error> {
        // Owner, ACL and ACE pointers borrow the descriptor until LocalFree.
        unsafe {
            let h = file.as_raw_handle();
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            if GetFileInformationByHandle(h, &mut info) == 0 || (!dir && info.nNumberOfLinks != 1) {
                return Err(Error::File);
            }
            let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
            if GetSecurityInfo(
                h,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut sd,
            ) != 0
            {
                return Err(Error::File);
            }
            let _owned = Local(sd);
            let (mut control, mut revision) = (0, 0);
            // Elevated Electron installs can leave Administrators as the owner.
            if owner.is_null()
                || (EqualSid(owner, self.sid()) == 0
                    && IsWellKnownSid(owner, WinBuiltinAdministratorsSid) == 0)
                || GetSecurityDescriptorControl(sd, &mut control, &mut revision) == 0
            {
                return Err(Error::File);
            }
            if acl.is_null() || control & SE_DACL_PROTECTED == 0 {
                return Ok(false);
            }
            let mut usable = false;
            for index in 0..(*acl).AceCount {
                let mut ace = null_mut();
                if GetAce(acl, index.into(), &mut ace) == 0 {
                    return Err(Error::File);
                }
                let header = &*ace.cast::<ACE_HEADER>();
                if header.AceType == 1 {
                    continue;
                }
                if header.AceType != 0 {
                    return Ok(false);
                }
                let allow = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                let sid = std::ptr::addr_of!(allow.SidStart).cast_mut().cast();
                if EqualSid(sid, self.sid()) != 0 {
                    usable |= header.AceFlags & 8 == 0
                        && (!dir || header.AceFlags & 3 == 3)
                        && (allow.Mask & FILE_ALL_ACCESS == FILE_ALL_ACCESS
                            || allow.Mask & GENERIC_ALL != 0);
                } else if IsWellKnownSid(sid, WinLocalSystemSid) == 0
                    && IsWellKnownSid(sid, WinBuiltinAdministratorsSid) == 0
                {
                    return Ok(false);
                }
            }
            Ok(usable)
        }
    }
}

pub(super) struct PrivateFile<'a> {
    path: &'a Path,
    user: User,
    _dir: File,
}
impl<'a> PrivateFile<'a> {
    pub fn open(path: &'a Path, create: bool) -> Result<Option<Self>, Error> {
        let parent = path.parent().ok_or(Error::File)?;
        if path
            .file_name()
            .ok_or(Error::File)?
            .to_string_lossy()
            .contains(':')
        {
            return Err(Error::File);
        }
        let user = User::current()?;
        if create {
            let sd = user.descriptor(true)?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: 0,
            };
            // The descriptor and wide path outlive the call.
            if unsafe { CreateDirectoryW(wide(parent)?.as_ptr(), &attributes) } == 0
                && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(Error::File);
            }
        }
        let dir = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(parent)
        {
            Ok(f) => f,
            Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(Error::File),
        };
        user.check(&dir, true)?;
        Ok(Some(Self {
            path,
            user,
            _dir: dir,
        }))
    }

    pub fn read(&self, limit: usize) -> Result<Option<Secret>, Error> {
        let mut file = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(Error::File),
        };
        self.user.check(&file, false)?;
        let len = file.metadata().map_err(|_| Error::File)?.len();
        if len == 0 || len > limit as u64 {
            return Err(Error::File);
        }
        let mut data = Secret::new(vec![0; len as usize]);
        file.read_exact(&mut data.0).map_err(|_| Error::File)?;
        Ok(Some(data))
    }

    pub fn publish(&self, old: Option<&Secret>, data: &Secret, limit: usize) -> Result<(), Error> {
        let tmp = self
            .path
            .with_file_name(format!(".orca-{}", uuid::Uuid::new_v4()));
        let sd = self.user.descriptor(false)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        // CREATE_NEW applies the protected DACL before publishing any bytes.
        let h = unsafe {
            CreateFileW(
                wide(&tmp)?.as_ptr(),
                GENERIC_WRITE | GENERIC_READ,
                0,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(Error::File);
        }
        let mut file = unsafe { File::from_raw_handle(h) };
        let result = (|| {
            self.user.check(&file, false)?;
            file.write_all(data.expose())
                .and_then(|_| file.sync_all())
                .map_err(|_| Error::File)?;
            if self.read(limit)?.as_ref().map(Secret::expose) != old.map(Secret::expose) {
                return Err(Error::File);
            }
            drop(file);
            std::fs::rename(&tmp, self.path).map_err(|_| Error::File)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result
    }
}
