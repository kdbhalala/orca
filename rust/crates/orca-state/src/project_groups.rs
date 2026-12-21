//! Project group CRUD, ordering, icons and collapse state (T30). Pure functions over the
//! persisted `projectGroups` list; list order is the display order among siblings.
use orca_core::models::workspace::ProjectGroup;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub enum GroupRefusal {
    EmptyName,
    DuplicateId,
    NotFound,
    /// Parent missing, or the move would make a group its own ancestor.
    InvalidParent,
}

type Outcome<T> = std::result::Result<T, GroupRefusal>;

fn index_of(groups: &[ProjectGroup], id: &str) -> Outcome<usize> {
    groups
        .iter()
        .position(|g| g.id == id)
        .ok_or(GroupRefusal::NotFound)
}

fn is_ancestor<'a>(groups: &'a [ProjectGroup], ancestor: &str, mut node: Option<&'a str>) -> bool {
    let mut hops = 0;
    while let Some(id) = node {
        if id == ancestor {
            return true;
        }
        hops += 1;
        if hops > groups.len() {
            return true; // existing cycle: refuse rather than loop
        }
        node = groups
            .iter()
            .find(|g| g.id == id)
            .and_then(|g| g.parent_group_id.as_deref());
    }
    false
}

pub fn create_group(
    groups: &mut Vec<ProjectGroup>,
    id: &str,
    name: &str,
    parent_group_id: Option<&str>,
    created_from: &str,
) -> Outcome<()> {
    if name.trim().is_empty() {
        return Err(GroupRefusal::EmptyName);
    }
    if groups.iter().any(|g| g.id == id) {
        return Err(GroupRefusal::DuplicateId);
    }
    if parent_group_id.is_some_and(|p| groups.iter().all(|g| g.id != p)) {
        return Err(GroupRefusal::InvalidParent);
    }
    groups.push(ProjectGroup {
        id: id.to_owned(),
        name: name.trim().to_owned(),
        parent_path: None,
        parent_group_id: parent_group_id.map(str::to_owned),
        created_from: created_from.to_owned(),
        is_collapsed: false,
        extra: BTreeMap::new(),
    });
    Ok(())
}

pub fn rename_group(groups: &mut [ProjectGroup], id: &str, name: &str) -> Outcome<()> {
    if name.trim().is_empty() {
        return Err(GroupRefusal::EmptyName);
    }
    let i = index_of(groups, id)?;
    groups[i].name = name.trim().to_owned();
    Ok(())
}

pub fn set_collapsed(groups: &mut [ProjectGroup], id: &str, collapsed: bool) -> Outcome<()> {
    let i = index_of(groups, id)?;
    groups[i].is_collapsed = collapsed;
    Ok(())
}

/// `None` clears the icon.
pub fn set_icon(groups: &mut [ProjectGroup], id: &str, icon: Option<&str>) -> Outcome<()> {
    let i = index_of(groups, id)?;
    match icon {
        Some(v) => groups[i]
            .extra
            .insert("icon".into(), Value::String(v.into())),
        None => groups[i].extra.remove("icon"),
    };
    Ok(())
}

pub fn move_group(groups: &mut [ProjectGroup], id: &str, new_parent: Option<&str>) -> Outcome<()> {
    let i = index_of(groups, id)?;
    if let Some(p) = new_parent
        && (groups.iter().all(|g| g.id != p) || is_ancestor(groups, id, Some(p)))
    {
        return Err(GroupRefusal::InvalidParent);
    }
    groups[i].parent_group_id = new_parent.map(str::to_owned);
    Ok(())
}

/// Places `id` immediately before `before` (or last among all groups when `None`).
pub fn reorder_group(
    groups: &mut Vec<ProjectGroup>,
    id: &str,
    before: Option<&str>,
) -> Outcome<()> {
    let from = index_of(groups, id)?;
    let group = groups.remove(from);
    let to = match before {
        Some(b) => match groups.iter().position(|g| g.id == b) {
            Some(i) => i,
            None => {
                groups.insert(from, group);
                return Err(GroupRefusal::NotFound);
            }
        },
        None => groups.len(),
    };
    groups.insert(to, group);
    Ok(())
}

/// Deletes a group; its child groups move up to the deleted group's parent.
/// Returns the IDs of re-parented children.
pub fn delete_group(groups: &mut Vec<ProjectGroup>, id: &str) -> Outcome<Vec<String>> {
    let i = index_of(groups, id)?;
    let removed = groups.remove(i);
    let mut moved = Vec::new();
    for g in groups.iter_mut() {
        if g.parent_group_id.as_deref() == Some(id) {
            g.parent_group_id.clone_from(&removed.parent_group_id);
            moved.push(g.id.clone());
        }
    }
    Ok(moved)
}
