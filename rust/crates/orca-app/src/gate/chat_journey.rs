//! A Claude chat against the fake CLI: stream, tool call, asks, stop, restart and resume.

use super::{Gate, WAIT_TIMEOUT, repo_env};
use gpui::{AppContext as _, AsyncApp, Entity, px, size};
use orca_workbench::{AgentStatus, chat::ChatView, chat::model::Item, gate_bounds};
use std::path::PathBuf;

pub(super) fn home() -> anyhow::Result<PathBuf> {
    Ok(std::env::var_os("HOME")
        .ok_or_else(|| anyhow::anyhow!("No HOME"))?
        .into())
}

pub(super) fn count(items: &[Item], kind: &str, field: &str, value: &str) -> usize {
    items
        .iter()
        .filter(|i| i.kind() == kind)
        .filter(|i| i.body[field] == value || i.body["resolution"][field] == value)
        .count()
}

pub(super) fn said(items: &[Item], text: &str) -> bool {
    items.iter().any(|i| {
        i.body["blocks"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains(text))
    })
}

impl Gate {
    pub(super) fn chat(&self, cx: &mut AsyncApp) -> Option<Entity<ChatView>> {
        self.window
            .update(cx, |shell, _, cx| shell.tab_groups.read(cx).active_chat())
            .ok()
            .flatten()
    }

    pub(super) fn chat_connected(&self, cx: &mut AsyncApp) -> bool {
        self.chat(cx)
            .is_some_and(|c| cx.read_entity(&c, |c, _| c.connected()))
    }

    /// Waits for the active chat's stored items to satisfy `done`, drawing as it goes.
    pub(super) async fn chat_until(
        &self,
        what: &str,
        done: impl Fn(&[Item]) -> bool,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.wait_for(
            what,
            |cx| {
                let _ = self.frame(cx);
                self.chat(cx)
                    .is_some_and(|c| cx.read_entity(&c, |c, _| done(c.transcript.items())))
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await
    }

    /// Clicks an element as it is drawn now, not where an earlier one of the name was.
    pub(super) async fn click_shown(&self, id: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        gate_bounds::clear();
        // A cached view records no bounds until it is drawn again.
        self.window.update(cx, |_, w, _| w.refresh())?;
        self.wait_for(
            &format!("'{id}' on screen"),
            |cx| {
                let _ = self.frame(cx);
                gate_bounds::get(id).is_some()
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await?;
        self.click(id, cx).await
    }

    pub(super) async fn say(&self, text: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.type_text(text, cx).await?;
        self.press_spec("enter", cx)
    }

    /// The same picture in both themes.
    pub(super) fn chat_shot(&self, name: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for (dark, theme) in [(false, "light"), (true, "dark")] {
            self.window
                .update(cx, |shell, w, cx| shell.set_theme(dark, w, cx))?;
            self.frame(cx)?;
            self.shot(&format!("chat-{name}-{theme}"), cx)?;
        }
        Ok(())
    }

    pub(super) fn row_needs_attention(&self, cx: &mut AsyncApp) -> bool {
        self.window
            .update(cx, |shell, _, cx| {
                shell
                    .sidebar_model
                    .read(cx)
                    .active_workspace_record(cx)
                    .is_some_and(|w| w.agent_status == AgentStatus::NeedsAttention)
            })
            .unwrap_or(false)
    }
}

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    if std::env::var_os("GATE_FIRST").is_none() {
        return reopened(gate, cx).await;
    }
    let repo = repo_env()?;
    gate.create_worktree_via_ui(&repo, "main", "golden-chat", cx)
        .await?;
    gate.press_spec("cmd-alt-t", cx)?;
    gate.wait_for(
        "a connected chat tab",
        |cx| {
            let _ = gate.frame(cx);
            gate.chat_connected(cx)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.chat_shot("empty", cx)?;

    gate.say("please stream", cx).await?;
    gate.chat_until("a partial answer", |i| said(i, "First part"), cx)
        .await?;
    gate.chat_shot("streaming", cx)?;
    std::fs::write(home()?.join("chat-go"), "")?;
    gate.chat_until(
        "the finished turn",
        |i| count(i, "turn", "state", "completed") == 1,
        cx,
    )
    .await?;
    gate.chat_until(
        "the code and the tool call",
        |i| said(i, "```rust") && count(i, "tool-call", "state", "completed") == 1,
        cx,
    )
    .await?;
    gate.chat_shot("tools", cx)?;

    gate.say("please ask", cx).await?;
    gate.chat_until(
        "the first permission",
        |i| count(i, "approval", "state", "pending") == 1,
        cx,
    )
    .await?;
    // The row follows one update after the card.
    gate.wait_for(
        "the workspace row asking for the person",
        |cx| gate.row_needs_attention(cx),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    // Enter in the composer must not answer.
    gate.press_spec("enter", cx)?;
    gate.chat_shot("permission", cx)?;
    gate.click_shown("chat-allow", cx).await?;
    gate.chat_until(
        "the second permission",
        |i| {
            count(i, "approval", "selectedOptionId", "allow") == 1
                && count(i, "approval", "state", "pending") == 1
        },
        cx,
    )
    .await?;
    gate.click_shown("chat-deny", cx).await?;
    gate.chat_until(
        "the question",
        |i| count(i, "question", "state", "pending") == 1,
        cx,
    )
    .await?;
    gate.click_shown("chat-option-0-1", cx).await?;
    gate.chat_shot("question", cx)?;
    gate.click_shown("chat-answer", cx).await?;
    gate.chat_until(
        "the answered turn",
        |i| count(i, "turn", "state", "completed") == 2,
        cx,
    )
    .await?;
    let log = std::fs::read_to_string(home()?.join("chat-log"))?;
    let answers: Vec<&str> = log.lines().collect();
    anyhow::ensure!(
        answers.len() == 3
            && answers[0].contains(r#""behavior": "allow""#)
            && answers[1].contains(r#""behavior": "deny""#)
            && answers[2].contains("Blue"),
        "The CLI got {log}"
    );

    // The click took focus to the card; a new message starts in the composer again.
    gate.click_shown("chat-composer", cx).await?;
    gate.say("please wait", cx).await?;
    gate.chat_until("the slow answer", |i| said(i, "until you stop"), cx)
        .await?;
    gate.press_spec("escape", cx)?;
    gate.chat_until(
        "the stopped turn",
        |i| count(i, "turn", "state", "interrupted") == 1,
        cx,
    )
    .await
}

async fn reopened(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.chat_until(
        "the stored history",
        |i| said(i, "All asks are done.") && count(i, "turn", "state", "interrupted") == 1,
        cx,
    )
    .await?;
    gate.wait_for(
        "the reconnected chat",
        |cx| gate.chat_connected(cx),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.chat_shot("restored", cx)?;
    gate.click_shown("chat-composer", cx).await?;
    gate.say("hello again", cx).await?;
    gate.chat_until(
        "the answer after the restart",
        |i| said(i, "Again after the restart."),
        cx,
    )
    .await?;
    gate.window
        .update(cx, |_, w, _| w.resize(size(px(900.), px(700.))))?;
    gate.wait_for(
        "the narrow window",
        |cx| {
            let _ = gate.frame(cx);
            gate.window
                .update(cx, |_, w, _| w.viewport_size().width < px(1000.))
                .unwrap_or(false)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.chat_shot("narrow", cx)?;

    // A CLI that is signed out keeps the message in the composer and says why.
    std::fs::write(home()?.join(".fake-signed-out"), "")?;
    gate.press_spec("cmd-alt-t", cx)?;
    gate.wait_for(
        "a new chat beside the old one",
        |cx| {
            let _ = gate.frame(cx);
            gate.chat(cx).is_some_and(|c| {
                cx.read_entity(&c, |c, _| c.connected() && c.transcript.items().is_empty())
            })
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.chat_shot("earlier", cx)?;
    gate.say("hello", cx).await?;
    gate.wait_for(
        "the message back in the composer",
        |cx| {
            let _ = gate.frame(cx);
            gate.chat(cx)
                .is_some_and(|c| cx.read_entity(&c, |c, cx| c.composer.read(cx).value() == "hello"))
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.chat_shot("signed-out", cx)
}
