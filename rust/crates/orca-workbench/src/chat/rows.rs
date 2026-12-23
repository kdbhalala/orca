//! The transcript as list rows. Every piece of text is a `MarkdownView`, drawn block by block,
//! so that long messages and large inputs are virtualized and selectable.

use super::model::Item;
use super::view::{ChatView, Draft};
use crate::scripts::prompt::visible;
use gpui::*;
use orca_editor::markdown::{Block, Kind, MarkdownView, Open, Resources, parse};
use orca_ui::TextField;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

/// Lines of one side of a diff; the rest is left out with a note.
const DIFF_LINES: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// One block of a document.
    Block {
        doc: String,
        block: usize,
    },
    Thinking,
    Tool,
    Ask,
    Compaction,
    TurnEnd(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Person,
    Answer,
    Muted,
    Error,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub item: String,
    pub part: Part,
    pub tone: Tone,
    pub indent: u8,
    pub revision: u64,
}

struct Workspace;
impl Resources for Workspace {}

/// The documents of the chat by name, each with the revision it shows.
#[derive(Default)]
pub struct Docs(HashMap<String, (u64, Entity<MarkdownView>)>);

impl Docs {
    pub fn get(&self, name: &str) -> Option<&Entity<MarkdownView>> {
        self.0.get(name).map(|d| &d.1)
    }
}

/// Code as blocks. Nothing in `text` can close the fence and become Markdown.
pub fn code_blocks(text: &str, language: &str) -> Vec<Arc<Block>> {
    let tildes = text
        .lines()
        .map(|l| l.trim_start().chars().take_while(|c| *c == '~').count())
        .max()
        .unwrap_or(0);
    let fence = "~".repeat(tildes.max(2) + 1);
    parse(&format!("{fence}{language}\n{text}\n{fence}"))
}

/// Plain text as blocks, short enough to shape.
fn plain_blocks(text: &str) -> Vec<Arc<Block>> {
    let mut blocks = Vec::new();
    let mut chunk = String::new();
    let mut lines = 0;
    let mut push = |chunk: &mut String| {
        if !chunk.is_empty() {
            blocks.push(Arc::new(Block {
                kind: Kind::Text,
                text: std::mem::take(chunk),
                tight: true,
                ..Block::default()
            }));
        }
    };
    for line in text.lines() {
        if lines == 40 || chunk.len() > 2000 {
            push(&mut chunk);
            lines = 0;
        }
        if lines > 0 {
            chunk.push('\n');
        }
        chunk.push_str(line);
        lines += 1;
    }
    push(&mut chunk);
    blocks
}

fn edit_diff(input: &Value) -> Option<String> {
    let mut out = String::new();
    let mut side = |sign: char, text: &str| {
        for line in text.lines().take(DIFF_LINES) {
            out.push(sign);
            out.push_str(&visible(line));
            out.push('\n');
        }
        if text.lines().count() > DIFF_LINES {
            out.push_str("… more lines\n");
        }
    };
    let pairs: Vec<&Value> = match input["edits"].as_array() {
        Some(edits) => edits.iter().take(20).collect(),
        None => vec![input],
    };
    for edit in pairs {
        if let Some(old) = edit["old_string"].as_str() {
            side('-', old);
        }
        if let Some(new) = edit["new_string"]
            .as_str()
            .or_else(|| edit["content"].as_str())
        {
            side('+', new);
        }
    }
    (!out.is_empty()).then_some(out)
}

pub fn is_edit(name: &str) -> bool {
    matches!(name, "Edit" | "Write" | "MultiEdit")
}

/// The line that names what a tool call works on.
pub fn short_input(input: &Value) -> String {
    let text = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|k| input[*k].as_str())
    .map_or_else(
        || match input {
            Value::Null => String::new(),
            other => other.to_string(),
        },
        str::to_owned,
    );
    let line: String = text
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect();
    let cut = line.len() < text.len();
    let mut line = visible(&line);
    if cut {
        line.push('…');
    }
    line
}

/// Everything a person must be able to read before they allow a call.
pub fn full_input(input: &Value) -> String {
    let mut out = String::new();
    match input.as_object() {
        Some(map) => {
            for (key, value) in map {
                let value = match value {
                    Value::String(s) => s.clone(),
                    other => serde_json::to_string_pretty(other).unwrap_or_default(),
                };
                out.push_str(&format!("{key}:\n{value}\n"));
            }
        }
        None => out = input.to_string(),
    }
    visible(out.trim_end())
}

fn duration(ms: u64) -> String {
    match ms / 1000 {
        0 => "under a second".into(),
        s @ 1..60 => format!("{s}s"),
        s => format!("{}m {}s", s / 60, s % 60),
    }
}

struct Builder<'a, 'b> {
    view: &'a mut ChatView,
    cx: &'a mut Context<'b, ChatView>,
    rows: Vec<Row>,
    children: HashMap<String, Vec<usize>>,
}

impl Builder<'_, '_> {
    fn row(&mut self, item: &Item, key: &str, part: Part, tone: Tone, indent: u8) {
        self.rows.push(Row {
            key: format!("{}/{key}", item.id),
            item: item.id.clone(),
            part,
            tone,
            indent,
            revision: item.revision,
        });
    }

    /// The named document, filled again only when the item changed.
    fn doc(
        &mut self,
        item: &Item,
        name: &str,
        fill: impl FnOnce(&mut MarkdownView, &mut Context<MarkdownView>),
    ) -> (String, usize) {
        let name = format!("{}/{name}", item.id);
        let entry = self.view.docs.0.entry(name.clone()).or_insert_with(|| {
            let root = self.view.cwd.clone();
            let entity = self
                .cx
                .new(|cx| MarkdownView::new(Arc::new(Workspace), root, cx));
            self.cx
                .subscribe(&entity, |_, _, event: &Open, cx| {
                    if let Open::File(path, _) = event {
                        cx.emit(super::view::ChatViewEvent::OpenFile(path.clone()));
                    }
                })
                .detach();
            (0, entity)
        });
        if entry.0 != item.revision {
            entry.0 = item.revision;
            entry.1.update(self.cx, fill);
        }
        let count = entry.1.read(self.cx).blocks().len();
        (name, count)
    }

    fn blocks(&mut self, item: &Item, (doc, count): (String, usize), tone: Tone, indent: u8) {
        let short = doc[item.id.len() + 1..].to_owned();
        for block in 0..count {
            let part = Part::Block {
                doc: doc.clone(),
                block,
            };
            self.row(item, &format!("{short}{block}"), part, tone, indent);
        }
    }

    fn item(&mut self, at: usize, indent: u8) {
        let item = self.view.transcript.items()[at].clone();
        let body = &item.body;
        match item.kind() {
            "message" => {
                let text = body["blocks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                match body["role"].as_str() {
                    Some("user") => {
                        let text = if text.is_empty() {
                            "(image)".into()
                        } else {
                            text
                        };
                        let doc = self.doc(&item, "text", |v, cx| {
                            v.flush = true;
                            v.set_blocks(plain_blocks(&text), cx);
                        });
                        self.blocks(&item, doc, Tone::Person, indent);
                    }
                    Some("reasoning") => {
                        self.row(&item, "head", Part::Thinking, Tone::Muted, indent);
                        if self.view.toggled.contains(&item.id) {
                            let doc = self.doc(&item, "text", |v, cx| v.set_text(&text, cx));
                            self.blocks(&item, doc, Tone::Muted, indent + 1);
                        }
                    }
                    _ => {
                        let doc = self.doc(&item, "text", |v, cx| v.set_text(&text, cx));
                        self.blocks(&item, doc, Tone::Answer, indent);
                    }
                }
            }
            "tool-call" => {
                self.row(&item, "head", Part::Tool, Tone::Muted, indent);
                let name = body["name"].as_str().unwrap_or_default();
                if self.view.toggled.contains(&item.id) != is_edit(name) {
                    let input = &body["input"];
                    let diff = is_edit(name).then(|| edit_diff(input)).flatten();
                    let doc = self.doc(&item, "in", |v, cx| {
                        let blocks = match &diff {
                            Some(diff) => code_blocks(diff, "diff"),
                            None => code_blocks(&full_input(input), ""),
                        };
                        v.set_blocks(blocks, cx);
                    });
                    self.blocks(&item, doc, Tone::Muted, indent + 1);
                    let output = body["output"]["head"].as_str().unwrap_or_default();
                    if !output.is_empty() && diff.is_none() {
                        let tone = if body["state"] == "failed" {
                            Tone::Error
                        } else {
                            Tone::Muted
                        };
                        let doc = self.doc(&item, "out", |v, cx| {
                            v.set_blocks(code_blocks(&visible(output), ""), cx);
                        });
                        self.blocks(&item, doc, tone, indent + 1);
                    }
                    let children = body["callId"]
                        .as_str()
                        .and_then(|id| self.children.remove(id));
                    for child in children.into_iter().flatten() {
                        self.item(child, (indent + 1).min(3));
                    }
                }
            }
            "approval" | "question" => {
                self.ask(&item);
                self.row(&item, "ask", Part::Ask, Tone::Answer, indent);
            }
            "status" => {
                if body["presentation"] == "compaction" {
                    self.row(&item, "compact", Part::Compaction, Tone::Muted, indent);
                } else {
                    let tone = if body["tone"] == "error" {
                        Tone::Error
                    } else {
                        Tone::Muted
                    };
                    let text = visible(body["text"].as_str().unwrap_or_default());
                    let doc =
                        self.doc(&item, "text", |v, cx| v.set_blocks(plain_blocks(&text), cx));
                    self.blocks(&item, doc, tone, indent);
                }
            }
            _ => {}
        }
    }

    /// The fields of an open ask, and the document that holds its whole input.
    fn ask(&mut self, item: &Item) {
        let pending = item.body["resolution"]["state"] == "pending";
        let Some((_, input)) = self.view.asks.of(&item.id).filter(|_| pending) else {
            return;
        };
        let input = input.clone();
        let text = full_input(&input);
        self.doc(item, "input", |v, cx| {
            v.flush = true;
            v.set_blocks(code_blocks(&text, ""), cx)
        });
        if self.view.drafts.contains_key(&item.id) {
            return;
        }
        let questions = input["questions"].as_array().map_or(0, Vec::len);
        let fields = if item.kind() == "question" {
            (0..questions)
                .map(|_| self.cx.new(|cx| TextField::new("Another answer", cx)))
                .collect()
        } else {
            vec![
                self.cx
                    .new(|cx| TextField::new("Reason to deny (optional)", cx)),
            ]
        };
        self.view.drafts.insert(
            item.id.clone(),
            Draft {
                picked: vec![Default::default(); questions],
                fields,
                sent: false,
            },
        );
    }
}

pub fn build(view: &mut ChatView, cx: &mut Context<ChatView>) -> Vec<Row> {
    let mut children: HashMap<String, Vec<usize>> = HashMap::new();
    let calls: std::collections::HashSet<&str> = view
        .transcript
        .items()
        .iter()
        .filter_map(|i| i.body["callId"].as_str())
        .collect();
    let mut top = Vec::new();
    for (at, item) in view.transcript.items().iter().enumerate() {
        match item.parent.as_deref().filter(|p| calls.contains(p)) {
            // An ask of a subagent stays visible when its call is closed.
            Some(parent) if !matches!(item.kind(), "approval" | "question") => {
                children.entry(parent.to_owned()).or_default().push(at);
            }
            _ => top.push(at),
        }
    }
    let mut builder = Builder {
        view,
        cx,
        rows: Vec::new(),
        children,
    };
    let mut ended: Option<(Item, String)> = None;
    for at in top {
        let item = builder.view.transcript.items()[at].clone();
        let turn = item.kind() == "turn";
        // A turn's end belongs after its last row, and its item was created at its start.
        if (turn || item.body["role"] == "user")
            && let Some((turn, text)) = ended.take()
        {
            builder.row(&turn, "end", Part::TurnEnd(text), Tone::Muted, 0);
        }
        if turn {
            let took = item.body["durationMs"].as_u64().map(duration);
            let text = match (item.body["state"].as_str(), took) {
                (Some("interrupted"), _) => Some("Stopped".to_owned()),
                (Some("completed"), Some(took)) => Some(format!("Worked for {took}")),
                (Some("completed"), None) => Some("Done".to_owned()),
                _ => None,
            };
            ended = text.map(|t| (item, t));
        } else {
            builder.item(at, 0);
        }
    }
    if let Some((turn, text)) = ended {
        builder.row(&turn, "end", Part::TurnEnd(text), Tone::Muted, 0);
    }
    builder.rows
}

#[cfg(test)]
mod tests {
    use super::*;

    // gpui's `test` comes in with the glob.
    #[core::prelude::v1::test]
    fn agent_text_cannot_leave_its_code_block_or_hide_characters() {
        let blocks = code_blocks("~~~~\n[x](http://a.test)\n```", "");
        assert!(
            blocks
                .iter()
                .all(|b| b.kind == Kind::Code && b.links.is_empty())
        );
        let input = serde_json::json!({"command": "rm \u{202e}txt.sh"});
        assert!(full_input(&input).contains("⟨U+202E⟩"));
        assert!(short_input(&input).contains("⟨U+202E⟩"));
    }
}
