//! `cargo run --release -p orca-pty --example bench` (unix only).
//! Measures: cat 100 MB through PTY (+VT), RSS per terminal with 10k scrollback, idle CPU.
#[cfg(unix)]
fn main() {
    use orca_pty::{PtyOptions, spawn};
    use orca_terminal::{Engine, EngineConfig};
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    fn rss_kib() -> u64 {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
    }
    fn cpu_secs() -> f64 {
        // SAFETY: getrusage writes into a zeroed rusage we own.
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: ru is writable and sized for this platform.
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
        let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
        t(ru.ru_utime) + t(ru.ru_stime)
    }
    fn opts(args: &[&str]) -> PtyOptions {
        let mut env = BTreeMap::new();
        env.insert("PATH".into(), "/usr/bin:/bin".into());
        env.insert("TERM".into(), "xterm-256color".into());
        PtyOptions {
            shell_path: "/bin/sh".into(),
            shell_args: args.iter().map(|s| (*s).into()).collect(),
            cwd: std::env::temp_dir(),
            env,
            cols: 120,
            rows: 40,
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("rt");
    rt.block_on(async {
        let file = tempfile::NamedTempFile::new().expect("fixture");
        let line = "The quick brown fox \x1b[32mjumps\x1b[0m over the lazy dog 0123456789 abcdefghijklmnopqrstuvwxyz\r\n";
        let reps = 100_000_000 / line.len();
        let mut fixture=line.repeat(reps); fixture.push_str(&" ".repeat(100_000_000-fixture.len()));
        std::fs::write(file.path(), fixture).expect("write fixture");
        let total = 100_000_000.0;
        let path = file.path().to_str().expect("fixture path");

        for with_vt in [false, true] {
            let (s, mut out) = spawn(&opts(&["-c", "stty -opost && exec cat \"$1\"", "bench", path])).expect("spawn");
            let mut eng = Engine::new(EngineConfig { cols: 120, rows: 40, scrollback: 10_000 });
            let (mut got, t0) = (0usize, Instant::now());
            while let Some(c) = out.recv().await {
                got += c.len();
                if with_vt {
                    let _ = eng.write(&c);
                }
            }
            let dt = t0.elapsed().as_secs_f64();
            assert_eq!(s.wait_exit().await.code,0);
            assert_eq!(got, 100_000_000);
            println!(
                "cat 100MB {}: {:.0} MB/s ({:.2}s, got {:.1} MB of {:.1} MB)",
                if with_vt { "PTY+VT" } else { "PTY only" },
                got as f64 / 1e6 / dt, dt, got as f64 / 1e6, total / 1e6
            );
        }
        drop(file);

        // RSS per terminal with 10k scrollback lines filled.
        for fill in [false, true] {
            let before = rss_kib();
            let n = 32;
            let mut engines = Vec::new();
            for _ in 0..n {
                let mut e = Engine::new(EngineConfig { cols: 80, rows: 24, scrollback: 10_000 });
                if fill {
                    for i in 0..10_030 {
                        e.write(format!("line {i} {}\r\n", "x".repeat(60)).as_bytes());
                    }
                }
                let (session, output) = spawn(&opts(&["-c", "exec sleep 60"])).expect("idle PTY");
                engines.push((e.park(),session,output));
            }
            let after = rss_kib();
            println!(
                "RSS per terminal ({}): {:.2} MiB",
                if fill { "10k lines filled, 80 cols" } else { "empty, 10k cap" },
                (after.saturating_sub(before)) as f64 / 1024.0 / n as f64
            );
            for (_, session, _) in engines {
                session.kill().expect("kill");
                session.wait_exit().await;
            }
        }

        // Idle CPU with 10 live PTYs + engines doing nothing.
        let mut live = Vec::new();
        for _ in 0..10 {
            let (s, out) = spawn(&opts(&["-c", "exec sleep 30"])).expect("spawn");
            live.push((s, out, Engine::new(EngineConfig::default())));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let c0 = cpu_secs();
        tokio::time::sleep(Duration::from_secs(5)).await;
        println!("idle CPU, 10 PTYs: {:.3}% of one core", (cpu_secs() - c0) / 5.0 * 100.0);
        for (s, _, _) in &live {
            let _ = s.kill();
            s.wait_exit().await;
        }
    });
}

#[cfg(not(unix))]
fn main() {}
