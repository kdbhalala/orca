use super::*;
use crate::{WorkbenchShell, catalog, right_sidebar::ScAction};
use orca_git::{
    GitCommand, GitRunner,
    source_control::{SourceControl, conflict::scan},
};
use orca_ssh::exec_wrap::quote_posix_shell as quote;
use std::path::Path;

impl Target {
    pub(super) fn git(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let rt = catalog::runtime()?;
        if self.host.is_some() {
            let args = args
                .iter()
                .map(|arg| quote(arg).to_string())
                .collect::<Vec<_>>()
                .join(" ");
            return rt.block_on(self.ssh(&format!(
                "git -c core.fsmonitor=false --literal-pathspecs {args}"
            )));
        }
        let out = rt
            .block_on(
                GitRunner::default().run(GitCommand::new(
                    &self.root,
                    ["--literal-pathspecs"]
                        .into_iter()
                        .chain(args.iter().copied()),
                )),
            )
            .map_err(|e| e.to_string())?;
        if !out.success() || out.truncated {
            return Err("Cannot inspect Git conflicts".into());
        }
        Ok(out.stdout)
    }
    fn width(&self, path: &str) -> Result<Option<usize>, String> {
        let attr = self.git(&["check-attr", "-z", "conflict-marker-size", "--", path])?;
        Ok(attr
            .split(|b| *b == 0)
            .nth(2)
            .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok()))
    }
    fn regular(&self, path: &str) -> Result<bool, String> {
        if self.host.is_some() {
            let p = quote(&format!("./{path}")).to_string();
            return Ok(catalog::runtime()?.block_on(self.ssh(&format!(
                "if test -f {p} && test ! -L {p}; then printf yes; fi"
            )))? == b"yes");
        }
        match self.file(path).path.symlink_metadata() {
            Ok(m) => Ok(m.is_file()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }
    fn marked(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        let unmerged = self.git(&["ls-files", "-u", "-z"])?;
        let mut marked = Vec::new();
        for (path, _) in &self.paths {
            if !unmerged
                .split(|b| *b == 0)
                .any(|row| row.splitn(2, |b| *b == b'\t').nth(1) == Some(path.as_bytes()))
                || !self.regular(path)?
            {
                continue;
            }
            let bytes = self.snapshot(path)?;
            if bytes.contains(&0) {
                continue;
            }
            let (blocks, ambiguous) = scan(
                bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
                self.width(path)?,
            );
            if !blocks.is_empty() || ambiguous > 0 {
                marked.push((path.clone(), bytes))
            }
        }
        Ok(marked)
    }
    fn stage(&self, consent: &[(String, Vec<u8>)]) -> Result<Vec<(String, Vec<u8>)>, String> {
        let marked = self.marked()?;
        if !marked.is_empty() && marked != consent {
            return Ok(marked);
        }
        let paths = self
            .paths
            .iter()
            .map(|(p, _)| p.as_str())
            .collect::<Vec<_>>();
        if self.host.is_some() {
            let names = paths
                .iter()
                .map(|p| quote(p).to_string())
                .collect::<Vec<_>>()
                .join(" ");
            catalog::runtime()?
                .block_on(self.ssh(&format!("git --literal-pathspecs add -- {names}")))?;
        } else {
            catalog::runtime()?
                .block_on(
                    SourceControl::new(&GitRunner::default(), Path::new(&self.root))
                        .files(&paths, true),
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(vec![])
    }
}

impl WorkbenchShell {
    pub(super) fn conflict_target(&self, paths: Vec<String>, cx: &App) -> Option<Target> {
        let ws = self.sidebar_model.read(cx).active_workspace_record(cx)?;
        if ws.kind.is_folder() {
            return None;
        }
        Some(Target {
            root: ws.path?.to_string(),
            workspace: ws.id.to_string(),
            host: (ws.host_kind == crate::HostKind::Ssh).then_some(ws.host_id),
            paths: paths.into_iter().map(|p| (p, false)).collect(),
        })
    }
    pub(crate) fn review_conflict(&self, path: String, cx: &mut Context<Self>) {
        let Some(target) = self.conflict_target(vec![path.clone()], cx) else {
            return;
        };
        let file = target.file(&path);
        let relative = path.clone();
        let files = self
            .right
            .read(cx)
            .source_control
            .conflicts
            .iter()
            .map(|c| (c.path.clone(), c.kind))
            .collect();
        let shell = cx.weak_entity();
        let workspace = target.workspace.clone();
        let job = cx.background_spawn(async move {
            if !target.regular(&path)? {
                return Err(
                    "This file is in a conflict state, but no working-tree file is \
                     available to edit. Resolve the conflict in Git or restore one side \
                     before reopening it."
                        .into(),
                );
            }
            target.snapshot(&path)?;
            target.width(&path)
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |s, cx| {
                if s.sidebar_model.read(cx).active_workspace_id.as_deref() != Some(&workspace) {
                    return;
                }
                match result {
                    Ok(width) => s.tab_groups.update(cx, |tabs, cx| {
                        let editor =
                            tabs.open_file(file.path, workspace.into(), file.root, file.host, cx);
                        let list = orca_editor::ConflictFiles {
                            files,
                            current: relative,
                            open: std::rc::Rc::new(move |path, _, cx: &mut App| {
                                let shell = shell.clone();
                                cx.defer(move |cx| {
                                    let _ = shell.update(cx, |s, cx| s.review_conflict(path, cx));
                                })
                            }),
                        };
                        editor.update(cx, |e, cx| e.review_conflicts(width, list, cx))
                    }),
                    Err(e) => s.stage_error(e, cx),
                }
            });
        })
        .detach()
    }
    pub(super) fn stage_error(&self, error: String, cx: &mut App) {
        self.right.update(cx, |p, cx| {
            p.source_control.error = Some(error.into());
            cx.notify()
        })
    }
    pub(super) fn conflicts_resolved(&self, target: &Target, cx: &mut Context<Self>) {
        let paths = target
            .paths
            .iter()
            .map(|(p, _)| p.clone())
            .collect::<Vec<_>>();
        let tabs = self.tab_groups.read(cx);
        let editors = tabs
            .layout
            .groups
            .values()
            .flat_map(|g| &g.tabs)
            .filter(|t| t.workspace_id.as_ref() == target.workspace)
            .filter_map(|t| tabs.editors.get(&t.id).cloned())
            .collect::<Vec<_>>();
        for editor in editors {
            editor.update(cx, |e, cx| e.conflicts_resolved(&paths, cx))
        }
    }
    pub(crate) fn request_stage(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let Some(target) = self.conflict_target(paths, cx) else {
            return;
        };
        if target.paths.is_empty() {
            return;
        }
        let tabs = self.tab_groups.read(cx);
        let mut saves = Vec::new();
        for tab in tabs.layout.groups.values().flat_map(|g| &g.tabs) {
            if tab.workspace_id.as_ref() != target.workspace {
                continue;
            }
            if let Some(editor) = tabs.editors.get(&tab.id) {
                let e = editor.read(cx);
                if e.dirty()
                    && target
                        .paths
                        .iter()
                        .any(|(p, _)| Some(target.file(p).path.as_path()) == e.file_path())
                {
                    saves.push(editor.clone())
                }
            }
        }
        for e in &saves {
            if !e.update(cx, |e, cx| e.save_for_stage(cx)) {
                self.stage_error("Save refused. Resolve the editor changes first.".into(), cx);
                return;
            }
        }
        cx.spawn(async move |weak, cx| {
            for e in saves {
                loop {
                    let (busy, dirty) = e.read_with(cx, |e, _| (e.saving(), e.dirty()));
                    if !busy {
                        if dirty {
                            let _ = weak.update(cx, |s, cx| {
                                s.stage_error("File was not saved. Staging stopped.".into(), cx)
                            });
                            return;
                        }
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(20))
                        .await;
                }
            }
            let _ = weak.update(cx, |s, cx| s.stage_checked(target, vec![], cx));
        })
        .detach()
    }
    pub(crate) fn stage_checked(
        &mut self,
        target: Target,
        consent: Vec<(String, Vec<u8>)>,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_model.read(cx).active_workspace_id.as_deref() != Some(&target.workspace) {
            return;
        }
        let job = cx.background_spawn(async move {
            let result = target.stage(&consent);
            (target, result)
        });
        cx.spawn(async move |weak, cx| {
            let (target, result) = job.await;
            let _ = weak.update(cx, |s, cx| {
                if s.sidebar_model.read(cx).active_workspace_id.as_deref()
                    != Some(&target.workspace)
                {
                    return;
                }
                match result {
                    Err(e) => s.stage_error(e, cx),
                    Ok(marked) if marked.is_empty() => {
                        s.conflicts_resolved(&target, cx);
                        s.right.update(cx, |r, cx| r.run(ScAction::Refresh, cx))
                    }
                    Ok(marked) => {
                        s.confirm = Some(crate::confirm::ConfirmDialog::Stage(
                            target,
                            marked,
                            cx.focus_handle(),
                        ));
                        cx.notify()
                    }
                }
            });
        })
        .detach()
    }
}

#[cfg(test)]
mod tests {
    use super::Target;
    #[test]
    fn stage_all_requires_consent_for_the_exact_unmerged_snapshot() {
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
        };
        let file = dir.path().join("a b");
        assert!(git(&["init", "-q", "-b", "main"]).status.success());
        for (branch, line) in [("", "base"), ("feature", "other"), ("main", "current")] {
            if branch == "feature" {
                assert!(git(&["checkout", "-qb", branch]).status.success())
            }
            if branch == "main" {
                assert!(git(&["checkout", "-q", branch]).status.success())
            }
            std::fs::write(&file, line).unwrap();
            assert!(git(&["add", "a b"]).status.success());
            assert!(git(&["commit", "-qm", line]).status.success());
        }
        assert!(!git(&["merge", "feature"]).status.success());
        let markers = b"<<<<<<< current\na\n=======\nb\n>>>>>>> incoming\n";
        std::fs::write(&file, markers).unwrap();
        std::fs::write(dir.path().join("normal"), markers).unwrap();
        let target = Target {
            root: dir.path().to_str().unwrap().to_owned(),
            paths: vec![("a b".into(), false), ("normal".into(), false)],
            ..Default::default()
        };
        let consent = target.stage(&[]).unwrap();
        assert_eq!(consent, vec![("a b".into(), markers.to_vec())]);
        assert_eq!(
            git(&["status", "--porcelain"]).stdout,
            b"UU \"a b\"\n?? normal\n"
        );
        std::fs::write(&file, [markers.as_slice(), b"edited"].concat()).unwrap();
        assert!(!target.stage(&consent).unwrap().is_empty());
        // No choice can be offered for two separators, but staging still asks.
        std::fs::write(&file, b"<<<<<<< a\n=======\n=======\nb\n>>>>>>> b\n").unwrap();
        assert!(!target.stage(&[]).unwrap().is_empty());
        assert_eq!(
            git(&["status", "--porcelain"]).stdout,
            b"UU \"a b\"\n?? normal\n"
        );
    }
}
