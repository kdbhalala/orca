//! The chat's harder cases against the fake CLI: two asks, a long one, an image,
//! full access, split and move, a killed orcad, closing and older pages.

use super::chat_journey::{count, home, said};
use super::{Gate, WAIT_TIMEOUT, repo_env};
use gpui::*;
use orca_terminal_view::TerminalSession;
use orca_workbench::{chat::ChatView, chat::TEST_CLIPBOARD, gate_bounds};

/// A 1x1 PNG.
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0,
    5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn log() -> String {
    home()
        .ok()
        .and_then(|h| std::fs::read_to_string(h.join("chat-log")).ok())
        .unwrap_or_default()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

impl Gate {
    async fn view_until(
        &self,
        what: &str,
        done: impl Fn(&ChatView, &App) -> bool,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        self.wait_for(
            what,
            |cx| {
                let _ = self.frame(cx);
                self.chat(cx)
                    .is_some_and(|c| cx.read_entity(&c, |c, cx| done(c, cx)))
            },
            WAIT_TIMEOUT,
            cx,
        )
        .await
    }

    async fn fresh_chat(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.press_spec("cmd-alt-t", cx)?;
        self.view_until(
            "a new connected chat",
            |c, _| c.connected() && c.transcript.items().is_empty(),
            cx,
        )
        .await
    }

    async fn ask(&self, words: &str, pending: usize, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.click_shown("chat-composer", cx).await?;
        self.say(words, cx).await?;
        self.chat_until(
            "the open asks",
            move |i| count(i, "approval", "state", "pending") == pending,
            cx,
        )
        .await
    }

    async fn turns(&self, completed: usize, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.chat_until(
            "the finished turn",
            move |i| count(i, "turn", "state", "completed") == completed,
            cx,
        )
        .await
    }

    async fn bounds(&self, id: &str, cx: &mut AsyncApp) -> anyhow::Result<Bounds<Pixels>> {
        gate_bounds::clear();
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
        gate_bounds::get(id).ok_or_else(|| anyhow::anyhow!("No '{id}'"))
    }

    fn groups(&self, cx: &mut AsyncApp) -> Vec<(u64, Vec<u64>)> {
        self.window
            .update(cx, |shell, _, cx| {
                let mut groups: Vec<_> = shell
                    .tab_groups
                    .read(cx)
                    .layout
                    .groups
                    .values()
                    .map(|g| (g.id, g.tabs.iter().map(|t| t.id).collect()))
                    .collect();
                groups.sort();
                groups
            })
            .unwrap_or_default()
    }

    /// Asks to close the active tab as its button does.
    fn close_active_tab(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        // Outside the shell's update: the close prompt updates the shell.
        let tabs = self
            .window
            .update(cx, |shell, _, _| shell.tab_groups.clone())?;
        cx.update_entity(&tabs, |tabs, cx| {
            let group = tabs.layout.focused_group_id;
            let tab = tabs.layout.groups.get(&group).and_then(|g| g.active_tab_id);
            if let Some(tab) = tab {
                tabs.request_close_tab(group, tab, cx);
            }
        });
        Ok(())
    }
}

pub(super) async fn run(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let repo = repo_env()?;
    gate.create_worktree_via_ui(&repo, "main", "chat-edges", cx)
        .await?;
    gate.fresh_chat(cx).await?;

    // Two asks at once: the lower card is denied, then the upper one allowed.
    gate.ask("twins", 2, cx).await?;
    gate.click_shown("chat-deny", cx).await?;
    gate.chat_until(
        "one answered ask",
        |i| count(i, "approval", "selectedOptionId", "deny") == 1,
        cx,
    )
    .await?;
    gate.click_shown("chat-allow", cx).await?;
    gate.turns(1, cx).await?;
    let answers = log();
    let line = |side: &str| answers.lines().find(|l| l.contains(side)).unwrap_or("");
    anyhow::ensure!(
        line("right\"").contains(r#""behavior": "deny""#)
            && line("left\"").contains(r#""behavior": "allow""#),
        "The answers crossed: {answers}"
    );

    // An ask longer than its card scrolls to its end.
    gate.ask("longask", 1, cx).await?;
    let input = gate.bounds("chat-input", cx).await?;
    gate.view_until("the top of the input", |c, cx| !c.gate_input_at_end(cx), cx)
        .await?;
    // The wheel turns until the last line is there.
    gate.wait_for(
        "the end of the input",
        |cx| {
            let _ = gate.wheel(input.center(), -200., cx);
            let _ = gate.frame(cx);
            gate.chat(cx)
                .is_some_and(|c| cx.read_entity(&c, |c, cx| c.gate_input_at_end(cx)))
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.chat_shot("long-ask-end", cx)?;
    gate.click_shown("chat-allow", cx).await?;
    gate.turns(2, cx).await?;

    // Full access asks first. This CLI was not started with it, so it is refused.
    gate.click_shown("chat-mode", cx).await?;
    gate.click_shown("chat-mode-4", cx).await?;
    gate.bounds("chat-full-confirm", cx).await?;
    gate.view_until("no access yet", |c, _| c.gate_mode() == "default", cx)
        .await?;
    gate.click_shown("chat-full-confirm", cx).await?;
    gate.view_until(
        "the refused mode back at the shown one",
        |c, _| c.gate_mode() == "default" && c.gate_error().is_some(),
        cx,
    )
    .await?;

    // A pasted image reaches the CLI.
    *TEST_CLIPBOARD
        .lock()
        .map_err(|_| anyhow::anyhow!("clipboard"))? = Some(PNG.to_vec());
    gate.click_shown("chat-composer", cx).await?;
    gate.press_spec("cmd-v", cx)?;
    gate.view_until("the attached image", |c, _| c.gate_images() == 1, cx)
        .await?;
    gate.say("look", cx).await?;
    gate.turns(3, cx).await?;
    anyhow::ensure!(
        log().contains(r#""image": "image/png", "data": "iVBORw0KGgo"#),
        "No image in {}",
        log()
    );

    split_and_move(gate, cx).await?;
    killed_orcad(gate, cx).await?;
    close_and_reopen(gate, cx).await
}

/// The chat tab drags to the right edge into its own group, and back.
async fn split_and_move(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let before = gate.groups(cx);
    anyhow::ensure!(before.len() == 1, "Groups: {before:?}");
    let title = gate
        .chat(cx)
        .map(|c| cx.read_entity(&c, |c, _| c.title()))
        .ok_or_else(|| anyhow::anyhow!("No chat"))?;
    let close = format!("pill-close-{title}");
    let pill = gate.bounds(&close, cx).await?.center() - point(px(40.), px(0.));
    let body = gate.bounds("chat-composer", cx).await?;
    gate.drag(pill, point(body.right(), body.top() - px(150.)), cx)?;
    gate.wait_for(
        "the chat in its own group",
        |cx| {
            let _ = gate.frame(cx);
            gate.groups(cx).len() == 2
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    gate.view_until("the split chat", |c, _| c.connected(), cx)
        .await?;
    gate.chat_shot("split", cx)?;
    let pill = gate.bounds(&close, cx).await?.center() - point(px(40.), px(0.));
    let other = gate.bounds("pill-close-Terminal", cx).await?.center();
    // The middle of the other group's body merges the two.
    let composer = gate.bounds("chat-composer", cx).await?;
    gate.drag(
        pill,
        point(other.x + px(70.), composer.top() - px(150.)),
        cx,
    )?;
    gate.wait_for(
        "one group again",
        |cx| {
            let _ = gate.frame(cx);
            gate.groups(cx).len() == 1
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await
}

async fn killed_orcad(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.ask("longask", 1, cx).await?;
    let root = TerminalSession::daemon_root().ok_or_else(|| anyhow::anyhow!("No daemon"))?;
    let lock: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("orcad.lock"))?)?;
    let pid = i32::try_from(lock["pid"].as_u64().unwrap_or(0))?;
    anyhow::ensure!(pid > 1, "No orcad pid");
    // SAFETY: the pid comes from this journey's own daemon folder.
    anyhow::ensure!(unsafe { libc::kill(pid, libc::SIGKILL) } == 0, "Not killed");
    gate.view_until(
        "the chat back without the dead ask",
        |c, _| c.connected() && count(c.transcript.items(), "approval", "state", "pending") == 0,
        cx,
    )
    .await?;
    gate.click_shown("chat-composer", cx).await?;
    gate.say("hello again", cx).await?;
    gate.chat_until(
        "an answer after orcad came back",
        |i| said(i, "Again after the restart."),
        cx,
    )
    .await
}

/// Closing stops the CLI; the chat resumes from the list and pages without a jump.
async fn close_and_reopen(gate: &Gate, cx: &mut AsyncApp) -> anyhow::Result<()> {
    gate.click_shown("chat-composer", cx).await?;
    gate.say("fill 150", cx).await?;
    gate.chat_until("a long chat", |i| said(i, "Message 149 of"), cx)
        .await?;
    gate.ask("longask", 1, cx).await?;
    gate.wait_for(
        "the row asking for the person",
        |cx| gate.row_needs_attention(cx),
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let pid: i32 = std::fs::read_to_string(home()?.join("chat-pid"))?
        .trim()
        .parse()?;
    anyhow::ensure!(alive(pid), "The CLI is not running");
    gate.close_active_tab(cx)?;
    gate.bounds("confirm-accept", cx).await?;
    anyhow::ensure!(alive(pid), "Closed before the confirmation");
    gate.chat_shot("close-confirm", cx)?;
    gate.click_shown("confirm-accept", cx).await?;
    gate.wait_for(
        "the ended CLI and a quiet row",
        |cx| {
            let _ = gate.frame(cx);
            gate.chat(cx).is_none() && !alive(pid) && !gate.row_needs_attention(cx)
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;

    gate.fresh_chat(cx).await?;
    gate.click_shown("chat-earlier-0", cx).await?;
    gate.view_until(
        "the newest page",
        |c, _| c.connected() && c.transcript.items().len() >= 100 && c.transcript.older.is_some(),
        cx,
    )
    .await?;
    let loaded = gate
        .chat(cx)
        .map(|c| cx.read_entity(&c, |c, _| c.transcript.items().len()))
        .unwrap_or(0);
    let composer = gate.bounds("chat-composer", cx).await?;
    // Turn the wheel until the older page is asked for and drawn.
    let mut top = None;
    gate.wait_for(
        "the older page",
        |cx| {
            let _ = gate.frame(cx);
            let Some(chat) = gate.chat(cx) else {
                return false;
            };
            if cx.read_entity(&chat, |c, _| c.transcript.items().len() > loaded) {
                return true;
            }
            let _ = gate.wheel(composer.center() - point(px(0.), px(200.)), 200., cx);
            top = cx.read_entity(&chat, |c, _| c.gate_top_row());
            false
        },
        WAIT_TIMEOUT,
        cx,
    )
    .await?;
    let (key, y) = top.ok_or_else(|| anyhow::anyhow!("No top row"))?;
    gate.frame(cx)?;
    let now = gate
        .chat(cx)
        .and_then(|c| cx.read_entity(&c, |c, _| c.gate_row_y(&key)));
    anyhow::ensure!(
        now.is_some_and(|now| (now - y).abs() < 2.),
        "The view jumped: the row was at {y}, now {now:?}"
    );
    Ok(())
}
