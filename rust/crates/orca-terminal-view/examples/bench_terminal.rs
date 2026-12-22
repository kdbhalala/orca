//! Benchmark for `orca-terminal-view`:
//! - Key-to-glyph latency (p50/p95/p99) through real PTY + GPUI draw
//! - Idle RSS with 0, 1, and 4 live shell terminals
//! - `seq 1 2000000` throughput time through `orca-pty` -> `alacritty_terminal::Term`
//!
//! Run with:
//! `ORCA_BACKGROUND_LAUNCH=1 cargo run --release -p orca-terminal-view --example bench_terminal --features headless-render`

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use orca_pty::{PtyEnvOptions, PtyOptions, ShellRequest};
use orca_terminal_view::{DEFAULT_SCROLLBACK, TerminalSession, TerminalView};
use orca_theme::ThemeScheme;
use orca_ui::{AppStore, OrcaAssets, WindowRegistry};

fn rss_mib() -> f64 {
    orca_ui::headless::current_rss_bytes().unwrap_or(0) as f64 / (1024.0 * 1024.0)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 * p).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

#[cfg(not(unix))]
fn main() {
    println!("bench_terminal is currently unix-only");
}

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Idle RSS measurement with 0, 1, and 4 live local shells (measured before heavy seq load).
    let env_opts = PtyEnvOptions::default();
    let req = ShellRequest {
        cwd: Some(std::env::temp_dir()),
        ..Default::default()
    };
    let rss_0 = rss_mib();

    let mut sessions = Vec::new();
    sessions.push(TerminalSession::spawn_shell(
        &req,
        &env_opts,
        120,
        36,
        DEFAULT_SCROLLBACK,
    )?);
    std::thread::sleep(Duration::from_millis(500));
    let rss_1 = rss_mib();

    for _ in 0..3 {
        sessions.push(TerminalSession::spawn_shell(
            &req,
            &env_opts,
            120,
            36,
            DEFAULT_SCROLLBACK,
        )?);
    }
    std::thread::sleep(Duration::from_millis(600));
    let rss_4 = rss_mib();
    println!(
        "rss_mib: base={rss_0:.2} one_term={rss_1:.2} (+{:.2}) four_terms={rss_4:.2} (+{:.2})",
        rss_1 - rss_0,
        rss_4 - rss_0
    );
    drop(sessions);

    // 2. `seq 1 2000000` direct (line-buffered on macOS tty) and buffered (`seq 1 2000000 | cat`)
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
    env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    for (label, cmd) in [
        ("seq_1_2000000", "seq 1 2000000"),
        ("seq_1_2000000_piped_cat", "seq 1 2000000 | cat"),
    ] {
        let seq_opts = PtyOptions {
            shell_path: "/bin/sh".to_owned(),
            shell_args: vec!["-c".to_owned(), cmd.to_owned()],
            cwd: std::env::temp_dir(),
            env: env.clone(),
            cols: 120,
            rows: 36,
        };
        let seq_session = TerminalSession::spawn_pty(seq_opts, DEFAULT_SCROLLBACK)?;
        let seq_start = Instant::now();
        while !seq_session.is_exited() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let seq_elapsed = seq_start.elapsed();
        let seq_bytes = seq_session.bytes_received();
        let mb_per_sec = (seq_bytes as f64 / (1024.0 * 1024.0)) / seq_elapsed.as_secs_f64();
        println!(
            "throughput {label}: {:.1} ms ({seq_bytes} bytes, {mb_per_sec:.1} MiB/s)",
            seq_elapsed.as_secs_f64() * 1000.0,
        );
        drop(seq_session);
    }

    // 3. Key-to-glyph latency through real raw-echo PTY + headless GPUI window draw
    let echo_opts = PtyOptions {
        shell_path: "/bin/sh".to_owned(),
        shell_args: vec!["-c".to_owned(), "stty raw -echo; exec /bin/cat".to_owned()],
        cwd: std::env::temp_dir(),
        env,
        cols: 80,
        rows: 24,
    };
    let echo_session = TerminalSession::spawn_pty(echo_opts, DEFAULT_SCROLLBACK)?;
    std::thread::sleep(Duration::from_millis(100));

    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text_system,
        std::sync::Arc::new(OrcaAssets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });
    let mut term_entity = None;
    let window = cx.open_window(size(px(960.0), px(540.0)), |_, cx| {
        let e = cx.new(|cx| TerminalView::new(echo_session, cx));
        term_entity = Some(e.clone());
        e
    })?;
    let term_entity = term_entity.ok_or("failed to create terminal entity")?;

    // Warm up renderer & glyph atlas.
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })?;
    cx.run_until_parked();

    let mut samples_ms = Vec::with_capacity(100);
    for i in 0..100u8 {
        let marker = (b'a' + (i % 26)) as char;
        let before = term_entity.read_with(&cx, |v, _| v.session().bytes_received());
        let start = Instant::now();
        term_entity.update(&mut cx, |v, _cx| {
            v.session().write_bytes(vec![marker as u8]);
        });
        while term_entity.read_with(&cx, |v, _| v.session().bytes_received()) <= before {
            std::thread::yield_now();
        }
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        samples_ms.push(elapsed_ms);
    }
    samples_ms.sort_by(|a, b| a.total_cmp(b));
    println!(
        "key_to_glyph_ms (n={}): p50={:.3} p95={:.3} p99={:.3} max={:.3}",
        samples_ms.len(),
        percentile(&samples_ms, 0.50),
        percentile(&samples_ms, 0.95),
        percentile(&samples_ms, 0.99),
        samples_ms.last().copied().unwrap_or(0.0)
    );
    Ok(())
}
