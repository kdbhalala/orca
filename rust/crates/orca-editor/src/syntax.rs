use ropey::Rope;
use std::ops::Range;
use std::time::{Duration, Instant};
use tree_sitter::{InputEdit, Node, ParseOptions, Parser, Point, Tree};

#[derive(Clone)]
pub struct Syntax {
    pub source: Rope,
    pub tree: Tree,
}

fn point(s: &Rope, byte: usize) -> Point {
    let line = s.byte_to_line(byte);
    Point::new(line, byte - s.line_to_byte(line))
}

/// The chunk holding the `n`-th byte from one end, and that byte's index in it.
fn side(r: &Rope, n: usize, back: bool) -> (&[u8], usize) {
    let at = if back { r.len_bytes() - n - 1 } else { n };
    let (chunk, start, ..) = r.chunk_at_byte(at);
    (chunk.as_bytes(), at - start)
}

/// Bytes that `a` and `b` share from the start, or from the end when `back`.
fn common(a: &Rope, b: &Rope, back: bool) -> usize {
    let len = a.len_bytes().min(b.len_bytes());
    let mut n = 0;
    while n < len {
        let ((x, i), (y, j)) = (side(a, n, back), side(b, n, back));
        let step = if back {
            (i + 1).min(j + 1)
        } else {
            (x.len() - i).min(y.len() - j)
        }
        .min(len - n);
        let (p, q) = if back {
            (&x[i + 1 - step..=i], &y[j + 1 - step..=j])
        } else {
            (&x[i..i + step], &y[j..j + step])
        };
        if p != q {
            let pairs = p.iter().zip(q);
            return n + if back {
                pairs.rev().take_while(|(x, y)| x == y).count()
            } else {
                pairs.take_while(|(x, y)| x == y).count()
            };
        }
        n += step;
    }
    n
}

pub fn parse(ext: &str, source: impl Into<Rope>, mut old: Option<Syntax>) -> Option<Syntax> {
    let source = source.into();
    let lang = match ext {
        "rs" => tree_sitter_rust::LANGUAGE,
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX,
        "js" | "jsx" | "mjs" => tree_sitter_javascript::LANGUAGE,
        "json" => tree_sitter_json::LANGUAGE,
        "md" => tree_sitter_md::LANGUAGE,
        "py" => tree_sitter_python::LANGUAGE,
        "sh" | "bash" => tree_sitter_bash::LANGUAGE,
        "css" => tree_sitter_css::LANGUAGE,
        "html" => tree_sitter_html::LANGUAGE,
        _ => return None,
    };
    let mut parser = Parser::new();
    parser.set_language(&lang.into()).ok()?;
    if let Some(prev) = old.as_mut() {
        prev.shift(source.clone());
    }
    let now = Instant::now();
    let mut stop = |_: &tree_sitter::ParseState| now.elapsed() > Duration::from_millis(60);
    let tree = parser.parse_with_options(
        &mut |i, _| {
            if i >= source.len_bytes() {
                return &[] as &[u8];
            }
            let (chunk, start, ..) = source.chunk_at_byte(i);
            &chunk.as_bytes()[i - start..]
        },
        old.as_ref().map(|s| &s.tree),
        Some(ParseOptions::new().progress_callback(&mut stop)),
    )?;
    Some(Syntax { source, tree })
}

impl Syntax {
    /// Moves the tree onto `source`, so old colors stay in place until the next parse.
    pub fn shift(&mut self, source: Rope) {
        let a = &self.source;
        let start = common(a, &source, false);
        let limit = a.len_bytes().min(source.len_bytes()) - start;
        let suffix = common(a, &source, true).min(limit);
        let end = a.len_bytes() - suffix;
        let new = source.len_bytes() - suffix;
        if start == end && start == new {
            return;
        }
        self.tree.edit(&InputEdit {
            start_byte: start,
            old_end_byte: end,
            new_end_byte: new,
            start_position: point(a, start),
            old_end_position: point(a, end),
            new_end_position: point(&source, new),
        });
        self.source = source;
    }

    /// Calls `paint` for every node touching `range`, parents before children.
    pub fn visit(&self, range: Range<usize>, mut paint: impl FnMut(Node, Range<usize>)) {
        let mut cursor = self.tree.walk();
        'walk: loop {
            let node = cursor.node();
            let hit = node.start_byte().max(range.start)..node.end_byte().min(range.end);
            if !hit.is_empty() {
                paint(node, hit);
                if cursor.goto_first_child_for_byte(range.start).is_some() {
                    continue;
                }
            }
            while !cursor.goto_next_sibling() || cursor.node().start_byte() >= range.end {
                if !cursor.goto_parent() {
                    break 'walk;
                }
            }
        }
    }
}
