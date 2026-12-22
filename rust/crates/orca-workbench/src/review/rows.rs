use super::*;
use orca_editor::syntax;
use std::{ops::Range, path::Path};

pub(super) struct Document {
    pub path: String,
    pub staged: bool,
    pub diff: diff::Diff,
    pub bytes: Option<Vec<u8>>,
    rows: Vec<Row>,
    lines: Vec<Range<usize>>,
    syntax: Option<syntax::Syntax>,
    original: Option<syntax::Syntax>,
}
#[derive(Clone)]
pub(super) struct Line {
    pub n: usize,
    pub text: String,
    pub sign: char,
    original_offset: Option<usize>,
    pub marks: Vec<Range<usize>>,
}
#[derive(Clone)]
pub(super) enum Row {
    File,
    Hunk(usize),
    Gap(Range<usize>),
    Code(Option<Line>, Option<Line>),
}
fn flush(rows: &mut Vec<Row>, old: &mut Vec<Line>, new: &mut Vec<Line>) {
    for (a, b) in old.iter_mut().zip(new.iter_mut()) {
        diff::highlight(
            a.text.as_bytes(),
            b.text.as_bytes(),
            |tag, range| match tag {
                diff::ChangeTag::Delete => a.marks.push(range),
                diff::ChangeTag::Insert => b.marks.push(range),
                _ => {}
            },
        )
    }
    let count = old.len().max(new.len());
    let mut a = old.drain(..);
    let mut b = new.drain(..);
    for _ in 0..count {
        rows.push(Row::Code(a.next(), b.next()))
    }
}
impl Document {
    pub fn new(path: String, staged: bool, diff: diff::Diff, bytes: Option<Vec<u8>>) -> Self {
        let mut rows = vec![Row::File];
        let mut lines = vec![];
        let source = bytes.as_deref().unwrap_or_default();
        let mut start = 0;
        for line in source.split_inclusive(|b| *b == 10) {
            lines.push(start..start + line.len());
            start += line.len();
        }
        let syntax = if source.len() <= 1_000_000 {
            std::str::from_utf8(source).ok().and_then(|s| {
                syntax::parse(Path::new(&path).extension()?.to_str()?, s.to_owned(), None)
            })
        } else {
            None
        };
        let mut original_source = String::new();
        let mut next = 1;
        if let Some(f) = diff.files().first() {
            for (i, h) in f.hunks.iter().enumerate() {
                let mut a = h.old.start as usize;
                let mut b = h.new.start as usize + usize::from(h.new.is_empty());
                if b > next && b <= lines.len() + 1 {
                    rows.push(Row::Gap(next..b))
                }
                rows.push(Row::Hunk(i));
                let (mut old, mut new) = (vec![], vec![]);
                for raw in diff.expand(0, i).into_iter().flatten() {
                    let Some((&prefix, body)) = raw.split_first() else {
                        continue;
                    };
                    let mut line = Line {
                        n: b,
                        original_offset: None,
                        text: String::from_utf8_lossy(body)
                            .trim_end_matches(['\n', '\r'])
                            .into(),
                        sign: prefix as char,
                        marks: vec![],
                    };
                    if matches!(prefix, b'-' | b' ') && original_source.len() <= 1_000_000 {
                        line.original_offset = Some(original_source.len());
                        original_source.push_str(&line.text);
                        original_source.push('\n');
                    }
                    match prefix {
                        b'-' => {
                            line.n = a;
                            old.push(line);
                            a += 1
                        }
                        b'+' => {
                            new.push(line);
                            b += 1
                        }
                        b' ' => {
                            flush(&mut rows, &mut old, &mut new);
                            rows.push(Row::Code(None, Some(line)));
                            a += 1;
                            b += 1
                        }
                        _ => {}
                    }
                }
                flush(&mut rows, &mut old, &mut new);
                next = b;
            }
            if next <= lines.len() && !f.binary {
                rows.push(Row::Gap(next..lines.len() + 1))
            }
        }
        let original = if original_source.is_empty() || original_source.len() > 1_000_000 {
            None
        } else {
            Path::new(&path)
                .extension()
                .and_then(|e| e.to_str())
                .and_then(|ext| syntax::parse(ext, original_source, None))
        };
        Self {
            original,
            path,
            staged,
            diff,
            bytes,
            rows,
            lines,
            syntax,
        }
    }
    pub fn append(&self, id: usize, side: bool, out: &mut Vec<(usize, Row)>) {
        for r in &self.rows {
            match r {
                Row::Code(Some(a), Some(b)) if !side => {
                    out.push((id, Row::Code(Some(a.clone()), None)));
                    out.push((id, Row::Code(None, Some(b.clone()))))
                }
                _ => out.push((id, r.clone())),
            }
        }
    }
    pub fn context(&self, n: usize) -> Row {
        let text = String::from_utf8_lossy(
            &self.bytes.as_deref().unwrap_or_default()[self.lines[n - 1].clone()],
        )
        .trim_end_matches(['\r', '\n'])
        .into();
        Row::Code(
            None,
            Some(Line {
                n,
                text,
                sign: ' ',
                original_offset: None,
                marks: vec![],
            }),
        )
    }
    pub fn styled(&self, l: &Line, t: &OrcaTheme) -> StyledText {
        let mut styles = vec![];
        let base =
            l.n.checked_sub(1)
                .and_then(|i| self.lines.get(i))
                .map(|r| r.start);
        let (tree, base) = if l.sign == '-' {
            (&self.original, l.original_offset)
        } else {
            (&self.syntax, base)
        };
        let mut i = 0;
        while i < l.text.len() {
            let mut end = l.text.ceil_char_boundary(i + 1);
            let mut style = HighlightStyle::default();
            if let (Some(s), Some(start)) = (tree, base)
                && let Some(n) = s
                    .tree
                    .root_node()
                    .descendant_for_byte_range(start + i, start + end)
            {
                let k = n.kind();
                style.color = if k.contains("comment") {
                    Some(t.muted_foreground())
                } else if k.contains("string") || k.contains("number") {
                    Some(t.status_success())
                } else if !n.is_named() || k.contains("type") {
                    Some(t.status_warning_text())
                } else {
                    None
                };
                if n.child_count() == 0 {
                    end = l.text.ceil_char_boundary(
                        n.end_byte()
                            .saturating_sub(start)
                            .min(l.text.len())
                            .max(end),
                    )
                }
            }
            if let Some(m) = l.marks.iter().find(|m| m.end > i) {
                if m.start <= i {
                    style.background_color = Some(
                        if l.sign == '+' {
                            t.git_added()
                        } else {
                            t.git_deleted()
                        }
                        .opacity(0.32),
                    );
                    end = end.min(m.end)
                } else {
                    end = end.min(m.start)
                }
            }
            end = l.text.ceil_char_boundary(end);
            if style.color.is_some() || style.background_color.is_some() {
                styles.push((i..end, style))
            }
            i = end;
        }
        StyledText::new(l.text.clone()).with_highlights(styles)
    }
}
