//! `git status --porcelain=v2 -z --branch` parser. Ported from
//! `src/shared/git/status/git-status-porcelain-parser.ts`; records are NUL-terminated, so paths
//! arrive unquoted and a rename (`2`) carries its original path as the next record.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Submodule {
    pub commit_changed: bool,
    pub tracked_changes: bool,
    pub untracked_changes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: String,
    pub status: FileStatus,
    pub area: Area,
    pub old_path: Option<String>,
    pub index_oid: Option<String>,
    pub submodule: Option<Submodule>,
}

impl StatusEntry {
    fn bare(path: String, status: FileStatus, area: Area) -> Self {
        Self {
            path,
            status,
            area,
            old_path: None,
            index_oid: None,
            submodule: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusRecord {
    Entry(StatusEntry),
    /// Raw `u` row, left for the caller to resolve conflicts.
    Unmerged(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchMetadata {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub upstream_name: Option<String>,
    pub upstream_ahead_behind: Option<(u32, u32)>,
}

#[derive(Default)]
pub struct StatusParser {
    carry: Vec<u8>,
    pending_rename: Option<String>,
    count: usize,
    pub entries: Vec<StatusEntry>,
    pub ignored_paths: Vec<String>,
    pub unmerged_lines: Vec<String>,
    pub status_records: Vec<StatusRecord>,
    pub branch: BranchMetadata,
}

impl StatusParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Total changed-file entries seen, including any past the limit.
    pub fn status_length(&self) -> usize {
        self.count
    }

    /// Feed a chunk; carries a trailing partial record. Returns true past `limit`
    /// (callers then stop git); zero disables the cap.
    pub fn update(&mut self, chunk: &[u8], limit: usize) -> bool {
        self.carry.extend_from_slice(chunk);
        let buffer = std::mem::take(&mut self.carry);
        let mut start = 0;
        while let Some(rel) = buffer[start..].iter().position(|&b| b == 0) {
            let end = start + rel;
            self.parse_record(&String::from_utf8_lossy(&buffer[start..end]));
            start = end + 1;
            if limit != 0 && self.count > limit {
                return true;
            }
        }
        self.carry = buffer[start..].to_vec();
        false
    }

    /// Flush a final record without a trailing NUL.
    pub fn finish(&mut self) {
        if !self.carry.is_empty() {
            let tail = std::mem::take(&mut self.carry);
            self.parse_record(&String::from_utf8_lossy(&tail));
        }
        if let Some(line) = self.pending_rename.take() {
            self.push_changed(&line, None);
        }
    }

    /// `? dir/` rows a non `-uall` scan collapsed.
    pub fn untracked_directory_paths(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.area == Area::Untracked && e.path.ends_with('/'))
            .map(|e| e.path.clone())
            .collect()
    }

    /// Splice listed files over their `? dir/` rows, then reapply the cap as `-uall` would.
    pub fn expand_untracked_directories(
        &mut self,
        files_by_directory: &std::collections::HashMap<String, Vec<String>>,
        limit: usize,
    ) -> bool {
        let mut records = Vec::new();
        for record in std::mem::take(&mut self.status_records) {
            let files = match &record {
                StatusRecord::Entry(e) if e.area == Area::Untracked => {
                    files_by_directory.get(&e.path)
                }
                _ => None,
            };
            match files {
                None => records.push(record),
                Some(files) => records.extend(files.iter().map(|path| {
                    StatusRecord::Entry(StatusEntry::bare(
                        path.clone(),
                        FileStatus::Untracked,
                        Area::Untracked,
                    ))
                })),
            }
        }
        let exceeded = limit != 0 && records.len() > limit;
        if exceeded {
            records.truncate(limit + 1);
        }
        self.count = records.len();
        self.entries = records
            .iter()
            .filter_map(|r| match r {
                StatusRecord::Entry(e) => Some(e.clone()),
                StatusRecord::Unmerged(_) => None,
            })
            .collect();
        self.status_records = records;
        exceeded
    }

    fn parse_record(&mut self, record: &str) {
        if let Some(line) = self.pending_rename.take() {
            self.push_changed(&line, Some(record.to_owned()));
            return;
        }
        if record.is_empty() {
            return;
        }
        if let Some(rest) = record.strip_prefix("# branch.oid ") {
            self.branch.head = Some(rest.trim().to_owned());
        } else if let Some(rest) = record.strip_prefix("# branch.head ") {
            let head = rest.trim();
            self.branch.branch =
                (!head.is_empty() && head != "(detached)").then(|| format!("refs/heads/{head}"));
        } else if let Some(rest) = record.strip_prefix("# branch.upstream ") {
            let name = rest.trim();
            self.branch.upstream_name = (!name.is_empty()).then(|| name.to_owned());
        } else if let Some(rest) = record.strip_prefix("# branch.ab ") {
            self.branch.upstream_ahead_behind = parse_ahead_behind(rest);
        } else if record.starts_with("1 ") {
            self.push_changed(record, None);
        } else if record.starts_with("2 ") {
            self.pending_rename = Some(record.to_owned());
        } else if let Some(path) = record.strip_prefix("? ") {
            self.push(StatusEntry::bare(
                path.to_owned(),
                FileStatus::Untracked,
                Area::Untracked,
            ));
        } else if let Some(path) = record.strip_prefix("! ") {
            self.ignored_paths.push(path.to_owned());
        } else if record.starts_with("u ") {
            self.count += 1;
            self.unmerged_lines.push(record.to_owned());
            self.status_records
                .push(StatusRecord::Unmerged(record.to_owned()));
        }
    }

    /// `1 XY sub mH mI mW hH hI path` or `2 XY sub mH mI mW hH hI Xscore path` (+ orig path record).
    fn push_changed(&mut self, line: &str, old_path: Option<String>) {
        let is_rename = line.starts_with("2 ");
        let fields: Vec<&str> = line.splitn(if is_rename { 10 } else { 9 }, ' ').collect();
        let (Some(xy), Some(&path)) = (fields.get(1), fields.last()) else {
            return;
        };
        if fields.len() < if is_rename { 10 } else { 9 } || xy.len() < 2 {
            return;
        }
        let submodule_field = fields.get(2).copied();
        let index_oid = fields.get(7).map(|s| (*s).to_owned());
        let (index_char, worktree_char) = (xy.as_bytes()[0] as char, xy.as_bytes()[1] as char);
        for (ch, area) in [(index_char, Area::Staged), (worktree_char, Area::Unstaged)] {
            if ch == '.' {
                continue;
            }
            self.push(StatusEntry {
                path: path.to_owned(),
                status: parse_status_char(ch),
                area,
                old_path: old_path.clone(),
                index_oid: index_oid.clone(),
                submodule: parse_submodule(submodule_field, ch),
            });
        }
    }

    fn push(&mut self, entry: StatusEntry) {
        self.count += 1;
        self.entries.push(entry.clone());
        self.status_records.push(StatusRecord::Entry(entry));
    }
}

/// Parse a complete `status --porcelain=v2 -z --branch` output.
pub fn parse_status(stdout: &[u8]) -> StatusParser {
    let mut parser = StatusParser::new();
    parser.update(stdout, 0);
    parser.finish();
    parser
}

fn parse_ahead_behind(rest: &str) -> Option<(u32, u32)> {
    let (ahead, behind) = rest.strip_prefix('+')?.split_once(" -")?;
    Some((ahead.parse().ok()?, behind.parse().ok()?))
}

pub fn parse_status_char(ch: char) -> FileStatus {
    match ch {
        'A' => FileStatus::Added,
        'D' => FileStatus::Deleted,
        'R' => FileStatus::Renamed,
        'C' => FileStatus::Copied,
        _ => FileStatus::Modified,
    }
}

pub fn parse_submodule(field: Option<&str>, status_char: char) -> Option<Submodule> {
    let field = field.filter(|f| f.starts_with('S'))?;
    let at = |i: usize| field.as_bytes().get(i).copied();
    Some(Submodule {
        commit_changed: at(1) == Some(b'C') || (field == "S..." && status_char == 'M'),
        tracked_changes: at(2) == Some(b'M'),
        untracked_changes: at(3) == Some(b'U'),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn entry(path: &str, status: FileStatus, area: Area) -> StatusEntry {
        StatusEntry::bare(path.to_owned(), status, area)
    }

    // Fixtures below are the TS test fixtures with `\n` -> NUL and the rename TAB -> NUL (-z framing).

    #[test]
    fn parses_type_2_rename_records_with_old_path_in_next_record() {
        let parser =
            parse_status(b"2 R. N... 100644 100644 100644 aaaa bbbb R100 new.ts\0old.ts\0");
        assert_eq!(
            parser.entries,
            [StatusEntry {
                old_path: Some("old.ts".into()),
                index_oid: Some("bbbb".into()),
                ..entry("new.ts", FileStatus::Renamed, Area::Staged)
            }]
        );
    }

    #[test]
    fn puts_the_index_oid_on_both_rows_of_a_type_1_mm_record() {
        let parser = parse_status(b"1 MM N... 100644 100644 100644 aaaa bbbb dir/file name.ts\0");
        let with_oid = |area| StatusEntry {
            index_oid: Some("bbbb".into()),
            ..entry("dir/file name.ts", FileStatus::Modified, area)
        };
        assert_eq!(
            parser.entries,
            [with_oid(Area::Staged), with_oid(Area::Unstaged)]
        );
    }

    #[test]
    fn carries_a_partial_trailing_record_across_chunks() {
        let mut parser = StatusParser::new();
        parser.update(b"? partial", 0);
        parser.update(b"-name.txt\0", 0);
        parser.finish();
        assert_eq!(
            parser.entries,
            [entry(
                "partial-name.txt",
                FileStatus::Untracked,
                Area::Untracked
            )]
        );
    }

    #[test]
    fn carries_a_rename_split_between_its_two_records() {
        let mut parser = StatusParser::new();
        parser.update(b"2 R. N... 100644 100644 100644 a b R100 new.ts\0", 0);
        assert!(parser.entries.is_empty());
        parser.update(b"old.ts\0", 0);
        assert_eq!(parser.entries[0].old_path.as_deref(), Some("old.ts"));
    }

    #[test]
    fn preserves_deferred_conflicts_in_status_output_order() {
        let mut parser = StatusParser::new();
        parser.update(
            b"? before.ts\0u UU N... 100644 100644 100644 100644 aa bb cc conflict.ts\0? after.ts\0",
            0,
        );
        assert_eq!(
            parser.status_records,
            [
                StatusRecord::Entry(entry("before.ts", FileStatus::Untracked, Area::Untracked)),
                StatusRecord::Unmerged(
                    "u UU N... 100644 100644 100644 100644 aa bb cc conflict.ts".into()
                ),
                StatusRecord::Entry(entry("after.ts", FileStatus::Untracked, Area::Untracked)),
            ]
        );
    }

    #[test]
    fn splices_expanded_untracked_directories_and_cuts_at_the_limit_like_uall() {
        let mut parser = StatusParser::new();
        parser.update(
            b"1 .M N... 100644 100644 100644 aa bb tracked.ts\0? a/\0? b.txt\0? c/\0? d.txt\0",
            0,
        );
        parser.finish();
        let files = HashMap::from([
            ("a/".to_owned(), vec!["a/1".to_owned(), "a/x/2".to_owned()]),
            ("c/".to_owned(), vec!["c/3".to_owned(), "c/4".to_owned()]),
        ]);
        assert!(parser.expand_untracked_directories(&files, 5));
        assert_eq!(parser.status_length(), 6);
        let paths: Vec<&str> = parser.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["tracked.ts", "a/1", "a/x/2", "b.txt", "c/3", "c/4"]);
    }

    #[test]
    fn reads_branch_headers_and_stops_at_the_entry_limit() {
        let mut parser = StatusParser::new();
        let stopped = parser.update(
            b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0? a\0? b\0? c\0",
            2,
        );
        assert!(stopped);
        assert_eq!(parser.branch.branch.as_deref(), Some("refs/heads/main"));
        assert_eq!(parser.branch.upstream_ahead_behind, Some((2, 1)));
    }

    #[test]
    fn detached_head_clears_branch_and_submodule_flags_parse() {
        let parser =
            parse_status(b"# branch.head (detached)\x001 .M SCMU 160000 160000 160000 aa bb sub\0");
        assert_eq!(parser.branch.branch, None);
        assert_eq!(
            parser.entries[0].submodule,
            Some(Submodule {
                commit_changed: true,
                tracked_changes: true,
                untracked_changes: true
            })
        );
    }
}
