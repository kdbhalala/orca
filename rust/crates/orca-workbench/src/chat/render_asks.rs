//! The card of a permission or a question.

use super::render::probe;
use super::rows::Row;
use super::view::ChatView;
use crate::scripts::prompt::visible;
use gpui::*;
use orca_ui::OrcaTheme;
use orca_ui::primitives::ButtonVariant;
use serde_json::Value;

/// The tallest an ask's input gets before it scrolls.
const INPUT_HEIGHT: f32 = 240.;

impl ChatView {
    pub(super) fn ask_card(
        &mut self,
        row: &Row,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(item) = self.transcript.items().iter().find(|i| i.id == row.item) else {
            return div().into_any_element();
        };
        let item = item.clone();
        let body = &item.body;
        let question = item.kind() == "question";
        let resolution = &body["resolution"];
        let pending = resolution["state"] == "pending";
        let input = self.asks.of(&item.id).map(|(_, v)| v.clone());
        let text = |key: &str| body[key].as_str().map(visible);
        let faint = theme.muted_foreground();
        let title = if question {
            "Claude has a question".to_owned()
        } else {
            text("title").unwrap_or_else(|| "Permission".into())
        };
        let mut card = div()
            .my(px(8.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .border_1()
            .border_color(if pending {
                theme.status_warning_border()
            } else {
                theme.border()
            })
            .rounded(px(theme.radii().md))
            .bg(theme.card())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title));
        if !question {
            let mut facts = Vec::new();
            facts.extend(text("toolName").map(|t| format!("Tool: {t}")));
            facts.push(format!("Folder: {}", visible(&self.cwd.to_string_lossy())));
            facts.extend(text("description"));
            facts.extend(text("decisionReason").map(|t| format!("Why: {t}")));
            facts.extend(text("blockedPath").map(|t| format!("Path: {t}")));
            card = card.children(facts.into_iter().map(|f| div().text_color(faint).child(f)));
        }
        if !pending {
            let outcome = match (
                resolution["state"].as_str(),
                resolution["selectedOptionId"].as_str(),
            ) {
                (Some("cancelled"), _) => "Not answered".to_owned(),
                _ if question && resolution["answers"].is_array() => "Answered".to_owned(),
                (_, Some("allow")) => "Allowed".to_owned(),
                (_, Some("deny")) => match resolution["feedback"].as_str() {
                    Some(why) => format!("Denied: {}", visible(why)),
                    None => "Denied".to_owned(),
                },
                _ => "Closed".to_owned(),
            };
            let what = if question {
                text("question")
            } else {
                body["detail"]
                    .as_str()
                    .map(|d| visible(&d.chars().take(200).collect::<String>()))
            };
            return card
                .children(what.map(|w| div().text_color(faint).child(w)))
                .child(probe(div(), "chat-outcome").child(outcome))
                .into_any_element();
        }
        let Some(input) = input else {
            return card
                .child(
                    div()
                        .text_color(faint)
                        .child("The full request is not available. It cannot be allowed."),
                )
                .into_any_element();
        };
        let Some(draft) = self.drafts.get(&item.id) else {
            return card.into_any_element();
        };
        let (fields, picked, sent) = (draft.fields.clone(), draft.picked.clone(), draft.sent);
        if question {
            let questions = input["questions"].as_array().cloned().unwrap_or_default();
            for (q, asked) in questions.iter().enumerate() {
                card = card.child(self.question(&item.id, q, asked, picked.get(q), theme, cx));
                if let Some(field) = fields.get(q) {
                    card = card.child(probe(div(), format!("chat-other-{q}")).child(field.clone()));
                }
            }
            let (answer, skip) = (item.id.clone(), item.id.clone());
            return card
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .justify_end()
                        .child(self.button(
                            "chat-skip",
                            "Skip",
                            ButtonVariant::Outline,
                            !sent,
                            theme,
                            cx,
                            move |this, cx| this.decide(&skip, false, cx),
                        ))
                        .child(self.button(
                            "chat-answer",
                            "Answer",
                            ButtonVariant::Default,
                            !sent,
                            theme,
                            cx,
                            move |this, cx| this.answer(&answer, cx),
                        )),
                )
                .into_any_element();
        }
        if let Some(doc) = self.docs.get(&format!("{}/input", item.id)).cloned() {
            // A long line wraps: count about 70 characters as one row.
            let rows = doc
                .read(cx)
                .blocks()
                .iter()
                .flat_map(|b| b.text.lines())
                .map(|l| l.len().div_ceil(70).max(1))
                .sum::<usize>();
            // The code block's padding and border are under one row.
            let height = (rows as f32 * 21. + 18.).min(INPUT_HEIGHT);
            card = card.child(probe(div(), "chat-input").h(px(height)).child(doc));
        }
        if let Some(field) = fields.first() {
            card = card.child(probe(div(), "chat-reason").child(field.clone()));
        }
        let (allow, deny) = (item.id.clone(), item.id.clone());
        card.child(
            div()
                .flex()
                .gap(px(8.))
                .justify_end()
                .child(self.button(
                    "chat-deny",
                    "Deny",
                    ButtonVariant::Outline,
                    !sent,
                    theme,
                    cx,
                    move |this, cx| this.decide(&deny, false, cx),
                ))
                .child(self.button(
                    "chat-allow",
                    "Allow",
                    ButtonVariant::Default,
                    !sent,
                    theme,
                    cx,
                    move |this, cx| this.decide(&allow, true, cx),
                )),
        )
        .into_any_element()
    }

    fn question(
        &self,
        item: &str,
        q: usize,
        asked: &Value,
        picked: Option<&std::collections::BTreeSet<usize>>,
        theme: &OrcaTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let multi = asked["multiSelect"] == true;
        let text = |v: &Value| v.as_str().map(visible);
        let mut block = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(text(&asked["header"]).map(|h| {
                div()
                    .text_size(px(theme.fonts().xs2.px))
                    .text_color(theme.muted_foreground())
                    .child(h)
            }))
            .children(text(&asked["question"]).map(|t| div().child(t)));
        for (n, option) in asked["options"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let on = picked.is_some_and(|p| p.contains(&n));
            let label = text(&option["label"]).unwrap_or_default();
            let mark = match (multi, on) {
                (true, true) => "☑",
                (true, false) => "☐",
                (false, true) => "◉",
                (false, false) => "○",
            };
            let item = item.to_owned();
            block = block.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .child(self.button(
                        format!("chat-option-{q}-{n}"),
                        format!("{mark} {label}"),
                        if on {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Ghost
                        },
                        true,
                        theme,
                        cx,
                        move |this, cx| this.pick(&item, q, n, multi, cx),
                    ))
                    .children(text(&option["description"]).map(|d| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.muted_foreground())
                            .child(d)
                    })),
            );
        }
        block
    }
}
