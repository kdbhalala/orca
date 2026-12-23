//! The launch installs the hooks, the installed commands report to their terminal, and the
//! setting takes them out again, leaving the user's own.

use std::path::PathBuf;

use orca_agents::status::AgentStatusState as State;
use serde_json::Value;

use super::*;

const OWN_HOOK: &str = "my-own-hook";

fn home(path: &str) -> anyhow::Result<PathBuf> {
    Ok(PathBuf::from(std::env::var("HOME")?).join(path))
}

fn read(path: &str) -> anyhow::Result<String> {
    Ok(std::fs::read_to_string(home(path)?).unwrap_or_default())
}

async fn statuses(gate: &Gate, expected: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.wait_for(
        expected,
        |cx| {
            gate.window
                .update(cx, |shell, _, _| shell.gate_hook_status())
                .is_ok_and(|status| status == expected)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await
}

/// Runs the installed command of `event` in the terminal, as Claude does.
async fn fire(gate: &Gate, event: &str, state: State, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let config: Value = serde_json::from_str(&read(".claude/settings.json")?)?;
    let command = config["hooks"][event]
        .as_array()
        .and_then(|groups| groups.last())
        .and_then(|group| group["hooks"][0]["command"].as_str())
        .ok_or_else(|| anyhow::anyhow!("No {event} command installed"))?;
    std::fs::write(home(&format!("hook-{event}"))?, command)?;
    gate.run_shell_command(&format!("$HOME/tools/claude {event}"), cx)
        .await?;
    gate.wait_for(
        &format!("{event}: {state:?}"),
        |cx| {
            cx.read_entity(&gate.term, |t, _| {
                t.session().status_snapshot().state == Some(state)
            })
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await
}

fn shots(gate: &Gate, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    for (theme, dark) in [("dark", true), ("light", false)] {
        gate.window
            .update(cx, |shell, window, cx| shell.set_theme(dark, window, cx))?;
        gate.frame(cx)?;
        gate.shot(&format!("hooks-{name}-{theme}"), cx)?;
    }
    Ok(())
}

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    statuses(gate, "claude=Installed, codex=Installed", cx).await?;
    gate.wait_for(
        "terminal ready",
        |cx| !gate.screen_text(cx).trim().is_empty(),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    fire(gate, "UserPromptSubmit", State::Working, cx).await?;
    fire(gate, "Stop", State::Done, cx).await?;

    // Settings → General → first row, then down to the hooks switch.
    gate.press_spec("cmd-,", cx)?;
    for key in ["enter", "down", "down", "down"] {
        gate.press_spec(key, cx)?;
    }
    shots(gate, "installed", cx)?;
    gate.press_spec("escape", cx)?;

    let hooks = read(".codex/hooks.json")?;
    std::fs::write(home(".codex/hooks.json")?, "not json")?;
    gate.press_spec("cmd-,", cx)?;
    for key in ["enter", "down", "down", "down"] {
        gate.press_spec(key, cx)?;
    }
    statuses(gate, "claude=Installed, codex=Error", cx).await?;
    shots(gate, "error", cx)?;
    std::fs::write(home(".codex/hooks.json")?, hooks)?;

    gate.press_spec("enter", cx)?;
    statuses(gate, "claude=Not installed, codex=Not installed", cx).await?;
    let claude = read(".claude/settings.json")?;
    anyhow::ensure!(
        claude.contains(OWN_HOOK) && !claude.contains("claude-hook"),
        "Claude settings after turning hooks off: {claude}"
    );
    let codex = read(".codex/hooks.json")? + &read(".codex/config.toml")?;
    anyhow::ensure!(
        !codex.contains("codex-hook") && !codex.contains("trusted_hash"),
        "Codex files after turning hooks off: {codex}"
    );
    Ok(())
}
