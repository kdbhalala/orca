//! What a new worktree runs: decided from the base commit, checked again in the created folder.

use std::path::{Path, PathBuf};

use orca_git::{GitCommand, GitRunner, worktrees::Worktrees};
use orca_setup::policy::{self, Approval, Decision, RunPolicy, Script};
use orca_setup::runner;
use orca_setup::trust::Kind;
use orca_setup::yaml::{self, DefaultTab, Hooks};

use super::project::{self, Project};
use crate::catalog::runtime;
use crate::data_source::WorkspaceRecord;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Everything known before the worktree exists.
#[derive(Clone, Debug)]
pub struct Plan {
    pub project: Project,
    /// The repo text an approval covers.
    pub content: String,
    pub local: String,
    pub decision: Decision,
    pub approval: Approval,
    /// The repo's file cannot be used, so nothing from it may run.
    pub unreadable: Option<String>,
}

/// A shell tab to open in the new workspace.
#[derive(Clone, Debug)]
pub struct TabSpec {
    pub title: Option<String>,
    pub command: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Setup {
    /// Typed into the terminal.
    pub line: String,
    pub env: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct Launch {
    pub tabs: Vec<TabSpec>,
    pub setup: Option<Setup>,
}

/// The result of checking the created folder.
#[derive(Debug)]
pub enum Created {
    Ready(Launch),
    /// Its text was not approved. `fallback` opens what needs no approval.
    Changed {
        content: String,
        local: String,
        fallback: Launch,
    },
}

/// `orca.yaml` as committed at `oid`, which is what the worktree checks out.
async fn hooks_at(runner: &GitRunner, repo: &Path, oid: &str) -> Result<Option<Hooks>, String> {
    let git = |args: Vec<String>| async move {
        let out = runner
            .run(GitCommand::new(repo, args))
            .await
            .map_err(err)?
            .into_ok()
            .map_err(err)?;
        if out.truncated {
            return Err("orca.yaml: the file is too large".to_owned());
        }
        Ok::<_, String>(out)
    };
    let listing = git(["ls-tree", "-l", oid, "--", "orca.yaml"]
        .map(String::from)
        .into())
    .await?;
    let listing = listing.stdout_lossy().to_owned();
    let mut fields = listing.split_whitespace();
    let (Some(mode), _, Some(blob), Some(size)) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Ok(None);
    };
    if !mode.starts_with("100") {
        return Err("orca.yaml: it is not a regular file".into());
    }
    if size.parse::<usize>().map_or(true, |n| n > yaml::MAX_BYTES) {
        return Err("orca.yaml: the file is larger than 256 KiB".into());
    }
    let blob = git(["cat-file", "blob", blob].map(String::from).into()).await?;
    let text = yaml::decode(blob.stdout).map_err(err)?;
    yaml::parse(&text).map(Some).map_err(err)
}

/// `None` when the folder is not a repository root; the create then reports that itself.
pub fn plan(data: &Path, input: &str, base: &str) -> Result<Option<Plan>, String> {
    let path = Path::new(input);
    if !path.is_absolute() || !path.is_dir() {
        return Ok(None);
    }
    let path = path.canonicalize().map_err(err)?;
    runtime()?.block_on(async {
        let git = GitRunner::default();
        let Some(repo) = Worktrees::open(&git, Some(&path)).await.map_err(err)? else {
            return Ok(None);
        };
        let Ok(oid) = repo.base(base).await else {
            return Ok(None);
        };
        let project = project::at_path(data, &path).await?;
        let (hooks, unreadable) = match hooks_at(&git, &path, &oid).await {
            Ok(hooks) => (hooks, None),
            Err(reason) => (None, Some(reason)),
        };
        let script = policy::setup(&project.settings, hooks.as_ref());
        let content = policy::setup_trust_content(&project.settings, hooks.as_ref());
        let approval = Approval::stored(
            &project::read_trust(data).await,
            &project.id,
            Kind::Setup,
            project.several_hosts,
        );
        let decision = policy::setup_decision(
            script.command().is_some() || !content.is_empty(),
            RunPolicy::resolve(project.settings.run.as_deref()),
            &content,
            &approval,
        );
        Ok(Some(Plan {
            project,
            content,
            local: script.local,
            decision,
            approval,
            unreadable,
        }))
    })
}

fn tabs(hooks: Option<&Hooks>, folder: bool, run_commands: bool) -> Vec<TabSpec> {
    // Folder workspaces share one folder, so default tabs would start again for each.
    let tabs: &[DefaultTab] = match hooks {
        Some(hooks) if !folder => &hooks.default_tabs,
        _ => &[],
    };
    tabs.iter()
        .map(|tab| TabSpec {
            title: tab.title.clone(),
            command: tab.command.clone().filter(|_| run_commands),
        })
        .collect()
}

async fn setup_launch(
    plan: &Plan,
    record: &WorkspaceRecord,
    dir: &Path,
    script: &str,
) -> Result<Setup, String> {
    let git = GitRunner::default();
    let (extension, text) = runner::runner_file(script);
    let relative = format!("orca/setup-runner.{extension}");
    let out = git
        .run(GitCommand::new(
            dir,
            ["rev-parse", "--git-path", relative.as_str()],
        ))
        .await
        .map_err(err)?
        .into_ok()
        .map_err(err)?;
    let file = dir.join(out.stdout_lossy().trim_end_matches(['\r', '\n']));
    let parent = file.parent().ok_or("Invalid runner path")?;
    std::fs::create_dir_all(parent).map_err(err)?;
    std::fs::write(&file, text).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).map_err(err)?;
    }
    let file = file.to_str().ok_or("Invalid runner path")?;
    let line = runner::launch_line(file, cfg!(windows))
        .ok_or("cmd.exe cannot run a script from this path")?;
    let root = plan.project.root.to_string_lossy();
    Ok(Setup {
        line,
        env: runner::env_vars(&root, &dir.to_string_lossy(), record.id.as_ref()),
    })
}

/// Reads the created folder once; what is checked here is exactly what runs.
/// `run` is the user's or the policy's decision to run scripts at all.
pub fn inspect(
    plan: &Plan,
    record: &WorkspaceRecord,
    run: bool,
    approval: &Approval,
) -> Result<Created, String> {
    let Some(dir) = record.path.as_deref().map(PathBuf::from) else {
        return Ok(Created::Ready(Launch::default()));
    };
    if plan.unreadable.is_some() {
        return Ok(Created::Ready(Launch::default()));
    }
    let hooks = yaml::load(&dir).map_err(err)?;
    let settings = &plan.project.settings;
    let content = policy::setup_trust_content(settings, hooks.as_ref());
    let script: Script = policy::setup(settings, hooks.as_ref());
    let folder = plan.project.folder;
    if run && !approval.covers(&content) {
        return Ok(Created::Changed {
            content,
            local: script.local,
            fallback: Launch {
                tabs: tabs(hooks.as_ref(), folder, false),
                setup: None,
            },
        });
    }
    let commands = run && policy::shared_commands_allowed(settings);
    let setup = match script.command().filter(|_| run) {
        Some(command) => Some(runtime()?.block_on(setup_launch(plan, record, &dir, &command))?),
        None => None,
    };
    Ok(Created::Ready(Launch {
        tabs: tabs(hooks.as_ref(), folder, commands),
        setup,
    }))
}

#[cfg(test)]
#[path = "create_tests.rs"]
mod tests;
