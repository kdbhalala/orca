//! Interactive GPUI view wrapping `TerminalElement`, keyboard/mouse handlers,
//! IME preedit, search overlay, OSC 8/plain URL hover + click, and scrollback.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use futures::StreamExt as _;
use gpui::{
    AppContext as _, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point as GpuiPoint,
    Render, ScrollDelta, ScrollEvent, SharedString, Styled as _, Subscription, Task,
    TextInputConfiguration, UTF16Selection, Window, div, point, px, size,
};
use orca_ui::OrcaTheme;

use crate::colors::TerminalPalette;
use crate::element::{TerminalBounds, TerminalElement, TerminalElementStyle};
use crate::keys::{TerminalShortcut, encode_paste, keystroke_to_bytes, resolve_terminal_shortcut};
use crate::links::{HoveredLink, detect_link_at, is_open_link_modifier, is_safe_url};
use crate::paste::{self, PasteContent, TargetShell};
use crate::search::{SearchHighlights, SearchState, scroll_to_match};
use crate::session::TerminalSession;

const SCROLL_PIXELS_PER_LINE: f32 = 18.0;
/// Cap burst repaints to ~120 Hz while firing the first wakeup immediately (0 ms delay).
const MIN_REPAINT_INTERVAL: Duration = Duration::from_millis(8);

/// Saves a pasted PNG on the terminal's host and returns its path there.
pub type ImageUploader = Arc<dyn Fn(Vec<u8>) -> Result<String, String> + Send + Sync>;

#[derive(Clone, Debug)]
struct ImeState {
    marked_text: String,
    selected_range_utf16: Range<usize>,
}

pub struct TerminalView {
    session: TerminalSession,
    pub(crate) focus_handle: FocusHandle,
    option_as_alt: bool,
    selecting: bool,
    last_bounds: Rc<Cell<Option<TerminalBounds>>>,
    scroll_remainder_px: f32,
    font_family: Option<String>,
    font_size_px: Option<f32>,
    palette_override: Option<TerminalPalette>,
    ime_state: Option<ImeState>,
    pub(crate) search: SearchState,
    hovered_link: Option<HoveredLink>,
    /// Set for SSH terminals: they run a POSIX shell and cannot see local files.
    image_uploader: Option<ImageUploader>,
    paste_error: Option<SharedString>,
    _pty_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TerminalView {
    /// Creates a `TerminalView` attached to `session` and subscribes to frame-capped PTY redraws.
    #[must_use]
    pub fn new(mut session: TerminalSession, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let notify_rx = session.take_notify_rx();
        let pty_task = notify_rx.map(|(mut rx, notify_pending)| {
            cx.spawn(async move |this, cx| {
                let mut last_repaint: Option<Instant> = None;
                while rx.next().await.is_some() {
                    if let Some(last) = last_repaint {
                        let elapsed = last.elapsed();
                        if elapsed < MIN_REPAINT_INTERVAL {
                            cx.background_executor()
                                .timer(MIN_REPAINT_INTERVAL - elapsed)
                                .await;
                        }
                    }
                    notify_pending.store(false, std::sync::atomic::Ordering::Release);
                    let ok = this
                        .update(cx, |view, cx| {
                            if view.search.open && !view.search.query.is_empty() {
                                let guard = view.session.term();
                                let term = guard.lock();
                                view.search.refresh(&term);
                            }
                            cx.notify();
                        })
                        .is_ok();
                    if !ok {
                        break;
                    }
                    last_repaint = Some(Instant::now());
                }
            })
        });

        let mut subscriptions = Vec::new();
        if let Some(store) = cx.try_global::<orca_ui::AppStore>() {
            let theme = store.theme.clone();
            subscriptions.push(cx.observe(&theme, |_, _, cx| cx.notify()));
        }

        let option_as_alt = cx
            .try_global::<orca_keymap::KeymapState>()
            .map(|km| km.option_as_alt_enabled())
            .unwrap_or(cfg!(target_os = "macos"));

        Self {
            session,
            focus_handle,
            option_as_alt,
            selecting: false,
            last_bounds: Rc::new(Cell::new(None)),
            scroll_remainder_px: 0.0,
            font_family: None,
            font_size_px: None,
            palette_override: None,
            ime_state: None,
            search: SearchState::new(),
            hovered_link: None,
            image_uploader: None,
            paste_error: None,
            _pty_task: pty_task,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_image_uploader(&mut self, uploader: ImageUploader) {
        self.image_uploader = Some(uploader);
    }

    #[must_use]
    pub fn paste_error(&self) -> Option<&str> {
        self.paste_error.as_deref()
    }

    #[must_use]
    pub const fn option_as_alt(mut self, enabled: bool) -> Self {
        self.option_as_alt = enabled;
        self
    }

    #[must_use]
    pub fn font_family(mut self, family: impl Into<String>) -> Self {
        self.font_family = Some(family.into());
        self
    }

    #[must_use]
    pub const fn font_size(mut self, px_size: f32) -> Self {
        self.font_size_px = Some(px_size);
        self
    }

    #[must_use]
    pub const fn with_palette(mut self, palette: TerminalPalette) -> Self {
        self.palette_override = Some(palette);
        self
    }

    #[must_use]
    pub fn effective_palette(&self, theme: &OrcaTheme) -> TerminalPalette {
        self.palette_override
            .unwrap_or_else(|| TerminalPalette::from_theme(theme))
    }

    #[must_use]
    pub fn session(&self) -> &TerminalSession {
        &self.session
    }

    #[must_use]
    pub fn search(&self) -> &SearchState {
        &self.search
    }

    #[must_use]
    pub fn hovered_link(&self) -> Option<&HoveredLink> {
        self.hovered_link.as_ref()
    }

    #[must_use]
    pub fn ime_preedit(&self) -> Option<&str> {
        self.ime_state.as_ref().map(|s| s.marked_text.as_str())
    }

    pub fn open_search(&mut self, cx: &mut Context<Self>) {
        self.search.open();
        self.refresh_search(false);
        cx.notify();
    }

    pub fn close_search(&mut self, cx: &mut Context<Self>) {
        self.search.close();
        cx.notify();
    }

    pub fn set_search_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        self.search.query = query.into();
        self.search.active_index = None;
        self.refresh_search(true);
        cx.notify();
    }

    pub fn set_search_case_sensitive(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.search.case_sensitive = enabled;
        self.search.active_index = None;
        self.refresh_search(true);
        cx.notify();
    }

    pub fn set_search_regex(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.search.use_regex = enabled;
        self.search.active_index = None;
        self.refresh_search(true);
        cx.notify();
    }

    pub fn search_next(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.search.select_next() {
            let term = self.session.term();
            let mut guard = term.lock();
            scroll_to_match(&mut guard, target);
        }
        cx.notify();
    }

    pub fn search_prev(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.search.select_prev() {
            let term = self.session.term();
            let mut guard = term.lock();
            scroll_to_match(&mut guard, target);
        }
        cx.notify();
    }

    /// Update hovered link state directly for a viewport cell (also used by offscreen shots/tests).
    pub fn set_hovered_link_at_cell(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        let point = self.session.viewport_to_point(row, col);
        let term = self.session.term();
        let next = {
            let guard = term.lock();
            detect_link_at(&guard, point)
        };
        if next != self.hovered_link {
            self.hovered_link = next;
            cx.notify();
        }
    }

    pub(crate) fn refresh_search(&mut self, scroll_to_active: bool) {
        let term = self.session.term();
        let mut guard = term.lock();
        self.search.refresh(&guard);
        if scroll_to_active && let Some(target) = self.search.active_match() {
            scroll_to_match(&mut guard, target);
        }
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.session.selection_text()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_text(&self, text: &str, cx: &mut Context<Self>) {
        self.send_input(encode_paste(text, self.session.mode()), cx);
    }

    fn send_input(&self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.session.scroll_to_bottom();
        self.session.clear_selection();
        self.session.write_bytes(bytes);
        cx.notify();
    }

    fn fail_paste(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.paste_error = Some(message.into());
        cx.notify();
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(item, cx);
        }
    }

    fn paste_item(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        self.paste_error = None;
        if self.search.open && self.search.focused {
            if let Some(text) = item.text() {
                self.search.query.push_str(&text);
                self.search.active_index = None;
                self.refresh_search(true);
                cx.notify();
            }
            return;
        }
        match paste::paste_content(item) {
            PasteContent::Text(text) => self.paste_text(&text, cx),
            PasteContent::Files(paths) => {
                if self.image_uploader.is_some() {
                    self.fail_paste(
                        "Pasting local files into an SSH terminal is not supported yet",
                        cx,
                    );
                    return;
                }
                let shell = if cfg!(windows) {
                    TargetShell::Windows
                } else {
                    TargetShell::Posix
                };
                let (bytes, skipped) = paste::path_input(&paths, shell);
                self.send_input(bytes, cx);
                if skipped {
                    self.fail_paste("Skipped a file name this shell cannot quote", cx);
                }
            }
            PasteContent::Image(image) => self.paste_image(image, cx),
            PasteContent::Empty => {}
        }
    }

    /// Saves off the UI thread. The weak handle drops the path if this terminal has closed.
    fn paste_image(&mut self, image: gpui::Image, cx: &mut Context<Self>) {
        let uploader = self.image_uploader.clone();
        let save = cx.background_spawn::<Result<String, String>>(async move {
            let png = paste::image_png(image)?;
            match uploader {
                Some(upload) => upload(png),
                None => paste::write_temp_image(&std::env::temp_dir(), &png)
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| format!("Could not save the pasted image: {error}")),
            }
        });
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            let _ = this.update(cx, |view, cx| match saved {
                // Always framed, as in Electron: agent TUIs attach a pasted image path.
                Ok(path) => view.send_input(encode_paste(&path, TermMode::BRACKETED_PASTE), cx),
                Err(error) => view.fail_paste(error, cx),
            });
        })
        .detach();
    }

    fn commit_terminal_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        self.session.scroll_to_bottom();
        self.session.clear_selection();
        self.session.write_bytes(text.as_bytes().to_vec());
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.paste_error.take().is_some() {
            cx.notify();
        }
        let has_selection = self.session.selection_text().is_some_and(|t| !t.is_empty());
        let resolved = resolve_terminal_shortcut(&event.keystroke, cx.try_global(), has_selection);
        if let Some(shortcut) = resolved {
            match shortcut {
                TerminalShortcut::Copy => self.copy_selection(cx),
                TerminalShortcut::Paste => self.paste_clipboard(cx),
                TerminalShortcut::SelectAll => {
                    self.session.select_all();
                    cx.notify();
                }
                TerminalShortcut::Search => self.open_search(cx),
                TerminalShortcut::SearchNext => {
                    if self.search.open {
                        self.search_next(cx);
                    }
                }
                TerminalShortcut::SearchPrev => {
                    if self.search.open {
                        self.search_prev(cx);
                    }
                }
                // Split/focus/floating shortcuts bubble up to SplitTerminalView.
                TerminalShortcut::SplitHorizontal
                | TerminalShortcut::SplitVertical
                | TerminalShortcut::ClosePane
                | TerminalShortcut::FocusNextPane
                | TerminalShortcut::FocusPrevPane
                | TerminalShortcut::FocusPaneLeft
                | TerminalShortcut::FocusPaneRight
                | TerminalShortcut::FocusPaneUp
                | TerminalShortcut::FocusPaneDown
                | TerminalShortcut::ToggleFloatingTerminal => return,
            }
            cx.stop_propagation();
            return;
        }

        if self.search.open && self.search.focused && self.handle_search_key_down(event, cx) {
            cx.stop_propagation();
            return;
        }

        // Let GPUI's InputHandler compose dead keys / Option chars when option_as_alt is disabled.
        if cfg!(target_os = "macos")
            && !self.option_as_alt
            && event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
        {
            return;
        }

        let bytes = keystroke_to_bytes(&event.keystroke, self.session.mode(), self.option_as_alt);
        if !bytes.is_empty() {
            self.session.scroll_to_bottom();
            self.session.clear_selection();
            self.session.write_bytes(bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if self.search.focused {
            self.search.focused = false;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let Some(bounds) = self.last_bounds.get() else {
            return;
        };
        let (row, col, side) = bounds.position_to_cell(event.position);
        let point = self.session.viewport_to_point(row, col);

        if is_open_link_modifier(&event.modifiers) {
            let term = self.session.term();
            let link = {
                let guard = term.lock();
                detect_link_at(&guard, point)
            };
            if let Some(link) = link
                && is_safe_url(&link.uri)
            {
                cx.open_url(&link.uri);
                cx.stop_propagation();
                return;
            }
        }

        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            n if n >= 3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.session.start_selection(kind, point, side);
        self.selecting = true;
        cx.notify();
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bounds) = self.last_bounds.get() else {
            return;
        };
        let (row, col, side) = bounds.position_to_cell(event.position);
        let point = self.session.viewport_to_point(row, col);

        if self.selecting {
            if event.pressed_button != Some(MouseButton::Left) {
                self.selecting = false;
            } else {
                self.session.update_selection(point, side);
                cx.notify();
                return;
            }
        }

        let term = self.session.term();
        let next = {
            let guard = term.lock();
            detect_link_at(&guard, point)
        };
        if next != self.hovered_link {
            self.hovered_link = next;
            cx.notify();
        }
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left && self.selecting {
            self.selecting = false;
            if let Some(bounds) = self.last_bounds.get() {
                let (row, col, side) = bounds.position_to_cell(event.position);
                let point = self.session.viewport_to_point(row, col);
                self.session.update_selection(point, side);
            }
            cx.notify();
        }
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta_lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y.round() as i32,
            ScrollDelta::Pixels(delta) => {
                let total = f32::from(delta.y) + self.scroll_remainder_px;
                let lines = (total / SCROLL_PIXELS_PER_LINE).trunc() as i32;
                self.scroll_remainder_px = total - lines as f32 * SCROLL_PIXELS_PER_LINE;
                lines
            }
        };
        if delta_lines != 0 {
            self.session.scroll_display(Scroll::Delta(delta_lines));
            cx.stop_propagation();
            cx.notify();
        }
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let state = self.ime_state.as_ref()?;
        let utf16: Vec<u16> = state.marked_text.encode_utf16().collect();
        let start = range.start.min(utf16.len());
        let end = range.end.min(utf16.len());
        *adjusted_range = Some(start..end);
        Some(String::from_utf16_lossy(&utf16[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = match &self.ime_state {
            Some(state) => state.selected_range_utf16.clone(),
            None => 0..0,
        };
        Some(UTF16Selection {
            range,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_state
            .as_ref()
            .map(|state| 0..state.marked_text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_state.take().is_some() {
            cx.notify();
        }
    }

    fn paste(&mut self, item: ClipboardItem, _window: &mut Window, cx: &mut Context<Self>) {
        self.paste_item(item, cx);
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_state = None;
        if self.search.open && self.search.focused {
            if !text.is_empty() {
                self.search.query.push_str(text);
                self.search.active_index = None;
                self.refresh_search(true);
            }
            cx.notify();
            return;
        }
        self.commit_terminal_text(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if new_text.is_empty() {
            self.ime_state = None;
        } else {
            let len_utf16 = new_text.encode_utf16().count();
            let sel = new_selected_range
                .map(|r| r.start.min(len_utf16)..r.end.min(len_utf16))
                .unwrap_or(len_utf16..len_utf16);
            self.ime_state = Some(ImeState {
                marked_text: new_text.to_owned(),
                selected_range_utf16: sel,
            });
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bounds = self.last_bounds.get()?;
        let term = self.session.term();
        let guard = term.lock();
        let content = guard.renderable_content();
        let display_line = content.cursor.point.line.0 + content.display_offset as i32;
        let col = content.cursor.point.column.0 as f32;
        Some(Bounds::new(
            point(
                bounds.origin.x + bounds.cell_width * col,
                bounds.origin.y + bounds.line_height * display_line as f32,
            ),
            size(bounds.cell_width, bounds.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: GpuiPoint<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        true
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration {
            autocorrect: false,
            suggestions: false,
            ..TextInputConfiguration::default()
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let palette = self.effective_palette(&theme);
        let mut style = TerminalElementStyle::new(palette);
        if let Some(family) = &self.font_family {
            style.font_family.clone_from(family);
        }
        if let Some(size) = self.font_size_px {
            style.font_size = px(size);
        }

        let focused = self.focus_handle.is_focused(window);
        let bounds_slot = Rc::clone(&self.last_bounds);
        let term = self.session.term();
        let resize_tx = self.session.resize_sender();
        let input_focus = self.focus_handle.clone();
        let input_entity = cx.entity();
        let search_highlights = SearchHighlights::from_state(&self.search);
        let hovered_link = self.hovered_link.clone();
        let preedit = if !self.search.focused {
            self.ime_state.as_ref().map(|s| s.marked_text.clone())
        } else {
            None
        };

        let element = TerminalElement::new("terminal-grid", &self.session, style, focused)
            .search_highlights(search_highlights)
            .hovered_link(hovered_link)
            .preedit(preedit)
            .on_bounds(move |measured, _window, _cx| {
                bounds_slot.set(Some(measured));
                crate::session::resize_term_and_pty(
                    &term,
                    resize_tx.as_ref(),
                    measured.cols,
                    measured.rows,
                );
            })
            .on_paint_input(move |bounds, window, cx| {
                window.handle_input(
                    &input_focus,
                    ElementInputHandler::new(bounds, input_entity),
                    cx,
                );
            });

        let mut root = div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(palette.background)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            .child(element);

        if self.search.open {
            root = root.child(self.render_search_overlay(&theme, cx));
        }
        if let Some(error) = &self.paste_error {
            root = root.child(
                div()
                    .absolute()
                    .bottom_2()
                    .left_2()
                    .right_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.destructive())
                    .bg(theme.background())
                    .text_xs()
                    .text_color(theme.destructive())
                    .child(error.clone()),
            );
        }
        root
    }
}
