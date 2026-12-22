//! Workbench agent-status coordinator: aggregates per-terminal OSC/title status into
//! workspace dots, tab activity marks, status bar agent counts, unread badges, focus auto-ack,
//! and gated desktop notifications.
//!
//! Coalesces bursts onto at most one UI drain wakeup per frame via a capacity-1 channel.
//! Uses a single freshness timer armed ONLY when a non-done state exists (0 timers when idle).

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt as _;
use futures::channel::mpsc as futures_mpsc;
use gpui::{App, Entity, SharedString, Task};
use orca_agents::status::{
    AgentAttentionDecision, AgentAttentionRequest, AgentAttentionUnreadReason, AgentStatusState,
    AgentTransition, AgentTurnOutcome, LocalAttentionLedger, TerminalDisplayStatus,
    TerminalStatusUpdate, resolve_agent_attention,
};
use orca_os::notifications::{
    AgentState as NotifyAgentState, Gate as NotificationGate, Message as NotificationMessage,
    NotificationSettings, Notifier, Request as NotificationRequest, Source as NotificationSource,
    Target as NotificationTarget, TurnOutcome as NotifyTurnOutcome,
};
use orca_terminal_view::{PaneId, StatusSink, TerminalSession};

use crate::data_source::AgentStatus;
use crate::sidebar_state::SidebarModel;
use crate::status_bar::StatusBarView;
use crate::tab_bar::TabGroupTreeView;
use crate::tab_groups::TabId;

const MAX_ADMITTED_HISTORY: usize = 64;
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

struct QueuedEvent {
    binding: TerminalBinding,
    pane_key: String,
    update: TerminalStatusUpdate,
}

struct SharedQueue {
    events: VecDeque<QueuedEvent>,
    wake_tx: futures_mpsc::Sender<()>,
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
    #[cfg(any(test, feature = "gate"))]
    window_focused_override: Option<bool>,
    freshness_timer: Option<Task<()>>,
    _drain_task: Option<Task<()>>,
    /// Keep-awake is intentionally NOT held by default: Electron's
    /// `default-global-settings.ts` sets `keepComputerAwakeWhileAgentsRun: false`
    /// and `AgentAwakeService` defaults `mode: 'off'`.
    _keep_awake_default_off: bool,
}

impl AgentStatusHub {
    #[must_use]
    pub fn new() -> (Self, futures_mpsc::Receiver<()>) {
        let (wake_tx, wake_rx) = futures_mpsc::channel(1);
        (
            Self {
                queue: Arc::new(Mutex::new(SharedQueue {
                    events: VecDeque::new(),
                    wake_tx,
                })),
                terminals: HashMap::new(),
                ledger: LocalAttentionLedger::new(),
                gate: NotificationGate::default(),
                settings: NotificationSettings::default(),
                notifier: None,
                admitted: VecDeque::new(),
                window_focused: false,
                #[cfg(any(test, feature = "gate"))]
                window_focused_override: None,
                freshness_timer: None,
                _drain_task: None,
                _keep_awake_default_off: false,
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
        Rc::new(move |binding: TerminalBinding| {
            let queue = Arc::clone(&queue);
            let pane_key = binding.pane_key();
            Arc::new(move |update| {
                if let Ok(mut q) = queue.lock() {
                    q.events.push_back(QueuedEvent {
                        binding: binding.clone(),
                        pane_key: pane_key.clone(),
                        update,
                    });
                    // Capacity-1 channel guarantees at most one pending wakeup per burst.
                    let _ = q.wake_tx.try_send(());
                }
            })
        })
    }

    #[must_use]
    pub fn make_sink(&self, binding: TerminalBinding) -> StatusSink {
        let queue = Arc::clone(&self.queue);
        let pane_key = binding.pane_key();
        Arc::new(move |update| {
            if let Ok(mut q) = queue.lock() {
                q.events.push_back(QueuedEvent {
                    binding: binding.clone(),
                    pane_key: pane_key.clone(),
                    update,
                });
                // Capacity-1 channel guarantees at most one pending wakeup per burst.
                let _ = q.wake_tx.try_send(());
            }
        })
    }

    pub fn attach_session(&self, session: &TerminalSession, binding: TerminalBinding) {
        session.set_status_sink(self.make_sink(binding));
    }

    fn drain_queued(&mut self) -> Vec<QueuedEvent> {
        let mut out = Vec::new();
        if let Ok(mut q) = self.queue.lock() {
            out.reserve(q.events.len());
            while let Some(ev) = q.events.pop_front() {
                out.push(ev);
            }
        }
        out
    }

    pub fn process_pending(
        &mut self,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        let events = self.drain_queued();
        if events.is_empty() {
            return;
        }
        let now_ms = now_unix_ms();
        let mut dirty_workspaces: HashSet<SharedString> = HashSet::new();
        let mut dirty_tabs: HashSet<(SharedString, TabId)> = HashSet::new();

        for ev in events {
            let ws_id = ev.binding.workspace_id.clone();
            let tab_id = ev.binding.tab_id;
            let pane_key = ev.pane_key;
            let upd = ev.update;

            if upd.cleared {
                self.terminals.remove(&pane_key);
                self.ledger.clear_pane(&pane_key);
                dirty_workspaces.insert(ws_id.clone());
                dirty_tabs.insert((ws_id, tab_id));
                continue;
            }

            let next_display = display_from_update(&upd, self.terminals.get(&pane_key));
            let deadline_ms = match upd.state {
                Some(
                    AgentStatusState::Working
                    | AgentStatusState::Waiting
                    | AgentStatusState::Blocked,
                ) => Some(now_ms.saturating_add(orca_agents::status::AGENT_STATUS_STALE_AFTER_MS)),
                Some(AgentStatusState::Done) => None,
                None => self.terminals.get(&pane_key).and_then(|t| t.deadline_ms),
            };
            self.terminals.insert(
                pane_key.clone(),
                TrackedTerminal {
                    workspace_id: ws_id.clone(),
                    tab_id,
                    display: next_display,
                    deadline_ms,
                },
            );
            dirty_workspaces.insert(ws_id.clone());
            dirty_tabs.insert((ws_id.clone(), tab_id));

            if upd.state_started_at_ms > 0 {
                self.ledger
                    .record_turn_started(&pane_key, upd.state_started_at_ms);
            }

            if let Some(transition) = upd.transition {
                self.handle_transition(
                    transition,
                    &ws_id,
                    tab_id,
                    &pane_key,
                    &upd,
                    sidebar_model,
                    tab_groups,
                    cx,
                );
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

    #[allow(clippy::too_many_arguments)]
    fn handle_transition(
        &mut self,
        transition: AgentTransition,
        ws_id: &SharedString,
        tab_id: TabId,
        pane_key: &str,
        upd: &TerminalStatusUpdate,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        cx: &mut App,
    ) {
        let reason = match transition {
            AgentTransition::TurnFinished => AgentAttentionUnreadReason::Done,
            AgentTransition::Errored => AgentAttentionUnreadReason::Error,
            AgentTransition::NeedsInput => AgentAttentionUnreadReason::NeedsInput,
            AgentTransition::PromptSubmitted => return,
        };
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
        let surface_is_viewed = window_focused && tab_is_on_screen;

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
            surface_is_viewed,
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
            attention_key: Some(format!("{pane_key}:{}", upd.state_started_at_ms)),
            notification_source_id: None,
            is_active_workspace: workspace_is_active,
            agent_state: Some(map_notify_state(upd.state, transition)),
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
        if !self.effective_window_focused() {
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
        let on_screen_keys: Vec<String> = self
            .terminals
            .iter()
            .filter(|(_, t)| t.workspace_id == ws_id && active_tabs.contains(&t.tab_id))
            .map(|(k, _)| k.clone())
            .collect();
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

    pub fn clear_tab(
        &mut self,
        workspace_id: &SharedString,
        tab_id: TabId,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        let keys: Vec<String> = self
            .terminals
            .iter()
            .filter(|(_, t)| t.workspace_id == *workspace_id && t.tab_id == tab_id)
            .map(|(k, _)| k.clone())
            .collect();
        if keys.is_empty() {
            return;
        }
        for key in keys {
            self.terminals.remove(&key);
            self.ledger.clear_pane(&key);
        }
        let mut dirty_ws = HashSet::new();
        dirty_ws.insert(workspace_id.clone());
        let mut dirty_tabs = HashSet::new();
        dirty_tabs.insert((workspace_id.clone(), tab_id));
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
        let keys: Vec<String> = self
            .terminals
            .iter()
            .filter(|(_, t)| t.workspace_id.as_ref() == workspace_id)
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            self.terminals.remove(&key);
        }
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

    pub fn expire_stale(
        &mut self,
        now_ms: i64,
        sidebar_model: &Entity<SidebarModel>,
        tab_groups: &Entity<TabGroupTreeView>,
        status_bar: &Entity<StatusBarView>,
        cx: &mut App,
    ) {
        let expired: Vec<(String, SharedString, TabId)> = self
            .terminals
            .iter()
            .filter_map(|(k, t)| {
                let deadline = t.deadline_ms?;
                (now_ms >= deadline).then(|| (k.clone(), t.workspace_id.clone(), t.tab_id))
            })
            .collect();
        if expired.is_empty() {
            return;
        }
        let mut dirty_ws = HashSet::new();
        let mut dirty_tabs = HashSet::new();
        for (key, ws_id, tab_id) in expired {
            if let Some(t) = self.terminals.get_mut(&key) {
                t.display = TerminalDisplayStatus::Idle;
                t.deadline_ms = None;
            }
            dirty_ws.insert(ws_id.clone());
            dirty_tabs.insert((ws_id, tab_id));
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
        &self,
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
            let (_, count_changed) = sidebar_model.update(cx, |model, cx| {
                let res = model.set_agent_status_if_changed(ws_id.as_ref(), agg, cx);
                model.set_unread_count_if_changed(ws_id.as_ref(), unread, cx);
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

    #[must_use]
    pub fn earliest_deadline_ms(&self) -> Option<i64> {
        self.terminals.values().filter_map(|t| t.deadline_ms).min()
    }

    pub fn clear_freshness_timer(&mut self) {
        self.freshness_timer = None;
    }

    /// Arms a single freshness timer ONLY when at least one terminal has a non-done deadline.
    pub fn rearm_freshness_timer(&mut self, on_fire: impl FnOnce(Duration) -> Task<()>) {
        self.freshness_timer = None;
        let Some(deadline_ms) = self.earliest_deadline_ms() else {
            return;
        };
        let now_ms = now_unix_ms();
        let wait_ms = deadline_ms.saturating_sub(now_ms).max(1) as u64;
        self.freshness_timer = Some(on_fire(Duration::from_millis(wait_ms)));
    }
}

fn display_from_update(
    upd: &TerminalStatusUpdate,
    prev: Option<&TrackedTerminal>,
) -> TerminalDisplayStatus {
    match upd.state {
        Some(AgentStatusState::Working) => TerminalDisplayStatus::Working,
        Some(AgentStatusState::Waiting | AgentStatusState::Blocked) => {
            TerminalDisplayStatus::NeedsAttention
        }
        Some(AgentStatusState::Done) => match upd.outcome {
            Some(AgentTurnOutcome::Failure | AgentTurnOutcome::Interruption) => {
                TerminalDisplayStatus::Failed
            }
            _ => TerminalDisplayStatus::Idle,
        },
        None => prev.map_or(TerminalDisplayStatus::Idle, |t| t.display),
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
