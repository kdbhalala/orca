use crate::*;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use orca_ui::OrcaTheme;

pub fn rank(query: &str, items: &[WorkspaceRecord]) -> Vec<usize> {
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();
    let q = query.trim().to_lowercase();
    let pattern = Pattern::parse(&q, CaseMatching::Ignore, Normalization::Smart);
    let mut hits = Vec::new();
    for (i, item) in items.iter().enumerate().filter(|(_, w)| !w.archived) {
        if let Some(score) = pattern.score(Utf32Str::new(&item.name, &mut buf), &mut matcher) {
            let prefix = item
                .name
                .get(..q.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(&q));
            hits.push((
                std::cmp::Reverse((prefix && item.name.len() == q.len(), prefix, score)),
                i,
            ));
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
    host: usize,
    error: String,
}
impl WorkbenchShell {
    pub fn open_dialog(&mut self, create: bool, cx: &mut Context<Self>) {
        self.dialog = Some(Dialog {
            create,
            ..Default::default()
        });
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
                k.modifiers.control
            }
        {
            self.open_dialog(false, cx);
            cx.stop_propagation();
            return;
        }
        let Some(d) = self.dialog.as_mut() else {
            return;
        };
        cx.stop_propagation();
        match k.key.as_str() {
            "escape" => self.dialog = None,
            "down" => d.selected = (d.selected + 1).min(11),
            "up" => d.selected = d.selected.saturating_sub(1),
            "enter" => self.submit(w, cx),
            "backspace" => {
                d.query.pop();
                d.selected = 0;
            }
            _ => {
                if let Some(c) = &k.key_char {
                    d.query.push_str(c);
                    d.selected = 0;
                }
            }
        }
        cx.notify();
    }
    fn submit(&mut self, w: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(d) = self.dialog.as_mut() else {
            return;
        };
        let model = self.sidebar_model.read(cx);
        let id = if d.create {
            let (host, path) = if d.host == 0 {
                ("local", d.query.trim())
            } else {
                let Some((host, path)) = d.query.trim().split_once(':') else {
                    d.error = "Specify a host and path".into();
                    return;
                };
                if host.is_empty() {
                    d.error = "Missing host".into();
                    return;
                }
                (host, path)
            };
            let host_key = if d.host == 0 {
                "local".to_string()
            } else {
                format!("{}:{host}", ["local", "ssh", "wsl"][d.host])
            };
            let kind = [HostKind::Local, HostKind::Ssh, HostKind::Wsl][d.host];
            if path.is_empty()
                || (d.host == 0
                    && (!std::path::Path::new(path).is_absolute()
                        || !std::path::Path::new(path).is_dir()))
            {
                d.error = "Enter an existing absolute folder path".into();
                return;
            }
            let id = format!("{host_key}::{path}");
            let git = d.host == 0 && std::path::Path::new(path).join(".git").exists();
            let name = path
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(path);
            let folder = orca_core::models::workspace::FolderWorkspace {
                id: id.clone(),
                name: name.into(),
                folder_path: path.into(),
                project_group_id: host.into(),
                project_id: None,
                connection_id: (d.host != 0).then(|| Some(host.into())),
                execution_host_id: None,
                is_archived: false,
                is_unread: false,
                is_pinned: false,
                extra: Default::default(),
            };
            let created = if git {
                self.registry.create_worktree(
                    &id,
                    serde_json::json!({"name":name,"path":path}),
                    None,
                )
            } else {
                self.registry.create_folder_workspace(folder)
            };
            if created.is_err() {
                d.error = "Workspace already exists".into();
                return;
            }
            let host = host_key.as_str();
            let id = SharedString::from(id);
            let record = WorkspaceRecord {
                id: id.clone(),
                host_id: host.to_owned().into(),
                host_kind: kind,
                project_id: host.to_owned().into(),
                name: name.to_owned().into(),
                path: Some(path.to_owned().into()),
                kind: if git {
                    WorkspaceEntryKind::GitWorktree
                } else {
                    WorkspaceEntryKind::Folder
                },
                branch: None,
                git_summary: None,
                unread_count: 0,
                pinned: false,
                archived: false,
                agent_status: Default::default(),
            };
            self.sidebar_model.update(cx, |m, cx| {
                if !m.tree.hosts.iter().any(|h| h.id == host) {
                    m.tree.hosts.push(HostRecord {
                        id: host.to_owned().into(),
                        kind,
                        name: host.to_owned().into(),
                        connected: kind == HostKind::Local,
                    });
                }
                if !m.tree.projects.iter().any(|p| p.id == host) {
                    m.tree.projects.push(ProjectRecord {
                        id: host.to_owned().into(),
                        host_id: host.to_owned().into(),
                        name: "Workspaces".into(),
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
            id
        } else {
            let items = &model.tree.workspaces;
            let Some(&i) = rank(&d.query, items).get(d.selected) else {
                return;
            };
            items[i].id.clone()
        };
        (self.select)(id, w, cx);
        self.dialog = None;
        cx.notify();
    }
    pub(crate) fn overlay(&self, t: &OrcaTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.dialog.as_ref()?;
        let mut panel = div()
            .flex()
            .flex_col()
            .w(px(470.))
            .gap(px(8.))
            .p(px(16.))
            .bg(t.background())
            .border_1()
            .border_color(t.sidebar_border())
            .rounded(px(t.radii().shell_card))
            .child(if d.create {
                "New workspace"
            } else {
                "Jump to workspace"
            });
        if d.create {
            let mut hosts = div().flex().gap(px(12.));
            for (i, name) in ["Local", "SSH", "WSL"].into_iter().enumerate() {
                hosts = hosts.child(
                    div()
                        .id(("host", i))
                        .cursor_pointer()
                        .text_color(if d.host == i {
                            t.foreground()
                        } else {
                            t.muted_foreground()
                        })
                        .child(name)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(d) = s.dialog.as_mut() {
                                d.host = i;
                                cx.notify();
                            }
                        })),
                );
            }
            panel = panel.child(hosts);
        }
        panel = panel.child(
            div()
                .p(px(8.))
                .bg(t.shell_frame())
                .child(if d.query.is_empty() {
                    if d.create {
                        [
                            "Folder or worktree path",
                            "SSH connection ID:/path",
                            "WSL distribution:/path",
                        ][d.host]
                            .to_string()
                    } else {
                        "Search workspaces".to_string()
                    }
                } else {
                    d.query.clone()
                }),
        );
        if d.create {
            panel = panel.child(d.error.clone()).child(
                div()
                    .id("create")
                    .cursor_pointer()
                    .child("Add workspace")
                    .on_click(cx.listener(|s, _, w, cx| s.submit(w, cx))),
            );
        } else {
            let items = &self.sidebar_model.read(cx).tree.workspaces;
            for (n, i) in rank(&d.query, items).into_iter().enumerate() {
                let mut row = div()
                    .id(("match", i))
                    .cursor_pointer()
                    .p(px(6.))
                    .child(items[i].name.clone());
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
        }
        Some(
            div()
                .absolute()
                .size_full()
                .occlude()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(80.))
                .child(panel)
                .into_any_element(),
        )
    }
}
