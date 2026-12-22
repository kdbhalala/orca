use super::*;
pub use orca_git::source_control::conflict::{Choice, blocks};

pub(super) struct Review {
    width: Option<usize>,
    index: usize,
    count: usize,
}

impl Editor {
    pub fn review_conflicts(&mut self, width: Option<usize>, cx: &mut Context<Self>) {
        self.review = Some(Review {
            width,
            index: 0,
            count: 0,
        });
        self.rendered = false;
        self.refresh_blocks();
        cx.notify()
    }
    pub fn file_path(&self) -> Option<&Path> {
        self.storage.path()
    }
    pub fn save_for_stage(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy || self.conflict.is_some() {
            return false;
        }
        self.save(false, cx);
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
        let parsed = blocks(text.as_bytes(), review.width);
        review.count = parsed.len();
        review.index = review.index.min(review.count.saturating_sub(1));
        if let Some(block) = parsed.get(review.index) {
            let pos = buffer.text().byte_to_char(block.range.start);
            self.reveal = Some((pos, true));
        }
    }
    fn navigate_conflict(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(review) = &mut self.review else {
            return;
        };
        if review.count == 0 {
            return;
        }
        review.index = (review.index + if next { 1 } else { review.count - 1 }) % review.count;
        self.refresh_blocks();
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
        self.edited(cx)
    }
    pub(super) fn conflict_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let review = self.review.as_ref()?;
        if review.count == 0 {
            return None;
        }
        let mut bar = div().flex().items_center().gap(px(6.)).child(format!(
            "Conflict {} of {}",
            review.index + 1,
            review.count
        ));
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
        Some(bar)
    }
}
