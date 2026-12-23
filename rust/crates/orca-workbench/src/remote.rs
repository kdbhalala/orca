use crate::{right_sidebar::RightSidebarView, right_sidebar_state::ExplorerRow, *};
use gpui::{App, AppContext as _, Entity};
use orca_core::ids::{HostId, WorktreeId};
use orca_ssh::exec_wrap::{quote_posix_shell, wrap_remote_command_for_posix_shell};
use orca_ssh::*;
use orca_state::{ProfileStateStore, WorkspaceCatalogUpdate};
use orca_terminal_view::{RemoteHost, TerminalSession, TerminalView, Uploaded};
use std::path::PathBuf;
use std::{path::Path, sync::Arc};
use tokio::sync::mpsc;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub use orca_ssh::preflight::{aliases, connect};
static SESSIONS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<SshClient>>>,
> = std::sync::LazyLock::new(Default::default);
pub(crate) async fn editor_client(alias: &str) -> Result<Arc<SshClient>, String> {
    if let Some(client) = SESSIONS
        .lock()
        .map_err(err)?
        .get(alias)
        .and_then(std::sync::Weak::upgrade)
        .filter(|c| !c.is_closed())
    {
        return Ok(client);
    }
    connect(alias).await.map(Arc::new)
}
pub(crate) async fn run(client: &SshClient, cmd: &str) -> Result<Vec<u8>, String> {
    let out = client
        .exec_output(
            cmd,
            ExecOptions {
                wrap_command: true,
                ..Default::default()
            },
        )
        .await
        .map_err(err)?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!(
            "Remote command failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}
pub fn create(
    root: &Path,
    alias: &str,
    path: &str,
    git: Option<(&str, &str)>,
) -> Result<WorkspaceRecord, String> {
    catalog::runtime()?.block_on(async {
        let client = connect(alias).await?;
        save(&client, root, alias, path, git).await
    })
}
async fn save(
    client: &SshClient,
    root: &Path,
    alias: &str,
    path: &str,
    git: Option<(&str, &str)>,
) -> Result<WorkspaceRecord, String> {
    let path = path.trim_end_matches('/');
    if !path.starts_with('/')
        || path.chars().any(char::is_control)
        || path.split('/').any(|c| matches!(c, "." | ".."))
    {
        return Err("Enter an absolute remote directory".into());
    }
    let host = HostId::to_ssh(alias);
    let group = host.as_str().to_owned();
    let store = ProfileStateStore::open_profile(root, "default")
        .await
        .map_err(err)?;
    let data = store.read_workspace_catalog().await.map_err(err)?;
    let mut rollback = None;
    let cd = format!("cd {} &&", quote_posix_shell(path));
    let (id, worktree) = if let Some((base, name)) = git {
        let (folder, branch) = orca_git::worktrees::names(name, None).map_err(err)?;
        if branch != name
            || base.starts_with('-')
            || base.is_empty()
            || base.chars().any(char::is_whitespace)
        {
            return Err("Invalid branch or base".into());
        }
        let parent = path.rsplit_once('/').ok_or("Missing parent")?.0;
        let dst = format!("{parent}/{folder}");
        let id = WorktreeId::compose(&format!("{group}:{path}"), &dst)
            .as_str()
            .to_owned();
        if data.worktree_meta.contains_key(&id) {
            return Err("Workspace already exists".into());
        }
        let oid = run(
            client,
            &format!(
                "{cd} test -e .git && git rev-parse --verify {}",
                quote_posix_shell(&format!("{base}^{{commit}}"))
            ),
        )
        .await?;
        let oid = std::str::from_utf8(&oid).map_err(err)?.trim();
        if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid revision".into());
        }
        let d = quote_posix_shell(&dst);
        let reference = quote_posix_shell(&format!("refs/heads/{branch}"));
        run(
            client,
            &format!(
                "{cd} test ! -e {d} && test ! -L {d} && git worktree add -b {} -- {d} {oid}",
                quote_posix_shell(&branch)
            ),
        )
        .await?;
        rollback = Some(format!(
            "{cd} ref=$(git -C {d} symbolic-ref HEAD) && test \"$ref\" = {reference} && head=$(git -C {d} rev-parse HEAD) && test \"$head\" = {oid} && state=$(git -C {d} status --porcelain --ignored --untracked-files=all --ignore-submodules=none) && test -z \"$state\" && git worktree remove -- {d} && trees=$(git worktree list --porcelain) && command -v grep >/dev/null && ! printf '%s\\n' \"$trees\" | grep -Fx -- \"branch \"{reference} && git update-ref --no-deref -d {reference} {oid}"
        ));
        (id, Some((name, branch)))
    } else {
        run(client, &format!("{cd} test -r .")).await?;
        (format!("{group}::{path}"), None)
    };
    let saved = store
        .update_workspace_catalog(|data| {
            let mut update = WorkspaceCatalogUpdate::default();
            if let Some((name, branch)) = &worktree {
                if data.worktree_meta.contains_key(&id) {
                    return Err("Workspace already exists".to_owned());
                }
                data.worktree_meta.insert(
                    id.clone(),
                    serde_json::json!({"displayName":name,"branch":branch,"hostId":group}),
                );
                update.worktree_meta = Some(data.worktree_meta.clone());
            } else {
                if data.folder_workspaces.iter().any(|f| f.id == id) {
                    return Err("Folder already exists".into());
                }
                data.folder_workspaces
                    .push(orca_core::models::workspace::FolderWorkspace {
                        id: id.clone(),
                        name: path.rsplit('/').next().ok_or("Invalid folder")?.into(),
                        folder_path: path.into(),
                        project_group_id: group.clone(),
                        project_id: None,
                        connection_id: None,
                        execution_host_id: Some(Some(host.clone())),
                        is_archived: false,
                        is_unread: false,
                        is_pinned: false,
                        extra: Default::default(),
                    });
                update.folder_workspaces = Some(data.folder_workspaces.clone());
            }
            Ok(update)
        })
        .await
        .map_err(err)
        .and_then(|changed| changed);
    let data = match saved {
        Ok(data) => data,
        Err(e) => {
            if let Some(cmd) = rollback
                && let Err(reason) = run(client, &cmd).await
            {
                return Err(format!("Save failed: {e}. Cleanup incomplete: {reason}"));
            }
            return Err(e);
        }
    };
    OrcaStateDataSource::from_catalog(&data)
        .load_snapshot()
        .workspaces
        .into_iter()
        .find(|w| w.id.as_ref() == id)
        .ok_or("Missing workspace".into())
}

use crate::right_sidebar::ScAction;
pub(crate) enum Request {
    Files(String),
    Git(ScAction, String, bool),
}
async fn panel(client: &SshClient, cd: &str, request: Request, git: bool) -> Result<Event, String> {
    let (action, message, amend) = match request {
        Request::Files(dir) => {
            return files(client, &dir)
                .await
                .map(|rows| Event::Files(dir, rows));
        }
        Request::Git(action, message, amend) => (action, message, amend),
    };
    if !git {
        return Err("Not a Git workspace".into());
    }
    let committed = matches!(action, ScAction::Commit);
    let command = match action {
        ScAction::StageFile(file) => Some(format!(
            "git --literal-pathspecs add -- {}",
            quote_posix_shell(&file)
        )),
        ScAction::UnstageFile(file) => Some(format!(
            "git --literal-pathspecs restore --staged -- {}",
            quote_posix_shell(&file)
        )),
        ScAction::Commit => Some(format!(
            "git commit {} -m {}",
            if amend { "--amend" } else { "" },
            quote_posix_shell(&message)
        )),
        ScAction::Refresh => None,
        _ => return Err("Unsupported SSH action".into()),
    };
    if let Some(command) = command {
        run(client, &format!("{cd} {command}")).await?;
    }
    let output = run(
        client,
        &format!(
            "{cd} git --no-optional-locks -c core.fsmonitor=false status --porcelain=v2 -z --branch"
        ),
    )
    .await?;
    let operation = run(
        client,
        &format!("{cd} {}", orca_git::source_control::operation::PROBE),
    )
    .await?;
    Ok(Event::Git(
        Box::new(orca_git::parse::status::parse_status(&output)),
        committed,
        orca_git::source_control::Operation::parse(&String::from_utf8_lossy(&operation)),
    ))
}

enum Event {
    Output(Vec<u8>),
    Files(String, Vec<ExplorerRow>),
    Git(
        Box<orca_git::parse::status::StatusParser>,
        bool,
        Option<orca_git::source_control::Operation>,
    ),
    Error(String),
}
async fn files(client: &SshClient, path: &str) -> Result<Vec<ExplorerRow>, String> {
    let entries = client
        .sftp()
        .await
        .map_err(err)?
        .read_dir(path)
        .await
        .map_err(err)?;
    Ok(entries
        .into_iter()
        .filter(|f| !matches!(f.name.as_str(), "." | ".." | ".git") && !f.name.contains('/'))
        .map(|f| ExplorerRow {
            path: format!("{path}/{}", f.name).into(),
            rel_path: f.name.clone().into(),
            name: f.name.into(),
            depth: 0,
            is_directory: f.is_dir,
            is_symlink: f.is_symlink,
            expanded: false,
        })
        .collect())
}
async fn serve(
    client: Arc<SshClient>,
    path: String,
    git: bool,
    mut input: mpsc::UnboundedReceiver<Vec<u8>>,
    mut sizes: mpsc::UnboundedReceiver<(u16, u16)>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    tx: mpsc::Sender<Event>,
) -> Result<(), String> {
    let cd = format!("cd {} &&", quote_posix_shell(&path));
    let mut shell = client
        .open_pty(
            Default::default(),
            &[],
            Some(&wrap_remote_command_for_posix_shell(
                &format!("{cd} exec \"$SHELL\" -i"),
                false,
            )),
        )
        .await
        .map_err(err)?;
    let panels = async {
        while let Some(request) = requests.recv().await {
            let result = panel(&client, &cd, request, git).await;
            tx.send(result.unwrap_or_else(Event::Error))
                .await
                .map_err(err)?;
        }
        Ok(())
    };
    tokio::pin!(panels);
    loop {
        tokio::select! {
            msg = shell.read() => match msg {
                Some(russh::ChannelMsg::Data{data} | russh::ChannelMsg::ExtendedData{data,..}) =>
                    tx.send(Event::Output(data.to_vec())).await.map_err(err)?,
                None | Some(russh::ChannelMsg::Close | russh::ChannelMsg::Eof) => return Ok(()),
                _ => {}
            },
            bytes = input.recv() => {
                let Some(data)=bytes else {return Ok(())};
                shell.write(&data).await.map_err(err)?;
            },
            size = sizes.recv() => {
                let Some((x,y))=size else {return Ok(())};
                shell.resize(x.into(),y.into()).await.map_err(err)?;
            },
            result = &mut panels => return result,
        }
    }
}
struct Remote {
    host: String,
    root: String,
}
impl Remote {
    async fn sftp(&self) -> Result<orca_ssh::sftp::SftpClient, String> {
        let alias = HostId::parse(&self.host)
            .map_err(err)?
            .ssh_target_id()
            .ok_or("Invalid SSH host")?;
        editor_client(&alias).await?.sftp().await.map_err(err)
    }
}
impl RemoteHost for Remote {
    fn upload_image(&self, png: Vec<u8>) -> Result<String, String> {
        catalog::runtime()?.block_on(async {
            self.sftp()
                .await?
                .write_temp_file(&orca_terminal_view::paste::pasted_image_name(), &png)
                .await
                .map_err(err)
        })
    }
    fn upload_files(&self, paths: Vec<PathBuf>) -> Result<Uploaded, String> {
        catalog::runtime()?.block_on(async {
            let report = self
                .sftp()
                .await?
                .upload_drop(&self.root, &paths)
                .await
                .map_err(err)?;
            Ok(Uploaded {
                notice: upload_notice(&report),
                paths: report.paths,
            })
        })
    }
}
fn upload_notice(report: &orca_ssh::drop_upload::DropReport) -> Option<String> {
    let mut notes = Vec::new();
    if report.symlinks > 0 {
        notes.push(format!("Skipped symlinks: {}.", report.symlinks));
    }
    if report.skipped > 0 {
        notes.push(format!("Skipped items: {}.", report.skipped));
    }
    if let Some(reason) = report.failed.first() {
        notes.push(format!(
            "Failed to upload {} of the pasted files: {reason}",
            report.failed.len()
        ));
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}
pub fn open(
    ws: &WorkspaceRecord,
    right: &Entity<RightSidebarView>,
    cx: &mut App,
) -> Entity<TerminalView> {
    let mut session = TerminalSession::headless(80, 24, orca_terminal_view::scrollback());
    let (write, input) = mpsc::unbounded_channel();
    let (resize, sizes) = mpsc::unbounded_channel();
    session.attach_transport(write, resize);
    let term = cx.new(|cx| TerminalView::new(session, cx));
    let uploader = Arc::new(Remote {
        host: ws.host_id.to_string(),
        root: ws
            .path
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default(),
    });
    term.update(cx, |view, _| view.set_remote_host(uploader));
    let (tx, mut rx) = mpsc::channel(32);
    let (send, requests) = mpsc::unbounded_channel();
    let git = !ws.kind.is_folder();
    let path = ws
        .path
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    // Weak, so this handle does not keep the request loop of a closed tab alive.
    let mine = send.downgrade();
    let _ = send.send(Request::Files(path.clone()));
    if git {
        let _ = send.send(Request::Git(ScAction::Refresh, String::new(), false));
    }
    right.update(cx, |r, cx| {
        r.set_folder_workspace(!git, cx);
        r.explorer.root_label = path.clone().into();
        r.remote = Some(send);
    });
    let root = path.clone();
    let host = ws.host_id.clone();
    std::thread::spawn(move || {
        let result = catalog::runtime().and_then(|rt| {
            rt.block_on(async {
                let alias = HostId::parse(&host)
                    .map_err(err)?
                    .ssh_target_id()
                    .ok_or("Invalid SSH host")?;
                let client = Arc::new(connect(&alias).await?);
                SESSIONS
                    .lock()
                    .map_err(err)?
                    .insert(alias.to_string(), Arc::downgrade(&client));
                serve(client, path, git, input, sizes, requests, tx.clone()).await
            })
        });
        let _ = tx.blocking_send(Event::Error(result.err().unwrap_or("Disconnected".into())));
    });
    let view = term.downgrade();
    let panel = right.downgrade();
    cx.spawn(async move |cx| {
        while let Some(event) = rx.recv().await {
            if view
                .update(cx, |v, cx| {
                    match &event {
                        Event::Output(data) => v.session().feed_bytes(data),
                        Event::Error(msg) => {
                            v.session().feed_bytes(format!("\r\n{msg}\r\n").as_bytes())
                        }
                        _ => return,
                    }
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
            let _ = panel.update(cx, |r, cx| {
                if apply_to_panel(r, &mine, &root, event) {
                    cx.notify();
                }
            });
        }
    })
    .detach();
    term
}

/// The right panel is shared by all workspaces, so a reply lands only while the session that
/// asked still owns it. Returns whether the panel changed.
fn apply_to_panel(
    r: &mut RightSidebarView,
    from: &mpsc::WeakUnboundedSender<Request>,
    root: &str,
    event: Event,
) -> bool {
    let owns_panel = from
        .upgrade()
        .zip(r.remote.as_ref())
        .is_some_and(|(mine, shown)| mine.same_channel(shown));
    if !owns_panel {
        return false;
    }
    match event {
        Event::Files(dir, mut rows) => {
            if dir != root
                && let Some((parent, _)) = dir.rsplit_once('/')
            {
                rows.insert(
                    0,
                    ExplorerRow {
                        path: parent.into(),
                        rel_path: "..".into(),
                        name: "..".into(),
                        depth: 0,
                        is_directory: true,
                        is_symlink: false,
                        expanded: false,
                    },
                );
            }
            r.explorer.root_label = dir.into();
            r.explorer.error = None;
            r.explorer.flat_rows = rows;
        }
        Event::Git(status, committed, operation) => {
            r.source_control.operation = operation;
            r.source_control.busy = false;
            r.source_control.error = None;
            if committed {
                r.source_control.commit_message.clear();
                r.source_control.amend = false;
            }
            r.source_control.set_conflicts(&status.unmerged_lines);
            r.source_control.entries = status.entries;
            r.source_control.branch = status.branch;
        }
        Event::Error(msg) => {
            r.explorer.error = Some(msg.clone().into());
            r.source_control.error = Some(msg.into());
            r.source_control.busy = false;
        }
        Event::Output(_) => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_sessions_reply_does_not_change_the_panel() {
        let (shown, _a) = mpsc::unbounded_channel();
        let (hidden, _b) = mpsc::unbounded_channel();
        let mut panel = RightSidebarView::new(false);
        panel.remote = Some(shown.clone());
        let reply = || Event::Error("from host".into());
        assert!(!apply_to_panel(
            &mut panel,
            &hidden.downgrade(),
            "/r",
            reply()
        ));
        assert!(panel.explorer.error.is_none() && panel.source_control.error.is_none());
        panel.remote = None;
        assert!(!apply_to_panel(
            &mut panel,
            &shown.downgrade(),
            "/r",
            reply()
        ));
        panel.remote = Some(shown.clone());
        assert!(apply_to_panel(
            &mut panel,
            &shown.downgrade(),
            "/r",
            reply()
        ));
    }
}

#[cfg(test)]
mod fixture;
