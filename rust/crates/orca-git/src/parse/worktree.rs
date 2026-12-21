//! `git worktree list --porcelain [-z]` parser. Port of `git-worktree-porcelain-parser.ts`.
//! `-z` needs Git 2.36; older Git uses line mode, where locked/prunable reasons may be C-quoted.

use super::decode_cquoted_path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub path: String,
    pub head: String,
    pub branch: String,
    pub is_bare: bool,
    pub is_sparse: bool,
    pub locked: bool,
    pub lock_reason: String,
    pub prunable: bool,
    pub prunable_reason: String,
    /// `git worktree list` always emits the main working tree first.
    pub is_main_worktree: bool,
}

pub fn parse_worktree_list(output: &[u8], nul_delimited: bool) -> Vec<WorktreeInfo> {
    let text = String::from_utf8_lossy(output);
    let blocks = if nul_delimited && text.contains('\0') {
        split_nul(&text)
    } else {
        split_lines(&text)
    };
    let mut worktrees: Vec<WorktreeInfo> = Vec::new();
    for lines in blocks {
        let mut info = WorktreeInfo::default();
        for line in lines {
            if let Some(v) = line.strip_prefix("worktree ") {
                info.path = v.to_owned();
            } else if let Some(v) = line.strip_prefix("HEAD ") {
                info.head = v.to_owned();
            } else if let Some(v) = line.strip_prefix("branch ") {
                info.branch = v.to_owned();
            } else if line == "bare" {
                info.is_bare = true;
            } else if line == "sparse" {
                info.is_sparse = true;
            } else if line == "locked" || line.starts_with("locked ") {
                info.locked = true;
                info.lock_reason = reason(&line["locked".len()..], nul_delimited);
            } else if line == "prunable" || line.starts_with("prunable ") {
                // Git 2.31+ marks missing-directory registrations; ignoring this shows stale worktrees as live (#8389).
                info.prunable = true;
                info.prunable_reason = reason(&line["prunable".len()..], nul_delimited);
            }
        }
        if !info.path.is_empty() {
            info.is_main_worktree = worktrees.is_empty();
            worktrees.push(info);
        }
    }
    worktrees
}

fn reason(raw: &str, nul_delimited: bool) -> String {
    let raw = raw.trim();
    if nul_delimited {
        raw.to_owned()
    } else {
        decode_cquoted_path(raw)
    }
}

fn split_lines(text: &str) -> Vec<Vec<String>> {
    let mut blocks = vec![Vec::new()];
    for line in text.lines() {
        if line.trim().is_empty() {
            blocks.push(Vec::new());
        } else if let Some(block) = blocks.last_mut() {
            block.push(line.trim_end().to_owned());
        }
    }
    blocks.retain(|b| !b.is_empty());
    blocks
}

fn split_nul(text: &str) -> Vec<Vec<String>> {
    let mut blocks = Vec::new();
    let mut current = Vec::new();
    for field in text.split('\0') {
        if field.is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(field.to_owned());
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nul_output_with_branch_lock_and_prunable() {
        let out = b"worktree /repo\0HEAD aaa\0branch refs/heads/main\0\0\
worktree /wt/feat\0HEAD bbb\0branch refs/heads/feat\0locked in use: a b\0\0\
worktree /wt/gone\0HEAD ccc\0detached\0prunable gitdir file points to non-existent location\0\0";
        let list = parse_worktree_list(out, true);
        assert_eq!(list.len(), 3);
        assert!(list[0].is_main_worktree && !list[1].is_main_worktree);
        assert_eq!(list[0].branch, "refs/heads/main");
        assert!(list[1].locked);
        assert_eq!(list[1].lock_reason, "in use: a b");
        assert!(list[2].prunable);
        assert_eq!(list[2].branch, "");
        assert!(list[2].prunable_reason.starts_with("gitdir file"));
    }

    #[test]
    fn parses_line_output_and_decodes_quoted_reasons() {
        let out = b"worktree /repo\nHEAD aaa\nbare\n\nworktree /wt/x\nHEAD bbb\nlocked \"caf\\303\\251\"\nsparse\n";
        let list = parse_worktree_list(out, false);
        assert!(list[0].is_bare);
        assert_eq!(list[1].lock_reason, "café");
        assert!(list[1].is_sparse);
    }

    #[test]
    fn keeps_a_bare_locked_flag_without_reason() {
        let list = parse_worktree_list(b"worktree /a\0HEAD x\0locked\0\0", true);
        assert!(list[0].locked);
        assert_eq!(list[0].lock_reason, "");
    }

    #[test]
    fn nul_mode_falls_back_to_lines_for_output_without_nul() {
        let list = parse_worktree_list(b"worktree /a\nHEAD x\n\nworktree /b\nHEAD y\n", true);
        assert_eq!(list.len(), 2);
        assert!(!list[1].is_main_worktree);
    }

    #[test]
    fn preserves_newlines_in_linked_worktree_paths() {
        let list = parse_worktree_list(
            b"worktree /repo\0\0worktree /review\nworkspace\0branch refs/heads/feature\0\0",
            true,
        );
        assert_eq!(list[1].path, "/review\nworkspace");
        assert_eq!(list[1].branch, "refs/heads/feature");
    }

    #[test]
    fn empty_output_is_empty() {
        assert!(parse_worktree_list(b"", true).is_empty());
    }
}
