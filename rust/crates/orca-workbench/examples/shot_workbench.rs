//! Generates dark and light full-window offscreen screenshots of `WorkbenchShell`.
//! Run with:
//! `ORCA_BACKGROUND_LAUNCH=1 cargo run -p orca-workbench --example shot_workbench --features headless-render -- <out_dir>`

use std::path::PathBuf;
use std::time::Duration;

use gpui::AppContext as _;
use orca_terminal_view::{DEFAULT_SCROLLBACK, SplitTerminalView, TerminalSession, TerminalView};
use orca_theme::ThemeScheme;
use orca_ui::headless::{OffscreenOptions, render_view_offscreen};
use orca_workbench::{AppRailConfig, FixtureDataSource, TabGroupLayout, WorkbenchShell};

fn seeded_terminal() -> TerminalSession {
    let session = TerminalSession::headless(62, 32, DEFAULT_SCROLLBACK);
    let fixture = concat!(
        "\x1b[1;32mdemo@orca\x1b[0m \x1b[1;34m~/demo/orca/rust-t74a-workbench\x1b[0m\r\n",
        "$ cargo check -p orca-workbench\r\n",
        "  \x1b[1;32mChecking\x1b[0m orca-ui v0.1.0\r\n",
        "  \x1b[1;32mChecking\x1b[0m orca-terminal-view v0.1.0\r\n",
        "  \x1b[1;32mChecking\x1b[0m orca-workbench v0.1.0\r\n",
        "  \x1b[1;32mFinished\x1b[0m `dev` profile in 0.94s\r\n",
        "\r\n",
        "\x1b[1mSlice 1:\x1b[0m rail · sidebar · tab groups · status bar\r\n",
        "\x1b[2m500 workspaces · 20 active spinners · per-ID rows\x1b[0m\r\n",
        "\r\n",
        "\x1b[1;32m$\x1b[0m ",
    );
    session.feed_bytes(fixture.as_bytes());
    session
}

fn render_one(scheme: ThemeScheme, out_path: &PathBuf) -> gpui::Result<()> {
    let text_system = gpui_platform::current_platform(true).text_system();
    let options = OffscreenOptions {
        scheme,
        width: 1280.0,
        height: 800.0,
        idle_duration: Duration::from_millis(0),
        screenshot_path: Some(out_path.as_path()),
    };
    let metrics = render_view_offscreen(
        text_system,
        gpui_platform::current_headless_renderer,
        options,
        |_| {},
        |_, cx| {
            let source = FixtureDataSource::demo();
            let shell = cx.new(|cx| {
                WorkbenchShell::new(
                    &source,
                    TabGroupLayout::demo(),
                    AppRailConfig::default(),
                    cx,
                )
            });
            let term = cx.new(|cx| TerminalView::new(seeded_terminal(), cx));
            let split = cx.new(|cx| SplitTerminalView::new(term, cx));
            split.update(cx, |s, _| s.set_pane_title(1, "zsh — rust-t74a-workbench"));
            shell.update(cx, |sh, cx| {
                sh.right.update(cx, |r, _| {
                    *r = orca_workbench::right_sidebar::RightSidebarView::demo(
                        orca_workbench::right_sidebar_state::RightSidebarTab::SourceControl,
                        false,
                    )
                });
                if out_path.ends_with("jump.png") {
                    sh.open_dialog(false, cx);
                    if let Some(d) = sh.dialog.as_mut() {
                        d.query = "rust".into();
                    }
                }
                if out_path.ends_with("new.png") || out_path.ends_with("ssh.png") {
                    sh.dialog = Some(orca_workbench::palette::Dialog::fixture(
                        out_path.ends_with("ssh.png"),
                    ));
                }
                sh.attach_terminal_split(1, split, cx);
            });
            shell
        },
    )?;
    println!(
        "wrote {} ({}x{}, ttff={:.2}ms)",
        out_path.display(),
        metrics.width,
        metrics.height,
        metrics.time_to_first_frame.as_secs_f64() * 1000.0
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("orca-workbench-shots"));
    std::fs::create_dir_all(&out_dir)?;
    render_one(ThemeScheme::Dark, &out_dir.join("workbench-dark.png"))?;
    render_one(ThemeScheme::Dark, &out_dir.join("jump.png"))?;
    render_one(ThemeScheme::Dark, &out_dir.join("new.png"))?;
    render_one(ThemeScheme::Dark, &out_dir.join("ssh.png"))?;
    render_one(ThemeScheme::Light, &out_dir.join("workbench-light.png"))?;
    Ok(())
}
