//! `orca.yaml` scripts: approve once, ask again after a change, and a failed archive keeps the folder.

use super::{Gate, WAIT_TIMEOUT, git_output, repo_env};
use gpui::AsyncApp;
use orca_workbench::gate_bounds;
use std::path::Path;

async fn submit_create(
    gate: &Gate,
    repo: &Path,
    name: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    gate.click("add-workspace", cx).await?;
    gate.click("mode-1", cx).await?;
    gate.click("field-0", cx).await?;
    gate.type_text(&repo.display().to_string(), cx).await?;
    gate.click("field-1", cx).await?;
    gate.type_text("main", cx).await?;
    gate.click("field-2", cx).await?;
    gate.type_text(name, cx).await?;
    gate.click("create", cx).await
}

async fn wait_element(gate: &Gate, id: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.wait_for(id, |_| gate_bounds::get(id).is_some(), WAIT_TIMEOUT, cx)
        .await
}

fn tabs(gate: &Gate, cx: &mut AsyncApp) -> Vec<(String, String)> {
    gate.window
        .update(cx, |shell, _, cx| shell.gate_tab_texts(cx))
        .unwrap_or_default()
}

/// Waits until the workspace is active and the tab named `title` shows `needle`.
async fn wait_tab(
    gate: &Gate,
    workspace: &str,
    title: &str,
    needle: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<String> {
    let found = gate
        .wait_for(
            &format!("'{needle}' in tab '{title}' of {workspace}"),
            |cx| {
                active(gate, cx).is_some_and(|(n, _)| n == workspace)
                    && tabs(gate, cx)
                        .iter()
                        .any(|(t, text)| t == title && text.contains(needle))
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await;
    found.map_err(|e| anyhow::anyhow!("{e}: {:?}", tabs(gate, cx)))?;
    Ok(active(gate, cx).map(|(_, id)| id).unwrap_or_default())
}

fn active(gate: &Gate, cx: &mut AsyncApp) -> Option<(String, String)> {
    gate.window
        .update(cx, |shell, _, cx| {
            shell
                .sidebar_model
                .read(cx)
                .active_workspace_record(cx)
                .map(|w| (w.name.to_string(), w.id.to_string()))
        })
        .ok()
        .flatten()
}

fn shots(gate: &Gate, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    for (theme, dark) in [("light", false), ("dark", true)] {
        gate.window
            .update(cx, |shell, window, cx| shell.set_theme(dark, window, cx))?;
        gate.frame(cx)?;
        gate.shot(&format!("scripts-{name}-{theme}"), cx)?;
    }
    Ok(())
}

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?.canonicalize()?;
    let parent = repo
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no parent"))?
        .to_path_buf();

    submit_create(gate, &repo, "scripts-one", cx).await?;
    wait_element(gate, "script-run", cx).await?;
    anyhow::ensure!(
        !parent.join("scripts-one").exists(),
        "The workspace was created before the answer"
    );
    shots(gate, "prompt", cx)?;
    gate.click("script-run", cx).await?;
    let first = wait_tab(gate, "scripts-one", "Setup", "SETUP-v1 scripts-one", cx).await?;
    wait_tab(gate, "scripts-one", "Dev", "TAB-OK", cx).await?;

    submit_create(gate, &repo, "scripts-two", cx).await?;
    wait_tab(gate, "scripts-two", "Setup", "SETUP-v1 scripts-two", cx).await?;

    let yaml = std::fs::read_to_string(repo.join("orca.yaml"))?;
    std::fs::write(repo.join("orca.yaml"), yaml.replace("SETUP-v1", "SETUP-v2"))?;
    git_output(&repo, &["commit", "-qam", "change the setup script"])?;
    submit_create(gate, &repo, "scripts-three", cx).await?;
    wait_element(gate, "script-skip", cx).await?;
    shots(gate, "changed", cx)?;
    gate.click("script-skip", cx).await?;
    gate.wait_for(
        "scripts-three active",
        |cx| active(gate, cx).is_some_and(|(n, _)| n == "scripts-three"),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(
        !tabs(gate, cx).iter().any(|(title, _)| title == "Setup"),
        "A skipped setup script still opened its tab"
    );

    let kept = parent.join("scripts-one");
    gate.click(&format!("ws-remove-{first}"), cx).await?;
    wait_element(gate, "confirm-accept", cx).await?;
    gate.click("confirm-accept", cx).await?;
    wait_element(gate, "script-run", cx).await?;
    gate.click("script-run", cx).await?;
    wait_element(gate, "confirm-anyway", cx).await?;
    shots(gate, "archive-failed", cx)?;
    anyhow::ensure!(
        kept.join("README.md").is_file(),
        "A failed archive script still deleted the workspace"
    );
    gate.click("confirm-cancel", cx).await?;

    gate.press_spec("cmd-,", cx)?;
    for _ in 0..5 {
        gate.press_spec("down", cx)?;
    }
    wait_element(gate, "project-forget", cx).await?;
    shots(gate, "settings", cx)?;
    gate.click("project-forget", cx).await?;
    gate.press_spec("escape", cx)?;
    Ok(())
}
