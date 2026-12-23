//! The Settings page: one renderer for every schema row, driven by keyboard or mouse.
//! Built when opened and dropped when closed.

use std::time::Duration;

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};
use orca_ui::icons::LucideIcon;
use orca_ui::primitives::{InputDensity, Select, SelectOption, SettingsGroup, SettingsRow};
use orca_ui::{OrcaTheme, TextField, TextFieldEvent};
use serde_json::{Value, json};

use super::schema::{Kind, Row, SECTIONS};
use crate::WorkbenchShell;
use crate::app_rail::ActiveRailItem;

#[path = "health.rs"]
mod health;
const TYPING_PAUSE: Duration = Duration::from_millis(600);
const CONTROL_WIDTH: f32 = 208.0;

#[derive(Clone, Copy)]
enum Item {
    Search,
    Section(usize),
    Row(&'static Row),
}

pub(crate) struct Page {
    health: health::State,
    pub(super) projects: super::projects::State,
    section: usize,
    focus: usize,
    search: String,
    search_field: Entity<TextField>,
    /// Highlighted option of the focused select while its list is open.
    open: Option<usize>,
    /// Text field being edited for the focused number or font row.
    draft: Option<(&'static Row, Entity<TextField>, Subscription)>,
    typing: Option<Task<()>>,
    return_focus: Option<FocusHandle>,
    return_rail: ActiveRailItem,
    scroll: ScrollHandle,
    _search_sub: Subscription,
}

/// Rows of one group that the current section or search shows.
struct Shown {
    title: Option<&'static str>,
    rows: Vec<&'static Row>,
}

impl Page {
    fn shown(&self) -> Vec<Shown> {
        let needle = self.search.trim().to_lowercase();
        let matches = |row: &Row| {
            needle.is_empty()
                || row.label.1.to_lowercase().contains(&needle)
                || row
                    .help
                    .is_some_and(|h| h.1.to_lowercase().contains(&needle))
        };
        SECTIONS
            .iter()
            .enumerate()
            .filter(|(i, _)| !needle.is_empty() || *i == self.section)
            .flat_map(|(_, section)| {
                section.groups.iter().map(move |group| Shown {
                    title: group.title.map(|t| t.1).or(Some(section.title.1)),
                    rows: group
                        .rows
                        .iter()
                        .filter(|r| r.platforms.contains(&std::env::consts::OS))
                        .collect(),
                })
            })
            .map(|mut group| {
                group.rows.retain(|r| matches(r));
                group
            })
            .filter(|group| !group.rows.is_empty())
            .collect()
    }

    /// Tab order: search, sections, then the rows on screen.
    fn items(&self) -> Vec<Item> {
        std::iter::once(Item::Search)
            .chain((0..SECTIONS.len()).map(Item::Section))
            .chain(self.shown().into_iter().flat_map(|g| g.rows).map(Item::Row))
            .collect()
    }

    fn focused(&self) -> Item {
        let items = self.items();
        items.get(self.focus).copied().unwrap_or(Item::Search)
    }

    fn focus_on(&mut self, index: usize) {
        self.focus = index;
        self.open = None;
        if let Item::Section(section) = self.focused() {
            self.section = section;
        }
        if let Item::Row(row) = self.focused() {
            let group = self
                .shown()
                .iter()
                .position(|g| g.rows.iter().any(|r| r.key == row.key));
            if let Some(group) = group {
                self.scroll.scroll_to_item(group);
            }
        }
    }

    fn focus_row(&mut self, row: &Row) {
        let index = self
            .items()
            .iter()
            .position(|i| matches!(i, Item::Row(r) if r.key == row.key));
        if let Some(index) = index {
            self.focus_on(index);
        }
    }
}

impl WorkbenchShell {
    #[must_use]
    pub fn is_settings_open(&self) -> bool {
        self.settings.page.is_some()
    }

    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.page.is_some() {
            return;
        }
        self.checks
            .update(cx, |panel, cx| panel.set_covered(true, cx));
        let search_field = cx.new(|cx| {
            TextField::new("Search settings", cx)
                .density(InputDensity::Compact)
                .leading_icon(LucideIcon::Search)
        });
        let search_sub = cx.subscribe(&search_field, |shell, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed(next) = event
                && let Some(page) = shell.settings.page.as_mut()
            {
                page.search.clone_from(next);
                page.focus = 0;
                page.scroll.scroll_to_item(0);
                shell.check_integrations(false, cx);
                cx.notify();
            }
        });
        self.settings.page = Some(Page {
            health: Default::default(),
            projects: Default::default(),
            section: 0,
            focus: 1,
            search: String::new(),
            search_field,
            open: None,
            draft: None,
            typing: None,
            return_focus: window.focused(cx),
            return_rail: self.rail.read(cx).config.active,
            scroll: ScrollHandle::new(),
            _search_sub: search_sub,
        });
        window.focus(&self.keyboard, cx);
        self.agent_status.set_covered(true);
        self.set_active_rail_item(ActiveRailItem::Settings, cx);
        self.run_hooks(orca_agents::install::Action::Status, cx);
        self.load_projects(cx);
        cx.notify();
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_draft(window, cx);
        let Some(page) = self.settings.page.take() else {
            return;
        };
        self.checks
            .update(cx, |panel, cx| panel.set_covered(false, cx));
        self.send_settings();
        self.restore_focus(page.return_focus, window, cx);
        self.agent_status.set_covered(false);
        self.set_active_rail_item(page.return_rail, cx);
        self.acknowledge_on_screen_attention(cx);
        cx.notify();
    }

    fn commit_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((row, field, _)) = self.settings.page.as_mut().and_then(|p| p.draft.take()) else {
            return;
        };
        let text = field.read(cx).value();
        let value = match row.kind {
            Kind::Number { .. } => text.trim().parse::<f64>().ok().map(Value::from),
            _ => Some(Value::from(text)),
        };
        if let Some(value) = value {
            self.change_setting(row, &value, window, cx);
        }
    }

    fn ensure_draft_field(
        &mut self,
        row: &'static Row,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextField>> {
        if !self.row_enabled(row) {
            return None;
        }
        let current = match row.kind {
            Kind::Number { .. } => self.settings.values.number(row.key).to_string(),
            _ => self.settings.values.text(row.key),
        };
        let already = self
            .settings
            .page
            .as_ref()
            .and_then(|p| p.draft.as_ref())
            .filter(|(r, _, _)| r.key == row.key)
            .map(|(_, f, _)| f.clone());
        if let Some(f) = already {
            return Some(f);
        }
        let field = cx.new(|cx| {
            TextField::new("", cx)
                .with_value(current)
                .density(InputDensity::Compact)
        });
        let weak_window = window.window_handle();
        let weak_shell = cx.entity().downgrade();
        let sub = cx.subscribe(
            &field,
            move |shell, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed(_) => {
                    let handle = weak_window;
                    if let Some(page) = shell.settings.page.as_mut() {
                        page.typing = Some(cx.spawn(async move |shell, cx| {
                            cx.background_executor().timer(TYPING_PAUSE).await;
                            let _ = cx.update_window(handle, |_, window, cx| {
                                let _ = shell.update(cx, |shell, cx| {
                                    shell.apply_draft(window, cx);
                                });
                            });
                        }));
                    }
                }
                TextFieldEvent::Submit => {
                    let handle = weak_window;
                    let weak_shell = weak_shell.clone();
                    cx.defer(move |cx| {
                        let _ = cx.update_window(handle, |_, window, cx| {
                            let _ = weak_shell.update(cx, |shell, cx| {
                                shell.commit_draft(window, cx);
                                window.focus(&shell.keyboard, cx);
                                cx.notify();
                            });
                        });
                    });
                }
                TextFieldEvent::Cancel | TextFieldEvent::Focused => {}
            },
        );
        if let Some(page) = self.settings.page.as_mut() {
            page.draft = Some((row, field.clone(), sub));
        }
        Some(field)
    }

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
        if key.key != "escape" && page.projects.typing(window, cx) {
            return;
        }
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

    /// Applies what has been typed so far without ending the edit; a number below range waits.
    fn apply_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((row, field)) = self
            .settings
            .page
            .as_ref()
            .and_then(|p| p.draft.as_ref().map(|(r, f, _)| (*r, f.clone())))
        else {
            return;
        };
        let text = field.read(cx).value();
        let value = match row.kind {
            Kind::Number { min, max, .. } => text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .map(Value::from),
            _ => Some(Value::from(text)),
        };
        if let Some(value) = value {
            self.change_setting(row, &value, window, cx);
        }
    }

    fn row_enabled(&self, row: &Row) -> bool {
        self.settings.unavailable.is_none()
            && row.needs.is_none_or(|key| self.settings.values.flag(key))
    }

    /// Flips a toggle, or opens a select and then picks its highlighted option.
    fn activate(&mut self, row: &'static Row, window: &mut Window, cx: &mut Context<Self>) {
        if !self.row_enabled(row) {
            return;
        }
        match row.kind {
            Kind::Toggle { .. } => {
                let value = !self.settings.values.flag(row.key);
                self.change_setting(row, &json!(value), window, cx);
            }
            Kind::Select { options, .. } => {
                let current = self.settings.values.text(row.key);
                let Some(page) = self.settings.page.as_mut() else {
                    return;
                };
                match page.open.take() {
                    Some(picked) => {
                        if let Some((value, _)) = options.get(picked) {
                            self.change_setting(row, &json!(value), window, cx);
                        }
                    }
                    None => {
                        page.open = options.iter().position(|(v, _)| *v == current).or(Some(0));
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn control(&self, row: &'static Row, focused: bool, theme: &OrcaTheme) -> AnyElement {
        let values = &self.settings.values;
        let page = self.settings.page.as_ref();
        match row.kind {
            Kind::Toggle { inverted, .. } => {
                let on = values.flag(row.key) != inverted;
                let knob = div().size(px(14.0)).rounded_full().bg(theme.background());
                let track = div()
                    .flex()
                    .items_center()
                    .w(px(32.0))
                    .h(px(18.0))
                    .p(px(1.0))
                    .rounded_full()
                    .border_1()
                    .border_color(if focused {
                        theme.ring()
                    } else {
                        theme.border()
                    })
                    .bg(if on {
                        theme.primary()
                    } else {
                        theme.input_border()
                    });
                if on { track.justify_end() } else { track }
                    .child(knob)
                    .into_any_element()
            }
            Kind::Select { options, .. } => {
                let current = values.text(row.key);
                let highlight = page.filter(|_| focused).and_then(|p| p.open);
                let label = options
                    .iter()
                    .find(|(v, _)| *v == current)
                    .map_or("", |(_, text)| text.1);
                let select = Select::new(label)
                    .compact(true)
                    .open(highlight.is_some())
                    .options(options.iter().enumerate().map(|(i, (value, text))| {
                        SelectOption::new(*value, text.1, highlight == Some(i))
                    }))
                    .build(theme);
                ring(focused, theme).child(select).into_any_element()
            }
            Kind::Number { .. } | Kind::Font { .. } => {
                if let Some((_, field, _)) = page
                    .and_then(|p| p.draft.as_ref())
                    .filter(|(r, _, _)| r.key == row.key)
                {
                    return div()
                        .w(px(CONTROL_WIDTH))
                        .child(field.clone())
                        .into_any_element();
                }
                let text = match row.kind {
                    Kind::Number { .. } => values.number(row.key).to_string(),
                    _ => values.text(row.key),
                };
                div()
                    .w(px(CONTROL_WIDTH))
                    .h(px(28.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(theme.radii().md))
                    .border_1()
                    .border_color(if focused {
                        theme.ring()
                    } else {
                        theme.input_border()
                    })
                    .bg(theme.input_surface())
                    .text_size(px(theme.styleguide.subtext_font_px))
                    .text_color(theme.foreground())
                    .truncate()
                    .child(text)
                    .into_any_element()
            }
        }
    }

    pub(crate) fn settings_page(&self, theme: &OrcaTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = self.settings.page.as_ref() else {
            return div().into_any_element();
        };
        let focused = page.focused();
        let sg = theme.styleguide;

        let search = page.search_field.clone();
        let mut nav = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(CONTROL_WIDTH))
            .h_full()
            .gap(px(2.0))
            .px(px(8.0))
            .child(
                div()
                    .id("settings-search")
                    .pb(px(6.0))
                    .child(search)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|shell, _, w, cx| {
                            if let Some(page) = shell.settings.page.as_mut() {
                                page.focus_on(0);
                                orca_ui::text_field::focus_field(&page.search_field, w, cx);
                                cx.notify();
                            }
                        }),
                    ),
            );
        for (i, section) in SECTIONS.iter().enumerate() {
            let active = page.search.is_empty() && i == page.section;
            let keyed = matches!(focused, Item::Section(s) if s == i);
            nav = nav.child(
                div()
                    .id(SharedString::from(section.title.0))
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(theme.radii().md))
                    .border_1()
                    .border_color(if keyed {
                        theme.ring()
                    } else {
                        gpui::transparent_black()
                    })
                    .text_size(px(sg.sidebar_row_font_px))
                    .cursor_pointer()
                    .bg(if active {
                        theme.worktree_sidebar_accent()
                    } else {
                        gpui::transparent_black()
                    })
                    .child(section.title.1)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.commit_draft(window, cx);
                        if let Some(page) = shell.settings.page.as_mut() {
                            page.search.clear();
                            page.focus_on(1 + i);
                            shell.check_integrations(false, cx);
                            cx.notify();
                        }
                    })),
            );
        }

        let mut content = div()
            .id("settings-content")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap(px(24.0))
            .px(px(32.0))
            .py(px(24.0))
            .overflow_y_scroll()
            .track_scroll(&page.scroll);
        let column = || {
            div()
                .w_full()
                .max_w(px(sg.settings_content_max_width_px))
                .flex_shrink_0()
        };
        let shown = page.shown();
        if page.integrations() {
            content = content.child(column().child(page.health.render(theme, cx)));
        } else if page.search.is_empty() && SECTIONS[page.section].title.1 == "Projects" {
            content = content.child(column().child(self.project_cards(&page.projects, theme, cx)));
        } else if shown.is_empty() {
            content = content.child(
                column()
                    .text_color(theme.muted_foreground())
                    .child("No settings match your search."),
            );
        }
        for group in shown {
            let mut card = SettingsGroup::new();
            if let Some(title) = group.title {
                card = card.title(title);
            }
            for row in group.rows {
                let keyed = matches!(focused, Item::Row(r) if r.key == row.key);
                let enabled = self.row_enabled(row);
                let control = div()
                    .id(row.key)
                    .relative()
                    .flex()
                    .justify_end()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .opacity(if enabled { 1.0 } else { 0.5 })
                    .child(self.control(row, keyed, theme))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.commit_draft(window, cx);
                        let Some(page) = shell.settings.page.as_mut() else {
                            return;
                        };
                        if matches!(row.kind, Kind::Select { .. }) && page.open.is_some() {
                            // A second click closes the list; options take their own clicks.
                            page.open = None;
                        } else if matches!(row.kind, Kind::Number { .. } | Kind::Font { .. }) {
                            page.focus_row(row);
                            if let Some(field) = shell.ensure_draft_field(row, window, cx) {
                                orca_ui::text_field::focus_field(&field, window, cx);
                            }
                        } else {
                            page.focus_row(row);
                            shell.activate(row, window, cx);
                        }
                        cx.notify();
                    }));
                let mut entry = SettingsRow::new(row.label.1, control);
                if let Some(help) = row.help {
                    entry = entry.description(help.1);
                }
                card = self.settings.hooks.after(row.key, card.row(entry), theme);
            }
            content = content.child(column().child(card.build(theme)));
        }

        let notice = self
            .settings
            .unavailable
            .as_ref()
            .map(|reason| SharedString::from(format!("Settings are read-only. {reason}")))
            .or_else(|| self.settings.failure.clone());
        let mut main = div().flex().flex_col().flex_1().min_w_0().h_full();
        if let Some(notice) = notice {
            main = main.child(
                div()
                    .px(px(32.0))
                    .pt(px(12.0))
                    .text_size(px(sg.settings_detail_font_px))
                    .text_color(theme.destructive())
                    .child(notice),
            );
        }

        div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme.background())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .h_full()
                    .pt(px(16.0))
                    .bg(theme.shell_frame())
                    .child(
                        div()
                            .px(px(16.0))
                            .pb(px(8.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(nav),
            )
            .child(main.child(div().flex_1().min_h_0().child(content)))
            .into_any_element()
    }
}

fn ring(focused: bool, theme: &OrcaTheme) -> gpui::Div {
    div()
        .w(px(CONTROL_WIDTH))
        .rounded(px(theme.radii().md))
        .border_1()
        .border_color(if focused {
            theme.ring()
        } else {
            gpui::transparent_black()
        })
}
