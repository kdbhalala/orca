use gpui::{AppContext as _, EntityInputHandler, HeadlessAppContext, ScrollStrategy, px, size};
use orca_editor::{Buffer, Editor, Storage};
use orca_ui::{AppStore, OrcaAssets, WindowRegistry};
use orca_workbench::review::Review;
use std::{path::PathBuf, process::Command, sync::Arc, time::Instant};
struct Fixture;
impl orca_editor::markdown::Resources for Fixture {}
impl Storage for Fixture {
    fn read(&self) -> Result<Vec<u8>, String> {
        Err("fixture".into())
    }
    fn save(&self, _: &[u8], _: &[u8]) -> Result<bool, String> {
        Ok(false)
    }
}
fn p99(mut times: Vec<f64>) -> f64 {
    times.sort_by(f64::total_cmp);
    times[98]
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::args().nth(1).ok_or("Specify output directory")?);
    std::fs::create_dir_all(&out)?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q"]);
    let mut paths = vec![];
    for i in 0..5 {
        let path = format!("client_{i}.rs");
        paths.push((path.clone(), false));
        std::fs::write(
            root.join(path),
            "fn send() {\n    let retries = 1;\n    request(retries);\n}\n",
        )?;
    }
    git(&["add", "."]);
    let mut source = String::new();
    for (path, _) in &paths {
        source = "fn send() {\n    let retries = 3;\n    request(retries);\n}\n".into();
        for j in 0..998 {
            source.push_str(&format!("const TIMEOUT_{j}: u32 = {j};\n"));
        }
        std::fs::write(root.join(path), &source)?;
    }
    let mut cx = HeadlessAppContext::with_platform(
        gpui_platform::current_platform(true).text_system(),
        Arc::new(OrcaAssets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        AppStore::init(cx, orca_theme::ThemeScheme::Dark);
        WindowRegistry::init(cx, None);
    });
    let buffer = Buffer::load(source.as_bytes())?;
    let editor = cx.open_window(size(px(1120.), px(620.)), move |_, cx| {
        cx.new(|cx| Editor::from_buffer(Arc::new(Fixture), "rs".into(), buffer, cx))
    })?;
    let edit = cx.read_window(&editor, |e, _| e.clone())?;
    let mut times = vec![];
    for i in 0..105 {
        let now = Instant::now();
        cx.update_window(editor.into(), |_, w, cx| {
            edit.update(cx, |e, cx| e.replace_text_in_range(None, "a", w, cx));
            w.draw(cx).clear(cx);
        })?;
        if i >= 5 {
            times.push(now.elapsed().as_secs_f64() * 1000.)
        }
    }
    println!("typing p99 {:.3} ms", p99(times));
    cx.update_window(editor.into(), |_, w, cx| {
        edit.update(cx, |e, cx| {
            e.replace_text_in_range(Some(0..105), "", w, cx);
            e.find_text("retries".into(), cx)
        });
        w.draw(cx).clear(cx);
    })?;
    cx.capture_screenshot(editor.into())?
        .save(out.join("find.png"))?;
    let start = Instant::now();
    let window = cx.open_window(size(px(1120.), px(620.)), |_, cx| {
        cx.new(|cx| Review::fixture(root.display().to_string(), paths, cx).expect("fixture diff"))
    })?;
    cx.update_window(window.into(), |_, w, cx| {
        w.draw(cx).clear(cx);
    })?;
    println!(
        "combined open {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    let view = cx.read_window(&window, |v, _| v.clone())?;
    for mode in ["unified", "split", "comment", "discard"] {
        cx.update_window(window.into(), |_, w, cx| {
            view.update(cx, |v, cx| v.fixture_mode(mode, cx));
            w.draw(cx).clear(cx);
        })?;
        cx.capture_screenshot(window.into())?
            .save(out.join(format!("{mode}.png")))?;
    }
    let mut times = vec![];
    for i in 0..100 {
        let now = Instant::now();
        cx.update_window(window.into(), |_, w, cx| {
            view.update(cx, |v, cx| {
                v.scroll.scroll_to_item(48 * i, ScrollStrategy::Top);
                cx.notify()
            });
            w.draw(cx).clear(cx);
        })?;
        times.push(now.elapsed().as_secs_f64() * 1000.)
    }
    println!("scroll p99 {:.3} ms", p99(times));
    Ok(())
}
