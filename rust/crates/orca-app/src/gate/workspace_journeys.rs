use super::*;
pub(super) async fn workspace_terminals(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let base = std::env::current_dir()?;
    let dir_a = base.join("ws-alpha");
    let dir_b = base.join("ws-beta");
    std::fs::create_dir_all(&dir_a)?;
    std::fs::create_dir_all(&dir_b)?;
    let canon_a = dir_a.canonicalize()?;
    let canon_b = dir_b.canonicalize()?;

    for p in [&canon_a, &canon_b] {
        gate.click("add-workspace", cx).await?;
        gate.click("field-0", cx).await?;
        gate.type_text(&p.display().to_string(), cx).await?;
        gate.click("create", cx).await?;
        let target_id = format!("local::{}", p.display());
        gate.wait_for(
            &format!("workspace {target_id} active"),
            |cx| {
                gate.window
                    .update(cx, |shell, _, cx| {
                        shell.dialog.is_none()
                            && shell
                                .sidebar_model
                                .read(cx)
                                .active_workspace_record(cx)
                                .is_some_and(|w| w.id.as_ref() == target_id)
                    })
                    .unwrap_or(false)
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
    }

    let id_a = format!("local::{}", canon_a.display());
    let id_b = format!("local::{}", canon_b.display());

    // Open ws-alpha and check pwd + start a live marker variable.
    gate.click(&format!("ws-row-{id_a}"), cx).await?;
    gate.wait_term_contains("%", WAIT_TIMEOUT, cx).await?;
    gate.run_shell_command("pwd; WS_KEEP=alpha-alive-42", cx)
        .await?;
    gate.wait_term_contains("ws-alpha", WAIT_TIMEOUT, cx)
        .await?;

    // Switch to ws-beta and check pwd + confirm it is a separate shell.
    gate.click(&format!("ws-row-{id_b}"), cx).await?;
    gate.wait_term_contains("%", WAIT_TIMEOUT, cx).await?;
    gate.run_shell_command("pwd; echo \"val=$WS_KEEP\"", cx)
        .await?;
    gate.wait_term_contains("ws-beta", WAIT_TIMEOUT, cx).await?;
    gate.wait_term_contains("val=", WAIT_TIMEOUT, cx).await?;
    let beta_term = gate.active_term(cx);
    let beta_text = cx.read_entity(&beta_term, |t, _| t.session().visible_text());
    anyhow::ensure!(
        !beta_text.contains("alpha-alive-42"),
        "ws-beta unexpectedly inherited ws-alpha shell state: {beta_text}"
    );

    // Switch back to ws-alpha and verify its shell state stayed alive.
    gate.click(&format!("ws-row-{id_a}"), cx).await?;
    gate.run_shell_command("echo \"back=$WS_KEEP\"", cx).await?;
    gate.wait_term_contains("back=alpha-alive-42", WAIT_TIMEOUT, cx)
        .await?;

    // Confirm a never-opened missing folder shows an error instead of a shell in another dir.
    let missing_path = std::env::var_os("GATE_MISSING_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Missing GATE_MISSING_DIR"))?;
    let id_missing = format!("local::{}", missing_path.display());
    gate.click(&format!("ws-row-{id_missing}"), cx).await?;
    gate.wait_for(
        "missing folder error shown in pane",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .missing_folder_error()
                        .is_some_and(|e| e.contains("Folder not found"))
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    // Capture the missing-folder error view directly.
    gate.frame(cx)?;
    gate.shot("missing-folder-error", cx)?;
    // Switch back to ws-alpha for the journey screenshot.
    gate.click(&format!("ws-row-{id_a}"), cx).await?;
    gate.frame(cx)?;
    Ok(())
}

pub(super) async fn tab_bar_new_and_agent(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    // Open a second live shell via `+` -> New Terminal.
    gate.click("tab-new-1", cx).await?;
    gate.click("new-tab-terminal", cx).await?;
    gate.wait_for(
        "second terminal tab added",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .layout
                        .groups
                        .get(&1)
                        .is_some_and(|g| g.tabs.len() == 2)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.wait_term_contains("%", WAIT_TIMEOUT, cx).await?;
    gate.run_shell_command("echo second-shell-ok", cx).await?;
    gate.wait_term_count("second-shell-ok", 2, WAIT_TIMEOUT, cx)
        .await?;

    // Launch stub agent via `+` -> Claude (from STUB_AGENT_DIR on PATH).
    gate.click("tab-new-1", cx).await?;
    gate.frame(cx)?;
    gate.shot("new-tab-menu", cx)?;
    gate.click("new-tab-agent-claude", cx).await?;
    gate.wait_for(
        "Claude tab labeled",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .layout
                        .groups
                        .get(&1)
                        .and_then(|g| g.active_tab())
                        .is_some_and(|t| t.title.as_ref() == "Claude")
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.wait_term_contains("GOLDEN_STUB_AGENT_READY", WAIT_TIMEOUT, cx)
        .await?;

    // Close the active Claude tab (confirm Stop since agent is running) and prove neighbour
    // terminal stays live (not frozen hidden) by running a fresh command in it.
    gate.click("pill-close-Claude", cx).await?;
    gate.wait_for(
        "close confirmation shown for running agent tab",
        |_| orca_workbench::gate_bounds::get("confirm-accept").is_some(),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("confirm-accept", cx).await?;
    gate.wait_for(
        "Claude tab closed leaving 2 shell tabs",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .layout
                        .groups
                        .get(&1)
                        .is_some_and(|g| g.tabs.len() == 2)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.run_shell_command("echo neighbour-live-ok", cx).await?;
    gate.wait_term_count("neighbour-live-ok", 2, WAIT_TIMEOUT, cx)
        .await?;
    Ok(())
}

pub(super) async fn worktree_remove_dirty(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    let wt_name = "golden-dirty-rm";
    let wt_id = gate
        .create_worktree_via_ui(&repo, "main", wt_name, cx)
        .await?;
    let wt_path = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join(wt_name);
    let dirty_file = wt_path.join("uncommitted.txt");
    std::fs::write(&dirty_file, "do not lose")?;

    // Open remove dialog and verify it warns about uncommitted changes and refuses normal Remove.
    gate.click(&format!("ws-remove-{wt_id}"), cx).await?;
    gate.wait_for(
        "dirty warning shown with force button",
        |_| orca_workbench::gate_bounds::get("confirm-force").is_some(),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(
        orca_workbench::gate_bounds::get("confirm-accept").is_none(),
        "Normal Remove button must not be shown for a dirty worktree"
    );
    gate.shot("worktree-remove-dirty-dialog", cx)?;
    gate.click("confirm-cancel", cx).await?;
    gate.wait_for(
        "remove dialog closed after cancel",
        |cx| {
            gate.window
                .update(cx, |shell, _, _| shell.confirm.is_none())
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(dirty_file.exists(), "Cancelled removal deleted dirty file!");

    // Reopen remove dialog and explicitly click Force remove.
    gate.click(&format!("ws-remove-{wt_id}"), cx).await?;
    gate.wait_for(
        "dirty remove dialog reopened",
        |cx| {
            gate.window
                .update(cx, |shell, _, _| {
                    matches!(
                        shell.confirm.as_ref(),
                        Some(orca_workbench::confirm::ConfirmDialog::RemoveWorkspace {
                            check: Some(
                                orca_workbench::catalog::WorktreeRemovalCheck::Dirty { .. }
                            ),
                            ..
                        })
                    )
                })
                .unwrap_or(false)
                && orca_workbench::gate_bounds::get("confirm-force").is_some()
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("confirm-force", cx).await?;
    gate.wait_for(
        "dirty worktree removed",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell.confirm.is_none()
                        && shell.sidebar_model.read(cx).row_entity(&wt_id).is_none()
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(!wt_path.exists(), "Removed worktree dir still exists");

    // Verify removing a folder workspace never deletes files on disk.
    let folder = std::env::current_dir()?.join("keep-folder");
    std::fs::create_dir_all(&folder)?;
    let keep_file = folder.join("important.txt");
    std::fs::write(&keep_file, "keep me")?;
    let canon_folder = folder.canonicalize()?;
    gate.click("add-workspace", cx).await?;
    gate.click("field-0", cx).await?;
    gate.type_text(&canon_folder.display().to_string(), cx)
        .await?;
    gate.click("create", cx).await?;
    let folder_id = format!("local::{}", canon_folder.display());
    gate.wait_for(
        "folder workspace added",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(&folder_id)
                        .is_some()
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click(&format!("ws-remove-{folder_id}"), cx).await?;
    gate.click("confirm-accept", cx).await?;
    gate.wait_for(
        "folder workspace removed from sidebar",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(&folder_id)
                        .is_none()
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(
        keep_file.exists() && std::fs::read_to_string(&keep_file)? == "keep me",
        "Removing folder workspace deleted files on disk!"
    );
    Ok(())
}

pub(super) async fn agent_status(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    use orca_workbench::data_source::AgentStatus;

    if std::env::var_os("GATE_FIRST").is_none() {
        return super::hook_journey::after_restart(gate, cx).await;
    }
    let base = std::env::current_dir()?;
    let dir_a = base.join("ws-status-a");
    let dir_b = base.join("ws-status-b");
    let ctrl = base.join("stub-ctrl");
    std::fs::create_dir_all(&dir_a)?;
    std::fs::create_dir_all(&dir_b)?;
    std::fs::create_dir_all(&ctrl)?;
    let canon_a = dir_a.canonicalize()?;
    let canon_b = dir_b.canonicalize()?;

    for p in [&canon_a, &canon_b] {
        gate.click("add-workspace", cx).await?;
        gate.click("field-0", cx).await?;
        gate.type_text(&p.display().to_string(), cx).await?;
        gate.click("create", cx).await?;
        let target_id = format!("local::{}", p.display());
        gate.wait_for(
            &format!("workspace {target_id} active"),
            |cx| {
                gate.window
                    .update(cx, |shell, _, cx| {
                        shell.dialog.is_none()
                            && shell
                                .sidebar_model
                                .read(cx)
                                .active_workspace_record(cx)
                                .is_some_and(|w| w.id.as_ref() == target_id)
                    })
                    .unwrap_or(false)
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
    }
    let id_a = format!("local::{}", canon_a.display());
    let id_b = format!("local::{}", canon_b.display());

    // Start stub agent in ws-status-a.
    gate.click(&format!("ws-row-{id_a}"), cx).await?;
    gate.wait_term_contains("%", WAIT_TIMEOUT, cx).await?;
    let term_a = gate.active_term(cx);
    gate.window.update(cx, |shell, _, _| {
        shell.agent_status.set_window_focused_override(Some(true));
    })?;
    gate.run_shell_command(&format!("stub-agent-status {}", ctrl.display()), cx)
        .await?;
    gate.wait_term_contains("STUB_STATE_WORKING", WAIT_TIMEOUT, cx)
        .await?;
    gate.wait_for(
        "ws-status-a Working + running_agents=1 + tab activity",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    let status = shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(&id_a)
                        .map(|e| e.read(cx).record.agent_status);
                    let running = shell.status_bar.read(cx).state.running_agents;
                    let tab_act = shell
                        .tab_groups
                        .read(cx)
                        .layout
                        .groups
                        .values()
                        .any(|g| g.tabs.iter().any(|t| t.has_activity));
                    matches!(status, Some(AgentStatus::Working { .. })) && running == 1 && tab_act
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.frame(cx)?;
    gate.shot("agent-status-working", cx)?;

    // Switch to ws-status-b so ws-status-a is HIDDEN and unfocused.
    gate.click(&format!("ws-row-{id_b}"), cx).await?;
    gate.wait_term_contains("%", WAIT_TIMEOUT, cx).await?;
    gate.window.update(cx, |shell, _, _| {
        shell.agent_status.set_window_focused_override(Some(false));
    })?;
    anyhow::ensure!(
        !cx.read_entity(&term_a, |t, _| t.is_visible()),
        "Hidden workspace terminal must not be visible"
    );

    // Emit needs-input while hidden.
    std::fs::write(ctrl.join("go-needs-input"), "1")?;
    gate.wait_for(
        "hidden ws-status-a NeedsAttention + unread=1 + Gate admitted",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    let row = shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(&id_a)
                        .map(|e| e.read(cx).record.clone());
                    let running = shell.status_bar.read(cx).state.running_agents;
                    let admitted = shell.agent_status.admitted_notifications();
                    row.is_some_and(|r| {
                        r.agent_status == AgentStatus::NeedsAttention && r.unread_count == 1
                    }) && running == 0
                        && admitted
                            .iter()
                            .any(|(t, m)| t.workspace_id == id_a && m.title.contains("needs input"))
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.frame(cx)?;
    gate.shot("agent-status-needs-input", cx)?;

    // Emit done while still hidden.
    std::fs::write(ctrl.join("go-done"), "1")?;
    gate.wait_for(
        "hidden ws-status-a Idle + unread=1 + finished Gate admitted",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    let row = shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(&id_a)
                        .map(|e| e.read(cx).record.clone());
                    let admitted = shell.agent_status.admitted_notifications();
                    row.is_some_and(|r| r.agent_status == AgentStatus::Idle && r.unread_count == 1)
                        && admitted
                            .iter()
                            .any(|(t, m)| t.workspace_id == id_a && m.title.contains("finished"))
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.frame(cx)?;
    gate.shot("agent-status-done-unread", cx)?;

    // Simulate notification click + focused window: clears unread.
    gate.window.update(cx, |shell, window, cx| {
        shell.agent_status.set_window_focused_override(Some(true));
        let ok = shell.reveal(&id_a, Some(1), window, cx);
        assert!(ok, "reveal ws-status-a must succeed");
    })?;
    gate.wait_for(
        "focus clears unread on ws-status-a",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(&id_a)
                        .is_some_and(|e| e.read(cx).record.unread_count == 0)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.frame(cx)?;
    gate.shot("agent-status-cleared", cx)?;

    // Exit stub agent back to shell and confirm state stays cleared.
    std::fs::write(ctrl.join("go-exit"), "1")?;
    gate.wait_term_contains("STUB_EXITED", WAIT_TIMEOUT, cx)
        .await?;
    gate.wait_for(
        "shell prompt after stub exit",
        |cx| {
            cx.read_entity(&term_a, |t, _| {
                t.session().visible_text().trim_end().ends_with('%')
            })
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.window.update(cx, |shell, _, cx| {
        let row = shell
            .sidebar_model
            .read(cx)
            .row_entity(&id_a)
            .map(|e| e.read(cx).record.clone())
            .expect("ws-status-a exists");
        assert_eq!(row.agent_status, AgentStatus::Idle);
        assert_eq!(row.unread_count, 0);
        assert_eq!(shell.status_bar.read(cx).state.running_agents, 0);
        let any_activity = shell
            .tab_groups
            .read(cx)
            .layout
            .groups
            .values()
            .any(|g| g.tabs.iter().any(|t| t.has_activity));
        assert!(!any_activity, "tab activity should be clear after exit");
    })?;
    super::hook_journey::before_restart(gate, &term_a, (&id_a, &id_b), cx).await
}
