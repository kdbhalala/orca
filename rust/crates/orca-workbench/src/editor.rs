use crate::{catalog, remote, tab_bar::TabGroupTreeView, tab_groups::WorkbenchTabKind};
use gpui::{AppContext, Context, SharedString};
use orca_core::ids::HostId;
use orca_editor::{Editor, Storage};
use std::{path::PathBuf, sync::Arc};

pub(crate) struct File {
    pub(crate) root: Option<SharedString>,
    pub(crate) path: PathBuf,
    pub(crate) host: Option<SharedString>,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
impl File {
    pub(crate) fn snapshot(&self, host: &str) -> Result<Vec<u8>, String> {
        catalog::runtime()?.block_on(async {
            let client = self.ssh(host).await?;
            let s = client.sftp().await.map_err(err)?;
            let dest = s
                .workspace_file(
                    self.root.as_deref().ok_or("Missing workspace")?,
                    self.path.to_str().ok_or("Invalid SSH path")?,
                )
                .await
                .map_err(err)?;
            let m = s.metadata(&dest).await.map_err(err)?;
            if !m.is_regular() || m.size.is_none_or(|n| n > 10_000_000) {
                return Err("Expected a regular workspace file under 10 MB".into());
            }
            s.read_file(&dest).await.map_err(err)
        })
    }
    async fn ssh(&self, host: &str) -> Result<Arc<orca_ssh::SshClient>, String> {
        let alias = HostId::parse(host)
            .map_err(err)?
            .ssh_target_id()
            .ok_or("Invalid SSH host")?;
        remote::editor_client(&alias).await
    }
}
impl Storage for File {
    fn read(&self) -> Result<Vec<u8>, String> {
        let Some(host) = &self.host else {
            return std::fs::read(&self.path).map_err(err);
        };
        catalog::runtime()?.block_on(async {
            let client = self.ssh(host).await?;
            client
                .sftp()
                .await
                .map_err(err)?
                .read_file(self.path.to_str().ok_or("Invalid SSH path")?)
                .await
                .map_err(err)
        })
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
    ) {
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let id = self.layout.add_tab(
            self.layout.focused_group_id,
            workspace,
            title.into(),
            WorkbenchTabKind::Editor,
        );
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
        self.editors.insert(id, editor.clone());
        self.attach_tab_view(id, editor.into());
        cx.notify()
    }
}
