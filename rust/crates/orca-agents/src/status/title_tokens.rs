//! Token/keyword boundary scanners for title classification.

/// Token boundary matching `[^\w./\\-]` in TS regexes.
pub(super) fn is_path_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '\\' | '-')
}

pub(super) fn is_word_or_hyphen(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

pub(super) const WIN_EXTS: &[&str] = &[".exe", ".cmd", ".bat", ".ps1"];

/// Case-insensitive whole-token match allowing optional Windows executable suffixes.
pub(super) fn contains_agent_token(haystack: &str, token_lower: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = token_lower.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let before_ok = i == 0
                || haystack[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_path_word_char(c));
            if before_ok {
                let mut after_idx = i + needle.len();
                for ext in WIN_EXTS {
                    let eb = ext.as_bytes();
                    if after_idx + eb.len() <= bytes.len()
                        && bytes[after_idx..after_idx + eb.len()].eq_ignore_ascii_case(eb)
                    {
                        after_idx += eb.len();
                        break;
                    }
                }
                let after_ok = after_idx == bytes.len()
                    || haystack[after_idx..]
                        .chars()
                        .next()
                        .is_none_or(|c| !is_path_word_char(c));
                if after_ok {
                    return true;
                }
            }
        }
        let ch = haystack[i..].chars().next().map_or(1, char::len_utf8);
        i += ch;
    }
    false
}

/// Strict token match without Windows executable suffixes (for `droid`, `hermes`, `agy`).
pub(super) fn contains_strict_token(haystack: &str, token_lower: &str) -> bool {
    let bytes = haystack.as_bytes();
    let needle = token_lower.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let before_ok = i == 0
                || haystack[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_path_word_char(c));
            let after_idx = i + needle.len();
            let after_ok = after_idx == bytes.len()
                || haystack[after_idx..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_path_word_char(c));
            if before_ok && after_ok {
                return true;
            }
        }
        let ch = haystack[i..].chars().next().map_or(1, char::len_utf8);
        i += ch;
    }
    false
}

pub(super) fn contains_keyword(haystack: &str, keywords: &[&str]) -> bool {
    let bytes = haystack.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        for kw in keywords {
            let kb = kw.as_bytes();
            if i + kb.len() <= bytes.len() && bytes[i..i + kb.len()].eq_ignore_ascii_case(kb) {
                let before_ok = i == 0
                    || haystack[..i]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !is_path_word_char(c));
                let after_idx = i + kb.len();
                let after_ok = after_idx == bytes.len()
                    || haystack[after_idx..]
                        .chars()
                        .next()
                        .is_none_or(|c| !is_word_or_hyphen(c));
                if before_ok && after_ok {
                    return true;
                }
            }
        }
        let ch = haystack[i..].chars().next().map_or(1, char::len_utf8);
        i += ch;
    }
    false
}

pub(super) fn has_permission_suffix(segment: &str) -> bool {
    let trimmed = segment
        .trim_end()
        .strip_suffix(']')
        .unwrap_or(segment.trim_end());
    let lower = trimmed.to_ascii_lowercase();
    for suffix in ["action required", "permission", "waiting"] {
        if let Some(prefix) = lower.strip_suffix(suffix)
            && prefix
                .chars()
                .next_back()
                .is_none_or(|c| !is_path_word_char(c))
        {
            return true;
        }
    }
    false
}

pub(super) const LEGACY_AGENT_NAMES: &[&str] = &[
    "claude",
    "openclaude",
    "codex",
    "copilot",
    "cursor",
    "gemini",
    "antigravity",
    "opencode",
    "opencode2",
    "mimo",
    "minimax code",
    "openclaw",
    "aider",
    "grok",
    "devin",
    "zcode",
    "jcode",
];

pub(super) fn contains_legacy_agent_name(title: &str) -> bool {
    LEGACY_AGENT_NAMES
        .iter()
        .any(|name| contains_agent_token(title, name))
}
