//! Claude stream-json frames as typed chat events. Never log them.
use super::{Event, MAX_LINE};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatEvent {
    Init {
        session_id: Value,
        model: Value,
        permission_mode: Value,
        version: Value,
    },
    User {
        uuid: Value,
        content: Value,
        parent: Value,
    },
    TextDelta {
        message_id: String,
        index: u64,
        text: String,
        parent: Value,
    },
    ThinkingDelta {
        message_id: String,
        index: u64,
        text: String,
        parent: Value,
    },
    /// Final block. `differs`: the streamed deltas do not add up to it; this text wins.
    Text {
        message_id: String,
        text: String,
        parent: Value,
        differs: bool,
    },
    Thinking {
        message_id: String,
        text: String,
        parent: Value,
        differs: bool,
    },
    ToolUse {
        message_id: String,
        id: Value,
        name: Value,
        input: Value,
        parent: Value,
    },
    ToolResult {
        tool_use_id: Value,
        is_error: bool,
        content: Value,
        parent: Value,
    },
    Compaction {
        state: &'static str,
        trigger: Value,
        pre_tokens: Value,
    },
    TurnEnd {
        reason: Value,
        stop_reason: Value,
        is_error: bool,
        usage: Value,
        model_usage: Value,
        cost_usd: Value,
        duration_ms: Value,
        num_turns: Value,
    },
    RateLimit {
        info: Value,
    },
    Error {
        kind: Value,
        status: Value,
    },
    Ask {
        ask_key: Uuid,
        tool: Value,
        tool_use_id: Value,
        input: Value,
        agent_id: Value,
    },
    Answered {
        ask_key: Uuid,
    },
    NotAnswered {
        ask_key: Uuid,
    },
    Oversized,
    Ended {
        error: Option<String>,
    },
    /// A frame with no typed form. Its `raw` field carries it.
    Frame,
}

struct Block {
    parent: Value,
    message_id: String,
    index: u64,
    thinking: bool,
    text: String,
}

/// Bounds the memory that unfinished streamed blocks can hold.
const MAX_BLOCKS: usize = 64;

#[derive(Default)]
pub struct Translator {
    /// Message id being streamed, per parent tool use.
    streaming: Vec<(Value, String)>,
    blocks: Vec<Block>,
}

/// An event and, on the first event of a frame, the whole frame for the stored journal.
pub type Translated = (ChatEvent, Option<Value>);

impl Translator {
    pub fn translate(&mut self, event: Event) -> Vec<Translated> {
        let one = |e| vec![(e, None)];
        match event {
            Event::Frame(frame) => self.frame(frame),
            Event::Request { key, mut request } => {
                let body = &mut request["request"];
                let ask = ChatEvent::Ask {
                    ask_key: key,
                    tool: body["tool_name"].take(),
                    tool_use_id: body["tool_use_id"].take(),
                    input: body["input"].take(),
                    agent_id: body["agent_id"].take(),
                };
                vec![(ask, Some(request))]
            }
            Event::Answered(ask_key) => one(ChatEvent::Answered { ask_key }),
            Event::NotAnswered(ask_key) => one(ChatEvent::NotAnswered { ask_key }),
            Event::Oversized => one(ChatEvent::Oversized),
            Event::Ended(result) => one(ChatEvent::Ended {
                error: result.err().map(|e| e.to_string()),
            }),
        }
    }

    fn frame(&mut self, v: Value) -> Vec<Translated> {
        let parent = v["parent_tool_use_id"].clone();
        let mut out = Vec::new();
        match v["type"].as_str().unwrap_or_default() {
            // The initialize reply names the account. It never enters the event stream.
            "control_response" => return Vec::new(),
            "stream_event" => return self.delta(&v["event"], parent),
            "assistant" => {
                if !v["error"].is_null() {
                    out.push(ChatEvent::Error {
                        kind: v["error"].clone(),
                        status: Value::Null,
                    });
                }
                let id = text(&v["message"]["id"]);
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("text") => {
                            let text = text(&block["text"]);
                            out.push(ChatEvent::Text {
                                differs: self.settle(&parent, &id, false, &text),
                                message_id: id.clone(),
                                text,
                                parent: parent.clone(),
                            });
                        }
                        Some("thinking") => {
                            let text = text(&block["thinking"]);
                            out.push(ChatEvent::Thinking {
                                differs: self.settle(&parent, &id, true, &text),
                                message_id: id.clone(),
                                text,
                                parent: parent.clone(),
                            });
                        }
                        Some("tool_use") => out.push(ChatEvent::ToolUse {
                            message_id: id.clone(),
                            id: block["id"].clone(),
                            name: block["name"].clone(),
                            input: block["input"].clone(),
                            parent: parent.clone(),
                        }),
                        _ => {}
                    }
                }
            }
            "user" => {
                let content = &v["message"]["content"];
                for block in content.as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        out.push(ChatEvent::ToolResult {
                            tool_use_id: block["tool_use_id"].clone(),
                            is_error: block["is_error"] == true,
                            content: block["content"].clone(),
                            parent: parent.clone(),
                        });
                    }
                }
                if out.is_empty() {
                    out.push(ChatEvent::User {
                        uuid: v["uuid"].clone(),
                        content: content.clone(),
                        parent,
                    });
                }
            }
            "result" => {
                if parent.is_null() {
                    self.streaming.clear();
                    self.blocks.clear();
                }
                out.push(ChatEvent::TurnEnd {
                    reason: v["subtype"].clone(),
                    stop_reason: v["stop_reason"].clone(),
                    is_error: v["is_error"] == true,
                    usage: v["usage"].clone(),
                    model_usage: v["modelUsage"].clone(),
                    cost_usd: v["total_cost_usd"].clone(),
                    duration_ms: v["duration_ms"].clone(),
                    num_turns: v["num_turns"].clone(),
                });
            }
            "rate_limit_event" => out.push(ChatEvent::RateLimit {
                info: v["rate_limit_info"].clone(),
            }),
            "system" => match v["subtype"].as_str().unwrap_or_default() {
                "init" => out.push(ChatEvent::Init {
                    session_id: v["session_id"].clone(),
                    model: v["model"].clone(),
                    permission_mode: v["permissionMode"].clone(),
                    version: v["claude_code_version"].clone(),
                }),
                "status" if v["status"] == "compacting" => out.push(compaction("started", &v)),
                "status" if v["compact_result"] == "failed" => out.push(compaction("failed", &v)),
                "compact_boundary" => out.push(compaction("finished", &v["compact_metadata"])),
                "api_retry" => out.push(ChatEvent::Error {
                    kind: "apiRetry".into(),
                    status: v["error_status"].clone(),
                }),
                _ => {}
            },
            _ => {}
        }
        if out.is_empty() {
            out.push(ChatEvent::Frame);
        }
        let mut raw = Some(v);
        out.into_iter().map(|e| (e, raw.take())).collect()
    }

    fn delta(&mut self, event: &Value, parent: Value) -> Vec<Translated> {
        if event["type"] == "message_start" {
            self.streaming.retain(|(p, _)| *p != parent);
            if self.streaming.len() < MAX_BLOCKS {
                self.streaming.push((parent, text(&event["message"]["id"])));
            }
            return Vec::new();
        }
        let delta = &event["delta"];
        let (thinking, chunk) = match delta["type"].as_str() {
            Some("text_delta") => (false, text(&delta["text"])),
            Some("thinking_delta") => (true, text(&delta["thinking"])),
            _ => return Vec::new(),
        };
        let Some(message_id) = self
            .streaming
            .iter()
            .find(|(p, _)| *p == parent)
            .map(|(_, id)| id.clone())
        else {
            return Vec::new();
        };
        let index = event["index"].as_u64().unwrap_or_default();
        let open = self
            .blocks
            .iter()
            .position(|b| b.parent == parent && b.message_id == message_id && b.index == index);
        let open = open.or_else(|| {
            (self.blocks.len() < MAX_BLOCKS).then(|| {
                self.blocks.push(Block {
                    parent: parent.clone(),
                    message_id: message_id.clone(),
                    index,
                    thinking,
                    text: String::new(),
                });
                self.blocks.len() - 1
            })
        });
        if let Some(block) = open.map(|i| &mut self.blocks[i]) {
            // Past the cap the sum is short, so the final block reports a difference.
            if block.text.len() + chunk.len() <= MAX_LINE {
                block.text.push_str(&chunk);
            }
        }
        let event = if thinking {
            ChatEvent::ThinkingDelta {
                message_id,
                index,
                text: chunk,
                parent,
            }
        } else {
            ChatEvent::TextDelta {
                message_id,
                index,
                text: chunk,
                parent,
            }
        };
        vec![(event, None)]
    }

    /// Whether the oldest open block of this kind disagrees with the final text.
    fn settle(&mut self, parent: &Value, id: &str, thinking: bool, text: &str) -> bool {
        let Some(at) = self
            .blocks
            .iter()
            .position(|b| b.parent == *parent && b.message_id == id && b.thinking == thinking)
        else {
            return false;
        };
        self.blocks.remove(at).text != text
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn compaction(state: &'static str, v: &Value) -> ChatEvent {
    ChatEvent::Compaction {
        state,
        trigger: v["trigger"].clone(),
        pre_tokens: v["pre_tokens"].clone(),
    }
}
