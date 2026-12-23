use crate::{
    catalog, remote, remote_image, tab_bar::TabGroupTreeView, tab_groups::WorkbenchTabKind,
};
use gpui::{AppContext, Context, Entity, SharedString};
use orca_core::ids::HostId;
use orca_editor::markdown::{Open, Resources};
use orca_editor::{Editor, Storage};
use orca_os::desktop::DesktopPermit;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The default local reader, for paths on this machine.
struct Local;
impl Resources for Local {}

pub(crate) struct File {
    pub(crate) root: Option<SharedString>,
    pub(crate) path: PathBuf,
    pub(crate) host: Option<SharedString>,
}
/// Whether `path` stays under `root` after symlinks.
pub(crate) fn resolves_inside(root: &str, path: &Path) -> bool {
    matches!((path.canonicalize(), Path::new(root).canonicalize()), (Ok(p), Ok(r)) if p.starts_with(&r))
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
impl File {
    async fn ssh(&self, host: &str) -> Result<Arc<orca_ssh::SshClient>, String> {
        let alias = HostId::parse(host)
            .map_err(err)?
            .ssh_target_id()
            .ok_or("Invalid SSH host")?;
        remote::editor_client(&alias).await
    }
}
impl Resources for File {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>, String> {
        let Some(host) = &self.host else {
            // A link in the repository must not read files elsewhere.
            if path != self.path
                && !self
                    .root
                    .as_deref()
                    .is_none_or(|r| resolves_inside(r, path))
            {
                return Err("Outside the workspace".into());
            }
            return Local.read_file(path);
        };
        catalog::runtime()?.block_on(async {
            let client = self.ssh(host).await?;
            client
                .sftp()
                .await
                .map_err(err)?
                .read_workspace_file(
                    self.root.as_deref().ok_or("Missing workspace")?,
                    path.to_str().ok_or("Invalid SSH path")?,
                )
                .await
                .map_err(err)
        })
    }
    fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        // As today's preview, remote images load, but only from public addresses.
        catalog::runtime()?.block_on(remote_image::fetch(url))
    }
}
impl Storage for File {
    fn path(&self) -> Option<&Path> {
        Some(&self.path)
    }
    fn root(&self) -> Option<&Path> {
        self.root.as_deref().map(Path::new)
    }
    fn read(&self) -> Result<Vec<u8>, String> {
        if self.host.is_none() {
            return std::fs::read(&self.path).map_err(err);
        }
        self.read_file(&self.path)
    }
    fn save(&self, expected: &[u8], bytes: &[u8]) -> Result<bool, String> {
        let Some(host) = &self.host else {
            return orca_editor::save(&self.path, expected, bytes).map_err(err);
        };
        catalog::runtime()?.block_on(async {
            let client = self.ssh(host).await?;
            client
                .sftp()
                .await
                .map_err(err)?
                .replace_if_unchanged(
                    self.path.to_str().ok_or("Invalid SSH path")?,
                    self.root.as_deref().ok_or("Missing workspace")?,
                    expected,
                    bytes,
                )
                .await
                .map_err(err)
        })
    }
}
impl TabGroupTreeView {
    pub(crate) fn open_file(
        &mut self,
        path: PathBuf,
        workspace: SharedString,
        root: Option<SharedString>,
        host: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let ext = orca_editor::file_key(&path);
        let id = self.layout.add_tab(
            self.layout.focused_group_id,
            workspace.clone(),
            title.into(),
            WorkbenchTabKind::Editor,
        );
        let links = (workspace, root.clone(), host.clone());
        let editor = cx.new(|cx| {
            let local = host.is_none();
            let mut editor = Editor::open(
                Arc::new(File {
                    root,
                    path: path.clone(),
                    host,
                }),
                ext,
                cx,
            );
            if local {
                editor.watch_local(path, cx)
            }
            editor
        });
        cx.observe(&editor, move |this, editor, cx| {
            let e = editor.read(cx);
            for (&group, g) in &mut this.layout.groups {
                if let Some(tab) = g.tabs.iter_mut().find(|t| t.id == id) {
                    if e.discard {
                        this.layout.close_tab(group, id);
                        this.editors.remove(&id);
                        this.custom_views.remove(&id);
                        this.sync_terminal_visibility(cx);
                        cx.notify()
                    } else if tab.dirty != e.dirty() {
                        tab.dirty = e.dirty();
                        cx.notify()
                    }
                    break;
                }
            }
        })
        .detach();
        cx.subscribe(&editor, move |this, _, event: &Open, cx| {
            let (workspace, root, host) = links.clone();
            let escapes = |path: &Path| {
                host.is_none() && root.as_deref().is_some_and(|r| !resolves_inside(r, path))
            };
            let outside;
            let event = match event {
                Open::File(path, _) if escapes(path) => {
                    outside = Open::Outside(path.clone());
                    &outside
                }
                event => event,
            };
            match event {
                Open::File(path, anchor) => {
                    let editor =
                        this.open_file(path.clone(), workspace, root.clone(), host.clone(), cx);
                    if let Some(anchor) = anchor {
                        editor.update(cx, |e, cx| e.reveal_anchor(anchor, cx));
                    }
                }
                // Outside the workspace a link only shows the file; nothing is launched.
                Open::Outside(path) => {
                    if host.is_none()
                        && let Some(permit) = DesktopPermit::acquire()
                    {
                        orca_ui::desktop::reveal_in_file_manager(cx, permit, path);
                    }
                }
            }
        })
        .detach();
        self.editors.insert(id, editor.clone());
        self.attach_tab_view(id, editor.clone().into());
        self.sync_terminal_visibility(cx);
        cx.notify();
        editor
    }
}

#[cfg(feature = "gate")]
impl TabGroupTreeView {
    /// Opens a local file as the Files panel would, without a catalog workspace.
    pub fn gate_open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let root = path.parent().map(|p| p.display().to_string().into());
        let group = self.layout.focused_group_id;
        self.open_file(path, "local".into(), root, None, cx);
        if let Some(group) = self.layout.groups.get_mut(&group) {
            let last = group.tabs.last().map(|t| t.id);
            if let Some(last) = last {
                group.activate(last);
            }
        }
    }
}
