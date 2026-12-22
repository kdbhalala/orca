use super::*;
use gpui::{
    AnyWindowHandle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
};
impl Gate {
    pub(super) async fn diff(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let root = std::env::current_dir()?.display().to_string();
        let count = std::env::var("GATE_DIFF_COUNT")?.parse::<usize>()?;
        let paths = (0..count).map(|i| (format!("file{i}.rs"), false)).collect();
        let start = Instant::now();
        let view = self.window.update(cx, |shell, _, cx| {
            let view = cx.new(|cx| Review::benchmark(root, paths, cx));
            shell.tab_groups.update(cx, |tabs, cx| {
                let group = tabs.layout.focused_group_id;
                let id = tabs.layout.add_tab(
                    group,
                    "local".into(),
                    "Changes".into(),
                    WorkbenchTabKind::Editor,
                );
                if let Some(group) = tabs.layout.groups.get_mut(&group) {
                    group.activate(id);
                }
                tabs.attach_tab_view(id, view.clone().into());
                cx.notify()
            });
            view
        })?;
        let mut first = None;
        let rows = loop {
            let (usable, done, rows) = cx.read_entity(&view, |v, _| v.progress());
            if usable && first.is_none() {
                self.frame(cx)?;
                first = Some(start.elapsed().as_secs_f64() * 1000.);
            }
            if done {
                break rows;
            }
            anyhow::ensure!(start.elapsed().as_secs() < 60);
            self.pause(Duration::from_millis(1), cx).await;
        };
        self.frame(cx)?;
        let loaded = start.elapsed().as_secs_f64() * 1000.;
        anyhow::ensure!(first.is_some(), "No diff");
        if std::env::var_os("GATE_SHOTS").is_some() {
            for (dark, theme) in [(true, "dark"), (false, "light")] {
                self.window
                    .update(cx, |s, w, cx| s.set_theme(dark, w, cx))?;
                for mode in ["unified", "split", "comment"] {
                    view.update(cx, |v, cx| {
                        if mode == "comment" {
                            v.sample_comment(cx)
                        } else {
                            v.fixture_mode(mode, cx)
                        }
                    });
                    self.frame(cx)?;
                    self.shot(&format!("diff-{mode}-{theme}"), cx)?;
                }
                for mode in ["wrap", "hscroll"] {
                    view.update(cx, |v, cx| v.fixture_mode(mode, cx));
                    self.frame(cx)?;
                    self.shot(&format!("diff-{mode}-{theme}"), cx)?;
                }
                // Real pointer and key events, so hit testing and copy are compared too.
                for (mode, from, to) in [
                    ("unified", (470., 153.), (540., 189.)),
                    ("split", (767., 153.), (825., 189.)),
                ] {
                    view.update(cx, |v, cx| v.fixture_mode(mode, cx));
                    self.frame(cx)?;
                    self.pointer(from, Some(to), cx)?;
                    self.frame(cx)?;
                    self.shot(&format!("diff-select-{mode}-{theme}"), cx)?;
                    println!("copied {mode} {}", self.copied(&view, cx)?);
                }
            }
        } else {
            let mut samples = Frames::default();
            for i in 0..100 {
                view.update(cx, |v, cx| {
                    v.scroll
                        .scroll_to_item_strict(i * rows / 100, gpui::ScrollStrategy::Top);
                    cx.notify()
                });
                samples.measure(self, cx)?;
            }
            let stats = samples.stats();
            self.pause(Duration::from_millis(500), cx).await;
            let cpu = cpu_seconds()?;
            self.pause(Duration::from_secs(2), cx).await;
            let idle = (cpu_seconds()? - cpu) * 50.;
            let rss = std::process::Command::new("/bin/ps")
                .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                .output()?;
            // Live refresh: one file rewritten every 50 ms, each result drawn.
            let cpu = cpu_seconds()?;
            let live = Instant::now();
            for i in 0..60 {
                let text = std::fs::read_to_string("file0.rs")?;
                let (from, to) = if i % 2 == 0 {
                    ("25;", "26;")
                } else {
                    ("26;", "25;")
                };
                std::fs::write("file0.rs", text.replace(from, to))?;
                self.pause(Duration::from_millis(50), cx).await;
                self.frame(cx)?;
            }
            let live = (cpu_seconds()? - cpu) * 100. / live.elapsed().as_secs_f64();
            println!(
                "diff {} {loaded} {} {} {idle} {} {} {} {} {} {} {} {live}",
                first.unwrap_or_default(),
                stats[0],
                stats[1],
                String::from_utf8_lossy(&rss.stdout).trim(),
                stats[2],
                stats[3],
                stats[4],
                stats[5],
                stats[6],
                footprint_mib()?
            );
        }
        Ok(())
    }
}

impl Gate {
    /// Moves the pointer, or drags to `to` with the left button.
    fn pointer(
        &self,
        from: (f32, f32),
        to: Option<(f32, f32)>,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        let at = |(x, y): (f32, f32)| gpui::point(gpui::px(x), gpui::px(y));
        let moved = |position, pressed_button| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button,
                modifiers: Default::default(),
            })
        };
        AnyWindowHandle::from(self.window).update(cx, |_, window, cx| {
            window.dispatch_event(moved(at(from), None), cx);
            let Some(to) = to else { return };
            let button = MouseButton::Left;
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position: at(from),
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(moved(at(to), Some(button)), cx);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: at(to),
                    modifiers: Default::default(),
                    click_count: 1,
                }),
                cx,
            );
        })?;
        Ok(())
    }

    fn copied(&self, view: &Entity<Review>, cx: &mut AsyncApp) -> anyhow::Result<String> {
        let key = if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        };
        let key = gpui::Keystroke::parse(key)?;
        AnyWindowHandle::from(self.window).update(cx, |_, window, cx| {
            window.dispatch_keystroke(key, cx);
        })?;
        let text = cx.read_entity(view, |v, cx| v.doc_text(cx));
        let copied = text
            .split_once("[copied:")
            .and_then(|(_, t)| t.split_once(']'));
        Ok(copied.map_or_else(String::new, |(t, _)| t.replace('\n', "\\n")))
    }
}

/// Physical footprint, the figure macOS memory tools report.
pub(super) fn footprint_mib() -> anyhow::Result<f64> {
    // SAFETY: the struct is plain data, written only by the call below.
    let mut info: libc::rusage_info_v0 = unsafe { std::mem::zeroed() };
    let pid = i32::try_from(std::process::id())?;
    // SAFETY: info is writable and matches the requested flavor.
    let status =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, (&raw mut info).cast()) };
    anyhow::ensure!(status == 0, "proc_pid_rusage failed");
    Ok(info.ri_phys_footprint as f64 / f64::from(1 << 20))
}

#[derive(Default)]
pub(super) struct Frames(Vec<[f64; 4]>);

fn thread_ms() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is a writable timespec for the duration of the call.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(status, 0);
    ts.tv_sec as f64 * 1000. + ts.tv_nsec as f64 / 1e6
}

impl Frames {
    pub(super) fn measure(&mut self, gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
        // Drawing clears GPUI's dirty flag and requests presentation on the native callback.
        let (draw, cpu) =
            gpui::AppContext::update_window(cx, gate.window.into(), |_, window, cx| {
                let cpu = thread_ms();
                let start = Instant::now();
                window.draw(cx).clear(cx);
                (start.elapsed().as_secs_f64() * 1000., thread_ms() - cpu)
            })?;
        let present = gate.frame(cx)?;
        self.0.push([draw + present, draw, present, cpu]);
        Ok(())
    }

    pub(super) fn stats(&mut self) -> [f64; 7] {
        let mut result = [0.; 7];
        let index = (self.0.len() * 99).div_ceil(100) - 1;
        for (column, output) in [(0, 0), (2, 3), (3, 5), (1, 2)] {
            self.0.sort_by(|a, b| a[column].total_cmp(&b[column]));
            result[output] = self.0[index][column];
        }
        result[6] = self.0[index][3];
        for (column, output) in [(0, 1), (1, 4)] {
            result[output] = self
                .0
                .iter()
                .filter(|row| row[column] > 1000. / 120.)
                .count() as f64;
        }
        result
    }
}
