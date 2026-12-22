//! Pure text sanitization helpers shared by agent-status contracts and display facets.
//!
//! Titles, prompts, and OSC payloads are untrusted agent output: bound every length
//! and strip control, invisible, and bidi formatting characters.

/// Invisible and bidirectional formatting characters stripped from display text
/// (mirrors `INVISIBLE_FORMATTING_RE` in `src/shared/program-status/facet.ts`).
#[must_use]
pub const fn is_invisible_formatting(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Noncharacters and C0/DEL/C1 controls disallowed in decoded OSC 7501 text.
#[must_use]
pub const fn is_osc_control(c: char) -> bool {
    let code = c as u32;
    code <= 0x1f || (code >= 0x7f && code <= 0x9f)
}

/// Untrusted text sanitization for single-line display labels (titles, prompts, messages).
/// Strips controls, bidi overrides, and noncharacters; collapses whitespace/line breaks;
/// bounds to `max_chars` Unicode scalar values.
#[must_use]
pub fn sanitize_single_line(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().min(max_chars.saturating_mul(2)));
    let mut count = 0usize;
    let mut pending_space = false;

    for c in input.chars() {
        if c == '\u{2028}' || c == '\u{2029}' || c.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if c.is_control() || is_invisible_formatting(c) || matches!(c, '\u{FFFE}' | '\u{FFFF}') {
            continue;
        }
        if pending_space {
            if count + 1 >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Trims to `max_chars` with a trailing `…` when truncated.
#[must_use]
pub fn truncate_with_ellipsis(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = input.chars();
    let mut out = String::with_capacity(input.len().min(max_chars.saturating_mul(2)));
    for _ in 0..max_chars {
        match chars.next() {
            Some(c) => out.push(c),
            None => return out,
        }
    }
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

/// ECMA-262 `String.prototype.trim()` whitespace check matching `agent-status-field-normalization.ts`.
#[must_use]
pub const fn is_ecma_whitespace(c: char) -> bool {
    let code = c as u32;
    code == 0x20
        || (code >= 0x09 && code <= 0x0d)
        || code == 0xa0
        || code == 0x1680
        || (code >= 0x2000 && code <= 0x200a)
        || code == 0x2028
        || code == 0x2029
        || code == 0x202f
        || code == 0x205f
        || code == 0x3000
        || code == 0xfeff
}

/// Returns `true` for CR, LF, LS, PS line separators.
#[must_use]
pub const fn is_line_separator(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}')
}
