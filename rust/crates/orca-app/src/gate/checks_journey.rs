//! See a review with its failed check first, rerun it, then merge through the confirm dialog.
//! `gh` and `glab` are fake scripts `bench/journeys.py` puts on PATH; nothing real is called.

use std::path::PathBuf;

use super::{Gate, WAIT_TIMEOUT, git_output, repo_env, settings};
use gpui::AsyncApp;

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let state = PathBuf::from(
        std::env::var_os("GATE_GH_STATE")
            .ok_or_else(|| anyhow::anyhow!("Missing GATE_GH_STATE"))?,
    );
    let calls = || std::fs::read_to_string(state.join("calls")).unwrap_or_default();
    let repo = repo_env()?;
    gate.create_worktree_via_ui(&repo, "main", "topic", cx)
        .await?;
    let worktree = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join("topic");
    let branch = git_output(&worktree, &["symbolic-ref", "--short", "HEAD"])?;
    let branch = branch.trim();
    // Added after the worktree exists, so nothing fetches from it.
    git_output(
        &worktree,
        &["remote", "add", "origin", "git@github.com:acme/widgets.git"],
    )?;
    git_output(
        &worktree,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            "HEAD",
        ],
    )?;
    anyhow::ensure!(calls().is_empty(), "gh ran while the tab was hidden");
    // A hidden window is never the window in use.
    gate.window.update(cx, |shell, _, cx| {
        shell
            .checks
            .update(cx, |panel, cx| panel.set_window_active(true, cx));
    })?;
    gate.click("rsb-tab-Checks", cx).await?;
    let text = expect(gate, "check Failed lint", cx).await?;
    let failed = text.find("check Failed lint");
    let passed = text.find("check Passed build");
    anyhow::ensure!(
        failed.is_some() && failed < passed,
        "Failed check is not first:\n{text}"
    );

    shoot(gate, &state, "dark", cx).await?;
    settings::theme(gate, "up", cx)?;
    shoot(gate, &state, "light", cx).await?;
    settings::theme(gate, "down", cx)?;
    show(gate, &state, "none", "no review", cx).await?;
    gate.click("checks-new", cx).await?;
    gate.frame(cx)?;
    // Escape closes the PR form and returns focus to the terminal.
    gate.press_spec("escape", cx)?;
    gate.frame(cx)?;
    gate.run_shell_command("echo focus-pr-form-ok", cx).await?;
    gate.wait_term_contains("focus-pr-form-ok", WAIT_TIMEOUT, cx)
        .await?;
    gate.click("checks-new", cx).await?;
    gate.frame(cx)?;
    gate.click("checks-cancel", cx).await?;
    gate.run_shell_command("echo focus-pr-cancel-ok", cx)
        .await?;
    gate.wait_term_contains("focus-pr-cancel-ok", WAIT_TIMEOUT, cx)
        .await?;
    gate.click("checks-new", cx).await?;
    gate.frame(cx)?;
    gate.shot("checks-create", cx)?;
    gate.click("checks-body", cx).await?;
    gate.window.update(cx, |shell, window, cx| {
        shell.checks.update(cx, |panel, cx| {
            panel.insert("Exports widgets.\r\n\r\n- one file per widget", cx);
            if let Some(field) = panel.focused_form_field() {
                use gpui::EntityInputHandler as _;
                // Edit in the middle and simulate one IME composition through EntityInputHandler.
                field.update(cx, |f, cx| {
                    let end = f.value().chars().count();
                    let at = end.saturating_sub(6); // before "widget"
                    f.set_selection_chars(at..at, cx);
                    f.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
                    f.replace_text_in_range(None, "你好 ", window, cx);
                });
            }
        });
    })?;
    gate.frame(cx)?;
    gate.shot("checks-create-body", cx)?;
    // The fake answers `pr create` by switching back to the review.
    gate.click("checks-create", cx).await?;
    expect(gate, "check Failed lint", cx).await?;
    anyhow::ensure!(calls().matches("pr create").count() == 1, "{}", calls());
    gate.run_shell_command("echo focus-pr-created-ok", cx)
        .await?;
    gate.wait_term_contains("focus-pr-created-ok", WAIT_TIMEOUT, cx)
        .await?;
    let body = std::fs::read_to_string(state.join("body"))?;
    anyhow::ensure!(
        body.contains("widgets.\n\n- one file per 你好 widget"),
        "{body}"
    );

    // With a failed check, a running one and a local commit, the confirmation says so.
    git_output(
        &worktree,
        &[
            "-c",
            "user.name=Gate",
            "-c",
            "user.email=gate@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "local only",
        ],
    )?;
    show(gate, &state, "mixed", "pushed=false", cx).await?;
    gate.click("checks-merge", cx).await?;
    gate.frame(cx)?;
    gate.shot("checks-confirm-warning", cx)?;
    gate.click("confirm-cancel", cx).await?;
    git_output(
        &worktree,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            "HEAD",
        ],
    )?;
    show(gate, &state, "mixed", "pushed=true", cx).await?;

    gate.click("checks-rerun", cx).await?;
    expect(gate, "check Passed lint", cx).await?;
    anyhow::ensure!(
        calls().matches("rerun-failed-jobs").count() == 1,
        "{}",
        calls()
    );

    gate.click("checks-merge", cx).await?;
    gate.frame(cx)?;
    anyhow::ensure!(!calls().contains("pr merge"), "Merged without confirming");
    gate.shot("checks-confirm", cx)?;
    gate.click("confirm-accept", cx).await?;
    expect(gate, "Merged", cx).await?;
    let calls = calls();
    anyhow::ensure!(
        calls.matches("pr merge").count() == 1
            && calls.contains("--squash")
            && calls.contains("--match-head-commit="),
        "{calls}"
    );
    // Leaves running checks, shown or hidden, for an idle CPU measurement at the final pause.
    if let Ok(idle) = std::env::var("GATE_CHECKS_IDLE") {
        std::fs::remove_file(state.join("merged"))?;
        std::fs::remove_file(state.join("rerun"))?;
        show(gate, &state, "mixed", "check Pending", cx).await?;
        if idle == "hidden" {
            gate.click("rsb-tab-Files", cx).await?;
        }
        // Sampled here: the final pause blocks the UI thread, so no timer would fire.
        println!("idle_ready");
        gate.pause(std::time::Duration::from_secs(70), cx).await;
    }
    Ok(())
}

/// A self-managed GitLab with a nested group: the failed job first, retry it, then merge through
/// the confirm dialog. `glab` is the fake script `bench/journeys.py` puts on PATH.
pub(super) async fn run_gitlab(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let state = PathBuf::from(
        std::env::var_os("GATE_GLAB_STATE")
            .ok_or_else(|| anyhow::anyhow!("Missing GATE_GLAB_STATE"))?,
    );
    let calls = || std::fs::read_to_string(state.join("calls")).unwrap_or_default();
    let repo = repo_env()?;
    gate.create_worktree_via_ui(&repo, "main", "topic", cx)
        .await?;
    let worktree = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .join("topic");
    let branch = git_output(&worktree, &["symbolic-ref", "--short", "HEAD"])?;
    git_output(
        &worktree,
        &[
            "remote",
            "add",
            "origin",
            "git@git.corp.example:acme/platform/widgets.git",
        ],
    )?;
    git_output(
        &worktree,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{}", branch.trim()),
            "HEAD",
        ],
    )?;
    anyhow::ensure!(calls().is_empty(), "glab ran while the tab was hidden");
    gate.window.update(cx, |shell, _, cx| {
        shell
            .checks
            .update(cx, |panel, cx| panel.set_window_active(true, cx));
    })?;
    gate.click("rsb-tab-Checks", cx).await?;
    let text = expect(gate, "check Failed lint", cx).await?;
    anyhow::ensure!(
        text.contains("!12")
            && text.find("check Failed lint") < text.find("check Warning audit")
            && text.find("check Warning audit") < text.find("check Passed build"),
        "Wrong order:\n{text}"
    );

    for theme in ["dark", "light"] {
        if theme == "light" {
            settings::theme(gate, "up", cx)?;
        }
        for (mode, needle) in [
            ("mixed", "check Failed lint"),
            ("none", "no review"),
            ("signedout", "is signed out"),
        ] {
            show(gate, &state, mode, needle, cx).await?;
            gate.shot(&format!("gitlab-{mode}-{theme}"), cx)?;
            if mode == "none" {
                gate.click("checks-new", cx).await?;
                gate.frame(cx)?;
                gate.shot(&format!("gitlab-create-{theme}"), cx)?;
                gate.click("checks-cancel", cx).await?;
            }
        }
    }
    settings::theme(gate, "down", cx)?;
    show(gate, &state, "mixed", "check Failed lint", cx).await?;

    gate.click("checks-rerun", cx).await?;
    expect(gate, "check Passed lint", cx).await?;
    // The failed job and the allowed failure, once each, as GitLab's own retry does.
    for job in ["/jobs/2/retry", "/jobs/4/retry"] {
        anyhow::ensure!(calls().matches(job).count() == 1, "{}", calls());
    }

    gate.click("checks-merge", cx).await?;
    gate.frame(cx)?;
    anyhow::ensure!(!calls().contains("-X PUT"), "Merged without confirming");
    gate.shot("gitlab-confirm", cx)?;
    gate.click("confirm-accept", cx).await?;
    expect(gate, "Merged", cx).await?;
    let calls = calls();
    anyhow::ensure!(calls.matches("-X PUT").count() == 1, "{calls}");
    let body = std::fs::read_to_string(state.join("merge-body"))?;
    let head = git_output(&worktree, &["rev-parse", "HEAD"])?;
    anyhow::ensure!(
        body.contains(head.trim()) && body.contains("\"squash\":false"),
        "{body}"
    );
    Ok(())
}

fn panel_text(gate: &Gate, cx: &mut AsyncApp) -> String {
    gate.window
        .update(cx, |shell, _, cx| shell.checks.read(cx).gate_text())
        .unwrap_or_default()
}

/// Waits for a settled read that contains `needle`.
async fn expect(gate: &Gate, needle: &str, cx: &mut AsyncApp) -> anyhow::Result<String> {
    let done = gate
        .wait_for(
            &format!("checks panel containing '{needle}'"),
            |cx| {
                let text = panel_text(gate, cx);
                text.contains("busy=None") && text.contains(needle)
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await;
    let text = panel_text(gate, cx);
    done.map_err(|e| anyhow::anyhow!("{e}\n{text}"))?;
    Ok(text)
}

async fn show(
    gate: &Gate,
    state: &std::path::Path,
    mode: &str,
    needle: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    std::fs::write(state.join("mode"), mode)?;
    gate.click("checks-refresh", cx).await?;
    expect(gate, needle, cx).await?;
    gate.frame(cx)?;
    Ok(())
}

async fn shoot(
    gate: &Gate,
    state: &std::path::Path,
    theme: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    for (mode, needle) in [
        ("mixed", "check Failed lint"),
        ("none", "no review"),
        ("signedout", "is signed out"),
    ] {
        show(gate, state, mode, needle, cx).await?;
        gate.shot(&format!("checks-{mode}-{theme}"), cx)?;
    }
    Ok(())
}
