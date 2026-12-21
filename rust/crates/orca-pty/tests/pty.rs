#![cfg(unix)]
use std::collections::BTreeMap;
use std::time::Duration;

use orca_pty::{PtyOptions, spawn};
use tokio::time::timeout;

fn opts(script: &str) -> PtyOptions {
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
    env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    PtyOptions {
        shell_path: "/bin/sh".into(),
        shell_args: vec!["-c".into(), script.into()],
        cwd: std::env::temp_dir(),
        env,
        cols: 80,
        rows: 24,
    }
}

async fn drain(out: &mut orca_pty::PtyOutput) -> Vec<u8> {
    let mut all = Vec::new();
    while let Some(c) = timeout(Duration::from_secs(10), out.recv())
        .await
        .expect("timeout")
    {
        all.extend(c);
    }
    all
}

#[tokio::test]
async fn echo_and_exit_code() {
    let (s, mut out) = spawn(&opts("echo hi; exit 7")).expect("spawn");
    let data = drain(&mut out).await;
    assert!(String::from_utf8_lossy(&data).contains("hi"));
    assert_eq!(s.wait_exit().await.code, 7);
}

#[tokio::test]
async fn write_resize_kill() {
    let (s, mut out) = spawn(&opts("stty size; cat")).expect("spawn");
    s.resize(100, 30).expect("resize");
    s.write(b"ping\n".to_vec()).await.expect("write");
    let mut seen = String::new();
    while !seen.contains("ping") {
        let c = timeout(Duration::from_secs(10), out.recv())
            .await
            .expect("timeout")
            .expect("eof");
        seen.push_str(&String::from_utf8_lossy(&c));
    }
    s.kill().expect("kill");
    let _ = s.wait_exit().await;
}

/// Nobody reads: the child must block, not grow memory without bound.
#[tokio::test]
async fn unread_output_blocks_child() {
    let (s, mut out) = spawn(&opts("head -c 8388608 /dev/zero")).expect("spawn");
    assert!(
        timeout(Duration::from_millis(300), s.wait_exit())
            .await
            .is_err()
    );
    assert_eq!(drain(&mut out).await.len(), 8 * 1024 * 1024);
    assert_eq!(s.wait_exit().await.code, 0);
}
