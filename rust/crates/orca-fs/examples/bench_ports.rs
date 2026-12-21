use orca_fs::ports::{forward::Forward, scan};
use std::{
    io,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[cfg(target_os = "macos")]
fn usage() -> io::Result<(i64, f64)> {
    // SAFETY: getrusage initializes the entire buffer on success.
    unsafe {
        let mut r = std::mem::MaybeUninit::<libc::rusage>::uninit();
        if libc::getrusage(libc::RUSAGE_SELF, r.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        let r = r.assume_init();
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        Ok((r.ru_maxrss, seconds(r.ru_utime) + seconds(r.ru_stime)))
    }
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let pid = std::process::id();
    #[cfg(target_os = "macos")]
    let before = usage()?;
    let mut times = Vec::new();
    for _ in 0..100 {
        let start = Instant::now();
        let rows = scan(&[pid])?;
        times.push(start.elapsed());
        assert!(rows.iter().any(|r| r.pid == pid && r.address == addr));
    }
    times.sort();
    println!("100 scans median {:?} p95 {:?}", times[49], times[94]);
    #[cfg(target_os = "macos")]
    {
        let after = usage()?;
        println!(
            "peak RSS delta {} bytes, projected CPU at 2s {:.5}%",
            after.0 - before.0,
            (after.1 - before.1) / 2.0
        );
    }
    let forward = Forward::local(0, addr).await?;
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut client = TcpStream::connect(("127.0.0.1", forward.port())).await?;
        let (mut server, _) = listener.accept().await?;
        client.write_all(b"ping").await?;
        assert_eq!(server.read_u32().await?, u32::from_be_bytes(*b"ping"));
        server.write_all(b"pong").await?;
        assert_eq!(client.read_u32().await?, u32::from_be_bytes(*b"pong"));
        Ok::<_, io::Error>(())
    })
    .await??;
    println!("loopback round trip passed");
    Ok(())
}
