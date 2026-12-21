//! Session-tab and layout mutations (T29). Every mutation advances the worktree's topology
//! revision and leaves the session ready to persist in the same write as the catalog.
use crate::topology::{
    CloseSurfaceTarget, PersistedWorkspaceSession, TerminalLayoutSnapshot, TerminalTabRecord,
    advance_topology_revision, close_leaf_or_tab, has_closed_tab_record, normalize_terminal_layout,
};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq, Eq)]
pub enum TabRefusal {
    Duplicate,
    /// The tab was closed recently; the tombstone fences stale re-creation.
    Tombstoned,
    UnknownTab,
}

const ACTIVE_BY_WORKTREE: &str = "activeTabIdByWorktree";

fn tab_exists(session: &PersistedWorkspaceSession, worktree_id: &str, tab_id: &str) -> bool {
    session
        .tabs_by_worktree
        .get(worktree_id)
        .is_some_and(|tabs| tabs.iter().any(|t| t.id == tab_id))
}

pub fn set_active_tab(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    tab_id: &str,
) -> Result<(), TabRefusal> {
    if !tab_exists(session, worktree_id, tab_id) {
        return Err(TabRefusal::UnknownTab);
    }
    let map = session
        .extra
        .entry(ACTIVE_BY_WORKTREE.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(obj) = map.as_object_mut() {
        obj.insert(worktree_id.to_owned(), Value::String(tab_id.to_owned()));
    }
    if session.active_worktree_id.as_deref() == Some(worktree_id) {
        session.active_tab_id = Some(tab_id.to_owned());
    }
    Ok(())
}

pub fn create_tab(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    tab: TerminalTabRecord,
    layout: Option<TerminalLayoutSnapshot>,
    now_ms: i64,
) -> Result<(), TabRefusal> {
    if session
        .tabs_by_worktree
        .values()
        .flatten()
        .any(|t| t.id == tab.id)
    {
        return Err(TabRefusal::Duplicate);
    }
    if has_closed_tab_record(
        session.closed_terminal_tab_tombstones_by_tab_id.as_ref(),
        &tab.id,
        None,
        now_ms,
    ) {
        return Err(TabRefusal::Tombstoned);
    }
    let id = tab.id.clone();
    session
        .tabs_by_worktree
        .entry(worktree_id.to_owned())
        .or_default()
        .push(tab);
    if let Some(mut layout) = layout {
        normalize_terminal_layout(&mut layout);
        session
            .terminal_layouts_by_tab_id
            .insert(id.clone(), layout);
    }
    advance_topology_revision(session, worktree_id);
    set_active_tab(session, worktree_id, &id)
}

/// Listed tabs come first in the given order; unlisted tabs keep their relative order after.
pub fn reorder_tabs(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    order: &[String],
) -> bool {
    let Some(tabs) = session.tabs_by_worktree.get_mut(worktree_id) else {
        return false;
    };
    let before: Vec<String> = tabs.iter().map(|t| t.id.clone()).collect();
    let rank = |id: &str| order.iter().position(|o| o == id).unwrap_or(usize::MAX);
    tabs.sort_by_key(|t| rank(&t.id));
    let changed = before != tabs.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    if changed {
        advance_topology_revision(session, worktree_id);
    }
    changed
}

pub fn rename_tab(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    tab_id: &str,
    title: Option<String>,
) -> Result<bool, TabRefusal> {
    let tab = session
        .tabs_by_worktree
        .get_mut(worktree_id)
        .and_then(|tabs| tabs.iter_mut().find(|t| t.id == tab_id))
        .ok_or(TabRefusal::UnknownTab)?;
    if tab.title == title {
        return Ok(false);
    }
    tab.title = title;
    advance_topology_revision(session, worktree_id);
    Ok(true)
}

/// Replaces a tab's layout after normalizing it; returns whether the stored layout changed.
pub fn set_layout(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    tab_id: &str,
    mut layout: TerminalLayoutSnapshot,
) -> Result<bool, TabRefusal> {
    if !tab_exists(session, worktree_id, tab_id) {
        return Err(TabRefusal::UnknownTab);
    }
    normalize_terminal_layout(&mut layout);
    if session.terminal_layouts_by_tab_id.get(tab_id) == Some(&layout) {
        return Ok(false);
    }
    session
        .terminal_layouts_by_tab_id
        .insert(tab_id.to_owned(), layout);
    advance_topology_revision(session, worktree_id);
    Ok(true)
}

/// Closes every tab of a worktree (archive/delete). Returns how many tabs closed.
pub fn close_worktree_tabs(
    session: &mut PersistedWorkspaceSession,
    worktree_id: &str,
    reason: &str,
    now_ms: i64,
) -> usize {
    let ids: Vec<String> = session
        .tabs_by_worktree
        .get(worktree_id)
        .map(|tabs| tabs.iter().map(|t| t.id.clone()).collect())
        .unwrap_or_default();
    let closed = ids
        .into_iter()
        .filter(|id| {
            close_leaf_or_tab(
                session,
                worktree_id,
                CloseSurfaceTarget::Tab { tab_id: id.clone() },
                reason,
                now_ms,
            )
        })
        .count();
    if let Some(obj) = session
        .extra
        .get_mut(ACTIVE_BY_WORKTREE)
        .and_then(Value::as_object_mut)
    {
        obj.remove(worktree_id);
    }
    if session.active_worktree_id.as_deref() == Some(worktree_id) {
        session.active_tab_id = None;
    }
    closed
}
