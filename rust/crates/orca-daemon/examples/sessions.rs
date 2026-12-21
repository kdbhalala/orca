#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    use orca_daemon::{Frame, Registry};
    use orca_os::process::{ProcessHost, ProcessSpec, TokioProcessHost};
    use orca_pty::{PtyOptions, spawn_async};
    use std::time::{Duration, Instant};
    fn opts() -> PtyOptions {
        PtyOptions {
            shell_path: "/bin/sh".into(),
            shell_args: vec!["-c".into(), "stty raw -echo && printf R && exec cat".into()],
            cwd: std::env::temp_dir(),
            env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
            cols: 80,
            rows: 24,
        }
    }
    fn report(label: &str, mut times: Vec<Duration>) {
        times.sort();
        println!(
            "{label} p50 {:?} p99 {:?} max {:?}",
            times[times.len() / 2],
            times[(times.len() * 99).div_ceil(100) - 1],
            times[times.len() - 1]
        );
    }
    tokio::time::timeout(Duration::from_secs(60), async {
        let registry = Registry::default();
        let mut ids = Vec::new();
        for _ in 0..50 {
            ids.push(registry.create(opts(), 5000).await.expect("create"));
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        let mut spec = ProcessSpec::new(
            "/bin/ps",
            ["-o", "rss=", "-p", &std::process::id().to_string()],
        );
        spec.clear_env = true;
        spec.cwd = Some(std::env::temp_dir());
        let ps = TokioProcessHost.run(spec).await.expect("ps");
        let kib = String::from_utf8_lossy(&ps.stdout)
            .trim()
            .parse::<u64>()
            .expect("rss");
        println!("50 idle sessions {} KiB", kib);
        let mut times = Vec::new();
        for &id in &ids {
            let t = Instant::now();
            let client = registry.attach(id, None).await.expect("attach");
            times.push(t.elapsed());
            assert!(client.snapshot.snapshot_ansi.contains('R'));
            client.detach();
        }
        report("attach", times);
        let (raw, mut out) = spawn_async(opts()).await.expect("raw");
        assert_eq!(out.recv().await.as_deref(), Some(&b"R"[..]));
        let mut raw_times = Vec::new();
        let mut client = registry.attach(ids[0], None).await.expect("attach");
        let mut times = Vec::new();
        for _ in 0..1000 {
            let t = Instant::now();
            raw.write(vec![b'x']).await.expect("write");
            assert_eq!(out.recv().await.as_deref(), Some(&b"x"[..]));
            raw_times.push(t.elapsed());
            let t = Instant::now();
            registry.write(ids[0], vec![b'x']).await.expect("input");
            assert!(
                matches!(client.recv().await,Ok(Some(Frame::Output{bytes,..})) if &*bytes==b"x")
            );
            times.push(t.elapsed());
        }
        report("raw", raw_times);
        report("session", times);
        raw.kill_async().await.expect("kill");
        raw.wait_exit().await;
        registry.resize(ids[0], 100, 30).await.expect("resize");
        assert!(matches!(
            client.recv().await,
            Ok(Some(Frame::Resized {
                cols: 100,
                rows: 30
            }))
        ));
        let second = registry.attach(ids[0], Some(0)).await.expect("reattach");
        assert_eq!((second.snapshot.cols, second.snapshot.rows), (100, 30));
        assert!(second.snapshot.snapshot_ansi.contains("xxxx"));
        second.detach();
        for id in ids {
            registry.kill(id).await.expect("kill");
        }
        while !registry.list().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("benchmark timed out");
}

#[cfg(not(unix))]
fn main() {}
