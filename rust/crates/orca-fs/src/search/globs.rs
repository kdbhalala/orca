use crate::search::types::{SEARCH_MAX_FILE_SIZE_MB, SearchOptions};

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:10-27`.
pub const HIDDEN_DIR_BLOCKLIST: &[&str] = &[
    ".git",
    ".jj",
    ".next",
    ".nuxt",
    ".cache",
    ".stably",
    ".vscode",
    ".idea",
    ".yarn",
    ".pnpm-store",
    ".terraform",
    ".docker",
    ".husky",
    ".npm",
    ".npm-global",
    ".gvfs",
];

const HIDDEN_PATH_BLOCKLIST: &[&str] = &[".local/share"];
const NON_DOTTED_PRUNE: &str = "node_modules";

/// Mirrors `src/shared/file-search/text-search-glob-patterns.ts:2-60` for `engine = "rg"`.
pub fn split_search_glob_patterns(patterns: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut escaping = false;
    let mut brace_depth: usize = 0;
    let mut char_class_content_start: Option<usize> = None;

    for (index, ch) in patterns.char_indices() {
        if escaping {
            current.push('\\');
            current.push(ch);
            escaping = false;
            continue;
        }
        if ch == '\\' && char_class_content_start.is_none() {
            escaping = true;
            continue;
        }
        if let Some(start) = char_class_content_start {
            if ch == ']' && index > start {
                char_class_content_start = None;
            }
        } else if ch == '[' {
            let next = patterns[index + ch.len_utf8()..].chars().next();
            let offset = if matches!(next, Some('!' | '^')) {
                2
            } else {
                1
            };
            char_class_content_start = Some(index + offset);
        } else if ch == '{' {
            brace_depth += 1;
        } else if ch == '}' {
            brace_depth = brace_depth.saturating_sub(1);
        }

        if ch == ',' && brace_depth == 0 && char_class_content_start.is_none() {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }

    if escaping {
        current.push('\\');
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

fn expand_search_glob(glob: &str) -> Vec<String> {
    let trimmed = glob.trim_end_matches('/');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let pattern = if trimmed.contains('/') {
        trimmed.to_string()
    } else {
        format!("**/{trimmed}")
    };
    if trimmed == glob {
        vec![pattern.clone(), format!("{pattern}/**")]
    } else {
        vec![format!("{pattern}/**")]
    }
}

/// Anchors `./src` to `/src` because rg reads globs as gitignore lines.
fn root_dot_slash_glob(glob: &str) -> String {
    let (negation, rest) = if let Some(r) = glob.strip_prefix('!') {
        ("!", r)
    } else {
        ("", glob)
    };
    let mut s = rest;
    let mut stripped = false;
    while let Some(after) = s.strip_prefix("./") {
        s = after.trim_start_matches('/');
        stripped = true;
    }
    if !stripped || s.is_empty() {
        glob.to_string()
    } else {
        format!("{negation}/{s}")
    }
}

/// Mirrors `src/shared/file-search/text-search-glob-patterns.ts:86-88`.
pub fn to_rg_exclude_globs(exclude_pattern: &str) -> Vec<String> {
    split_search_glob_patterns(exclude_pattern)
        .into_iter()
        .map(|pat| format!("!{}", root_dot_slash_glob(&pat)))
        .collect()
}

/// Mirrors `src/shared/file-search/text-search-glob-patterns.ts:90-100`.
pub fn to_rg_include_globs(include_pattern: &str) -> Vec<String> {
    let patterns: Vec<String> = split_search_glob_patterns(include_pattern)
        .into_iter()
        .map(|pat| root_dot_slash_glob(&pat))
        .collect();
    let globs: Vec<String> = patterns
        .iter()
        .flat_map(|pat| {
            if pat.starts_with('!') {
                vec![pat.clone()]
            } else {
                expand_search_glob(pat)
            }
        })
        .collect();
    if patterns.iter().any(|p| !p.starts_with('!')) && globs.iter().all(|g| g.starts_with('!')) {
        return vec!["!*".to_string()];
    }
    globs
        .into_iter()
        .map(|g| {
            if g.starts_with('#') {
                format!("\\{g}")
            } else {
                g
            }
        })
        .collect()
}

/// Linear detector matching `CRLF_INCOMPATIBLE_REGEX` in
/// `src/shared/ripgrep/ripgrep-pattern-mode-args.ts:3-4`:
/// `\r | (\s*?\w*\s*-\w*\sm) | (?<!\\)(?:\\\\)*\\(?:[rz] | [xu]\s*\{[\s0]*d\s*\} | (?:x\s*0|u(?:\s*0){3}|u(?:\s*0){7})\s*d)` (case-insensitive).
pub fn is_crlf_incompatible_regex(query: &str) -> bool {
    let bytes = query.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\r' {
            return true;
        }
        // Check `\(\s*\?[\w\s]*-[\w\s]*m`
        if b == b'(' && matches_disable_multiline_flag(bytes, i) {
            return true;
        }
        // Check odd run of backslashes followed by r/z or CR hex/unicode escape.
        if b == b'\\' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
            }
            let count = i - start;
            if count % 2 == 1 && i < bytes.len() && matches_cr_or_rz_escape(bytes, i) {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

fn is_ascii_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn matches_disable_multiline_flag(bytes: &[u8], open_paren: usize) -> bool {
    let mut i = skip_ws(bytes, open_paren + 1);
    if i >= bytes.len() || bytes[i] != b'?' {
        return false;
    }
    i += 1;
    while i < bytes.len() && (is_ascii_word(bytes[i]) || bytes[i].is_ascii_whitespace()) {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'-' {
        return false;
    }
    i += 1;
    let mut saw_m = false;
    while i < bytes.len() && (is_ascii_word(bytes[i]) || bytes[i].is_ascii_whitespace()) {
        if bytes[i].eq_ignore_ascii_case(&b'm') {
            saw_m = true;
        }
        i += 1;
    }
    saw_m
}

fn matches_cr_or_rz_escape(bytes: &[u8], idx: usize) -> bool {
    let ch = bytes[idx].to_ascii_lowercase();
    if ch == b'r' || ch == b'z' {
        return true;
    }
    if ch != b'x' && ch != b'u' {
        return false;
    }
    let after = skip_ws(bytes, idx + 1);
    // `[xu]\s*\{[\s0]*d\s*\}`
    if after < bytes.len() && bytes[after] == b'{' {
        let mut j = after + 1;
        while j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b'0') {
            j += 1;
        }
        if j < bytes.len() && bytes[j].eq_ignore_ascii_case(&b'd') {
            let k = skip_ws(bytes, j + 1);
            if k < bytes.len() && bytes[k] == b'}' {
                return true;
            }
        }
        return false;
    }
    // `(?:x\s*0|u(?:\s*0){3}|u(?:\s*0){7})\s*d`
    let mut j = idx + 1;
    let mut zeros = 0usize;
    loop {
        let next = skip_ws(bytes, j);
        if next < bytes.len() && bytes[next] == b'0' {
            zeros += 1;
            j = next + 1;
        } else {
            break;
        }
    }
    let valid_zeros = (ch == b'x' && zeros == 1) || (ch == b'u' && (zeros == 3 || zeros == 7));
    if !valid_zeros {
        return false;
    }
    let d_pos = skip_ws(bytes, j);
    d_pos < bytes.len() && bytes[d_pos].eq_ignore_ascii_case(&b'd')
}

/// Mirrors `src/shared/ripgrep/ripgrep-pattern-mode-args.ts:6-11`.
pub fn ripgrep_pattern_mode_args(query: &str, use_regex: bool) -> Vec<&'static str> {
    if !use_regex {
        return vec!["--fixed-strings"];
    }
    if query.contains('$') && !is_crlf_incompatible_regex(query) {
        vec!["--crlf"]
    } else {
        Vec::new()
    }
}

/// Mirrors `src/shared/file-search/text-search.ts:55-76`.
pub fn build_rg_args(query: &str, target: &str, opts: &SearchOptions) -> Vec<String> {
    let mut args = vec![
        "--no-config".to_string(),
        "--json".to_string(),
        "--hidden".to_string(),
        "--max-filesize".to_string(),
        format!("{SEARCH_MAX_FILE_SIZE_MB}M"),
    ];
    if !opts.case_sensitive.unwrap_or(false) {
        args.push("--ignore-case".to_string());
    }
    if opts.whole_word.unwrap_or(false) {
        args.push("--word-regexp".to_string());
    }
    for flag in ripgrep_pattern_mode_args(query, opts.use_regex.unwrap_or(false)) {
        args.push(flag.to_string());
    }
    if let Some(include) = opts.include_pattern.as_deref() {
        for glob in to_rg_include_globs(include) {
            args.push("--glob".to_string());
            args.push(glob);
        }
    }
    if let Some(exclude) = opts.exclude_pattern.as_deref() {
        for glob in to_rg_exclude_globs(exclude) {
            args.push("--glob".to_string());
            args.push(glob);
        }
    }
    // Last so a broad include like `*` cannot re-include VCS metadata; later rg globs win.
    args.push("--glob".to_string());
    args.push("!{.git,.jj}".to_string());
    args.push("--".to_string());
    args.push(query.to_string());
    args.push(target.to_string());
    args
}

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:44-63`.
pub fn should_include_quick_open_path(path: &str) -> bool {
    for blocked in HIDDEN_PATH_BLOCKLIST {
        if contains_blocked_rel_path(path, blocked) {
            return false;
        }
    }
    for segment in path.split('/') {
        if segment == NON_DOTTED_PRUNE {
            return false;
        }
        if segment.starts_with('.') && HIDDEN_DIR_BLOCKLIST.contains(&segment) {
            return false;
        }
    }
    true
}

fn contains_blocked_rel_path(path: &str, blocked: &str) -> bool {
    path == blocked
        || (path.len() > blocked.len()
            && ((path.starts_with(blocked) && path.as_bytes()[blocked.len()] == b'/')
                || (path.ends_with(blocked)
                    && path.as_bytes()[path.len() - blocked.len() - 1] == b'/')
                || path.contains(&format!("/{blocked}/"))))
}

pub fn is_windows_absolute_path_like(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    if (bytes[0] == b'/' || bytes[0] == b'\\') && bytes[1] == bytes[0] {
        return true;
    }
    bytes.len() >= 3
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
        && bytes[0].is_ascii_alphabetic()
}

fn is_parent_relative_path(rel_path: &str) -> bool {
    rel_path == ".." || rel_path.starts_with("../")
}

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:66-92`.
pub fn build_exclude_path_prefixes(root_path: &str, exclude_paths: &[String]) -> Vec<String> {
    let win = is_windows_absolute_path_like(root_path);
    let norm_root = normalize_for_prefix(root_path, win);
    let mut out = Vec::new();
    for raw in exclude_paths {
        if raw.is_empty() {
            continue;
        }
        let norm_raw = normalize_for_prefix(raw, win);
        let rel = if norm_raw == norm_root {
            String::new()
        } else {
            let prefix = if norm_root.ends_with('/') {
                norm_root.clone()
            } else {
                format!("{norm_root}/")
            };
            if norm_raw.starts_with(&prefix) {
                let raw_norm = if win {
                    raw.replace('\\', "/")
                } else {
                    raw.to_string()
                };
                let trimmed_raw = raw_norm.trim_end_matches('/');
                let root_segments = count_segments(&norm_root);
                slice_past_segments(trimmed_raw, root_segments).to_string()
            } else {
                continue;
            }
        };
        let rel = rel.trim_end_matches('/');
        if rel.is_empty() || is_parent_relative_path(rel) || rel.starts_with('/') {
            continue;
        }
        out.push(rel.to_string());
    }
    out
}

fn normalize_for_prefix(path: &str, win: bool) -> String {
    let replaced = if win {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    let mut collapsed = String::with_capacity(replaced.len());
    let mut prev_slash = false;
    for ch in replaced.chars() {
        if ch == '/' {
            if !prev_slash {
                collapsed.push('/');
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }
    let trimmed = if collapsed == "/" || (collapsed.len() == 3 && collapsed.ends_with(":/")) {
        collapsed
    } else {
        collapsed.trim_end_matches('/').to_string()
    };
    if win {
        let with_unc = if replaced.starts_with("//") {
            format!("//{}", trimmed.trim_start_matches('/'))
        } else {
            trimmed
        };
        let lower = with_unc.to_ascii_lowercase();
        if lower.starts_with("//wsl.localhost/") || lower.starts_with("//wsl$/") {
            let without_prefix = if lower.starts_with("//wsl.localhost/") {
                &with_unc["//wsl.localhost/".len()..]
            } else {
                &with_unc["//wsl$/".len()..]
            };
            if let Some(slash) = without_prefix.find('/') {
                format!(
                    "//wsl/{}{}",
                    without_prefix[..slash].to_ascii_lowercase(),
                    &without_prefix[slash..]
                )
            } else {
                format!("//wsl/{}", without_prefix.to_ascii_lowercase())
            }
        } else {
            with_unc.to_lowercase()
        }
    } else {
        trimmed
    }
}

fn count_segments(path: &str) -> usize {
    path.split('/').filter(|s| !s.is_empty()).count()
}

fn slice_past_segments(candidate: &str, mut remaining: usize) -> &str {
    let bytes = candidate.as_bytes();
    let mut in_seg = false;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'/' {
            in_seg = false;
            continue;
        }
        if !in_seg {
            in_seg = true;
            if remaining == 0 {
                return &candidate[i..];
            }
            remaining -= 1;
        }
    }
    ""
}

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:95-108`.
pub fn should_exclude_quick_open_rel_path(rel_path: &str, exclude_prefixes: &[String]) -> bool {
    for prefix in exclude_prefixes {
        if rel_path == prefix {
            return true;
        }
        if rel_path.len() > prefix.len()
            && rel_path.starts_with(prefix.as_str())
            && rel_path.as_bytes()[prefix.len()] == b'/'
        {
            return true;
        }
    }
    false
}

fn escape_glob_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for ch in segment.chars() {
        if matches!(ch, '*' | '?' | '[' | ']' | '{' | '}' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_glob_path(rel_path: &str) -> String {
    rel_path
        .split('/')
        .map(escape_glob_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:132-143`.
pub fn build_hidden_dir_exclude_globs() -> Vec<String> {
    let mut out = Vec::new();
    out.push("--glob".to_string());
    out.push(format!("!**/{}", escape_glob_segment(NON_DOTTED_PRUNE)));
    for name in HIDDEN_DIR_BLOCKLIST {
        out.push("--glob".to_string());
        out.push(format!("!**/{}", escape_glob_segment(name)));
    }
    for blocked in HIDDEN_PATH_BLOCKLIST {
        out.push("--glob".to_string());
        out.push(format!("!**/{}", escape_glob_path(blocked)));
    }
    out
}

pub struct QuickOpenRgArgs {
    pub primary: Vec<String>,
    pub ignored_pass: Vec<String>,
}

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:168-212`.
pub fn build_rg_args_for_quick_open(
    search_root: &str,
    exclude_path_prefixes: &[String],
    follow_symlinks: bool,
    force_slash_separator: bool,
) -> QuickOpenRgArgs {
    let hidden_dir_globs = build_hidden_dir_exclude_globs();
    let mut exclude_globs = Vec::with_capacity(exclude_path_prefixes.len() * 4);
    for prefix in exclude_path_prefixes {
        let escaped = escape_glob_path(prefix);
        exclude_globs.push("--glob".to_string());
        exclude_globs.push(format!("!/{escaped}"));
        exclude_globs.push("--glob".to_string());
        exclude_globs.push(format!("!/{escaped}/**"));
    }

    let make = |include_ignored: bool| {
        let mut args = vec![
            "--files".to_string(),
            "--no-config".to_string(),
            "--null".to_string(),
            "--hidden".to_string(),
        ];
        if include_ignored {
            args.push("--no-ignore-vcs".to_string());
        }
        if follow_symlinks {
            args.push("--follow".to_string());
        }
        if force_slash_separator {
            args.push("--path-separator".to_string());
            args.push("/".to_string());
        }
        args.extend(hidden_dir_globs.iter().cloned());
        args.extend(exclude_globs.iter().cloned());
        args.push(search_root.to_string());
        args
    };

    QuickOpenRgArgs {
        primary: make(false),
        ignored_pass: make(true),
    }
}

pub enum RgOutputMode<'a> {
    Absolute { root_path: &'a str },
    CwdRelative,
}

/// Mirrors `src/shared/quick-open/quick-open-filter.ts:221-251`.
pub fn normalize_quick_open_rg_line(
    raw_line: &str,
    output_mode: RgOutputMode<'_>,
) -> Option<String> {
    if raw_line.is_empty() {
        return None;
    }
    match output_mode {
        RgOutputMode::CwdRelative => {
            let rel = raw_line.strip_prefix("./").unwrap_or(raw_line);
            if rel == "." || rel.is_empty() || rel.starts_with('/') || is_parent_relative_path(rel)
            {
                return None;
            }
            Some(rel.to_string())
        }
        RgOutputMode::Absolute { root_path } => {
            let win = is_windows_absolute_path_like(root_path);
            let normalized = if win {
                raw_line.replace('\\', "/")
            } else {
                raw_line.to_string()
            };
            let root = if win {
                root_path.replace('\\', "/")
            } else {
                root_path.to_string()
            };
            let normalized_root = format!("{}/", root.trim_end_matches('/'));
            let rel = normalized.strip_prefix(&normalized_root)?;
            if rel.is_empty() || is_parent_relative_path(rel) || rel.starts_with('/') {
                return None;
            }
            Some(rel.to_string())
        }
    }
}
