//! Interactive GPUI view wrapping `TerminalElement`, keyboard/mouse handlers,
//! clipboard copy/paste, and scrollback scrolling.

use std::cell::Cell;
use std::rc::Rc;

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::selection::SelectionType;
use futures::StreamExt as _;
use gpui::{
    ClipboardItem, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Render, ScrollDelta, ScrollEvent, Styled as _, Subscription, Task, Window, div, px,
};
use orca_ui::OrcaTheme;

use crate::colors::TerminalPalette;
use crate::element::{TerminalBounds, TerminalElement, TerminalElementStyle};
use crate::keys::{TerminalShortcut, encode_paste, keystroke_to_bytes, match_shortcut};
use crate::session::TerminalSession;

const SCROLL_PIXELS_PER_LINE: f32 = 18.0;

pub struct TerminalView {
    session: TerminalSession,
    focus_handle: FocusHandle,
    option_as_alt: bool,
    selecting: bool,
    last_bounds: Rc<Cell<Option<TerminalBounds>>>,
    scroll_remainder_px: f32,
    font_family: Option<String>,
    font_size_px: Option<f32>,
    _pty_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TerminalView {
    /// Creates a `TerminalView` attached to `session` and subscribes to coalesced PTY redraws.
    #[must_use]
    pub fn new(mut session: TerminalSession, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let notify_rx = session.take_notify_rx();
        let pty_task = notify_rx.map(|mut rx| {
            cx.spawn(async move |this, cx| {
                while rx.next().await.is_some() {
                    let ok = this
                        .update(cx, |_view, cx| {
                            cx.notify();
                        })
                        .is_ok();
                    if !ok {
                        break;
                    }
                }
            })
        });

        let mut subscriptions = Vec::new();
        if let Some(store) = cx.try_global::<orca_ui::AppStore>() {
            let theme = store.theme.clone();
            subscriptions.push(cx.observe(&theme, |_, _, cx| cx.notify()));
        }

        Self {
            session,
            focus_handle,
            option_as_alt: cfg!(target_os = "macos"),
            selecting: false,
            last_bounds: Rc::new(Cell::new(None)),
            scroll_remainder_px: 0.0,
            font_family: None,
            font_size_px: None,
            _pty_task: pty_task,
            _subscriptions: subscriptions,
        }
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
    pub fn session(&self) -> &TerminalSession {
        &self.session
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.session.selection_text()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_clipboard(&self, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            let bytes = encode_paste(&text, self.session.mode());
            self.session.scroll_to_bottom();
            self.session.clear_selection();
            self.session.write_bytes(bytes);
            cx.notify();
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(shortcut) = match_shortcut(&event.keystroke) {
            match shortcut {
                TerminalShortcut::Copy => self.copy_selection(cx),
                TerminalShortcut::Paste => self.paste_clipboard(cx),
                TerminalShortcut::SelectAll => {
                    self.session.select_all();
                    cx.notify();
                }
            }
            cx.stop_propagation();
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
        if event.button != MouseButton::Left {
            return;
        }
        let Some(bounds) = self.last_bounds.get() else {
            return;
        };
        let (row, col, side) = bounds.position_to_cell(event.position);
        let point = self.session.viewport_to_point(row, col);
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
        if !self.selecting {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        let Some(bounds) = self.last_bounds.get() else {
            return;
        };
        let (row, col, side) = bounds.position_to_cell(event.position);
        let point = self.session.viewport_to_point(row, col);
        self.session.update_selection(point, side);
        cx.notify();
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

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let palette = TerminalPalette::from_theme(&theme);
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

        let element = TerminalElement::new("terminal-grid", &self.session, style, focused)
            .on_bounds(move |measured, _window, _cx| {
                bounds_slot.set(Some(measured));
                crate::session::resize_term_and_pty(
                    &term,
                    resize_tx.as_ref(),
                    measured.cols,
                    measured.rows,
                );
            });

        div()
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
            .child(element)
    }
}
