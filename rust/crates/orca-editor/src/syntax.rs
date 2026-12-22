use std::time::{Duration, Instant};
use tree_sitter::{InputEdit, ParseOptions, Parser, Point, Tree};

#[derive(Clone)]
pub struct Syntax {
    pub source: String,
    pub tree: Tree,
}

fn point(s: &str, n: usize) -> Point {
    let b = &s.as_bytes()[..n];
    Point::new(
        b.iter().filter(|&&c| c == 10).count(),
        b.iter().rev().take_while(|&&c| c != 10).count(),
    )
}
pub fn parse(ext: &str, source: String, mut old: Option<Syntax>) -> Option<Syntax> {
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
    if let Some(prev) = old.as_mut()
        && prev.source != source
    {
        prev.shift(source.clone());
    }
    finish(parser, source, old)
}
impl Syntax {
    pub fn shift(&mut self, source: String) {
        let prev = self;
        let a = &prev.source;
        let start = a
            .bytes()
            .zip(source.bytes())
            .take_while(|(x, y)| x == y)
            .count();
        let suffix = a.as_bytes()[start..]
            .iter()
            .rev()
            .zip(source.as_bytes()[start..].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        let end = a.len() - suffix;
        let new = source.len() - suffix;
        prev.tree.edit(&InputEdit {
            start_byte: start,
            old_end_byte: end,
            new_end_byte: new,
            start_position: point(a, start),
            old_end_position: point(a, end),
            new_end_position: point(&source, new),
        });
        prev.source = source;
    }
}
fn finish(mut parser: Parser, source: String, old: Option<Syntax>) -> Option<Syntax> {
    let now = Instant::now();
    let mut stop = |_: &tree_sitter::ParseState| now.elapsed() > Duration::from_millis(60);
    let tree = parser.parse_with_options(
        &mut |i, _| &source.as_bytes()[i..],
        old.as_ref().map(|s| &s.tree),
        Some(ParseOptions::new().progress_callback(&mut stop)),
    )?;
    Some(Syntax { source, tree })
}
