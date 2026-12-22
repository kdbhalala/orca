//! Open a Markdown file, preview it, follow links, edit it, copy, then view an image.

use super::{Gate, WAIT_TIMEOUT, repo_env};
use gpui::{AppContext as _, AsyncApp, Entity, Keystroke, point, px};
use orca_editor::markdown::MarkdownView;

/// From the preview's left edge to the middle of the Save button above it.
const SAVE_X: f32 = 147.;

fn command(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

impl Gate {
    /// The preview once it holds a block starting with `text`.
    async fn preview_with(
        &self,
        text: &str,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<Entity<MarkdownView>> {
        let mut found = None;
        self.wait_for(
            &format!("preview showing '{text}'"),
            |cx| {
                found = self.preview(cx).filter(|view| {
                    cx.read_entity(view, |v, _| {
                        v.settled() && v.blocks().iter().any(|b| b.text.starts_with(text))
                    })
                });
                found.is_some()
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        found.ok_or_else(|| anyhow::anyhow!("No preview"))
    }

    /// Clicks the start of the block whose text starts with `text`, where a link is.
    fn click_block(
        &self,
        view: &Entity<MarkdownView>,
        text: &str,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.frame(cx)?;
        let bounds = cx
            .read_entity(view, |v, _| {
                let at = v.blocks().iter().position(|b| b.text.starts_with(text))?;
                v.block_bounds(at)
            })
            .ok_or_else(|| anyhow::anyhow!("Block '{text}' is not on screen"))?;
        // Blocks are a centered column of at most 780 px with 24 px of padding.
        let width = (bounds.size.width - px(48.)).min(px(780.));
        let left = bounds.origin.x + (bounds.size.width - width) / 2.;
        self.click_at(point(left + px(6.), bounds.origin.y + px(8.)), cx)?;
        self.frame(cx)?;
        Ok(())
    }
}

fn top(view: &Entity<MarkdownView>, cx: &mut AsyncApp) -> usize {
    cx.read_entity(view, |v, _| v.scroll_top())
}

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    let name = "golden-markdown";
    gate.create_worktree_via_ui(&repo, "main", name, cx).await?;
    let folder = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join(name);
    gate.click("rsb-tab-Files", cx).await?;
    gate.click("exp-guide.md", cx).await?;
    let view = gate.preview_with("Guide", cx).await?;

    gate.click_block(&view, "Jump to the end", cx)?;
    let end = top(&view, cx);
    anyhow::ensure!(end > 3, "The heading link did not scroll: top {end}");
    let toggle = command("cmd-shift-v", "ctrl-shift-v");
    gate.press_spec(toggle, cx)?;
    gate.frame(cx)?;
    anyhow::ensure!(gate.preview(cx).is_none(), "The source did not show");
    gate.press_spec(toggle, cx)?;
    gate.frame(cx)?;
    anyhow::ensure!(gate.preview(cx).is_some(), "The preview did not return");
    anyhow::ensure!(top(&view, cx) == end, "Toggling lost the scroll position");

    gate.press_spec("home", cx)?;
    gate.frame(cx)?;
    anyhow::ensure!(top(&view, cx) == 0, "Home did not scroll to the top");
    gate.press_spec("pagedown", cx)?;
    gate.frame(cx)?;
    anyhow::ensure!(top(&view, cx) > 0, "Page Down did not scroll");
    gate.press_spec("home", cx)?;
    gate.click_block(&view, "Other page", cx)?;
    let other = gate.preview_with("Other", cx).await?;

    // Unsaved source text shows in the preview.
    gate.click_block(&other, "Second page.", cx)?;
    gate.press_spec(toggle, cx)?;
    gate.frame(cx)?;
    gate.press_spec(command("cmd-down", "ctrl-end"), cx)?;
    gate.type_text("\nUnsaved words", cx).await?;
    gate.press_spec(toggle, cx)?;
    gate.preview_with("Unsaved words", cx).await?;
    anyhow::ensure!(
        !std::fs::read_to_string(folder.join("other.md"))?.contains("Unsaved"),
        "The preview saved the file"
    );

    // The system clipboard is never written; the text Copy would take is checked.
    gate.press_spec(command("cmd-a", "ctrl-a"), cx)?;
    let copied = cx.read_entity(&other, |v, _| v.selection_text());
    anyhow::ensure!(
        copied == "Other\n\nSecond page.\n\nUnsaved words",
        "Copy would take {copied:?}"
    );
    gate.press_spec(command("cmd-f", "ctrl-f"), cx)?;
    gate.frame(cx)?;
    gate.type_text("page", cx).await?;
    gate.frame(cx)?;
    let count = cx.read_entity(&other, |v, _| v.match_count());
    anyhow::ensure!(count == (1, 1), "Find in preview found {count:?}");
    gate.press(Keystroke::parse("escape")?, cx)?;

    // Save keeps the keyboard in the preview. The file changing proves the click hit it.
    gate.frame(cx)?;
    let first = cx
        .read_entity(&other, |v, _| v.block_bounds(0))
        .ok_or_else(|| anyhow::anyhow!("No first block"))?;
    gate.click_at(first.origin + point(px(SAVE_X), px(-16.)), cx)?;
    gate.wait_for(
        "preview save",
        |_| std::fs::read_to_string(folder.join("other.md")).is_ok_and(|t| t.contains("Unsaved")),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.press_spec(command("cmd-f", "ctrl-f"), cx)?;
    gate.frame(cx)?;
    // Reopening searches the last query again.
    let count = cx.read_entity(&other, |v, _| v.match_count());
    anyhow::ensure!(count == (1, 1), "Cmd+F after Save found {count:?}");
    gate.press(Keystroke::parse("escape")?, cx)?;

    gate.click("exp-pic.png", cx).await?;
    gate.wait_for(
        "image tab",
        |cx| {
            gate.editor(cx)
                .is_some_and(|e| cx.read_entity(&e, |e, _| e.picture_size()) == Some((64, 48)))
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.shot("markdown-image-tab", cx)?;
    let weak = gate
        .editor(cx)
        .map(|e| e.downgrade())
        .ok_or_else(|| anyhow::anyhow!("No image editor"))?;
    gate.click("pill-close-pic.png", cx).await?;
    gate.wait_for(
        "closed image editor released",
        |_| weak.upgrade().is_none(),
        WAIT_TIMEOUT,
        cx,
    )
    .await
}
