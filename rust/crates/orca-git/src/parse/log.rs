//! Log metadata parser. Port of `src/shared/git/history/git-history-log-parser.ts`.

const DECORATION_SEPARATOR: &str = "\x1f";
const LEGACY_DECORATION_SEPARATOR: &str = ", ";

/// Git <2.43 echoes `%(decorate:...)` with exit 0, so `%D` is the fallback. Both need `--decorate=full`.
pub const COMMIT_FORMAT: &str =
    "%H%n%aN%n%aE%n%at%n%ct%n%P%n%(decorate:prefix=,suffix=,separator=%x1f)%n%D%n%B";

const UNEXPANDED_DECORATE: &str = "%(decorate:prefix=,suffix=,separator=\x1f)";

/// Args for `git log` with metadata only. Always bounded by `--max-count` (git-workflow scan rules).
pub fn log_args(max_count: usize, revision: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "log".to_owned(),
        "-z".to_owned(),
        "--decorate=full".to_owned(),
        "--encoding=UTF-8".to_owned(),
        "--no-patch".to_owned(),
        format!("--max-count={max_count}"),
        format!("--format={COMMIT_FORMAT}"),
    ];
    if let Some(rev) = revision {
        args.push("--end-of-options".to_owned());
        args.push(rev.to_owned());
        args.push("--".to_owned());
    }
    args
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefCategory {
    Branches,
    RemoteBranches,
    Tags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRef {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub category: RefCategory,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogStatistics {
    pub files: u32,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogItem {
    pub id: String,
    pub parent_ids: Vec<String>,
    pub subject: String,
    pub message: String,
    pub author: Option<String>,
    pub author_email: Option<String>,
    pub display_id: String,
    pub timestamp_ms: Option<i64>,
    pub references: Vec<LogRef>,
    pub statistics: Option<LogStatistics>,
}

fn commit_subject(message: &str) -> String {
    let first = message.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        "(no commit message)".into()
    } else {
        first.to_owned()
    }
}

fn parse_decoration_refs(raw: &str, revision: &str, separator: &str) -> Vec<LogRef> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let make = |id: &str, name: &str, category| LogRef {
        id: id.to_owned(),
        name: name.to_owned(),
        revision: revision.to_owned(),
        category,
    };
    let mut refs = Vec::new();
    for part in raw.split(separator) {
        let part = part.trim();
        let is_remote_head = part
            .strip_prefix("refs/remotes/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(_, tail)| tail == "HEAD" || tail.starts_with("HEAD "));
        if part.is_empty() || part == "HEAD" || is_remote_head {
            continue;
        }
        if let Some(name) = part.strip_prefix("HEAD -> refs/heads/") {
            refs.push(make(&part["HEAD -> ".len()..], name, RefCategory::Branches));
        } else if let Some(name) = part.strip_prefix("refs/heads/") {
            refs.push(make(part, name, RefCategory::Branches));
        } else if let Some(name) = part.strip_prefix("refs/remotes/") {
            refs.push(make(part, name, RefCategory::RemoteBranches));
        } else if let Some(name) = part.strip_prefix("tag: refs/tags/") {
            refs.push(make(&part["tag: ".len()..], name, RefCategory::Tags));
        }
    }
    refs.sort_by(|a, b| {
        category_order(a)
            .cmp(&category_order(b))
            .then_with(|| a.name.cmp(&b.name))
    });
    refs
}

fn category_order(r: &LogRef) -> u8 {
    match r.category {
        RefCategory::Branches => 1,
        RefCategory::RemoteBranches => 2,
        RefCategory::Tags => 3,
    }
}

/// With -z, `--shortstat` prints after a record's NUL, so it leads the next record (or trails the last).
fn take_leading_shortstat<'a>(record: &'a str, previous: Option<&mut LogItem>) -> &'a str {
    let trimmed = record.trim_start_matches(' ');
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &trimmed[digits..];
    let is_stat =
        digits > 0 && (rest.starts_with(" file changed") || rest.starts_with(" files changed"));
    if !is_stat {
        return record;
    }
    let line_end = trimmed.find('\n').unwrap_or(trimmed.len());
    let line = &trimmed[..line_end];
    let number_before = |marker: &str| -> u32 {
        line.find(marker)
            .and_then(|at| line[..at].rsplit(' ').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    if let Some(prev) = previous {
        prev.statistics = Some(LogStatistics {
            files: trimmed[..digits].parse().unwrap_or(0),
            insertions: number_before(" insertion"),
            deletions: number_before(" deletion"),
        });
    }
    trimmed[line_end..].trim_start_matches('\n')
}

pub fn parse_log(stdout: &[u8]) -> Vec<LogItem> {
    let text = String::from_utf8_lossy(stdout);
    let mut items: Vec<LogItem> = Vec::new();
    for raw in text.split('\0') {
        let record = take_leading_shortstat(raw.trim_start_matches('\n'), items.last_mut());
        if record.trim().is_empty() {
            continue;
        }
        let mut lines: Vec<&str> = Vec::with_capacity(9);
        let mut rest = record;
        for _ in 0..8 {
            match rest.split_once('\n') {
                Some((line, tail)) => {
                    lines.push(line);
                    rest = tail;
                }
                None => {
                    lines.push(rest);
                    rest = "";
                    break;
                }
            }
        }
        let hash = lines.first().map_or("", |h| h.trim());
        if !(40..=64).contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let field = |i: usize| lines.get(i).copied().unwrap_or("");
        let decorate = field(6);
        let legacy = decorate == UNEXPANDED_DECORATE;
        let decorations = if legacy { field(7) } else { decorate };
        let message = rest.strip_suffix('\n').unwrap_or(rest).to_owned();
        let parents = field(5).trim();
        items.push(LogItem {
            id: hash.to_owned(),
            parent_ids: parents.split_whitespace().map(str::to_owned).collect(),
            subject: commit_subject(&message),
            message,
            author: Some(field(1)).filter(|s| !s.is_empty()).map(str::to_owned),
            author_email: Some(field(2)).filter(|s| !s.is_empty()).map(str::to_owned),
            display_id: hash[..7].to_owned(),
            timestamp_ms: field(3)
                .trim()
                .parse::<i64>()
                .ok()
                .and_then(|s| s.checked_mul(1000)),
            references: parse_decoration_refs(
                decorations,
                hash,
                if legacy {
                    LEGACY_DECORATION_SEPARATOR
                } else {
                    DECORATION_SEPARATOR
                },
            ),
            statistics: None,
        });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    const H1: &str = "1111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222";

    fn record(hash: &str, parents: &str, decorate: &str, body: &str) -> String {
        format!(
            "{hash}\nAda L\nada@example.com\n1700000000\n1700000001\n{parents}\n{decorate}\n\n{body}"
        )
    }

    #[test]
    fn parses_records_decorations_and_parents() {
        let out = format!(
            "{}\0{}\0",
            record(
                H1,
                H2,
                "HEAD -> refs/heads/main\x1frefs/remotes/origin/HEAD\x1frefs/remotes/origin/main\x1ftag: refs/tags/v1",
                "feat: x\n\nbody"
            ),
            record(H2, "", "", "init")
        );
        let items = parse_log(out.as_bytes());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].parent_ids, [H2]);
        assert_eq!(items[0].subject, "feat: x");
        assert_eq!(items[0].display_id, "1111111");
        assert_eq!(items[0].timestamp_ms, Some(1_700_000_000_000));
        let names: Vec<_> = items[0]
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.category))
            .collect();
        assert_eq!(
            names,
            [
                ("main", RefCategory::Branches),
                ("origin/main", RefCategory::RemoteBranches),
                ("v1", RefCategory::Tags)
            ]
        );
        assert!(items[1].parent_ids.is_empty());
    }

    #[test]
    fn shortstat_after_a_record_attaches_to_the_previous_commit() {
        let out = format!(
            "{}\0\n 3 files changed, 10 insertions(+), 2 deletions(-)\n{}\0",
            record(H1, "", "", "a"),
            record(H2, "", "", "b")
        );
        let items = parse_log(out.as_bytes());
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].statistics,
            Some(LogStatistics {
                files: 3,
                insertions: 10,
                deletions: 2
            })
        );
        assert_eq!(items[1].statistics, None);
    }

    #[test]
    fn legacy_git_uses_the_percent_d_fallback() {
        let out = format!(
            "{}\0",
            record(H1, "", UNEXPANDED_DECORATE, "x").replacen(
                "\n\nx",
                "\nHEAD -> refs/heads/old, tag: refs/tags/t\nx",
                1
            )
        );
        let items = parse_log(out.as_bytes());
        assert_eq!(items[0].references.len(), 2);
    }

    #[test]
    fn skips_non_hash_records_and_defaults_empty_subject() {
        let out = format!("garbage\0{}\0", record(H1, "", "", ""));
        let items = parse_log(out.as_bytes());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].subject, "(no commit message)");
    }

    #[test]
    fn log_args_are_always_bounded() {
        let args = log_args(50, Some("main"));
        assert!(args.contains(&"--max-count=50".to_owned()));
        let end_idx = args
            .iter()
            .position(|a| a == "--end-of-options")
            .expect("missing --end-of-options before revision");
        assert_eq!(args.get(end_idx + 1).map(String::as_str), Some("main"));
    }
}
