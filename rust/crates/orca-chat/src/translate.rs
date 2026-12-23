//! Claude frames to today's journal items (src/main/claude/structured/journal). Pure memory.
use crate::text::{self, claude_key, orca_key, part};
use crate::writer::Decision;
use orca_agents::claude::ChatEvent;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use uuid::Uuid;

/// Bounds the memory of unfinished streamed blocks and of open tool calls.
const MAX_BLOCKS: usize = 64;
const MAX_OPEN: usize = 1024;
const MAX_STREAMED: usize = 8 * 1024 * 1024;

#[derive(Clone, Default, Debug)]
pub struct Place {
    /// Item id of the owning turn; absent for rows of the conversation itself.
    pub turn: Option<String>,
    /// Subagent id and the tool call that spawned it.
    pub agent: Option<(String, String)>,
}

/// One item revision to write.
#[derive(Debug)]
pub struct Put {
    pub id: String,
    pub body: Value,
    pub place: Place,
    pub at: i64,
}

struct Turn {
    key: String,
    id: String,
    user_item: String,
    started: i64,
}

struct Block {
    parent: Value,
    message: String,
    index: u64,
    thinking: bool,
    id: String,
    text: String,
    place: Place,
    started: i64,
    dirty: bool,
}

#[derive(Clone)]
struct Open {
    id: String,
    body: Value,
    place: Place,
    at: i64,
}

#[derive(Default)]
pub struct Translator {
    session: String,
    /// Sends the CLI has not echoed yet: (uuid on the wire, journal message id).
    sent: Vec<(String, String)>,
    turn: Option<Turn>,
    blocks: Vec<Block>,
    tools: HashMap<String, Open>,
    asks: HashMap<Uuid, Open>,
    tasks: HashMap<String, String>,
    failure_shown: bool,
    suppressed: bool,
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn message(role: &str, blocks: Vec<Value>) -> Value {
    json!({"kind": "message", "role": role, "blocks": blocks})
}

fn text_block(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn reasoning(text: &str, completed: Option<Option<i64>>) -> Value {
    let mut body = message("reasoning", vec![text_block(text)]);
    body["state"] = json!(if completed.is_some() {
        "completed"
    } else {
        "running"
    });
    if let Some(Some(at)) = completed {
        body["completedAt"] = json!(at);
    }
    body
}

fn pending() -> Value {
    json!({"state": "pending", "selectedOptionId": null, "resolvedBy": null, "resolvedAt": null})
}

fn cancelled(mut body: Value, cause: &str) -> Value {
    body["resolution"] = pending();
    body["resolution"]["state"] = json!("cancelled");
    body["resolution"]["cancelCause"] = json!(cause);
    body
}

fn option(id: &str, label: &str, intent: &str) -> Value {
    json!({"id": id, "label": label, "intent": intent})
}

/// Copies a non-empty string field, bounded.
fn copy(from: &Value, key: &str, to: &mut Map<String, Value>, name: &str) {
    if let Some(s) = from[key].as_str().filter(|s| !s.is_empty()) {
        to.insert(name.into(), json!(text::inline(s, text::PROMPT_TEXT)));
    }
}

fn approval(tool: &str, input: &Value, request: &Value) -> Value {
    let plan = (tool == "ExitPlanMode")
        .then(|| input["plan"].as_str())
        .flatten();
    let title = match request["title"].as_str().filter(|s| !s.is_empty()) {
        Some(title) => title.to_owned(),
        None if plan.is_some() => "Review proposed plan".into(),
        None => format!("Allow {tool}?"),
    };
    let mut body = Map::new();
    body.insert("kind".into(), json!("approval"));
    body.insert(
        "title".into(),
        json!(text::inline(&title, text::PROMPT_TEXT)),
    );
    copy(request, "display_name", &mut body, "displayName");
    if plan.is_none() && !tool.is_empty() {
        body.insert("toolName".into(), json!(tool));
    }
    copy(request, "description", &mut body, "description");
    copy(request, "decision_reason", &mut body, "decisionReason");
    copy(request, "blocked_path", &mut body, "blockedPath");
    if let Some(plan) = plan {
        let text = text::inline(plan, text::PROMPT_TEXT);
        body.insert("subject".into(), json!({"kind": "plan", "text": text}));
    }
    body.insert("declineFeedback".into(), json!(true));
    let detail = plan.map_or_else(
        || text::tool_detail(input),
        |p| text::tool_detail(&json!(p)),
    );
    body.insert(
        "detail".into(),
        if detail.is_empty() {
            Value::Null
        } else {
            json!(detail)
        },
    );
    let options = if plan.is_some() {
        vec![
            option("allow", "Approve plan", "allow_once"),
            option("deny", "Keep planning", "reject_once"),
        ]
    } else {
        vec![
            option("allow", "Allow", "allow_once"),
            option("allowForSession", "Allow for this session", "allow_always"),
            option("deny", "Deny", "reject_once"),
        ]
    };
    body.insert("options".into(), json!(options));
    body.insert("resolution".into(), pending());
    Value::Object(body)
}

fn question(input: &Value) -> Option<Value> {
    let mut questions = Vec::new();
    for (i, q) in input["questions"].as_array()?.iter().take(4).enumerate() {
        let address = format!("q{}", i + 1);
        let header = q["header"].as_str().filter(|s| !s.is_empty());
        let Some(asked) = q["question"].as_str().filter(|s| !s.is_empty()).or(header) else {
            continue;
        };
        let multi = q["multiSelect"] == true;
        let options: Vec<Value> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .enumerate()
            .filter_map(|(n, o)| {
                let label = o["label"].as_str().filter(|s| !s.is_empty())?;
                let mut out = json!({"id": format!("{address}:choice-{}", n + 1),
                    "label": text::inline(label, text::OPTION_TEXT)});
                if let Some(d) = o["description"].as_str().filter(|s| !s.is_empty()) {
                    out["description"] = json!(text::inline(d, text::OPTION_TEXT));
                }
                if let Some(p) = o["preview"].as_str().filter(|s| !multi && !s.is_empty()) {
                    out["preview"] = json!(text::inline(p, text::PREVIEW_TEXT));
                }
                Some(out)
            })
            .collect();
        let mut out = json!({"id": address, "question": text::inline(asked, text::PROMPT_TEXT)});
        if let Some(h) = header {
            out["header"] = json!(text::inline(h, text::PROMPT_TEXT));
        }
        out["multiSelect"] = json!(multi);
        out["options"] = json!(options);
        out["freeTextQuestionId"] = json!(address);
        out["skippable"] = json!(true);
        questions.push(out);
    }
    let first = questions.first()?.clone();
    let single = questions.len() == 1 && first["multiSelect"] == false;
    let mut body = json!({"kind": "question", "question": first["question"],
        "options": if single { first["options"].clone() } else { json!([]) }});
    if single {
        body["freeTextQuestionId"] = first["freeTextQuestionId"].clone();
    }
    body["questions"] = json!(questions);
    body["resolution"] = pending();
    Some(body)
}

/// The chosen options of each question, matched by label; other text is free text.
fn answers(body: &Value, given: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, q) in body["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let fallback = format!("question-{}", i + 1);
        let value = ["question", "header"]
            .iter()
            .find_map(|k| q[*k].as_str().and_then(|name| given.get(name)))
            .or_else(|| given.get(&fallback));
        let Some(value) = value else { continue };
        let picked: Vec<&str> = match value {
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            other => other.as_str().into_iter().collect(),
        };
        let mut ids = Vec::new();
        let mut other = None;
        for label in picked {
            match q["options"]
                .as_array()
                .and_then(|o| o.iter().find(|o| o["label"] == label))
            {
                Some(found) => ids.push(found["id"].clone()),
                None => other = Some(text::inline(label, text::PROMPT_TEXT)),
            }
        }
        let mut answer = json!({"questionId": q["id"], "optionIds": ids});
        if let Some(other) = other {
            answer["other"] = json!(other);
        }
        out.push(answer);
    }
    out
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(list) => list
            .iter()
            .filter_map(|e| e.as_str().or_else(|| e["text"].as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl Translator {
    pub fn new(session: String) -> Self {
        Self {
            session,
            ..Self::default()
        }
    }

    fn turn_place(&self) -> Place {
        Place {
            turn: self.turn.as_ref().map(|t| t.key.clone()),
            agent: None,
        }
    }

    fn place(&self, parent: &Value) -> Place {
        let mut place = self.turn_place();
        if let Some(p) = parent.as_str().filter(|p| !p.is_empty()) {
            let agent = self.tasks.get(p).map_or(p, String::as_str);
            place.agent = Some((agent.into(), p.into()));
        }
        place
    }

    fn turn_key(&self, id: &str) -> String {
        format!(
            "legacy:claude:{}:{}",
            part(&self.session),
            part(&format!("turn-lifecycle:{id}"))
        )
    }

    fn turn_put(&self, turn: &Turn, end: Option<(&str, Option<&str>, i64, Option<u64>)>) -> Put {
        let mut body = json!({"kind": "turn", "turnId": turn.id, "state": "running"});
        if let Some((state, outcome, completed, duration)) = end {
            body["state"] = json!(state);
            if let Some(outcome) = outcome {
                body["outcome"] = json!(outcome);
            }
            body["completedAt"] = json!(completed);
            if let Some(duration) = duration {
                body["durationMs"] = json!(duration);
            }
        }
        body["userItemId"] = json!(turn.user_item);
        body["startedAt"] = json!(turn.started);
        Put {
            id: turn.key.clone(),
            body,
            place: Place::default(),
            at: turn.started,
        }
    }

    fn open_turn(&mut self, id: &str, user_item: Option<String>, now: i64, out: &mut Vec<Put>) {
        if self.turn.is_some() || id.is_empty() {
            return;
        }
        let key = self.turn_key(id);
        let user_item = user_item
            .or_else(|| self.sent.first().map(|(_, m)| orca_key(m)))
            .unwrap_or_else(|| key.clone());
        let turn = Turn {
            key,
            id: id.into(),
            user_item,
            started: now,
        };
        out.push(self.turn_put(&turn, None));
        self.turn = Some(turn);
    }

    /// Root output opens a turn when the echo has not.
    fn ensure_turn(&mut self, parent: &Value, id: &str, now: i64, out: &mut Vec<Put>) {
        if parent.is_null() && (!self.suppressed || !self.sent.is_empty()) {
            self.open_turn(id, None, now, out);
        }
    }

    /// The host's own row for a message the person sent.
    pub fn user(&mut self, message_id: &str, uuid: &str, text: &str, now: i64) -> Put {
        if self.sent.len() < MAX_OPEN {
            self.sent.push((uuid.into(), message_id.into()));
        }
        self.suppressed = false;
        Put {
            id: orca_key(message_id),
            body: message(
                "user",
                (!text.is_empty())
                    .then(|| text_block(text))
                    .into_iter()
                    .collect(),
            ),
            place: Place::default(),
            at: now,
        }
    }

    /// The CLI never got this message.
    pub fn unsent(&mut self, message_id: &str) {
        self.sent.retain(|(_, m)| m != message_id);
    }

    pub fn resolve(&mut self, key: Uuid, decision: &Decision, now: i64) -> Option<Put> {
        let ask = self.asks.remove(&key)?;
        let mut body = ask.body;
        let mut resolution = json!({"state": "resolved", "selectedOptionId": null});
        match decision {
            Decision::Allow => resolution["selectedOptionId"] = json!("allow"),
            Decision::Deny(reason) => {
                resolution["selectedOptionId"] = json!("deny");
                if !reason.is_empty() {
                    resolution["feedback"] = json!(text::inline(reason, text::PROMPT_TEXT));
                }
            }
            Decision::Answers(given) => {
                let list = answers(&body, given);
                let first = list
                    .first()
                    .map(|a| a["optionIds"].get(0).unwrap_or_else(|| &a["other"]).clone());
                resolution["selectedOptionId"] = first.unwrap_or(Value::Null);
                resolution["answers"] = json!(list);
            }
        }
        resolution["resolvedBy"] = json!("orcad");
        resolution["resolvedAt"] = json!(now);
        if matches!(decision, Decision::Answers(_)) {
            resolution["delivered"] = json!(true);
        }
        body["resolution"] = resolution;
        Some(Put {
            id: ask.id,
            body,
            place: ask.place,
            at: ask.at,
        })
    }

    /// Streamed text that changed since the last call.
    pub fn streamed(&mut self, out: &mut Vec<Put>) {
        for block in self.blocks.iter_mut().filter(|b| b.dirty) {
            block.dirty = false;
            out.push(stream_put(block, None));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn delta(
        &mut self,
        thinking: bool,
        message_id: &str,
        index: u64,
        chunk: &str,
        parent: &Value,
        now: i64,
        out: &mut Vec<Put>,
    ) {
        self.ensure_turn(parent, message_id, now, out);
        let found = self
            .blocks
            .iter()
            .position(|b| b.index == index && b.message == message_id && b.parent == *parent);
        let at = match found {
            Some(at) => at,
            None => {
                if self.blocks.len() >= MAX_BLOCKS {
                    return;
                }
                let uuid = format!("block:{message_id}:{index}");
                self.blocks.push(Block {
                    parent: parent.clone(),
                    message: message_id.into(),
                    index,
                    thinking,
                    id: claude_key(&self.session, &uuid),
                    text: String::new(),
                    place: self.place(parent),
                    started: now,
                    dirty: false,
                });
                self.blocks.len() - 1
            }
        };
        let block = &mut self.blocks[at];
        // Whitespace alone gets no row: Claude sends no final frame for it.
        let shown = !block.text.trim().is_empty();
        if block.text.len() + chunk.len() <= MAX_STREAMED {
            block.text.push_str(chunk);
        }
        if shown {
            block.dirty = true;
        } else if !block.text.trim().is_empty() {
            // The first visible text fixes the row's place in the order.
            out.push(stream_put(block, None));
        }
    }

    /// The row a final block replaces.
    fn take_block(&mut self, parent: &Value, message_id: &str, thinking: bool) -> Option<Block> {
        let at = self.blocks.iter().position(|b| {
            b.parent == *parent && b.message == message_id && b.thinking == thinking
        })?;
        Some(self.blocks.remove(at))
    }

    fn end_streams(&mut self, now: i64, out: &mut Vec<Put>) {
        for block in std::mem::take(&mut self.blocks) {
            if !block.text.trim().is_empty() {
                out.push(stream_put(&block, Some(Some(now))));
            }
        }
    }

    fn assistant(&mut self, raw: &Value, now: i64, out: &mut Vec<Put>) {
        let parent = &raw["parent_tool_use_id"];
        let uuid = str_of(&raw["uuid"]);
        let message_id = str_of(&raw["message"]["id"]);
        let content = raw["message"]["content"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let texts: Vec<Value> = content
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str().filter(|t| !t.is_empty()))
            .map(text_block)
            .collect();
        let thinking: Vec<&str> = content
            .iter()
            .filter(|b| b["type"] == "thinking")
            .filter_map(|b| b["thinking"].as_str())
            .collect();
        if !content.is_empty() {
            self.ensure_turn(parent, uuid, now, out);
        }
        let place = self.place(parent);
        if content.iter().any(|b| b["type"] == "thinking") {
            let block = self.take_block(parent, message_id, true);
            let text = if thinking.concat().is_empty() {
                block.as_ref().map(|b| b.text.clone()).unwrap_or_default()
            } else {
                thinking.join("\n")
            };
            if !text.trim().is_empty() {
                out.push(Put {
                    id: block.as_ref().map_or_else(
                        || orca_key(&format!("claude-thinking:{}:{uuid}", self.session)),
                        |b| b.id.clone(),
                    ),
                    body: reasoning(&text, Some(block.as_ref().map(|_| now))),
                    place: place.clone(),
                    at: block.map_or(now, |b| b.started),
                });
            }
        }
        if !texts.is_empty() {
            let block = self.take_block(parent, message_id, false);
            let id = block
                .as_ref()
                .map_or_else(|| claude_key(&self.session, uuid), |b| b.id.clone());
            let body = if raw["error"] == "authentication_failed" {
                self.failure_shown = true;
                let said = texts
                    .iter()
                    .map(|b| str_of(&b["text"]))
                    .collect::<Vec<_>>()
                    .join("\n");
                let said = text::inline(&said, text::PROMPT_TEXT);
                json!({"kind": "status", "tone": "error",
                    "text": format!("Claude isn't signed in. Run `claude auth login`, or choose an account in Claude Accounts settings. {said}"),
                    "failure": {"kind": "notSignedIn", "detail": {"text": said, "audience": "person"}}})
            } else {
                message("assistant", texts)
            };
            out.push(Put {
                id,
                body,
                place: place.clone(),
                at: block.map_or(now, |b| b.started),
            });
        }
        for block in content.iter().filter(|b| b["type"] == "tool_use") {
            let (id, name) = (str_of(&block["id"]), str_of(&block["name"]));
            if id.is_empty() || name.is_empty() {
                continue;
            }
            let open = Open {
                id: orca_key(&format!("claude-tool:{}:{id}", self.session)),
                body: json!({"kind": "tool-call", "name": name, "input": block["input"],
                    "callId": id, "state": "running"}),
                place: place.clone(),
                at: now,
            };
            out.push(open.put());
            if self.tools.len() < MAX_OPEN {
                self.tools.insert(id.into(), open);
            }
        }
    }

    fn user_frame(&mut self, raw: &Value, now: i64, out: &mut Vec<Put>) {
        let parent = &raw["parent_tool_use_id"];
        let content = raw["message"]["content"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let mut results = false;
        for block in content.iter().filter(|b| b["type"] == "tool_result") {
            results = true;
            let id = str_of(&block["tool_use_id"]);
            if id.is_empty() {
                continue;
            }
            // A call from before a restart is not remembered: the writer keeps its saved name.
            let mut open = self.tools.remove(id).unwrap_or_else(|| Open {
                id: orca_key(&format!("claude-tool:{}:{id}", self.session)),
                body: json!({"kind": "tool-call", "name": "tool", "input": null, "callId": id}),
                place: self.place(parent),
                at: now,
            });
            open.body["state"] = json!(if block["is_error"] == true {
                "failed"
            } else {
                "completed"
            });
            open.body["output"] = text::tool_output(&result_text(&block["content"]));
            out.push(open.put());
        }
        let uuid = str_of(&raw["uuid"]);
        let echoed = self.sent.iter().position(|(sent, _)| sent == uuid);
        if let Some(at) = echoed.filter(|_| !results && parent.is_null()) {
            self.sent.remove(at);
            self.suppressed = false;
            let item = claude_key(&self.session, uuid);
            self.open_turn(uuid, Some(item), now, out);
        }
    }

    fn result(&mut self, raw: &Value, now: i64, out: &mut Vec<Put>) {
        if !raw["parent_tool_use_id"].is_null() {
            return;
        }
        self.end_streams(now, out);
        let aborted = matches!(
            raw["terminal_reason"].as_str(),
            Some("aborted_streaming" | "aborted_tools")
        );
        let failed = !aborted && raw["is_error"] == true;
        let (state, outcome) = match (aborted, failed) {
            (true, _) => ("interrupted", "cancellation"),
            (_, true) => ("completed", "failure"),
            _ => ("completed", "success"),
        };
        let place = self.turn_place();
        if let Some(turn) = self.turn.take() {
            let duration = raw["duration_ms"].as_u64();
            out.push(self.turn_put(&turn, Some((state, Some(outcome), now, duration))));
        }
        if failed && !self.failure_shown {
            let errors: Vec<&str> = raw["errors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let said = if errors.is_empty() {
                str_of(&raw["result"]).to_owned()
            } else {
                errors.join("\n")
            };
            let kind = format!("message:result:{}", str_of(&raw["subtype"]));
            let shown = if said.trim().is_empty() {
                "Claude reported an error".to_owned()
            } else {
                text::inline(&said, text::PROMPT_TEXT)
            };
            out.push(Put {
                id: orca_key(&format!("provider-frame:claude:orcad:{}", Uuid::new_v4())),
                body: json!({"kind": "status", "text": shown, "tone": "error",
                    "providerFrame": {"provider": "claude", "kind": kind,
                        "payload": text::payload(&raw.to_string(), text::FRAME_PAYLOAD)}}),
                place,
                at: now,
            });
        }
        self.failure_shown = false;
        self.suppressed = failed;
    }

    fn system(&mut self, raw: &Value, now: i64, out: &mut Vec<Put>) {
        match raw["subtype"].as_str() {
            Some("task_started") if raw["task_type"] == "local_agent" => {
                let (tool, task) = (str_of(&raw["tool_use_id"]), str_of(&raw["task_id"]));
                if !tool.is_empty() && !task.is_empty() && self.tasks.len() < MAX_OPEN {
                    self.tasks.insert(tool.into(), task.into());
                }
            }
            Some("compact_boundary") if raw["parent_tool_use_id"].is_null() => {
                let tokens = |k: &str| raw["compact_metadata"][k].as_u64().filter(|n| *n > 0);
                let mut body = json!({"kind": "status", "text": "Context compacted",
                    "presentation": "compaction"});
                for (key, name) in [
                    ("pre_tokens", "tokensBefore"),
                    ("post_tokens", "tokensAfter"),
                ] {
                    if let Some(n) = tokens(key) {
                        body["compaction"][name] = json!(n);
                    }
                }
                out.push(Put {
                    id: claude_key(&self.session, str_of(&raw["uuid"])),
                    body,
                    place: self.turn_place(),
                    at: now,
                });
            }
            _ => {}
        }
    }

    /// The CLI ended: nothing stays running.
    fn ended(&mut self, now: i64, out: &mut Vec<Put>) {
        self.end_streams(now, out);
        for (_, mut tool) in self.tools.drain() {
            tool.body["state"] = json!("failed");
            tool.body["endedAs"] = json!("interrupted");
            out.push(tool.put());
        }
        for (_, mut ask) in self.asks.drain() {
            ask.body = cancelled(ask.body, "agentEnded");
            out.push(ask.put());
        }
        if let Some(turn) = self.turn.take() {
            out.push(self.turn_put(&turn, Some(("interrupted", None, now, None))));
        }
        self.sent.clear();
    }

    /// `raw` is present on the first event of a frame, and that frame is read whole.
    pub fn apply(&mut self, event: &ChatEvent, raw: Option<&Value>, now: i64, out: &mut Vec<Put>) {
        match (event, raw) {
            (
                ChatEvent::Ask {
                    ask_key,
                    tool,
                    input,
                    agent_id,
                    ..
                },
                raw,
            ) => {
                let tool = str_of(tool);
                let request = raw.map_or(&Value::Null, |r| &r["request"]);
                let body = if tool == "AskUserQuestion" {
                    question(input)
                } else {
                    Some(approval(tool, input, request))
                };
                let Some(body) = body else { return };
                let mut place = self.turn_place();
                if let Some(agent) = agent_id.as_str().filter(|a| !a.is_empty()) {
                    place.agent = Some((agent.into(), agent.into()));
                }
                let id = orca_key(&format!("claude-prompt:{}:{ask_key}", self.session));
                let open = Open {
                    id,
                    body,
                    place,
                    at: now,
                };
                out.push(open.put());
                self.asks.insert(*ask_key, open);
            }
            (ChatEvent::NotAnswered { ask_key }, _) => {
                if let Some(mut ask) = self.asks.remove(ask_key) {
                    ask.body = cancelled(ask.body, "aborted");
                    out.push(ask.put());
                }
            }
            (ChatEvent::Ended { .. }, _) => self.ended(now, out),
            (
                ChatEvent::TextDelta {
                    message_id,
                    index,
                    text,
                    parent,
                },
                _,
            ) => self.delta(false, message_id, *index, text, parent, now, out),
            (
                ChatEvent::ThinkingDelta {
                    message_id,
                    index,
                    text,
                    parent,
                },
                _,
            ) => self.delta(true, message_id, *index, text, parent, now, out),
            (_, Some(raw)) => match raw["type"].as_str() {
                Some("assistant") => self.assistant(raw, now, out),
                Some("user") => self.user_frame(raw, now, out),
                Some("result") => self.result(raw, now, out),
                Some("system") => self.system(raw, now, out),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Open {
    fn put(&self) -> Put {
        Put {
            id: self.id.clone(),
            body: self.body.clone(),
            place: self.place.clone(),
            at: self.at,
        }
    }
}

/// `ended`: the block is over, with the end time when one was seen.
fn stream_put(block: &Block, ended: Option<Option<i64>>) -> Put {
    Put {
        id: block.id.clone(),
        body: if block.thinking {
            reasoning(&block.text, ended)
        } else {
            message("assistant", vec![text_block(&block.text)])
        },
        place: block.place.clone(),
        at: block.started,
    }
}
