use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

use tokio::{
    net::{UnixListener, UnixStream},
    sync::mpsc::Sender,
    time::{sleep, timeout},
};

use super::{PEER_TIMEOUT, receive};

const SOCKET: &str = "instance.sock";

pub(super) struct Listener {
    socket: UnixListener,
    owner: u32,
}

pub(super) fn restrict_dir(dir: &Path) -> io::Result<()> {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Call with the lock held: any socket still there is a dead process's.
pub(super) fn listen(dir: &Path) -> io::Result<Listener> {
    let path = dir.join(SOCKET);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let socket = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(Listener {
        socket,
        owner: fs::metadata(dir)?.uid(),
    })
}

pub(super) async fn serve(listener: Listener, forwarded: Sender<Vec<String>>) {
    loop {
        match listener.socket.accept().await {
            Ok((mut stream, _)) => {
                if stream
                    .peer_cred()
                    .is_ok_and(|peer| peer.uid() == listener.owner)
                {
                    let _ = timeout(PEER_TIMEOUT, receive(&mut stream, &forwarded)).await;
                }
            }
            // Out of descriptors, for one: do not spin.
            Err(error) => {
                tracing::warn!("instance socket accept failed: {error}");
                sleep(PEER_TIMEOUT).await;
            }
        }
    }
}

pub(super) async fn connect(dir: &Path) -> io::Result<UnixStream> {
    UnixStream::connect(dir.join(SOCKET)).await
}
