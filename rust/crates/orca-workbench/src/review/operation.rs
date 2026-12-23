//! Runs a conflict resolution or a paused operation on the workspace's host.
use super::*;
use crate::{WorkbenchShell, catalog, confirm::ConfirmDialog, right_sidebar::ScAction};
use orca_git::{
    GitRunner,
    source_control::{Action, Operation, Resolution, SourceControl, operation},
};
use orca_ssh::exec_wrap::quote_posix_shell as quote;
use std::path::Path;

const CHANGED: &str = "The paused operation changed. Refresh and try again.";

impl Target {
    fn head(&self) -> Result<String, String> {
        let out = self.git(&["rev-parse", "HEAD"])?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    fn paused(&self) -> Result<Option<Operation>, String> {
        if self.host.is_some() {
            let out = catalog::runtime()?.block_on(self.ssh(operation::PROBE))?;
            return Ok(Operation::parse(&String::from_utf8_lossy(&out)));
        }
        let dir = self.git(&["rev-parse", "--absolute-git-dir"])?;
        let dir = String::from_utf8_lossy(&dir);
        Ok(operation::in_progress(Path::new(dir.trim_end())))
    }

    /// Refuses when the operation or HEAD is not the one the person confirmed.
    fn operate(&self, op: Operation, abort: bool, head: &str) -> Result<(), String> {
        if self.paused()? != Some(op) || self.head()? != head {
            return Err(CHANGED.into());
        }
        if self.host.is_some() {
            let args = match (op, abort) {
                (Operation::Merge, false) => "commit --no-edit --cleanup=strip".to_owned(),
                _ => format!(
                    "{} {}",
                    op.name(),
                    if abort { "--abort" } else { "--continue" }
                ),
            };
            catalog::runtime()?.block_on(self.ssh(&format!("GIT_EDITOR=true git {args} 2>&1")))?;
            return Ok(());
        }
        let action = if abort {
            Action::Abort(op)
        } else {
            Action::Continue(op)
        };
        catalog::runtime()?
            .block_on(
                SourceControl::new(&GitRunner::default(), Path::new(&self.root)).execute(action),
            )
            .map(drop)
            .map_err(|e| e.to_string())
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        // A stale row must not remove a file that is no longer in conflict.
        if self.git(&["ls-files", "-u", "-z", "--", path])?.is_empty() {
            return Err("This path has no conflict. Refresh and try again.".into());
        }
        if self.host.is_some() {
            catalog::runtime()?
                .block_on(self.ssh(&format!("git --literal-pathspecs rm -f -- {}", quote(path))))?;
            return Ok(());
        }
        catalog::runtime()?
            .block_on(
                SourceControl::new(&GitRunner::default(), Path::new(&self.root))
                    .resolve(path, Resolution::Delete),
            )
            .map_err(|e| e.to_string())
    }
}

impl WorkbenchShell {
    pub(crate) fn request_operation(&mut self, op: Operation, abort: bool, cx: &mut Context<Self>) {
        let Some(target) = self.conflict_target(Vec::new(), cx) else {
            return;
        };
        let head = self.right.read(cx).source_control.branch.head.clone();
        let head = head.unwrap_or_default();
        if abort {
            self.confirm = Some(ConfirmDialog::Abort(target, op, head, cx.focus_handle()));
            cx.notify()
        } else {
            self.run_git(target, cx, move |t| t.operate(op, false, &head))
        }
    }

    pub(crate) fn abort_confirmed(
        &mut self,
        target: Target,
        op: Operation,
        head: String,
        cx: &mut Context<Self>,
    ) {
        self.run_git(target, cx, move |t| t.operate(op, true, &head))
    }

    pub(crate) fn keep_deletion(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(target) = self.conflict_target(vec![path.clone()], cx) else {
            return;
        };
        self.run_git(target, cx, move |t| t.delete(&path))
    }

    fn run_git(
        &mut self,
        target: Target,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Target) -> Result<(), String> + Send + 'static,
    ) {
        let workspace = target.workspace.clone();
        let job = cx.background_spawn(async move { (work(&target), target) });
        cx.spawn(async move |weak, cx| {
            let (result, target) = job.await;
            let _ = weak.update(cx, |s, cx| {
                if s.sidebar_model.read(cx).active_workspace_id.as_deref() != Some(&workspace) {
                    return;
                }
                match result {
                    // A step that stops on new conflicts exits non-zero; show the conflicts.
                    Err(e) if !e.contains("CONFLICT") => s.stage_error(e, cx),
                    result => {
                        if result.is_ok() {
                            s.conflicts_resolved(&target, cx);
                        }
                        s.right.update(cx, |r, cx| r.run(ScAction::Refresh, cx))
                    }
                }
            });
        })
        .detach()
    }
}

#[cfg(test)]
mod tests {
    use super::{CHANGED, Operation, Target, operation};

    #[test]
    fn a_paused_operation_is_only_touched_while_it_is_the_confirmed_one() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(dir.path())
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        };
        let file = dir.path().join("f");
        assert!(git(&["init", "-q", "-b", "main"]));
        let commit = |line: &str| {
            std::fs::write(&file, line).unwrap();
            assert!(git(&["add", "f"]) && git(&["commit", "-qm", line]));
        };
        commit("base\n");
        assert!(git(&["checkout", "-qb", "other"]));
        commit("other\n");
        assert!(git(&["checkout", "-q", "main"]));
        commit("main\n");
        let target = Target {
            root: dir.path().to_str().unwrap().to_owned(),
            ..Default::default()
        };
        let head = target.head().unwrap();
        for (op, start) in [
            (Operation::Merge, "merge"),
            (Operation::Rebase, "rebase"),
            (Operation::CherryPick, "cherry-pick"),
        ] {
            assert!(!git(&[start, "other"]));
            assert_eq!(target.paused().unwrap(), Some(op));
            // The shell probe used over SSH must agree with the local directory read.
            #[cfg(unix)]
            {
                let out = std::process::Command::new("sh")
                    .current_dir(dir.path())
                    .args(["-c", operation::PROBE])
                    .output()
                    .unwrap();
                assert_eq!(
                    Operation::parse(&String::from_utf8_lossy(&out.stdout)),
                    Some(op)
                );
            }
            let paused_head = target.head().unwrap();
            assert_eq!(target.operate(op, true, "0000000"), Err(CHANGED.to_owned()));
            assert_eq!(target.paused().unwrap(), Some(op));
            target.operate(op, true, &paused_head).unwrap();
            assert_eq!(target.paused().unwrap(), None);
            assert_eq!(target.head().unwrap(), head);
            assert_eq!(std::fs::read(&file).unwrap(), b"main\n");
        }
    }

    #[test]
    fn continuing_a_rebase_stops_on_the_next_conflict_and_then_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(dir.path())
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        };
        let file = dir.path().join("f");
        assert!(git(&["init", "-q", "-b", "main"]));
        for (key, value) in [
            ("user.name", "Fixture"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            assert!(git(&["config", key, value]));
        }
        let commit = |line: &str| {
            std::fs::write(&file, line).unwrap();
            assert!(git(&["add", "f"]) && git(&["commit", "-qm", line]));
        };
        commit("base\n");
        assert!(git(&["checkout", "-qb", "other"]));
        commit("other\n");
        assert!(git(&["checkout", "-q", "main"]));
        commit("first\n");
        commit("second\n");
        let target = Target {
            root: dir.path().to_str().unwrap().to_owned(),
            ..Default::default()
        };
        assert!(!git(&["rebase", "other"]));
        let resolve = |line: &str| {
            std::fs::write(&file, line).unwrap();
            assert!(git(&["add", "f"]));
            target.operate(Operation::Rebase, false, &target.head().unwrap())
        };
        let stopped = resolve("one\n").unwrap_err();
        assert!(stopped.contains("CONFLICT"), "{stopped}");
        assert_eq!(target.paused().unwrap(), Some(Operation::Rebase));
        resolve("two\n").unwrap();
        assert_eq!(target.paused().unwrap(), None);
        assert_eq!(std::fs::read(&file).unwrap(), b"two\n");
    }
}
