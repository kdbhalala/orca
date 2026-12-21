use super::*;
use nix::{
    errno::Errno,
    sys::signal::kill,
    unistd::{Pid, Uid},
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::Path,
};
use tokio::{net::UnixListener, task::JoinSet};
fn private(dir: &Path, create: bool) -> io::Result<()> {
    if create
        && let Err(e) = fs::DirBuilder::new().mode(0o700).create(dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let m = fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid() != Uid::effective().as_raw() || m.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}
fn sweep(dir: &Path) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        if let Some((pid, suffix)) = name
            .strip_prefix("o-")
            .and_then(|s| s.strip_suffix(".sock"))
            .and_then(|s| s.split_once('-'))
            && !suffix.is_empty()
            && suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            && pid.bytes().all(|b| b.is_ascii_digit())
            && let Ok(pid) = pid.parse::<i32>()
            && pid > 0
            && pid != std::process::id() as i32
            && e.file_type()?.is_socket()
            && kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH)
        {
            let _ = fs::remove_file(e.path());
        }
    }
    Ok(())
}
pub fn bind(dir: &Path, suffix: &str) -> io::Result<(UnixListener, String)> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let m = fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid() != Uid::effective().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    sweep(dir)?;
    let name = format!("o-{}-{suffix}.sock", std::process::id());
    let mut path = dir.join(&name);
    let long = path.as_os_str().len() > if cfg!(target_os = "linux") { 107 } else { 103 };
    let base = std::path::PathBuf::from(format!("/tmp/.orca-daemon-{}", Uid::effective()));
    let short =
        base.join(&format!("{:x}", Sha256::digest(dir.as_os_str().as_encoded_bytes()))[..12]);
    if long || base.exists() {
        private(&base, long)?;
        if long || short.exists() {
            private(&short, long)?;
            sweep(&short)?;
        }
        if long {
            path = short.join(name);
        }
    }
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket())
        && std::os::unix::net::UnixStream::connect(&path)
            .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
    {
        fs::remove_file(&path)?
    }
    let endpoint = path.to_str().ok_or(io::ErrorKind::InvalidInput)?.to_owned();
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, endpoint))
}
pub async fn serve<D: Dispatch>(listener: UnixListener, state: Arc<State<D>>) {
    let mut clients = JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        while clients.try_join_next().is_some() {}
        if clients.len() < 48
            && stream
                .peer_cred()
                .is_ok_and(|c| c.uid() == Uid::effective().as_raw())
        {
            clients.spawn(server::connection(stream, state.clone()));
        }
    }
}
