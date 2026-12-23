//! Claude and Codex lifecycle events reduced to one terminal's status.
//!
//! Mirrors the parts of `src/shared/agent-hook-listener/providers/{claude,codex}` that the status
//! record needs. Transcript reads, background shells and crons are not ported.

use serde_json::Value;

use super::preview::{is_question_tool, text, tool_input};
use crate::status::contracts::{
    AGENT_STATUS_ASSISTANT_MESSAGE_MAX_LENGTH, AGENT_STATUS_TOOL_INPUT_MAX_LENGTH,
    AGENT_STATUS_TOOL_NAME_MAX_LENGTH, AgentMainAgentStatus, AgentStatusState, AgentTurnOutcome,
    ParsedAgentStatusPayload, normalize_multiline_field, normalize_single_line_field,
};

const ID_MAX: usize = 256;
const MAX_CHILDREN: usize = 32;
const MAX_TURNS: usize = 16;
const MAX_RETIRED_SESSIONS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
}

impl Provider {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

/// One admitted hook post. The payload is untrusted and carries no terminal identity.
#[derive(Debug, Clone)]
pub struct HookEvent {
    pub provider: Provider,
    pub payload: Value,
}

#[derive(Debug, PartialEq)]
pub enum HookResult {
    Ignored,
    Status(Box<ParsedAgentStatusPayload>),
    /// The agent process ended its session; the row goes.
    Ended,
}

#[derive(Debug, Clone, Copy)]
struct Turn {
    state: AgentStatusState,
    outcome: Option<AgentTurnOutcome>,
    started_at_ms: i64,
}

#[derive(Debug)]
struct Wait {
    agent: Option<String>,
    tool_use: Option<String>,
    question: bool,
    before: Option<Turn>,
}

#[derive(Debug)]
struct Child {
    id: String,
    waiting: bool,
}

/// Per-terminal hook memory.
#[derive(Debug, Default)]
pub struct HookPane {
    provider: Option<Provider>,
    ended: bool,
    session: Option<String>,
    retired: Vec<String>,
    turns: Vec<String>,
    lead: Option<Turn>,
    wait: Option<Wait>,
    children: Vec<Child>,
    tool_name: Option<String>,
    tool_input: Option<String>,
    message: Option<String>,
}

fn id(payload: &Value, key: &str) -> Option<String> {
    let value = text(payload, key)?.trim();
    (value.len() <= ID_MAX).then(|| value.to_owned())
}

impl HookPane {
    /// Whether any hook has been admitted for this terminal.
    #[must_use]
    pub const fn seen(&self) -> bool {
        self.provider.is_some()
    }

    /// The agent left the terminal: only a new session or prompt may report again.
    pub fn end(&mut self) {
        if self.seen() {
            self.ended = true;
            self.reset_turn_state();
        }
    }

    fn reset_turn_state(&mut self) {
        self.lead = None;
        self.wait = None;
        self.children.clear();
        self.tool_name = None;
        self.tool_input = None;
        self.message = None;
    }

    fn adopt_session(&mut self, session: String) {
        self.retired.retain(|s| *s != session);
        if let Some(old) = self.session.replace(session) {
            if self.retired.len() >= MAX_RETIRED_SESSIONS {
                self.retired.remove(0);
            }
            self.retired.push(old);
        }
        self.turns.clear();
        self.reset_turn_state();
    }

    pub fn apply(&mut self, event: &HookEvent, now_ms: i64) -> HookResult {
        let p = &event.payload;
        let Some(name) = text(p, "hook_event_name").or_else(|| text(p, "hookEventName")) else {
            return HookResult::Ignored;
        };
        let claude = event.provider == Provider::Claude;
        let agent = id(p, "agent_id");
        let session = id(p, "session_id");
        // OpenCode runs Claude's hooks for its own turns; Claude session ids never start this way.
        if claude && session.as_deref().is_some_and(|s| s.starts_with("ses_")) {
            return HookResult::Ignored;
        }
        if !known(name) {
            return HookResult::Ignored;
        }
        if self.provider.is_some_and(|known| known != event.provider) {
            *self = Self::default();
        }
        if self.ended && !matches!(name, "SessionStart" | "UserPromptSubmit") {
            return HookResult::Ignored;
        }
        let child_lifecycle = matches!(name, "SubagentStart" | "SubagentStop" | "TeammateIdle")
            || (name == "StopFailure" && agent.is_some());
        if name == "SessionStart" {
            return self.session_start(event, agent.is_some(), session, now_ms);
        }
        if name == "SessionEnd" {
            let exits = matches!(
                text(p, "reason"),
                Some("prompt_input_exit" | "logout" | "other" | "bypass_permissions_disabled")
            );
            let current = self.session.is_none() || session.is_none() || self.session == session;
            if !exits || agent.is_some() || !current {
                return HookResult::Ignored;
            }
            self.provider = Some(event.provider);
            self.end();
            return HookResult::Ended;
        }
        if agent.is_none()
            && !child_lifecycle
            && let Some(sid) = session
        {
            if self.retired.contains(&sid) {
                return HookResult::Ignored;
            }
            if self.session.as_ref() != Some(&sid) {
                self.adopt_session(sid);
            }
        }
        self.provider = Some(event.provider);
        if child_lifecycle {
            return self.child_lifecycle(name, agent, p, event.provider, now_ms);
        }
        if let Some(agent) = agent {
            return self.child_activity(name, agent, p, event.provider, now_ms);
        }
        self.lead_event(name, p, event.provider, now_ms)
    }

    fn session_start(
        &mut self,
        event: &HookEvent,
        child: bool,
        session: Option<String>,
        now_ms: i64,
    ) -> HookResult {
        let source = text(&event.payload, "source");
        let idle = matches!(source, Some("startup" | "resume" | "clear" | "fork"));
        let busy = self.lead.is_some_and(|l| l.state != AgentStatusState::Done);
        // Compaction and child starts restate running work, never settle it.
        let restates =
            source == Some("compact") || (!idle && (busy || event.provider == Provider::Claude));
        let is_child = child
            || session
                .as_ref()
                .is_some_and(|s| self.children.iter().any(|c| c.id == *s));
        if restates || is_child {
            return HookResult::Ignored;
        }
        self.provider = Some(event.provider);
        self.ended = false;
        match session {
            Some(sid) => {
                self.adopt_session(sid);
                self.turns.clear();
                self.reset_turn_state();
            }
            None => self.reset_turn_state(),
        }
        self.set_lead(AgentStatusState::Done, None, now_ms);
        self.status(event.provider, true)
    }

    /// Orders a main-agent event by Claude's `prompt_id` or Codex's `turn_id`; `false` drops it.
    fn order_turn(&mut self, name: &str, p: &Value, provider: Provider) -> bool {
        let key = match provider {
            Provider::Claude => "prompt_id",
            Provider::Codex => "turn_id",
        };
        let Some(turn) = id(p, key) else {
            return true;
        };
        if self.turns.contains(&turn) {
            // A late prompt never reopens its turn, and an older turn's end says nothing now.
            let stale_end =
                matches!(name, "Stop" | "StopFailure") && self.turns.last() != Some(&turn);
            return name != "UserPromptSubmit" && !stale_end;
        }
        if self.turns.len() >= MAX_TURNS {
            self.turns.remove(0);
        }
        self.turns.push(turn);
        self.wait = None;
        self.tool_name = None;
        self.tool_input = None;
        self.message = None;
        if let Some(lead) = &mut self.lead {
            lead.outcome = None;
        }
        true
    }

    fn set_lead(
        &mut self,
        state: AgentStatusState,
        outcome: Option<AgentTurnOutcome>,
        now_ms: i64,
    ) {
        let started_at_ms = self
            .lead
            .filter(|l| l.state == state)
            .map_or(now_ms, |l| l.started_at_ms);
        let outcome = (state == AgentStatusState::Done)
            .then_some(outcome)
            .flatten();
        self.lead = Some(Turn {
            state,
            outcome,
            started_at_ms,
        });
    }

    fn snapshot_tool(&mut self, p: &Value) {
        let name = text(p, "tool_name").or_else(|| text(p, "name"));
        let input = ["tool_input", "input", "arguments"]
            .iter()
            .find_map(|k| p.get(k));
        let preview = tool_input(name, input)
            .map(|v| normalize_single_line_field(&v, AGENT_STATUS_TOOL_INPUT_MAX_LENGTH));
        if let Some(name) = name {
            let name = normalize_single_line_field(name, AGENT_STATUS_TOOL_NAME_MAX_LENGTH);
            if preview.is_some() || self.tool_name.as_ref() != Some(&name) || input.is_some() {
                self.tool_input = preview;
            }
            self.tool_name = Some(name);
        }
    }

    fn set_message(&mut self, value: Option<&str>) {
        let value = value
            .map(|v| normalize_multiline_field(v, AGENT_STATUS_ASSISTANT_MESSAGE_MAX_LENGTH))
            .filter(|v| !v.is_empty());
        if value.is_some() {
            self.message = value;
        }
    }

    /// An answered or abandoned wait gives back the state it displaced.
    fn restore_wait(&mut self, now_ms: i64) {
        if let Some(wait) = self.wait.take() {
            match wait.before {
                Some(turn) => self.lead = Some(turn),
                None => self.set_lead(AgentStatusState::Working, None, now_ms),
            }
        }
    }

    /// A tool finishing beside an open question or prompt must not dismiss it.
    fn is_sibling_completion(&self, name: &str, tool_use: Option<&String>) -> bool {
        matches!(name, "PostToolUse" | "PostToolUseFailure")
            && self.wait.as_ref().is_some_and(|w| {
                (w.question || w.agent.is_some())
                    && w.tool_use.is_some()
                    && tool_use.is_some()
                    && w.tool_use.as_ref() != tool_use
            })
    }

    fn lead_event(&mut self, name: &str, p: &Value, provider: Provider, now_ms: i64) -> HookResult {
        use AgentStatusState::{Done, Waiting, Working};
        let claude = provider == Provider::Claude;
        let tool_use = id(p, "tool_use_id");
        let tool = text(p, "tool_name").or_else(|| text(p, "name"));
        let plugin = claude
            && tool_use
                .as_ref()
                .is_some_and(|t| t.starts_with("toolu_plugin_"));
        let question = matches!(name, "PreToolUse" | "PermissionRequest") && is_question_tool(tool);
        // Plugins call tools after Stop; only their own prompts change the row.
        if plugin && !question && name != "PermissionRequest" && self.wait.is_none() {
            return HookResult::Ignored;
        }
        if !self.order_turn(name, p, provider) {
            return HookResult::Ignored;
        }
        if name == "UserPromptSubmit" {
            let prompt = text(p, "prompt").unwrap_or_default().trim_start();
            // The post-compaction continuation has no Stop and would stay working forever.
            if prompt
                .get(..64)
                .unwrap_or(prompt)
                .to_ascii_lowercase()
                .starts_with("this session is being continued from a previous conversation")
            {
                return HookResult::Ignored;
            }
            self.ended = false;
            self.wait = None;
            self.tool_name = None;
            self.tool_input = None;
            self.message = None;
            self.set_lead(Working, None, now_ms);
            return self.status(provider, false);
        }
        match name {
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest"
            | "Elicitation" => {
                if self.is_sibling_completion(name, tool_use.as_ref()) {
                    return HookResult::Ignored;
                }
                let waiting = question && name == "PreToolUse"
                    || matches!(name, "PermissionRequest" | "Elicitation");
                if waiting {
                    let previous = self.wait.take();
                    let before = previous.as_ref().and_then(|w| w.before).or(self.lead);
                    self.wait = Some(Wait {
                        agent: None,
                        tool_use: tool_use.or_else(|| previous.and_then(|w| w.tool_use)),
                        question,
                        before: (name == "Elicitation" || plugin).then(|| {
                            before.unwrap_or(Turn {
                                state: Done,
                                outcome: None,
                                started_at_ms: now_ms,
                            })
                        }),
                    });
                    self.snapshot_tool(p);
                    self.set_lead(Waiting, None, now_ms);
                } else if plugin {
                    self.restore_wait(now_ms);
                } else {
                    self.wait = None;
                    self.snapshot_tool(p);
                    if name == "PostToolUseFailure" {
                        self.tool_name = None;
                        self.tool_input = None;
                        self.set_message(text(p, "error"));
                    }
                    self.set_lead(Working, None, now_ms);
                }
            }
            "ElicitationResult" => {
                if self.wait.as_ref().is_none_or(|w| w.agent.is_some()) {
                    return HookResult::Ignored;
                }
                self.restore_wait(now_ms);
            }
            "PostToolBatch" => {
                let waited = self.wait.as_ref().filter(|w| w.agent.is_none());
                let settled = waited
                    .and_then(|w| w.tool_use.as_deref())
                    .is_some_and(|wanted| {
                        p.get("tool_calls")
                            .and_then(Value::as_array)
                            .is_some_and(|calls| {
                                calls.iter().any(|c| text(c, "tool_use_id") == Some(wanted))
                            })
                    });
                if !settled {
                    return HookResult::Ignored;
                }
                self.restore_wait(now_ms);
            }
            "PostCompact" => {
                if !claude || text(p, "trigger") != Some("manual") || self.lead.is_none() {
                    return HookResult::Ignored;
                }
                self.wait = None;
                self.set_lead(Done, None, now_ms);
                return self.status(provider, true);
            }
            "Stop" | "StopFailure" | "Interrupt" => {
                let cancelled = name == "Interrupt"
                    || p.get("is_interrupt").and_then(Value::as_bool) == Some(true);
                let outcome = if cancelled {
                    Some(AgentTurnOutcome::Cancellation)
                } else if name == "StopFailure" {
                    Some(AgentTurnOutcome::Failure)
                } else {
                    // A repeated Stop restates the ended turn's verdict.
                    self.lead
                        .filter(|l| l.state == Done)
                        .and_then(|l| l.outcome)
                };
                // Codex reports no child stops it lost; Claude says when none are left.
                let none_running = p
                    .get("background_tasks")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
                if !claude || none_running {
                    self.children.clear();
                }
                self.wait = None;
                self.set_message(
                    text(p, "last_assistant_message")
                        .or_else(|| text(p, "error_details"))
                        .or_else(|| text(p, "error")),
                );
                self.set_lead(Done, outcome, now_ms);
            }
            _ => return HookResult::Ignored,
        }
        self.status(provider, false)
    }

    fn upsert_child(&mut self, agent: &str, waiting: bool) {
        if let Some(child) = self.children.iter_mut().find(|c| c.id == agent) {
            child.waiting = waiting;
        } else if self.children.len() < MAX_CHILDREN {
            self.children.push(Child {
                id: agent.to_owned(),
                waiting,
            });
        }
    }

    /// Child starts and ends move the roster only; they never end the main turn.
    fn child_lifecycle(
        &mut self,
        name: &str,
        agent: Option<String>,
        p: &Value,
        provider: Provider,
        now_ms: i64,
    ) -> HookResult {
        if name == "TeammateIdle" {
            let Some(mate) = id(p, "teammate_name") else {
                return HookResult::Ignored;
            };
            let prefix = format!("{mate}@");
            self.children
                .retain(|c| c.id != mate && !c.id.starts_with(&prefix));
        } else {
            let Some(agent) = agent else {
                return HookResult::Ignored;
            };
            if name == "SubagentStart" {
                self.upsert_child(&agent, false);
            } else {
                self.children.retain(|c| c.id != agent);
                if self
                    .wait
                    .as_ref()
                    .is_some_and(|w| w.agent.as_deref() == Some(agent.as_str()))
                {
                    self.restore_wait(now_ms);
                }
            }
        }
        self.status(provider, false)
    }

    /// A child's tool events. Only its own wait touches the main agent's row.
    fn child_activity(
        &mut self,
        name: &str,
        agent: String,
        p: &Value,
        provider: Provider,
        now_ms: i64,
    ) -> HookResult {
        if !matches!(
            name,
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest"
        ) {
            return HookResult::Ignored;
        }
        let tool = text(p, "tool_name").or_else(|| text(p, "name"));
        let waiting =
            name == "PermissionRequest" || (name == "PreToolUse" && is_question_tool(tool));
        // Claude's `type: agent` hook runs never send SubagentStop.
        if !agent.starts_with("hook-agent-") {
            self.upsert_child(&agent, waiting && provider == Provider::Codex);
        }
        if provider == Provider::Claude {
            let tool_use = id(p, "tool_use_id");
            if waiting {
                let before = match self.wait.take() {
                    Some(previous) => previous.before,
                    None => self.lead,
                };
                self.wait = Some(Wait {
                    agent: Some(agent),
                    tool_use,
                    question: is_question_tool(tool),
                    before,
                });
                self.snapshot_tool(p);
                self.set_lead(AgentStatusState::Waiting, None, now_ms);
            } else if self
                .wait
                .as_ref()
                .is_some_and(|w| w.agent.as_deref() == Some(agent.as_str()))
            {
                if self.is_sibling_completion(name, tool_use.as_ref()) {
                    return HookResult::Ignored;
                }
                self.restore_wait(now_ms);
            }
        }
        self.status(provider, false)
    }

    fn status(&self, provider: Provider, boundary: bool) -> HookResult {
        use AgentStatusState::{Done, Waiting, Working};
        // A child event before any main-agent event means the main turn is running.
        let lead = self.lead.map_or(Working, |l| l.state);
        let state = if lead == Waiting || self.children.iter().any(|c| c.waiting) {
            Waiting
        } else if lead == Done && self.children.is_empty() {
            Done
        } else {
            Working
        };
        let mut out = ParsedAgentStatusPayload::with_state(state);
        out.agent_type = Some(provider.name().to_owned());
        out.tool_name.clone_from(&self.tool_name);
        out.tool_input.clone_from(&self.tool_input);
        out.last_assistant_message.clone_from(&self.message);
        out.main_agent = self.lead.map(|l| AgentMainAgentStatus {
            state: l.state,
            outcome: l.outcome,
            stopping: None,
            state_started_at_ms: l.started_at_ms,
        });
        if state == Done {
            out.interrupted = (self.lead.and_then(|l| l.outcome)
                == Some(AgentTurnOutcome::Cancellation))
            .then_some(true);
            out.session_boundary = boundary.then_some(true);
        }
        HookResult::Status(Box::new(out))
    }
}

fn known(name: &str) -> bool {
    matches!(
        name,
        "SessionStart"
            | "SessionEnd"
            | "UserPromptSubmit"
            | "PreToolUse"
            | "PostToolUse"
            | "PostToolUseFailure"
            | "PostToolBatch"
            | "PermissionRequest"
            | "Elicitation"
            | "ElicitationResult"
            | "PostCompact"
            | "Stop"
            | "StopFailure"
            | "Interrupt"
            | "SubagentStart"
            | "SubagentStop"
            | "TeammateIdle"
    )
}
