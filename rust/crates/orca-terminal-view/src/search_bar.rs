//! Floating terminal search bar overlay and key handler.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, KeyDownEvent, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div, px,
};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::view::TerminalView;

impl TerminalView {
    pub(crate) fn handle_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let ks = &event.keystroke;
        match ks.key.as_str() {
            "escape" => {
                self.close_search(cx);
                return true;
            }
            "enter" => {
                if ks.modifiers.shift {
                    self.search_prev(cx);
                } else {
                    self.search_next(cx);
                }
                return true;
            }
            "backspace" => {
                self.search.query.pop();
                self.search.active_index = None;
                self.refresh_search(true);
                cx.notify();
                return true;
            }
            _ => {}
        }
        if ks.modifiers.control || ks.modifiers.platform || ks.modifiers.alt {
            return false;
        }
        if let Some(key_char) = &ks.key_char
            && !key_char.is_empty()
            && !key_char.chars().any(char::is_control)
        {
            self.search.query.push_str(key_char);
            self.search.active_index = None;
            self.refresh_search(true);
            cx.notify();
            return true;
        }
        if ks.key == "space" {
            self.search.query.push(' ');
            self.search.active_index = None;
            self.refresh_search(true);
            cx.notify();
            return true;
        }
        if ks.key.chars().count() == 1 {
            let ch = if ks.modifiers.shift {
                ks.key.to_uppercase()
            } else {
                ks.key.clone()
            };
            self.search.query.push_str(&ch);
            self.search.active_index = None;
            self.refresh_search(true);
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn render_search_overlay(
        &self,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_invalid = self.search.error.is_some();
        let border = if is_invalid {
            theme.destructive()
        } else {
            theme.border()
        };
        let input_border = if is_invalid {
            theme.destructive()
        } else if self.search.focused {
            theme.ring()
        } else {
            theme.input_border()
        };
        let preedit = self
            .search
            .focused
            .then(|| self.ime_preedit())
            .flatten()
            .unwrap_or("");
        let query_empty = self.search.query.is_empty() && preedit.is_empty();
        let query_color = if query_empty {
            theme.muted_foreground()
        } else {
            theme.foreground()
        };
        let status = self.search.status_label();
        let status_color = if is_invalid {
            theme.destructive()
        } else {
            theme.muted_foreground()
        };

        let toggle_style = |active: bool| {
            if active {
                (theme.accent(), theme.accent_foreground())
            } else {
                (gpui::transparent_black(), theme.muted_foreground())
            }
        };
        let (case_bg, case_fg) = toggle_style(self.search.case_sensitive);
        let (regex_bg, regex_fg) = toggle_style(self.search.use_regex);

        let mut query_row = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_size(px(12.0))
            .text_color(query_color);
        if query_empty {
            query_row = query_row.child("Find…");
        } else {
            if !self.search.query.is_empty() {
                query_row = query_row.child(self.search.query.clone());
            }
            if !preedit.is_empty() {
                query_row = query_row.child(div().underline().child(preedit.to_owned()));
            }
        }

        div()
            .id("terminal-search-overlay")
            .absolute()
            .top(px(8.0))
            .right(px(12.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(theme.radii().md))
            .bg(theme.popover())
            .border_1()
            .border_color(border)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("terminal-search-input")
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .w(px(164.0))
                    .h(px(24.0))
                    .px(px(6.0))
                    .rounded(px(theme.radii().sm))
                    .bg(theme.background())
                    .border_1()
                    .border_color(input_border)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.search.focused = true;
                            window.focus(&this.focus_handle, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(icon(LucideIcon::Search, px(12.0), theme.muted_foreground()))
                    .child(query_row),
            )
            .when_some((!status.is_empty()).then_some(status), |el, label| {
                el.child(
                    div()
                        .px(px(4.0))
                        .text_size(px(11.0))
                        .text_color(status_color)
                        .child(label),
                )
            })
            .child(
                div()
                    .id("terminal-search-case")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(theme.radii().sm))
                    .bg(case_bg)
                    .text_size(px(11.0))
                    .text_color(case_fg)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_search_case_sensitive(!this.search.case_sensitive, cx);
                    }))
                    .child("Aa"),
            )
            .child(
                div()
                    .id("terminal-search-regex")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(theme.radii().sm))
                    .bg(regex_bg)
                    .text_size(px(11.0))
                    .text_color(regex_fg)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_search_regex(!this.search.use_regex, cx);
                    }))
                    .child(".*"),
            )
            .child(
                div()
                    .id("terminal-search-prev")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(theme.radii().sm))
                    .text_size(px(12.0))
                    .text_color(theme.foreground())
                    .on_click(cx.listener(|this, _, _, cx| this.search_prev(cx)))
                    .child("↑"),
            )
            .child(
                div()
                    .id("terminal-search-next")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(theme.radii().sm))
                    .text_size(px(12.0))
                    .text_color(theme.foreground())
                    .on_click(cx.listener(|this, _, _, cx| this.search_next(cx)))
                    .child("↓"),
            )
            .child(
                div()
                    .id("terminal-search-close")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(theme.radii().sm))
                    .on_click(cx.listener(|this, _, _, cx| this.close_search(cx)))
                    .child(icon(LucideIcon::X, px(12.0), theme.muted_foreground())),
            )
            .into_any_element()
    }
}
