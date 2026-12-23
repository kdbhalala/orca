//! The approval question. It shows the whole text, with anything invisible made visible.

use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};
use orca_ui::OrcaTheme;
use orca_ui::primitives::{Button, ButtonVariant, Dialog as Surface, DialogSurface};
use tokio::sync::oneshot;

use crate::workbench::WorkbenchShell;

const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Cancel,
    Skip,
    Run,
    Always,
}

pub struct Prompt {
    pub title: SharedString,
    pub description: SharedString,
    /// `(heading, text)`; the text is already visible-safe.
    pub sections: Vec<(SharedString, SharedString)>,
    pub buttons: Vec<(Choice, SharedString)>,
    pub(crate) reply: Option<oneshot::Sender<Choice>>,
    pub(crate) focus: FocusHandle,
    /// Who had the keyboard before the question.
    pub(crate) return_focus: Option<FocusHandle>,
    pub(crate) scroll: ScrollHandle,
    /// The button with the keyboard. The first one never approves anything.
    pub(crate) focused: usize,
}

/// Where a key moves the script text to, from `at` (0 at the top, negative further down).
fn scrolled(key: &str, at: f32, max: f32) -> Option<f32> {
    const PAGE: f32 = 240.0;
    let to = match key {
        "pageup" => at + PAGE,
        "pagedown" => at - PAGE,
        "home" => 0.0,
        "end" => -max,
        _ => return None,
    };
    Some(to.clamp(-max, 0.0))
}

/// Characters that are drawn as nothing or reorder the text around them.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
    ) || matches!(c, '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        || matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{fff9}'..='\u{fffb}')
        || matches!(c, '\u{e0000}'..='\u{e0fff}')
}

/// The text with control, bidi and invisible characters written out, so nothing hides in it.
#[must_use]
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            // Spaces that are not the ASCII space split words differently for a shell.
            c if c.is_control() || hidden(c) || (c.is_whitespace() && c != ' ') => {
                out.push_str(&format!("⟨U+{:04X}⟩", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

impl WorkbenchShell {
    pub(crate) fn answer_script_prompt(
        &mut self,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut prompt) = self.scripts.prompt.take() {
            match &prompt.return_focus {
                Some(previous) => window.focus(previous, cx),
                None => window.focus(&self.keyboard, cx),
            }
            if let Some(reply) = prompt.reply.take() {
                let _ = reply.send(choice);
            }
        }
        #[cfg(feature = "gate")]
        for id in [
            "script-cancel",
            "script-skip",
            "script-run",
            "script-always",
        ] {
            crate::gate_bounds::remove(id);
        }
        cx.notify();
    }

    pub(crate) fn script_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let Some(prompt) = self.scripts.prompt.as_mut() else {
            return;
        };
        let count = prompt.buttons.len();
        let back = key.modifiers.shift;
        match key.key.as_str() {
            "escape" => self.answer_script_prompt(Choice::Cancel, window, cx),
            "tab" | "left" | "right" | "up" | "down" => {
                let back = matches!(key.key.as_str(), "left" | "up") || (key.key == "tab" && back);
                let step = if back { count - 1 } else { 1 };
                prompt.focused = (prompt.focused + step) % count;
                cx.notify();
            }
            // A held Enter is the one that submitted the dialog below; it answers nothing.
            "enter" | "space" if !event.is_held => {
                if let Some(choice) = prompt.buttons.get(prompt.focused).map(|b| b.0) {
                    self.answer_script_prompt(choice, window, cx);
                }
            }
            name => {
                let offset = prompt.scroll.offset();
                let max = f32::from(prompt.scroll.max_offset().y);
                if let Some(y) = scrolled(name, f32::from(offset.y), max) {
                    prompt.scroll.set_offset(gpui::point(offset.x, px(y)));
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn script_overlay(
        &self,
        t: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.scripts.prompt.as_ref()?;
        let mut scroll = div()
            .id("script-text")
            .flex()
            .flex_col()
            .gap(px(8.0))
            .max_h(px(280.0))
            .overflow_y_scroll()
            .track_scroll(&prompt.scroll)
            .rounded(px(t.radii().md))
            .border_1()
            .border_color(t.security.border)
            .px(px(10.0))
            .py(px(8.0));
        for (heading, text) in &prompt.sections {
            scroll = scroll.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(t.fonts().xs2.px))
                            .text_color(t.security.muted_foreground)
                            .child(heading.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .font_family(MONO)
                            .text_size(px(t.styleguide.subtext_font_px))
                            .text_color(t.security.foreground)
                            .child(text.clone()),
                    ),
            );
        }
        let mut footer = div().flex().justify_end().items_center().gap_2();
        for (index, (choice, label)) in prompt.buttons.iter().enumerate() {
            let choice = *choice;
            let (id, variant) = match choice {
                Choice::Cancel => ("script-cancel", ButtonVariant::Ghost),
                Choice::Skip => ("script-skip", ButtonVariant::Ghost),
                Choice::Run => ("script-run", ButtonVariant::Default),
                Choice::Always => ("script-always", ButtonVariant::Secondary),
            };
            let button = div()
                .id(id)
                .relative()
                .rounded(px(t.radii().md))
                .border_2()
                .border_color(if index == prompt.focused {
                    t.ring()
                } else {
                    gpui::transparent_black()
                })
                .child(Button::new(id, label.clone()).variant(variant).build(t))
                .on_click(cx.listener(move |s, _, w, cx| s.answer_script_prompt(choice, w, cx)));
            #[cfg(feature = "gate")]
            let button = button.child(crate::gate_bounds::probe(id));
            footer = footer.child(button);
        }
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children((!prompt.sections.is_empty()).then_some(scroll));
        let panel = Surface::new(prompt.title.clone())
            .surface(DialogSurface::Security)
            .description(prompt.description.clone())
            .width(520.)
            .child(body)
            .footer(footer);
        Some(
            div()
                .absolute()
                .size_full()
                .occlude()
                .track_focus(&prompt.focus)
                .bg(gpui::black().opacity(0.55))
                .flex()
                .justify_center()
                .items_start()
                .pt(px(80.))
                .child(panel.build(t))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::visible;

    #[test]
    fn nothing_hides_in_a_script() {
        assert_eq!(
            visible("rm\u{202e}fr\r\u{1b}[2K\u{200b}\u{a0}\tok\nnext"),
            "rm⟨U+202E⟩fr⟨U+000D⟩⟨U+001B⟩[2K⟨U+200B⟩⟨U+00A0⟩    ok\nnext"
        );
    }
}
