use super::*;
use futures::StreamExt;
impl Review {
    pub(super) fn reload(&mut self, action: Option<(usize, usize, bool)>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(i) = self.images.index {
            self.show_image(Some(i), cx)
        } else if self.docs.is_empty()
            && self.target.paths.len() == 1
            && images::supported(&self.target.paths[0].0)
        {
            self.show_image(Some(0), cx)
        }
        self.pending = None;
        self.busy = true;
        let dirty = std::mem::take(&mut self.dirty);
        let watched = !dirty.is_empty();
        if !watched {
            self.message = "Loading…".into();
        }
        let target = self.target.clone();
        let change = action.map(|(i, h, discard)| (self.docs[i].clone(), h, discard));
        if self.docs.is_empty() {
            self.docs = target
                .paths
                .iter()
                .map(|(p, s)| {
                    let mut d = Document::new(p.clone(), *s, Default::default(), None);
                    d.error = Some("Loading…".into());
                    Arc::new(d)
                })
                .collect();
            self.rebuild();
        }
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            if let Some((doc, h, discard)) = change {
                target.change(&doc, h, discard)?;
            }
            Ok::<_, String>(target)
        });
        cx.spawn(async move |this, cx| {
            let result = async {
                let target = task.await?;
                let mut loads = load_files(&target, &dirty, |i, one| {
                    executor.spawn(async move { (i, one.load_slot()) })
                });
                while let Some((i, doc)) = loads.next().await {
                    this.update(cx, |v, cx| {
                        v.replace_doc(i, doc);
                        v.rebuild();
                        cx.notify()
                    })
                    .map_err(|e| e.to_string())?;
                }
                drop(loads);
                Ok::<_, String>(if watched {
                    None
                } else {
                    Some(executor.spawn(async move { target.comments(None) }).await)
                })
            }
            .await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                match result {
                    Ok(comments) => {
                        if action.is_some()
                            && let Some(panel) = &v.panel
                        {
                            let _ = panel.update(cx, |p, cx| {
                                p.run(crate::right_sidebar::ScAction::Refresh, cx)
                            });
                        }

                        v.message = if v.rows.is_empty() {
                            "No tracked changes".into()
                        } else {
                            String::new()
                        };
                        if let Some(comments) = comments {
                            match comments {
                                Ok(c) => {
                                    v.comments = c;
                                    v.rebuild()
                                }
                                Err(e) => v.message = e,
                            }
                        }
                    }
                    Err(e) => v.message = e,
                }
                if !v.dirty.is_empty() {
                    v.reload(None, cx)
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
}
fn relocate(before: &[u8], after: &[u8], line: usize) -> usize {
    let old: Vec<_> = before.split(|b| *b == 10).collect();
    let new: Vec<_> = after.split(|b| *b == 10).collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    if line <= prefix {
        return line;
    }
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if line <= old.len() && line > old.len() - suffix {
        return new.len() - (old.len() - line);
    }
    line.min(new.len()).max(1)
}
impl Review {
    pub(super) fn range_for(&self, c: &Value) -> (usize, usize) {
        let end = c["lineNumber"].as_u64().unwrap_or_default() as usize;
        c["id"]
            .as_str()
            .and_then(|id| self.mapped.get(id).copied())
            .unwrap_or_else(|| (c["startLine"].as_u64().map_or(end, |n| n as usize), end))
    }
    fn replace_doc(&mut self, i: usize, doc: Document) {
        if doc.error.is_some() {
            if self.docs[i].bytes.is_some() {
                self.last_good.insert(i, self.docs[i].clone());
            }
        } else {
            self.remap(i, &doc);
            self.last_good.remove(&i);
        }
        self.docs[i] = Arc::new(doc);
    }
    fn remap(&mut self, i: usize, new: &Document) {
        let (Some(old), Some(after)) = (
            &self.last_good.get(&i).unwrap_or(&self.docs[i]).bytes,
            &new.bytes,
        ) else {
            return;
        };
        if old == after {
            return;
        }
        let shift = |n| relocate(old, after, n);
        if let Some((file, line, _, _)) = &mut self.draft
            && *file == i
        {
            *line = shift(*line);
            self.draft_start = self.draft_start.map(shift);
        }
        for c in &self.comments {
            if self.matches_note(new, c)
                && let Some(id) = c["id"].as_str()
            {
                let (start, end) = self.range_for(c);
                self.mapped.insert(id.into(), (shift(start), shift(end)));
            }
        }
    }
}
fn load_files<'a, F: std::future::Future<Output = (usize, Document)> + 'a>(
    target: &'a Target,
    dirty: &'a std::collections::BTreeSet<usize>,
    mut spawn: impl FnMut(usize, Target) -> F + 'a,
) -> impl futures::Stream<Item = (usize, Document)> + Unpin + 'a {
    futures::stream::iter(
        target
            .paths
            .iter()
            .enumerate()
            .filter(|(i, _)| dirty.is_empty() || dirty.contains(i)),
    )
    .map(move |(i, path)| {
        spawn(
            i,
            Target {
                paths: vec![path.clone()],
                root: target.root.clone(),
                host: target.host.clone(),
                workspace: target.workspace.clone(),
            },
        )
    })
    .buffer_unordered(8)
}
#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_files_keep_slots_after_one_error() {
        use futures::StreamExt;
        use std::process::Command;
        let root = tempfile::tempdir().unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(root.path())
                .status()
                .unwrap()
                .success()
        );
        for path in ["z", "a"] {
            std::fs::write(root.path().join(path), path).unwrap();
        }
        let target = super::Target {
            root: root.path().display().to_string(),
            paths: ["z", "../invalid", "a"]
                .map(|p| (p.to_owned(), false))
                .into(),
            ..Default::default()
        };
        let slots = futures::executor::block_on(async {
            let dirty = Default::default();
            let mut stream = super::load_files(&target, &dirty, |i, t| {
                let (tx, rx) = futures::channel::oneshot::channel();
                std::thread::spawn(move || tx.send((i, t.load_slot())).ok());
                async move { rx.await.unwrap() }
            });
            let mut slots = [String::new(), String::new(), String::new()];
            while let Some((i, d)) = stream.next().await {
                slots[i] = d
                    .error
                    .unwrap_or_else(|| String::from_utf8(d.bytes.unwrap()).unwrap());
            }
            slots
        });
        assert_eq!(slots, ["z", "Invalid path", "a"]);
    }

    #[test]
    fn inserted_lines_shift_a_range_without_changing_its_text() {
        let old = b"first\r\nsecond\r\nthird";
        let new = b"first\r\ninserted\r\nsecond\r\nthird";
        assert_eq!([1, 2, 3].map(|n| super::relocate(old, new, n)), [1, 3, 4]);
    }
}
#[cfg(test)]
mod regressions {
    use super::{Arc, Document, Review, Row, Target, diff, json};
    use gpui::{AppContext as _, TestAppContext};

    fn doc(staged: bool, text: &str) -> Document {
        let mut parser = diff::Parser::new(Default::default());
        parser.feed(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3 +3 @@\n-old\n+new\n");
        Document::new(
            "x".into(),
            staged,
            parser.finish(),
            Some(text.as_bytes().to_vec()),
        )
    }
    fn check(both: bool, check: impl FnOnce(&mut Review)) {
        let mut cx = TestAppContext::single();
        let view = cx.new(|cx| Review::new(Target::default(), cx));
        view.update(&mut cx, |v, _| {
            for staged in [false, true].into_iter().take(if both { 2 } else { 1 }) {
                v.target.paths.push(("x".into(), staged));
                v.docs.push(Arc::new(doc(staged, "first\nsecond\nnew\n")));
            }
            v.comments.push(
                json!({"id":"note","filePath":"x","source":"diff","lineNumber":1,"body":"keep"}),
            );
            check(v)
        });
    }
    #[test]
    fn rebuilt_context_keeps_a_saved_note() {
        check(false, |v| {
            v.rows.push((0, v.docs[0].context(1)));
            v.rebuild();
            assert!(v.rows.windows(2).any(
                |pair| matches!(&pair[0].1,Row::Code(_,Some(l)) if l.text.as_ref()=="first")
                    && matches!(pair[1].1, Row::Note(1))
            ));
        })
    }
    #[test]
    fn unscoped_note_tracks_only_the_worktree() {
        check(true, |v| {
            v.replace_doc(1, doc(true, "index\nfirst\nsecond\nnew\n"));
            v.replace_doc(0, doc(false, "disk\nfirst\nsecond\nnew\n"));
            assert_eq!(v.range_for(&v.comments[0]), (2, 2));
        })
    }
    #[test]
    fn failed_refresh_keeps_the_note_baseline() {
        check(false, |v| {
            let mut failed = Document::new("x".into(), false, Default::default(), None);
            failed.error = Some("unavailable".into());
            v.replace_doc(0, failed);
            v.replace_doc(0, doc(false, "disk\nfirst\nsecond\nnew\n"));
            assert_eq!(v.range_for(&v.comments[0]), (2, 2));
        })
    }
}
