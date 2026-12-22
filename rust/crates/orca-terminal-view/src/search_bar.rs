//! Floating terminal search bar overlay backed by the shared `TextField` entity.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement as _,
    KeyDownEvent, MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use orca_ui::primitives::InputDensity;
use orca_ui::{LucideIcon, OrcaTheme, TextField, TextFieldEvent, icon};

use crate::view::TerminalView;

impl TerminalView {
    pub(crate) fn ensure_search_field(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Entity<TextField>, Subscription) {
        let initial = self.search.query.clone();
        let field = cx.new(|cx| {
            TextField::new("Find…", cx)
                .with_value(initial)
                .density(InputDensity::Compact)
                .borderless(true)
        });
        let sub = cx.subscribe(&field, |this, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed(next) => {
                this.search.query.clone_from(next);
                this.search.active_index = None;
                this.refresh_search(true);
                cx.notify();
            }
            TextFieldEvent::Focused => {
                this.search.focused = true;
                cx.notify();
            }
            TextFieldEvent::Submit | TextFieldEvent::Cancel => {}
        });
        (field, sub)
    }

    pub(crate) fn handle_search_overlay_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        match ks.key.as_str() {
            "escape" => {
                self.close_search(cx);
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
            }
            "enter" => {
                if ks.modifiers.shift {
                    self.search_prev(cx);
                } else {
                    self.search_next(cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(crate) fn render_search_overlay(
        &self,
        theme: &OrcaTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_invalid = self.search.error.is_some();
        let border = if is_invalid {
            theme.destructive()
        } else {
            theme.border()
        };
        let field_focused = self
            .search_field
            .as_ref()
            .is_some_and(|f| f.read(cx).focus_handle().is_focused(window));
        let input_border = if is_invalid {
            theme.destructive()
        } else if field_focused {
            theme.ring()
        } else {
            theme.input_border()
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

        let field_el = self
            .search_field
            .as_ref()
            .map(|f| div().flex_1().min_w_0().child(f.clone()).into_any_element())
            .unwrap_or_else(|| div().flex_1().into_any_element());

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
            .on_key_down(cx.listener(Self::handle_search_overlay_key_down))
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
                            if let Some(field) = &this.search_field {
                                orca_ui::text_field::focus_field(field, window, cx);
                            }
                            cx.notify();
                        }),
                    )
                    .child(icon(LucideIcon::Search, px(12.0), theme.muted_foreground()))
                    .child(field_el),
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
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_search(cx);
                        window.focus(&this.focus_handle, cx);
                    }))
                    .child(icon(LucideIcon::X, px(12.0), theme.muted_foreground())),
            )
            .into_any_element()
    }
}
