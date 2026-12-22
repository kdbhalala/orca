use super::*;
use orca_editor::syntax;
use std::{ops::Range, path::Path};

pub(super) struct Document {
    pub path: String,
    pub staged: bool,
    pub diff: diff::Diff,
    pub bytes: Option<Vec<u8>>,
    pub error: Option<String>,
    pub unterminated: bool,
    pub counts: (usize, usize),
    rows: Vec<Row>,
    lines: Vec<Range<usize>>,
    syntax: Option<syntax::Syntax>,
    original: Option<syntax::Syntax>,
}
#[derive(Clone)]
pub(super) struct Line {
    pub offset: usize,
    pub colors: Arc<std::sync::OnceLock<Vec<u8>>>,
    pub old: usize,
    pub n: usize,
    pub text: Arc<str>,
    pub sign: char,
    original_offset: Option<usize>,
    pub marks: Vec<Range<usize>>,
}
#[derive(Clone)]
pub(super) enum Row {
    File,
    Note(usize),
    Hunk(usize),
    Gap(Range<usize>),
    Code(Option<Line>, Option<Line>),
}
fn flush(rows: &mut Vec<Row>, old: &mut Vec<Line>, new: &mut Vec<Line>) {
    for (a, b) in old.iter_mut().zip(new.iter_mut()) {
        if a.text.len().max(b.text.len()) > 10000 {
            continue;
        }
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
                syntax::parse(&orca_editor::file_key(Path::new(&path)), s.to_owned(), None)
            })
        } else {
            None
        };
        let mut original_source = String::new();
        let mut unterminated = false;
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
                    if prefix == b'\\' {
                        unterminated = true;
                        continue;
                    }
                    let mut line = Line {
                        n: b,
                        old: a,
                        colors: Default::default(),
                        original_offset: None,
                        offset: 0,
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
            syntax::parse(
                &orca_editor::file_key(Path::new(&path)),
                original_source,
                None,
            )
        };
        let mut counts = (0, 0);
        for row in &rows {
            if let Row::Code(a, b) = row {
                counts.0 += usize::from(b.as_ref().is_some_and(|l| l.sign == '+'));
                counts.1 += usize::from(a.is_some());
            }
        }
        Self {
            unterminated,
            error: None,
            counts,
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
        let mut additions = vec![];
        for r in &self.rows {
            if !side
                && let Row::Code(a, b) = r
                && !b.as_ref().is_some_and(|l| l.sign == ' ')
            {
                if let Some(l) = a {
                    out.push((id, Row::Code(Some(l.clone()), None)))
                }
                if let Some(l) = b {
                    additions.push((id, Row::Code(None, Some(l.clone()))))
                }
            } else {
                out.append(&mut additions);
                out.push((id, r.clone()))
            }
        }
        out.append(&mut additions)
    }
    pub fn line_count(&self) -> usize {
        self.lines.len()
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
                old: self
                    .diff
                    .files()
                    .first()
                    .map(|f| {
                        f.hunks
                            .iter()
                            .take_while(|h| h.new.end <= n as u64)
                            .fold(n, |line, h| {
                                line.saturating_add((h.old.end - h.old.start) as usize)
                                    .saturating_sub((h.new.end - h.new.start) as usize)
                            })
                    })
                    .unwrap_or(n),
                colors: Default::default(),
                text,
                sign: ' ',
                original_offset: None,
                offset: 0,
                marks: vec![],
            }),
        )
    }
    pub fn styled(&self, l: &Line, t: &OrcaTheme, selection: Option<Range<usize>>) -> StyledText {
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
        let palette = syntax::palette(t);
        let colors = l.colors.get_or_init(|| match (tree, base) {
            (Some(s), Some(start)) if l.text.len() <= 10000 => {
                s.colors(start + l.offset..start + l.offset + l.text.len())
            }
            _ => vec![],
        });
        let mut i = 0;
        while i < l.text.len() {
            let mut style = HighlightStyle::default();
            let mut end = l.text.len();
            if let Some(&id) = colors.get(i) {
                style.color = Some(palette[id as usize]);
                if let Some(delta) = colors[i..].iter().position(|&c| c != id) {
                    end = i + delta;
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
            if let Some(range) = &selection {
                if i < range.start {
                    end = end.min(range.start)
                } else if i < range.end {
                    style.background_color = Some(t.selection_bg());
                    end = end.min(range.end)
                }
            }
            end = l.text.ceil_char_boundary(end);
            if style.color.is_some() || style.background_color.is_some() {
                styles.push((i..end, style))
            }
            i = end;
        }
        StyledText::new(l.text.to_string()).with_highlights(styles)
    }
}
impl Document {
    pub fn status(&self) -> String {
        let Some(data) = self.diff.header(0) else {
            return String::new();
        };
        let raw = String::from_utf8_lossy(data);
        if raw.contains("\nnew file mode ") {
            return "Added".into();
        }
        if raw.contains("\ndeleted file mode ") {
            return "Deleted".into();
        }
        if let Some(old) = raw.lines().find_map(|l| l.strip_prefix("rename from ")) {
            return format!("Renamed from {old}");
        }
        if raw.contains("\nold mode ") {
            return raw
                .lines()
                .filter(|l| l.starts_with("old mode ") || l.starts_with("new mode "))
                .collect::<Vec<_>>()
                .join(" → ");
        }
        "Modified".into()
    }
}
