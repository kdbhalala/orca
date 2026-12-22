//! Index byte ranges while Git streams. Decode individual hunks only when expanded.
pub use similar::ChangeTag;
use similar::TextDiff;
use std::{ops::Range, time::Duration};

#[derive(Clone, Copy)]
pub struct Limits {
    pub bytes: usize,
    pub lines: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: crate::DEFAULT_MAX_BUFFER,
            lines: 100_000,
        }
    }
}

#[derive(Debug)]
pub struct FileDiff {
    header: Range<usize>,
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}
#[derive(Debug)]
pub struct Hunk {
    pub old: Range<u64>,
    pub new: Range<u64>,
    raw: Range<usize>,
    body: usize,
}
#[derive(Default, Debug)]
pub struct Diff {
    data: Vec<u8>,
    files: Vec<FileDiff>,
    truncated: bool,
}
impl Diff {
    pub fn files(&self) -> &[FileDiff] {
        &self.files
    }
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    pub fn hunk_header(&self, file: usize, index: usize) -> Option<&[u8]> {
        let h = self.files.get(file)?.hunks.get(index)?;
        self.data.get(h.raw.start..h.body)
    }
    pub fn header(&self, file: usize) -> Option<&[u8]> {
        self.data.get(self.files.get(file)?.header.clone())
    }
    pub fn expand(&self, file: usize, hunk: usize) -> Option<impl Iterator<Item = &[u8]>> {
        let h = self.files.get(file)?.hunks.get(hunk)?;
        Some(self.data[h.body..h.raw.end].split_inclusive(|b| *b == b'\n'))
    }
    /// Only reconstruct complete hunks. Git validates context and paths before changing the index.
    pub fn patch(&self, file: usize, hunk: usize) -> Option<Vec<u8>> {
        let f = self.files.get(file)?;
        if self.truncated || f.binary {
            return None;
        }
        let header = self.header(file)?;
        if !header
            .split(|b| *b == b'\n')
            .any(|l| l.starts_with(b"+++ "))
        {
            return None;
        }
        let h = f.hunks.get(hunk)?;
        Some([header, &self.data[h.raw.clone()]].concat())
    }
}
pub struct Parser {
    limits: Limits,
    diff: Diff,
    start: usize,
    lines: usize,
}
impl Parser {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            diff: Diff::default(),
            start: 0,
            lines: 0,
        }
    }
    pub fn feed(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let room = self.limits.bytes - self.diff.data.len();
            if room == 0 || self.lines == self.limits.lines {
                self.diff.truncated = true;
                return;
            }
            let part = &bytes[..bytes.len().min(room)];
            let n = part
                .iter()
                .position(|b| *b == b'\n')
                .map_or(part.len(), |i| i + 1);
            self.diff.data.extend_from_slice(&part[..n]);
            if part[n - 1] == b'\n' {
                self.line()
            }
            bytes = &bytes[n..];
        }
    }
    fn line(&mut self) {
        let end = self.diff.data.len();
        let start = std::mem::replace(&mut self.start, end);
        self.lines += 1;
        let line = &self.diff.data[start..end];
        if line.starts_with(b"diff --git ") {
            self.diff.files.push(FileDiff {
                header: start..end,
                binary: false,
                hunks: vec![],
            });
        } else if let Some(file) = self.diff.files.last_mut() {
            if let Some(fields) = line.strip_prefix(b"@@ -") {
                let mut fields = fields.split(|b| *b == b' ');
                if let (Some(old), Some(new), Some(b"@@")) = (
                    fields.next().and_then(span),
                    fields.next().and_then(|s| span(s.strip_prefix(b"+")?)),
                    fields.next().map(|f| f.strip_suffix(b"\n").unwrap_or(f)),
                ) {
                    file.hunks.push(Hunk {
                        old,
                        new,
                        raw: start..end,
                        body: end,
                    })
                } else {
                    self.diff.truncated = true
                }
            } else if let Some(h) = file.hunks.last_mut() {
                h.raw.end = end
            } else {
                file.binary |=
                    line.starts_with(b"Binary files ") || line.starts_with(b"GIT binary patch");
                file.header.end = end;
            }
        }
    }
    pub(super) fn full(&self) -> bool {
        self.diff.truncated
    }
    pub fn finish(mut self) -> Diff {
        if self.start < self.diff.data.len() {
            if self.diff.truncated {
                self.diff.data.truncate(self.start)
            } else {
                self.line()
            }
        }
        self.diff
    }
}
fn span(field: &[u8]) -> Option<Range<u64>> {
    let s = std::str::from_utf8(field).ok()?;
    let (start, len) = s.split_once(',').unwrap_or((s, "1"));
    let start = start.parse::<u64>().ok()?;
    Some(start..start.checked_add(len.parse().ok()?)?)
}

/// Emit byte offsets into the original lines without retaining word tokens.
pub fn highlight(old: &[u8], new: &[u8], mut emit: impl FnMut(ChangeTag, Range<usize>)) {
    let (Ok(a), Ok(b)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
        return;
    };
    if [a, b].iter().any(|s| {
        s.contains('\0')
            || s.chars().take(1001).count() > 1000
            || (s.len() > 300 && s.split_whitespace().take(3).count() < 3)
    }) {
        return;
    }
    let diff = TextDiff::configure()
        .timeout(Duration::from_millis(2))
        .diff_words(a, b);
    let (mut left, mut right) = (0, 0);
    for change in diff.iter_all_changes() {
        let n = change.value().len();
        match change.tag() {
            ChangeTag::Equal => {
                left += n;
                right += n
            }
            ChangeTag::Insert => {
                emit(ChangeTag::Insert, right..right + n);
                right += n
            }
            ChangeTag::Delete => {
                emit(ChangeTag::Delete, left..left + n);
                left += n
            }
        }
    }
}
impl Diff {
    /// Reverse only the selected range at its original position. Never relocate a stale patch.
    pub fn discard_bytes(
        &self,
        file: usize,
        hunk: usize,
        snapshot: &[u8],
        current: &[u8],
    ) -> Option<Vec<u8>> {
        if current != snapshot || self.truncated || self.files.get(file)?.binary {
            return None;
        }
        let h = self.files.get(file)?.hunks.get(hunk)?;
        let skip = usize::try_from(if h.new.is_empty() {
            h.new.start
        } else {
            h.new.start.checked_sub(1)?
        })
        .ok()?;
        let mut lines = current.split_inclusive(|b| *b == 10);
        let mut start = 0;
        for _ in 0..skip {
            start += lines.next()?.len();
        }
        let mut original = Vec::new();
        let mut changed = Vec::new();
        let mut body = self.expand(file, hunk)?.peekable();
        while let Some(line) = body.next() {
            let (&kind, mut data) = line.split_first()?;
            if body.peek().is_some_and(|next| next.starts_with(b"\\ ")) {
                body.next();
                data = data.strip_suffix(b"\n")?;
            }
            if !matches!(kind, b' ' | b'+' | b'-') {
                return None;
            }
            if kind != b'+' {
                original.extend_from_slice(data)
            }
            if kind != b'-' {
                changed.extend_from_slice(data)
            }
        }
        if changed.is_empty() && !current.is_empty() {
            return None;
        }
        let rest = current.get(start..)?.strip_prefix(changed.as_slice())?;
        Some([&current[..start], original.as_slice(), rest].concat())
    }
}
#[cfg(test)]
mod discard_tests {
    use super::*;
    #[test]
    fn deletion_requires_empty_destination() {
        let mut parser = Parser::new(Limits::default());
        parser.feed(b"diff --git a/x b/x\n--- a/x\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n");
        let diff = parser.finish();
        assert!(diff.discard_bytes(0, 0, b"x", b"x").is_none());
        assert_eq!(diff.discard_bytes(0, 0, b"", b"").unwrap(), b"old\n");
    }
    #[test]
    fn isolated_crlf_and_unterminated_hunks() {
        let mut parser = Parser::new(Limits::default());
        parser.feed(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\r\n+new\r\n@@ -4 +4 @@\n-end\n\\ No newline at end of file\n+tail\n\\ No newline at end of file\n");
        let diff = parser.finish();
        let bytes = b"new\r\na\r\nb\r\ntail";
        assert_eq!(
            diff.discard_bytes(0, 0, bytes, bytes).unwrap(),
            b"old\r\na\r\nb\r\ntail"
        );
        assert_eq!(
            diff.discard_bytes(0, 1, bytes, bytes).unwrap(),
            b"new\r\na\r\nb\r\nend"
        );
        assert!(
            diff.discard_bytes(0, 0, bytes, b"new\r\na\r\nb\r\nother")
                .is_none()
        );
    }
}
