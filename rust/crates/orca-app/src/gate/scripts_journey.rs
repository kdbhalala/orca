//! `orca.yaml` scripts: approve once, ask again after a change, and a failed archive keeps the folder.

use super::{Gate, WAIT_TIMEOUT, git_output, repo_env};
use gpui::{AnyWindowHandle, AsyncApp, KeyDownEvent, Keystroke, PlatformInput};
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

/// The active workspace's tabs.
fn tabs(gate: &Gate, cx: &mut AsyncApp) -> Vec<(String, String)> {
    let id = active(gate, cx).map(|(_, id)| id).unwrap_or_default();
    tabs_of(gate, &id, cx)
}

fn tabs_of(gate: &Gate, id: &str, cx: &mut AsyncApp) -> Vec<(String, String)> {
    gate.window
        .update(cx, |shell, _, cx| shell.gate_tab_texts(id, cx))
        .unwrap_or_default()
}

fn prompt_open(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<bool> {
    gate.window
        .update(cx, |shell, _, _| shell.scripts.prompt.is_some())
}

/// The key repeat of an Enter that is still held down.
fn held_enter(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let event = PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse("enter").map_err(|e| anyhow::anyhow!("{e}"))?,
        is_held: true,
        prefer_character_input: false,
    });
    AnyWindowHandle::from(gate.window).update(cx, |_, w, cx| {
        w.dispatch_event(event, cx);
    })
}

fn press(gate: &Gate, keys: &[&'static str], cx: &mut AsyncApp) -> anyhow::Result<()> {
    for key in keys {
        gate.press_spec(key, cx)?;
        gate.frame(cx)?;
    }
    Ok(())
}

fn projects(gate: &Gate, cx: &mut AsyncApp) -> String {
    gate.window
        .update(cx, |shell, _, _| shell.gate_projects())
        .unwrap_or_default()
}

async fn wait_projects(gate: &Gate, needle: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let found = gate
        .wait_for(
            needle,
            |cx| projects(gate, cx).contains(needle),
            WAIT_TIMEOUT,
            cx,
        )
        .await;
    found.map_err(|e| anyhow::anyhow!("{e}: {}", projects(gate, cx)))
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
    held_enter(gate, cx)?;
    anyhow::ensure!(prompt_open(gate, cx)?, "A held Enter answered the question");
    // Cancel has the keyboard first; three steps on is Run.
    press(gate, &["tab", "right", "tab", "shift-tab", "right"], cx)?;
    shots(gate, "prompt-run-focused", cx)?;
    press(gate, &["enter"], cx)?;
    let first = wait_tab(gate, "scripts-one", "Setup", "SETUP-v1 scripts-one", cx).await?;
    wait_tab(gate, "scripts-one", "Dev", "TAB-OK", cx).await?;

    // Switch away between the create and its setup: the setup still runs where it was made.
    let release = gate
        .window
        .update(cx, |shell, _, _| shell.gate_hold_launch())?;
    submit_create(gate, &repo, "scripts-two", cx).await?;
    gate.wait_for(
        "scripts-two selected",
        |cx| active(gate, cx).is_some_and(|(n, _)| n == "scripts-two"),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let second = active(gate, cx).map(|(_, id)| id).unwrap_or_default();
    gate.click(&format!("ws-row-{first}"), cx).await?;
    anyhow::ensure!(release.send(()).is_ok(), "The launch was not held");
    gate.wait_for(
        "setup output in the hidden workspace",
        |cx| {
            let tabs = tabs_of(gate, &second, cx);
            let has = |title: &str, needle: &str| {
                tabs.iter()
                    .any(|(t, text)| t == title && text.contains(needle))
            };
            has("Setup", "SETUP-v1 scripts-two") && has("Dev", "TAB-OK")
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    anyhow::ensure!(
        active(gate, cx).is_some_and(|(n, _)| n == "scripts-one"),
        "The setup took the user back to the new workspace"
    );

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

    // Projects settings by keyboard only.
    press(gate, &["cmd-,", "down", "down", "down", "down", "down"], cx)?;
    wait_projects(gate, "approved=true", cx).await?;
    press(gate, &["enter"], cx)?;
    wait_projects(gate, "focus=Source", cx).await?;
    press(gate, &["right"], cx)?;
    wait_projects(gate, "source=local-only", cx).await?;
    press(gate, &["left", "down", "down", "enter"], cx)?;
    wait_projects(gate, "focus=Setup", cx).await?;
    gate.type_text("echo mine", cx).await?;
    press(gate, &["tab", "down"], cx)?;
    wait_projects(gate, "focus=Save", cx).await?;
    shots(gate, "settings", cx)?;
    press(gate, &["enter", "escape", "cmd-,"], cx)?;
    press(gate, &["down", "down", "down", "down", "down"], cx)?;
    wait_projects(gate, "source=shared-only;setup=echo mine", cx).await?;
    press(gate, &["cmd-f"], cx)?;
    gate.type_text("remove approval", cx).await?;
    wait_projects(gate, "shown=Forget;", cx).await?;
    press(gate, &["tab", "tab", "tab", "tab", "tab", "tab", "tab"], cx)?;
    wait_projects(gate, "focus=Forget", cx).await?;
    press(gate, &["enter"], cx)?;
    wait_projects(gate, "approved=false", cx).await?;
    press(gate, &["escape"], cx)?;
    Ok(())
}
