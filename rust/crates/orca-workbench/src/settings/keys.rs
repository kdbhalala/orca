//! The keyboard on the Settings page.

use gpui::{Context, KeyDownEvent, Window};
use serde_json::json;

use super::{Item, Kind, SECTIONS};
use crate::WorkbenchShell;

impl WorkbenchShell {
    pub(crate) fn settings_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let command = key.modifiers.platform || key.modifiers.control;
        let Some(page) = self.settings.page.as_mut() else {
            return;
        };
        if command {
            if key.key == "f" {
                cx.stop_propagation();
                self.commit_draft(window, cx);
                if let Some(page) = self.settings.page.as_mut() {
                    page.focus_on(0);
                    orca_ui::text_field::focus_field(&page.search_field, window, cx);
                }
                cx.notify();
            }
            // Other shortcuts (quit, settings, editing) stay with the keymap / focused TextField.
            return;
        }
        let count = page.items().len();
        let item = page.focused();
        let search_focused = page.search_field.read(cx).focus_handle().is_focused(window);
        let draft_focused = page
            .draft
            .as_ref()
            .is_some_and(|(_, f, _)| f.read(cx).focus_handle().is_focused(window));
        // A script field keeps every key but the two that leave it.
        if !matches!(key.key.as_str(), "escape" | "tab") && page.projects.typing(window, cx) {
            return;
        }
        if let Item::Project(index, control) = item
            && !page.projects.typing(window, cx)
            && self.project_key((index, control), event, window, cx)
        {
            return;
        }
        let Some(page) = self.settings.page.as_mut() else {
            return;
        };
        match key.key.as_str() {
            "escape" if page.open.is_some() => {
                page.open = None;
                cx.stop_propagation();
                cx.notify();
            }
            "escape" => {
                self.close_settings(window, cx);
                cx.stop_propagation();
            }
            "tab" => {
                let step = if key.modifiers.shift { count - 1 } else { 1 };
                self.commit_draft(window, cx);
                if let Some(page) = self.settings.page.as_mut() {
                    page.focus_on((page.focus + step) % count);
                    if matches!(page.focused(), Item::Search) {
                        orca_ui::text_field::focus_field(&page.search_field, window, cx);
                    } else {
                        window.focus(&self.keyboard, cx);
                    }
                }
                self.check_integrations(false, cx);
                cx.stop_propagation();
                cx.notify();
            }
            "up" | "down" => {
                let down = key.key == "down";
                if let (Some(highlight), Item::Row(row)) = (page.open, item)
                    && let Kind::Select { options, .. } = row.kind
                {
                    let step = if down { 1 } else { options.len() - 1 };
                    page.open = Some((highlight + step) % options.len());
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let next = if down {
                    (page.focus + 1).min(count - 1)
                } else {
                    page.focus.saturating_sub(1)
                };
                self.commit_draft(window, cx);
                if let Some(page) = self.settings.page.as_mut() {
                    page.focus_on(next);
                    if matches!(page.focused(), Item::Search) {
                        orca_ui::text_field::focus_field(&page.search_field, window, cx);
                    } else {
                        window.focus(&self.keyboard, cx);
                    }
                }
                self.check_integrations(false, cx);
                cx.stop_propagation();
                cx.notify();
            }
            "left" | "right" if !search_focused && !draft_focused => {
                let direction = if key.key == "right" { 1.0 } else { -1.0 };
                if let Item::Row(row) = item
                    && let Kind::Number { step, .. } = row.kind
                {
                    page.draft = None;
                    let value = self.settings.values.number(row.key) + direction * step;
                    self.change_setting(row, &json!(value), window, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "space"
                if !search_focused && !draft_focused && matches!(item, Item::Section(_)) =>
            {
                if page.integrations() {
                    self.check_integrations(true, cx)
                } else {
                    page.focus_on(1 + SECTIONS.len());
                }
                cx.stop_propagation();
                cx.notify();
            }
            "enter" | "space"
                if !search_focused && !draft_focused && matches!(item, Item::Row(_)) =>
            {
                if let Item::Row(row) = item {
                    match row.kind {
                        Kind::Toggle { .. } | Kind::Select { .. } => {
                            self.activate(row, window, cx);
                        }
                        _ => {
                            if let Some(field) = self.ensure_draft_field(row, window, cx) {
                                orca_ui::text_field::focus_field(&field, window, cx);
                            }
                        }
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }
            // Let focused TextField handle all editing keys and IME directly.
            _ if search_focused || draft_focused => {}
            // Typing on a non-text item redirects into search or opens a row draft field.
            _ => {
                let typed = if key.key == "space" {
                    Some(" ".to_owned())
                } else {
                    key.key_char
                        .clone()
                        .or_else(|| (key.key.chars().count() == 1).then(|| key.key.clone()))
                };
                let is_bs = key.key == "backspace";
                if !is_bs && typed.is_none() {
                    return;
                }
                match item {
                    Item::Row(row)
                        if matches!(row.kind, Kind::Number { .. } | Kind::Font { .. }) =>
                    {
                        if let Some(field) = self.ensure_draft_field(row, window, cx) {
                            field.update(cx, |f, cx| {
                                if is_bs {
                                    let mut v = f.value();
                                    v.pop();
                                    f.set_value(&v, cx);
                                } else if let Some(t) = &typed {
                                    f.set_value(t, cx);
                                }
                            });
                            orca_ui::text_field::focus_field(&field, window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                    Item::Row(_) => {}
                    _ => {
                        let search_field = page.search_field.clone();
                        search_field.update(cx, |f, cx| {
                            if is_bs {
                                let mut v = f.value();
                                v.pop();
                                f.set_value(&v, cx);
                            } else if let Some(t) = &typed {
                                f.insert_text(t, true, cx);
                            }
                        });
                        orca_ui::text_field::focus_field(&search_field, window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }
        }
    }

    /// The Projects controls on screen and what is stored, for the journeys.
    #[cfg(feature = "gate")]
    #[must_use]
    pub fn gate_projects(&self) -> String {
        let Some(page) = self.settings.page.as_ref() else {
            return String::new();
        };
        let focus = match page.focused() {
            Item::Project(_, control) => format!("{control:?}"),
            _ => String::new(),
        };
        let shown: Vec<String> = page
            .project_controls()
            .iter()
            .map(|c| format!("{:?}", c.1))
            .collect();
        format!(
            "focus={focus};shown={};{}",
            shown.join(","),
            page.projects.gate_stored()
        )
    }
}
