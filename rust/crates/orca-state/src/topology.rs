//! Terminal topology, layout normalization, closed-tab write fences, and SSH PTY lease
//! retention invariants (T08).
//!
//! Ports core invariants from:
//! - `src/main/persistence/terminal-topology/pane-moves/terminal-leaf-move.ts`
//! - `src/main/persistence/terminal-topology/terminal-topology-commit.ts`
//! - `src/main/persistence/closed-terminal-tab-write-fence.ts`
//! - `src/main/persistence/restoring-sessions/terminal-layout-normalization.ts`
//! - `src/main/persistence/leasing-ssh-ptys/ssh-pty-lease-tombstone-retention.ts`

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const CLOSED_TERMINAL_TAB_TOMBSTONE_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const MAX_CLOSED_TERMINAL_TAB_TOMBSTONES: usize = 500;
const PANE_KEY_SEPARATOR: char = '\0';

pub fn make_pane_key(tab_id: &str, leaf_id: &str) -> String {
    format!("{tab_id}{PANE_KEY_SEPARATOR}{leaf_id}")
}

/// Binary split tree node matching Electron's `TerminalPaneLayoutNode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PaneLayoutNode {
    #[serde(rename_all = "camelCase")]
    Leaf { leaf_id: String },
    #[serde(rename_all = "camelCase")]
    Split {
        direction: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ratio: Option<f64>,
        first: Box<PaneLayoutNode>,
        second: Box<PaneLayoutNode>,
    },
}

impl PaneLayoutNode {
    pub fn contains_leaf(&self, leaf_id: &str) -> bool {
        match self {
            Self::Leaf { leaf_id: id } => id == leaf_id,
            Self::Split { first, second, .. } => {
                first.contains_leaf(leaf_id) || second.contains_leaf(leaf_id)
            }
        }
    }

    pub fn collect_leaves(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf { leaf_id } => out.push(leaf_id.clone()),
            Self::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    pub fn first_leaf(&self) -> &str {
        match self {
            Self::Leaf { leaf_id } => leaf_id.as_str(),
            Self::Split { first, .. } => first.first_leaf(),
        }
    }

    /// Removes `leaf_id` from the tree, collapsing its parent split to the surviving sibling.
    pub fn remove_leaf(self, leaf_id: &str) -> Option<Self> {
        match self {
            Self::Leaf { leaf_id: id } if id == leaf_id => None,
            leaf @ Self::Leaf { .. } => Some(leaf),
            Self::Split {
                direction,
                ratio,
                first,
                second,
            } => {
                let first = first.remove_leaf(leaf_id);
                let second = second.remove_leaf(leaf_id);
                match (first, second) {
                    (None, None) => None,
                    (Some(f), None) => Some(f),
                    (None, Some(s)) => Some(s),
                    (Some(f), Some(s)) => Some(Self::Split {
                        direction,
                        ratio,
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                }
            }
        }
    }
}

/// Terminal layout snapshot stored under `terminalLayoutsByTabId`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalLayoutSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PaneLayoutNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_leaf_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_leaf_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_leaf_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_ids_by_leaf_id: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffers_by_leaf_id: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollback_refs_by_leaf_id: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titles_by_leaf_id: Option<BTreeMap<String, String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted terminal tab row inside `tabsByWorktree`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalTabRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_override: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedTerminalTabTombstone {
    pub closed_at: i64,
    pub worktree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Full persisted workspace session state preserving unknown Electron fields verbatim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedWorkspaceSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub tabs_by_worktree: BTreeMap<String, Vec<TerminalTabRecord>>,
    #[serde(default)]
    pub terminal_layouts_by_tab_id: BTreeMap<String, TerminalLayoutSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_terminal_tab_tombstones_by_tab_id:
        Option<BTreeMap<String, ClosedTerminalTabTombstone>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_session_ids_by_tab_id: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_pty_incarnations_by_pane_key: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleeping_agent_sessions_by_pane_key: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology_revision_by_worktree_id: Option<BTreeMap<String, i64>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Prunes expired tombstones (>30 days) and enforces the 500-entry cap (newest kept).
pub fn prune_closed_tab_tombstones(
    map: &BTreeMap<String, ClosedTerminalTabTombstone>,
    now_ms: i64,
) -> BTreeMap<String, ClosedTerminalTabTombstone> {
    let mut entries: Vec<(&String, &ClosedTerminalTabTombstone)> = map
        .iter()
        .filter(|(_, rec)| {
            now_ms.saturating_sub(rec.closed_at) <= CLOSED_TERMINAL_TAB_TOMBSTONE_TTL_MS
        })
        .collect();
    entries.sort_by(|a, b| b.1.closed_at.cmp(&a.1.closed_at).then_with(|| a.0.cmp(b.0)));
    entries
        .into_iter()
        .take(MAX_CLOSED_TERMINAL_TAB_TOMBSTONES)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub fn has_closed_tab_record(
    map: Option<&BTreeMap<String, ClosedTerminalTabTombstone>>,
    tab_id: &str,
    worktree_id: Option<&str>,
    now_ms: i64,
) -> bool {
    let Some(record) = map.and_then(|m| m.get(tab_id)) else {
        return false;
    };
    now_ms.saturating_sub(record.closed_at) <= CLOSED_TERMINAL_TAB_TOMBSTONE_TTL_MS
        && worktree_id.is_none_or(|wt| record.worktree_id == wt)
}

/// Write fence: removes tabs listed in unexpired close tombstones from `session`.
/// Returns the set of worktree IDs from which tabs were dropped.
pub fn drop_closed_terminal_tabs(
    session: &mut PersistedWorkspaceSession,
    now_ms: i64,
) -> HashSet<String> {
    let mut closed_in = HashSet::new();
    let Some(tombstones) = session.closed_terminal_tab_tombstones_by_tab_id.clone() else {
        return closed_in;
    };
    for (tab_id, rec) in &tombstones {
        if !has_closed_tab_record(Some(&tombstones), tab_id, None, now_ms) {
            continue;
        }
        let Some(tabs) = session.tabs_by_worktree.get_mut(&rec.worktree_id) else {
            continue;
        };
        let before = tabs.len();
        tabs.retain(|t| t.id != *tab_id);
        if tabs.len() != before {
            session.terminal_layouts_by_tab_id.remove(tab_id);
            if let Some(remote) = &mut session.remote_session_ids_by_tab_id {
                remote.remove(tab_id);
            }
            closed_in.insert(rec.worktree_id.clone());
        }
    }
    closed_in
}

/// Ensures every leaf ID in `snapshot.root` is unique and `active_leaf_id` points to a live leaf.
/// Returns `true` if any repair was made.
pub fn normalize_terminal_layout(snapshot: &mut TerminalLayoutSnapshot) -> bool {
    let Some(root) = snapshot.root.take() else {
        return false;
    };
    let mut leaves = Vec::new();
    root.collect_leaves(&mut leaves);
    let mut counts: HashMap<String, usize> = HashMap::new();
    for id in &leaves {
        *counts.entry(id.clone()).or_default() += 1;
    }
    let has_dups = counts.values().any(|&c| c > 1);
    let mut changed = has_dups;

    let mut seen_dups = HashSet::new();
    fn dedup_node(
        node: PaneLayoutNode,
        counts: &HashMap<String, usize>,
        seen_dups: &mut HashSet<String>,
    ) -> PaneLayoutNode {
        match node {
            PaneLayoutNode::Leaf { leaf_id } => {
                if counts.get(&leaf_id).copied().unwrap_or(0) > 1
                    && !seen_dups.insert(leaf_id.clone())
                {
                    return PaneLayoutNode::Leaf {
                        leaf_id: Uuid::new_v4().hyphenated().to_string(),
                    };
                }
                PaneLayoutNode::Leaf { leaf_id }
            }
            PaneLayoutNode::Split {
                direction,
                ratio,
                first,
                second,
            } => PaneLayoutNode::Split {
                direction,
                ratio,
                first: Box::new(dedup_node(*first, counts, seen_dups)),
                second: Box::new(dedup_node(*second, counts, seen_dups)),
            },
        }
    }

    let repaired = if has_dups {
        dedup_node(root, &counts, &mut seen_dups)
    } else {
        root
    };
    let mut live_leaves = Vec::new();
    repaired.collect_leaves(&mut live_leaves);
    let live_set: HashSet<&str> = live_leaves.iter().map(String::as_str).collect();

    if let Some(active) = &snapshot.active_leaf_id {
        if !live_set.contains(active.as_str()) {
            snapshot.active_leaf_id = Some(repaired.first_leaf().to_owned());
            changed = true;
        }
    } else {
        snapshot.active_leaf_id = Some(repaired.first_leaf().to_owned());
        changed = true;
    }
    if let Some(exp) = &snapshot.expanded_leaf_id
        && !live_set.contains(exp.as_str())
    {
        snapshot.expanded_leaf_id = None;
        changed = true;
    }
    if let Some(chat) = &snapshot.chat_leaf_id
        && !live_set.contains(chat.as_str())
    {
        snapshot.chat_leaf_id = None;
        changed = true;
    }
    for m in [
        &mut snapshot.pty_ids_by_leaf_id,
        &mut snapshot.buffers_by_leaf_id,
        &mut snapshot.scrollback_refs_by_leaf_id,
        &mut snapshot.titles_by_leaf_id,
    ]
    .into_iter()
    .flatten()
    {
        let before = m.len();
        m.retain(|k, _| live_set.contains(k.as_str()));
        if m.len() != before {
            changed = true;
        }
    }
    snapshot.root = Some(repaired);
    changed
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLeafMoveRequest {
    pub worktree_id: String,
    pub source_tab_id: String,
    pub target_tab_id: String,
    pub leaf_id: String,
    pub pty_id: Option<String>,
    pub keeps_source_pane: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalLeafMoveRefusal {
    InvalidRequest,
    TargetTabExists,
    LeafInOtherTab,
    LastPane,
    PtyMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalLeafMoveResult {
    Moved { pty_id: Option<String> },
    NotHeld,
    Refused(TerminalLeafMoveRefusal),
}

fn live_tab_ids(session: &PersistedWorkspaceSession) -> HashSet<String> {
    session
        .tabs_by_worktree
        .values()
        .flatten()
        .map(|t| t.id.clone())
        .collect()
}

pub(crate) fn advance_topology_revision(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
) {
    let map = session
        .topology_revision_by_worktree_id
        .get_or_insert_with(BTreeMap::new);
    let entry = map.entry(worktree_id.to_owned()).or_insert(0);
    *entry += 1;
}

/// Atomically detaches one leaf pane into a new tab, preserving leaf/PTY identity and moving
/// pane-keyed records. Refuses invalid, duplicate-target, cross-tab, last-pane, or PTY-mismatch moves.
pub fn move_terminal_leaf(
    session: &mut PersistedWorkspaceSession,
    req: &TerminalLeafMoveRequest,
) -> TerminalLeafMoveResult {
    if req.source_tab_id == req.target_tab_id
        || req.worktree_id.is_empty()
        || req.source_tab_id.is_empty()
        || req.target_tab_id.is_empty()
        || req.leaf_id.is_empty()
    {
        return TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::InvalidRequest);
    }

    let tab_ids = live_tab_ids(session);
    if tab_ids.contains(&req.target_tab_id)
        || session
            .terminal_layouts_by_tab_id
            .contains_key(&req.target_tab_id)
    {
        return TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::TargetTabExists);
    }

    let held_elsewhere = session.terminal_layouts_by_tab_id.iter().any(|(tid, lay)| {
        tid != &req.source_tab_id
            && tab_ids.contains(tid)
            && lay
                .root
                .as_ref()
                .is_some_and(|r| r.contains_leaf(&req.leaf_id))
    });
    if held_elsewhere {
        return TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::LeafInOtherTab);
    }

    let Some(source_tab) = session
        .tabs_by_worktree
        .get(&req.worktree_id)
        .and_then(|tabs| tabs.iter().find(|t| t.id == req.source_tab_id))
        .cloned()
    else {
        return TerminalLeafMoveResult::NotHeld;
    };

    let Some(source_layout) = session
        .terminal_layouts_by_tab_id
        .get(&req.source_tab_id)
        .cloned()
    else {
        return TerminalLeafMoveResult::NotHeld;
    };
    let Some(source_root) = source_layout.root.clone() else {
        return TerminalLeafMoveResult::NotHeld;
    };
    if !source_root.contains_leaf(&req.leaf_id) {
        return TerminalLeafMoveResult::NotHeld;
    }

    let mut source_leaves = Vec::new();
    source_root.collect_leaves(&mut source_leaves);
    if req.keeps_source_pane && source_leaves.len() < 2 {
        return TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::LastPane);
    }

    let bound_pty = source_layout
        .pty_ids_by_leaf_id
        .as_ref()
        .and_then(|m| m.get(&req.leaf_id))
        .cloned();
    let pty_id = match (&bound_pty, &req.pty_id) {
        (Some(bound), Some(requested)) if bound != requested => {
            return TerminalLeafMoveResult::Refused(TerminalLeafMoveRefusal::PtyMismatch);
        }
        (Some(bound), _) => Some(bound.clone()),
        (None, requested) => requested.clone(),
    };

    let moved_title = source_layout
        .titles_by_leaf_id
        .as_ref()
        .and_then(|m| m.get(&req.leaf_id))
        .cloned();
    let moved_chat = source_layout.chat_leaf_id.as_deref() == Some(req.leaf_id.as_str());

    // Build remaining source layout without the moved leaf.
    let remaining_root = source_root.remove_leaf(&req.leaf_id);
    let mut remaining_pty_id: Option<String> = None;
    if let Some(rem_root) = remaining_root {
        let mut rem_layout = source_layout.clone();
        let mut rem_leaves = Vec::new();
        rem_root.collect_leaves(&mut rem_leaves);
        let rem_set: HashSet<&str> = rem_leaves.iter().map(String::as_str).collect();
        if let Some(m) = &mut rem_layout.pty_ids_by_leaf_id {
            m.retain(|k, _| rem_set.contains(k.as_str()));
            remaining_pty_id = m.values().next().cloned();
        }
        if let Some(m) = &mut rem_layout.titles_by_leaf_id {
            m.retain(|k, _| rem_set.contains(k.as_str()));
        }
        if rem_layout.active_leaf_id.as_deref() == Some(req.leaf_id.as_str()) {
            rem_layout.active_leaf_id = Some(rem_root.first_leaf().to_owned());
        }
        if rem_layout.expanded_leaf_id.as_deref() == Some(req.leaf_id.as_str()) {
            rem_layout.expanded_leaf_id = None;
        }
        if moved_chat {
            rem_layout.chat_leaf_id = None;
        }
        rem_layout.root = Some(rem_root);
        session
            .terminal_layouts_by_tab_id
            .insert(req.source_tab_id.clone(), rem_layout);
    } else {
        session
            .terminal_layouts_by_tab_id
            .remove(&req.source_tab_id);
    }

    // Create target single-leaf layout.
    let target_layout = TerminalLayoutSnapshot {
        root: Some(PaneLayoutNode::Leaf {
            leaf_id: req.leaf_id.clone(),
        }),
        active_leaf_id: Some(req.leaf_id.clone()),
        expanded_leaf_id: None,
        chat_leaf_id: moved_chat.then(|| req.leaf_id.clone()),
        pty_ids_by_leaf_id: pty_id
            .as_ref()
            .map(|p| BTreeMap::from([(req.leaf_id.clone(), p.clone())])),
        titles_by_leaf_id: moved_title.map(|t| BTreeMap::from([(req.leaf_id.clone(), t)])),
        ..Default::default()
    };
    session
        .terminal_layouts_by_tab_id
        .insert(req.target_tab_id.clone(), target_layout);

    // Update source tab pty_id if it matched the moved leaf, then append target tab.
    let target_tab = TerminalTabRecord {
        id: req.target_tab_id.clone(),
        pty_id: pty_id.clone(),
        title: None,
        startup_cwd: source_tab.startup_cwd.clone(),
        shell_override: source_tab.shell_override.clone(),
        extra: BTreeMap::new(),
    };
    let tabs = session
        .tabs_by_worktree
        .entry(req.worktree_id.clone())
        .or_default();
    for tab in tabs.iter_mut() {
        if tab.id == req.source_tab_id && tab.pty_id == pty_id {
            tab.pty_id = remaining_pty_id.clone();
        }
    }
    tabs.push(target_tab);

    // Move remoteSessionIdsByTabId if bound to moved PTY.
    if let (Some(pid), Some(remote)) = (&pty_id, &mut session.remote_session_ids_by_tab_id)
        && remote.get(&req.source_tab_id) == Some(pid)
    {
        remote.insert(req.target_tab_id.clone(), pid.clone());
        if let Some(rem_pid) = &remaining_pty_id {
            remote.insert(req.source_tab_id.clone(), rem_pid.clone());
        } else {
            remote.remove(&req.source_tab_id);
        }
    }

    // Move pane-keyed records.
    let from_key = make_pane_key(&req.source_tab_id, &req.leaf_id);
    let to_key = make_pane_key(&req.target_tab_id, &req.leaf_id);
    if let Some(inc) = &mut session.terminal_pty_incarnations_by_pane_key
        && let Some(val) = inc.remove(&from_key)
    {
        let stale = bound_pty.is_some() && bound_pty != pty_id;
        if !stale {
            inc.insert(to_key.clone(), val);
        }
    }
    if let Some(sleep) = &mut session.sleeping_agent_sessions_by_pane_key
        && let Some(mut val) = sleep.remove(&from_key)
    {
        if let Some(obj) = val.as_object_mut() {
            obj.insert("paneKey".to_owned(), Value::String(to_key.clone()));
            obj.insert("tabId".to_owned(), Value::String(req.target_tab_id.clone()));
        }
        sleep.insert(to_key, val);
    }

    advance_topology_revision(session, &req.worktree_id);
    TerminalLeafMoveResult::Moved { pty_id }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseSurfaceTarget {
    Tab { tab_id: String },
    Pane { tab_id: String, leaf_id: String },
}

/// Closes a tab or pane and records a closed-tab tombstone when a tab is removed.
/// Returns `true` if state changed.
pub fn close_leaf_or_tab(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    target: CloseSurfaceTarget,
    reason: &str,
    now_ms: i64,
) -> bool {
    match target {
        CloseSurfaceTarget::Tab { tab_id } => {
            let removed = session
                .tabs_by_worktree
                .get_mut(worktree_id)
                .map(|tabs| {
                    let before = tabs.len();
                    tabs.retain(|t| t.id != tab_id);
                    tabs.len() != before
                })
                .unwrap_or(false);
            let removed_layout = session.terminal_layouts_by_tab_id.remove(&tab_id).is_some();
            if let Some(remote) = &mut session.remote_session_ids_by_tab_id {
                remote.remove(&tab_id);
            }
            if removed || removed_layout {
                let mut map = session
                    .closed_terminal_tab_tombstones_by_tab_id
                    .take()
                    .unwrap_or_default();
                map.insert(
                    tab_id,
                    ClosedTerminalTabTombstone {
                        closed_at: now_ms,
                        worktree_id: worktree_id.to_owned(),
                        reason: Some(reason.to_owned()),
                    },
                );
                session.closed_terminal_tab_tombstones_by_tab_id =
                    Some(prune_closed_tab_tombstones(&map, now_ms));
                advance_topology_revision(session, worktree_id);
                true
            } else {
                false
            }
        }
        CloseSurfaceTarget::Pane { tab_id, leaf_id } => {
            let Some(layout) = session.terminal_layouts_by_tab_id.get_mut(&tab_id) else {
                return false;
            };
            let Some(root) = layout.root.take() else {
                return false;
            };
            if !root.contains_leaf(&leaf_id) {
                layout.root = Some(root);
                return false;
            }
            match root.remove_leaf(&leaf_id) {
                Some(rem_root) => {
                    if let Some(m) = &mut layout.pty_ids_by_leaf_id {
                        m.remove(&leaf_id);
                    }
                    if let Some(m) = &mut layout.titles_by_leaf_id {
                        m.remove(&leaf_id);
                    }
                    if layout.active_leaf_id.as_deref() == Some(leaf_id.as_str()) {
                        layout.active_leaf_id = Some(rem_root.first_leaf().to_owned());
                    }
                    if layout.expanded_leaf_id.as_deref() == Some(leaf_id.as_str()) {
                        layout.expanded_leaf_id = None;
                    }
                    layout.root = Some(rem_root);
                    advance_topology_revision(session, worktree_id);
                    true
                }
                None => close_leaf_or_tab(
                    session,
                    worktree_id,
                    CloseSurfaceTarget::Tab { tab_id },
                    reason,
                    now_ms,
                ),
            }
        }
    }
}

/// Durable SSH remote PTY lease row (`sshRemotePtyLeases`, excluding legacy-relay `bridgedPtyIds`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshRemotePtyLease {
    pub pty_id: String,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_id: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_kill: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Removes terminated SSH PTY lease tombstones (without `pendingKill`) that are no longer
/// referenced by any tab or layout across local and host session partitions.
pub fn prune_retired_ssh_pty_leases(
    leases: &mut Vec<SshRemotePtyLease>,
    target_id: &str,
    sessions: &[&PersistedWorkspaceSession],
) -> usize {
    let has_candidate = leases
        .iter()
        .any(|l| l.target_id == target_id && l.state == "terminated" && l.pending_kill.is_none());
    if !has_candidate {
        return 0;
    }
    let mut bound = HashSet::new();
    for session in sessions {
        for tabs in session.tabs_by_worktree.values() {
            for tab in tabs {
                if let Some(pid) = &tab.pty_id {
                    bound.insert(pid.as_str());
                }
            }
        }
        for layout in session.terminal_layouts_by_tab_id.values() {
            if let Some(map) = &layout.pty_ids_by_leaf_id {
                for pid in map.values() {
                    bound.insert(pid.as_str());
                }
            }
        }
    }
    let before = leases.len();
    leases.retain(|l| {
        let retired =
            l.target_id == target_id && l.state == "terminated" && l.pending_kill.is_none();
        !retired || bound.contains(l.pty_id.as_str())
    });
    before - leases.len()
}

/// Returns all tabs across `session` that currently contain `leaf_id` in their layout.
pub fn tabs_holding_leaf(session: &PersistedWorkspaceSession, leaf_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = session
        .terminal_layouts_by_tab_id
        .iter()
        .filter(|(_, lay)| lay.root.as_ref().is_some_and(|r| r.contains_leaf(leaf_id)))
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort();
    ids
}
