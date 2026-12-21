//! Wrapper overhead and admission fairness benchmarks. Run: `cargo bench -p orca-git`.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use orca_git::{AdmissionConfig, GitCommand, GitRunner, Tier};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=b",
            "-c",
            "user.email=b@e.x",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

fn raw_status(dir: &Path, args: &[&str]) -> Duration {
    let start = Instant::now();
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .expect("git runs");
    assert!(out.status.success());
    start.elapsed()
}

fn main() {
    let dir = tempfile::tempdir().expect("temporary repo");
    let root = dir.path();
    git(root, &["init", "-q"]);
    for d in 0..100 {
        let sub = root.join(format!("d{d}"));
        std::fs::create_dir_all(&sub).expect("mkdir");
        for f in 0..100 {
            std::fs::write(sub.join(format!("f{f}.txt")), format!("{d}-{f}")).expect("write");
        }
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "seed"]);
    // Touch a few files so status has real work and a real index to refresh.
    for f in 0..20 {
        std::fs::write(root.join(format!("d0/f{f}.txt")), "changed").expect("write");
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let config = AdmissionConfig::default();
        let cap = config.general_cap;
        let runner = GitRunner::new(config);
        let status_args = ["status", "--porcelain=v2", "-z", "--branch"];
        let runs = 40;

        // Warm caches (fs, index) before measuring.
        for _ in 0..5 {
            raw_status(root, &status_args);
            runner.run(GitCommand::new(root, status_args)).await.and_then(|out| out.into_ok()).expect("status");
        }
        let (mut raw, mut wrapped) = (Vec::new(), Vec::new());
        for _ in 0..runs {
            raw.push(raw_status(root, &status_args));
            let start = Instant::now();
            runner.run(GitCommand::new(root, status_args).tier(Tier::Status)).await.and_then(|out| out.into_ok()).expect("status");
            wrapped.push(start.elapsed());
        }
        let (raw_m, wrapped_m) = (median(raw), median(wrapped));
        println!("git status 10k files: raw median {raw_m:?}, wrapper median {wrapped_m:?}");
        println!(
            "wrapper overhead: {:+.2} ms (target <= 2 ms)",
            (wrapped_m.as_secs_f64() - raw_m.as_secs_f64()) * 1000.0
        );

        // Pure spawn overhead with git doing almost nothing.
        let (mut raw_v, mut wrapped_v) = (Vec::new(), Vec::new());
        for _ in 0..runs {
            raw_v.push(raw_status(root, &["--version"]));
            let start = Instant::now();
            runner.run(GitCommand::new(root, ["--version"])).await.expect("version");
            wrapped_v.push(start.elapsed());
        }
        println!(
            "git --version: raw median {:?}, wrapper median {:?}",
            median(raw_v),
            median(wrapped_v)
        );

        // 50 concurrent background status calls must not starve an interactive call.
        let idle = {
            let start = Instant::now();
            runner.run(GitCommand::new(root, ["rev-parse", "HEAD"]).tier(Tier::Interactive)).await.and_then(|out| out.into_ok()).expect("rev-parse");
            start.elapsed()
        };
        let runner = std::sync::Arc::new(runner);
        let storm_start = Instant::now();
        let storm: Vec<_> = (0..50)
            .map(|_| {
                let runner = runner.clone();
                let root = root.to_path_buf();
                tokio::spawn(async move {
                    let started = Instant::now();
                    runner.run(GitCommand::new(&root, status_args).tier(Tier::Background)).await.and_then(|out| out.into_ok()).expect("status");
                    (started.elapsed(), Instant::now())
                })
            })
            .collect();
        while runner.admission().running().0 < cap && !storm.iter().all(|task| task.is_finished()) {
            tokio::task::yield_now().await;
        }
        let start = Instant::now();
        let interactive = runner.run(GitCommand::new(root, ["rev-parse", "HEAD"]).tier(Tier::Interactive)).await.and_then(|out| out.into_ok()).expect("rev-parse");
        let finished = Instant::now();
        let loaded = finished - start;
        let mut finished_after_interactive = 0;
        let mut storm_times = Vec::new();
        for handle in storm {
            let (t, end) = handle.await.expect("join");
            storm_times.push(t);
            if end > finished {
                finished_after_interactive += 1;
            }
        }
        println!(
            "interactive rev-parse: idle {idle:?}, during 50-call background storm {loaded:?} (queue {:?}, storm total {:?}, median call {:?}, {finished_after_interactive} finished after)",
            interactive.queue_wait,
            storm_start.elapsed(),
            median(storm_times)
        );
    });
}
