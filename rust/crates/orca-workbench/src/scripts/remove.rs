//! The archive script a removal runs first.

use std::path::{Path, PathBuf};

use orca_setup::policy::{self, Approval, Decision, Script, Settings};
use orca_setup::run::{self, Outcome};
use orca_setup::trust::Kind;
use orca_setup::{runner, yaml};
use tokio::sync::oneshot;

use super::project::{self, Project};
use crate::catalog::runtime;
use crate::data_source::{HostKind, WorkspaceRecord};

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Debug)]
pub struct Plan {
    pub project: Project,
    pub script: Script,
    pub decision: Decision,
    pub approval: Approval,
    pub cwd: PathBuf,
    env: Vec<(String, String)>,
}

/// A folder workspace of a project group runs the group folder's scripts.
fn group_owner(
    catalog: &orca_state::WorkspaceCatalogSnapshot,
    record: &WorkspaceRecord,
) -> Option<Project> {
    let folder = catalog
        .folder_workspaces
        .iter()
        .find(|f| f.id == record.id.as_ref())?;
    let group = catalog
        .project_groups
        .iter()
        .find(|g| g.id == folder.project_group_id)?;
    let group = serde_json::to_value(group).ok()?;
    let host = group["executionHostId"].as_str().unwrap_or("local");
    let root = PathBuf::from(group["parentPath"].as_str()?);
    Some(Project {
        // `projectGroupHookTrustKey`.
        id: format!("group-hooks:{}", serde_json::json!([host, group["id"]])),
        name: group["name"].as_str().unwrap_or_default().to_owned(),
        settings: Settings::from_json(group.get("hookSettings")),
        several_hosts: false,
        folder: true,
        remote: host != "local" || group["connectionId"].as_str().is_some(),
        root,
    })
}

/// `None` when there is nothing to run. An error means `orca.yaml` cannot be read.
pub fn plan(data: &Path, record: &WorkspaceRecord) -> Result<Option<Plan>, String> {
    if record.host_kind != HostKind::Local {
        return Ok(None);
    }
    let Some(cwd) = record.path.as_deref().map(PathBuf::from) else {
        return Ok(None);
    };
    if !cwd.is_dir() {
        return Ok(None);
    }
    runtime()?.block_on(async {
        let store = orca_state::ProfileStateStore::open_profile(data, "default")
            .await
            .map_err(err)?;
        let catalog = store.read_workspace_catalog().await.map_err(err)?;
        let project = if record.kind.is_folder() {
            match group_owner(&catalog, record) {
                Some(owner) => owner,
                None => return Ok(None),
            }
        } else {
            let Some(parsed) = orca_core::ids::WorktreeId::split_raw(record.id.as_ref()) else {
                return Ok(None);
            };
            project::from_catalog(&catalog, &parsed.repo_id)
        };
        if project.remote {
            return Ok(None);
        }
        // A folder's script is the group folder's; a worktree's is its own checkout's.
        let source = if record.kind.is_folder() {
            &project.root
        } else {
            &cwd
        };
        let hooks = yaml::load(source).map_err(err)?;
        let script = policy::archive(&project.settings, hooks.as_ref());
        if script.command().is_none() {
            return Ok(None);
        }
        let approval = Approval::stored(
            &project::read_trust(data).await,
            &project.id,
            Kind::Archive,
            project.several_hosts,
        );
        let env = runner::env_vars(
            &project.root.to_string_lossy(),
            &cwd.to_string_lossy(),
            record.id.as_ref(),
        );
        Ok(Some(Plan {
            decision: policy::archive_decision(&script, &approval),
            project,
            script,
            approval,
            cwd,
            env,
        }))
    })
}

/// Checks the text once more, then runs exactly the plan's text.
pub fn run(
    data: &Path,
    record: &WorkspaceRecord,
    approved: &Plan,
    approval: &Approval,
    cancel: oneshot::Receiver<()>,
) -> Result<Outcome, String> {
    let current = plan(data, record)?;
    let Some(current) = current.filter(|c| c.script == approved.script) else {
        return Err("The archive script changed. Try the removal again.".into());
    };
    let Some(command) = current.script.command() else {
        return Err("The archive script changed. Try the removal again.".into());
    };
    if !approval.covers(&current.script.shared) {
        return Err("The archive script is not approved.".into());
    }
    Ok(runtime()?.block_on(run::run(
        &command,
        &current.cwd,
        &current.env,
        run::TIMEOUT,
        cancel,
    )))
}
