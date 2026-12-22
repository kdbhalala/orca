use super::*;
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
            }
        } else {
            let mut frames = vec![];
            let mut draws = vec![];
            let mut presents = vec![];
            for i in 0..100 {
                view.update(cx, |v, cx| {
                    v.scroll
                        .scroll_to_item_strict(i * rows / 100, gpui::ScrollStrategy::Top);
                    cx.notify()
                });
                // A clean window with needs_present set takes GPUI's present-only callback.
                let draw =
                    gpui::AppContext::update_window(cx, self.window.into(), |_, window, cx| {
                        let start = Instant::now();
                        window.draw(cx).clear(cx);
                        start.elapsed().as_secs_f64() * 1000.
                    })?;
                let present = self.frame(cx)?;
                draws.push(draw);
                presents.push(present);
                frames.push(draw + present);
            }
            draws.sort_by(f64::total_cmp);
            presents.sort_by(f64::total_cmp);
            frames.sort_by(f64::total_cmp);
            self.pause(Duration::from_millis(500), cx).await;
            let cpu = cpu_seconds()?;
            self.pause(Duration::from_secs(2), cx).await;
            let idle = (cpu_seconds()? - cpu) * 50.;
            let rss = std::process::Command::new("/bin/ps")
                .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                .output()?;
            println!(
                "diff {} {loaded} {} {} {idle} {} {} {} {}",
                first.unwrap_or_default(),
                frames[98],
                frames.iter().filter(|f| **f > 8.333).count(),
                String::from_utf8_lossy(&rss.stdout).trim(),
                draws[98],
                presents[98],
                draws.iter().filter(|d| **d > 8.333).count()
            );
        }
        Ok(())
    }
}
