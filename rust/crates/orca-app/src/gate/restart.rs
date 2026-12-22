use super::*;
use alacritty_terminal::term::TermMode;

/// Columns of one split pane; the exact count follows the font's metrics.
const HALF_WIDTH: std::ops::RangeInclusive<usize> = 30..=40;

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let first = std::env::var_os("GATE_FIRST").is_some();
    let home = std::env::current_dir()?.join("home");
    anyhow::ensure!(
        std::env::var_os("HOME").as_deref() == Some(home.as_os_str()),
        "The restart journey needs an isolated HOME"
    );
    let path = home.join("pane-screens");
    gate.window.update(cx, |shell, _, _| {
        shell.agent_status.set_window_focused_override(Some(false))
    })?;
    if first {
        gate.press_spec("cmd-d", cx)?;
        gate.frame(cx)?;
        let right = gate.active_term(cx);
        gate.wait(&right, super::super::prompt_visible, cx).await?;
        gate.wait_for(
            "two half-width panes",
            |cx| {
                [&gate.term, &right].iter().all(|v| {
                    cx.read_entity(v, |t, _| HALF_WIDTH.contains(&t.session().grid_size().cols))
                })
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        std::fs::write(
            home.join("finished.zsh"),
            r#"printf '\033]7501;state=working:app=claude-code\007'
printf '0123456789012345678901234567890123456789wrapped line for shell %s\n' "$$"
printf '\033]7501;state=done:app=claude-code\007'
"#,
        )?;
        std::fs::write(
            home.join("fullscreen.zsh"),
            r#"printf '\033[?1049h\033[2J\033[H\033]7501;state=working:app=claude-code\007'
printf 'Fullscreen agent\033[4;3HWorking on the wrapped lines\033[17;11HReady'
read -r input
printf '\033[?1049l'
"#,
        )?;
        gate.write(&gate.term, "source ./finished.zsh\r", cx);
        gate.write(&right, "/bin/zsh -f ./fullscreen.zsh\r", cx);
    }
    gate.wait_for(
        "both screens and live working status",
        |cx| {
            gate.window
                .update(cx, |shell, _, cx| {
                    let views = shell.tab_groups.read(cx).all_terminal_views(cx);
                    views.len() == 2
                        && views.iter().all(|v| {
                            let s = v.read(cx).session();
                            HALF_WIDTH.contains(&s.grid_size().cols)
                                && if s.mode().contains(TermMode::ALT_SCREEN) {
                                    s.visible_text().contains("Ready")
                                        && s.status_snapshot().display.is_working()
                                } else {
                                    s.visible_text().contains("wrapped line for shell")
                                        && super::super::prompt_visible(s)
                                }
                        })
                        && matches!(
                            shell.agent_status.aggregate_workspace_status("local"),
                            orca_workbench::AgentStatus::Working { .. }
                        )
                })
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.pause(Duration::from_millis(if first { 250 } else { 1800 }), cx)
        .await;
    gate.frame(cx)?;
    let mut screens = gate.window.update(cx, |shell, _, cx| {
        shell
            .tab_groups
            .read(cx)
            .all_terminal_views(cx)
            .iter()
            .map(|v| {
                let s = v.read(cx).session();
                let cursor = s.term().lock().grid().cursor.point;
                (
                    s.pid(),
                    s.mode().contains(TermMode::ALT_SCREEN),
                    cursor.line.0,
                    cursor.column.0,
                    s.visible_text(),
                )
            })
            .collect::<Vec<_>>()
    })?;
    screens.sort();
    anyhow::ensure!(
        screens.iter().all(|s| s.0.is_some()) && screens[0].1 != screens[1].1,
        "Expected shell and alternate screen"
    );
    let text = format!("{screens:?}");
    if first {
        gate.shot("before-restart", cx)?;
        std::fs::write(path, text)?;
    } else {
        let before = std::fs::read_to_string(path)?;
        anyhow::ensure!(
            before == text,
            "Restored screen differs. Before {before}, after {text}"
        );
        gate.window.update(cx, |shell, _, _| {
            anyhow::ensure!(
                shell.agent_status.unread_count("local") == 0,
                "Replay marked a pane unread"
            );
            anyhow::ensure!(
                shell.agent_status.admitted_notifications().is_empty(),
                "Replay emitted a notification"
            );
            Ok::<_, anyhow::Error>(())
        })??;
    }
    Ok(())
}
