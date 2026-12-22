//! Switching between source and the rendered Markdown or SVG.

use super::*;
use crate::markdown::Open;

impl EventEmitter<Open> for Editor {}

impl Editor {
    pub(super) fn add_preview(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.ext.as_str(), "md" | "markdown" | "mdx") {
            return;
        }
        let Some(folder) = self.storage.path().and_then(Path::parent) else {
            return;
        };
        let root = self.storage.root().unwrap_or(folder).to_owned();
        let files: Arc<dyn Resources> = self.storage.clone();
        let view = cx.new(|cx| MarkdownView::new(files, root, cx));
        cx.subscribe(&view, |_, _, event, cx| {
            cx.emit(match event {
                Open::File(path, anchor) => Open::File(path.clone(), anchor.clone()),
                Open::Outside(path) => Open::Outside(path.clone()),
            })
        })
        .detach();
        self.preview = Some(view);
    }

    /// The preview always shows the buffer, saved or not.
    pub(super) fn update_preview(&mut self, cx: &mut Context<Self>) {
        if let (Some(view), Some(b), Some(folder)) = (
            &self.preview,
            &self.buffer,
            self.storage.path().and_then(Path::parent),
        ) {
            let (text, folder) = (b.text().clone(), folder.to_owned());
            view.update(cx, |view, cx| view.set_source(text, folder, cx));
        }
    }

    pub fn set_rendered(&mut self, rendered: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.rendered = rendered;
        match &self.preview {
            Some(view) if rendered => view.update(cx, |view, cx| view.focus(w, cx)),
            _ => w.focus(&self.focus, cx),
        }
        if rendered && picture::supported(&self.ext) {
            self.load_picture(cx);
        }
        cx.notify();
    }

    /// Shows the preview scrolled to a heading.
    pub fn reveal_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if let Some(view) = &self.preview {
            self.rendered = true;
            view.update(cx, |view, cx| view.reveal_anchor(anchor, cx));
            cx.notify();
        }
    }

    pub fn preview(&self) -> Option<Entity<MarkdownView>> {
        self.preview.clone().filter(|_| self.rendered)
    }

    pub(super) fn picture_only(&self) -> bool {
        self.ext != "svg" && picture::supported(&self.ext)
    }
}
