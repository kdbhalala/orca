//! Markdown preview measurements (`bench/markdown.py`) and screenshots.

use super::diff::Frames;
use super::*;
use orca_editor::markdown::MarkdownView;

/// One megabyte of the block kinds a long document mixes.
fn large_document() -> String {
    let mut text = String::new();
    let mut i = 0;
    while text.len() < 1_000_000 {
        i += 1;
        text.push_str(&format!(
            "## Section {i}\n\nA paragraph with **bold**, *italic*, `code` and a [link](other.md) that wraps across the reading column more than once to cost real layout work.\n\n- [x] done item\n- [ ] open item\n\n| Name | Value | Note |\n|---|---|---|\n| alpha | {i} | first |\n| beta | {i} | second |\n\n```rs\nfn section_{i}() -> usize {{\n    {i} * 2\n}}\n```\n\n"
        ));
    }
    text
}

impl Gate {
    pub(super) fn editor(&self, cx: &mut AsyncApp) -> Option<Entity<Editor>> {
        self.window
            .update(cx, |shell, _, cx| shell.tab_groups.read(cx).active_editor())
            .ok()
            .flatten()
    }

    pub(super) fn preview(&self, cx: &mut AsyncApp) -> Option<Entity<MarkdownView>> {
        let editor = self.editor(cx)?;
        cx.read_entity(&editor, |e, _| e.preview())
    }

    pub(super) async fn markdown(&self, shots: bool, cx: &mut AsyncApp) -> anyhow::Result<()> {
        if shots {
            return self.markdown_shots(cx).await;
        }
        let root = std::env::current_dir()?;
        let doc = root.join("large.md");
        std::fs::write(&doc, large_document())?;
        let png = root.join("large.png");
        image::RgbaImage::from_fn(4000, 3000, |x, y| {
            image::Rgba([(x / 16) as u8, (y / 12) as u8, ((x ^ y) & 255) as u8, 255])
        })
        .save(&png)?;
        self.pause(Duration::from_secs(1), cx).await;

        let before = memory()?;
        let start = Instant::now();
        let id = self.open(&doc, cx).await?;
        let view = loop {
            self.frame(cx)?;
            if let Some(view) = self.preview(cx)
                && cx.read_entity(&view, |v, _| !v.blocks().is_empty())
            {
                break view;
            }
            anyhow::ensure!(start.elapsed().as_secs() < 30, "No preview");
            self.pause(Duration::from_millis(1), cx).await;
        };
        self.frame(cx)?;
        let first = start.elapsed().as_secs_f64() * 1000.;
        let blocks = cx.read_entity(&view, |v, _| v.blocks().len());

        let mut samples = Frames::default();
        for i in 0..100 {
            view.update(cx, |v, cx| {
                v.scroll_to_block(i * blocks / 100);
                cx.notify()
            });
            samples.measure(self, cx)?;
        }
        let stats = samples.stats();
        self.pause(Duration::from_secs(1), cx).await;
        let with_doc = memory()?;
        hold("with_doc", self, cx).await;
        let cpu = cpu_seconds()?;
        self.pause(Duration::from_secs(12), cx).await;
        let idle = (cpu_seconds()? - cpu) / 12. * 100.;
        drop(view);
        self.close(id, cx).await?;
        let after_doc = memory()?;
        hold("after_doc", self, cx).await;

        let id = self.open(&png, cx).await?;
        self.wait_for_picture((4000, 3000), cx).await?;
        self.pause(Duration::from_secs(1), cx).await;
        let with_png = memory()?;
        self.close(id, cx).await?;
        let after_png = memory()?;
        for path in [&doc, &png, &doc, &png, &doc, &png] {
            let id = self.open(path, cx).await?;
            self.pause(Duration::from_millis(500), cx).await;
            self.close(id, cx).await?;
        }
        let after_cycles = memory()?;
        let memory = [
            before,
            with_doc,
            after_doc,
            with_png,
            after_png,
            after_cycles,
        ];
        let joined = |i: usize| memory.map(|m| m[i].to_string()).join(" ");
        println!(
            "markdown {first} {} {} {} {} {idle} {} {}",
            stats[2],
            stats[0],
            stats[3],
            stats[1],
            joined(0),
            joined(1)
        );
        Ok(())
    }

    async fn open(&self, path: &std::path::Path, cx: &mut AsyncApp) -> anyhow::Result<u64> {
        let path = path.to_owned();
        let id = self.window.update(cx, |shell, _, cx| {
            shell.tab_groups.update(cx, |tabs, cx| {
                tabs.gate_open_file(path, cx);
                tabs.layout
                    .groups
                    .get(&tabs.layout.focused_group_id)
                    .and_then(|g| g.active_tab_id)
            })
        })?;
        id.ok_or_else(|| anyhow::anyhow!("No tab"))
    }

    async fn close(&self, id: u64, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.window.update(cx, |shell, _, cx| {
            shell.tab_groups.update(cx, |tabs, cx| {
                let group = tabs.layout.focused_group_id;
                tabs.force_close_tab(group, id, cx)
            })
        })?;
        for _ in 0..5 {
            self.window.update(cx, |_, w, _| w.refresh())?;
            self.frame(cx)?;
            self.pause(Duration::from_millis(200), cx).await;
        }
        Ok(())
    }

    async fn wait_for_picture(&self, size: (u32, u32), cx: &mut AsyncApp) -> anyhow::Result<()> {
        let start = Instant::now();
        loop {
            self.frame(cx)?;
            if let Some(editor) = self.editor(cx)
                && cx.read_entity(&editor, |e, _| e.picture_size()) == Some(size)
            {
                return Ok(());
            }
            anyhow::ensure!(start.elapsed().as_secs() < 30, "Image did not load");
            self.pause(Duration::from_millis(1), cx).await;
        }
    }

    async fn markdown_shots(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let root = std::env::current_dir()?;
        image::RgbaImage::from_fn(480, 160, |x, y| {
            image::Rgba([(x / 2) as u8, 90, (y + 60) as u8, 255])
        })
        .save(root.join("chart.png"))?;
        image::RgbaImage::from_pixel(90, 20, image::Rgba([60, 140, 80, 255]))
            .save(root.join("badge.png"))?;
        std::fs::write(root.join("broken.png"), b"\x89PNG\r\n\x1a\nnot an image")?;
        std::fs::write(
            root.join("sample.md"),
            "---\ntitle: Release notes\n---\n\n# Release notes\n\nPreview with **bold**, *italic*, ~~struck~~, `inline code` and a [link](other.md).\n\n| Platform | Status | Note |\n|---|---|---|\n| macOS | ready | default |\n| Linux | ready | glibc 2.31 |\n| Windows | testing | WSL |\n\n- [x] Parser\n- [ ] Export\n  1. Nested item\n\nThen a loose list:\n\n- Loose item\n\n- Second loose item\n\n[![one](badge.png)](other.md)\n![two](badge.png)\n![three](badge.png)\n\n> [!WARNING]\n> Back up before you upgrade.\n>\n> The second paragraph of the same callout.\n\n> Outer quote\n>\n> > Nested quote\n>\n> Outer again\n\n> [!NOTE]\n> Note.\n\n> [!TIP]\n> Tip.\n\n> [!IMPORTANT]\n> Important.\n\n> [!CAUTION]\n> Caution.\n\n```rs\nfn main() {\n    println!(\"hello\");\n}\n```\n\n![Sample chart](chart.png)\n\n![A missing picture](broken.png)\n",
        )?;
        let id = self.open(&root.join("sample.md"), cx).await?;
        let start = Instant::now();
        loop {
            self.frame(cx)?;
            if let Some(view) = self.preview(cx)
                && cx.read_entity(&view, |v, _| !v.blocks().is_empty() && v.settled())
            {
                break;
            }
            anyhow::ensure!(start.elapsed().as_secs() < 30, "No preview");
            self.pause(Duration::from_millis(5), cx).await;
        }
        self.themed("markdown-top", cx).await?;
        if let Some(view) = self.preview(cx) {
            view.update(cx, |v, cx| {
                let at = v.blocks().iter().position(|b| b.text == "Loose item");
                v.scroll_to_block(at.unwrap_or(0));
                cx.notify()
            });
        }
        self.themed("markdown-quotes", cx).await?;
        if let Some(view) = self.preview(cx) {
            view.update(cx, |v, cx| {
                v.scroll_to_block(v.blocks().len() - 3);
                cx.notify()
            });
        }
        self.themed("markdown-bottom", cx).await?;
        self.close(id, cx).await?;
        let id = self.open(&root.join("chart.png"), cx).await?;
        self.wait_for_picture((480, 160), cx).await?;
        self.themed("image-tab", cx).await?;
        self.close(id, cx).await?;
        std::fs::write(
            root.join("shape.svg"),
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="160"><rect width="320" height="160" rx="16" fill="#4078c8"/><text x="160" y="90" font-size="32" text-anchor="middle" fill="white">SVG text</text></svg>"##,
        )?;
        let id = self.open(&root.join("shape.svg"), cx).await?;
        self.wait_for_picture((320, 160), cx).await?;
        self.themed("svg-preview", cx).await?;
        self.close(id, cx).await?;
        self.open(&root.join("broken.png"), cx).await?;
        self.pause(Duration::from_millis(300), cx).await;
        self.themed("image-broken", cx).await
    }

    async fn themed(&self, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for (dark, theme) in [(true, "dark"), (false, "light")] {
            self.window
                .update(cx, |shell, w, cx| shell.set_theme(dark, w, cx))?;
            for _ in 0..3 {
                self.frame(cx)?;
                self.pause(Duration::from_millis(100), cx).await;
            }
            self.shot(&format!("{name}-{theme}"), cx)?;
        }
        Ok(())
    }
}

/// Resident size and physical footprint of this process, in MiB.
fn memory() -> anyhow::Result<[f64; 2]> {
    let pid = std::process::id().to_string();
    let run = |tool: &str, args: &[&str]| -> anyhow::Result<String> {
        let out = std::process::Command::new(tool).args(args).output()?;
        Ok(String::from_utf8(out.stdout)?)
    };
    let rss: f64 = run("/bin/ps", &["-o", "rss=", "-p", &pid])?
        .trim()
        .parse()?;
    let report = run("/usr/bin/footprint", &["-f", "bytes", "-p", &pid])?;
    let bytes: f64 = report
        .split_once("Footprint: ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .ok_or_else(|| anyhow::anyhow!("No footprint"))?
        .parse()?;
    Ok([rss / 1024., bytes / 1024. / 1024.])
}

async fn hold(stage: &str, gate: &Gate, cx: &mut AsyncApp) {
    if let Ok(seconds) = std::env::var("GATE_HOLD") {
        eprintln!("HOLD {stage} {}", std::process::id());
        let seconds = seconds.parse().unwrap_or(0);
        gate.pause(Duration::from_secs(seconds), cx).await;
    }
}
