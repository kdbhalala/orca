//! Open Settings by keyboard, change theme and terminal font size, relaunch, still applied.

use super::{Gate, WAIT_TIMEOUT};
use gpui::AsyncApp;
use orca_terminal_view::TerminalPrefs;
use orca_ui::OrcaTheme;

const SECTIONS: [&str; 4] = ["general", "appearance", "terminal", "notifications"];

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.wait_for(
        "terminal ready",
        |cx| !gate.screen_text(cx).trim().is_empty(),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    if std::env::var_os("GATE_FIRST").is_none() {
        return applied(cx);
    }

    gate.press_spec("cmd-,", cx)?;
    anyhow::ensure!(open(gate, cx)?, "Cmd-, did not open Settings");
    // General → Appearance → theme row → pick Light.
    for key in ["down", "enter", "enter", "down", "down", "enter"] {
        gate.press_spec(key, cx)?;
    }
    // Back up to the Terminal section → font size → one step larger.
    for key in ["up", "up", "up", "up", "enter", "down", "right"] {
        gate.press_spec(key, cx)?;
    }
    gate.frame(cx)?;
    applied(cx)?;
    gate.press_spec("escape", cx)?;
    anyhow::ensure!(!open(gate, cx)?, "Escape did not close Settings");
    gate.run_shell_command("echo settings-closed", cx).await?;
    gate.wait_term_contains("settings-closed", WAIT_TIMEOUT, cx)
        .await?;

    screenshots(gate, "light", cx)?;
    // Appearance → theme → Dark, shoot, then back to Light for the relaunch check.
    theme(gate, "up", cx)?;
    screenshots(gate, "dark", cx)?;
    theme(gate, "down", cx)?;
    applied(cx)
}

fn open(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<bool> {
    gate.window
        .update(cx, |shell, _, _| shell.is_settings_open())
}

pub(super) fn theme(gate: &Gate, direction: &'static str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.press_spec("cmd-,", cx)?;
    for key in ["down", "enter", "enter", direction, "enter", "escape"] {
        gate.press_spec(key, cx)?;
    }
    gate.frame(cx)?;
    Ok(())
}

fn screenshots(gate: &Gate, theme: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.press_spec("cmd-,", cx)?;
    for (i, section) in SECTIONS.iter().enumerate() {
        if i > 0 {
            gate.press_spec("down", cx)?;
        }
        gate.frame(cx)?;
        gate.shot(&format!("settings-{section}-{theme}"), cx)?;
    }
    gate.press_spec("escape", cx)
}

fn applied(cx: &mut AsyncApp) -> anyhow::Result<()> {
    let (dark, size) = cx.update(|cx| {
        (
            OrcaTheme::from_app(cx).is_dark(),
            TerminalPrefs::get(cx).map(|p| p.font_size),
        )
    });
    anyhow::ensure!(!dark, "The light theme is not applied");
    anyhow::ensure!(size == Some(15.0), "Terminal font size is {size:?}, not 15");
    Ok(())
}

pub(super) async fn preflight(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let tools = std::path::PathBuf::from(std::env::var("HOME")?).join("tools");
    anyhow::ensure!(tools.join("codex.new").exists(), "Missing synthetic tools");
    for (theme_name, expected) in [("dark", "None installed"), ("light", "Codex")] {
        gate.press_spec("cmd-,", cx)?;
        let start = std::time::Instant::now();
        if theme_name == "light" {
            gate.press_spec("cmd-f", cx)?;
            gate.type_text("integrations", cx).await?;
        } else {
            for _ in 0..4 {
                gate.press_spec("down", cx)?;
            }
        }
        let read = |cx: &mut AsyncApp| {
            gate.window
                .update(cx, |shell, _, _| shell.gate_integrations())
                .unwrap_or_default()
        };
        gate.wait_for(
            "integration checks",
            |cx| !read(cx).is_empty(),
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        let result = read(cx);
        anyhow::ensure!(
            result.contains("2.73.0 · Signed in")
                && result.contains("1.60.0 · Signed out")
                && result.contains(expected),
            "Unexpected synthetic status"
        );
        println!("preflight_ms {}", start.elapsed().as_secs_f64() * 1000.);
        gate.frame(cx)?;
        gate.shot(&format!("preflight-{theme_name}"), cx)?;
        if theme_name == "dark" {
            std::fs::rename(tools.join("codex.new"), tools.join("codex"))?;
            gate.click("health-refresh", cx).await?;
            gate.wait_for(
                "Codex after refresh",
                |cx| read(cx).contains("Codex"),
                WAIT_TIMEOUT,
                cx,
            )
            .await?;
            gate.press_spec("escape", cx)?;
            theme(gate, "up", cx)?;
        }
    }
    Ok(())
}
