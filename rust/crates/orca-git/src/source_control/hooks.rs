//! Setup and archive scripts are separate from Git's native commit and push hooks.
use super::{Error, SourceControl, checked};
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum Policy {
    LocalOnly,
    SharedOnly,
    Both,
}
#[derive(Clone, Copy)]
pub enum Phase {
    Setup,
    Archive,
}

pub struct Workspace<'a> {
    pub root: &'a str,
    pub path: &'a str,
    pub name: &'a str,
    pub id: &'a str,
}

pub struct Hook(String);
impl Hook {
    /// Only accept a shared script when it matches the exact approved snapshot.
    pub fn resolve(
        phase: Phase,
        local: Option<&str>,
        yaml: &str,
        approved: Option<&str>,
        policy: Option<Policy>,
    ) -> Result<Option<Self>, Error> {
        let local = local.unwrap_or("").trim();
        let policy = policy.unwrap_or(if local.is_empty() {
            Policy::SharedOnly
        } else {
            Policy::LocalOnly
        });
        let mut parts = Vec::new();
        if !matches!(policy, Policy::LocalOnly) && !yaml.trim().is_empty() {
            if yaml.len() > 1024 * 1024 {
                return Err(Error::Invalid("oversized orca.yaml"));
            }
            let config: serde_yaml_ng::Value =
                serde_yaml_ng::from_str(yaml).map_err(|_| Error::Invalid("invalid orca.yaml"))?;
            let name = match phase {
                Phase::Setup => "setup",
                Phase::Archive => "archive",
            };
            if let Some(value) = config.get("scripts").and_then(|s| s.get(name)) {
                let script = value
                    .as_str()
                    .ok_or(Error::Invalid("expected script text"))?
                    .trim();
                if !script.is_empty() {
                    if approved != Some(yaml) {
                        return Err(Error::Invalid("workspace hook approval required"));
                    }
                    parts.push(script.to_owned());
                }
            }
        }
        if !matches!(policy, Policy::SharedOnly) && !local.is_empty() {
            parts.push(local.to_owned())
        }
        Ok((!parts.is_empty()).then(|| Self(parts.join("\n").replace("\r\n", "\n"))))
    }
}

impl SourceControl<'_> {
    /// Run on the workspace host. Caller supplies translated paths and approved settings.
    pub async fn run_hook(&self, hook: &Hook, workspace: &Workspace<'_>) -> Result<(), Error> {
        let vars = [
            ("ORCA_ROOT_PATH", workspace.root),
            ("ORCA_WORKTREE_PATH", workspace.path),
            ("ORCA_WORKSPACE_NAME", workspace.name),
            ("ORCA_WORKSPACE_ID", workspace.id),
            ("ORCA_WORKTREE_ID", workspace.id),
            ("CONDUCTOR_ROOT_PATH", workspace.root),
            ("CONDUCTOR_WORKSPACE_PATH", workspace.path),
            ("CONDUCTOR_WORKSPACE_NAME", workspace.name),
            ("GHOSTX_ROOT_PATH", workspace.root),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
        let windows = cfg!(windows) && self.host == crate::HostTarget::Local;
        let (program, cmd) = if windows {
            if hook.0.starts_with("#!") {
                return Err(Error::Invalid("POSIX script requires bash"));
            }
            let mut script = String::from("@echo off\r\n");
            for line in hook.0.lines() {
                script.push_str(line);
                script.push_str("\r\nif errorlevel 1 exit 1\r\n")
            }
            (
                "cmd.exe",
                self.cmd(&["/d", "/q", "/v:off"]).stdin(script.into_bytes()),
            )
        } else {
            ("bash", self.cmd(&["-e", "-c", &hook.0]))
        };
        let cmd = cmd
            .write()
            .timeout(Duration::from_secs(120))
            .allow_truncated();
        let out = self
            .runner
            .run_process(
                cmd,
                || true,
                std::future::ready(true),
                None,
                Some((program.into(), vars)),
            )
            .await?;
        checked(out).map(|_| ())
    }
}

/// Keep a completed operation's result even if its post-hook fails.
pub struct Completion<T> {
    pub value: T,
    pub post_error: Option<Error>,
}

impl SourceControl<'_> {
    /// A failed pre-hook blocks the operation. Post-hooks only run after success.
    pub async fn with_hooks<T, F: Future<Output = Result<T, Error>>>(
        &self,
        workspace: &Workspace<'_>,
        before: Option<&Hook>,
        after: Option<&Hook>,
        operation: impl FnOnce() -> F,
    ) -> Result<Completion<T>, Error> {
        if let Some(hook) = before {
            self.run_hook(hook, workspace).await?;
        }
        let value = operation().await?;
        let post_error = if let Some(hook) = after {
            self.run_hook(hook, workspace).await.err()
        } else {
            None
        };
        Ok(Completion { value, post_error })
    }
}
