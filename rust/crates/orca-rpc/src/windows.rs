use super::*;
use std::{
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::null_mut,
};
use tokio::{
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    task::JoinSet,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    System::{Pipes::GetNamedPipeClientProcessId, Threading::*},
};
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn sid(process: HANDLE) -> io::Result<Vec<usize>> {
    let mut handle = null_mut();
    let mut size = 0;
    // SAFETY: handles are live, the second query uses an aligned buffer of the requested size.
    unsafe {
        check(OpenProcessToken(process, TOKEN_QUERY, &mut handle))?;
        let token = OwnedHandle::from_raw_handle(handle);
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size);
        if size < size_of::<TOKEN_USER>() as u32 {
            return Err(io::Error::last_os_error());
        }
        let mut data = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
        Ok(data)
    }
}
fn descriptor<T>(f: impl FnOnce(PSECURITY_DESCRIPTOR) -> io::Result<T>) -> io::Result<T> {
    // SAFETY: TOKEN_USER owns its SID through conversion. Both allocated strings/descriptors are freed after use.
    unsafe {
        let data = sid(GetCurrentProcess())?;
        let mut str_sid = null_mut();
        check(ConvertSidToStringSidW(
            (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            &mut str_sid,
        ))?;
        let mut len = 0;
        while *str_sid.add(len) != 0 {
            len += 1
        }
        let user = String::from_utf16_lossy(std::slice::from_raw_parts(str_sid, len));
        LocalFree(str_sid.cast());
        let acl: Vec<u16> = format!("D:P(A;;GA;;;{user})\0").encode_utf16().collect();
        let mut sd = null_mut();
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ))?;
        let result = f(sd);
        LocalFree(sd);
        result
    }
}
pub fn secure(path: &Path) -> io::Result<()> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    descriptor(|sd| {
        // SAFETY: terminated path and descriptor live through the call.
        unsafe {
            check(SetFileSecurityW(
                name.as_ptr(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                sd,
            ))
        }
    })
}
fn create(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    descriptor(|sd| {
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        // SAFETY: the attributes and descriptor outlive synchronous pipe creation.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, (&raw mut attrs).cast())
        }
    })
}
fn owner(pipe: &NamedPipeServer) -> io::Result<bool> {
    // SAFETY: both token buffers stay alive through EqualSid. OwnedHandle closes the queried process.
    unsafe {
        let mut pid = 0;
        check(GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid))?;
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(handle);
        let a = sid(GetCurrentProcess())?;
        let b = sid(process.as_raw_handle())?;
        Ok(EqualSid(
            (*a.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid,
        ) != 0)
    }
}
pub fn bind(dir: &Path, suffix: &str) -> io::Result<((NamedPipeServer, String), String)> {
    std::fs::create_dir_all(dir)?;
    let name = format!(r"\\.\pipe\orca-{}-{suffix}", std::process::id());
    Ok(((create(&name, true)?, name.clone()), name))
}
pub async fn serve<D: Dispatch>((mut pipe, name): (NamedPipeServer, String), state: Arc<State<D>>) {
    let mut clients = JoinSet::new();
    while pipe.connect().await.is_ok() {
        let Ok(next) = create(&name, false) else {
            break;
        };
        while clients.try_join_next().is_some() {}
        if clients.len() < 48 && owner(&pipe).unwrap_or(false) {
            clients.spawn(server::connection(pipe, state.clone()));
        }
        pipe = next;
    }
}
