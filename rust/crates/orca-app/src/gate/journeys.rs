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

    pub(super) fn click_at(
        &self,
        position: Point<gpui::Pixels>,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.drag(position, position, cx)
    }
    pub(super) fn drag(
        &self,
        position: Point<gpui::Pixels>,
        end: Point<gpui::Pixels>,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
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
            if end != position {
                let _ = w.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: end,
                        pressed_button: Some(MouseButton::Left),
                        modifiers: Modifiers::default(),
                    }),
                    cx,
                );
            }
            let position = end;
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

#[path = "agent_hooks_journey.rs"]
mod agent_hooks;
#[path = "conflict_journey.rs"]
mod conflicts;
#[path = "scripts_journey.rs"]
mod scripts;
pub(super) async fn run(gate: &Gate, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    match name {
        "golden-agent-hooks" => agent_hooks::run(gate, cx).await,
        "golden-conflict-review" => conflicts::run(gate, cx).await,
        "golden-markdown-preview" => markdown_journey::run(gate, cx).await,
        "golden-chat" => chat_journey::run(gate, cx).await,
        "golden-chat-edges" => chat_edges::run(gate, cx).await,
        "golden-restart-terminals" => restart::run(gate, cx).await,
        "golden-preflight" => settings::preflight(gate, cx).await,
        "golden-settings-persist" => settings::run(gate, cx).await,
        "golden-review-checks" => checks::run(gate, cx).await,
        "golden-gitlab-checks" => checks::run_gitlab(gate, cx).await,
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
        "golden-workspace-scripts" => scripts::run(gate, cx).await,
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
    // Confirm focus returns to the terminal after opening and closing overlays.
    for (name, open_key, close_key) in [
        (
            "palette",
            if cfg!(target_os = "macos") {
                "cmd-j"
            } else {
                "ctrl-shift-j"
            },
            "escape",
        ),
        (
            "terminal-search",
            if cfg!(target_os = "macos") {
                "cmd-f"
            } else {
                "ctrl-shift-f"
            },
            "escape",
        ),
        ("settings", "cmd-,", "escape"),
    ] {
        gate.press_spec(open_key, cx)?;
        gate.frame(cx)?;
        gate.press_spec(close_key, cx)?;
        gate.frame(cx)?;
        let token = format!("focus-{name}-ok");
        gate.run_shell_command(&format!("echo {token}"), cx).await?;
        gate.wait_term_contains(&token, WAIT_TIMEOUT, cx).await?;
    }
    // Up in the search field must not recall shell history.
    gate.run_shell_command("echo hist-marker", cx).await?;
    gate.wait_term_count("hist-marker", 2, WAIT_TIMEOUT, cx)
        .await?;
    let search = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-shift-f"
    };
    gate.press_spec(search, cx)?;
    gate.frame(cx)?;
    gate.press_spec("up", cx)?;
    gate.press_spec("escape", cx)?;
    gate.press_spec("enter", cx)?;
    gate.run_shell_command("echo after-up-ok", cx).await?;
    gate.wait_term_count("after-up-ok", 2, WAIT_TIMEOUT, cx)
        .await?;
    let screen = gate.screen_text(cx);
    anyhow::ensure!(
        screen.matches("hist-marker").count() == 2,
        "Up in search reached the shell:\n{screen}"
    );
    // The search bar's close button sits at the top right of the tab body.
    gate.press_spec(search, cx)?;
    gate.frame(cx)?;
    let body = gate_bounds::get("tab-body-1").ok_or_else(|| anyhow::anyhow!("No tab body"))?;
    gate.click_at(
        Point::new(
            body.origin.x + body.size.width - gpui::px(30.0),
            body.origin.y + gpui::px(25.0),
        ),
        cx,
    )?;
    gate.frame(cx)?;
    // If the click missed, this text would stay in the search field.
    gate.run_shell_command("echo focus-close-ok", cx).await?;
    gate.wait_term_contains("focus-close-ok", WAIT_TIMEOUT, cx)
        .await?;
    // Workspace dialog via click + Cancel/Escape.
    gate.click("add-workspace", cx).await?;
    gate.press_spec("escape", cx)?;
    gate.frame(cx)?;
    gate.run_shell_command("echo focus-dialog-ok", cx).await?;
    gate.wait_term_contains("focus-dialog-ok", WAIT_TIMEOUT, cx)
        .await?;
    // Verify an app shortcut still fires after closing overlays.
    gate.press_spec("cmd-,", cx)?;
    gate.frame(cx)?;
    let opened = gate
        .window
        .update(cx, |shell, _, _| shell.is_settings_open())?;
    anyhow::ensure!(opened, "App shortcut Cmd-, failed after focus return");
    gate.press_spec("escape", cx)?;
    gate.frame(cx)?;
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
    // Exercise jump palette editing in the middle before creating the worktree.
    gate.press_spec(
        if cfg!(target_os = "macos") {
            "cmd-j"
        } else {
            "ctrl-shift-j"
        },
        cx,
    )?;
    gate.frame(cx)?;
    gate.type_text("abde", cx).await?;
    gate.press_spec("left", cx)?;
    gate.press_spec("left", cx)?;
    gate.type_text("c", cx).await?;
    gate.frame(cx)?;
    let query = gate.window.update(cx, |shell, _, _| {
        shell.dialog.as_ref().map(|d| d.query.clone())
    })?;
    anyhow::ensure!(
        query.as_deref() == Some("abcde"),
        "Palette middle edit failed: got {query:?}"
    );
    gate.press_spec("escape", cx)?;
    gate.frame(cx)?;
    let child_id = gate
        .create_worktree_via_ui(&repo, "main", wt_name, cx)
        .await?;
    anyhow::ensure!(child_id != orig_id, "Child worktree ID equals original ID");
    // Typing right after the create dialog closes must reach the new terminal.
    gate.run_shell_command("echo after-create-ok", cx).await?;
    gate.wait_term_contains("after-create-ok", WAIT_TIMEOUT, cx)
        .await?;
    let child_term = gate.active_term(cx);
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
    // A palette pick must focus the picked workspace's terminal, not the previous one.
    gate.press_spec(
        if cfg!(target_os = "macos") {
            "cmd-j"
        } else {
            "ctrl-shift-j"
        },
        cx,
    )?;
    gate.frame(cx)?;
    gate.type_text("repo", cx).await?;
    gate.press_spec("enter", cx)?;
    gate.frame(cx)?;
    gate.run_shell_command("echo after-palette-ok", cx).await?;
    gate.wait_term_contains("after-palette-ok", WAIT_TIMEOUT, cx)
        .await?;
    let active = gate.window.update(cx, |shell, _, cx| {
        shell.sidebar_model.read(cx).active_workspace_id.clone()
    })?;
    anyhow::ensure!(
        active.as_deref() == Some(orig_id.as_str()),
        "Palette picked {active:?}"
    );
    let leaked = cx.read_entity(&child_term, |t, _| {
        t.session().visible_text().contains("after-palette-ok")
    });
    anyhow::ensure!(!leaked, "Typing reached the previous terminal");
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
    // Focus editor via mouse click inside the tab body; Markdown opens in preview.
    gate.click("tab-body-1", cx).await?;
    gate.press_spec(
        if cfg!(target_os = "macos") {
            "cmd-shift-v"
        } else {
            "ctrl-shift-v"
        },
        cx,
    )?;
    gate.frame(cx)?;
    gate.press_spec("end", cx)?;
    gate.press_spec("enter", cx)?;
    gate.type_text(sentinel, cx).await?;
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    let editor_text = |cx: &mut AsyncApp| {
        gate.window
            .update(cx, |shell, _, cx| {
                shell.tab_groups.read(cx).active_editor_text(cx)
            })
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let before = editor_text(cx);
    // Keys used inside Find and Replace must not edit the document.
    gate.press_spec(find, cx)?;
    gate.frame(cx)?;
    gate.type_text("zq", cx).await?;
    for key in ["enter", "up", "down", "tab", "enter"] {
        gate.press_spec(key, cx)?;
        gate.frame(cx)?;
    }
    anyhow::ensure!(editor_text(cx) == before, "Find keys edited the document");
    gate.press_spec("escape", cx)?;
    gate.frame(cx)?;
    gate.type_text("Q", cx).await?;
    anyhow::ensure!(
        editor_text(cx) == before.replace(sentinel, &format!("{sentinel}Q")),
        "Escape in Replace did not return focus to the text"
    );
    gate.press_spec("backspace", cx)?;
    gate.press_spec(find, cx)?;
    gate.frame(cx)?;
    gate.press_spec("escape", cx)?;
    gate.frame(cx)?;
    gate.type_text("R", cx).await?;
    anyhow::ensure!(
        editor_text(cx) == before.replace(sentinel, &format!("{sentinel}R")),
        "Escape in Find did not return focus to the text"
    );
    gate.press_spec("backspace", cx)?;
    editor_keys::run(gate, cx).await?;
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
    // Type, move caret into the middle, and insert text to prove real TextField editing.
    gate.type_text("test: golden loop", cx).await?;
    for _ in 0..4 {
        gate.press_spec("left", cx)?;
    }
    gate.type_text("daily ", cx).await?;
    gate.frame(cx)?;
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
    std::fs::write(
        &changed,
        "export const hello = \"golden daily loop\"\nconst limit = 3;\nconst retry = true;\n",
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
    let review = |cx: &mut AsyncApp| {
        gate.window
            .update(cx, |shell, _, cx| {
                shell
                    .tab_groups
                    .read(cx)
                    .active_review_text(cx)
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    };
    gate.wait_for(
        "colored code",
        |cx| review(cx).contains("[colored]") && review(cx).contains("[ready]"),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("review-collapse", cx).await?;
    anyhow::ensure!(!review(cx).contains("golden daily loop"));
    gate.click("review-collapse", cx).await?;
    let bounds = gate_bounds::get("review-text").ok_or_else(|| anyhow::anyhow!("missing text"))?;
    let left = Point::new(
        bounds.origin.x + gpui::px(0.1),
        bounds.origin.y + gpui::px(5.),
    );
    gate.drag(
        left,
        Point::new(bounds.origin.x + bounds.size.width - gpui::px(0.1), left.y),
        cx,
    )?;
    gate.press_spec(
        if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        },
        cx,
    )?;
    anyhow::ensure!(
        review(cx).contains("[copied:const retry = true;]"),
        "wrong selection {}",
        review(cx)
    );
    let plus = |n| {
        gate_bounds::get(&format!("review-note-{n}"))
            .map(|b| b.center())
            .ok_or_else(|| anyhow::anyhow!("missing gutter {n}"))
    };
    gate.drag(plus(1)?, plus(2)?, cx)?;
    gate.type_text("range", cx).await?;
    gate.press_spec("enter", cx)?;
    gate.wait_for(
        "range saved",
        |cx| review(cx).contains("[note:1-2]"),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let palette = if cfg!(target_os = "macos") {
        "cmd-j"
    } else {
        "ctrl-shift-j"
    };
    // Save, Cancel and Escape must leave a live focus, so app shortcuts still fire.
    for close in ["save", "cancel", "escape"] {
        gate.click("review-note", cx).await?;
        gate.type_text("hi", cx).await?;
        gate_bounds::remove("review-note");
        match close {
            "save" => gate.press_spec("enter", cx)?,
            "cancel" => gate.click("review-Cancel", cx).await?,
            _ => gate.press_spec("escape", cx)?,
        }
        gate.wait_for(
            &format!("comment draft closed by {close}"),
            |_| gate_bounds::get("review-note").is_some(),
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        gate.press_spec(palette, cx)?;
        gate.frame(cx)?;
        let open = gate
            .window
            .update(cx, |shell, _, _| shell.dialog.is_some())?;
        anyhow::ensure!(open, "Focus was lost after comment {close}");
        gate.press_spec("escape", cx)?;
        gate.frame(cx)?;
    }
    std::fs::write(
        &changed,
        "// outside change\nexport const hello = \"golden daily loop\"\nconst limit = 3;\nconst retry = true;\n",
    )?;
    gate.wait_for(
        "review updates after external edit",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    shell
                        .tab_groups
                        .read(cx)
                        .active_review_text(cx)
                        .is_some_and(|t| {
                            t.contains("outside change")
                                && t.contains("[note:2-3]")
                                && t.contains("[ready]")
                        })
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("review-Stage", cx).await?;
    gate.wait_for(
        "hunk staged",
        |_| {
            git_output(
                &wt_path,
                &["-c", "core.fsmonitor=false", "show", ":src/index.ts"],
            )
            .is_ok_and(|text| text.starts_with("// outside change"))
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let context = (0..20)
        .map(|i| format!("// unchanged {i}\n"))
        .collect::<String>();
    let base = format!("// original\n{context}// bottom\n");
    std::fs::write(&changed, &base)?;
    git_output(
        &wt_path,
        &["-c", "core.fsmonitor=false", "add", "--", "src/index.ts"],
    )?;
    let long = format!(
        "// top edit\n{context}// second hunk\n{}",
        "// added\n".repeat(90)
    );
    std::fs::write(&changed, long)?;
    gate.wait_for(
        "two hunks ready",
        |cx| {
            let text = review(cx);
            text.contains("[ready]") && text.contains("second hunk") && text.contains("- // bottom")
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(review(cx).starts_with("[top:0]"));
    gate.click("↓ Change", cx).await?;
    gate.wait_for(
        "next change moved the scroll offset",
        |cx| !review(cx).starts_with("[top:0]"),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("review-note-25", cx).await?;
    gate.type_text("survives removal", cx).await?;
    gate_bounds::remove("review-pinned");
    gate_bounds::remove("review-Cancel");
    std::fs::write(&changed, base.replace("original", "first only"))?;
    gate.wait_for(
        "removed line keeps the draft editor pinned",
        |cx| {
            let text = review(cx);
            text.contains("first only")
                && text.contains("[ready]")
                && text.contains("[draft:survives removal]")
                && gate_bounds::get("review-pinned").is_some()
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.click("review-Cancel", cx).await?;
    anyhow::ensure!(!review(cx).contains("[draft:"));
    Ok(())
}

#[path = "workspace_journeys.rs"]
mod workspace_journeys;
use workspace_journeys::{
    agent_status, tab_bar_new_and_agent, workspace_terminals, worktree_remove_dirty,
};
#[path = "chat_edges_journey.rs"]
mod chat_edges;
#[path = "chat_journey.rs"]
mod chat_journey;
#[path = "checks_journey.rs"]
mod checks;
#[path = "editor_keys_journey.rs"]
mod editor_keys;
#[path = "hook_journey.rs"]
mod hook_journey;
#[path = "markdown_journey.rs"]
mod markdown_journey;
#[path = "restart.rs"]
mod restart;
#[path = "settings_journey.rs"]
mod settings;
