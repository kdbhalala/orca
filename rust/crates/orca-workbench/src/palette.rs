use crate::scripts;
use crate::*;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    px,
};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use orca_ui::{
    OrcaTheme, TextField, TextFieldEvent,
    icons::{LucideIcon, icon_sm},
    primitives::{Badge, Button, ButtonVariant, Dialog as Surface, ShortcutKeyCombo},
};

pub fn rank(query: &str, items: &[WorkspaceRecord]) -> Vec<usize> {
    rank_projects(query, items, &[])
}
fn project<'a>(item: &'a WorkspaceRecord, projects: &'a [ProjectRecord]) -> &'a str {
    projects
        .iter()
        .find(|p| p.id == item.project_id && p.host_id == item.host_id)
        .map_or(item.project_id.as_ref(), |p| p.name.as_ref())
}
fn rank_projects(query: &str, items: &[WorkspaceRecord], projects: &[ProjectRecord]) -> Vec<usize> {
    if query.trim().is_empty() {
        return items
            .iter()
            .enumerate()
            .filter(|(_, w)| !w.archived)
            .map(|(i, _)| i)
            .take(12)
            .collect();
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();
    let q = query.trim().to_lowercase();
    let simple = q.bytes().all(|c| c.is_ascii_alphanumeric());
    let pattern = Pattern::parse(&q, CaseMatching::Ignore, Normalization::Smart);
    let mut hits = Vec::new();
    for (i, item) in items.iter().enumerate().filter(|(_, w)| !w.archived) {
        let best = [4, 3, 2, 1].into_iter().find_map(|weight| {
            let field = match weight {
                4 => item.name.as_ref(),
                3 => item.branch.as_deref()?,
                2 => project(item, projects),
                _ => item.path.as_deref()?,
            };
            if simple && field.is_ascii() {
                let mut bytes = field.bytes();
                if !q
                    .bytes()
                    .all(|q| bytes.any(|c| c.to_ascii_lowercase() == q))
                {
                    return None;
                }
            }
            let score = pattern.score(Utf32Str::new(field, &mut buf), &mut matcher)?;
            let prefix = field
                .get(..q.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(&q));
            Some((prefix && field.len() == q.len(), prefix, weight, score))
        });
        if let Some(score) = best {
            hits.push((std::cmp::Reverse(score), i));
        }
    }
    if hits.len() > 12 {
        hits.select_nth_unstable(12);
        hits.truncate(12);
    }
    hits.sort_unstable();
    hits.into_iter().map(|(_, i)| i).collect()
}

#[derive(Default)]
pub struct Dialog {
    pub create: bool,
    pub query: String,
    selected: usize,
    git: bool,
    pub hosts: Vec<String>,
    pub host: usize,
    field: usize,
    base: String,
    name: String,
    busy: bool,
    error: String,
    fields: Option<[Entity<TextField>; 3]>,
    _subs: Vec<Subscription>,
    focus_pending: Option<usize>,
    return_focus: Option<gpui::FocusHandle>,
}
#[cfg(feature = "headless-render")]
impl Dialog {
    pub fn fixture(ssh: bool) -> Self {
        Self {
            create: true,
            hosts: vec!["build-01".into()],
            host: usize::from(ssh),
            ..Default::default()
        }
    }
}
/// Whether the palette's "New Chat" row answers to this query.
fn matches_new_chat(query: &str) -> bool {
    "new chat".contains(&query.trim().to_lowercase())
}
impl WorkbenchShell {
    fn palette_offers_chat(&self, query: &str, cx: &Context<Self>) -> bool {
        matches_new_chat(query) && self.tab_groups.read(cx).chat_allowed()
    }

    fn ensure_dialog_fields(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.dialog.as_ref() else {
            return;
        };
        if d.fields.is_some() {
            return;
        }
        let (create, git, query, base, name) = (
            d.create,
            d.git,
            d.query.clone(),
            d.base.clone(),
            d.name.clone(),
        );
        let p0 = if !create {
            "Search workspaces"
        } else if git {
            "Repository path"
        } else {
            "Folder path"
        };
        let f0 = cx.new(|cx| TextField::new(p0, cx).with_value(query));
        let f1 = cx.new(|cx| TextField::new("Base branch", cx).with_value(base));
        let f2 = cx.new(|cx| TextField::new("Workspace name", cx).with_value(name));
        let mut subs = Vec::with_capacity(3);
        for (idx, field) in [&f0, &f1, &f2].into_iter().enumerate() {
            subs.push(
                cx.subscribe(field, move |shell, _, event: &TextFieldEvent, cx| {
                    let Some(d) = shell.dialog.as_mut() else {
                        return;
                    };
                    match event {
                        TextFieldEvent::Changed(next) => {
                            match idx {
                                1 => d.base.clone_from(next),
                                2 => d.name.clone_from(next),
                                _ => {
                                    d.query.clone_from(next);
                                    d.selected = 0;
                                }
                            }
                            cx.notify();
                        }
                        TextFieldEvent::Focused => {
                            d.field = idx;
                            cx.notify();
                        }
                        TextFieldEvent::Submit | TextFieldEvent::Cancel => {}
                    }
                }),
            );
        }
        if let Some(d) = self.dialog.as_mut() {
            d.fields = Some([f0, f1, f2]);
            d._subs = subs;
        }
    }

    pub fn open_dialog(&mut self, create: bool, cx: &mut Context<Self>) {
        if self.dialog.as_ref().is_some_and(|d| d.busy) {
            return;
        }
        self.dialog = Some(Dialog {
            create,
            hosts: if create {
                crate::remote::aliases()
            } else {
                vec![]
            },
            focus_pending: Some(0),
            return_focus: None,
            ..Default::default()
        });
        self.ensure_dialog_fields(cx);
        cx.notify();
    }

    fn close_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let return_focus = self.dialog.take().and_then(|d| d.return_focus);
        self.restore_focus(return_focus, w, cx);
        cx.notify();
    }
    pub(crate) fn key(
        &mut self,
        e: &gpui::KeyDownEvent,
        w: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let k = &e.keystroke;
        if k.key == "j"
            && if cfg!(target_os = "macos") {
                k.modifiers.platform
            } else {
                k.modifiers.control && k.modifiers.shift
            }
        {
            let prev = w.focused(cx);
            self.close_settings(w, cx);
            self.open_dialog(false, cx);
            if let Some(d) = self.dialog.as_mut() {
                d.return_focus = prev;
            }
            cx.stop_propagation();
            return;
        }
        // Today's "new agent" chord; it has none on Linux and Windows.
        if cfg!(target_os = "macos")
            && k.key == "t"
            && k.modifiers.platform
            && k.modifiers.alt
            && self.dialog.is_none()
            && self.confirm.is_none()
        {
            self.close_settings(w, cx);
            self.tab_groups
                .update(cx, |tabs, cx| tabs.open_chat_here(w, cx));
            cx.stop_propagation();
            return;
        }
        if self.scripts.prompt.is_some() {
            self.script_prompt_key(e, w, cx);
            cx.stop_propagation();
            return;
        }
        if self.dialog.is_none() && self.confirm.is_none() && self.settings.page.is_some() {
            self.settings_key(e, w, cx);
            return;
        }
        if self.dialog.is_none() {
            if self.confirm.is_some() && k.key == "escape" {
                let busy = matches!(
                    self.confirm.as_ref(),
                    Some(crate::confirm::ConfirmDialog::RemoveWorkspace { busy: true, .. })
                );
                if !busy {
                    self.confirm = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            return;
        }
        let Some(query) = self.dialog.as_ref().map(|d| d.query.clone()) else {
            return;
        };
        let chat = usize::from(self.palette_offers_chat(&query, cx));
        let Some(d) = self.dialog.as_mut() else {
            return;
        };
        if d.busy {
            cx.stop_propagation();
            return;
        }
        match k.key.as_str() {
            "tab" if d.git => {
                let step = if k.modifiers.shift { 2 } else { 1 };
                d.field = (d.field + step) % 3;
                let idx = d.field;
                if let Some(fields) = &d.fields {
                    orca_ui::text_field::focus_field(&fields[idx], w, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }
            "escape" => {
                self.close_dialog(w, cx);
                cx.stop_propagation();
            }
            "down" if !d.create => {
                let tree = &self.sidebar_model.read(cx).tree;
                let len = rank_projects(&d.query, &tree.workspaces, &tree.projects).len() + chat;
                d.selected = (d.selected + 1).min(len.saturating_sub(1));
                cx.stop_propagation();
                cx.notify();
            }
            "up" if !d.create => {
                d.selected = d.selected.saturating_sub(1);
                cx.stop_propagation();
                cx.notify();
            }
            "enter" => {
                self.submit(w, cx);
                cx.stop_propagation();
            }
            // All editing keys (typing, caret, selection, undo, paste, IME) go to the focused TextField.
            _ => {}
        }
    }
    fn submit(&mut self, w: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(d) = self.dialog.as_mut() else {
            return;
        };
        if !d.create {
            let (query, selected) = (d.query.clone(), d.selected);
            let tree = &self.sidebar_model.read(cx).tree;
            let len = rank_projects(&query, &tree.workspaces, &tree.projects).len();
            if selected == len && self.palette_offers_chat(&query, cx) {
                self.close_dialog(w, cx);
                self.tab_groups
                    .update(cx, |tabs, cx| tabs.open_chat_here(w, cx));
                return;
            }
        }
        let Some(d) = self.dialog.as_mut() else {
            return;
        };
        let model = self.sidebar_model.read(cx);
        let id = if d.create {
            if d.busy {
                return;
            }
            d.busy = true;
            let (path, base, name, git) = (d.query.clone(), d.base.clone(), d.name.clone(), d.git);
            let root = self.catalog_path.clone();
            let alias = d.host.checked_sub(1).and_then(|i| d.hosts.get(i)).cloned();
            cx.spawn_in(w, async move |weak, cx| {
                let data = root.clone();
                // A local worktree's scripts are agreed before anything is created.
                let planned = match (&data, git && alias.is_none()) {
                    (Ok(data), true) => {
                        let (data, path) = (data.clone(), path.clone());
                        cx.background_executor()
                            .spawn(async move { scripts::create::plan(&data, &path) })
                            .await
                    }
                    _ => Ok(None),
                };
                let answered = match (planned, &data) {
                    (Ok(plan), Ok(data)) => {
                        scripts::flow::before_create(&weak, cx, data.clone(), plan).await
                    }
                    (Ok(_), Err(e)) => Err(e.clone()),
                    (Err(e), _) => Err(e),
                };
                let (result, answer) = match answered {
                    Ok(Some(answer)) => {
                        let opened = answer.plan.as_ref().map(|p| p.store.clone());
                        let result = cx
                            .background_executor()
                            .spawn(async move {
                                let git = git.then_some((base.as_str(), name.as_str()));
                                let root = root?;
                                match alias {
                                    Some(a) => crate::remote::create(&root, &a, &path, git),
                                    None => catalog::create_with(&root, &path, git, opened),
                                }
                            })
                            .await;
                        (result, Some(answer))
                    }
                    Ok(None) => {
                        let _ = weak.update(cx, |shell, cx| {
                            if let Some(d) = shell.dialog.as_mut() {
                                d.busy = false;
                                d.focus_pending = Some(d.field);
                                cx.notify();
                            }
                        });
                        return;
                    }
                    Err(e) => (Err(e), None),
                };
                let created = result.as_ref().ok().cloned();
                let _ = cx.update(|w, cx| {
                    let _ = weak.update(cx, |shell, cx| {
                        cx.notify();
                        let record = match result {
                            Ok(r) => r,
                            Err(e) => {
                                if let Some(d) = shell.dialog.as_mut() {
                                    d.busy = false;
                                    d.error = e;
                                }
                                return;
                            }
                        };
                        let id = record.id.clone();
                        let host_id = record.host_id.clone();
                        let host = host_id.as_ref();
                        let kind = record.host_kind;
                        shell.sidebar_model.update(cx, |m, cx| {
                            if !m.tree.hosts.iter().any(|h| h.id == host) {
                                m.tree.hosts.push(HostRecord {
                                    id: host.to_owned().into(),
                                    kind,
                                    name: host.to_owned().into(),
                                    connected: true,
                                });
                            }
                            if !m.tree.projects.iter().any(|p| p.id == record.project_id) {
                                let name =
                                    crate::data_source::file_name_tail(record.project_id.as_ref())
                                        .unwrap_or_else(|| record.project_id.to_string());
                                m.tree.projects.push(ProjectRecord {
                                    id: record.project_id.clone(),
                                    host_id: host.to_owned().into(),
                                    name: name.into(),
                                    collapsed: false,
                                });
                            }
                            m.tree.workspaces.push(record.clone());
                            m.row_states.insert(
                                id.clone(),
                                cx.new(|_| WorkspaceRowState {
                                    record,
                                    selected: false,
                                    tick_count: 0,
                                }),
                            );
                            m.flat_rows.update(cx, |rows, cx| {
                                *rows = m.tree.flatten();
                                cx.notify();
                            });
                            cx.notify();
                        });

                        (shell.select)(id, w, cx);
                        shell.dialog = None;
                        shell.restore_focus(None, w, cx);
                    });
                });
                if let (Some(record), Some(answer), Ok(data)) = (created, answer, data) {
                    let launch =
                        scripts::flow::after_create(&weak, cx, data, record.clone(), answer).await;
                    let _ = cx.update(|w, cx| {
                        let _ = weak.update(cx, |shell, cx| match launch {
                            Ok(launch) => {
                                let opened = shell.tab_groups.update(cx, |tabs, cx| {
                                    tabs.open_launch(&record, &launch, w, cx)
                                });
                                if !opened {
                                    let gone = "Its tabs are not open.".to_owned();
                                    shell.scripts_failed(gone, w, cx);
                                }
                            }
                            Err(e) => shell.scripts_failed(e, w, cx),
                        });
                    });
                }
            })
            .detach();
            cx.notify();
            return;
        } else {
            let items = &model.tree.workspaces;
            let Some(&i) = rank_projects(&d.query, items, &model.tree.projects).get(d.selected)
            else {
                return;
            };
            items[i].id.clone()
        };
        let switched = self.sidebar_model.read(cx).active_workspace_id.as_ref() != Some(&id);
        (self.select)(id, w, cx);
        // The saved focus belongs to the workspace the palette was opened from.
        if switched && let Some(d) = self.dialog.as_mut() {
            d.return_focus = None;
        }
        self.close_dialog(w, cx);
    }
    pub(crate) fn overlay(
        &mut self,
        t: &OrcaTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.dialog.as_ref()?;
        self.ensure_dialog_fields(cx);
        let d = self.dialog.as_mut()?;
        if let Some(idx) = d.focus_pending.take() {
            if d.return_focus.is_none() {
                d.return_focus = window.focused(cx);
            }
            if let Some(fields) = &d.fields {
                orca_ui::text_field::focus_field(&fields[idx], window, cx);
            }
        }
        if let Some(fields) = &d.fields {
            for (i, field) in fields.iter().enumerate() {
                field.update(cx, |f, cx| f.set_disabled(d.busy, cx));
                if d.create && i == 0 {
                    let placeholder = if d.git {
                        "Repository path"
                    } else {
                        "Folder path"
                    };
                    field.update(cx, |f, _| f.set_placeholder(placeholder));
                }
            }
        }
        let d = self.dialog.as_ref()?;
        let cancel = div()
            .id("cancel-workspace")
            .child(
                Button::new("cancel-btn", "Cancel")
                    .variant(ButtonVariant::Ghost)
                    .build(t),
            )
            .on_click(cx.listener(|s, _, w, cx| {
                if !s.dialog.as_ref().is_some_and(|d| d.busy) {
                    s.close_dialog(w, cx);
                }
            }));
        let mut footer = div()
            .flex()
            .justify_end()
            .items_center()
            .gap_2()
            .child(cancel);
        let mut panel = Surface::new(if d.create {
            "New workspace"
        } else {
            "Jump to workspace"
        })
        .width(580.);
        if d.create {
            let mut modes = div().flex().gap_2();
            for (git, label) in [(false, "Folder"), (true, "Git worktree")] {
                modes = modes.child({
                    let el = div()
                        .id(("mode", git as usize))
                        .relative()
                        .child(
                            Button::new(
                                label,
                                if git == d.git {
                                    format!("✓ {label}")
                                } else {
                                    label.to_owned()
                                },
                            )
                            .selected(git == d.git)
                            .variant(if git == d.git {
                                ButtonVariant::Secondary
                            } else {
                                ButtonVariant::Outline
                            })
                            .build(t),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(d) = s.dialog.as_mut()
                                && !d.busy
                            {
                                d.git = git;
                                d.field = 0;
                                d.error.clear();
                                cx.notify()
                            }
                        }));
                    #[cfg(feature = "gate")]
                    let el = el.child(crate::gate_bounds::probe(format!("mode-{}", git as usize)));
                    el
                });
            }
            let current = d
                .hosts
                .get(d.host.wrapping_sub(1))
                .map_or("Local".to_owned(), |s| format!("SSH · {s}"));
            let mut picker = div().flex().items_center().gap_2().child("Host");
            for (next, label) in [(false, "‹"), (true, "›")] {
                if next {
                    picker = picker.child(current.clone());
                }
                picker = picker.child(
                    div()
                        .id(("host", next as usize))
                        .child(
                            Button::new(label, label)
                                .variant(ButtonVariant::Outline)
                                .build(t),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(d) = s.dialog.as_mut()
                                && !d.busy
                            {
                                let n = d.hosts.len() + 1;
                                d.host = (d.host + if next { 1 } else { n - 1 }) % n;
                                d.error.clear();
                                cx.notify();
                            }
                        })),
                );
            }
            panel = panel.child(picker).child(modes).child(
                div()
                    .text_color(t.muted_foreground())
                    .text_size(px(t.styleguide.subtext_font_px))
                    .child("WSL is unavailable in this build. SSH aliases require a verified host key."),
            );
            for i in 0..if d.git { 3 } else { 1 } {
                let field_el = d.fields.as_ref().map(|f| f[i].clone());
                panel = panel.child({
                    let el = div()
                        .id(("field", i))
                        .relative()
                        .children(field_el)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |s, _, w, cx| {
                                if let Some(d) = s.dialog.as_mut() {
                                    d.field = i;
                                    if let Some(fields) = &d.fields {
                                        orca_ui::text_field::focus_field(&fields[i], w, cx);
                                    }
                                    cx.notify();
                                }
                            }),
                        );
                    #[cfg(feature = "gate")]
                    let el = el.child(crate::gate_bounds::probe(format!("field-{i}")));
                    el
                });
            }
            if !d.error.is_empty() {
                panel = panel.child(d.error.clone());
            }
            footer = footer.child({
                let el = div()
                    .id("create")
                    .relative()
                    .child(
                        Button::new(
                            "submit",
                            if d.busy {
                                "Saving…"
                            } else if d.git {
                                "Create worktree"
                            } else {
                                "Add folder"
                            },
                        )
                        .disabled(d.busy)
                        .trailing(ShortcutKeyCombo::new(["Enter"]).build(t))
                        .build(t),
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.submit(w, cx)));
                #[cfg(feature = "gate")]
                let el = el.child(crate::gate_bounds::probe("create"));
                el
            });
        } else {
            let search_field = d.fields.as_ref().map(|f| f[0].clone());
            panel = panel.child(div().w_full().children(search_field));
            let tree = &self.sidebar_model.read(cx).tree;
            let items = &tree.workspaces;
            let results = rank_projects(&d.query, items, &tree.projects);
            let found = results.len();
            let offers_chat = self.palette_offers_chat(&d.query, cx);
            if results.is_empty() && !offers_chat {
                panel = panel.child("No matching workspaces");
            }
            let pattern =
                Pattern::parse(d.query.trim(), CaseMatching::Ignore, Normalization::Smart);
            let mut matcher = Matcher::new(Config::DEFAULT);
            for (n, i) in results.into_iter().enumerate() {
                let mut info = format!(
                    "{} · {}",
                    project(&items[i], &tree.projects),
                    items[i].branch.as_deref().unwrap_or("Folder")
                );
                if !d.query.is_empty()
                    && let Some(path) = items[i].path.as_deref()
                    && pattern
                        .score(Utf32Str::new(&info, &mut Vec::new()), &mut matcher)
                        .is_none()
                    && pattern
                        .score(Utf32Str::new(path, &mut Vec::new()), &mut matcher)
                        .is_some()
                {
                    info = format!("{info} · {path}");
                }
                let mut row = div()
                    .id(("match", i))
                    .cursor_pointer()
                    .p(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(t.styleguide.sidebar_row_font_px))
                    .child(icon_sm(
                        if items[i].kind.is_folder() {
                            LucideIcon::Folder
                        } else {
                            LucideIcon::GitBranch
                        },
                        t.muted_foreground(),
                    ))
                    .child(highlight(&items[i].name, &pattern, &mut matcher, t))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_color(t.muted_foreground())
                            .truncate()
                            .child(highlight(&info, &pattern, &mut matcher, t)),
                    )
                    .child(
                        Badge::new(items[i].host_id.clone())
                            .variant(orca_ui::primitives::BadgeVariant::HostContext)
                            .build(t),
                    )
                    .child(match items[i].agent_status {
                        AgentStatus::Idle => "Idle",
                        AgentStatus::Working { .. } => "Working",
                        AgentStatus::Failed => "Failed",
                        AgentStatus::NeedsAttention => "Attention",
                    });
                if n == d.selected {
                    row = row.bg(t.tab_active());
                }
                panel = panel.child(row.on_click(cx.listener(move |s, _, w, cx| {
                    if let Some(d) = s.dialog.as_mut() {
                        d.selected = n;
                        s.submit(w, cx);
                    }
                })));
            }
            if offers_chat {
                let mut row = div()
                    .id("palette-new-chat")
                    .relative()
                    .cursor_pointer()
                    .p(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(t.styleguide.sidebar_row_font_px))
                    .child(icon_sm(LucideIcon::Sparkles, t.muted_foreground()))
                    .child("New Chat");
                if d.selected == found {
                    row = row.bg(t.tab_active());
                }
                let row = row.on_click(cx.listener(move |s, _, w, cx| {
                    if let Some(d) = s.dialog.as_mut() {
                        d.selected = found;
                        s.submit(w, cx);
                    }
                }));
                #[cfg(feature = "gate")]
                let row = row.child(crate::gate_bounds::probe("palette-new-chat"));
                panel = panel.child(row);
            }
        }
        Some(
            div()
                .absolute()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.55))
                .flex()
                .justify_center()
                .items_start()
                .pt(px(80.))
                .child(panel.footer(footer).build(t))
                .into_any_element(),
        )
    }
}

fn highlight(
    text: &str,
    pattern: &Pattern,
    matcher: &mut Matcher,
    t: &OrcaTheme,
) -> gpui::StyledText {
    let mut indices = Vec::new();
    pattern.indices(Utf32Str::new(text, &mut Vec::new()), matcher, &mut indices);
    indices.sort_unstable();
    indices.dedup();
    let style = gpui::HighlightStyle {
        color: Some(t.primary_foreground()),
        background_color: Some(t.primary()),
        ..Default::default()
    };
    let ranges = text
        .char_indices()
        .enumerate()
        .filter(|(i, _)| indices.binary_search(&(*i as u32)).is_ok())
        .map(|(_, (start, c))| (start..start + c.len_utf8(), style));
    gpui::StyledText::new(text.to_owned()).with_highlights(ranges)
}
