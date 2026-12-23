//! Release measurements of the chat view (`bench/chat_perf.py`), against the fake CLI.

use super::{FRAME, Gate};
use gpui::{
    AnyWindowHandle, AppContext as _, AsyncApp, Entity, Keystroke, Modifiers, PlatformInput, Point,
    ScrollDelta, ScrollEvent, point, px,
};
use orca_workbench::{chat::ChatView, gate_bounds};
use std::time::{Duration, Instant};

fn rss_mib() -> anyhow::Result<f64> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    Ok(String::from_utf8(out.stdout)?.trim().parse::<f64>()? / 1024.)
}

impl Gate {
    fn chat_view(&self, cx: &mut AsyncApp) -> anyhow::Result<Entity<ChatView>> {
        self.window
            .update(cx, |shell, _, cx| shell.tab_groups.read(cx).active_chat())?
            .ok_or_else(|| anyhow::anyhow!("No chat"))
    }

    /// Draws until `done` is true of the active chat.
    async fn drawn_until(
        &self,
        done: impl Fn(&ChatView) -> bool,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        let start = Instant::now();
        loop {
            self.frame(cx)?;
            if let Ok(chat) = self.chat_view(cx)
                && cx.read_entity(&chat, |c, _| done(c))
            {
                return Ok(());
            }
            anyhow::ensure!(start.elapsed().as_secs() < 300, "Chat timeout");
            self.pause(Duration::from_millis(1), cx).await;
        }
    }

    async fn new_chat(&self, cx: &mut AsyncApp) -> anyhow::Result<()> {
        self.window.update(cx, |shell, w, cx| {
            shell
                .tab_groups
                .update(cx, |tabs, cx| tabs.open_chat_here(w, cx));
        })?;
        self.drawn_until(|c| c.connected(), cx).await
    }

    fn key(&self, key: &'static str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        let key = Keystroke::parse(key).map_err(|e| anyhow::anyhow!("{e}"))?;
        AnyWindowHandle::from(self.window).update(cx, |_, w, cx| {
            w.dispatch_keystroke(key, cx);
        })
    }

    async fn send_and_wait(&self, text: &str, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for ch in text.chars() {
            let mut key = Keystroke::parse(if ch == ' ' { "space" } else { "a" })
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if ch != ' ' {
                key.key = ch.to_string();
            }
            key.key_char = Some(ch.to_string());
            AnyWindowHandle::from(self.window).update(cx, |_, w, cx| {
                w.dispatch_keystroke(key, cx);
            })?;
        }
        self.key("enter", cx)?;
        self.drawn_until(|c| c.running(), cx).await?;
        self.drawn_until(|c| !c.running(), cx).await
    }

    /// Opens an earlier chat from the list of a new one; returns ms to its first rows.
    async fn open_earlier(&self, index: usize, cx: &mut AsyncApp) -> anyhow::Result<f64> {
        self.new_chat(cx).await?;
        let id = format!("chat-earlier-{index}");
        gate_bounds::clear();
        let start = Instant::now();
        let bounds = loop {
            self.window.update(cx, |_, w, _| w.refresh())?;
            self.frame(cx)?;
            if let Some(bounds) = gate_bounds::get(&id) {
                break bounds;
            }
            anyhow::ensure!(start.elapsed().as_secs() < 60, "No earlier chat");
            self.pause(Duration::from_millis(5), cx).await;
        };
        let at = bounds.origin + point(bounds.size.width / 2., bounds.size.height / 2.);
        let start = Instant::now();
        self.click_at(at, cx)?;
        self.drawn_until(|c| !c.transcript.items().is_empty(), cx)
            .await?;
        self.frame(cx)?;
        Ok(start.elapsed().as_secs_f64() * 1000.)
    }

    pub(super) fn wheel(
        &self,
        at: Point<gpui::Pixels>,
        dy: f32,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<()> {
        AnyWindowHandle::from(self.window).update(cx, |_, w, cx| {
            let _ = w.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: at,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        })
    }

    pub(super) async fn chat_perf(&self, seed: bool, cx: &mut AsyncApp) -> anyhow::Result<()> {
        if seed {
            // The newest is listed first: 5,000 items, then 1,000.
            for text in ["fill 1000", "fill 5000"] {
                self.new_chat(cx).await?;
                self.send_and_wait(text, cx).await?;
            }
            return Ok(());
        }
        self.frame(cx)?;
        self.pause(Duration::from_secs(1), cx).await;
        let before = rss_mib()?;
        eprintln!("step open");
        self.open_earlier(1, cx).await?;
        self.pause(Duration::from_secs(1), cx).await;
        println!("rss_1000 {}", rss_mib()? - before);
        println!("open_5000 {}", self.open_earlier(0, cx).await?);
        self.pause(Duration::from_secs(1), cx).await;
        self.shot("chat-5000", cx)?;

        eprintln!("step scroll");
        let size = self.window.update(cx, |_, w, _| w.viewport_size())?;
        let middle = point(size.width / 2., size.height / 3.);
        let mut scroll = vec![];
        for _ in 0..300 {
            self.wheel(middle, 80., cx)?;
            scroll.push(self.frame(cx)?);
            self.pause(FRAME, cx).await;
        }
        println!("scroll_frames {scroll:?}");

        eprintln!("step keys");
        self.new_chat(cx).await?;
        let mut keys = vec![];
        for _ in 0..200 {
            self.pause(Duration::from_millis(30), cx).await;
            let start = Instant::now();
            self.key("a", cx)?;
            self.frame(cx)?;
            keys.push(start.elapsed().as_secs_f64() * 1000.);
        }
        println!("keys {keys:?}");

        self.open_earlier(0, cx).await?;
        self.pause(Duration::from_secs(1), cx).await;
        // Opening from the list leaves the keyboard outside the composer.
        gate_bounds::clear();
        self.window.update(cx, |_, w, _| w.refresh())?;
        self.frame(cx)?;
        let composer =
            gate_bounds::get("chat-composer").ok_or_else(|| anyhow::anyhow!("No composer"))?;
        let at = composer.origin + point(px(20.), composer.size.height / 2.);
        self.click_at(at, cx)?;
        eprintln!("step flood");
        for ch in "flood".chars() {
            let mut key = Keystroke::parse("a").map_err(|e| anyhow::anyhow!("{e}"))?;
            key.key = ch.to_string();
            key.key_char = Some(ch.to_string());
            AnyWindowHandle::from(self.window).update(cx, |_, w, cx| {
                w.dispatch_keystroke(key, cx);
            })?;
        }
        self.key("enter", cx)?;
        self.drawn_until(|c| c.running(), cx).await?;
        let mut stream = vec![];
        let chat = self.chat_view(cx)?;
        while cx.read_entity(&chat, |c, _| c.running()) {
            let ms = self.frame(cx)?;
            stream.push(ms);
            self.pause(
                FRAME.saturating_sub(Duration::from_secs_f64(ms / 1000.)),
                cx,
            )
            .await;
        }
        println!("stream_frames {stream:?}");
        Ok(())
    }
}
