//! `ui.trustedOrcaHooks`, the same keys, hashes and shape as `orca-hook-trust-entries.ts`.
//! Anything unreadable in it counts as not approved.

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::yaml::js_trim;

const MAX_HASHES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Setup,
    Archive,
}

impl Kind {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Archive => "archive",
        }
    }
}

/// `hashOrcaHookScript`: SHA-256 of the trimmed text, lower-case hex.
#[must_use]
pub fn hash(content: &str) -> String {
    Sha256::digest(js_trim(content).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[must_use]
pub fn approved_hashes(trust: &Value, repo: &str, kind: Kind) -> Vec<String> {
    let Some(entry) = trust.get(repo).and_then(|r| r.get(kind.key())) else {
        return Vec::new();
    };
    let previous = entry
        .get("previousContentHashes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let mut out: Vec<String> = Vec::new();
    for hash in entry.get("contentHash").into_iter().chain(previous) {
        let Some(hash) = hash.as_str().filter(|h| !h.is_empty() && h.len() <= 128) else {
            continue;
        };
        if out.len() < MAX_HASHES && !out.iter().any(|h| h == hash) {
            out.push(hash.to_owned());
        }
    }
    out
}

/// "Always trust". Callers ignore it for a repo id that lives on several hosts.
#[must_use]
pub fn always_trusted(trust: &Value, repo: &str) -> bool {
    trust
        .get(repo)
        .and_then(|r| r.get("all"))
        .is_some_and(|all| all.get("approvedAt").is_some_and(Value::is_number))
}

/// Whether the repo has any stored approval, for the settings row.
#[must_use]
pub fn has_approval(trust: &Value, repo: &str) -> bool {
    always_trusted(trust, repo)
        || [Kind::Setup, Kind::Archive]
            .iter()
            .any(|k| !approved_hashes(trust, repo, *k).is_empty())
}

fn entry<'a>(trust: &'a mut Value, repo: &str) -> Option<&'a mut Map<String, Value>> {
    if !trust.is_object() {
        *trust = json!({});
    }
    let slot = trust.as_object_mut()?.entry(repo).or_insert(json!({}));
    if !slot.is_object() {
        *slot = json!({});
    }
    slot.as_object_mut()
}

pub fn confirm(trust: &mut Value, repo: &str, kind: Kind, content_hash: &str, now_ms: i64) {
    let mut previous = approved_hashes(trust, repo, kind);
    if trust[repo][kind.key()]["contentHash"] == content_hash {
        return;
    }
    previous.retain(|h| h != content_hash);
    previous.truncate(MAX_HASHES - 1);
    let mut next = json!({"contentHash": content_hash, "approvedAt": now_ms});
    if !previous.is_empty() {
        next["previousContentHashes"] = json!(previous);
    }
    if let Some(repo) = entry(trust, repo) {
        repo.insert(kind.key().to_owned(), next);
    }
}

pub fn trust_always(trust: &mut Value, repo: &str, now_ms: i64) {
    if !always_trusted(trust, repo)
        && let Some(repo) = entry(trust, repo)
    {
        repo.insert("all".to_owned(), json!({"approvedAt": now_ms}));
    }
}

pub fn clear(trust: &mut Value, repo: &str) {
    if let Some(map) = trust.as_object_mut() {
        map.remove(repo);
    }
}
