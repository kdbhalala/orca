//! What the chat journeys read, and the clipboard they paste from.

use super::view::{ChatView, MODES};
use gpui::{App, ClipboardItem, Image, ImageFormat};
use std::sync::Mutex;

/// A journey's image. A gate build never reads the system clipboard in a chat.
pub static TEST_CLIPBOARD: Mutex<Option<Vec<u8>>> = Mutex::new(None);

pub(super) fn clipboard() -> Option<ClipboardItem> {
    let bytes = TEST_CLIPBOARD.lock().ok()?.take()?;
    Some(ClipboardItem::new_image(&Image::from_bytes(
        ImageFormat::Png,
        bytes,
    )))
}

impl ChatView {
    pub fn gate_mode(&self) -> &str {
        MODES[self.mode].0
    }

    pub fn gate_error(&self) -> Option<&str> {
        self.error.as_ref().map(|e| e.code.as_str())
    }

    pub fn gate_images(&self) -> usize {
        self.images.len()
    }

    /// The first visible row and where it starts, from the top of the list.
    pub fn gate_top_row(&self) -> Option<(String, f32)> {
        let top = self.list.logical_scroll_top();
        let row = self.rows.get(top.item_ix)?;
        Some((row.key.clone(), -f32::from(top.offset_in_item)))
    }

    /// Where the row of `key` starts now, from the top of the list.
    pub fn gate_row_y(&self, key: &str) -> Option<f32> {
        let at = self.rows.iter().position(|r| r.key == key)?;
        let bounds = self.list.bounds_for_item(at)?;
        Some(f32::from(bounds.top() - self.list.viewport_bounds().top()))
    }

    /// Whether the input of an open ask is scrolled to its end.
    pub fn gate_input_at_end(&self, cx: &App) -> bool {
        self.transcript.items().iter().any(|item| {
            self.docs
                .get(&format!("{}/input", item.id))
                .is_some_and(|d| d.read(cx).at_end())
                && self.asks.of(&item.id).is_some()
        })
    }
}
