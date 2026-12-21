//! `cargo run --release -p orca-pty --example shell_ready` (Unix): login shell spawn to first prompt,
//! plain against wrapped, and spawn to the shell-ready marker. Runs alternate to share host noise.
#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    use orca_pty::{PtyEnvOptions, PtyOptions, ShellRequest, spawn};
    use orca_terminal::{OscEvent, OscScanner};
    use std::time::{Duration, Instant};

    const RUNS: usize = 60;
    let dir = tempfile::tempdir().expect("temp dir");
    for rc in [".zshrc", ".bash_profile"] {
        std::fs::write(dir.path().join(rc), "PS1='PROMPT> '\n").expect("rc");
    }
    let wrappers = dir.path().join("wrappers");
    let median = |mut times: Vec<Duration>| {
        times.sort();
        let ms = |i: usize| times[i].as_secs_f64() * 1000.0;
        (ms(times.len() / 2), ms(times.len() * 95 / 100))
    };
    for shell in ["/bin/zsh", "/bin/bash", "/usr/bin/fish"] {
        if !std::path::Path::new(shell).exists() {
            println!("{shell}: not installed");
            continue;
        }
        // plain prompt, wrapped plain pane prompt, wrapped startup pane: ready marker
        let mut times = [Vec::new(), Vec::new(), Vec::new()];
        for _ in 0..=RUNS {
            for (mode, times) in times.iter_mut().enumerate() {
                let mut env = PtyEnvOptions::default();
                let home = dir.path().to_string_lossy().into_owned();
                env.inherited.insert("HOME".into(), home);
                env.inherited.insert("PATH".into(), "/usr/bin:/bin".into());
                let request = ShellRequest {
                    shell_override: Some(shell.into()),
                    cwd: Some(dir.path().into()),
                    startup_command: (mode == 2).then(|| "true".into()),
                    wrapper_dir: (mode > 0).then(|| wrappers.clone()),
                    ..Default::default()
                };
                let start = Instant::now();
                let (options, _) = PtyOptions::from_shell(&request, &env, 80, 24).expect("launch");
                let (session, mut output) = spawn(&options).expect("spawn");
                let (mut text, mut events) = (Vec::new(), Vec::new());
                let mut scanner = OscScanner::new();
                loop {
                    let chunk = tokio::time::timeout(Duration::from_secs(10), output.recv())
                        .await
                        .expect("shell did not start")
                        .expect("shell exited");
                    scanner.scan(&chunk, &mut events);
                    text.extend(chunk);
                    let done = if mode == 2 {
                        events.contains(&OscEvent::ShellReady)
                    } else {
                        text.windows(7).any(|w| w == b"PROMPT>")
                    };
                    if done {
                        break;
                    }
                }
                times.push(start.elapsed());
                session.kill().expect("kill");
                session.wait_exit().await;
            }
        }
        for times in &mut times {
            times.remove(0); // warm-up
        }
        let [plain, wrapped, ready] = times.map(median);
        println!(
            "{shell}: plain prompt p50 {:.1} p95 {:.1} ms | wrapped prompt p50 {:.1} p95 {:.1} ms ({:+.1}) | shell-ready p50 {:.1} p95 {:.1} ms ({:+.1})",
            plain.0,
            plain.1,
            wrapped.0,
            wrapped.1,
            wrapped.0 - plain.0,
            ready.0,
            ready.1,
            ready.0 - plain.0
        );
    }
}

#[cfg(not(unix))]
fn main() {}
