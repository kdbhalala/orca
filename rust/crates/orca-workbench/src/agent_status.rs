//! Workbench agent-status coordinator: aggregates per-terminal OSC/title status into
//! workspace dots, tab activity marks, status bar agent counts, unread badges, focus auto-ack,
//! and gated desktop notifications.
//!
//! Bursts coalesce to a bounded queue per terminal and at most one UI drain per frame.
//! One timer, armed only while a freshness deadline or a delayed notification is pending.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt as _;
use futures::channel::mpsc as futures_mpsc;
use gpui::{App, Entity, SharedString, Task};
use orca_agents::status::{
    AGENT_AUTH_BLOCK_QUIET_MS, AGENT_DONE_QUIET_MS, AgentAttentionDecision, AgentAttentionRequest,
    AgentAttentionUnreadReason, AgentStatusState, AgentTransition, AgentTurnOutcome,
    LocalAttentionLedger, TerminalDisplayStatus, TerminalStatusUpdate, resolve_agent_attention,
};
use orca_os::notifications::{
    AgentState as NotifyAgentState, Gate as NotificationGate, Message as NotificationMessage,
    NotificationSettings, Notifier, Request as NotificationRequest, Source as NotificationSource,
    Target as NotificationTarget, TurnOutcome as NotifyTurnOutcome,
};
use orca_terminal_view::{PaneId, StatusSink};

use crate::data_source::AgentStatus;
use crate::sidebar_state::SidebarModel;
use crate::status_bar::StatusBarView;
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::TabId;

const MAX_ADMITTED_HISTORY: usize = 64;
/// Past this a flooding terminal drops its oldest queued update.
const MAX_QUEUED_PER_PANE: usize = 8;
/// Cap drain bursts to ~120 Hz so 10,000 events cause at most one UI pass per frame.
const MIN_DRAIN_INTERVAL: Duration = Duration::from_millis(8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalBinding {
    pub workspace_id: SharedString,
    pub tab_id: TabId,
    pub pane_id: PaneId,
}

impl TerminalBinding {
    #[must_use]
    pub fn pane_key(&self) -> String {
        format!("{}:{}:{}", self.workspace_id, self.tab_id, self.pane_id)
    }
}

struct PaneQueue {
    binding: TerminalBinding,
    updates: VecDeque<TerminalStatusUpdate>,
}

struct SharedQueue {
    panes: HashMap<String, PaneQueue>,
    wake_tx: futures_mpsc::Sender<()>,
}

fn queue_sink(queue: Arc<Mutex<SharedQueue>>, binding: TerminalBinding) -> StatusSink {
    let pane_key = binding.pane_key();
    Arc::new(move |update| {
        let Ok(mut q) = queue.lock() else { return };
        let pane = q
            .panes
            .entry(pane_key.clone())
            .or_insert_with(|| PaneQueue {
                binding: binding.clone(),
                updates: VecDeque::new(),
            });
        let merges = !(update.cleared || update.transition.is_some())
            && pane
                .updates
                .back()
                .is_some_and(|last| !(last.cleared || last.transition.is_some()));
        if merges {
            pane.updates.pop_back();
        } else if pane.updates.len() >= MAX_QUEUED_PER_PANE {
            pane.updates.pop_front();
        }
        pane.updates.push_back(update);
        // Capacity-1 channel guarantees at most one pending wakeup per burst.
        let _ = q.wake_tx.try_send(());
    })
}

/// A notification waiting out its quiet window.
struct Announcement {
    binding: TerminalBinding,
    transition: AgentTransition,
    update: TerminalStatusUpdate,
    due: Instant,
}

#[derive(Clone, Debug)]
struct TrackedTerminal {
    workspace_id: SharedString,
    tab_id: TabId,
    display: TerminalDisplayStatus,
    deadline_ms: Option<i64>,
}

/// Owned by `WorkbenchShell`. Lives on the GPUI main thread.
pub struct AgentStatusHub {
    queue: Arc<Mutex<SharedQueue>>,
    terminals: HashMap<String, TrackedTerminal>,
    ledger: LocalAttentionLedger,
    gate: NotificationGate,
    settings: NotificationSettings,
    notifier: Option<Rc<Notifier>>,
    admitted: VecDeque<(NotificationTarget, NotificationMessage)>,
    window_focused: bool,
    /// Another page is drawn over the tabs, so nothing there is being looked at.
    covered: bool,
    #[cfg(any(test, feature = "gate"))]
    window_focused_override: Option<bool>,
    pending: HashMap<String, Announcement>,
    /// Unread counts this hub wrote, so persisted unread flags it never touched survive.
    written_unread: HashMap<SharedString, usize>,
    timer: Option<Task<()>>,
    _drain_task: Option<Task<()>>,
}

impl AgentStatusHub {
    #[must_use]
    pub fn new() -> (Self, futures_mpsc::Receiver<()>) {
        let (wake_tx, wake_rx) = futures_mpsc::channel(1);
        (
            Self {
                queue: Arc::new(Mutex::new(SharedQueue {
                    panes: HashMap::new(),
                    wake_tx,
                })),
                terminals: HashMap::new(),
                ledger: LocalAttentionLedger::new(),
                gate: NotificationGate::default(),
                settings: NotificationSettings::default(),
                notifier: None,
                admitted: VecDeque::new(),
                window_focused: false,
                covered: false,
                #[cfg(any(test, feature = "gate"))]
                window_focused_override: None,
                pending: HashMap::new(),
                written_unread: HashMap::new(),
                timer: None,
                _drain_task: None,
            },
            wake_rx,
        )
    }

    pub fn set_notifier(&mut self, notifier: Option<Rc<Notifier>>) {
        self.notifier = notifier;
    }

    pub fn set_drain_task(&mut self, task: Task<()>) {
        self._drain_task = Some(task);
    }

    pub fn set_settings(&mut self, settings: NotificationSettings) {
        self.settings = settings;
    }

    pub fn set_covered(&mut self, covered: bool) {
        self.covered = covered;
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
    }

    #[cfg(any(test, feature = "gate"))]
    pub fn set_window_focused_override(&mut self, focused: Option<bool>) {
        self.window_focused_override = focused;
    }

    #[must_use]
    pub fn effective_window_focused(&self) -> bool {
        #[cfg(any(test, feature = "gate"))]
        if let Some(ov) = self.window_focused_override {
            return ov;
        }
        self.window_focused
    }

    #[must_use]
    pub fn admitted_notifications(&self) -> Vec<(NotificationTarget, NotificationMessage)> {
        self.admitted.iter().cloned().collect()
    }

    #[must_use]
    pub fn sink_factory(&self) -> Rc<dyn Fn(TerminalBinding) -> StatusSink> {
        let queue = Arc::clone(&self.queue);
        Rc::new(move |binding| queue_sink(Arc::clone(&queue), binding))
    }

    #[must_use]
    pub fn make_sink(&self, binding: TerminalBinding) -> StatusSink {
        queue_sink(Arc::clone(&self.queue), binding)
    }

    pub fn process_pending(
        &mut self,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        let panes = self
            .queue
            .lock()
            .map(|mut q| std::mem::take(&mut q.panes))
            .unwrap_or_default();
        if panes.is_empty() {
            return;
        }
        let mut dirty_workspaces: HashSet<SharedString> = HashSet::new();
        let mut dirty_tabs: HashSet<(SharedString, TabId)> = HashSet::new();

        for (pane_key, pane) in panes {
            let ws_id = pane.binding.workspace_id.clone();
            dirty_workspaces.insert(ws_id.clone());
            dirty_tabs.insert((ws_id.clone(), pane.binding.tab_id));
            for upd in pane.updates {
                if upd.cleared {
                    self.terminals.remove(&pane_key);
                    if upd.pane_closed {
                        self.pending.remove(&pane_key);
                        self.ledger.clear_pane(&pane_key);
                    }
                    continue;
                }
                self.terminals.insert(
                    pane_key.clone(),
                    TrackedTerminal {
                        workspace_id: ws_id.clone(),
                        tab_id: pane.binding.tab_id,
                        display: upd.display,
                        deadline_ms: upd.fresh_deadline_ms,
                    },
                );
                if upd.state_started_at_ms > 0 {
                    self.ledger
                        .record_turn_started(&pane_key, upd.state_started_at_ms);
                }
                if upd.state == Some(AgentStatusState::Working) {
                    self.pending.remove(&pane_key);
                }
                let Some(transition) = upd.transition else {
                    continue;
                };
                let quiet_ms = match transition {
                    AgentTransition::PromptSubmitted => continue,
                    AgentTransition::NeedsInput if upd.transient_auth_block => {
                        AGENT_AUTH_BLOCK_QUIET_MS
                    }
                    AgentTransition::NeedsInput => 0,
                    AgentTransition::TurnFinished | AgentTransition::Errored => AGENT_DONE_QUIET_MS,
                };
                let announcement = Announcement {
                    binding: pane.binding.clone(),
                    transition,
                    update: upd,
                    due: Instant::now() + Duration::from_millis(quiet_ms as u64),
                };
                if quiet_ms == 0 {
                    self.pending.remove(&pane_key);
                    self.announce(&pane_key, &announcement, sidebar_model, tab_groups, cx);
                } else {
                    self.pending.insert(pane_key.clone(), announcement);
                }
            }
        }

        self.apply_dirty_views(
            &dirty_workspaces,
            &dirty_tabs,
            sidebar_model,
            tab_groups,
            status_bar,
            cx,
        );
    }

    fn announce(
        &mut self,
        pane_key: &str,
        announcement: &Announcement,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        cx: &mut App,
    ) {
        let Announcement {
            binding,
            transition,
            update: upd,
            ..
        } = announcement;
        let reason = match transition {
            AgentTransition::TurnFinished => AgentAttentionUnreadReason::Done,
            AgentTransition::Errored => AgentAttentionUnreadReason::Error,
            AgentTransition::NeedsInput => AgentAttentionUnreadReason::NeedsInput,
            AgentTransition::PromptSubmitted => return,
        };
        let (ws_id, tab_id) = (&binding.workspace_id, binding.tab_id);
        let window_focused = self.effective_window_focused();
        let workspace_is_active =
            sidebar_model.read(cx).active_workspace_id.as_ref() == Some(ws_id);
        let tab_is_on_screen = workspace_is_active
            && tab_groups
                .read(cx)
                .layout
                .groups
                .values()
                .any(|g| g.active_tab_id == Some(tab_id));
        let req = AgentAttentionRequest {
            subject: orca_agents::status::TerminalAttentionSubject {
                workspace_id: ws_id.to_string(),
                tab_id,
                pane_key: pane_key.to_owned(),
            },
            reason,
            settles_turn: true,
            has_fresh_activity_evidence: true,
            workspace_muted: self.ledger.is_workspace_muted(ws_id.as_ref()),
            has_live_session: true,
            workspace_is_active,
            surface_is_viewed: window_focused && tab_is_on_screen && !self.covered,
        };
        let decision = resolve_agent_attention(&req);
        if !matches!(decision, AgentAttentionDecision::Admitted { .. }) {
            return;
        }
        // Unread is recorded before notification delivery, matching Electron.
        self.ledger.apply_decision(&decision);

        let ws_record = sidebar_model
            .read(cx)
            .row_entity(ws_id.as_ref())
            .map(|e| e.read(cx).record.clone());
        let worktree_label = ws_record
            .as_ref()
            .map(|r| r.name.to_string())
            .unwrap_or_default();
        let repo_label = ws_record
            .as_ref()
            .map(|r| r.project_id.to_string())
            .filter(|p| !p.is_empty() && p.as_str() != worktree_label)
            .unwrap_or_default();
        let target = NotificationTarget {
            workspace_id: ws_id.to_string(),
            tab_id: Some(tab_id),
        };
        let notify_req = NotificationRequest {
            source: NotificationSource::AgentTaskComplete,
            target: target.clone(),
            host: None,
            // No terminal-supplied data, so output cannot defeat the cooldown.
            attention_key: Some(format!("{pane_key}:{reason:?}")),
            notification_source_id: None,
            is_active_workspace: workspace_is_active,
            agent_state: Some(map_notify_state(upd.state, *transition)),
            outcome: map_notify_outcome(upd.outcome),
            repo_label,
            worktree_label,
            agent_label: upd.agent_label.clone(),
            terminal_title: upd.title.clone(),
            pending_question: String::new(),
            last_message: upd.message.clone(),
            tool_name: upd.tool_name.clone(),
            tool_input: upd.tool_input.clone(),
        };
        if let Ok(msg) =
            self.gate
                .admit(&self.settings, &notify_req, window_focused, Instant::now())
        {
            if self.admitted.len() >= MAX_ADMITTED_HISTORY {
                self.admitted.pop_front();
            }
            self.admitted.push_back((target.clone(), msg.clone()));
            if let Some(notifier) = &self.notifier {
                notifier.deliver(&target, &msg);
            }
        }
    }

    pub fn acknowledge_on_screen(
        &mut self,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        if !self.effective_window_focused() || self.covered {
            return;
        }
        let Some(ws_id) = sidebar_model.read(cx).active_workspace_id.clone() else {
            return;
        };
        let active_tabs: HashSet<TabId> = tab_groups
            .read(cx)
            .layout
            .groups
            .values()
            .filter_map(|g| g.active_tab_id)
            .collect();
        let on_screen_keys = self.ledger.unread_on_tabs(ws_id.as_ref(), &active_tabs);
        let changed_ws = self.ledger.scan_on_screen(true, &on_screen_keys);
        if changed_ws.is_empty() {
            return;
        }
        let dirty_ws: HashSet<SharedString> =
            changed_ws.into_iter().map(SharedString::from).collect();
        let dirty_tabs = HashSet::new();
        self.apply_dirty_views(
            &dirty_ws,
            &dirty_tabs,
            sidebar_model,
            tab_groups,
            status_bar,
            cx,
        );
    }

    pub fn clear_workspace(
        &mut self,
        workspace_id: &str,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        self.terminals
            .retain(|_, t| t.workspace_id.as_ref() != workspace_id);
        self.pending
            .retain(|_, a| a.binding.workspace_id.as_ref() != workspace_id);
        self.written_unread
            .retain(|ws, _| ws.as_ref() != workspace_id);
        self.ledger.clear_workspace(workspace_id);
        let running = sidebar_model.read(cx).running_agent_count();
        status_bar.update(cx, |sb, cx| {
            if sb.state.running_agents != running {
                sb.state.running_agents = running;
                cx.notify();
            }
        });
        let _ = tab_groups;
    }

    pub fn on_timer(
        &mut self,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        let mut dirty_ws = HashSet::new();
        let mut dirty_tabs = HashSet::new();
        let now_ms = now_unix_ms();
        for t in self.terminals.values_mut() {
            if t.deadline_ms.is_some_and(|d| now_ms >= d) {
                t.display = TerminalDisplayStatus::Idle;
                t.deadline_ms = None;
                dirty_ws.insert(t.workspace_id.clone());
                dirty_tabs.insert((t.workspace_id.clone(), t.tab_id));
            }
        }
        let now = Instant::now();
        let due: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, a)| a.due <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for key in due {
            let Some(announcement) = self.pending.remove(&key) else {
                continue;
            };
            // A sign-in block that cleared itself is not news.
            if announcement.transition == AgentTransition::NeedsInput
                && self
                    .terminals
                    .get(&key)
                    .is_none_or(|t| t.display != TerminalDisplayStatus::NeedsAttention)
            {
                continue;
            }
            dirty_ws.insert(announcement.binding.workspace_id.clone());
            self.announce(&key, &announcement, sidebar_model, tab_groups, cx);
        }
        self.apply_dirty_views(
            &dirty_ws,
            &dirty_tabs,
            sidebar_model,
            tab_groups,
            status_bar,
            cx,
        );
    }

    fn apply_dirty_views(
        &mut self,
        dirty_workspaces: &HashSet<SharedString>,
        dirty_tabs: &HashSet<(SharedString, TabId)>,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        let mut count_may_have_changed = false;
        for ws_id in dirty_workspaces {
            let agg = self.aggregate_workspace_status(ws_id.as_ref());
            let unread = self.ledger.workspace_unread_count(ws_id.as_ref());
            let write_unread = self.written_unread.get(ws_id) != Some(&unread)
                && (unread > 0 || self.written_unread.contains_key(ws_id));
            if write_unread {
                self.written_unread.insert(ws_id.clone(), unread);
            }
            let (_, count_changed) = sidebar_model.update(cx, |model, cx| {
                let res = model.set_agent_status_if_changed(ws_id.as_ref(), agg, cx);
                if write_unread {
                    model.set_unread_count_if_changed(ws_id.as_ref(), unread, cx);
                }
                if res.1 {
                    // Tray and badge observe the model, not the rows.
                    cx.notify();
                }
                res
            });
            if count_changed {
                count_may_have_changed = true;
            }
        }
        if !dirty_tabs.is_empty() {
            tab_groups.update(cx, |tabs, cx| {
                let mut any_changed = false;
                for (ws_id, tab_id) in dirty_tabs {
                    let active = self.tab_has_activity(ws_id.as_ref(), *tab_id);
                    if tabs.set_tab_activity(ws_id.as_ref(), *tab_id, active) {
                        any_changed = true;
                    }
                }
                if any_changed {
                    cx.notify();
                }
            });
        }
        if count_may_have_changed {
            let running = sidebar_model.read(cx).running_agent_count();
            status_bar.update(cx, |sb, cx| {
                if sb.state.running_agents != running {
                    sb.state.running_agents = running;
                    cx.notify();
                }
            });
        }
    }

    #[must_use]
    #[cfg(feature = "gate")]
    pub fn unread_count(&self, id: &str) -> usize {
        self.ledger.workspace_unread_count(id)
    }

    #[must_use]
    pub fn aggregate_workspace_status(&self, workspace_id: &str) -> AgentStatus {
        let mut acc = TerminalDisplayStatus::Idle;
        for t in self.terminals.values() {
            if t.workspace_id.as_ref() == workspace_id {
                acc = acc.merge(t.display);
            }
        }
        match acc {
            TerminalDisplayStatus::Idle => AgentStatus::Idle,
            TerminalDisplayStatus::Working => AgentStatus::Working { spinner_frame: 0 },
            TerminalDisplayStatus::NeedsAttention => AgentStatus::NeedsAttention,
            TerminalDisplayStatus::Failed => AgentStatus::Failed,
        }
    }

    #[must_use]
    pub fn tab_has_activity(&self, workspace_id: &str, tab_id: TabId) -> bool {
        self.terminals.values().any(|t| {
            t.workspace_id.as_ref() == workspace_id
                && t.tab_id == tab_id
                && t.display.has_activity()
        })
    }

    /// Time to the next freshness expiry or delayed notification; `None` arms no timer.
    #[must_use]
    pub fn next_wake(&self) -> Option<Duration> {
        let now_ms = now_unix_ms();
        let fresh = self
            .terminals
            .values()
            .filter_map(|t| t.deadline_ms)
            .min()
            .map(|d| Duration::from_millis(d.saturating_sub(now_ms).max(1) as u64));
        let now = Instant::now();
        let quiet = self
            .pending
            .values()
            .map(|a| a.due.saturating_duration_since(now))
            .min();
        fresh.into_iter().chain(quiet).min()
    }

    pub fn set_timer(&mut self, timer: Option<Task<()>>) {
        self.timer = timer;
    }
}

fn map_notify_state(
    state: Option<AgentStatusState>,
    transition: AgentTransition,
) -> NotifyAgentState {
    match (transition, state) {
        (AgentTransition::NeedsInput, Some(AgentStatusState::Blocked)) => NotifyAgentState::Blocked,
        (AgentTransition::NeedsInput, _) => NotifyAgentState::Waiting,
        (AgentTransition::PromptSubmitted, _) => NotifyAgentState::Working,
        _ => NotifyAgentState::Done,
    }
}

fn map_notify_outcome(outcome: Option<AgentTurnOutcome>) -> Option<NotifyTurnOutcome> {
    outcome.map(|o| match o {
        AgentTurnOutcome::Success => NotifyTurnOutcome::Success,
        AgentTurnOutcome::Failure => NotifyTurnOutcome::Failure,
        AgentTurnOutcome::Interruption => NotifyTurnOutcome::Interruption,
        AgentTurnOutcome::Cancellation => NotifyTurnOutcome::Cancellation,
        AgentTurnOutcome::Superseded => NotifyTurnOutcome::Superseded,
        AgentTurnOutcome::Unconfirmed => NotifyTurnOutcome::Unconfirmed,
    })
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Spawns the coalesced drain loop (max 1 UI pass per `MIN_DRAIN_INTERVAL`).
pub fn spawn_status_drain(
    mut wake_rx: futures_mpsc::Receiver<()>,
    shell: gpui::WeakEntity<crate::WorkbenchShell>,
    cx: &mut App,
) -> Task<()> {
    cx.spawn(async move |cx| {
        let mut last_drain: Option<Instant> = None;
        while wake_rx.next().await.is_some() {
            if let Some(last) = last_drain {
                let elapsed = last.elapsed();
                if elapsed < MIN_DRAIN_INTERVAL {
                    cx.background_executor()
                        .timer(MIN_DRAIN_INTERVAL - elapsed)
                        .await;
                }
            }
            let ok = shell
                .update(cx, |shell, cx| {
                    shell.drain_agent_status(cx);
                })
                .is_ok();
            if !ok {
                break;
            }
            last_drain = Some(Instant::now());
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use orca_agents::status::TerminalStatusMachine;
    use orca_terminal::OscEvent;

    #[test]
    fn a_flooding_terminal_keeps_a_bounded_queue() {
        let (hub, _wake) = AgentStatusHub::new();
        let sink = hub.make_sink(TerminalBinding {
            workspace_id: "ws".into(),
            tab_id: 1,
            pane_id: 1,
        });
        let mut machine = TerminalStatusMachine::new();
        for i in 0..10_000 {
            let state = if i % 2 == 0 { "working" } else { "done" };
            let body = format!(r#"{{"state":"{state}"}}"#).into_bytes();
            sink(machine.handle_osc_event(&OscEvent::AgentStatus(body), i));
        }
        let queued: usize = hub
            .queue
            .lock()
            .map(|q| q.panes.values().map(|p| p.updates.len()).sum())
            .unwrap_or(0);
        assert_eq!(queued, MAX_QUEUED_PER_PANE);
    }
}
