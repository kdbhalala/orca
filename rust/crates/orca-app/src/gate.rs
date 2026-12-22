use super::*;
use gpui::{HeadlessAppContext, px, size};
use orca_editor::{Buffer, Editor, Storage};
use orca_workbench::{FixtureDataSource, review::Review};
use std::{sync::Arc, thread::sleep, time::Instant};

struct Fixture;
impl Storage for Fixture {
    fn read(&self) -> Result<Vec<u8>, String> {
        Err("fixture".into())
    }
    fn save(&self, _: &[u8], _: &[u8]) -> Result<bool, String> {
        Ok(false)
    }
}
fn shell() -> anyhow::Result<TerminalSession> {
    let s = TerminalSession::spawn_pty(
        orca_pty::PtyOptions {
            shell_path: "/bin/sh".into(),
            shell_args: vec!["-i".into()],
            cwd: std::env::current_dir()?,
            env: std::env::vars()
                .chain([("PS1".into(), "READY> ".into())])
                .collect(),
            cols: 120,
            rows: 36,
        },
        50000,
    )?;
    wait(&s, |s| s.visible_text().contains("READY>"))?;
    Ok(s)
}
fn wait(s: &TerminalSession, done: impl Fn(&TerminalSession) -> bool) -> anyhow::Result<()> {
    let start = Instant::now();
    while !done(s) {
        anyhow::ensure!(
            !s.is_exited() && start.elapsed().as_secs() < 90,
            "PTY timeout after {} bytes: {}",
            s.bytes_received(),
            s.visible_text()
        );
        sleep(Duration::from_micros(100));
    }
    Ok(())
}
pub(super) fn run() -> anyhow::Result<()> {
    let start = Instant::now();
    let mode = std::env::var("GATE_MODE")?;
    let agents = mode == "agents";
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(OrcaAssets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        AppStore::init(cx, ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });
    let platform = start.elapsed();
    let session = shell()?;
    let prompt = start.elapsed();
    let term = cx.update(|cx| cx.new(|cx| TerminalView::new(session, cx)));
    let source = if agents {
        FixtureDataSource::benchmark(500, 20)
    } else {
        FixtureDataSource::benchmark(1, 0)
    };
    let viewport = size(px(1280.), px(800.));
    let window = cx.open_window(viewport, |_, cx| {
        shell_with_source(term.clone(), &source, cx)
    })?;
    let model = cx.read_window(&window, |v, cx| v.read(cx).sidebar_model.clone())?;
    let draw = |cx: &mut HeadlessAppContext| {
        cx.update_window(window.into(), |_, w, cx| {
            if agents {
                assert_eq!(model.update(cx, |m, cx| m.tick_active_spinners(cx)), 20);
            }
            term.update(cx, |_, cx| cx.notify());
            w.draw(cx).clear(cx);
        })
    };
    let opened = start.elapsed();
    draw(&mut cx)?;
    let drawn = start.elapsed();
    cx.capture_screenshot(window.into())?;
    let captured = start.elapsed();
    println!("ready");
    if std::env::var_os("GATE_PROFILE").is_some() {
        eprintln!(
            "platform {platform:?} shell {:?} window {:?} draw {:?} capture {:?}",
            prompt - platform,
            opened - prompt,
            drawn - opened,
            captured - drawn
        );
    }
    if mode == "startup" {
        return Ok(());
    }
    if mode == "traffic" {
        cx.update(|cx| {
            let s = term.read(cx).session();
            s.write_bytes(b"stty echo; printf 'BE%s\\n' GIN; read line\n".to_vec());
            wait(s, |s| s.visible_text().contains("BEGIN"))
        })?;
        let mut keys = vec![];
        let mut frames = vec![];
        for i in 0..100 {
            let start = Instant::now();
            cx.update(|cx| {
                let s = term.read(cx).session();
                s.write_bytes(vec![b'x']);
                wait(s, |s| s.visible_text().matches('x').count() > i)
            })?;
            draw(&mut cx)?;
            keys.push(start.elapsed().as_secs_f64() * 1000.);
        }
        let start = Instant::now();
        cx.update(|cx| {
            let s = term.read(cx).session();
            let before = s.bytes_received();
            s.write_bytes(b"\ncat payload; printf 'END%s\\n' MARK\n".to_vec());
            wait(s, |s| {
                s.bytes_received() >= before + 100_000_000 && s.visible_text().contains("ENDMARK")
            })
        })?;
        println!("cat {}", start.elapsed().as_secs_f64());
        for _ in 0..100 {
            let start = Instant::now();
            cx.update(|cx| {
                term.read(cx)
                    .session()
                    .scroll_display(alacritty_terminal::grid::Scroll::Delta(499))
            });
            draw(&mut cx)?;
            frames.push(start.elapsed().as_secs_f64() * 1000.);
        }
        println!("keys {keys:?}\nframes {frames:?}");
        return Ok(());
    }
    if mode == "loaded" {
        for _ in 0..3 {
            let s = shell()?;
            cx.open_window(viewport, |_, cx| cx.new(|cx| TerminalView::new(s, cx)))?;
        }
        let mut paths = vec![];
        for i in 0..5 {
            let path = format!("file{i}.rs");
            let buffer = Buffer::load(&std::fs::read(&path)?)?;
            cx.open_window(viewport, |_, cx| {
                cx.new(|cx| Editor::from_buffer(Arc::new(Fixture), "rs".into(), buffer, cx))
            })?;
            paths.push((path, false));
        }
        let root = std::env::current_dir()?.display().to_string();
        let review = cx.open_window(viewport, |_, cx| {
            cx.new(|cx| Review::fixture(root, paths, cx).expect("synthetic git fixture"))
        })?;
        cx.update_window(review.into(), |_, w, cx| w.draw(cx).clear(cx))?;
    }
    println!("settle");
    let start = Instant::now();
    while start.elapsed().as_secs() < 150 {
        cx.run_until_parked();
        if agents {
            draw(&mut cx)?;
        }
        sleep(Duration::from_millis(if agents { 666 } else { 100 }));
    }
    Ok(())
}
