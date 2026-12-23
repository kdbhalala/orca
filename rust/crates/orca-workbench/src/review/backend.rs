use super::*;
use crate::{catalog, editor::File, remote};
use orca_core::ids::HostId;
use orca_editor::Storage;
use orca_git::{GitCommand, GitRunner, source_control::SourceControl};
use orca_ssh::exec_wrap::quote_posix_shell as quote;
use orca_state::{ProfileStateStore, WorkspaceCatalogUpdate};
use std::path::Path;

#[derive(Clone, Default)]
pub struct Target {
    pub root: String,
    pub host: Option<SharedString>,
    pub workspace: String,
    pub paths: Vec<(String, bool)>,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
impl Target {
    pub(super) fn file(&self, path: &str) -> File {
        File {
            path: if self.host.is_some() {
                format!("{}/{}", self.root, path).into()
            } else {
                Path::new(&self.root).join(path)
            },
            root: Some(self.root.clone().into()),
            host: self.host.clone(),
        }
    }
    pub(super) async fn ssh(&self, cmd: &str) -> Result<Vec<u8>, String> {
        let id = HostId::parse(self.host.as_deref().ok_or("Missing host")?)
            .map_err(err)?
            .ssh_target_id()
            .ok_or("Invalid host")?;
        let c = remote::editor_client(&id).await?;
        remote::run(&c, &format!("cd {} && {cmd}", quote(&self.root))).await
    }
    pub(super) fn snapshot(&self, path: &str) -> Result<Vec<u8>, String> {
        let file = self.file(path);
        if self.host.is_some() {
            catalog::runtime()?.block_on(self.ssh(&format!(
                "test -f {0} && test ! -L {0}",
                quote(&format!("./{path}"))
            )))?;
        } else {
            let meta = file.path.symlink_metadata().map_err(err)?;
            if !meta.is_file()
                || meta.len() > 10_000_000
                || !file
                    .path
                    .canonicalize()
                    .map_err(err)?
                    .starts_with(Path::new(&self.root).canonicalize().map_err(err)?)
            {
                return Err("Expected a regular workspace file under 10 MB".into());
            }
        }
        file.read()
    }
    async fn untracked(
        &self,
        runner: &GitRunner,
        path: &str,
    ) -> Result<Option<diff::Diff>, String> {
        let mut parser = diff::Parser::new(Default::default());
        if self.host.is_some() {
            let p = quote(path);
            let files=self.ssh(&format!("git -c core.fsmonitor=false --literal-pathspecs ls-files -z --others --exclude-standard -- {p}")).await?;
            if files.is_empty() {
                return Ok(None);
            }
            let data=self.ssh(&format!("git -c core.fsmonitor=false diff --no-ext-diff --no-textconv --no-color --no-index -- /dev/null {p} || test $? = 1")).await?;
            parser.feed(&data);
        } else {
            let files = runner
                .run(GitCommand::new(
                    &self.root,
                    [
                        "--literal-pathspecs",
                        "ls-files",
                        "-z",
                        "--others",
                        "--exclude-standard",
                        "--",
                        path,
                    ],
                ))
                .await
                .map_err(err)?;
            if !files.success() || files.stdout.is_empty() {
                return Ok(None);
            }
            let out = runner
                .run(GitCommand::new(
                    &self.root,
                    [
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-color",
                        "--no-index",
                        "--",
                        "/dev/null",
                        path,
                    ],
                ))
                .await
                .map_err(err)?;
            if out.code != Some(1) || out.truncated {
                return Err("Cannot read new file diff".into());
            }
            parser.feed(&out.stdout);
        }
        Ok(Some(parser.finish()))
    }
    pub(super) fn load_slot(&self) -> Document {
        let error = match self.load() {
            Ok(mut docs) => {
                if let Some(doc) = docs.pop() {
                    return doc;
                } else {
                    None
                }
            }
            Err(e) => Some(e),
        };
        let (path, staged) = &self.paths[0];
        let mut doc = Document::new(path.clone(), *staged, Default::default(), None);
        doc.error = error;
        doc
    }
    pub(super) fn load(&self) -> Result<Vec<Document>, String> {
        let rt = catalog::runtime()?;
        let runner = GitRunner::default();
        let sc = SourceControl::new(&runner, Path::new(&self.root));
        let mut docs = vec![];
        for (path, staged) in &self.paths {
            if path.split('/').any(|s| matches!(s, "" | "." | ".."))
                || Path::new(path).is_absolute()
                || (self.host.is_none()
                    && Path::new(path)
                        .components()
                        .any(|c| !matches!(c, std::path::Component::Normal(_))))
            {
                return Err("Invalid path".into());
            }
            let spec = format!(":{path}");
            let bytes = if *staged {
                if self.host.is_some() {
                    rt.block_on(self.ssh(&format!(
                        "git -c core.fsmonitor=false cat-file blob {}",
                        quote(&spec)
                    )))
                    .ok()
                } else {
                    rt.block_on(
                        runner.run(GitCommand::new(&self.root, ["cat-file", "blob", &spec])),
                    )
                    .ok()
                    .filter(|o| o.success())
                    .map(|o| o.stdout)
                }
            } else {
                self.snapshot(path).ok()
            };
            let mut diff = if self.host.is_some() {
                let mut parser = diff::Parser::new(Default::default());
                let data=rt.block_on(self.ssh(&format!("git -c core.fsmonitor=false --literal-pathspecs diff --no-ext-diff --no-textconv --no-color --no-renames --src-prefix=a/ --dst-prefix=b/ --unified=3 {} -- {}",if *staged{"--cached"}else{""},quote(path))))?;
                parser.feed(&data);
                parser.finish()
            } else {
                rt.block_on(sc.diff(Some(path), *staged, Default::default()))
                    .map_err(err)?
            };
            if !staged
                && diff.files().is_empty()
                && bytes.is_some()
                && let Some(new) = rt.block_on(self.untracked(&runner, path))?
            {
                diff = new;
            }
            if diff.truncated() {
                return Err("Diff exceeds size limit".into());
            }
            docs.push(Document::new(path.clone(), *staged, diff, bytes));
        }
        Ok(docs)
    }
    pub(super) fn change(&self, doc: &Document, h: usize, discard: bool) -> Result<(), String> {
        if discard {
            if doc.staged {
                return Err("Cannot discard staged changes".into());
            }
            let file = self.file(&doc.path);
            let current = self.snapshot(&doc.path)?;
            let stale = "File changed. Reopen the diff.";
            let next = doc
                .diff
                .discard_bytes(0, h, doc.bytes.as_deref().ok_or(stale)?, &current)
                .ok_or(stale)?;
            if !file.save(&current, &next)? {
                return Err(stale.into());
            }
        } else if self.host.is_some() {
            let patch = doc.diff.patch(0, h).ok_or("Incomplete hunk")?;
            let text = std::str::from_utf8(&patch).map_err(err)?;
            catalog::runtime()?.block_on(self.ssh(&format!(
                "printf '%s' {} | git -c core.fsmonitor=false apply --cached --whitespace=nowarn {}",
                quote(text),
                if doc.staged { "--reverse" } else { "" }
            )))?;
        } else {
            let runner = GitRunner::default();
            catalog::runtime()?
                .block_on(SourceControl::new(&runner, Path::new(&self.root)).hunk(
                    &doc.diff,
                    0,
                    h,
                    !doc.staged,
                ))
                .map_err(err)?;
        }
        Ok(())
    }
    pub fn comments(&self, update: Option<(Vec<Value>, Vec<Value>)>) -> Result<Vec<Value>, String> {
        self.comments_at(&catalog::catalog_root()?, update)
    }
    fn comments_at(
        &self,
        root: &Path,
        update: Option<(Vec<Value>, Vec<Value>)>,
    ) -> Result<Vec<Value>, String> {
        catalog::runtime()?.block_on(async {
            let store = ProfileStateStore::open_profile(root, "default")
                .await
                .map_err(err)?;
            let stored = |meta: Option<&Value>| match meta.and_then(|m| m.get("diffComments")) {
                None => Ok(vec![]),
                Some(Value::Array(a)) => Ok(a.clone()),
                _ => Err("Invalid comments".to_owned()),
            };
            let Some((expected, new)) = update else {
                let data = store.read_workspace_catalog().await.map_err(err)?;
                return stored(data.worktree_meta.get(&self.workspace));
            };
            store
                .update_workspace_catalog(|data| {
                    let meta = data
                        .worktree_meta
                        .entry(self.workspace.clone())
                        .or_insert_with(|| json!({}));
                    if stored(Some(meta))? != expected {
                        return Err("Comments changed. Reopen the diff.".to_owned());
                    }
                    meta.as_object_mut()
                        .ok_or("Invalid metadata")?
                        .insert("diffComments".into(), Value::Array(new.clone()));
                    Ok(WorkspaceCatalogUpdate {
                        worktree_meta: Some(data.worktree_meta.clone()),
                        ..Default::default()
                    })
                })
                .await
                .map_err(err)??;
            Ok(new)
        })
    }
}
#[cfg(test)]
mod tests {
    use super::Target;
    use serde_json::json;
    use std::{fs, process::Command};
    #[cfg(unix)]
    #[test]
    fn discard_rejects_redirected_parent() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("work");
        fs::create_dir(&root).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/doc"), "old").unwrap();
        assert!(
            Command::new("git")
                .args(["add", "sub/doc"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        fs::rename(root.join("sub"), d.path().join("work2")).unwrap();
        let outside = d.path().join("work2/doc");
        fs::write(&outside, "external").unwrap();
        std::os::unix::fs::symlink(d.path().join("work2"), root.join("sub")).unwrap();
        let target = Target {
            root: root.display().to_string(),
            paths: vec![("sub/doc".into(), false)],
            ..Default::default()
        };
        let docs = target.load().unwrap();
        assert!(target.change(&docs[0], 0, true).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"external");
    }
    #[test]
    fn discard_rejects_external_edits_and_keeps_other_hunks() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(dir.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        let path = dir.path().join("doc");
        let base = "first\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\nlast";
        let edited = base.replace("first", "one").replace("last", "two");
        fs::write(&path, base).unwrap();
        git(&["add", "doc"]);
        let target = Target {
            root: dir.path().display().to_string(),
            paths: vec![("doc".into(), false)],
            ..Default::default()
        };
        fs::write(&path, &edited).unwrap();
        let docs = target.load().unwrap();
        let doc = &docs[0];
        fs::write(&path, "external").unwrap();
        assert!(target.change(doc, 0, true).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        fs::write(&path, &edited).unwrap();
        target.change(doc, 0, true).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            base.replace("last", "two")
        );
        fs::write(&path, &edited).unwrap();
        target.change(doc, 1, true).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            base.replace("first", "one")
        );
    }
    #[test]
    fn comments_preserve_unrelated_notes_and_refuse_stale_updates() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target {
            workspace: "repo::/demo".into(),
            ..Default::default()
        };
        let original = vec![json!({"source":"markdown","selectedText":"keep"})];
        let write = |a, b| target.comments_at(dir.path(), Some((a, b)));
        write(vec![], original.clone()).unwrap();
        let mut next = original.clone();
        next.push(
            json!({"source":"diff","lineNumber":2,"filePath":"doc","side":"modified","body":"fix"}),
        );
        write(original.clone(), next.clone()).unwrap();
        assert!(write(original, vec![]).is_err());
        assert_eq!(target.comments_at(dir.path(), None).unwrap(), next);
    }
}
