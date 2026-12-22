//! Per-provider title markers.

use std::sync::OnceLock;

use regex::Regex;

use super::title::{
    CLAUDE_IDLE, DSH_WHALE, GEMINI_IDLE, GEMINI_PERMISSION, GEMINI_SILENT_WORKING, GEMINI_WORKING,
    GROK_PERMISSION_TITLE, GROK_WORKING_TITLE, TitleAgentStatus, contains_agent_spinner_glyph,
    contains_braille_spinner, is_braille_spinner, wrapper_title_segments,
};

pub(super) fn is_dsh_terminal_title(title: &str) -> bool {
    title.contains(DSH_WHALE)
}

pub(super) fn is_claude_management_title(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)^\s*(?:"(?:.*[\\/])?claude(?:\.(?:exe|cmd|bat|ps1))?"|'(?:.*[\\/])?claude(?:\.(?:exe|cmd|bat|ps1))?'|(?:.*[\\/])?claude(?:\.(?:exe|cmd|bat|ps1))?)\s+agents\s*$"#)
            .expect("valid claude management regex")
    })
    .is_match(title)
}

pub(super) fn is_gemini_glyph(c: char) -> bool {
    matches!(
        c,
        GEMINI_PERMISSION | GEMINI_WORKING | GEMINI_SILENT_WORKING | GEMINI_IDLE
    )
}

pub(super) fn leading_gemini_glyph_status(title: &str) -> Option<TitleAgentStatus> {
    let glyph = if let Some(c) = title
        .trim_start()
        .chars()
        .next()
        .filter(|&c| is_gemini_glyph(c))
    {
        Some(c)
    } else if let Some(c) = title.match_indices(" | ").find_map(|(pos, _)| {
        title[pos + 3..]
            .trim_start()
            .chars()
            .next()
            .filter(|&c| is_gemini_glyph(c))
    }) {
        Some(c)
    } else {
        let mut found = None;
        let chars = title.char_indices();
        for (idx, c) in chars {
            if matches!(c, '"' | '\'') || c.is_whitespace() {
                let rest = &title[idx + c.len_utf8()..];
                if let Some(g) = rest.chars().next().filter(|&g| is_gemini_glyph(g))
                    && rest[g.len_utf8()..].starts_with("  ")
                {
                    found = Some(g);
                    break;
                }
            }
        }
        found
    }?;
    Some(match glyph {
        GEMINI_PERMISSION => TitleAgentStatus::Permission,
        GEMINI_IDLE => TitleAgentStatus::Idle,
        _ => TitleAgentStatus::Working,
    })
}

pub(super) fn dsb_working_title(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:\u{26A0} Action Required - )?[\u{2800}-\u{28ff}]+\s+-\s+[\s\S]+?\s-\s+deepseek build$")
            .expect("valid dsb regex")
    })
    .is_match(title)
}

pub(super) fn deepseek_build_title_status(title: &str) -> Option<TitleAgentStatus> {
    let trimmed = title.trim();
    let segments = wrapper_title_segments(trimmed);
    let native_prefixes = [
        "\u{2733} ",
        ". ",
        "* ",
        "\u{25c7}",
        "\u{270b}",
        "\u{23f2}",
        "\u{2726}",
    ];
    if segments
        .iter()
        .any(|s| is_dsh_terminal_title(s) || native_prefixes.iter().any(|p| s.starts_with(p)))
    {
        return None;
    }
    let is_dsb = segments.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        (lower == "deepseek build" || lower.ends_with(" - deepseek build"))
            && (!contains_agent_spinner_glyph(s) || dsb_working_title(s))
    });
    if !is_dsb {
        return None;
    }
    if segments
        .iter()
        .any(|s| s.starts_with("\u{26A0} Action Required - "))
    {
        return Some(TitleAgentStatus::Permission);
    }
    Some(if segments.iter().any(|s| dsb_working_title(s)) {
        TitleAgentStatus::Working
    } else {
        TitleAgentStatus::Idle
    })
}

pub(super) fn is_qoder_terminal_title(title: &str) -> bool {
    if is_dsh_terminal_title(title) {
        return false;
    }
    let trimmed = title.trim();
    static LABEL_RE: OnceLock<Regex> = OnceLock::new();
    if LABEL_RE
        .get_or_init(|| {
            Regex::new(r"^(?:[\u{2726}\u{25C7}\u{25B2}] )?Qoder CLI(?: CN)?(?: \(.*\))?$")
                .expect("valid qoder label regex")
        })
        .is_match(trimmed)
    {
        return true;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, '\u{2726}' | '\u{25C7}' | '\u{25B2}') {
        return false;
    }
    let rest = chars.as_str();
    if !rest.starts_with(' ') || rest.starts_with("  ") {
        return false;
    }
    let body = &rest[1..];
    if let Some((_left, right)) = body.split_once(" | ") {
        !right.is_empty() && !right.contains('|')
    } else {
        false
    }
}

pub(super) fn qoder_title_status(title: &str) -> Option<TitleAgentStatus> {
    if !is_qoder_terminal_title(title) {
        return None;
    }
    let glyph = title.trim_start().chars().next()?;
    Some(match glyph {
        '\u{2726}' => TitleAgentStatus::Working,
        '\u{25B2}' => TitleAgentStatus::Permission,
        _ => TitleAgentStatus::Idle,
    })
}

pub(super) fn cursor_title_status(title: &str) -> Option<TitleAgentStatus> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"\s-\s(\u{23F3} Working(?: [.\u{B7}]{3})?|\u{2328}\u{FE0F}? Running shell command|\u{1F9ED} Planning|\u{1F4CB} Queued|\u{2753} Waiting for you|\u{1F510} Waiting for confirmation|\u{2705} Ready)(?: \(.*\))?$")
                .expect("valid cursor regex")
        })
        .captures(title.trim())?;
    let first = caps.get(1)?.as_str().chars().next()?;
    Some(match first {
        '\u{23F3}' | '\u{2328}' | '\u{1F9ED}' | '\u{1F4CB}' => TitleAgentStatus::Working,
        '\u{2753}' | '\u{1F510}' => TitleAgentStatus::Permission,
        '\u{2705}' => TitleAgentStatus::Idle,
        _ => return None,
    })
}

pub(super) fn mcode_title_status(title: &str) -> Option<TitleAgentStatus> {
    let parts: Vec<&str> = title.trim().split(" | ").collect();
    if parts.len() < 3 || parts.last() != Some(&"MCode") {
        return None;
    }
    match parts[0] {
        "Ready" | "Done" | "Failed" | "Stopped" | "Error" => Some(TitleAgentStatus::Idle),
        "Working" => Some(TitleAgentStatus::Working),
        "Needs approval" | "Needs input" | "Needs login" => Some(TitleAgentStatus::Permission),
        _ => None,
    }
}

pub(super) fn grok_frame_title_status(title: &str) -> Option<TitleAgentStatus> {
    if title == GROK_PERMISSION_TITLE {
        return Some(TitleAgentStatus::Permission);
    }
    if title == GROK_WORKING_TITLE {
        return Some(TitleAgentStatus::Working);
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"(?i)^(?P<action>[!\u{26a0}] Action required\s+-\s+)?(?:[\u{2800}-\u{28FF}]+|[|/\\-])\s+-\s+[\s\S]+?\s-\s+grok\s*$")
                .expect("valid grok regex")
        })
        .captures(title)?;
    Some(if caps.name("action").is_some() {
        TitleAgentStatus::Permission
    } else {
        TitleAgentStatus::Working
    })
}

pub(super) fn is_opencode_native_title(title: &str) -> bool {
    let trimmed = title.trim_start();
    let check_after_header = |s: &str| -> bool {
        let rest = if let Some(r) = s.strip_prefix("OC") {
            r
        } else {
            let mut chars = s.chars();
            let Some(first) = chars.next() else {
                return false;
            };
            if first != '\u{25A3}' && !is_braille_spinner(first) {
                return false;
            }
            let Some(r) = chars.as_str().strip_prefix(" OC") else {
                return false;
            };
            r
        };
        let Some(after_pipe) = rest.strip_prefix(" |") else {
            return false;
        };
        let mut ws_seen = false;
        for c in after_pipe.chars() {
            if c == ' ' || c == '\t' {
                ws_seen = true;
            } else {
                return ws_seen;
            }
        }
        false
    };
    if check_after_header(trimmed) {
        return true;
    }
    if let Some((prefix, rest)) = trimmed.split_once(" | ") {
        let first = prefix.chars().next();
        if !prefix.is_empty()
            && !prefix.contains('|')
            && first.is_some_and(|c| c != '\u{25A3}' && !is_braille_spinner(c))
        {
            return check_after_header(rest);
        }
    }
    false
}

pub(super) fn is_pi_maintenance(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    title.contains(" ~ ")
        && RE
            .get_or_init(|| {
                Regex::new(r"^\s*[\u{2800}-\u{28ff}] (\u{03C0}|Pi|OMP) ~ ")
                    .expect("valid pi maintenance regex")
            })
            .is_match(title)
}

pub(super) fn pi_state_title_status(title: &str) -> Option<TitleAgentStatus> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"(?:^|[\s|])(\u{03C0}|Pi|OMP)[ \t]+([:!>])(?:\s|$)")
                .expect("valid pi state regex")
        })
        .captures(title)?;
    match caps.get(2)?.as_str() {
        ":" => Some(TitleAgentStatus::Working),
        "!" => Some(TitleAgentStatus::Permission),
        ">" => Some(TitleAgentStatus::Idle),
        _ => None,
    }
}

pub(super) fn is_legacy_pi_compatible_title(title: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:[\u{2800}-\u{28ff}]\s+)?\u{03C0}(?:\s*[-:]|\s)\s*.*$")
            .expect("valid legacy pi regex")
    })
    .is_match(title)
}

pub(super) fn pi_compatible_synthetic_status(title: &str) -> Option<TitleAgentStatus> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if !RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)^\s*(?:[\u{2800}-\u{28ff}]\s+)?(pi|omp)(?:\s+-\s+action required|\s+(?:ready|idle|done))?\s*$",
            )
            .expect("valid pi synthetic regex")
        })
        .is_match(title)
    {
        return None;
    }
    if contains_braille_spinner(title) {
        return Some(TitleAgentStatus::Working);
    }
    let lower = title.to_ascii_lowercase();
    if lower.contains("action required")
        || lower.contains("permission")
        || lower.contains("waiting")
    {
        return Some(TitleAgentStatus::Permission);
    }
    Some(TitleAgentStatus::Idle)
}

pub(super) fn pi_compatible_separator_status(title: &str) -> Option<TitleAgentStatus> {
    if let Some(st) = pi_state_title_status(title) {
        return Some(st);
    }
    if contains_braille_spinner(title) {
        return None;
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = RE
        .get_or_init(|| {
            Regex::new(r"^\s*(?:\u{03C0}|Pi|OMP)(?::|\s+([!>:\-]))(?:\s|$)")
                .expect("valid pi separator regex")
        })
        .captures(title)?;
    if pi_compatible_synthetic_status(title) == Some(TitleAgentStatus::Permission) {
        return Some(TitleAgentStatus::Permission);
    }
    Some(if caps.get(1).is_some_and(|m| m.as_str() == "!") {
        TitleAgentStatus::Permission
    } else {
        TitleAgentStatus::Idle
    })
}

pub(super) fn is_jcode_identity_title(title: &str) -> bool {
    if title.is_empty()
        || !title.to_ascii_lowercase().contains("jcode")
        || title.trim_start().starts_with(CLAUDE_IDLE)
    {
        return false;
    }
    // Strip leading emoji/pictographs and trailing ` · +N -M` / ` · work ~Xs` / ` · working`
    static ID_RE: OnceLock<Regex> = OnceLock::new();
    let stripped = strip_jcode_status(title);
    ID_RE
        .get_or_init(|| {
            Regex::new(r"(?i)^jcode(?:(?:\/[\w-]+)?\s+[^\s\u{00B7}]+)?$").expect("valid jcode id")
        })
        .is_match(stripped.trim())
}

pub(super) fn strip_jcode_status(title: &str) -> String {
    let mut s = title.trim_start();
    // Skip leading non-ASCII pictographs and variation selectors/ZWJ
    while let Some(c) = s.chars().next() {
        if !c.is_ascii() && (c as u32 >= 0x2000) && c != CLAUDE_IDLE {
            s = &s[c.len_utf8()..];
        } else {
            break;
        }
    }
    let s = s.trim_start();
    let parts: Vec<&str> = s.split(" \u{00B7} ").collect();
    let mut kept = Vec::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            let p = part.trim();
            if p == "working"
                || p.starts_with("work ~")
                || p.starts_with("last ~")
                || (p.starts_with('+') && p.contains(" -"))
            {
                continue;
            }
        }
        kept.push(*part);
    }
    kept.join(" \u{00B7} ")
}
