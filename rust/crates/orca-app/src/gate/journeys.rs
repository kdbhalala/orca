//! End-to-end golden journeys driving the real hidden desktop window via GPUI input dispatch.

use super::Gate;
use gpui::{
    AnyWindowHandle, AppContext as _, AsyncApp, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, Point,
};
use orca_workbench::gate_bounds;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const WAIT_TIMEOUT: Duration = Duration::from_secs(15);

impl Gate {
    pub(super) fn screen_text(&self, cx: &mut AsyncApp) -> String {
        let term = self.active_term(cx);
        let term_text = cx.read_entity(&term, |t, _| t.session().visible_text());
        let extra = self
            .window
            .update(cx, |shell, _, cx| {
                let tabs = shell.tab_groups.read(cx);
                let missing = tabs
                    .missing_folder_error()
                    .map(|e| format!("\n--- MISSING ---\n{e}"))
                    .unwrap_or_default();
                let editor = tabs
                    .active_editor_text(cx)
                    .map(|s| format!("\n--- EDITOR ---\n{s}"))
                    .unwrap_or_default();
                let review = tabs
                    .active_review_text(cx)
                    .map(|s| format!("\n--- REVIEW ---\n{s}"))
                    .unwrap_or_default();
                let sc = shell.right.read(cx);
                let sc_err = sc
                    .source_control
                    .error
                    .as_ref()
                    .map(|e| format!("\n--- SC_ERROR ---\n{e}"))
                    .unwrap_or_default();
                let sc_note = sc
                    .source_control
                    .status_note
                    .as_ref()
                    .map(|e| format!("\n--- SC_NOTE ---\n{e}"))
                    .unwrap_or_default();
                let ws = shell
                    .sidebar_model
                    .read(cx)
                    .active_workspace_record(cx)
                    .map(|r| format!("\n--- ACTIVE_WS ---\n{} ({:?})", r.name, r.path))
                    .unwrap_or_default();
                format!("{ws}{missing}{sc_note}{sc_err}{editor}{review}")
            })
            .unwrap_or_default();
        format!("{term_text}{extra}")
    }

    async fn wait_for<F>(
        &self,
        desc: &str,
        mut pred: F,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()>
    where
        F: FnMut(&mut AsyncApp) -> bool,
    {
        let start = Instant::now();
        loop {
            self.frame(cx)?;
            if pred(cx) {
                return Ok(());
            }
            anyhow::ensure!(start.elapsed() < timeout, "Timed out waiting for: {desc}");
            self.pause(Duration::from_millis(5), cx).await;
        }
    }

    async fn click(&self, id: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let mut target = None;
        self.wait_for(
            &format!("element bounds '{id}'"),
            |cx| {
                let _ = cx;
                target = gate_bounds::get(id);
                target.is_some()
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        let bounds = target.ok_or_else(|| anyhow::anyhow!("Missing bounds for {id}"))?;
        let pos = Point::new(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        self.click_at(pos, cx)?;
        self.frame(cx)?;
        Ok(())
    }

    fn click_at(&self, position: Point<gpui::Pixels>, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let win = AnyWindowHandle::from(self.window);
        win.update(cx, |_, w, cx| {
            let _ = w.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            let _ = w.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            let _ = w.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        })
    }

    fn press(&self, key: Keystroke, cx: &mut AsyncApp) -> anyhow::Result<()> {
        AnyWindowHandle::from(self.window).update(cx, |_, w, cx| {
            w.dispatch_keystroke(key, cx);
        })
    }

    fn press_spec(&self, spec: &'static str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let key = Keystroke::parse(spec).map_err(|e| anyhow::anyhow!("{e}"))?;
        self.press(key, cx)
    }

    async fn type_text(&self, text: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for ch in text.chars() {
            let s = ch.to_string();
            let key = if ch == ' ' {
                Keystroke {
                    modifiers: Modifiers::default(),
                    key: "space".into(),
                    key_char: Some(" ".into()),
                }
            } else if ch == '\n' {
                Keystroke::parse("enter")?
            } else if ch.is_ascii_uppercase() {
                Keystroke {
                    modifiers: Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    key: ch.to_ascii_lowercase().to_string(),
                    key_char: Some(s),
                }
            } else {
                Keystroke {
                    modifiers: Modifiers::default(),
                    key: s.clone(),
                    key_char: Some(s),
                }
            };
            self.press(key, cx)?;
            self.pause(Duration::from_millis(1), cx).await;
        }
        self.frame(cx)?;
        Ok(())
    }

    async fn run_shell_command(&self, cmd: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.type_text(cmd, cx).await?;
        self.press_spec("enter", cx)?;
        self.frame(cx)?;
        Ok(())
    }

    async fn wait_term_contains(
        &self,
        needle: &str,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.wait_for(
            &format!("terminal containing '{needle}'"),
            |cx| {
                let term = self.active_term(cx);
                cx.read_entity(&term, |t, _| t.session().visible_text().contains(needle))
            },
            timeout,
            cx,
        )
        .await
    }

    async fn wait_term_count(
        &self,
        needle: &str,
        min_count: usize,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.wait_for(
            &format!("terminal containing '{needle}' >= {min_count} times"),
            |cx| {
                let term = self.active_term(cx);
                cx.read_entity(&term, |t, _| {
                    t.session().visible_text().matches(needle).count() >= min_count
                })
            },
            timeout,
            cx,
        )
        .await
    }

    /// Creates a git worktree through the real `+ Workspace` dialog UI.
    async fn create_worktree_via_ui(
        &self,
        repo: &Path,
        base: &str,
        name: &str,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<String> {
        let canonical = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
        self.click("add-workspace", cx).await?;
        self.click("mode-1", cx).await?;
        self.click("field-0", cx).await?;
        self.type_text(&canonical.display().to_string(), cx).await?;
        self.click("field-1", cx).await?;
        self.type_text(base, cx).await?;
        self.click("field-2", cx).await?;
        self.type_text(name, cx).await?;
        self.click("create", cx).await?;
        self.wait_for(
            &format!("worktree '{name}' created and active"),
            |cx| {
                self.window
                    .update(cx, |shell, _, cx| {
                        shell.dialog.is_none()
                            && shell
                                .sidebar_model
                                .read(cx)
                                .active_workspace_record(cx)
                                .is_some_and(|w| w.name.as_ref() == name)
                    })
                    .unwrap_or(false)
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        let id = self.window.update(cx, |shell, _, cx| {
            shell
                .sidebar_model
                .read(cx)
                .active_workspace_record(cx)
                .map(|w| w.id.to_string())
                .unwrap_or_default()
        })?;
        Ok(id)
    }
}

pub(super) async fn run(gate: &Gate, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    match name {
        "golden-restart-terminals" => {
            let first = std::env::var_os("GATE_FIRST").is_some();
            let path = std::env::current_dir()?.join("shell-pids");
            if first {
                gate.run_shell_command("echo restored-$$", cx).await?;
                let pid = cx
                    .read_entity(&gate.term, |t, _| t.session().pid())
                    .ok_or_else(|| anyhow::anyhow!("Missing shell PID"))?;
                gate.wait_term_contains(&format!("restored-{pid}"), WAIT_TIMEOUT, cx)
                    .await?;
                gate.press_spec("cmd-d", cx)?;
                gate.frame(cx)?;
                let other = gate.active_term(cx);
                gate.wait(&other, super::prompt_visible, cx).await?;
                gate.run_shell_command("echo restored-$$", cx).await?;
            }
            let mut ids = gate.window.update(cx, |shell, _, cx| {
                shell
                    .tab_groups
                    .read(cx)
                    .all_terminal_views(cx)
                    .iter()
                    .filter_map(|v| v.read(cx).session().pid())
                    .collect::<Vec<_>>()
            })?;
            ids.sort_unstable();
            anyhow::ensure!(ids.len() == 2, "Expected two shells");
            if first {
                std::fs::write(&path, format!("{ids:?}"))?;
            } else {
                anyhow::ensure!(
                    std::fs::read_to_string(path)? == format!("{ids:?}"),
                    "Shell PIDs changed"
                );
            }
            gate.wait_for(
                "restored screens",
                |cx| {
                    gate.window
                        .update(cx, |shell, _, cx| {
                            shell
                                .tab_groups
                                .read(cx)
                                .all_terminal_views(cx)
                                .iter()
                                .all(|v| {
                                    let s = v.read(cx).session();
                                    s.pid().is_some_and(|pid| {
                                        s.visible_text().contains(&format!("restored-{pid}"))
                                    })
                                })
                        })
                        .unwrap_or(false)
                },
                WAIT_TIMEOUT,
                cx,
            )
            .await?;
            Ok(())
        }
        "golden-fresh-profile-terminal" => fresh_profile_terminal(gate, cx).await,
        "golden-shell-command" => shell_command(gate, cx).await,
        "golden-agent-tui-launch" => agent_tui_launch(gate, cx).await,
        "golden-shell-after-agent-exit" => shell_after_agent_exit(gate, cx).await,
        "golden-worktree-create-switch" => worktree_create_switch(gate, cx).await,
        "golden-file-open-edit-save" => file_open_edit_save(gate, cx).await,
        "golden-source-control-commit" => source_control_commit(gate, cx).await,
        "golden-source-control-open-diff" => source_control_open_diff(gate, cx).await,
        "golden-workspace-terminals" => workspace_terminals(gate, cx).await,
        "golden-tab-bar-new-and-agent" => tab_bar_new_and_agent(gate, cx).await,
        "golden-worktree-remove-dirty" => worktree_remove_dirty(gate, cx).await,
        "golden-agent-status" => agent_status(gate, cx).await,
        other => anyhow::bail!("Unknown journey: {other}"),
    }
}

pub(super) fn wait_footprint_ack() {
    println!("footprint_ready");
    let _ = io::stdout().flush();
    // Runner writes a newline once `footprint -j` finishes; time out so standalone runs still exit.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(Duration::from_secs(5));
}

fn repo_env() -> anyhow::Result<PathBuf> {
    std::env::var_os("GATE_REPO")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Missing GATE_REPO"))
}

fn git_output(repo: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git").current_dir(repo).args(args).output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn has_csi_reply(text: &str) -> bool {
    text.contains("997;1n") || text.contains("997;2n")
}

async fn fresh_profile_terminal(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let marker = "orca-fresh-echo-ok";
    let term_text = cx.read_entity(&gate.term, |t, _| t.session().visible_text());
    anyhow::ensure!(!has_csi_reply(&term_text), "Unexpected CSI reply on boot");
    // Input must go through GPUI key dispatch into the focused terminal.
    gate.type_text(marker, cx).await?;
    gate.wait_term_contains(marker, WAIT_TIMEOUT, cx).await?;
    gate.press_spec("ctrl-u", cx)?;
    Ok(())
}

async fn shell_command(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let marker = "orca-e2e-alive-check";
    let initial = cx.read_entity(&gate.term, |t, _| t.session().visible_text());
    anyhow::ensure!(!has_csi_reply(&initial), "Unexpected CSI reply on boot");
    gate.run_shell_command(&format!("echo {marker}"), cx)
        .await?;
    // Marker must appear in both echoed input and command output.
    gate.wait_term_count(marker, 2, WAIT_TIMEOUT, cx).await?;
    let split_cmd = r#"echo "split-""cmd-ok""#;
    gate.run_shell_command(split_cmd, cx).await?;
    gate.wait_term_contains("split-cmd-ok", WAIT_TIMEOUT, cx)
        .await?;
    let final_text = cx.read_entity(&gate.term, |t, _| t.session().visible_text());
    anyhow::ensure!(
        !has_csi_reply(&final_text),
        "Unexpected CSI reply after command"
    );
    Ok(())
}

async fn agent_tui_launch(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    // Rust workbench has no new-tab agent launcher menu yet; invoke the stub agent in the shell.
    gate.run_shell_command("golden-stub-agent", cx).await?;
    gate.wait_term_contains("GOLDEN_STUB_AGENT_READY", WAIT_TIMEOUT, cx)
        .await?;
    gate.type_text("hello from e2e", cx).await?;
    gate.press_spec("shift-enter", cx)?;
    gate.type_text("second line", cx).await?;
    gate.wait_for(
        "stub agent multiline composer",
        |cx| {
            let text = cx.read_entity(&gate.term, |t, _| t.session().visible_text());
            text.contains("> hello from e2e") && text.contains("  second line")
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let text = cx.read_entity(&gate.term, |t, _| t.session().visible_text());
    anyhow::ensure!(
        !text.contains("GOLDEN_STUB_AGENT_SUBMITTED"),
        "Shift+Enter submitted the composer instead of inserting a newline"
    );
    Ok(())
}

async fn shell_after_agent_exit(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.run_shell_command("golden-stub-agent", cx).await?;
    gate.wait_term_contains("GOLDEN_STUB_AGENT_READY", WAIT_TIMEOUT, cx)
        .await?;
    gate.run_shell_command("exit", cx).await?;
    gate.wait_term_contains("GOLDEN_STUB_AGENT_EXITED", WAIT_TIMEOUT, cx)
        .await?;
    gate.wait_for(
        "shell prompt after agent exit",
        |cx| {
            cx.read_entity(&gate.term, |t, _| {
                t.session().visible_text().trim_end().ends_with('%')
            })
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.run_shell_command(r#"echo "after-""agent""#, cx)
        .await?;
    gate.wait_term_contains("after-agent", WAIT_TIMEOUT, cx)
        .await?;
    gate.press_spec("shift-enter", cx)?;
    gate.run_shell_command(r#"echo "after-shift-""enter""#, cx)
        .await?;
    gate.wait_term_contains("after-shift-enter", WAIT_TIMEOUT, cx)
        .await?;
    Ok(())
}

async fn worktree_create_switch(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    let canonical = repo.canonicalize().unwrap_or_else(|_| repo.clone());
    // Add the repo folder workspace via the real `+ Workspace` dialog UI.
    gate.click("add-workspace", cx).await?;
    gate.click("field-0", cx).await?;
    gate.type_text(&canonical.display().to_string(), cx).await?;
    gate.click("create", cx).await?;
    let orig_id = format!("local::{}", canonical.display());
    gate.wait_for(
        "repo folder workspace added and active",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell.dialog.is_none()
                        && shell
                            .sidebar_model
                            .read(cx)
                            .active_workspace_record(cx)
                            .is_some_and(|w| w.id.as_ref() == orig_id)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let wt_name = "golden-switch";
    let child_id = gate
        .create_worktree_via_ui(&repo, "main", wt_name, cx)
        .await?;
    anyhow::ensure!(child_id != orig_id, "Child worktree ID equals original ID");
    let wt_list = git_output(&repo, &["worktree", "list", "--porcelain"])?;
    anyhow::ensure!(
        wt_list.contains(wt_name),
        "Git worktree list missing {wt_name}: {wt_list}"
    );
    // Switch back to the original workspace row via real mouse click.
    gate.click(&format!("ws-row-{orig_id}"), cx).await?;
    gate.wait_for(
        "switched back to original workspace",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .sidebar_model
                        .read(cx)
                        .active_workspace_record(cx)
                        .is_some_and(|w| w.id.as_ref() == orig_id)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    // Switch back to the created worktree so screenshot proves both exist.
    gate.click(&format!("ws-row-{child_id}"), cx).await?;
    gate.wait_for(
        "switched to child worktree",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .sidebar_model
                        .read(cx)
                        .active_workspace_record(cx)
                        .is_some_and(|w| w.id.as_ref() == child_id)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    Ok(())
}

async fn file_open_edit_save(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    let wt_name = "golden-file-save";
    let _wt_id = gate
        .create_worktree_via_ui(&repo, "main", wt_name, cx)
        .await?;
    let wt_path = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join(wt_name);
    let readme_path = wt_path.join("README.md");
    let sentinel = "Golden file save verified";

    gate.click("rsb-tab-Files", cx).await?;
    gate.click("exp-README.md", cx).await?;
    gate.wait_for(
        "README.md loaded in editor",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .active_editor_text(cx)
                        .is_some_and(|t| t.contains("Orca E2E Test Repo"))
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    // Focus editor via mouse click inside the tab body.
    gate.click("tab-body-1", cx).await?;
    gate.press_spec("end", cx)?;
    gate.press_spec("enter", cx)?;
    gate.type_text(sentinel, cx).await?;
    gate.press_spec(
        if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        },
        cx,
    )?;
    gate.wait_for(
        "saved sentinel on disk",
        |_| {
            std::fs::read_to_string(&readme_path)
                .map(|s| s.contains(sentinel))
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    // Wait until editor clears dirty flag before closing tab.
    gate.wait_for(
        "editor clean after save",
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
                        .is_some_and(|t| !t.dirty)
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("pill-close-README.md", cx).await?;
    gate.wait_for(
        "README.md tab closed",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell.tab_groups.read(cx).active_editor_text(cx).is_none()
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("exp-README.md", cx).await?;
    gate.wait_for(
        "reopened README.md contains sentinel",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .active_editor_text(cx)
                        .is_some_and(|t| t.contains(sentinel))
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    Ok(())
}

async fn source_control_commit(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    let wt_name = "golden-commit";
    let _wt_id = gate
        .create_worktree_via_ui(&repo, "main", wt_name, cx)
        .await?;
    let wt_path = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join(wt_name);
    let hook_marker = std::env::var_os("GATE_HOOK_MARKER")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Missing GATE_HOOK_MARKER"))?;
    let changed = wt_path.join("src/index.ts");
    let original = std::fs::read_to_string(&changed)?;
    std::fs::write(
        &changed,
        original.replace(
            r#"export const hello = "world""#,
            r#"export const hello = "golden daily loop""#,
        ),
    )?;

    gate.click("rsb-tab-Git", cx).await?;
    gate.click("sc-act-s-src/index.ts", cx).await?;
    gate.wait_for(
        "src/index.ts moved to staged",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .right
                        .read(cx)
                        .source_control
                        .staged()
                        .iter()
                        .any(|e| e.path == "src/index.ts")
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("sc-commit-input", cx).await?;
    gate.type_text("test: golden daily loop", cx).await?;
    gate.click("sc-commit-btn", cx).await?;
    gate.wait_for(
        "staged list cleared after commit",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    let sc = &shell.right.read(cx).source_control;
                    !sc.busy && sc.staged().is_empty()
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.wait_for(
        "worktree clean after commit",
        |_| {
            git_output(&wt_path, &["--no-optional-locks", "status", "--porcelain"])
                .map(|s| s.trim().is_empty())
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let subject = git_output(&wt_path, &["show", "-s", "--format=%s", "HEAD"])?;
    anyhow::ensure!(
        subject.trim() == "test: golden daily loop",
        "Unexpected commit subject: {subject:?}"
    );
    anyhow::ensure!(hook_marker.exists(), "Pre-commit hook did not run");
    Ok(())
}

async fn source_control_open_diff(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    let wt_name = "golden-open-diff";
    let _wt_id = gate
        .create_worktree_via_ui(&repo, "main", wt_name, cx)
        .await?;
    let wt_path = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join(wt_name);
    let changed = wt_path.join("src/index.ts");
    let original = std::fs::read_to_string(&changed)?;
    std::fs::write(
        &changed,
        original.replace(
            r#"export const hello = "world""#,
            r#"export const hello = "golden daily loop""#,
        ),
    )?;

    gate.click("rsb-tab-Git", cx).await?;
    gate.click("sc-open-u-src/index.ts", cx).await?;
    gate.wait_for(
        "diff view shows removed and added lines",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .active_review_text(cx)
                        .is_some_and(|t| {
                            t.contains(r#"export const hello = "world""#)
                                && t.contains(r#"export const hello = "golden daily loop""#)
                        })
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    Ok(())
}

async fn workspace_terminals(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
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

async fn tab_bar_new_and_agent(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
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

async fn worktree_remove_dirty(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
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

async fn agent_status(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    use orca_workbench::data_source::AgentStatus;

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
    Ok(())
}
