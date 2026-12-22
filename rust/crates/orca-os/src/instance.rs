//! One desktop instance per profile. An OS file lock picks the primary, so a crash never leaves a
//! stale one; later launches hand their arguments to it over a same-user socket or pipe.

use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc::Sender,
    time::{sleep, timeout},
};

#[cfg(unix)]
#[path = "instance/unix.rs"]
mod os;
#[cfg(windows)]
#[path = "instance/windows.rs"]
mod os;

const MAX_PAYLOAD: usize = 16 * 1024;
const MAX_ARGS: usize = 64;
const PEER_TIMEOUT: Duration = Duration::from_secs(2);
const ACK: u8 = 6;

/// Keep it alive for the life of the process: dropping it releases the profile.
pub struct Primary {
    _lock: File,
}

pub enum Claim {
    /// This process owns the profile; later launches' arguments arrive on the channel.
    Primary(Primary),
    /// The primary took the arguments. Exit.
    Forwarded,
    /// Another process owns the profile and did not answer. Exit: never run a second writer.
    Unreachable,
}

/// Apart from the Electron app's data directory, and apart between dev and release builds.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    let name = if cfg!(debug_assertions) {
        "app-dev"
    } else {
        "app"
    };
    Some(
        directories::ProjectDirs::from("", "", "orca-rs")?
            .data_local_dir()
            .join(name),
    )
}

/// `dir` must be a directory only this app writes to; it is made owner-only.
pub fn claim(dir: &Path, args: &[String], forwarded: Sender<Vec<String>>) -> io::Result<Claim> {
    fs::create_dir_all(dir)?;
    os::restrict_dir(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("instance.lock"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    match lock.try_lock() {
        Ok(()) => {
            let listener = {
                let _context = runtime.enter();
                os::listen(dir)?
            };
            std::thread::Builder::new()
                .name("orca-instance".into())
                .spawn(move || runtime.block_on(os::serve(listener, forwarded)))?;
            Ok(Claim::Primary(Primary { _lock: lock }))
        }
        Err(TryLockError::WouldBlock) => Ok(runtime.block_on(async {
            // The primary may hold the lock a moment before it listens.
            for _ in 0..20 {
                if let Ok(Ok(())) = timeout(PEER_TIMEOUT, send(dir, args)).await {
                    return Claim::Forwarded;
                }
                sleep(Duration::from_millis(100)).await;
            }
            Claim::Unreachable
        })),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

async fn send(dir: &Path, args: &[String]) -> io::Result<()> {
    let mut stream = os::connect(dir).await?;
    let mut payload = args.join("\0");
    // Too much to forward still raises the primary's window.
    if payload.len() > MAX_PAYLOAD || args.len() > MAX_ARGS {
        payload.clear();
    }
    stream.write_u32_le(payload.len() as u32).await?;
    stream.write_all(payload.as_bytes()).await?;
    match stream.read_u8().await? {
        ACK => Ok(()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// One request from a peer. Its bytes are untrusted.
async fn receive(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    forwarded: &Sender<Vec<String>>,
) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let len = stream.read_u32_le().await? as usize;
    if len > MAX_PAYLOAD {
        return Err(invalid());
    }
    let mut payload = vec![0; len];
    stream.read_exact(&mut payload).await?;
    let text = String::from_utf8(payload).map_err(|_| invalid())?;
    let args: Vec<String> = text
        .split('\0')
        .filter(|a| !a.is_empty())
        .map(str::to_owned)
        .collect();
    if args.len() > MAX_ARGS {
        return Err(invalid());
    }
    forwarded.try_send(args).map_err(|_| invalid())?;
    stream.write_u8(ACK).await?;
    // Wait for the peer to hang up, so a pipe disconnect cannot drop the ack.
    let _ = stream.read_u8().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    const CHILD_DIR: &str = "ORCA_TEST_INSTANCE_DIR";
    const CHILD_HOLD: &str = "ORCA_TEST_INSTANCE_HOLD";

    fn child(dir: &Path, hold: bool) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("exe"));
        command
            .args(["instance::tests::two_processes", "--exact", "--nocapture"])
            .env(CHILD_DIR, dir)
            .stdout(Stdio::null());
        if hold {
            command.env(CHILD_HOLD, "1");
        }
        command
    }

    #[test]
    fn two_processes() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        if let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) {
            let claimed = claim(&dir, &["orca://bots/share/abc".into()], tx).expect("claim");
            if std::env::var_os(CHILD_HOLD).is_some() {
                assert!(matches!(claimed, Claim::Primary(_)));
                fs::write(dir.join("ready"), "").expect("ready");
                std::thread::sleep(Duration::from_secs(60));
            }
            assert!(matches!(claimed, Claim::Forwarded));
            return;
        }
        let tmp = tempfile::tempdir().expect("tmp");
        // Unix socket paths are short.
        let dir = tmp.path().join("i");
        let mut holder = child(&dir, true).spawn().expect("spawn");
        for _ in 0..500 {
            if dir.join("ready").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            dir.join("ready").exists(),
            "the first process never listened"
        );
        holder.kill().expect("kill");
        holder.wait().expect("wait");

        // The crashed holder left its lock file and socket behind.
        let claimed = claim(&dir, &[], tx).expect("claim");
        assert!(matches!(claimed, Claim::Primary(_)));

        #[cfg(unix)]
        {
            use std::{io::Write, os::unix::fs::PermissionsExt};
            let socket = dir.join("instance.sock");
            let mode = fs::metadata(&socket).expect("socket").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let mut hostile = std::os::unix::net::UnixStream::connect(socket).expect("connect");
            hostile.write_all(&u32::MAX.to_le_bytes()).expect("write");
        }

        assert!(child(&dir, false).status().expect("run").success());
        assert_eq!(
            rx.try_recv().ok(),
            Some(vec!["orca://bots/share/abc".to_owned()])
        );
        assert!(rx.try_recv().is_err());
    }
}
