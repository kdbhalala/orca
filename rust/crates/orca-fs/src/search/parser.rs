use std::cmp::Ordering;
use std::collections::HashMap;

use std::path::{Component, Path, PathBuf};

use base64::Engine as _;
use serde::de::DeserializeSeed;

use crate::search::globs::is_windows_absolute_path_like;
use crate::search::types::{
    FILE_INVENTORY_MAX_PATH_BYTES, MAX_LINE_CONTENT_LENGTH, SearchError, SearchFileResult,
    SearchMatch, SearchResult,
};

const TRUNCATION_MARKER: char = '…';

#[derive(Debug, Default)]
pub struct SearchAccumulator {
    pub file_map: HashMap<String, SearchFileResult>,
    pub total_matches: usize,
    pub truncated: bool,
}

impl SearchAccumulator {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestVerdict {
    Continue,
    Stop,
}

#[path = "message.rs"]
mod message;
use message::RgMessageSeed;
/// Fast path to skip non-match records (`begin`, `end`, `summary`, `context`) without full parsing.
fn is_definitely_non_match_json(line: &[u8]) -> bool {
    const PREFIX: &[u8] = b"{\"type\":\"";
    let Some(rest) = line.strip_prefix(PREFIX) else {
        return false;
    };
    rest.starts_with(b"begin\"")
        || rest.starts_with(b"end\"")
        || rest.starts_with(b"summary\"")
        || rest.starts_with(b"context\"")
}

/// Converts ordered UTF-8 byte offsets into UTF-16 code unit offsets without rescanning prefixes.
/// Mirrors `src/shared/ripgrep/ripgrep-match-offsets.ts:2-16`.
struct Utf16OffsetReader<'a> {
    text: &'a str,
    byte_pos: usize,
    utf16_col: usize,
}

impl<'a> Utf16OffsetReader<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            byte_pos: 0,
            utf16_col: 0,
        }
    }

    fn read(&mut self, byte_offset: usize) -> Option<usize> {
        if byte_offset < self.byte_pos {
            return None;
        }
        while self.byte_pos < byte_offset && self.byte_pos < self.text.len() {
            let ch = self.text[self.byte_pos..].chars().next()?;
            self.byte_pos += ch.len_utf8();
            self.utf16_col += ch.len_utf16();
        }
        if self.byte_pos == byte_offset {
            Some(self.utf16_col)
        } else {
            None
        }
    }
}

/// Mirrors `utf8SequenceWidth` in `src/shared/ripgrep/ripgrep-line-decoding.ts:3-29`.
fn utf8_sequence_width(bytes: &[u8], start: usize) -> usize {
    let lead = bytes[start];
    let expected = match lead {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 1,
    };
    for offset in 1..expected {
        let Some(&next) = bytes.get(start + offset) else {
            return offset;
        };
        let invalid = !(0x80..=0xbf).contains(&next)
            || (offset == 1
                && ((lead == 0xe0 && next < 0xa0)
                    || (lead == 0xed && next >= 0xa0)
                    || (lead == 0xf0 && next < 0x90)
                    || (lead == 0xf4 && next >= 0x90)));
        if invalid {
            return offset;
        }
    }
    expected
}

struct DecodedByteOffsetReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    utf16_col: usize,
}

impl<'a> DecodedByteOffsetReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            utf16_col: 0,
        }
    }

    fn read(&mut self, byte_offset: usize) -> Option<usize> {
        if byte_offset < self.pos {
            return None;
        }
        while self.pos < byte_offset && self.pos < self.bytes.len() {
            let width = utf8_sequence_width(self.bytes, self.pos);
            self.pos += width;
            self.utf16_col += if width == 4 { 2 } else { 1 };
        }
        if self.pos == byte_offset {
            Some(self.utf16_col)
        } else {
            None
        }
    }
}

enum LineOffsetReader<'a> {
    Utf8(Utf16OffsetReader<'a>),
    RawBytes(DecodedByteOffsetReader<'a>),
}

impl LineOffsetReader<'_> {
    fn read(&mut self, byte_offset: usize) -> Option<usize> {
        match self {
            LineOffsetReader::Utf8(r) => r.read(byte_offset),
            LineOffsetReader::RawBytes(r) => r.read(byte_offset),
        }
    }
}

/// Decodes a UTF-16 code-unit length for `text`.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Slice a `&str` by `[start_u16, end_u16]` UTF-16 code-unit offsets without splitting a surrogate pair.
fn slice_utf16_safe(text: &str, start_u16: usize, end_u16: usize) -> (String, usize, usize) {
    let mut u16_pos = 0usize;
    let mut actual_start_byte = None;
    let mut actual_start_u16 = start_u16;
    let mut actual_end_byte = text.len();
    let mut actual_end_u16 = 0usize;

    for (byte_idx, ch) in text.char_indices() {
        let w = ch.len_utf16();
        let next_u16 = u16_pos + w;
        if actual_start_byte.is_none() {
            if u16_pos >= start_u16 {
                actual_start_byte = Some(byte_idx);
                actual_start_u16 = u16_pos;
            } else if next_u16 > start_u16 {
                // `start_u16` landed inside a surrogate pair; advance past it.
                actual_start_byte = Some(byte_idx + ch.len_utf8());
                actual_start_u16 = next_u16;
            }
        }
        if next_u16 <= end_u16 {
            actual_end_byte = byte_idx + ch.len_utf8();
            actual_end_u16 = next_u16;
        } else {
            if u16_pos < end_u16 {
                actual_end_byte = byte_idx;
                actual_end_u16 = u16_pos;
            }
            break;
        }
        u16_pos = next_u16;
    }

    let start_b = actual_start_byte.unwrap_or(text.len());
    let end_b = actual_end_byte.max(start_b);
    (
        text[start_b..end_b].to_string(),
        actual_start_u16,
        actual_end_u16.max(actual_start_u16),
    )
}

/// Clamps long lines to `MAX_LINE_CONTENT_LENGTH` UTF-16 code units, matching
/// `src/shared/file-search/text-search-match-accumulator.ts:18-56`.
fn clamp_line_context(text: &str, match_start: usize, match_length: usize) -> SearchMatch {
    let total_u16 = utf16_len(text);
    if total_u16 <= MAX_LINE_CONTENT_LENGTH {
        return SearchMatch {
            line: 0,
            column: match_start + 1,
            match_length,
            line_content: text.to_string(),
            display_column: None,
            display_match_length: None,
        };
    }

    let clamped_match_len = match_length.min(MAX_LINE_CONTENT_LENGTH);
    let remaining = MAX_LINE_CONTENT_LENGTH - clamped_match_len;
    let left_budget = remaining / 2;
    let mut window_start = match_start.saturating_sub(left_budget);
    let window_end = (window_start + MAX_LINE_CONTENT_LENGTH).min(total_u16);
    window_start = window_end.saturating_sub(MAX_LINE_CONTENT_LENGTH);

    let (mut snippet, actual_start, actual_end) = slice_utf16_safe(text, window_start, window_end);
    let display_start = match_start.clamp(actual_start, actual_end);
    let display_end = (match_start + match_length).clamp(display_start, actual_end);
    let display_match_length = display_end - display_start;
    let mut column = display_start - actual_start + 1;

    if actual_start > 0 {
        snippet.insert(0, TRUNCATION_MARKER);
        column += 1;
    }
    if actual_end < total_u16 {
        snippet.push(TRUNCATION_MARKER);
    }

    SearchMatch {
        line: 0,
        column: match_start + 1,
        match_length,
        line_content: snippet,
        display_column: Some(column),
        display_match_length: Some(display_match_length),
    }
}

fn resolve_search_result_path(root_path: &str, reported_path: &str) -> String {
    let reported = Path::new(reported_path);
    if reported.is_absolute() || is_windows_absolute_path_like(reported_path) {
        return reported_path.to_string();
    }
    normalize_joined_path(Path::new(root_path), reported)
        .to_string_lossy()
        .into_owned()
}

fn normalize_joined_path(root: &Path, relative: &Path) -> PathBuf {
    let mut out = root.to_path_buf();
    for comp in relative.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn relative_to_search_root(root_path: &str, abs_path: &str) -> String {
    let root = Path::new(root_path);
    let abs = Path::new(abs_path);
    let rel = if let Ok(stripped) = abs.strip_prefix(root) {
        stripped.to_string_lossy().into_owned()
    } else {
        // Fallback for mixed separators on Windows-style paths.
        let win = is_windows_absolute_path_like(root_path);
        if win {
            let norm_root = root_path.replace('\\', "/");
            let norm_abs = abs_path.replace('\\', "/");
            let prefix = format!("{}/", norm_root.trim_end_matches('/'));
            norm_abs
                .strip_prefix(&prefix)
                .unwrap_or(&norm_abs)
                .to_string()
        } else {
            abs_path.to_string()
        }
    };
    normalize_relative_path(&rel, root_path)
}

fn normalize_relative_path(path: &str, root_path: &str) -> String {
    let is_win = is_windows_absolute_path_like(root_path);
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = false;
    for ch in path.chars() {
        let is_sep = ch == '/' || (is_win && ch == '\\');
        if is_sep {
            if !prev_slash && !out.is_empty() {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

/// Streaming single-line ingestion matching `src/shared/file-search/text-search.ts:80-137`.
pub fn ingest_rg_json_line(
    line: &[u8],
    root_path: &str,
    acc: &mut SearchAccumulator,
    max_results: usize,
) -> IngestVerdict {
    if acc.total_matches >= max_results {
        return IngestVerdict::Stop;
    }
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() || is_definitely_non_match_json(line) {
        return IngestVerdict::Continue;
    }

    let remaining = max_results - acc.total_matches;
    let mut de = serde_json::Deserializer::from_slice(line);
    let parsed = match (RgMessageSeed {
        max_submatches: remaining,
    })
    .deserialize(&mut de)
    {
        Ok(msg) => msg,
        Err(_) => {
            acc.truncated = true;
            return IngestVerdict::Continue;
        }
    };
    if de.end().is_err() {
        acc.truncated = true;
        return IngestVerdict::Continue;
    }
    if parsed.msg_type.as_deref() != Some("match") {
        return IngestVerdict::Continue;
    }
    let Some(data) = parsed.data else {
        return IngestVerdict::Continue;
    };
    let Some(raw_path) = data.path_text else {
        // File APIs accept strings, so byte-only filenames cannot be opened losslessly.
        acc.truncated = true;
        return IngestVerdict::Continue;
    };

    let abs_path = resolve_search_result_path(root_path, &raw_path);
    let rel_path = relative_to_search_root(root_path, &abs_path);
    let line_number = data.line_number.unwrap_or(0);

    let (decoded_text, raw_bytes_buf): (String, Option<Vec<u8>>) = match data.lines.text {
        Some(t) => (t, None),
        None => {
            let b64 = data.lines.bytes.as_deref().unwrap_or("");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .unwrap_or_default();
            let text = String::from_utf8_lossy(&decoded).into_owned();
            (text, Some(decoded))
        }
    };
    let line_content = decoded_text.strip_suffix('\n').unwrap_or(&decoded_text);

    let mut reader = match &raw_bytes_buf {
        None => LineOffsetReader::Utf8(Utf16OffsetReader::new(&decoded_text)),
        Some(bytes) => LineOffsetReader::RawBytes(DecodedByteOffsetReader::new(bytes)),
    };

    if data.submatches.is_empty() {
        let fallback_len = line_content
            .chars()
            .next()
            .map(char::len_utf16)
            .unwrap_or(0);
        let mut m = clamp_line_context(line_content, 0, fallback_len);
        m.line = line_number;
        return push_match(acc, abs_path, rel_path, m, max_results);
    }

    for sub in data.submatches {
        let start = reader.read(sub.start);
        let end = reader.read(sub.end);
        let (Some(start), Some(end)) = (start, end) else {
            acc.truncated = true;
            continue;
        };
        let mut m = clamp_line_context(line_content, start, end.saturating_sub(start));
        m.line = line_number;
        if push_match(acc, abs_path.clone(), rel_path.clone(), m, max_results)
            == IngestVerdict::Stop
        {
            return IngestVerdict::Stop;
        }
    }

    IngestVerdict::Continue
}

fn push_match(
    acc: &mut SearchAccumulator,
    abs_path: String,
    rel_path: String,
    m: SearchMatch,
    max_results: usize,
) -> IngestVerdict {
    let entry = acc
        .file_map
        .entry(abs_path.clone())
        .or_insert_with(|| SearchFileResult {
            file_path: abs_path,
            relative_path: rel_path,
            matches: Vec::new(),
            match_count: Some(0),
        });
    entry.matches.push(m);
    entry.match_count = Some(entry.match_count.unwrap_or(0) + 1);
    acc.total_matches += 1;
    if acc.total_matches >= max_results {
        acc.truncated = true;
        IngestVerdict::Stop
    } else {
        IngestVerdict::Continue
    }
}

/// Compare strings by UTF-16 code units, matching JavaScript's `<` operator on paths.
fn cmp_utf16(a: &str, b: &str) -> Ordering {
    let mut ia = a.encode_utf16();
    let mut ib = b.encode_utf16();
    loop {
        match (ia.next(), ib.next()) {
            (Some(ca), Some(cb)) if ca != cb => return ca.cmp(&cb),
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
            _ => {}
        }
    }
}

/// Mirrors `finalize` in `src/shared/file-search/text-search.ts:312-318`.
pub fn finalize(acc: SearchAccumulator) -> SearchResult {
    let mut files: Vec<SearchFileResult> = acc
        .file_map
        .into_values()
        .filter(|f| !f.matches.is_empty())
        .map(|mut f| {
            let count = f.match_count.unwrap_or(0).max(f.matches.len());
            f.match_count = Some(count);
            f
        })
        .collect();
    files.sort_by(|a, b| cmp_utf16(&a.relative_path, &b.relative_path));
    SearchResult {
        files,
        total_matches: acc.total_matches,
        truncated: acc.truncated,
    }
}

/// Exact port of `limitSearchResultToContentBudget` in
/// `src/shared/file-search/search-result-transport-budget.ts:8-46`.
pub fn limit_search_result_to_content_budget(
    result: SearchResult,
    max_bytes: Option<usize>,
) -> SearchResult {
    let Some(max_bytes) = max_bytes else {
        return result;
    };
    let encoded_len = serde_json::to_vec(&result).map(|v| v.len()).unwrap_or(0);
    if encoded_len <= max_bytes {
        return result;
    }

    let mut files = Vec::new();
    // `{"files":[],"totalMatches":N,"truncated":true}` with room for any count.
    let mut bytes = 64usize;
    for mut file in result.files {
        let empty_file = SearchFileResult {
            file_path: file.file_path.clone(),
            relative_path: file.relative_path.clone(),
            matches: Vec::new(),
            match_count: file.match_count,
        };
        let header_len = serde_json::to_vec(&empty_file)
            .map(|v| v.len())
            .unwrap_or(0);
        bytes += header_len + 1;
        if bytes > max_bytes {
            break;
        }
        let mut count = 0usize;
        for m in &file.matches {
            let m_len = serde_json::to_vec(m).map(|v| v.len()).unwrap_or(0);
            bytes += m_len + usize::from(count != 0);
            if bytes > max_bytes {
                break;
            }
            count += 1;
        }
        if count < file.matches.len() {
            if count > 0 {
                let match_count = file.match_count.map(|_| count);
                file.matches.truncate(count);
                file.match_count = match_count;
                files.push(file);
            }
            break;
        }
        files.push(file);
    }

    let total_matches = files
        .iter()
        .map(|f| f.match_count.unwrap_or(f.matches.len()))
        .sum();
    SearchResult {
        files,
        total_matches,
        truncated: true,
    }
}

/// Port of `RipgrepFilenameDecoder` in `src/shared/ripgrep/ripgrep-filename-decoder.ts`.
pub struct RipgrepFilenameDecoder {
    pending: Vec<u8>,
    reject_backslash: bool,
}

impl RipgrepFilenameDecoder {
    pub fn new(reject_backslash: bool) -> Self {
        Self {
            pending: Vec::new(),
            reject_backslash,
        }
    }

    /// Decodes complete NUL-terminated filenames; skips invalid UTF-8 names instead of failing.
    pub fn decode(&mut self, chunk: &[u8]) -> Result<Vec<String>, SearchError> {
        let Some(last_nul) = chunk.iter().rposition(|&b| b == 0) else {
            self.pending.extend_from_slice(chunk);
            if self.pending.len() > FILE_INVENTORY_MAX_PATH_BYTES {
                self.pending.clear();
                return Err(SearchError::FilenameTooLong);
            }
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let mut slice_start = 0usize;
        if !self.pending.is_empty() {
            let mut combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(&chunk[..last_nul]);
            self.push_valid_names(&combined, &mut out)?;
            slice_start = last_nul + 1;
        }
        if slice_start <= last_nul {
            self.push_valid_names(&chunk[slice_start..last_nul], &mut out)?;
        }
        self.pending.extend_from_slice(&chunk[last_nul + 1..]);
        if self.pending.len() > FILE_INVENTORY_MAX_PATH_BYTES {
            self.pending.clear();
            return Err(SearchError::FilenameTooLong);
        }
        Ok(out)
    }

    /// Returns any final unterminated filename (if valid UTF-8).
    pub fn finish(&mut self) -> Result<Option<String>, SearchError> {
        if self.pending.is_empty() {
            return Ok(None);
        }
        let last = std::mem::take(&mut self.pending);
        match std::str::from_utf8(&last) {
            Ok(s) => {
                if self.reject_backslash && s.contains('\\') {
                    return Err(SearchError::InvalidWslBackslash);
                }
                Ok(Some(s.to_string()))
            }
            Err(_) => Ok(None),
        }
    }

    fn push_valid_names(&self, bytes: &[u8], out: &mut Vec<String>) -> Result<(), SearchError> {
        for name in bytes.split(|&b| b == 0) {
            if name.is_empty() {
                continue;
            }
            if let Ok(s) = std::str::from_utf8(name) {
                if self.reject_backslash && s.contains('\\') {
                    return Err(SearchError::InvalidWslBackslash);
                }
                out.push(s.to_string());
            }
        }
        Ok(())
    }
}
