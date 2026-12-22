use super::*;
impl RightSidebarView {
    pub fn run(&mut self, action: ScAction, cx: &mut Context<Self>) {
        if let Some(tx) = &self.remote {
            if self.source_control.busy || self.is_folder_workspace {
                return;
            }
            let message = self.source_control.commit_message.clone();
            if matches!(action, ScAction::Commit) && message.trim().is_empty() {
                return;
            }
            self.source_control.busy = tx
                .send(crate::remote::Request::Git(
                    action,
                    message,
                    self.source_control.amend,
                ))
                .is_ok();
            cx.notify();
            return;
        }
        let Some(root) = self.explorer.root.clone() else {
            return;
        };
        let mut sc = self.source_control.clone();
        let mut search = self.search.clone();
        match action {
            ScAction::Ports => {}
            ScAction::Search if !search.searching => self.search.searching = true,
            ScAction::Search => return,
            _ if self.is_folder_workspace || sc.busy => return,
            _ => self.source_control.busy = true,
        }
        cx.notify();
        let job = cx.background_spawn(async move {
            let mut ports = PortsModel::default();
            let result = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Err(e) => Err(e.to_string()),
                Ok(rt) => rt.block_on(async {
                    let runner = orca_git::GitRunner::default();
                    match &action {
                        ScAction::Ports => {
                            let mut system = sysinfo::System::new();
                            system.refresh_processes_specifics(
                                sysinfo::ProcessesToUpdate::All,
                                sysinfo::ProcessRefreshKind::new()
                                    .with_cwd(sysinfo::UpdateKind::Always),
                            );
                            let root = root.canonicalize().map_err(|e| e.to_string())?;
                            let pids = system
                                .processes()
                                .values()
                                .filter(|p| p.cwd().is_some_and(|cwd| cwd.starts_with(&root)))
                                .map(|p| p.pid().as_u32())
                                .collect::<Vec<_>>();
                            if !pids.is_empty() {
                                ports.refresh_for_pids(&pids)
                            }
                        }
                        ScAction::Search => search.run_search_async(&root).await,
                        ScAction::Refresh => sc.refresh_async(&runner, &root).await,
                        ScAction::Commit => sc.commit_async(&runner).await?,
                        ScAction::StageFile(path) | ScAction::UnstageFile(path) => {
                            sc.set_paths_staged_async(
                                &runner,
                                &[path],
                                matches!(action, ScAction::StageFile(_)),
                            )
                            .await?
                        }
                    }
                    Ok(())
                }),
            };
            if let Err(e) = result {
                match action {
                    ScAction::Search => search.error = Some(e.into()),
                    ScAction::Ports => ports.error = Some(e.into()),
                    _ => sc.error = Some(e.into()),
                }
            }
            (root, action, ports, search, sc)
        });
        cx.spawn(async move |weak, cx| {
            let (root, action, ports, search, sc) = job.await;
            let _ = weak.update(cx, |s, cx| {
                if s.explorer.root.as_ref() != Some(&root) {
                    return;
                }
                match action {
                    ScAction::Ports => s.ports = ports,
                    ScAction::Search => s.search = search,
                    _ => s.source_control = sc,
                }
                s.sync_fields(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
