use crate::{
    tab_bar::TabGroupTreeView,
    tab_groups::{TabGroupLayout, WorkbenchTab, WorkbenchTabKind},
    tab_spawn::{default_shell_dir, make_split_for_dir, spawn_shell_or_error},
};
use gpui::{App, AppContext, Context, SharedString, Window};
use orca_state::PaneLayoutNode as Node;
use orca_terminal::is_plain_local_path;
use orca_terminal_view::{
    SplitAxis, SplitLayout, SplitNode, SplitTerminalView, TerminalSession, TerminalView,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
type Saved = BTreeMap<String, Workspace>;
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
struct Workspace {
    active: Option<u64>,
    tabs: Vec<Tab>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    chats: Vec<Chat>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
struct Chat {
    id: u64,
    /// The stored chat it shows; a new one has none yet.
    session: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
struct Tab {
    id: u64,
    tree: Node,
    focus: u64,
    panes: BTreeMap<u64, Pane>,
    agent: bool,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
struct Pane {
    cwd: PathBuf,
    instance: Option<String>,
    session: Option<u64>,
}
#[derive(Serialize, Deserialize)]
struct Layout {
    version: u32,
    workspaces: Saved,
}
fn encode(n: &SplitNode) -> Node {
    match n {
        SplitNode::Leaf(id) => Node::Leaf {
            leaf_id: id.to_string(),
        },
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => Node::Split {
            direction: match axis {
                SplitAxis::Horizontal => "horizontal",
                SplitAxis::Vertical => "vertical",
            }
            .into(),
            ratio: Some((*ratio).into()),
            first: Box::new(encode(first)),
            second: Box::new(encode(second)),
        },
    }
}
fn decode(n: &Node) -> Option<SplitNode> {
    Some(match n {
        Node::Leaf { leaf_id } => SplitNode::Leaf(leaf_id.parse().ok()?),
        Node::Split {
            direction,
            ratio,
            first,
            second,
        } => SplitNode::Split {
            axis: match direction.as_str() {
                "horizontal" => SplitAxis::Horizontal,
                "vertical" => SplitAxis::Vertical,
                _ => return None,
            },
            ratio: ratio.unwrap_or(0.5).clamp(0.12, 0.88) as f32,
            first: Box::new(decode(first)?),
            second: Box::new(decode(second)?),
        },
    })
}
fn valid(l: &Layout) -> bool {
    l.version == 1
        && l.workspaces.values().all(|ws| {
            let mut ids = HashSet::new();
            let chats = ws
                .chats
                .iter()
                .all(|c| c.id < u64::MAX - 1 && ids.insert(c.id));
            chats
                && ws.tabs.iter().all(|t| {
                    let Some(root) = decode(&t.tree) else {
                        return false;
                    };
                    let mut leaves = SplitLayout {
                        root,
                        focused: t.focus,
                    }
                    .pane_ids();
                    leaves.sort_unstable();
                    ids.insert(t.id)
                        && t.id < u64::MAX - 1
                        && t.panes.contains_key(&t.focus)
                        && leaves.into_iter().eq(t.panes.keys().copied())
                        && t.panes.iter().all(|(id, p)| {
                            *id < u64::MAX - 1
                                && match (&p.instance, p.session) {
                                    (None, None) => true,
                                    (Some(name), Some(id)) => !name.is_empty() && id > 0,
                                    _ => false,
                                }
                        })
                })
        })
}
/// A saved folder outside the workspace must be a plain local path, never a network share.
fn restorable(cwd: &Path, root: Option<&Path>) -> bool {
    cwd.is_absolute()
        && (cwd.to_str().is_some_and(is_plain_local_path)
            || root.is_some_and(|root| cwd.starts_with(root)))
}
fn load(path: &Path) -> io::Result<Option<Saved>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if let Ok(l) = serde_json::from_slice::<Layout>(&bytes)
        && valid(&l)
    {
        return Ok(Some(l.workspaces));
    }
    let backup = tempfile::Builder::new()
        .prefix("terminal-layout-invalid-")
        .tempfile_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?
        .into_temp_path();
    fs::rename(path, &backup)?;
    backup.keep().map_err(io::Error::other)?;
    Ok(None)
}
fn save(path: &Path, saved: Saved) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(windows)]
    orca_rpc::secure(tmp.path())?;
    serde_json::to_writer(
        &mut tmp,
        &Layout {
            version: 1,
            workspaces: saved,
        },
    )?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
pub(crate) struct Restart {
    pending: Saved,
    latest: Arc<Mutex<Option<Saved>>>,
    wake: mpsc::SyncSender<()>,
    flush: mpsc::Sender<mpsc::Sender<()>>,
    observed: HashSet<gpui::EntityId>,
}
impl TabGroupTreeView {
    pub fn enable_restart(&mut self, root: &Path, cx: &mut Context<Self>) {
        let path = root.join("terminal-layout.json");
        let Ok(pending) = load(&path) else { return };
        if let Some(saved) = &pending {
            let keep = saved
                .values()
                .flat_map(|ws| &ws.tabs)
                .flat_map(|t| t.panes.values())
                .filter_map(|p| p.instance.as_deref().zip(p.session))
                .collect();
            TerminalSession::reconcile_desktop(keep);
        }
        let pending = pending.unwrap_or_default();
        let latest = Arc::new(Mutex::new(None));
        let slot = latest.clone();
        let (wake, rx) = mpsc::sync_channel(1);
        let (flush, done) = mpsc::channel::<mpsc::Sender<()>>();
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                let ack = loop {
                    if let Ok(a) = done.try_recv() {
                        break Some(a);
                    }
                    if rx.recv_timeout(Duration::from_millis(160)).is_err() {
                        break done.try_recv().ok();
                    }
                };
                let item = slot.lock().ok().and_then(|mut s| s.take());
                if let Some(data) = item
                    && let Err(e) = save(&path, data)
                {
                    eprintln!("Cannot save terminal layout: {e}")
                }
                if let Some(a) = ack {
                    let _ = a.send(());
                }
            }
        });
        self.restart = Some(Restart {
            pending,
            latest,
            wake,
            flush,
            observed: HashSet::new(),
        });
        cx.observe_self(|this, cx| {
            if let Some(r) = &mut this.restart {
                for view in this.terminal_views.values() {
                    if r.observed.insert(view.entity_id()) {
                        cx.observe(view, |t, _, cx| t.save_layout(cx, false))
                            .detach();
                    }
                }
            }
            this.save_layout(cx, false)
        })
        .detach();
    }
    pub(crate) fn save_layout(&self, cx: &App, flush: bool) {
        let Some(r) = &self.restart else { return };
        if TerminalSession::daemon_unavailable() {
            return;
        }
        let mut saved = r.pending.clone();
        for (key, layout, views, agents, custom) in std::iter::once((
            self.active_workspace.as_deref().unwrap_or("local"),
            &self.layout,
            &self.terminal_views,
            &self.agent_labels,
            &self.custom_views,
        ))
        .chain(self.workspace_states.iter().map(|(k, v)| {
            (
                k.as_ref(),
                &v.layout,
                &v.terminal_views,
                &v.agent_labels,
                &v.custom_views,
            )
        })) {
            let mut tabs = vec![];
            let mut chats = vec![];
            let mut groups = layout.groups.values().collect::<Vec<_>>();
            groups.sort_by_key(|g| g.id);
            for tab in groups.into_iter().flat_map(|g| &g.tabs) {
                if let Some(view) = custom.get(&tab.id)
                    && let Ok(chat) = view.clone().downcast::<crate::chat::ChatView>()
                {
                    chats.push(Chat {
                        id: tab.id,
                        session: chat.read(cx).session.clone(),
                    });
                }
                let Some(view) = views.get(&tab.id) else {
                    continue;
                };
                let split = view.read(cx);
                let l = split.layout();
                let mut panes = BTreeMap::new();
                let mut local = false;
                for id in l.pane_ids() {
                    if let Some(v) = split.pane_view(id) {
                        let s = v.read(cx).session();
                        let live = s.daemon_identity();
                        local |= live.is_some() || s.initial_cwd.is_some();
                        let cwd = s
                            .cwd()
                            .filter(|p| is_plain_local_path(p))
                            .map(PathBuf::from)
                            .filter(|p| p.is_absolute())
                            .or_else(|| live.map(|(_, _, cwd)| cwd.into()))
                            .or_else(|| s.initial_cwd.clone())
                            .unwrap_or_else(default_shell_dir);
                        panes.insert(
                            id,
                            Pane {
                                cwd,
                                instance: live.map(|(name, _, _)| name.into()),
                                session: live.map(|(_, id, _)| id),
                            },
                        );
                    }
                }
                if local && panes.len() == l.pane_count() {
                    tabs.push(Tab {
                        id: tab.id,
                        tree: encode(&l.root),
                        focus: l.focused,
                        panes,
                        agent: agents.contains_key(&tab.id),
                    });
                }
            }
            if tabs.is_empty() && chats.is_empty() {
                // A workspace whose tabs were all closed restores none of them.
                if key == self.active_workspace.as_deref().unwrap_or("local") {
                    saved.remove(key);
                }
            } else {
                saved.insert(
                    key.into(),
                    Workspace {
                        active: layout
                            .groups
                            .get(&layout.focused_group_id)
                            .and_then(|g| g.active_tab_id),
                        tabs,
                        chats,
                    },
                );
            }
        }
        if let Ok(mut slot) = r.latest.lock() {
            *slot = Some(saved)
        }
        let (tx, rx) = mpsc::channel();
        if flush {
            let _ = r.flush.send(tx);
        }
        let _ = r.wake.try_send(());
        if flush {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }
    pub fn bind_default_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws: SharedString = "local".into();
        self.active_workspace = Some(ws.clone());
        if self.restore_tabs(ws.clone(), None, window, cx) {
            return;
        }
        let split = make_split_for_dir(
            default_shell_dir(),
            ws,
            1,
            self.on_terminal_session.clone(),
            self.initial_shell.take(),
            true,
            cx,
        );
        self.terminal_views.insert(1, split);
        self.focus_active_terminal(window, cx);
        cx.notify();
    }
    pub(crate) fn forget_saved_workspace(&mut self, key: &str) {
        if let Some(ws) = self.restart.as_mut().and_then(|r| r.pending.remove(key)) {
            for t in ws.tabs {
                for p in t.panes.values() {
                    if let Some((instance, id)) = p.instance.as_deref().zip(p.session) {
                        TerminalSession::retire_saved(instance, id, t.agent);
                    }
                }
            }
        }
    }
    pub(crate) fn restore_tabs(
        &mut self,
        key: SharedString,
        root: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut ws) = self
            .restart
            .as_mut()
            .and_then(|r| r.pending.remove(key.as_ref()))
        else {
            return false;
        };
        if ws.tabs.is_empty() && ws.chats.is_empty() {
            return false;
        }
        let mut tabs = vec![];
        for p in ws.tabs.iter_mut().flat_map(|t| t.panes.values_mut()) {
            if !restorable(&p.cwd, root) {
                p.cwd = root.map_or_else(default_shell_dir, Path::to_path_buf);
            }
        }
        for t in ws.tabs {
            let Some(root) = decode(&t.tree) else {
                continue;
            };
            let mut views = std::collections::HashMap::new();
            for (id, p) in &t.panes {
                let session = orca_terminal_view::in_workspace(&key, || {
                    TerminalSession::restore_shell(
                        &p.cwd,
                        120,
                        36,
                        orca_terminal_view::scrollback(),
                        p.instance.as_deref().zip(p.session),
                    )
                    .unwrap_or_else(|_| spawn_shell_or_error(&default_shell_dir()))
                });
                if let Some(cb) = &self.on_terminal_session {
                    cb(&session, key.clone(), t.id, *id);
                }
                views.insert(*id, cx.new(|cx| TerminalView::new(session, cx)));
            }
            let Some(first) = views.get(&t.focus).cloned() else {
                continue;
            };
            let cwd = t.panes[&t.focus].cwd.clone();
            let cb = self.on_terminal_session.clone();
            let workspace = key.clone();
            let split = cx.new(|cx| {
                let mut split = SplitTerminalView::new(first, cx).with_session_factory(move |id| {
                    let s =
                        orca_terminal_view::in_workspace(&workspace, || spawn_shell_or_error(&cwd));
                    if let Some(cb) = &cb {
                        cb(&s, workspace.clone(), t.id, id);
                    }
                    s
                });
                split.restore_layout(
                    SplitLayout {
                        root,
                        focused: t.focus,
                    },
                    views,
                );
                split
            });
            self.terminal_views.insert(t.id, split);
            if t.agent {
                self.agent_labels.insert(t.id, "Agent".into());
            }
            tabs.push(WorkbenchTab {
                id: t.id,
                workspace_id: key.clone(),
                title: "Terminal".into(),
                kind: WorkbenchTabKind::Terminal,
                dirty: false,
                pinned: false,
                has_activity: false,
            });
        }
        for chat in &ws.chats {
            tabs.push(WorkbenchTab {
                id: chat.id,
                workspace_id: key.clone(),
                title: "Chat".into(),
                kind: WorkbenchTabKind::Chat,
                dirty: false,
                pinned: false,
                has_activity: false,
            });
        }
        // Ids grow as tabs are made, so this is the order they had.
        tabs.sort_by_key(|t| t.id);
        self.layout = TabGroupLayout::single(tabs);
        for chat in ws.chats {
            self.attach_chat(chat.id, key.clone(), chat.session, cx);
        }
        if let Some(id) = ws.active
            && let Some(group) = self.layout.groups.get_mut(&1)
        {
            group.activate(id);
        }
        self.sync_terminal_visibility(cx);
        self.focus_active_terminal(window, cx);
        cx.notify();
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_identity_and_quarantines_invalid_layout() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("layout");
        assert!(load(&path)?.is_none());
        let mut s = Saved::new();
        s.insert(
            "folder".into(),
            Workspace {
                active: Some(1),
                chats: vec![Chat {
                    id: 2,
                    session: None,
                }],
                tabs: vec![Tab {
                    id: 1,
                    focus: 4,
                    tree: encode(&SplitNode::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.5,
                        first: Box::new(SplitNode::Leaf(4)),
                        second: Box::new(SplitNode::Leaf(5)),
                    }),
                    agent: false,
                    panes: BTreeMap::from([
                        (
                            4,
                            Pane {
                                cwd: dir.path().into(),
                                instance: Some("original".into()),
                                session: Some(12),
                            },
                        ),
                        (
                            5,
                            Pane {
                                cwd: dir.path().into(),
                                instance: None,
                                session: None,
                            },
                        ),
                    ]),
                }],
            },
        );
        save(&path, s.clone())?;
        assert_eq!(load(&path)?, Some(s));
        fs::write(&path, b"{broken")?;
        assert!(load(&path)?.is_none());
        assert!(!path.exists());
        assert_eq!(
            fs::read(fs::read_dir(dir.path())?.next().unwrap()?.path())?,
            b"{broken"
        );
        Ok(())
    }
}
