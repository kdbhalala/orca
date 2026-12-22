//! Pure tab-group state, binary split tree, reorder, close successor, and
//! drop-zone resolution matching `src/renderer/src/components/tab-group/drag/tab-drop-zone.ts`.

use std::collections::HashMap;

use gpui::SharedString;
use orca_terminal_view::SplitAxis;
use orca_terminal_view::split_layout::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO};

pub type GroupId = u64;
pub type TabId = u64;

/// Tab content kind shown in pill tabs and drag previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkbenchTabKind {
    Terminal,
    Editor,
    Chat,
    Browser,
}

/// Tab record stored inside a [`TabGroupState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkbenchTab {
    pub id: TabId,
    pub workspace_id: SharedString,
    pub title: SharedString,
    pub kind: WorkbenchTabKind,
    pub dirty: bool,
    pub pinned: bool,
    pub has_activity: bool,
}

/// Drop zone matching `src/renderer/src/components/tab-group/drag/tab-drag-data.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabDropZone {
    Center,
    Left,
    Right,
    Up,
    Down,
}

impl TabDropZone {
    #[must_use]
    pub const fn split_axis(self) -> Option<(SplitAxis, bool)> {
        match self {
            Self::Center => None,
            Self::Left => Some((SplitAxis::Horizontal, true)),
            Self::Right => Some((SplitAxis::Horizontal, false)),
            Self::Up => Some((SplitAxis::Vertical, true)),
            Self::Down => Some((SplitAxis::Vertical, false)),
        }
    }
}

/// Pixel rect used by drop-zone geometry resolution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

// Mirrors `TAB_STRIP_PULL_OUT_PX` in `tab-drop-zone.ts`.
const TAB_STRIP_PULL_OUT_PX: f32 = 18.0;

/// Resolves center vs split drop zone matching `resolveDropZone` in `tab-drop-zone.ts`.
#[must_use]
pub fn resolve_drop_zone(rect: ZoneRect, x: f32, y: f32) -> TabDropZone {
    let local_x = x - rect.left;
    let local_y = y - rect.top;
    let edge_w = rect.width * 0.1;
    let edge_h = rect.height * 0.1;
    let split_w = rect.width / 3.0;

    if local_x > edge_w
        && local_x < rect.width - edge_w
        && local_y > edge_h
        && local_y < rect.height - edge_h
    {
        return TabDropZone::Center;
    }

    if local_x < split_w {
        return TabDropZone::Left;
    }
    if local_x > split_w * 2.0 {
        return TabDropZone::Right;
    }
    if local_y < rect.height * 0.5 {
        TabDropZone::Up
    } else {
        TabDropZone::Down
    }
}

/// Outer edge band of a split group body where drags open another split.
/// Mirrors `resolvePaneColumnEdgeZone` in `tab-drop-zone.ts`.
#[must_use]
pub fn resolve_pane_column_edge_zone(
    panel_rect: ZoneRect,
    body_rect: ZoneRect,
    x: f32,
    y: f32,
    is_drag_source_pane: bool,
) -> Option<TabDropZone> {
    let split_zone_top = body_rect.top
        + if is_drag_source_pane {
            TAB_STRIP_PULL_OUT_PX
        } else {
            0.0
        };
    if y < split_zone_top || body_rect.height <= 0.0 {
        return None;
    }

    let local_x = x - panel_rect.left;
    let horizontal_edge = panel_rect.width * 0.2;
    if local_x < horizontal_edge {
        return Some(TabDropZone::Left);
    }
    if local_x > panel_rect.width - horizontal_edge {
        return Some(TabDropZone::Right);
    }

    let body_local_y = y - body_rect.top;
    let vertical_edge = body_rect.height * 0.2;
    if body_local_y < vertical_edge {
        return Some(TabDropZone::Up);
    }
    if body_local_y > body_rect.height - vertical_edge {
        return Some(TabDropZone::Down);
    }
    None
}

/// Single tab group holding an ordered list of tabs and an active tab ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabGroupState {
    pub id: GroupId,
    pub tabs: Vec<WorkbenchTab>,
    pub active_tab_id: Option<TabId>,
}

impl TabGroupState {
    #[must_use]
    pub fn new(id: GroupId, tabs: Vec<WorkbenchTab>) -> Self {
        let active_tab_id = tabs.first().map(|t| t.id);
        Self {
            id,
            tabs,
            active_tab_id,
        }
    }

    #[must_use]
    pub fn active_tab(&self) -> Option<&WorkbenchTab> {
        let active = self.active_tab_id?;
        self.tabs.iter().find(|t| t.id == active)
    }

    pub fn activate(&mut self, tab_id: TabId) -> bool {
        if self.tabs.iter().any(|t| t.id == tab_id) {
            self.active_tab_id = Some(tab_id);
            true
        } else {
            false
        }
    }

    /// Reorders `tab_id` to `target_index`, keeping pinned tabs grouped first.
    pub fn reorder_tab(&mut self, tab_id: TabId, target_index: usize) -> bool {
        let Some(from_idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        let tab = self.tabs.remove(from_idx);
        let pinned_count = self.tabs.iter().filter(|t| t.pinned).count();
        let bounded = if tab.pinned {
            target_index.min(pinned_count)
        } else {
            target_index.max(pinned_count).min(self.tabs.len())
        };
        self.tabs.insert(bounded, tab);
        true
    }

    /// Removes `tab_id` and selects a sensible successor if it was active.
    pub fn close_tab(&mut self, tab_id: TabId) -> Option<WorkbenchTab> {
        let idx = self.tabs.iter().position(|t| t.id == tab_id)?;
        let removed = self.tabs.remove(idx);
        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self
                .tabs
                .get(idx)
                .or_else(|| self.tabs.get(idx.saturating_sub(1)))
                .map(|t| t.id);
        }
        Some(removed)
    }

    pub fn insert_tab(&mut self, tab: WorkbenchTab, at_index: Option<usize>) {
        let tab_id = tab.id;
        let pinned_count = self.tabs.iter().filter(|t| t.pinned).count();
        let idx = match at_index {
            Some(i) if tab.pinned => i.min(pinned_count),
            Some(i) => i.max(pinned_count).min(self.tabs.len()),
            None if tab.pinned => pinned_count,
            None => self.tabs.len(),
        };
        self.tabs.insert(idx, tab);
        self.active_tab_id = Some(tab_id);
    }
}

/// Binary layout tree for pane groups.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupSplitNode {
    Leaf(GroupId),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<GroupSplitNode>,
        second: Box<GroupSplitNode>,
    },
}

/// Active tab drag state shared across tab bars and drop overlays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTabDrag {
    pub source_group_id: GroupId,
    pub tab_id: TabId,
    pub hover_group_id: Option<GroupId>,
    pub hover_insert_index: Option<usize>,
    pub hover_zone: Option<TabDropZone>,
}

/// Complete multi-group pane layout model.
#[derive(Clone, Debug)]
pub struct TabGroupLayout {
    pub root: GroupSplitNode,
    pub groups: HashMap<GroupId, TabGroupState>,
    pub focused_group_id: GroupId,
    next_group_id: GroupId,
    next_tab_id: TabId,
}

impl TabGroupLayout {
    #[must_use]
    pub fn single(tabs: Vec<WorkbenchTab>) -> Self {
        let next_tab_id = tabs.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        let mut groups = HashMap::new();
        groups.insert(1, TabGroupState::new(1, tabs));
        Self {
            root: GroupSplitNode::Leaf(1),
            groups,
            focused_group_id: 1,
            next_group_id: 2,
            next_tab_id,
        }
    }

    #[must_use]
    pub fn demo() -> Self {
        let mut layout = Self::single(vec![
            WorkbenchTab {
                id: 1,
                workspace_id: "ws-t74a".into(),
                title: "Shell".into(),
                kind: WorkbenchTabKind::Terminal,
                dirty: false,
                pinned: true,
                has_activity: false,
            },
            WorkbenchTab {
                id: 2,
                workspace_id: "ws-t74a".into(),
                title: "cargo test".into(),
                kind: WorkbenchTabKind::Terminal,
                dirty: false,
                pinned: false,
                has_activity: true,
            },
            WorkbenchTab {
                id: 3,
                workspace_id: "ws-t74a".into(),
                title: "sidebar.rs".into(),
                kind: WorkbenchTabKind::Editor,
                dirty: true,
                pinned: false,
                has_activity: false,
            },
        ]);
        let _ = layout.split_group_with_tab(
            1,
            SplitAxis::Horizontal,
            false,
            WorkbenchTab {
                id: 4,
                workspace_id: "ws-t74a".into(),
                title: "tab_bar.rs".into(),
                kind: WorkbenchTabKind::Editor,
                dirty: true,
                pinned: false,
                has_activity: false,
            },
        );
        layout.focused_group_id = 1;
        layout.next_tab_id = 5;
        layout
    }

    pub fn add_tab(
        &mut self,
        group_id: GroupId,
        workspace_id: SharedString,
        title: SharedString,
        kind: WorkbenchTabKind,
    ) -> TabId {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.insert_tab(
                WorkbenchTab {
                    id,
                    workspace_id,
                    title,
                    kind,
                    dirty: false,
                    pinned: false,
                    has_activity: false,
                },
                None,
            );
            self.focused_group_id = group_id;
        }
        id
    }

    pub fn close_tab(&mut self, group_id: GroupId, tab_id: TabId) -> bool {
        let Some(group) = self.groups.get_mut(&group_id) else {
            return false;
        };
        if group.close_tab(tab_id).is_none() {
            return false;
        }
        if group.tabs.is_empty() && self.groups.len() > 1 {
            self.close_group(group_id);
        }
        true
    }

    pub fn reorder_tab(&mut self, group_id: GroupId, tab_id: TabId, target_index: usize) -> bool {
        self.groups
            .get_mut(&group_id)
            .is_some_and(|g| g.reorder_tab(tab_id, target_index))
    }

    /// Splits `target_group_id` along `axis` with a brand-new group holding `tab`.
    pub fn split_group_with_tab(
        &mut self,
        target_group_id: GroupId,
        axis: SplitAxis,
        insert_before: bool,
        tab: WorkbenchTab,
    ) -> Option<GroupId> {
        let new_id = self.next_group_id;
        if !split_group_node(&mut self.root, target_group_id, axis, insert_before, new_id) {
            return None;
        }
        self.next_group_id += 1;
        self.groups
            .insert(new_id, TabGroupState::new(new_id, vec![tab]));
        self.focused_group_id = new_id;
        Some(new_id)
    }

    /// Moves a tab onto a target group according to a resolved [`TabDropZone`].
    /// `Center` merges the tab into the target strip; edge zones create a split group.
    pub fn drop_tab(
        &mut self,
        source_group_id: GroupId,
        tab_id: TabId,
        target_group_id: GroupId,
        zone: TabDropZone,
    ) -> bool {
        let Some(source) = self.groups.get(&source_group_id) else {
            return false;
        };
        // Cannot split a single-tab group against itself.
        if source_group_id == target_group_id
            && source.tabs.len() <= 1
            && zone != TabDropZone::Center
        {
            return false;
        }
        if !self.groups.contains_key(&target_group_id) {
            return false;
        }
        if source_group_id == target_group_id && zone == TabDropZone::Center {
            return false;
        }
        let Some(removed) = self
            .groups
            .get_mut(&source_group_id)
            .and_then(|g| g.close_tab(tab_id))
        else {
            return false;
        };

        let result = match zone.split_axis() {
            None => {
                if let Some(target) = self.groups.get_mut(&target_group_id) {
                    target.insert_tab(removed, None);
                    self.focused_group_id = target_group_id;
                    true
                } else {
                    false
                }
            }
            Some((axis, insert_before)) => self
                .split_group_with_tab(target_group_id, axis, insert_before, removed)
                .is_some(),
        };

        if result
            && self
                .groups
                .get(&source_group_id)
                .is_some_and(|g| g.tabs.is_empty())
            && self.groups.len() > 1
        {
            self.close_group(source_group_id);
        }
        result
    }

    pub fn set_split_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        let mut cur = &mut self.root;
        for &go_second in path {
            cur = match cur {
                GroupSplitNode::Split { first, second, .. } => {
                    if go_second {
                        second
                    } else {
                        first
                    }
                }
                GroupSplitNode::Leaf(_) => return false,
            };
        }
        if let GroupSplitNode::Split { ratio: slot, .. } = cur {
            *slot = ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn group_ids(&self) -> Vec<GroupId> {
        let mut out = Vec::new();
        collect_group_ids(&self.root, &mut out);
        out
    }

    #[must_use]
    pub fn has_split_groups(&self) -> bool {
        matches!(self.root, GroupSplitNode::Split { .. })
    }

    fn close_group(&mut self, group_id: GroupId) {
        if !remove_group_node(&mut self.root, group_id) {
            return;
        }
        self.groups.remove(&group_id);
        if self.focused_group_id == group_id
            && let Some(first) = self.group_ids().into_iter().next()
        {
            self.focused_group_id = first;
        }
    }
}

fn split_group_node(
    node: &mut GroupSplitNode,
    target: GroupId,
    axis: SplitAxis,
    insert_before: bool,
    new_id: GroupId,
) -> bool {
    match node {
        GroupSplitNode::Leaf(id) if *id == target => {
            let existing = Box::new(GroupSplitNode::Leaf(*id));
            let added = Box::new(GroupSplitNode::Leaf(new_id));
            let (first, second) = if insert_before {
                (added, existing)
            } else {
                (existing, added)
            };
            *node = GroupSplitNode::Split {
                axis,
                ratio: 0.5,
                first,
                second,
            };
            true
        }
        GroupSplitNode::Leaf(_) => false,
        GroupSplitNode::Split { first, second, .. } => {
            split_group_node(first, target, axis, insert_before, new_id)
                || split_group_node(second, target, axis, insert_before, new_id)
        }
    }
}

fn remove_group_node(node: &mut GroupSplitNode, target: GroupId) -> bool {
    let GroupSplitNode::Split { first, second, .. } = node else {
        return false;
    };
    if matches!(**first, GroupSplitNode::Leaf(id) if id == target) {
        *node = *second.clone();
        return true;
    }
    if matches!(**second, GroupSplitNode::Leaf(id) if id == target) {
        *node = *first.clone();
        return true;
    }
    remove_group_node(first, target) || remove_group_node(second, target)
}

fn collect_group_ids(node: &GroupSplitNode, out: &mut Vec<GroupId>) {
    match node {
        GroupSplitNode::Leaf(id) => out.push(*id),
        GroupSplitNode::Split { first, second, .. } => {
            collect_group_ids(first, out);
            collect_group_ids(second, out);
        }
    }
}
