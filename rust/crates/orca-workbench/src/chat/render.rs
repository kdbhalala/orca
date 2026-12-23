//! How a chat looks: transcript rows, ask cards, the banner and the composer.

use super::io::Command;
use super::model::answers;
use super::rows::{Part, Row, Tone, is_edit, short_input};
use super::view::{ChatView, Connection, MODELS, MODES, Picker};
use crate::scripts::prompt::visible;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use orca_ui::primitives::{Button, ButtonSize, ButtonVariant};
use orca_ui::{LucideIcon, OrcaTheme, icon};

/// The widest a line of the transcript gets, as the Markdown blocks inside it.
const MEASURE: f32 = 828.;
const PAD: f32 = 24.;

#[cfg(feature = "gate")]
pub(super) fn probe(el: Div, id: impl Into<String>) -> Div {
    el.relative().child(crate::gate_bounds::probe(id))
}
#[cfg(not(feature = "gate"))]
pub(super) fn probe(el: Div, _: impl Into<String>) -> Div {
    el
}

fn column(child: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(div().w_full().max_w(px(MEASURE)).px(px(PAD)).child(child))
}

/// One block of what the person said, in a bubble at the right as today's app draws it.
fn person(
    content: AnyElement,
    first: bool,
    last: bool,
    blocks: usize,
    theme: &OrcaTheme,
) -> AnyElement {
    let (fill, edge) = if theme.is_dark() {
        (0.07, 0.06)
    } else {
        (0.04, 0.07)
    };
    let radius = px(theme.radii().xl);
    let bubble = probe(div(), "chat-person")
        .max_w(relative(0.8))
        // A long message is one bubble over several rows: they need one width.
        .when(blocks > 1, |d| d.w(relative(0.8)))
        .px(px(14.))
        .border_l_1()
        .border_r_1()
        .border_color(theme.foreground().opacity(edge))
        .bg(theme.foreground().opacity(fill))
        .when(first, |d| d.pt(px(10.)).border_t_1().rounded_t(radius))
        .when(last, |d| d.pb(px(10.)).border_b_1().rounded_b(radius))
        .child(content);
    column(
        div()
            .flex()
            .justify_end()
            .when(first, |d| d.pt(px(8.)))
            .when(last, |d| d.pb(px(8.)))
            .child(bubble),
    )
    .into_any_element()
}

/// Why a send or a start did not happen, in fixed words.
fn explain(code: &str, message: &str) -> String {
    match code {
        "claude_missing" => {
            "Claude is not installed. Install the Claude CLI, then try again.".into()
        }
        "claude_too_old" => {
            "This Claude version is too old. Update the Claude CLI, then try again.".into()
        }
        "claude_signed_out" => {
            "Claude is not signed in. Run `claude auth login`, then try again.".into()
        }
        "chat_journal_locked" => "Another Orca holds the chat history.".into(),
        "chat_journal_unsupported" => "This chat history needs a different Orca version.".into(),
        "chat_journal_failed" => "Chat history could not be saved.".into(),
        "transport" => "Lost the connection to orcad.".into(),
        "maybe_sent" => {
            "The message may have arrived. Check the chat before you send it again.".into()
        }
        _ => visible(message),
    }
}

impl ChatView {
    /// A button that answers only a click, or a fresh Enter or Space while it has focus.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn button(
        &self,
        id: impl Into<String>,
        label: impl Into<SharedString>,
        variant: ButtonVariant,
        enabled: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
        on: impl Fn(&mut Self, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        let id: String = id.into();
        let label: SharedString = label.into();
        let ring = theme.ring();
        let pressed = on.clone();
        probe(div(), id.clone())
            .child(
                div()
                    .id(SharedString::from(id.clone()))
                    .border_2()
                    .border_color(transparent_black())
                    .rounded(px(theme.radii().md))
                    .when(enabled, |d| {
                        d.tab_index(0)
                            .focus(move |s| s.border_color(ring))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                                if matches!(e, ClickEvent::Mouse(_)) {
                                    on(this, cx);
                                }
                            }))
                            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                                let k = &e.keystroke;
                                if answers(&k.key, e.is_held, k.modifiers.modified()) {
                                    pressed(this, cx);
                                    cx.stop_propagation();
                                }
                            }))
                    })
                    .child(
                        Button::new(SharedString::from(format!("{id}-b")), label)
                            .variant(variant)
                            .size(ButtonSize::Sm)
                            .disabled(!enabled)
                            .build(theme),
                    ),
            )
            .into_any_element()
    }

    fn row(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = OrcaTheme::from_app(cx);
        let Some(row) = self.rows.get(i).cloned() else {
            return div().into_any_element();
        };
        let indent = px(f32::from(row.indent) * 16.);
        let faint = theme.muted_foreground();
        let body: AnyElement = match &row.part {
            Part::Block { doc, block } => {
                let Some(doc) = self.docs.get(doc).cloned() else {
                    return div().into_any_element();
                };
                let block = *block;
                let count = doc.read(cx).blocks().len();
                let content = doc.update(cx, |v, cx| v.row(block, cx));
                if row.tone == Tone::Person {
                    return person(content, block == 0, block + 1 == count, count, &theme);
                }
                return div()
                    .w_full()
                    .pl(indent)
                    .when(row.tone == Tone::Muted, |d| d.text_color(faint))
                    .when(row.tone == Tone::Error, |d| {
                        d.text_color(theme.destructive())
                    })
                    .child(content)
                    .into_any_element();
            }
            Part::Thinking => {
                let open = self.toggled.contains(&row.item);
                self.disclosure(&row, "Thinking", String::new(), open, &theme, cx)
            }
            Part::Tool => self.tool(&row, &theme, cx),
            // The id keeps one card's buttons and their focus apart from another's.
            Part::Ask => div()
                .id(SharedString::from(row.key.clone()))
                .child(self.ask_card(&row, &theme, cx))
                .into_any_element(),
            Part::Compaction => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(6.))
                .text_color(faint)
                .child(div().flex_1().h(px(1.)).bg(theme.border()))
                .child("Context compacted")
                .child(div().flex_1().h(px(1.)).bg(theme.border()))
                .into_any_element(),
            Part::TurnEnd(text) => div()
                .pb(px(12.))
                .text_size(px(theme.fonts().xs2.px))
                .text_color(faint)
                .child(text.clone())
                .into_any_element(),
        };
        column(div().pl(indent).child(body)).into_any_element()
    }

    /// A full-width row that opens and closes what is under it.
    fn disclosure(
        &self,
        row: &Row,
        title: impl Into<SharedString>,
        detail: String,
        open: bool,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = row.item.clone();
        let key_item = row.item.clone();
        let ring = theme.ring();
        let hover = theme.accent().opacity(0.2);
        probe(div(), format!("chat-row-{}", row.key))
            .child(
                div()
                    .id(SharedString::from(row.key.clone()))
                    .tab_index(0)
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .py(px(3.))
                    .border_2()
                    .border_color(transparent_black())
                    .focus(move |s| s.border_color(ring))
                    .hover(move |s| s.bg(hover))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        if matches!(e, ClickEvent::Mouse(_)) {
                            this.toggle(&item, cx);
                        }
                    }))
                    .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                        let k = &e.keystroke;
                        if answers(&k.key, e.is_held, k.modifiers.modified()) {
                            this.toggle(&key_item, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(icon(
                        if open {
                            LucideIcon::ChevronDown
                        } else {
                            LucideIcon::ChevronRight
                        },
                        px(13.),
                        theme.muted_foreground(),
                    ))
                    .child(title.into())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground())
                            .child(detail),
                    ),
            )
            .into_any_element()
    }

    fn tool(&mut self, row: &Row, theme: &OrcaTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.transcript.items().iter().find(|i| i.id == row.item) else {
            return div().into_any_element();
        };
        let body = &item.body;
        let name = body["name"].as_str().unwrap_or("tool").to_owned();
        let open = self.toggled.contains(&item.id) != is_edit(&name);
        let state = match (body["state"].as_str(), body["endedAs"].as_str()) {
            (_, Some("interrupted")) => "interrupted",
            (Some("running"), _) => "running",
            (Some("failed"), _) => "failed",
            _ => "done",
        };
        let mut detail = format!("{} · {state}", short_input(&body["input"]));
        if !open && let Some(out) = body["output"]["head"].as_str() {
            let first: String = out
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(80)
                .collect();
            if !first.is_empty() {
                detail = format!("{detail} · {}", visible(&first));
            }
        }
        self.disclosure(row, visible(&name), detail, open, theme, cx)
    }

    fn banner(&mut self, theme: &OrcaTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let unsure = self.error.as_ref().is_some_and(|e| e.code == "maybe_sent");
        let (text, retry) = if self.connection == Connection::Lost && !unsure {
            (explain("transport", ""), false)
        } else if let Some(error) = &self.error {
            let start = matches!(
                error.code.as_str(),
                "claude_missing" | "claude_too_old" | "claude_signed_out" | "runtime_error"
            );
            (explain(&error.code, &error.message), start)
        } else {
            (self.note.clone()?, false)
        };
        let bar = probe(div(), "chat-banner")
            .flex()
            .gap(px(8.))
            .items_center()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(theme.radii().md))
            .bg(theme.status_warning_background())
            .text_color(theme.status_warning_text())
            .child(div().flex_1().min_w_0().child(visible(&text)));
        let bar = if retry {
            bar.child(self.button(
                "chat-retry",
                "Try again",
                ButtonVariant::Outline,
                true,
                theme,
                cx,
                |this, cx| this.send(false, cx),
            ))
        } else {
            bar
        };
        Some(bar.into_any_element())
    }

    fn picker(&mut self, theme: &OrcaTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let row = div().flex().flex_wrap().gap(px(4.)).items_center();
        Some(match self.picker? {
            Picker::Model => row
                .children(MODELS.iter().enumerate().map(|(i, (_, label))| {
                    let variant = if i == self.model {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    };
                    self.button(
                        format!("chat-model-{i}"),
                        *label,
                        variant,
                        true,
                        theme,
                        cx,
                        move |t, cx| t.choose_model(i, cx),
                    )
                }))
                .into_any_element(),
            Picker::Mode => row
                .children(MODES.iter().enumerate().map(|(i, (_, label))| {
                    let variant = if i == self.mode {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    };
                    self.button(
                        format!("chat-mode-{i}"),
                        *label,
                        variant,
                        true,
                        theme,
                        cx,
                        move |t, cx| t.choose_mode(i, false, cx),
                    )
                }))
                .into_any_element(),
            Picker::FullAccess => row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme.destructive())
                        .child("Full access: Claude runs every command and edit without asking."),
                )
                .child(self.button(
                    "chat-full-cancel",
                    "Cancel",
                    ButtonVariant::Outline,
                    true,
                    theme,
                    cx,
                    |t, cx| {
                        t.picker = None;
                        cx.notify();
                    },
                ))
                .child(self.button(
                    "chat-full-confirm",
                    "Turn on full access",
                    ButtonVariant::Destructive,
                    true,
                    theme,
                    cx,
                    |t, cx| {
                        let full = MODES.len() - 1;
                        t.choose_mode(full, true, cx)
                    },
                ))
                .into_any_element(),
        })
    }

    fn composer(&mut self, theme: &OrcaTheme, cx: &mut Context<Self>) -> Div {
        let running = self.running();
        let banner = self.banner(theme, cx);
        let picker = self.picker(theme, cx);
        let mut images = div().flex().flex_wrap().gap(px(8.));
        for (i, image) in self.images.iter().enumerate() {
            let preview = img(ImageSource::Image(image.bytes.clone()))
                .h(px(48.))
                .max_w(px(96.));
            let remove = self.button(
                format!("chat-remove-{i}"),
                "Remove",
                ButtonVariant::Ghost,
                true,
                theme,
                cx,
                move |t, cx| t.remove_image(i, cx),
            );
            images = images.child(
                probe(div(), format!("chat-image-{i}"))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(preview)
                    .child(remove),
            );
        }
        let toggle = |picker: Picker| {
            move |t: &mut Self, cx: &mut Context<Self>| {
                t.picker = (t.picker != Some(picker)).then_some(picker);
                cx.notify();
            }
        };
        let model = self.button(
            "chat-model",
            MODELS[self.model].1,
            ButtonVariant::Ghost,
            true,
            theme,
            cx,
            toggle(Picker::Model),
        );
        let mode = self.button(
            "chat-mode",
            MODES[self.mode].1,
            ButtonVariant::Ghost,
            true,
            theme,
            cx,
            toggle(Picker::Mode),
        );
        let ready = self.connection == Connection::Ready;
        let send = self.button(
            "chat-send",
            if running { "Queue" } else { "Send" },
            ButtonVariant::Default,
            ready,
            theme,
            cx,
            |t, cx| t.send(false, cx),
        );
        let stop = running.then(|| {
            self.button(
                "chat-stop",
                "Stop",
                ButtonVariant::Outline,
                true,
                theme,
                cx,
                |t, cx| {
                    t.link.send(Command::Interrupt);
                    cx.notify();
                },
            )
        });
        let hint = running.then(|| {
            let keys = if cfg!(target_os = "macos") {
                "⌘↩ steers · Esc stops"
            } else {
                "Ctrl+Enter steers · Esc stops"
            };
            div()
                .text_color(theme.muted_foreground())
                .text_size(px(theme.fonts().xs2.px))
                .child(format!("Working… {keys}"))
        });
        column(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .pb(px(12.))
                .children(banner)
                .children(hint)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(8.))
                        .border_1()
                        .border_color(theme.input_border())
                        .rounded(px(theme.radii().lg))
                        .bg(theme.input_surface())
                        .child(images)
                        .child(probe(div(), "chat-composer").child(self.composer.clone()))
                        .children(picker)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(4.))
                                .items_center()
                                .child(mode)
                                .child(model)
                                .child(div().flex_1())
                                .children(stop)
                                .child(send),
                        ),
                ),
        )
    }

    /// A new chat offers the earlier ones of its workspace.
    fn empty(&mut self, theme: &OrcaTheme, cx: &mut Context<Self>) -> Div {
        let text = match self.connection {
            Connection::Loading => "Loading chat…",
            Connection::Lost => "Waiting for orcad…",
            Connection::Ready => "Message Claude to start",
        };
        let mut body = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .py(px(32.))
            .text_color(theme.muted_foreground())
            .child(text);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        if !self.chats.is_empty() {
            body = body.child(div().pt(px(16.)).child("Earlier chats"));
        }
        for (i, chat) in self.chats.clone().iter().take(10).enumerate() {
            let Some(id) = chat["sessionId"].as_str().map(str::to_owned) else {
                continue;
            };
            let minutes = (now - chat["lastActivityAt"].as_i64().unwrap_or(now)).max(0) / 60_000;
            let age = match minutes {
                0 => "just now".to_owned(),
                m @ 1..60 => format!("{m} min ago"),
                m @ 60..1440 => format!("{} h ago", m / 60),
                m => format!("{} d ago", m / 1440),
            };
            let short: String = id.chars().take(8).collect();
            body = body.child(self.button(
                format!("chat-earlier-{i}"),
                format!("Chat {short} · {age}"),
                ButtonVariant::Ghost,
                true,
                theme,
                cx,
                move |t, cx| t.open_chat(id.clone(), cx),
            ));
        }
        column(body)
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let transcript = if self.rows.is_empty() {
            div()
                .id("chat-empty")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(self.empty(&theme, cx))
                .into_any_element()
        } else {
            let behind = !self.list.is_following_tail();
            let jump = behind.then(|| {
                div()
                    .absolute()
                    .bottom(px(8.))
                    .right(px(16.))
                    .child(self.button(
                        "chat-latest",
                        "Jump to latest",
                        ButtonVariant::Secondary,
                        true,
                        &theme,
                        cx,
                        |t, cx| t.jump_to_latest(cx),
                    ))
            });
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    list(
                        self.list.clone(),
                        cx.processor(|this, i, _, cx| this.row(i, cx)),
                    )
                    .size_full(),
                )
                .children(jump)
                .into_any_element()
        };
        let composer = self.composer(&theme, cx);
        div()
            .id("chat")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background())
            .text_color(theme.foreground())
            .text_size(px(theme.styleguide.subtext_font_px))
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                let composing = this.composer.read(cx).focus_handle().is_focused(window);
                if composing && k.modifiers.secondary(cx) && k.key == "v" && this.paste_image(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                match k.key.as_str() {
                    "tab" if k.modifiers.shift => window.focus_prev(cx),
                    "tab" => window.focus_next(cx),
                    "enter" if k.modifiers.secondary(cx) && !e.is_held => {
                        if this.composer.read(cx).focus_handle().is_focused(window) {
                            this.send(true, cx);
                        }
                    }
                    "escape" => this.stop(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.drop_files(paths, cx)))
            .child(transcript)
            .child(composer)
    }
}

impl ChatView {
    /// The title of the tab: the start of the first message.
    pub fn title(&self) -> String {
        self.transcript
            .items()
            .iter()
            .find(|i| i.body["role"] == "user")
            .and_then(|i| i.body["blocks"][0]["text"].as_str())
            .map(|t| {
                let line: String = t
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(24)
                    .collect();
                visible(&line)
            })
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Chat".into())
    }
}
