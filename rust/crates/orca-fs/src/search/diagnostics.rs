use crate::search::types::SearchError;

const MAX_SEARCH_ERROR_BYTES: usize = 4096;
const MAX_STDERR_LINE_CHARS: usize = 64 * 1024;

/// NTFS permits POSIX-created names/types Windows rg cannot open (1/2/1920).
/// Mirrors `src/main/ripgrep/bundled-ripgrep-text-search.ts:32`.
pub const WINDOWS_UNOPENABLE_PATH_OS_ERRORS: &[u32] = &[1, 2, 1920];

/// EPERM (macOS privacy folders), ENOENT (deleted mid-scan), EACCES (unreadable files).
/// Mirrors `src/main/ripgrep/bundled-ripgrep-text-search.ts:34`.
pub const POSIX_UNOPENABLE_PATH_OS_ERRORS: &[u32] = &[1, 2, 13];

/// Linear parser for `rg: <path>: <message> (os error N)`.
/// Excludes `rg: .: ` so an unopenable search root fails instead of being skipped.
/// Mirrors `src/shared/ripgrep/ripgrep-search-diagnostics.ts:10-19`.
pub fn per_path_os_error(line: &str) -> Option<u32> {
    if !line.starts_with("rg: ") || line.starts_with("rg: .: ") {
        return None;
    }
    let trimmed = line.strip_suffix('\r').unwrap_or(line);
    let rest = trimmed.strip_suffix(')')?;
    let marker_idx = rest.rfind(" (os error ")?;
    let digits = &rest[marker_idx + " (os error ".len()..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = &rest[..marker_idx];
    if prefix["rg: ".len() + 1..].contains(": ") {
        digits.parse::<u32>().ok()
    } else {
        None
    }
}

/// Mirrors `src/shared/ripgrep/ripgrep-search-diagnostics.ts:21-95`.
pub struct RipgrepSearchDiagnostics {
    skippable_os_errors: &'static [u32],
    bytes: Vec<u8>,
    partial_line: String,
    skipped_path_count: usize,
    saw_other_error: bool,
}

impl RipgrepSearchDiagnostics {
    pub fn new(skippable_os_errors: &'static [u32]) -> Self {
        Self {
            skippable_os_errors,
            bytes: Vec::with_capacity(MAX_SEARCH_ERROR_BYTES.min(256)),
            partial_line: String::new(),
            skipped_path_count: 0,
            saw_other_error: false,
        }
    }

    pub fn for_host(wsl_output: bool) -> Self {
        if cfg!(windows) && !wsl_output {
            Self::new(WINDOWS_UNOPENABLE_PATH_OS_ERRORS)
        } else {
            Self::new(POSIX_UNOPENABLE_PATH_OS_ERRORS)
        }
    }

    pub fn append(&mut self, chunk: &[u8]) {
        if !self.saw_other_error {
            let text = String::from_utf8_lossy(chunk);
            self.classify(&text);
        }
        if self.bytes.len() < MAX_SEARCH_ERROR_BYTES {
            let remaining = MAX_SEARCH_ERROR_BYTES - self.bytes.len();
            let take = chunk.len().min(remaining);
            self.bytes.extend_from_slice(&chunk[..take]);
        }
    }

    pub fn failure(
        &mut self,
        code: Option<i32>,
        signal: Option<i32>,
        total_matches: usize,
        truncated: &mut bool,
    ) -> Option<SearchError> {
        if matches!(code, Some(0 | 1)) || (signal.is_some() && *truncated) {
            return None;
        }
        if code == Some(2) && self.only_skipped_paths() {
            return None;
        }
        if total_matches > 0 {
            *truncated = true;
            return None;
        }
        let detail_raw = String::from_utf8_lossy(&self.bytes);
        let detail = detail_raw.trim();
        let code_str = match (signal, code) {
            (Some(sig), _) => format!("signal {sig}"),
            (None, Some(c)) => c.to_string(),
            (None, None) => "null".to_string(),
        };
        let detail_suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        Some(SearchError::Failed {
            code: code_str,
            detail: detail_suffix,
        })
    }

    fn classify(&mut self, text: &str) {
        self.partial_line.push_str(text);
        let mut start = 0;
        while let Some(rel_nl) = self.partial_line[start..].find('\n') {
            let end = start + rel_nl;
            let line = self.partial_line[start..end].to_string();
            self.classify_line(&line);
            start = end + 1;
        }
        if start > 0 {
            self.partial_line.drain(..start);
        }
        if self.partial_line.len() > MAX_STDERR_LINE_CHARS {
            self.saw_other_error = true;
            self.partial_line.clear();
        }
    }

    fn classify_line(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        match per_path_os_error(line) {
            Some(os_err) if self.skippable_os_errors.contains(&os_err) => {
                self.skipped_path_count += 1;
            }
            _ => {
                self.saw_other_error = true;
            }
        }
    }

    fn only_skipped_paths(&mut self) -> bool {
        if self.saw_other_error {
            return false;
        }
        let tail = std::mem::take(&mut self.partial_line);
        self.classify_line(&tail);
        !self.saw_other_error && self.skipped_path_count > 0
    }
}
