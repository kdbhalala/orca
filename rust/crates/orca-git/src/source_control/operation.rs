//! The merge, rebase, cherry-pick or revert that Git has paused, read as today's Orca reads it.
use super::Operation;
use std::path::Path;

/// The same order for hosts where the Git directory is only reachable through a shell.
pub const PROBE: &str = "d=$(git rev-parse --git-dir) || exit 0; \
if [ -e \"$d/MERGE_HEAD\" ]; then echo merge; \
elif [ -d \"$d/rebase-merge\" ]; then echo rebase; \
elif [ -d \"$d/rebase-apply\" ]; then [ -e \"$d/rebase-apply/applying\" ] || echo rebase; \
elif [ -e \"$d/CHERRY_PICK_HEAD\" ]; then echo cherry-pick; \
elif [ -e \"$d/REVERT_HEAD\" ]; then echo revert; \
elif [ -f \"$d/sequencer/todo\" ]; then read -r c _ < \"$d/sequencer/todo\"; \
case $c in pick|p) echo cherry-pick;; revert) echo revert;; esac; fi";

impl Operation {
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Merge, Self::Rebase, Self::CherryPick, Self::Revert]
            .into_iter()
            .find(|op| op.name() == name.trim())
    }
}

pub fn in_progress(git_dir: &Path) -> Option<Operation> {
    let has = |name: &str| git_dir.join(name).exists();
    if has("MERGE_HEAD") {
        Some(Operation::Merge)
    } else if has("rebase-merge") {
        Some(Operation::Rebase)
    } else if has("rebase-apply") {
        // `git am` shares this directory and marks itself with `applying`.
        (!has("rebase-apply/applying")).then_some(Operation::Rebase)
    } else if has("CHERRY_PICK_HEAD") {
        Some(Operation::CherryPick)
    } else if has("REVERT_HEAD") {
        Some(Operation::Revert)
    } else {
        // A sequence paused without its *_HEAD marker.
        let todo = std::fs::read_to_string(git_dir.join("sequencer/todo")).ok()?;
        match todo.split_whitespace().next()? {
            "pick" | "p" => Some(Operation::CherryPick),
            "revert" => Some(Operation::Revert),
            _ => None,
        }
    }
}
