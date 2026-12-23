//! Drives the hidden desktop window through the Phase 2 gate workloads (`bench/phase2.py`).

use super::*;
use alacritty_terminal::grid::Scroll;
use futures::{FutureExt as _, StreamExt as _, channel::mpsc};
use gpui::{AnyView, AnyWindowHandle, AsyncApp, Entity, Keystroke, WindowHandle};
use objc2::{class, msg_send, runtime::AnyObject};
use orca_editor::{Editor, Storage};
use orca_workbench::{AgentStatus, WorkbenchShell, WorkbenchTabKind, catalog, review::Review};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

mod chat_perf;
mod diff;
mod journeys;
mod markdown;
mod syntax_samples;

const FRAME: Duration = Duration::from_micros(8_333);
const HISTORY: usize = 50_000;

struct Disk(PathBuf);
impl orca_editor::markdown::Resources for Disk {}
impl Storage for Disk {
    fn path(&self) -> Option<&std::path::Path> {
        Some(&self.0)
    }
    fn read(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
    fn save(&self, _: &[u8], _: &[u8]) -> Result<bool, String> {
        Ok(false)
    }
}

pub(super) fn mark(name: &str) {
    if std::env::var_os("GATE_MODE").is_some() {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        println!("mark {name} {}", now.as_secs_f64());
    }
}

/// Fills the temporary catalog with folder workspaces through the app's own writer.
pub(super) fn seed() -> anyhow::Result<()> {
    let root = catalog::catalog_root().map_err(anyhow::Error::msg)?;
    let count: usize = std::env::var("GATE_WORKSPACES")?.parse()?;
    for i in 0..count {
        let path = std::env::current_dir()?.join(format!("workspaces/project-{i:03}"));
        std::fs::create_dir_all(&path)?;
        let path = path.to_string_lossy();
        catalog::create(&root, &path, None).map_err(anyhow::Error::msg)?;
    }
    Ok(())
}

pub(super) fn start(window: WindowHandle<WorkbenchShell>, term: Entity<TerminalView>, cx: &App) {
    let Ok(mode) = std::env::var("GATE_MODE") else {
        return;
    };
    mark("window");
    cx.spawn(async move |cx| {
        let gate = Gate { window, term };
        if let Err(e) = gate.run(&mode, cx).await {
            eprintln!("Gate failed: {e:#}");
            std::process::exit(1);
        }
    })
    .detach();
}

struct Gate {
    window: WindowHandle<WorkbenchShell>,
    term: Entity<TerminalView>,
}

impl Gate {
    fn active_term(&self, cx: &mut AsyncApp) -> Entity<TerminalView> {
        self.window
            .update(cx, |shell, _, cx| {
                shell.tab_groups.read(cx).active_terminal_view(cx)
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| self.term.clone())
    }
    /// Runs AppKit's own draw callback: layout, scene, `nextDrawable`, encode, present.
    /// The window is never ordered in, so the presented drawable never reaches a display.
    fn frame(&self, cx: &mut AsyncApp) -> anyhow::Result<f64> {
        let view =
            self.window.update(cx, |_, window, _| {
                match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
                    Ok(RawWindowHandle::AppKit(h)) => Some(h.ns_view.cast::<AnyObject>()),
                    _ => None,
                }
            })?;
        let view = view.ok_or_else(|| anyhow::anyhow!("Missing AppKit view"))?;
        // SAFETY: The open window owns this live GPUIView, and these are AppKit getters
        // called on the main thread.
        let shown: bool = unsafe {
            let native: *mut AnyObject = msg_send![view.as_ptr(), window];
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let (visible, active): (bool, bool) =
                (msg_send![native, isVisible], msg_send![app, isActive]);
            visible || active
        };
        anyhow::ensure!(!shown, "Window became visible or active");
        let start = Instant::now();
        // SAFETY: As above; `displayLayer:` is a registered GPUIView method and no App
        // borrow is held here.
        unsafe {
            let layer: *mut AnyObject = msg_send![view.as_ptr(), layer];
            let _: () = msg_send![view.as_ptr(), displayLayer: layer];
        }
        Ok(start.elapsed().as_secs_f64() * 1000.)
    }

    async fn pause(&self, time: Duration, cx: &AsyncApp) {
        cx.background_executor().timer(time).await;
    }

    async fn wait(
        &self,
        term: &Entity<TerminalView>,
        done: impl Fn(&TerminalSession) -> bool,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        let start = Instant::now();
        while !cx.read_entity(term, |t, _| done(t.session())) {
            anyhow::ensure!(start.elapsed().as_secs() < 60, "Terminal timeout");
            self.pause(Duration::from_millis(1), cx).await;
        }
        Ok(())
    }

    fn write(&self, term: &Entity<TerminalView>, text: &str, cx: &mut AsyncApp) {
        cx.read_entity(term, |t, _| {
            t.session().write_bytes(text.as_bytes().to_vec());
        });
    }

    fn shot(&self, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        if let Some(dir) = std::env::var_os("GATE_SHOTS") {
            let image = self.window.update(cx, |_, w, _| w.render_to_image())??;
            image.save(PathBuf::from(dir).join(format!("gate-{name}.png")))?;
        }
        Ok(())
    }

    /// Adds a workbench tab, activates it and draws it once.
    async fn tab(
        &self,
        title: String,
        kind: WorkbenchTabKind,
        build: impl FnOnce(&mut App) -> AnyView,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.window.update(cx, |shell, _, cx| {
            let view = build(cx);
            shell.tab_groups.update(cx, |tabs, cx| {
                let group = tabs.layout.focused_group_id;
                let id = tabs
                    .layout
                    .add_tab(group, "local".into(), title.into(), kind);
                if let Some(group) = tabs.layout.groups.get_mut(&group) {
                    group.activate(id);
                }
                tabs.attach_tab_view(id, view);
                cx.notify();
            });
        })?;
        self.frame(cx)?;
        self.pause(Duration::from_millis(500), cx).await;
        self.frame(cx)?;
        Ok(())
    }

    async fn run(&self, mode: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        // These reopen with another tab in front of the first terminal.
        if mode != "chat-perf"
            && !matches!(
                std::env::var("GATE_JOURNEY").as_deref(),
                Ok("golden-restart-terminals" | "golden-chat")
            )
            || std::env::var_os("GATE_FIRST").is_some()
        {
            self.wait(&self.term, prompt_visible, cx).await?;
        }
        mark("prompt");
        self.frame(cx)?;
        mark("ready");
        match mode {
            "chat-seed" | "chat-perf" => {
                self.chat_perf(mode == "chat-seed", cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "md-perf" | "md-shots" => {
                self.markdown(mode == "md-shots", cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "diff" => {
                self.diff(cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "journey" => {
                let name = std::env::var("GATE_JOURNEY")
                    .map_err(|_| anyhow::anyhow!("Missing GATE_JOURNEY"))?;
                let res = journeys::run(self, &name, cx).await;
                let _ = self.frame(cx);
                if let Err(err) = res {
                    let _ = self.shot(&format!("fail-{name}"), cx);
                    let screen = self.screen_text(cx);
                    eprintln!("LAST_SCREEN_TEXT_BEGIN\n{screen}\nLAST_SCREEN_TEXT_END");
                    return Err(err);
                }
                self.shot(&format!("journey-{name}"), cx)?;
                println!("journey_ok {name}");
                // Pause on stdin so the runner can snapshot physical footprint before exit.
                journeys::wait_footprint_ack();
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "startup" => {
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "traffic" => {
                self.keys(cx).await?;
                self.cat(cx).await?;
                self.scroll(cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "agents" => self.agents(cx)?,
            "loaded" => self.load(cx).await?,
            "syntax-shots" | "syntax-memory" => {
                self.syntax_samples(mode == "syntax-shots", cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "editor-shots" => {
                self.editor_shots(cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "edit-perf" => {
                self.edit_perf(cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "ws-idle-20" => {
                self.ws_idle_20(cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            "t73shots" => {
                self.t73shots(cx).await?;
                cx.update(|cx| cx.quit());
                return Ok(());
            }
            _ => {}
        }
        self.frame(cx)?;
        self.shot(mode, cx)?;
        if mode == "agents" {
            // The shot proves that the spinner clock advances between frames.
            self.pause(Duration::from_secs(1), cx).await;
            self.frame(cx)?;
            self.shot("agents-later", cx)?;
        }
        println!("settle");
        // Occluded windows get no display link, so spinner repaints need an explicit frame.
        if mode == "agents" {
            loop {
                self.pause(Duration::from_millis(333), cx).await;
                self.frame(cx)?;
            }
        }
        Ok(())
    }

    /// Key event through the focused input path, zsh echo, and the view's own repaint notice.
    async fn keys(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let (tx, mut changed) = mpsc::unbounded();
        let observer = cx.update(|cx| {
            cx.observe(&self.term, move |_, _| {
                let _ = tx.unbounded_send(());
            })
        });
        let count = |t: &TerminalView| t.session().visible_text().matches('x').count();
        let before = cx.read_entity(&self.term, |t, _| count(t));
        let key = Keystroke::parse("x")?;
        let (mut echo, mut glyph) = (vec![], vec![]);
        for i in 1..=200 {
            self.pause(Duration::from_millis(30), cx).await;
            while changed.next().now_or_never().flatten().is_some() {}
            let start = Instant::now();
            // The typed handle would lease the shell that handles the key.
            AnyWindowHandle::from(self.window)
                .update(cx, |_, w, cx| w.dispatch_keystroke(key.clone(), cx))?;
            while cx.read_entity(&self.term, |t, _| count(t)) < before + i {
                anyhow::ensure!(changed.next().await.is_some(), "Terminal closed");
            }
            echo.push(start.elapsed().as_secs_f64() * 1000.);
            self.frame(cx)?;
            glyph.push(start.elapsed().as_secs_f64() * 1000.);
        }
        drop(observer);
        println!("echo {echo:?}\nkeys {glyph:?}");
        self.write(&self.term, "\x15", cx);
        Ok(())
    }

    /// Draws at 120 Hz while the PTY drains, as a visible window would.
    async fn cat(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let mut frames = vec![];
        let start = Instant::now();
        self.write(
            &self.term,
            "cat \"$HOME/payload\" && printf 'END%s\\n' MARK\r",
            cx,
        );
        while !cx.read_entity(&self.term, |t, _| {
            t.session().visible_text().contains("ENDMARK")
        }) {
            anyhow::ensure!(start.elapsed().as_secs() < 60, "cat timeout");
            let frame = self.frame(cx)?;
            frames.push(frame);
            self.pause(
                FRAME.saturating_sub(Duration::from_secs_f64(frame / 1000.)),
                cx,
            )
            .await;
        }
        println!(
            "cat {}\ncat_frames {frames:?}",
            start.elapsed().as_secs_f64()
        );
        Ok(())
    }

    async fn scroll(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let term = cx.update(|cx| cx.new(|cx| TerminalView::new(spawn_shell(HISTORY), cx)));
        let view = term.clone();
        self.tab(
            "History".into(),
            WorkbenchTabKind::Terminal,
            |_| view.into(),
            cx,
        )
        .await?;
        self.wait(&term, prompt_visible, cx).await?;
        self.write(&term, "seq -f 'history line %.0f' 60000\r", cx);
        self.wait(&term, |s| s.visible_text().contains("line 60000"), cx)
            .await?;
        self.frame(cx)?;
        let (mut frames, mut missed) = (vec![], 0);
        let mut tick = Instant::now();
        for _ in 0..500 {
            tick += FRAME;
            let rest = tick.saturating_duration_since(Instant::now());
            self.pause(rest.saturating_sub(Duration::from_millis(3)), cx)
                .await;
            // Timers overshoot by up to 2 ms, so spin to the tick.
            while Instant::now() < tick {
                std::hint::spin_loop();
            }
            self.window.update(cx, |_, _, cx| {
                term.update(cx, |t, cx| {
                    t.session().scroll_display(Scroll::Delta(100));
                    cx.notify();
                });
            })?;
            frames.push(self.frame(cx)?);
            while Instant::now() > tick + FRAME {
                missed += 1;
                tick += FRAME;
            }
        }
        println!("scroll_frames {frames:?}\nscroll_missed {missed}");
        let top = cx.read_entity(&term, |t, _| {
            t.session().term().lock().grid().display_offset()
        });
        println!("scroll_offset {top}");
        self.shot("scroll", cx)
    }

    fn agents(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let source = catalog::load().map_err(anyhow::Error::msg)?;
        let rows = &source.snapshot().workspaces;
        anyhow::ensure!(rows.len() == 500, "Expected 500 workspaces");
        self.window.update(cx, |shell, _, cx| {
            shell.sidebar_model.update(cx, |model, cx| {
                for row in &rows[..20] {
                    let working = AgentStatus::Working { spinner_frame: 0 };
                    model.set_agent_status(&row.id, working, cx);
                }
                assert_eq!(model.running_agent_count(), 20);
            });
        })
    }

    async fn ws_idle_20(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let ids: Vec<String> = self.window.update(cx, |shell, _, cx| {
            shell
                .sidebar_model
                .read(cx)
                .tree
                .workspaces
                .iter()
                .map(|w| w.id.to_string())
                .collect()
        })?;
        anyhow::ensure!(
            ids.len() >= 20,
            "Expected >= 20 workspaces, got {}",
            ids.len()
        );
        let mut hidden_term = None;
        for (i, id) in ids.iter().take(20).enumerate() {
            self.window.update(cx, |shell, window, cx| {
                let _ = shell.reveal(id, None, window, cx);
            })?;
            let term = self.active_term(cx);
            self.wait(&term, prompt_visible, cx).await?;
            self.frame(cx)?;
            if i == 0 {
                hidden_term = Some(term);
            }
        }
        // Measure workspace switch latency between two open workspaces.
        let (a, b) = (ids[0].clone(), ids[1].clone());
        let mut switch_ms = Vec::new();
        for i in 0..20 {
            let target = if i % 2 == 0 { a.as_str() } else { b.as_str() };
            let start = Instant::now();
            self.window.update(cx, |shell, window, cx| {
                let _ = shell.reveal(target, None, window, cx);
            })?;
            self.frame(cx)?;
            switch_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        // Verify hidden terminal still receives PTY output in its grid while hidden.
        let hidden = hidden_term.ok_or_else(|| anyhow::anyhow!("Missing hidden term"))?;
        self.write(&hidden, "echo HIDDEN_GRID_OK\r", cx);
        self.wait(&hidden, |s| s.visible_text().contains("HIDDEN_GRID_OK"), cx)
            .await?;
        let open_count = self.window.update(cx, |shell, _, cx| {
            shell.tab_groups.read(cx).open_workspace_count()
        })?;
        println!("open_workspaces {open_count}");
        println!("switch_ms {switch_ms:?}");
        // Count notifications from all 20 terminals while idle for 2 seconds.
        let terms: Vec<Entity<TerminalView>> = self.window.update(cx, |shell, _, cx| {
            shell.tab_groups.read(cx).all_terminal_views(cx)
        })?;
        let notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut subs = Vec::new();
        for t in &terms {
            let c = Arc::clone(&notifies);
            subs.push(cx.update(|cx| {
                cx.observe(t, move |_, _| {
                    c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                })
            }));
        }
        self.pause(Duration::from_secs(2), cx).await;
        println!(
            "idle_notifies {}",
            notifies.load(std::sync::atomic::Ordering::Relaxed)
        );
        drop(subs);
        // Pause for external footprint measurement (app + shell separately).
        journeys::wait_footprint_ack();
        Ok(())
    }

    async fn t73shots(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        struct Gallery {
            selected: Entity<orca_ui::TextField>,
            multiline: Entity<orca_ui::TextField>,
            disabled: Entity<orca_ui::TextField>,
            focused_once: bool,
        }
        impl gpui::Render for Gallery {
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use gpui::{ParentElement as _, Styled as _};
                if !self.focused_once {
                    self.focused_once = true;
                    orca_ui::text_field::focus_field(&self.selected, window, cx);
                }
                let t = orca_ui::OrcaTheme::from_app(cx);
                let label = |text: &'static str| {
                    gpui::div()
                        .text_size(gpui::px(t.fonts().xs2.px))
                        .text_color(t.muted_foreground())
                        .child(text)
                };
                gpui::div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(gpui::px(16.0))
                    .p(gpui::px(24.0))
                    .bg(t.background())
                    .text_color(t.foreground())
                    .child(label("Single-line field with selection"))
                    .child(gpui::div().w(gpui::px(420.0)).child(self.selected.clone()))
                    .child(label("Multi-line description (wraps and scrolls)"))
                    .child(gpui::div().w(gpui::px(420.0)).child(self.multiline.clone()))
                    .child(label("Disabled field"))
                    .child(gpui::div().w(gpui::px(420.0)).child(self.disabled.clone()))
            }
        }
        let build = |cx: &mut App| {
            let selected = cx.new(|cx| {
                let mut f = orca_ui::TextField::new("Branch name", cx)
                    .with_value("feat/unified-text-field-everywhere");
                f.set_selection_chars(5..23, cx);
                f
            });
            let multiline = cx.new(|cx| {
                orca_ui::TextField::new("Description", cx)
                    .multiline(true)
                    .max_lines(4)
                    .with_value(
                        "Exports widgets and handles IME composition in one long wrapping paragraph that naturally wraps across multiple visual rows without needing explicit line breaks, growing up to four rows before scrolling.",
                    )
            });
            let disabled = cx.new(|cx| {
                orca_ui::TextField::new("Read-only token", cx)
                    .with_value("disabled-synthetic-value")
                    .disabled(true)
            });
            cx.new(|_| Gallery {
                selected,
                multiline,
                disabled,
                focused_once: false,
            })
            .into()
        };
        self.tab("TextField".into(), WorkbenchTabKind::Editor, build, cx)
            .await?;
        let out_dir = std::env::var_os("GATE_SHOTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("t73shots"));
        std::fs::create_dir_all(&out_dir)?;
        for (is_dark, name) in [(true, "dark"), (false, "light")] {
            self.window.update(cx, |shell, window, cx| {
                shell.set_theme(is_dark, window, cx);
            })?;
            self.frame(cx)?;
            self.pause(Duration::from_millis(50), cx).await;
            self.frame(cx)?;
            let img = self.window.update(cx, |_, w, _| w.render_to_image())??;
            img.save(out_dir.join(format!("t73-{name}.png")))?;
        }
        // Optionally measure idle CPU with a focused field if GATE_T73_IDLE is set.
        if std::env::var_os("GATE_T73_IDLE").is_some() {
            println!("t73_idle_ready");
            self.pause(Duration::from_secs(20), cx).await;
        }
        Ok(())
    }

    /// Selection, several carets and a long line, in both themes, into `GATE_SHOTS`.
    async fn editor_shots(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let path = std::env::current_dir()?.join("sample.rs");
        let long = "let total = values.iter().map(|value| value * 2).sum::<u32>(); ".repeat(4);
        std::fs::write(
            &path,
            format!(
                "//! Synthetic sample.\nfn main() {{\n    let value = 1;\n\n    let next = value + 1;\n    println!(\"{{value}} {{next}}\");\n    {long}\n}}\n"
            ),
        )?;
        let build = |cx: &mut App| {
            cx.new(|cx| Editor::open(Arc::new(Disk(path)), "rs".into(), cx))
                .into()
        };
        self.tab("sample.rs".into(), WorkbenchTabKind::Editor, build, cx)
            .await?;
        self.click_center(cx)?;
        let mac = cfg!(target_os = "macos");
        let top = if mac { "cmd-up" } else { "ctrl-home" };
        let next = if mac { "cmd-d" } else { "ctrl-d" };
        let shots: [(&str, Vec<&str>); 3] = [
            (
                "selection",
                vec![
                    top,
                    "down",
                    "down",
                    "right",
                    "right",
                    "right",
                    "right",
                    "shift-down",
                    "shift-down",
                    "shift-down",
                    "shift-right",
                    "shift-right",
                ],
            ),
            (
                "carets",
                vec![
                    top, "down", "down", "right", "right", "right", "right", "right", "right",
                    "right", "right", "right", next, next, next,
                ],
            ),
            (
                "long-line",
                vec![
                    "escape", top, "down", "down", "down", "down", "down", "down", "end",
                ],
            ),
        ];
        for (name, keys) in shots {
            for key in keys {
                let key = Keystroke::parse(key)?;
                AnyWindowHandle::from(self.window)
                    .update(cx, |_, w, cx| w.dispatch_keystroke(key, cx))?;
                self.frame(cx)?;
            }
            for (dark, theme) in [(true, "dark"), (false, "light")] {
                self.window
                    .update(cx, |shell, window, cx| shell.set_theme(dark, window, cx))?;
                self.frame(cx)?;
                self.pause(Duration::from_millis(50), cx).await;
                self.frame(cx)?;
                self.shot(&format!("editor-{name}-{theme}"), cx)?;
            }
        }
        Ok(())
    }

    /// Key-to-paint and CPU of the editor, with and without Find open (`bench/editor_keys.py`).
    async fn edit_perf(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let path = PathBuf::from(std::env::var("GATE_FILE")?);
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let markdown = ext == "md";
        let mut editor = None;
        let slot = &mut editor;
        let build = move |cx: &mut App| {
            let e = cx.new(|cx| Editor::open(Arc::new(Disk(path)), ext, cx));
            *slot = Some(e.clone());
            e.into()
        };
        self.tab("perf.rs".into(), WorkbenchTabKind::Editor, build, cx)
            .await?;
        let editor = editor.ok_or_else(|| anyhow::anyhow!("No editor"))?;
        // Markdown opens in preview; these keys type into the source while the parser runs.
        self.window.update(cx, |_, w, cx| {
            editor.update(cx, |e, cx| e.set_rendered(false, w, cx))
        })?;
        self.frame(cx)?;
        self.click_center(cx)?;
        self.frame(cx)?;
        let (keys, cpu) = self.type_keys(markdown, cx).await?;
        println!("typing {keys:?}\ntyping_cpu {cpu}");
        cx.update(|cx| editor.update(cx, |e, cx| e.find_text("value".into(), cx)));
        self.frame(cx)?;
        let (keys, cpu) = self.type_keys(markdown, cx).await?;
        println!("find {keys:?}\nfind_cpu {cpu}");
        self.pause(Duration::from_millis(250), cx).await;
        let before = cpu_seconds()?;
        self.pause(Duration::from_secs(1), cx).await;
        println!("idle_cpu {}", cpu_seconds()? - before);
        Ok(())
    }

    async fn type_keys(
        &self,
        markdown: bool,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<(Vec<f64>, f64)> {
        let key = Keystroke::parse("x")?;
        let key = Keystroke {
            key_char: Some("x".into()),
            ..key
        };
        let before = cpu_seconds()?;
        let mut times = vec![];
        for _ in 0..100 {
            self.pause(Duration::from_millis(if markdown { 60 } else { 8 }), cx)
                .await;
            let start = Instant::now();
            AnyWindowHandle::from(self.window)
                .update(cx, |_, w, cx| w.dispatch_keystroke(key.clone(), cx))?;
            self.frame(cx)?;
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        self.pause(Duration::from_millis(250), cx).await;
        Ok((times, cpu_seconds()? - before))
    }

    fn click_center(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        AnyWindowHandle::from(self.window).update(cx, |_, w, cx| {
            let size = w.viewport_size();
            let position = gpui::point(size.width / 2., size.height / 2.);
            for event in [
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
            ] {
                let _ = w.dispatch_event(event, cx);
            }
        })
    }

    async fn load(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for i in 2..=4 {
            let build = |cx: &mut App| {
                cx.new(|cx| TerminalView::new(spawn_local_shell_session(), cx))
                    .into()
            };
            self.tab(
                format!("Terminal {i}"),
                WorkbenchTabKind::Terminal,
                build,
                cx,
            )
            .await?;
        }
        let root = std::env::current_dir()?;
        let mut paths = vec![];
        for i in 0..5 {
            let name = format!("file{i}.rs");
            let path = root.join(&name);
            paths.push((name.clone(), false));
            let build = |cx: &mut App| {
                cx.new(|cx| {
                    let mut editor = Editor::open(Arc::new(Disk(path.clone())), "rs".into(), cx);
                    editor.watch_local(path, cx);
                    editor
                })
                .into()
            };
            self.tab(name, WorkbenchTabKind::Editor, build, cx).await?;
        }
        let root = root.display().to_string();
        let build = |cx: &mut App| {
            cx.new(|cx| Review::fixture(root, paths, cx).expect("synthetic git fixture"))
                .into()
        };
        self.tab("Changes".into(), WorkbenchTabKind::Editor, build, cx)
            .await
    }
}

/// Total CPU time of this process, from `ps` (10 ms resolution).
fn cpu_seconds() -> anyhow::Result<f64> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "cputime=", "-p", &std::process::id().to_string()])
        .output()?;
    let text = String::from_utf8(out.stdout)?;
    text.trim()
        .split(':')
        .try_fold(0.0, |total, part| Ok(total * 60.0 + part.parse::<f64>()?))
}

fn prompt_visible(s: &TerminalSession) -> bool {
    s.visible_text().trim_end().ends_with('%')
}
