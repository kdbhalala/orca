//! Pure binary split-pane layout tree (horizontal/vertical split, resize, focus, close).

pub type PaneId = u64;

pub const MIN_SPLIT_RATIO: f32 = 0.12;
pub const MAX_SPLIT_RATIO: f32 = 0.88;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// Side-by-side panes (left | right).
    Horizontal,
    /// Stacked panes (top / bottom).
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct NormRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl NormRect {
    fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }
    fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }
}

/// Binary layout tree for split terminal panes.
#[derive(Clone, Debug, PartialEq)]
pub enum SplitNode {
    Leaf(PaneId),
    Split {
        axis: SplitAxis,
        /// Fraction occupied by `first` child, clamped to `[MIN_SPLIT_RATIO, MAX_SPLIT_RATIO]`.
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

/// Pure split-pane layout state.
#[derive(Clone, Debug)]
pub struct SplitLayout {
    pub root: SplitNode,
    pub focused: PaneId,
}

impl SplitLayout {
    #[must_use]
    pub const fn single(pane: PaneId) -> Self {
        Self {
            root: SplitNode::Leaf(pane),
            focused: pane,
        }
    }

    /// Split `target` along `axis`, placing `new_pane` as the second child.
    pub fn split_pane(&mut self, target: PaneId, axis: SplitAxis, new_pane: PaneId) -> bool {
        if split_node(&mut self.root, target, axis, new_pane) {
            self.focused = new_pane;
            true
        } else {
            false
        }
    }

    /// Remove `target` from the tree. Returns `Some(next_focused)` if closed,
    /// or `None` if `target` is missing or is the last remaining pane.
    pub fn close_pane(&mut self, target: PaneId) -> Option<PaneId> {
        let SplitNode::Split { .. } = self.root else {
            return None;
        };
        let mut next = self.root.clone();
        if !remove_node(&mut next, target) {
            return None;
        }
        self.root = next;
        let ids = self.pane_ids();
        if self.focused == target {
            self.focused = *ids.first()?;
        }
        Some(self.focused)
    }

    /// Set split ratio at `path` (sequence of `false`=first, `true`=second from root).
    pub fn set_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        let Some(node) = node_at_path_mut(&mut self.root, path) else {
            return false;
        };
        if let SplitNode::Split { ratio: slot, .. } = node {
            *slot = ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
            return true;
        }
        false
    }

    /// Read current split ratio at `path`.
    #[must_use]
    pub fn ratio_at(&self, path: &[bool]) -> Option<f32> {
        let mut cur = &self.root;
        for &go_second in path {
            match cur {
                SplitNode::Split { first, second, .. } => {
                    cur = if go_second { second } else { first };
                }
                SplitNode::Leaf(_) => return None,
            }
        }
        match cur {
            SplitNode::Split { ratio, .. } => Some(*ratio),
            SplitNode::Leaf(_) => None,
        }
    }

    #[must_use]
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        collect_ids(&self.root, &mut out);
        out
    }

    #[must_use]
    pub fn pane_count(&self) -> usize {
        self.pane_ids().len()
    }

    pub fn focus_next(&mut self) -> PaneId {
        let ids = self.pane_ids();
        if let Some(pos) = ids.iter().position(|&id| id == self.focused) {
            self.focused = ids[(pos + 1) % ids.len()];
        } else if let Some(&first) = ids.first() {
            self.focused = first;
        }
        self.focused
    }

    pub fn focus_prev(&mut self) -> PaneId {
        let ids = self.pane_ids();
        if let Some(pos) = ids.iter().position(|&id| id == self.focused) {
            self.focused = ids[(pos + ids.len() - 1) % ids.len()];
        } else if let Some(&first) = ids.first() {
            self.focused = first;
        }
        self.focused
    }

    /// Move focus to the nearest pane in `dir` using normalized geometric rects.
    pub fn focus_direction(&mut self, dir: FocusDirection) -> Option<PaneId> {
        let mut rects = Vec::new();
        collect_rects(
            &self.root,
            NormRect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            &mut rects,
        );
        let (_, cur) = rects.iter().copied().find(|&(id, _)| id == self.focused)?;

        let mut best: Option<(PaneId, f32)> = None;
        for (id, r) in rects {
            if id == self.focused {
                continue;
            }
            let (primary, secondary) = match dir {
                FocusDirection::Right => (r.cx() - cur.cx(), (r.cy() - cur.cy()).abs()),
                FocusDirection::Left => (cur.cx() - r.cx(), (r.cy() - cur.cy()).abs()),
                FocusDirection::Down => (r.cy() - cur.cy(), (r.cx() - cur.cx()).abs()),
                FocusDirection::Up => (cur.cy() - r.cy(), (r.cx() - cur.cx()).abs()),
            };
            if primary <= 0.001 {
                continue;
            }
            // Prefer panes aligned along the movement axis.
            let score = primary + secondary * 2.0;
            if best.is_none_or(|(_, best_score)| score < best_score) {
                best = Some((id, score));
            }
        }
        if let Some((next_id, _)) = best {
            self.focused = next_id;
            return Some(next_id);
        }
        None
    }
}

fn split_node(node: &mut SplitNode, target: PaneId, axis: SplitAxis, new_pane: PaneId) -> bool {
    match node {
        SplitNode::Leaf(id) if *id == target => {
            *node = SplitNode::Split {
                axis,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf(*id)),
                second: Box::new(SplitNode::Leaf(new_pane)),
            };
            true
        }
        SplitNode::Leaf(_) => false,
        SplitNode::Split { first, second, .. } => {
            split_node(first, target, axis, new_pane) || split_node(second, target, axis, new_pane)
        }
    }
}

fn remove_node(node: &mut SplitNode, target: PaneId) -> bool {
    let SplitNode::Split { first, second, .. } = node else {
        return false;
    };
    if matches!(**first, SplitNode::Leaf(id) if id == target) {
        *node = *second.clone();
        return true;
    }
    if matches!(**second, SplitNode::Leaf(id) if id == target) {
        *node = *first.clone();
        return true;
    }
    remove_node(first, target) || remove_node(second, target)
}

fn node_at_path_mut<'a>(node: &'a mut SplitNode, path: &[bool]) -> Option<&'a mut SplitNode> {
    let mut cur = node;
    for &go_second in path {
        cur = match cur {
            SplitNode::Split { first, second, .. } => {
                if go_second {
                    second
                } else {
                    first
                }
            }
            SplitNode::Leaf(_) => return None,
        };
    }
    Some(cur)
}

fn collect_ids(node: &SplitNode, out: &mut Vec<PaneId>) {
    match node {
        SplitNode::Leaf(id) => out.push(*id),
        SplitNode::Split { first, second, .. } => {
            collect_ids(first, out);
            collect_ids(second, out);
        }
    }
}

fn collect_rects(node: &SplitNode, rect: NormRect, out: &mut Vec<(PaneId, NormRect)>) {
    match node {
        SplitNode::Leaf(id) => out.push((*id, rect)),
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => match axis {
            SplitAxis::Horizontal => {
                let w1 = rect.w * *ratio;
                collect_rects(first, NormRect { w: w1, ..rect }, out);
                collect_rects(
                    second,
                    NormRect {
                        x: rect.x + w1,
                        w: rect.w - w1,
                        ..rect
                    },
                    out,
                );
            }
            SplitAxis::Vertical => {
                let h1 = rect.h * *ratio;
                collect_rects(first, NormRect { h: h1, ..rect }, out);
                collect_rects(
                    second,
                    NormRect {
                        y: rect.y + h1,
                        h: rect.h - h1,
                        ..rect
                    },
                    out,
                );
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_layout_split_resize_focus_and_close() {
        let mut layout = SplitLayout::single(1);
        assert_eq!(layout.pane_count(), 1);
        assert_eq!(layout.close_pane(1), None);

        assert!(layout.split_pane(1, SplitAxis::Horizontal, 2));
        assert_eq!(layout.focused, 2);
        assert_eq!(layout.pane_ids(), vec![1, 2]);
        assert_eq!(layout.focus_direction(FocusDirection::Left), Some(1));
        assert_eq!(layout.focus_direction(FocusDirection::Right), Some(2));

        // Nested vertical split: [1 | (2 / 3)].
        assert!(layout.split_pane(2, SplitAxis::Vertical, 3));
        assert_eq!(layout.pane_ids(), vec![1, 2, 3]);
        assert_eq!(layout.focus_direction(FocusDirection::Up), Some(2));
        assert_eq!(layout.focus_direction(FocusDirection::Down), Some(3));
        assert_eq!(layout.focus_direction(FocusDirection::Left), Some(1));

        assert!(layout.set_ratio(&[], 0.99));
        assert_eq!(layout.ratio_at(&[]), Some(MAX_SPLIT_RATIO));
        assert!(layout.set_ratio(&[], 0.01));
        assert_eq!(layout.ratio_at(&[]), Some(MIN_SPLIT_RATIO));

        assert!(layout.close_pane(2).is_some());
        assert_eq!(layout.pane_ids(), vec![1, 3]);
        assert_eq!(layout.focus_next(), 3);
        assert_eq!(layout.focus_prev(), 1);
    }
}
