//! Desktop notifications: the rules that decide whether to alert, the text, and OS delivery.
//! Labels, prompts and replies are untrusted agent output.

use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
#[path = "notifications/linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "notifications/macos.rs"]
mod os;
#[cfg(windows)]
#[path = "notifications/windows.rs"]
mod os;

pub use os::Notifier;

const COOLDOWN: Duration = Duration::from_secs(5);
const MAX_RECENT_KEYS: usize = 50;
const MAX_AGENT_LABEL: usize = 40;
const MAX_CONTEXT: usize = 80;
const MAX_BODY: usize = 180;
const SEPARATOR: char = '\u{1f}';

/// Electron's `getDefaultNotificationSettings`, limited to what desktop delivery reads.
#[derive(Debug, Clone)]
pub struct NotificationSettings {
    pub enabled: bool,
    pub agent_task_complete: bool,
    pub agent_needs_input: bool,
    pub terminal_bell: bool,
    pub suppress_when_focused: bool,
    pub muted_source_ids: Vec<String>,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            agent_task_complete: true,
            agent_needs_input: true,
            terminal_bell: false,
            suppress_when_focused: true,
            muted_source_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    AgentTaskComplete,
    TerminalBell,
    Test,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Working,
    Blocked,
    Waiting,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    Success,
    Failure,
    Interruption,
    Cancellation,
    Superseded,
    Unconfirmed,
}

/// Where a click lands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub workspace_id: String,
    pub tab_id: Option<u64>,
}

impl Target {
    /// The OS identifier, so a newer alert replaces the older one for the same tab.
    #[cfg(any(test, target_os = "macos"))]
    fn encode(&self) -> String {
        let tab = self.tab_id.map(|id| id.to_string()).unwrap_or_default();
        format!("{}{SEPARATOR}{tab}", self.workspace_id)
    }

    #[cfg(any(test, target_os = "macos"))]
    fn decode(value: &str) -> Option<Self> {
        let (workspace_id, tab) = value.rsplit_once(SEPARATOR)?;
        Some(Self {
            workspace_id: workspace_id.to_owned(),
            tab_id: tab.parse().ok(),
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub source: Source,
    pub target: Target,
    pub host: Option<String>,
    /// Once-only news keeps its own cooldown, so distinct events in one workspace all survive.
    pub attention_key: Option<String>,
    pub notification_source_id: Option<String>,
    pub is_active_workspace: bool,
    pub agent_state: Option<AgentState>,
    pub outcome: Option<TurnOutcome>,
    pub repo_label: String,
    pub worktree_label: String,
    pub agent_label: String,
    pub terminal_title: String,
    pub pending_question: String,
    pub last_message: String,
    pub tool_name: String,
    pub tool_input: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skipped {
    Disabled,
    SourceDisabled,
    HostMuted,
    SuppressedFocus,
    Cooldown,
}

/// Electron's delivery rules, in its order.
#[derive(Debug, Default)]
pub struct Gate {
    recent: Vec<(String, Instant)>,
}

impl Gate {
    /// `window_focused` means the window is both shown and focused.
    ///
    /// # Errors
    /// The reason the alert must not be shown.
    pub fn admit(
        &mut self,
        settings: &NotificationSettings,
        request: &Request,
        window_focused: bool,
        now: Instant,
    ) -> Result<Message, Skipped> {
        let needs_input = matches!(
            request.agent_state,
            Some(AgentState::Blocked | AgentState::Waiting)
        );
        if !settings.enabled {
            return Err(Skipped::Disabled);
        }
        let source_enabled = match request.source {
            Source::TerminalBell => settings.terminal_bell,
            Source::AgentTaskComplete if needs_input => settings.agent_needs_input,
            Source::AgentTaskComplete => settings.agent_task_complete,
            Source::Test => true,
        };
        if !source_enabled {
            return Err(Skipped::SourceDisabled);
        }
        if request
            .notification_source_id
            .as_ref()
            .is_some_and(|id| settings.muted_source_ids.contains(id))
        {
            return Err(Skipped::HostMuted);
        }
        if settings.suppress_when_focused && request.is_active_workspace && window_focused {
            return Err(Skipped::SuppressedFocus);
        }
        if request.source != Source::Test {
            self.reserve(request, now)?;
        }
        Ok(message(request))
    }

    fn reserve(&mut self, request: &Request, now: Instant) -> Result<(), Skipped> {
        let subject = request
            .attention_key
            .as_deref()
            .unwrap_or(&request.target.workspace_id);
        let host = request.host.as_deref().unwrap_or_default();
        let key = format!("{host}{SEPARATOR}{subject}");
        self.recent
            .retain(|(_, at)| now.saturating_duration_since(*at) < COOLDOWN);
        if self.recent.iter().any(|(seen, _)| *seen == key) {
            return Err(Skipped::Cooldown);
        }
        if self.recent.len() == MAX_RECENT_KEYS {
            self.recent.remove(0);
        }
        self.recent.push((key, now));
        Ok(())
    }
}

/// One line without control or direction-override characters, cut to `max` characters.
fn clean(value: &str, max: usize) -> String {
    let words = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut safe = words.chars().filter(|&c| {
        !c.is_control()
            && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{fffe}' | '\u{ffff}')
    });
    let mut out: String = safe.by_ref().take(max).collect();
    if safe.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

fn or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

fn message(request: &Request) -> Message {
    let repo = clean(&request.repo_label, MAX_CONTEXT);
    let worktree = clean(&request.worktree_label, MAX_CONTEXT);
    let title_text = clean(&request.terminal_title, MAX_CONTEXT);
    let with_repo = |text: &str| {
        if repo.is_empty() {
            text.to_owned()
        } else {
            format!("{repo} · {text}")
        }
    };
    match request.source {
        Source::Test => Message {
            title: "Orca notifications are on".into(),
            body: "This is a test notification from Orca.".into(),
        },
        Source::TerminalBell => {
            let context = if !worktree.is_empty() && title_text != worktree {
                title_text.as_str()
            } else {
                ""
            };
            Message {
                title: format!("Bell in {}", or(&worktree, or(&title_text, "workspace"))),
                body: with_repo(or(context, "Attention requested")),
            }
        }
        Source::AgentTaskComplete => {
            let agent = clean(&request.agent_label, MAX_AGENT_LABEL);
            let agent = or(&agent, "Agent");
            let status = status_text(request.agent_state, request.outcome);
            let place = if repo.is_empty() || worktree.is_empty() {
                or(&worktree, or(&repo, "workspace")).to_owned()
            } else {
                clean(&format!("{repo} / {worktree}"), MAX_CONTEXT)
            };
            let body = body_preview(request).unwrap_or_else(|| format!("{agent} {status}."));
            Message {
                title: format!("{place} - {agent} {status}"),
                body,
            }
        }
    }
}

fn status_text(state: Option<AgentState>, outcome: Option<TurnOutcome>) -> &'static str {
    match (state, outcome) {
        (Some(AgentState::Blocked | AgentState::Waiting), _) => "needs input",
        (Some(AgentState::Working), _) => "working",
        (Some(AgentState::Done), Some(TurnOutcome::Failure | TurnOutcome::Interruption)) => {
            "failed"
        }
        (
            Some(AgentState::Done),
            Some(TurnOutcome::Cancellation | TurnOutcome::Superseded | TurnOutcome::Unconfirmed),
        ) => "stopped",
        _ => "finished",
    }
}

fn body_preview(request: &Request) -> Option<String> {
    for prose in [&request.pending_question, &request.last_message] {
        let prose = clean(prose, MAX_BODY);
        if !prose.is_empty() {
            return Some(prose);
        }
    }
    let name = clean(&request.tool_name, 60);
    let input = clean(&request.tool_input, MAX_BODY);
    match (name.is_empty(), input.is_empty()) {
        (false, false) => Some(format!("Using {name}: {input}")),
        (false, true) => Some(format!("Using {name}")),
        (true, false) => Some(format!("Tool input: {input}")),
        (true, true) => None,
    }
}

/// For text placed in XML or in a D-Bus server's body markup.
#[cfg(any(test, windows, target_os = "linux"))]
fn escape_markup(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(test, windows))]
fn toast_xml(message: &Message) -> String {
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text>\
         </binding></visual></toast>",
        escape_markup(&message.title),
        escape_markup(&message.body)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(workspace: &str) -> Request {
        Request {
            target: Target {
                workspace_id: workspace.into(),
                tab_id: Some(7),
            },
            agent_state: Some(AgentState::Done),
            ..Request::default()
        }
    }

    #[test]
    fn a_repeat_or_a_watched_workspace_stays_quiet() {
        let (mut gate, settings, start) = (
            Gate::default(),
            NotificationSettings::default(),
            Instant::now(),
        );
        let mut at = |request: &Request, focused, seconds| {
            gate.admit(
                &settings,
                request,
                focused,
                start + Duration::from_secs(seconds),
            )
            .map(|_| ())
        };
        let watched = Request {
            is_active_workspace: true,
            ..done("a")
        };
        assert_eq!(at(&watched, true, 0), Err(Skipped::SuppressedFocus));
        // A suppressed alert reserves nothing.
        assert_eq!(at(&watched, false, 0), Ok(()));
        assert_eq!(at(&done("a"), false, 4), Err(Skipped::Cooldown));
        assert_eq!(at(&done("b"), false, 4), Ok(()));
        assert_eq!(at(&done("a"), false, 5), Ok(()));
        let bell = Request {
            source: Source::TerminalBell,
            ..done("c")
        };
        assert_eq!(at(&bell, false, 5), Err(Skipped::SourceDisabled));
    }

    #[test]
    fn agent_text_cannot_add_markup_lines_or_length() {
        let request = Request {
            last_message: format!("</text><a href=\"x\">&\x1b\u{202e}\n{}", "y".repeat(500)),
            ..done("a")
        };
        let message = message(&request);
        assert_eq!(message.body.chars().count(), MAX_BODY);
        assert!(
            !message
                .body
                .chars()
                .any(|c| c.is_control() || c == '\u{202e}')
        );
        let xml = toast_xml(&message);
        assert!(xml.contains("&lt;/text&gt;&lt;a href=&quot;x&quot;&gt;&amp; yy"));
        assert_eq!(xml.matches("</text>").count(), 2);
    }

    #[test]
    fn a_click_identifier_keeps_any_workspace_path() {
        let target = Target {
            workspace_id: "repo::/a b:c".into(),
            tab_id: None,
        };
        assert_eq!(Target::decode(&target.encode()), Some(target));
    }
}
