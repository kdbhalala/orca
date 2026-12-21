use super::*;
use std::time::Instant;

fn sh(script: &str) -> ProcessSpec {
    ProcessSpec::new("/bin/sh", ["-c", script])
}

fn pid_alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

#[tokio::test]
async fn captures_output_and_exit_code() {
    let out = TokioProcessHost
        .run(sh("printf out; printf err >&2; exit 3"))
        .await
        .unwrap();
    assert_eq!(out.exit_code, Some(3));
    assert_eq!(out.stdout, b"out");
    assert_eq!(out.stderr, b"err");
    assert!(!out.timed_out && !out.stdout_truncated);
}

#[tokio::test]
async fn caps_bytes_without_blocking_the_child() {
    let mut spec = sh("head -c 1000000 /dev/zero; head -c 1000000 /dev/zero >&2");
    spec.max_stdout_bytes = 10;
    spec.max_stderr_bytes = 20;
    let out = TokioProcessHost.run(spec).await.unwrap();
    assert_eq!((out.stdout.len(), out.stderr.len()), (10, 20));
    assert!(out.stdout_truncated && out.stderr_truncated);
    assert_eq!(out.exit_code, Some(0));
}

#[tokio::test]
async fn feeds_stdin() {
    let mut spec = ProcessSpec::new("/bin/cat", Vec::<String>::new());
    spec.stdin = Some(b"hello".to_vec());
    assert_eq!(TokioProcessHost.run(spec).await.unwrap().stdout, b"hello");
}

#[tokio::test]
async fn missing_program_is_a_spawn_error() {
    let err = TokioProcessHost
        .run(ProcessSpec::new(
            "/definitely/not/here",
            Vec::<String>::new(),
        ))
        .await
        .unwrap_err();
    assert!(matches!(err, ProcessError::Spawn { .. }));
}

/// Kill-tree invariant (ports the `windows-tree-kill` "reports exited only once the kill is proven" guard).
#[tokio::test]
async fn timeout_kills_the_whole_tree_and_proves_it() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("grandchild.pid");
    let mut spec = sh("sleep 60 & echo $! > grandchild.pid; wait");
    spec.cwd = Some(dir.path().to_owned());
    spec.timeout = Some(Duration::from_millis(500));
    let started = Instant::now();
    let out = TokioProcessHost.run(spec).await.unwrap();
    assert!(out.timed_out);
    assert_eq!(out.tree_kill, Some(KillVerdict::Exited));
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // Reparented grandchild may linger as a zombie until init reaps it.
    let deadline = Instant::now() + Duration::from_secs(2);
    while pid_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!pid_alive(pid), "grandchild survived the tree kill");
}

#[tokio::test]
async fn timeout_keeps_partial_output() {
    let mut spec = sh("printf partial; sleep 60");
    spec.timeout = Some(Duration::from_millis(400));
    let out = TokioProcessHost.run(spec).await.unwrap();
    assert!(out.timed_out);
    assert_eq!(out.stdout, b"partial");
}

fn p95(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() * 95).div_ceil(100) - 1).min(v.len() - 1)]
}

async fn burst<F, Fut>(n: usize, f: F) -> Vec<f64>
where
    F: Fn() -> Fut + Clone + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let handles: Vec<_> = (0..n)
        .map(|_| {
            let f = f.clone();
            tokio::spawn(async move {
                let t = Instant::now();
                f().await;
                t.elapsed().as_secs_f64() * 1000.0
            })
        })
        .collect();
    let mut v = Vec::new();
    for h in handles {
        v.push(h.await.unwrap());
    }
    v
}

/// `cargo test --release -p orca-os -- --ignored process_overhead --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "benchmark"]
async fn process_overhead_p95() {
    let raw = || async {
        let mut c = Command::new("/usr/bin/true");
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = tokio::task::spawn_blocking(move || c.spawn())
            .await
            .unwrap()
            .unwrap()
            .wait_with_output()
            .await
            .unwrap();
        assert!(output.status.success());
    };
    let host = || async {
        let output = TokioProcessHost
            .run(ProcessSpec::new("/usr/bin/true", Vec::<String>::new()))
            .await
            .unwrap();
        assert_eq!(output.exit_code, Some(0));
    };
    // Warm up, then interleave rounds so system noise hits both sides.
    let _ = burst(100, raw).await;
    let (mut r, mut h) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        r.extend(burst(100, raw).await);
        h.extend(burst(100, host).await);
    }
    let (rp, hp) = (p95(r), p95(h));
    eprintln!(
        "raw p95 {rp:.2} ms, host p95 {hp:.2} ms, overhead {:.2} ms",
        hp - rp
    );
    assert!(hp - rp <= 2.0);
}

#[tokio::test]
async fn concurrent_probes_recover_a_deleted_directory() {
    let dir = tempfile::tempdir().unwrap();
    let probe = probe::HiddenProbeCwd::new(Some(dir.path().to_owned()));
    let cwd = probe.resolve().await.unwrap();
    std::fs::remove_dir(&cwd).unwrap();
    let (a, b) = tokio::join!(
        probe.run(&TokioProcessHost, sh("pwd -P")),
        probe.run(&TokioProcessHost, sh("pwd -P")),
    );
    for result in [a, b] {
        assert_eq!(
            String::from_utf8(result.unwrap().stdout).unwrap().trim(),
            cwd.to_str().unwrap()
        );
    }
}
