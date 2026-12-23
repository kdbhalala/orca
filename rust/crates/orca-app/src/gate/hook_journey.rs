//! Agent hooks: a stub agent posts with its terminal's own variables, before and after a restart.

use gpui::Entity;
use orca_agents::status::AgentStatusState as State;
use orca_terminal_view::TerminalView;
use orca_workbench::data_source::AgentStatus;

use super::*;

/// Releases one stub step and waits for the hooked terminal and its sidebar row.
async fn step(
    gate: &Gate,
    term: &Entity<TerminalView>,
    workspace: &str,
    go: &str,
    state: State,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    std::fs::write(std::env::current_dir()?.join("stub-ctrl").join(go), "1")?;
    let marker = format!("HOOK_{go}_SENT");
    gate.wait_for(
        &format!("{go}: {state:?}"),
        |cx| {
            let sent = cx.read_entity(term, |t, _| {
                t.session().visible_text().contains(&marker)
                    && t.session().status_snapshot().state == Some(state)
            });
            sent && gate
                .window
                .update(cx, |shell, _, cx| {
                    let row = shell
                        .sidebar_model
                        .read(cx)
                        .row_entity(workspace)
                        .map(|e| e.read(cx).record.agent_status);
                    matches!(
                        (state, row),
                        (State::Working, Some(AgentStatus::Working { .. }))
                            | (State::Waiting, Some(AgentStatus::NeedsAttention))
                            | (State::Done, Some(AgentStatus::Idle))
                    )
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await
}

fn ensure_untouched(
    gate: &Gate,
    other: &Entity<TerminalView>,
    workspace: &str,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let state = cx.read_entity(other, |t, _| t.session().status_snapshot().state);
    let row = gate.window.update(cx, |shell, _, cx| {
        shell
            .sidebar_model
            .read(cx)
            .row_entity(workspace)
            .map(|e| e.read(cx).record.agent_status)
    })?;
    anyhow::ensure!(
        state.is_none() && row == Some(AgentStatus::Idle),
        "The second terminal changed: {state:?} {row:?}"
    );
    Ok(())
}

/// `term_a` is idle at its prompt and `term_b` is in the other workspace.
pub(super) async fn before_restart(
    gate: &Gate,
    term_a: &Entity<TerminalView>,
    ids: (&str, &str),
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let (a, b) = ids;
    gate.click(&format!("ws-row-{b}"), cx).await?;
    gate.wait_term_contains("%", WAIT_TIMEOUT, cx).await?;
    let term_b = gate.active_term(cx);
    gate.click(&format!("ws-row-{a}"), cx).await?;
    gate.frame(cx)?;
    let ctrl = std::env::current_dir()?.join("stub-ctrl");
    gate.run_shell_command(&format!("stub-agent-hooks {}", ctrl.display()), cx)
        .await?;
    step(gate, term_a, a, "prompt", State::Working, cx).await?;
    gate.frame(cx)?;
    gate.shot("agent-hooks-working", cx)?;
    step(gate, term_a, a, "subagent", State::Working, cx).await?;
    step(gate, term_a, a, "permission", State::Waiting, cx).await?;
    gate.frame(cx)?;
    gate.shot("agent-hooks-needs-input", cx)?;
    step(gate, term_a, a, "stop", State::Done, cx).await?;
    step(gate, term_a, a, "codex-prompt", State::Working, cx).await?;
    step(gate, term_a, a, "codex-stop", State::Done, cx).await?;
    ensure_untouched(gate, &term_b, b, cx)
}

pub(super) async fn after_restart(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let base = std::env::current_dir()?;
    let a = format!(
        "local::{}",
        base.join("ws-status-a").canonicalize()?.display()
    );
    gate.window.update(cx, |shell, _, _| {
        shell.agent_status.set_window_focused_override(Some(false));
    })?;
    gate.click(&format!("ws-row-{a}"), cx).await?;
    gate.wait_term_contains("HOOK_codex-stop_SENT", WAIT_TIMEOUT, cx)
        .await?;
    let term = gate.active_term(cx);
    step(gate, &term, &a, "restarted", State::Working, cx).await?;
    gate.frame(cx)?;
    gate.shot("agent-hooks-after-restart", cx)?;
    step(gate, &term, &a, "restarted-stop", State::Done, cx).await
}
