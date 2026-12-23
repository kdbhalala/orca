use super::*;
pub use orca_git::source_control::conflict::Choice;
use orca_git::source_control::conflict::{Part, blocks, scan};
use std::rc::Rc;

/// Opens another conflicted file of the same review.
pub type OpenConflict = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub struct ConflictFiles {
    /// Repository-relative path and conflict kind of every unresolved file.
    pub files: Vec<(String, &'static str)>,
    pub current: String,
    pub open: OpenConflict,
}

pub(super) struct Review {
    width: Option<usize>,
    index: usize,
    count: usize,
    /// Blocks with markers but no unambiguous split.
    manual: usize,
    /// Document byte of each highlighted line, in order.
    lines: Vec<(usize, Part)>,
    list: ConflictFiles,
}

impl Editor {
    pub fn review_conflicts(
        &mut self,
        width: Option<usize>,
        list: ConflictFiles,
        cx: &mut Context<Self>,
    ) {
        self.review = Some(Review {
            width,
            index: 0,
            count: 0,
            manual: 0,
            lines: Vec::new(),
            list,
        });
        self.rendered = false;
        self.refresh_blocks();
        self.reveal_block();
        cx.notify()
    }
    /// Drops resolved paths from the review; no paths means the whole operation ended.
    pub fn conflicts_resolved(&mut self, paths: &[String], cx: &mut Context<Self>) {
        if paths.is_empty() {
            self.review = None;
        } else if let Some(review) = &mut self.review {
            review.list.files.retain(|(p, _)| !paths.contains(p));
        }
        cx.notify()
    }
    pub fn file_path(&self) -> Option<&Path> {
        self.storage.path()
    }
    pub fn save_for_stage(&mut self, cx: &mut Context<Self>) -> bool {
        if self.conflict.is_some() {
            return false;
        }
        // A save already in flight is waited for, not refused.
        if !self.busy {
            self.save(false, cx);
        }
        self.busy
    }
    pub fn saving(&self) -> bool {
        self.busy
    }
    pub(super) fn refresh_blocks(&mut self) {
        let (Some(review), Some(buffer)) = (&mut self.review, &self.buffer) else {
            return;
        };
        let text = buffer.text().to_string();
        let (parsed, manual) = scan(text.as_bytes(), review.width);
        review.count = parsed.len();
        review.manual = manual;
        review.index = review.index.min(review.count.saturating_sub(1));
        review.lines.clear();
        for block in &parsed {
            let mut at = block.range.start;
            for line in text[block.range.clone()].split_inclusive('\n') {
                review.lines.push((at, block.part(at)));
                at += line.len();
            }
        }
    }
    /// Scrolls to the current block. Typing must not, or each key would jump back to it.
    pub(super) fn reveal_block(&mut self) {
        let (Some(review), Some(buffer)) = (&self.review, &self.buffer) else {
            return;
        };
        let text = buffer.text().to_string();
        if let Some(block) = blocks(text.as_bytes(), review.width).get(review.index) {
            let pos = buffer.text().byte_to_char(block.range.start);
            self.reveal = Some((pos, true));
        }
    }
    /// The highlight of the line starting at document byte `at`.
    pub(super) fn conflict_color(&self, at: usize, theme: &OrcaTheme) -> Option<Hsla> {
        let lines = &self.review.as_ref()?.lines;
        let i = lines.binary_search_by_key(&at, |(start, _)| *start).ok()?;
        // Same tints as `.orca-conflict-*-line` in the desktop app.
        Some(match lines[i].1 {
            Part::Marker => theme.destructive().opacity(0.12),
            Part::Current => theme.git_modified().opacity(0.12),
            Part::Base => theme.muted_foreground().opacity(0.07),
            Part::Incoming => theme.git_renamed().opacity(0.11),
        })
    }
    fn navigate_conflict(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(review) = &mut self.review else {
            return;
        };
        if review.count == 0 {
            return;
        }
        review.index = (review.index + if next { 1 } else { review.count - 1 }) % review.count;
        self.reveal_block();
        cx.notify()
    }
    pub fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let (Some(review), Some(buffer)) = (&self.review, &mut self.buffer) else {
            return;
        };
        let text = buffer.text().to_string();
        let parsed = blocks(text.as_bytes(), review.width);
        let Some(block) = parsed.get(review.index) else {
            return;
        };
        let start = buffer.text().byte_to_char(block.range.start);
        let end = buffer.text().byte_to_char(block.range.end);
        let Ok(replacement) = String::from_utf8(block.replacement(choice)) else {
            return;
        };
        buffer.select_one(start..start);
        buffer.apply(&[(start..end, replacement)], false);
        self.edited(cx);
        self.reveal_block()
    }
    pub(super) fn conflict_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let review = self.review.as_ref()?;
        let theme = OrcaTheme::from_app(cx);
        let list = &review.list;
        let kind = list
            .files
            .iter()
            .find(|(path, _)| *path == list.current)
            .map(|(_, kind)| *kind);
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .child(match kind {
                Some(kind) => format!("Unresolved conflict · {kind}"),
                None => "Conflict resolved locally".to_owned(),
            });
        if review.count > 0 {
            bar = bar.child(format!("Conflict {} of {}", review.index + 1, review.count));
            for (label, next) in [("Previous conflict", false), ("Next conflict", true)] {
                bar = bar.child(
                    self.button(label, cx)
                        .on_click(cx.listener(move |v, _, _, cx| v.navigate_conflict(next, cx))),
                )
            }
            for (label, choice) in [
                ("Current", Choice::Current),
                ("Incoming", Choice::Incoming),
                ("Both", Choice::Both),
            ] {
                bar = bar.child(
                    self.button(label, cx)
                        .on_click(cx.listener(move |v, _, _, cx| v.choose(choice, cx))),
                )
            }
        }
        if review.manual > 0 {
            bar = bar.child(match review.manual {
                1 => "1 block has ambiguous markers. Edit it by hand.".to_owned(),
                n => format!("{n} blocks have ambiguous markers. Edit them by hand."),
            });
        }
        let mut files = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .child(match list.files.len() {
                1 => "1 unresolved file".to_owned(),
                n => format!("{n} unresolved files"),
            });
        for (i, (path, _)) in list.files.iter().enumerate() {
            let (open, target) = (list.open.clone(), path.clone());
            files = files.child(
                div()
                    .id(("conflict-file", i))
                    .cursor_pointer()
                    .px(px(6.))
                    .rounded(px(theme.radii().sm))
                    .when(*path == list.current, |el| {
                        el.bg(theme.worktree_sidebar_accent())
                    })
                    .child(path.clone())
                    .on_click(move |_, w, cx| open(target.clone(), w, cx)),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(bar)
                .when(!list.files.is_empty(), |d| d.child(files)),
        )
    }
}
