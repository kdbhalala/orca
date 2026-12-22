//! Shared GPUI text field entity supporting caret, selection, grapheme/word/line
//! movement, undo/redo, IME composition, horizontal/vertical scroll, password mode,
//! disabled state, and multi-line wrapping.

mod element;
mod input;

use std::cell::RefCell;
use std::fmt;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Bounds, Context, ElementInputHandler, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    Styled as _, Window, div, px,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::buffer::{
    Buffer, BufferState, MAX_MULTILINE_PASTE_BYTES, MAX_SINGLE_LINE_PASTE_BYTES, sanitize_input,
};
use crate::icons::{LucideIcon, icon};
use crate::primitives::InputDensity;
use crate::theme::OrcaTheme;

use element::{FieldLayout, TextFieldElement};

/// Default visible row cap for multi-line fields before scrolling.
pub const DEFAULT_MAX_LINES: usize = 6;
/// Line height multiplier relative to font size.
const LINE_HEIGHT_RATIO: f32 = 1.4;
/// Bullet character rendered in password mode.
const PASSWORD_DOT: char = '\u{2022}';
/// Typing pause that starts a new undo group.
pub(crate) const UNDO_GROUP_PAUSE: Duration = Duration::from_millis(800);

/// Events emitted by [`TextField`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextFieldEvent {
    Changed(String),
    Focused,
    Submit,
    Cancel,
}

impl EventEmitter<TextFieldEvent> for TextField {}

/// Interactive single-line or multi-line text field entity.
pub struct TextField {
    buffer: Buffer,
    anchor: Option<usize>,
    /// Active IME marked range in UTF-16 code units of `buffer`.
    marked: Option<Range<usize>>,
    /// Pre-composition snapshot + original UTF-16 range so a whole IME composition undoes in one step.
    preedit_before: Option<(BufferState, Range<usize>)>,
    placeholder: gpui::SharedString,
    focus_handle: FocusHandle,
    multiline: bool,
    max_lines: usize,
    disabled: bool,
    invalid: bool,
    password: bool,
    code: bool,
    borderless: bool,
    density: InputDensity,
    leading_icon: Option<LucideIcon>,
    scroll_x: Pixels,
    scroll_y: Pixels,
    scroll_to_caret: bool,
    selecting: bool,
    preferred_x: Option<Pixels>,
    cached_wrapped_rows: Option<usize>,
    last_edit_at: Option<Instant>,
    last_layout: Rc<RefCell<Option<FieldLayout>>>,
}

impl fmt::Debug for TextField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextField")
            .field("multiline", &self.multiline)
            .field("disabled", &self.disabled)
            .field("invalid", &self.invalid)
            .field("password", &self.password)
            .field(
                "text",
                if self.password {
                    &"<redacted>"
                } else {
                    &"<hidden>"
                },
            )
            .finish()
    }
}

impl Drop for TextField {
    fn drop(&mut self) {
        if self.password {
            self.buffer.clear();
            self.preedit_before = None;
            self.marked = None;
        }
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextField {
    #[must_use]
    pub fn new(placeholder: impl Into<gpui::SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            buffer: Buffer::new(""),
            anchor: None,
            marked: None,
            preedit_before: None,
            placeholder: placeholder.into(),
            focus_handle: cx.focus_handle(),
            multiline: false,
            max_lines: DEFAULT_MAX_LINES,
            disabled: false,
            invalid: false,
            password: false,
            code: false,
            borderless: false,
            density: InputDensity::Default,
            leading_icon: None,
            scroll_x: px(0.0),
            scroll_y: px(0.0),
            scroll_to_caret: false,
            selecting: false,
            preferred_x: None,
            cached_wrapped_rows: None,
            last_edit_at: None,
            last_layout: Rc::new(RefCell::new(None)),
        }
    }

    #[must_use]
    pub fn with_value(mut self, value: impl AsRef<str>) -> Self {
        self.buffer.reset_text(&self.clean(value.as_ref()));
        self
    }

    #[must_use]
    pub fn multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    #[must_use]
    pub fn max_lines(mut self, max_lines: usize) -> Self {
        self.max_lines = max_lines.max(1);
        self
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    #[must_use]
    pub fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }

    #[must_use]
    pub fn code(mut self, code: bool) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn borderless(mut self, borderless: bool) -> Self {
        self.borderless = borderless;
        self
    }

    #[must_use]
    pub fn density(mut self, density: InputDensity) -> Self {
        self.density = density;
        self
    }

    #[must_use]
    pub fn leading_icon(mut self, icon_kind: LucideIcon) -> Self {
        self.leading_icon = Some(icon_kind);
        self
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<gpui::SharedString>) {
        self.placeholder = placeholder.into();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }

    pub fn set_invalid(&mut self, invalid: bool, cx: &mut Context<Self>) {
        if self.invalid != invalid {
            self.invalid = invalid;
            cx.notify();
        }
    }

    pub fn set_password(&mut self, password: bool, cx: &mut Context<Self>) {
        if self.password != password {
            if self.password {
                self.buffer.clear();
                self.preedit_before = None;
                self.marked = None;
            }
            self.password = password;
            cx.notify();
        }
    }

    #[must_use]
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn focus(&self, window: &mut Window, cx: &mut gpui::App) {
        if !self.disabled {
            self.focus_handle.focus(window, cx);
        }
    }

    #[must_use]
    pub fn value(&self) -> String {
        self.buffer.text().to_string()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.text().len_chars() == 0
    }

    #[must_use]
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    #[must_use]
    pub fn is_password(&self) -> bool {
        self.password
    }

    #[must_use]
    pub fn selection_chars(&self) -> Range<usize> {
        self.buffer.state.selections[0].clone()
    }

    #[must_use]
    pub fn marked_range_utf16(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn set_value(&mut self, value: &str, cx: &mut Context<Self>) {
        let cleaned = self.clean(value);
        if self.password {
            self.buffer.clear();
        }
        self.buffer.reset_text(&cleaned);
        self.anchor = None;
        self.marked = None;
        self.preedit_before = None;
        self.preferred_x = None;
        self.last_edit_at = None;
        self.cached_wrapped_rows = None;
        self.scroll_to_caret = true;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.password {
            self.buffer.clear();
        } else {
            self.buffer.reset_text("");
        }
        self.anchor = None;
        self.marked = None;
        self.preedit_before = None;
        self.preferred_x = None;
        self.last_edit_at = None;
        self.cached_wrapped_rows = None;
        self.scroll_x = px(0.0);
        self.scroll_y = px(0.0);
        cx.emit(TextFieldEvent::Changed(String::new()));
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let len = self.buffer.text().len_chars();
        self.anchor = Some(0);
        self.buffer.select_one(0..len);
        self.scroll_to_caret = true;
        cx.notify();
    }

    pub fn set_selection_chars(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let len = self.buffer.text().len_chars();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        self.anchor = (start != end).then_some(start);
        self.buffer.select_one(start..end);
        self.scroll_to_caret = true;
        cx.notify();
    }

    /// Returns the currently selected text, or `None` in password mode (copy/cut disabled).
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        if self.password {
            return None;
        }
        let range = &self.buffer.state.selections[0];
        if range.is_empty() {
            return None;
        }
        Some(self.buffer.text().slice(range.clone()).to_string())
    }

    /// Inserts text directly (without touching the OS clipboard) as a single undo step if pasting.
    pub fn insert_text(&mut self, text: &str, group: bool, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let cleaned = self.clean(text);
        if self.marked.take().is_some() {
            self.preedit_before = None;
        }
        if cleaned.is_empty() && self.buffer.state.selections[0].is_empty() {
            return;
        }
        self.buffer.insert(&cleaned, group);
        self.anchor = None;
        self.scroll_to_caret = true;
        cx.emit(TextFieldEvent::Changed(self.value()));
        cx.notify();
    }

    /// Pastes text directly with sanitization, size limits, and an isolated undo entry.
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.buffer.break_undo_group();
        self.insert_text(text, false, cx);
        self.buffer.break_undo_group();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if self.buffer.undo() {
            self.anchor = None;
            self.marked = None;
            self.preedit_before = None;
            self.scroll_to_caret = true;
            cx.emit(TextFieldEvent::Changed(self.value()));
            cx.notify();
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if self.buffer.redo() {
            self.anchor = None;
            self.marked = None;
            self.preedit_before = None;
            self.scroll_to_caret = true;
            cx.emit(TextFieldEvent::Changed(self.value()));
            cx.notify();
        }
    }

    /// Cuts the selection, returning the cut text (or `None` in password mode, leaving text intact).
    pub fn cut_selection(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if self.disabled || self.password {
            return None;
        }
        let text = self.selected_text()?;
        self.buffer.break_undo_group();
        self.buffer.insert("", false);
        self.anchor = None;
        self.scroll_to_caret = true;
        cx.emit(TextFieldEvent::Changed(self.value()));
        cx.notify();
        Some(text)
    }

    pub(crate) fn clean(&self, text: &str) -> String {
        let max_bytes = if self.multiline {
            MAX_MULTILINE_PASTE_BYTES
        } else {
            MAX_SINGLE_LINE_PASTE_BYTES
        };
        sanitize_input(text, self.multiline, max_bytes)
    }

    fn caret_char(&self) -> usize {
        let range = &self.buffer.state.selections[0];
        if let Some(anchor) = self.anchor {
            if anchor == range.start {
                range.end
            } else {
                range.start
            }
        } else {
            range.end
        }
    }

    /// Builds the display string and maps real char indices to display byte offsets.
    pub(crate) fn display_text(&self) -> String {
        let raw = self.buffer.text().to_string();
        if !self.password {
            return raw;
        }
        let count = raw.graphemes(true).count();
        let mut out = String::with_capacity(count * PASSWORD_DOT.len_utf8());
        for _ in 0..count {
            out.push(PASSWORD_DOT);
        }
        out
    }

    /// Maps a char index in `self.buffer` to a byte offset in `display_text()`.
    pub(crate) fn display_byte_for_char(&self, char_idx: usize) -> usize {
        let rope = self.buffer.text();
        let clamped = char_idx.min(rope.len_chars());
        if !self.password {
            return rope.char_to_byte(clamped);
        }
        let prefix = rope.slice(0..clamped).to_string();
        prefix.graphemes(true).count() * PASSWORD_DOT.len_utf8()
    }

    /// Maps a byte offset in `display_text()` back to a char index in `self.buffer`.
    pub(crate) fn char_for_display_byte(&self, byte_idx: usize) -> usize {
        let rope = self.buffer.text();
        if !self.password {
            let clamped = byte_idx.min(rope.len_bytes());
            let mut safe = clamped;
            while safe > 0 && rope.try_byte_to_char(safe).is_err() {
                safe -= 1;
            }
            return rope.byte_to_char(safe);
        }
        let dot_len = PASSWORD_DOT.len_utf8();
        let target_grapheme = (byte_idx + dot_len / 2) / dot_len;
        let raw = rope.to_string();
        raw.graphemes(true)
            .take(target_grapheme)
            .map(|g| g.chars().count())
            .sum()
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let (min_height, pad_x, font_px) = match self.density {
            InputDensity::Default => (34.0, 10.0, theme.styleguide.body_font_px),
            InputDensity::Compact => (28.0, 8.0, theme.styleguide.subtext_font_px),
        };
        let font_size = px(if self.code {
            theme.fonts().chat_code.px
        } else {
            font_px
        });
        let line_height = px(f32::from(font_size) * LINE_HEIGHT_RATIO);
        let pad_y = px(if self.multiline { 6.0 } else { 0.0 });
        let focused = !self.disabled && self.focus_handle.is_focused(window);
        let border_color = if self.invalid {
            theme.destructive()
        } else if focused {
            theme.ring()
        } else {
            theme.input_border()
        };
        let font = window.text_style().font();
        let entity = cx.entity();
        let focus = self.focus_handle.clone();
        let is_empty = self.is_empty();
        let display = if is_empty {
            self.placeholder.to_string()
        } else {
            self.display_text()
        };
        let sel = self.buffer.state.selections[0].clone();
        let sel_bytes = self.display_byte_for_char(sel.start)..self.display_byte_for_char(sel.end);
        let caret_byte = self.display_byte_for_char(self.caret_char());
        let marked_bytes = self.marked.as_ref().map(|r| {
            let rope = self.buffer.text();
            let len = rope.len_utf16_cu();
            let s = rope.utf16_cu_to_char(r.start.min(len));
            let e = rope.utf16_cu_to_char(r.end.min(len));
            self.display_byte_for_char(s)..self.display_byte_for_char(e)
        });
        let scroll_x = self.scroll_x;
        let scroll_y = self.scroll_y;
        let take_scroll = self.scroll_to_caret;
        self.scroll_to_caret = false;

        let element = TextFieldElement {
            entity: entity.clone(),
            focus: focus.clone(),
            text: display.into(),
            placeholder: is_empty,
            font,
            font_size,
            line_height,
            text_color: if is_empty {
                theme.muted_foreground()
            } else {
                theme.foreground()
            },
            selection_color: theme.selection_bg(),
            caret_color: theme.foreground(),
            focused,
            disabled: self.disabled,
            multiline: self.multiline,
            max_lines: self.max_lines,
            cached_wrapped_rows: self.cached_wrapped_rows,
            selecting: self.selecting,
            selection: sel_bytes,
            caret: caret_byte,
            marked: marked_bytes,
            scroll_x,
            scroll_y,
            scroll_to_caret: take_scroll,
            layout_slot: Rc::clone(&self.last_layout),
        };

        let mut root = div()
            .flex()
            .w_full()
            .min_w_0()
            .gap(px(if self.borderless { 4.0 } else { 8.0 }))
            .px(px(if self.borderless { 0.0 } else { pad_x }))
            .py(if self.borderless { px(0.0) } else { pad_y })
            .when(!self.borderless, |el| {
                el.rounded(px(theme.radii().md))
                    .border_1()
                    .border_color(border_color)
                    .bg(theme.input_surface())
            })
            .cursor_text()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_scroll(cx.listener(Self::handle_scroll));

        if self.multiline {
            root = root
                .min_h(px(f32::from(line_height) * 2.0 + 12.0))
                .items_start();
        } else if !self.borderless {
            root = root.h(px(min_height)).items_center();
        } else {
            root = root.items_center();
        }
        if self.disabled {
            root = root.opacity(0.5);
        }
        if let Some(kind) = self.leading_icon {
            root = root.child(icon(kind, px(14.0), theme.muted_foreground()));
        }
        root.child(element)
    }
}

/// Installs the input handler when painting (called by `element.rs`).
pub(crate) fn register_input_handler(
    disabled: bool,
    focus: &FocusHandle,
    bounds: Bounds<Pixels>,
    entity: gpui::Entity<TextField>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    if !disabled {
        window.handle_input(focus, ElementInputHandler::new(bounds, entity), cx);
    }
}

/// Focuses a `TextField` entity if it is not disabled.
pub fn focus_field(field: &gpui::Entity<TextField>, window: &mut Window, cx: &mut gpui::App) {
    let (disabled, handle) = {
        let f = field.read(cx);
        (f.disabled, f.focus_handle.clone())
    };
    if !disabled {
        handle.focus(window, cx);
    }
}

/// Convenience helper for wrapping a `TextField` entity with a fixed-height container.
#[must_use]
pub fn field_view(entity: &gpui::Entity<TextField>) -> AnyElement {
    entity.clone().into_any_element()
}

#[cfg(test)]
mod tests;
