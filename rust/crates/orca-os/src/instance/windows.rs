//! A named pipe with an unguessable name, published in the per-user profile directory, and an ACL
//! that admits only its owner.

use std::{ffi::c_void, fs, io, path::Path, ptr};

use tokio::{
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    sync::mpsc::Sender,
    time::{sleep, timeout},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
};

use super::{PEER_TIMEOUT, receive};

const NAME_FILE: &str = "instance.pipe";
const PREFIX: &str = r"\\.\pipe\orca-";

pub(super) type Listener = NamedPipeServer;

/// `%LOCALAPPDATA%` already denies other users.
pub(super) fn restrict_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

pub(super) fn listen(dir: &Path) -> io::Result<Listener> {
    let name = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
    // Protected DACL: full access for the owner, nothing for anyone else.
    let sddl: Vec<u16> = "D:P(A;;GA;;;OW)\0".encode_utf16().collect();
    let mut descriptor: *mut c_void = ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and `descriptor` receives a LocalAlloc'd block.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: `attributes` and its descriptor outlive the call, which copies them.
    let server = unsafe {
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(&name, (&raw mut attributes).cast())
    };
    // SAFETY: allocated by the conversion above and freed once.
    unsafe { LocalFree(descriptor) };
    let server = server?;
    fs::write(dir.join(NAME_FILE), &name)?;
    Ok(server)
}

pub(super) async fn serve(mut server: Listener, forwarded: Sender<Vec<String>>) {
    loop {
        match server.connect().await {
            Ok(()) => {
                let _ = timeout(PEER_TIMEOUT, receive(&mut server, &forwarded)).await;
            }
            Err(error) => {
                tracing::warn!("instance pipe connect failed: {error}");
                sleep(PEER_TIMEOUT).await;
            }
        }
        let _ = server.disconnect();
    }
}

pub(super) async fn connect(dir: &Path) -> io::Result<NamedPipeClient> {
    let name = fs::read_to_string(dir.join(NAME_FILE))?;
    if !name.starts_with(PREFIX) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    ClientOptions::new().open(name)
}
