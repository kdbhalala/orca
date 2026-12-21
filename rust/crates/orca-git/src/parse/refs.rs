//! Branch/ref listing. Port of `parseBranchRef` in
//! `src/main/git/refs/snapshot/branch-ref-snapshot-data.ts`.

pub const BRANCH_REF_ARGS: [&str; 6] = [
    "for-each-ref",
    "--sort=refname",
    "--sort=-committerdate",
    "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(symref)",
    "refs/heads",
    "refs/remotes",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    pub ref_name: String,
    pub oid: String,
    /// Milliseconds since the epoch; 0 when git printed no date.
    pub committed_at_ms: u64,
    pub symref: String,
}

impl BranchRef {
    pub fn is_remote(&self) -> bool {
        self.ref_name.starts_with("refs/remotes/")
    }

    /// `main` for `refs/heads/main`, `origin/main` for `refs/remotes/origin/main`.
    pub fn short_name(&self) -> &str {
        self.ref_name
            .strip_prefix("refs/heads/")
            .or_else(|| self.ref_name.strip_prefix("refs/remotes/"))
            .unwrap_or(&self.ref_name)
    }
}

/// Reject names that git itself forbids, so a hostile ref cannot reach a later command line.
pub fn is_safe_ref_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.ends_with('/')
        && !name.ends_with(".lock")
        && !name
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || b" ~^:?*[\\".contains(&b))
}

pub fn parse_branch_ref(line: &str) -> Option<BranchRef> {
    let mut fields = line.trim_end_matches('\r').split('\0');
    let ref_name = fields.next().filter(|s| !s.is_empty())?;
    let oid = fields.next().filter(|s| !s.is_empty())?;
    let timestamp = fields.next().unwrap_or("");
    let symref = fields.next().unwrap_or("");
    if !is_safe_ref_name(ref_name)
        || !(ref_name.starts_with("refs/heads/") || ref_name.starts_with("refs/remotes/"))
    {
        return None;
    }
    Some(BranchRef {
        ref_name: ref_name.to_owned(),
        oid: oid.to_owned(),
        committed_at_ms: timestamp
            .parse::<u64>()
            .map_or(0, |s| s.saturating_mul(1000)),
        symref: symref.to_owned(),
    })
}

pub fn parse_branch_refs(stdout: &str) -> Vec<BranchRef> {
    stdout.lines().filter_map(parse_branch_ref).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_and_remote_refs() {
        let out = "refs/heads/main\0abc\x001700000000\0\nrefs/remotes/origin/HEAD\0abc\x001700000000\0refs/remotes/origin/main\n";
        let refs = parse_branch_refs(out);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].short_name(), "main");
        assert_eq!(refs[0].committed_at_ms, 1_700_000_000_000);
        assert!(refs[1].is_remote());
        assert_eq!(refs[1].symref, "refs/remotes/origin/main");
    }

    #[test]
    fn rejects_unsafe_and_foreign_refs() {
        assert_eq!(parse_branch_ref("refs/tags/v1\0abc\x001\0"), None);
        assert_eq!(parse_branch_ref("refs/heads/a b\0abc\x001\0"), None);
        assert_eq!(parse_branch_ref("refs/heads/a..b\0abc\x001\0"), None);
        assert_eq!(parse_branch_ref("refs/heads/x\0\x001\0"), None);
    }
}
