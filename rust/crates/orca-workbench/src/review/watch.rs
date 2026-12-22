use super::*;
use orca_fs::watch::{WatchManager, paths_equal_clean};
use std::path::Path;

impl Review {
    pub(super) fn watch(&mut self, cx: &mut Context<Self>) {
        if self.target.host.is_some() {
            return;
        }
        static MANAGER: std::sync::LazyLock<WatchManager> =
            std::sync::LazyLock::new(WatchManager::new);
        let root = std::path::PathBuf::from(&self.target.root);
        for index in [false, true] {
            let root = root.clone();
            let paths = self.target.paths.clone();
            self.watchers.push(cx.spawn(async move |this, cx| {
                let Some((files, mut sub)) = cx
                    .background_executor()
                    .spawn(async move {
                        let mut root = orca_fs::ops::canonicalize_clean(&root);
                        let files = if index {
                            let git = root.join(".git");
                            if git.symlink_metadata().ok()?.is_symlink() {
                                return None;
                            }
                            root = if git.is_file() {
                                if git.metadata().ok()?.len() > 4096 {
                                    return None;
                                }
                                let data = std::fs::read_to_string(git).ok()?;
                                orca_fs::ops::canonicalize_clean(
                                    &root.join(data.strip_prefix("gitdir: ")?.trim()),
                                )
                            } else {
                                git
                            };
                            if !root.join("HEAD").is_file() {
                                return None;
                            }
                            vec![root.join("index")]
                        } else {
                            paths.into_iter().map(|(path, _)| root.join(path)).collect()
                        };
                        Some((files, MANAGER.watch_default(root).ok()?))
                    })
                    .await
                else {
                    return;
                };
                while let Some(events) = sub.recv().await {
                    let changed = files
                        .iter()
                        .enumerate()
                        .filter_map(|(i, path)| {
                            events
                                .iter()
                                .any(|event| {
                                    paths_equal_clean(path, Path::new(&event.absolute_path))
                                })
                                .then_some(i)
                        })
                        .collect::<Vec<_>>();
                    if changed.is_empty() {
                        continue;
                    }
                    if this
                        .update(cx, |v, cx| {
                            if index {
                                v.dirty.extend(0..v.target.paths.len());
                            } else {
                                for i in changed {
                                    if !v.target.paths[i].1 {
                                        v.dirty.insert(i);
                                    }
                                }
                            }
                            if !v.busy && !v.dirty.is_empty() {
                                v.reload(None, cx)
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }
}
