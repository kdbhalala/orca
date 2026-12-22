use ropey::Rope;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tree_sitter::{
    InputEdit, Language, ParseOptions, Parser, Point, Query, QueryCursor, StreamingIterator, Tree,
};

#[derive(Clone)]
pub struct Syntax {
    pub source: Rope,
    pub tree: Tree,
    grammar: &'static Grammar,
    inline: bool,
    embedded: Vec<(usize, Arc<Syntax>)>,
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

pub fn parse(ext: &str, source: impl Into<Rope>, old: Option<Syntax>) -> Option<Syntax> {
    let source = source.into();
    parse_until(
        ext,
        grammar(crate::language::detect(ext, &source))?,
        source,
        old,
        Instant::now() + Duration::from_secs(2),
    )
}
fn parse_until(
    ext: &str,
    grammar: &'static Grammar,
    source: Rope,
    mut old: Option<Syntax>,
    deadline: Instant,
) -> Option<Syntax> {
    if Instant::now() >= deadline {
        return None;
    }
    old = old.filter(|s| std::ptr::eq(s.grammar, grammar));
    let mut parser = Parser::new();
    parser.set_language(&grammar.lang).ok()?;
    if let Some(prev) = old.as_mut() {
        prev.shift(source.clone());
    }
    let mut stop = |_: &tree_sitter::ParseState| Instant::now() >= deadline;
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
    let mut syntax = Syntax {
        source,
        tree,
        grammar,
        inline: ext == "md-inline",
        embedded: vec![],
    };
    if matches!(ext, "md" | "markdown" | "html" | "htm") {
        syntax.embed(deadline, old.as_ref());
    }
    Some(syntax)
}

impl Syntax {
    /// Moves the tree onto `source`, so old colors stay in place until the next parse.
    pub fn shift(&mut self, source: Rope) {
        if self.source.is_instance(&source) {
            return;
        }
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
        self.embedded.retain_mut(|(offset, inner)| {
            let stop = *offset + inner.source.len_bytes();
            if stop <= start {
                return true;
            }
            if *offset >= end {
                *offset = *offset - end + new;
                return true;
            }
            if start < *offset || end > stop {
                return false;
            }
            let Some(slice) = source.get_byte_slice(*offset..stop - end + new) else {
                return false;
            };
            Arc::make_mut(inner).shift(slice.into());
            true
        });
        self.source = source;
    }

    fn embed(&mut self, deadline: Instant, old: Option<&Syntax>) {
        let mut previous = old.into_iter().flat_map(|s| s.embedded.iter()).peekable();
        let mut cursor = self.tree.walk();
        loop {
            let node = cursor.node();
            let info;
            let lang = match node.kind() {
                "raw_text" => match node.parent().map(|n| n.kind()) {
                    Some("script_element") => "js",
                    Some("style_element") => "css",
                    _ => "",
                },
                "inline" => "md-inline",
                "code_fence_content" => {
                    info = node
                        .parent()
                        .and_then(|parent| {
                            parent
                                .named_children(&mut parent.walk())
                                .find(|n| n.kind() == "info_string")
                        })
                        .and_then(|n| self.source.get_byte_slice(n.byte_range()))
                        .map(|s| s.to_string());
                    info.as_deref()
                        .unwrap_or("")
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                }
                _ => "",
            };
            if !lang.is_empty()
                && !matches!(lang, "md" | "markdown")
                && let Some(slice) = self.source.get_byte_slice(node.byte_range())
            {
                let start = node.start_byte();
                while previous.peek().is_some_and(|(offset, _)| *offset < start) {
                    previous.next();
                }
                let prior = previous
                    .next_if(|(offset, _)| *offset == start)
                    .map(|(_, s)| s);
                if let Some(g) = grammar(lang) {
                    if let Some(inner) = prior
                        && std::ptr::eq(g, inner.grammar)
                        && !inner.tree.root_node().has_changes()
                        && inner.source.slice(..) == slice
                    {
                        self.embedded.push((start, Arc::clone(inner)));
                    } else if let Some(inner) = parse_until(
                        lang,
                        g,
                        Rope::from(slice),
                        prior.map(|s| (**s).clone()),
                        deadline,
                    ) {
                        self.embedded.push((start, Arc::new(inner)));
                    }
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            if !cursor.goto_first_child() {
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        return;
                    }
                }
            }
        }
    }

    pub(crate) fn in_literal(&self, byte: usize) -> bool {
        if byte == 0 {
            return false;
        }
        let i = self.embedded.partition_point(|(offset, _)| *offset < byte);
        if let Some((offset, inner)) = i.checked_sub(1).and_then(|j| self.embedded.get(j))
            && byte <= offset + inner.source.len_bytes()
        {
            return inner.in_literal(byte - offset);
        }
        let mut node = self
            .tree
            .root_node()
            .descendant_for_byte_range(byte - 1, byte);
        while let Some(n) = node {
            let k = n.kind();
            if k.contains("comment")
                || k.contains("string")
                || k == "char_literal"
                || k == "template_chars"
            {
                return true;
            }
            node = n.parent();
        }
        false
    }

    /// One palette index per UTF-8 byte for a zero-based, half-open range of lines.
    pub fn line_colors(&self, lines: Range<usize>) -> Vec<u8> {
        let at = |line: usize| self.source.line_to_byte(line.min(self.source.len_lines()));
        self.colors(at(lines.start)..at(lines.end))
    }

    /// Capture styles indexed by document byte, clipped to the requested lines.
    pub fn colors(&self, range: Range<usize>) -> Vec<u8> {
        let mut out = vec![0; range.len()];
        if range.is_empty() {
            return out;
        }
        let query = &self.grammar.query;
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(range.clone());
        let mut captures = cursor.captures(query, self.tree.root_node(), |n: tree_sitter::Node| {
            self.source
                .byte_slice(n.byte_range())
                .chunks()
                .map(str::as_bytes)
        });
        while let Some((m, i)) = captures.next() {
            let c = m.captures[*i];
            let r = c.node.byte_range();
            let name = query.capture_names()[c.index as usize];
            let color = match name.split('.').next().unwrap_or("") {
                "comment" => 1,
                "string" | "character" | "escape" => 2,
                "keyword" | "include" | "conditional" | "repeat" | "tag" | "exception"
                | "boolean" => 3,
                "number" | "float" | "constant" => 4,
                "type" | "constructor" | "module" | "namespace" => 5,
                "function" | "method" => 6,
                "property" | "attribute" | "field" => 7,
                "text" | "markup" if name.contains("title") || name.contains("heading") => 3,
                "text" | "markup" => 2,
                "variable" if name.contains("builtin") => 3,
                _ => continue,
            };
            let start = r.start.max(range.start);
            let end = r.end.min(range.end);
            if start < end {
                out[start - range.start..end - range.start].fill(color);
            }
        }
        let first = self
            .embedded
            .partition_point(|(offset, s)| offset + s.source.len_bytes() <= range.start);
        for (offset, inner) in &self.embedded[first..] {
            if *offset >= range.end {
                break;
            }
            let a = range.start.max(*offset);
            let b = range.end.min(offset + inner.source.len_bytes());
            if a < b {
                for (slot, c) in out[a - range.start..b - range.start]
                    .iter_mut()
                    .zip(inner.colors(a - offset..b - offset))
                {
                    if c != 0 || !inner.inline {
                        *slot = c;
                    }
                }
            }
        }
        out
    }
}

pub fn palette(theme: &orca_ui::OrcaTheme) -> [gpui::Hsla; 8] {
    let colors = if theme.is_dark() {
        [
            0x6a9955, 0xce9178, 0x569cd6, 0xb5cea8, 0x4ec9b0, 0xdcdcaa, 0x9cdcfe,
        ]
    } else {
        [
            0x008000, 0xa31515, 0x0000ff, 0x098658, 0x267f99, 0x795e26, 0x001080,
        ]
    };
    let mut palette = [theme.foreground(); 8];
    for (slot, color) in palette[1..].iter_mut().zip(colors) {
        *slot = gpui::rgb(color).into();
    }
    palette
}

struct Grammar {
    lang: Language,
    query: Query,
}
fn grammar(ext: &str) -> Option<&'static Grammar> {
    macro_rules! cached {
        ($lang:expr,$query:expr) => {{
            static CELL: std::sync::OnceLock<Option<Grammar>> = std::sync::OnceLock::new();
            CELL.get_or_init(|| {
                let lang: Language = $lang;
                let query = Query::new(&lang, &$query)
                    .map_err(|e| eprintln!("highlight query {ext}: {e}"))
                    .ok()?;
                Some(Grammar { lang, query })
            })
            .as_ref()
        }};
    }
    match ext {
        "rs" | "rust" => cached!(
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::HIGHLIGHTS_QUERY
        ),
        "js" | "jsx" | "mjs" | "cjs" | "javascript" => cached!(
            tree_sitter_javascript::LANGUAGE.into(),
            [
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            ]
            .join("\n")
        ),
        "ts" | "mts" | "cts" | "typescript" => cached!(
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            [
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            ]
            .join("\n")
        ),
        "tsx" => cached!(
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            [
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            ]
            .join("\n")
        ),
        "json" | "jsonc" => cached!(
            tree_sitter_json::LANGUAGE.into(),
            tree_sitter_json::HIGHLIGHTS_QUERY
        ),
        "md" | "markdown" => cached!(
            tree_sitter_md::LANGUAGE.into(),
            tree_sitter_md::HIGHLIGHT_QUERY_BLOCK
        ),
        "md-inline" => cached!(
            tree_sitter_md::INLINE_LANGUAGE.into(),
            tree_sitter_md::HIGHLIGHT_QUERY_INLINE
        ),
        "py" | "python" => cached!(
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::HIGHLIGHTS_QUERY
        ),
        "sh" | "bash" | "zsh" | "zshrc" => cached!(
            tree_sitter_bash::LANGUAGE.into(),
            tree_sitter_bash::HIGHLIGHT_QUERY
        ),
        "css" => cached!(
            tree_sitter_css::LANGUAGE.into(),
            tree_sitter_css::HIGHLIGHTS_QUERY
        ),
        "html" | "htm" => cached!(
            tree_sitter_html::LANGUAGE.into(),
            tree_sitter_html::HIGHLIGHTS_QUERY
        ),
        "go" => cached!(
            tree_sitter_go::LANGUAGE.into(),
            tree_sitter_go::HIGHLIGHTS_QUERY
        ),
        "c" | "h" => cached!(
            tree_sitter_c::LANGUAGE.into(),
            tree_sitter_c::HIGHLIGHT_QUERY
        ),
        "java" => cached!(
            tree_sitter_java::LANGUAGE.into(),
            tree_sitter_java::HIGHLIGHTS_QUERY
        ),
        "rb" | "ruby" => cached!(
            tree_sitter_ruby::LANGUAGE.into(),
            tree_sitter_ruby::HIGHLIGHTS_QUERY
        ),
        "php" => cached!(
            tree_sitter_php::LANGUAGE_PHP.into(),
            tree_sitter_php::HIGHLIGHTS_QUERY
        ),
        "yaml" | "yml" => cached!(
            tree_sitter_yaml::LANGUAGE.into(),
            tree_sitter_yaml::HIGHLIGHTS_QUERY
        ),
        "toml" => cached!(
            tree_sitter_toml_ng::LANGUAGE.into(),
            tree_sitter_toml_ng::HIGHLIGHTS_QUERY
        ),
        "lua" => cached!(
            tree_sitter_lua::LANGUAGE.into(),
            tree_sitter_lua::HIGHLIGHTS_QUERY
        ),
        "zig" => cached!(
            tree_sitter_zig::LANGUAGE.into(),
            tree_sitter_zig::HIGHLIGHTS_QUERY
        ),
        "xml" => cached!(
            tree_sitter_xml::LANGUAGE_XML.into(),
            tree_sitter_xml::XML_HIGHLIGHT_QUERY
        ),
        "make" | "makefile" | "mk" => cached!(
            tree_sitter_make::LANGUAGE.into(),
            tree_sitter_make::HIGHLIGHTS_QUERY
        ),
        "diff" | "patch" => cached!(
            tree_sitter_diff::LANGUAGE.into(),
            tree_sitter_diff::HIGHLIGHTS_QUERY
        ),
        "scss" => cached!(
            tree_sitter_scss::language(),
            tree_sitter_scss::HIGHLIGHTS_QUERY
        ),
        "dockerfile" => cached!(
            tree_sitter_dockerfile_updated::language(),
            // The Dockerfile crate ships its query without a Rust constant.
            r#"(comment) @comment
            [(double_quoted_string) (single_quoted_string) (json_string) (heredoc_line)] @string
            [(heredoc_marker) (heredoc_end) "FROM" "AS" "RUN" "CMD" "LABEL" "EXPOSE"
             "ENV" "ADD" "COPY" "ENTRYPOINT" "VOLUME" "USER" "WORKDIR" "ARG" "ONBUILD"
             "STOPSIGNAL" "HEALTHCHECK" "SHELL" "MAINTAINER" "CROSS_BUILD"] @keyword
            ((variable) @constant (#match? @constant "^[A-Z][A-Z_0-9]*$"))"#
        ),
        _ => None,
    }
}

#[test]
fn language_colors() {
    let mut bad = Vec::new();
    for (ext, text, expected) in [
        ("rs", "fn f() {}", 3),
        ("rs", "let n = 12;", 4),
        ("rs", "fn test() {}", 6),
        ("md", "**bold**", 2),
        ("html", "<style>/* sample */</style>", 1),
        ("js", "const x=1", 3),
        ("ts", "const x:number=1", 3),
        ("tsx", "const x=<a/>", 3),
        ("json", "42", 4),
        ("md", "# Title\n", 3),
        ("py", "def f(): pass", 3),
        ("sh", "# hello", 1),
        ("css", "/* hello */", 1),
        ("html", "<!-- hi -->", 1),
        ("go", "// hello", 1),
        ("c", "// hello", 1),
        ("java", "// hello", 1),
        ("rb", "# hi", 1),
        ("php", "<?php // hi", 1),
        ("yaml", "# hi", 1),
        ("toml", "# hi", 1),
        ("lua", "-- hi", 1),
        ("zig", "// hi", 1),
        ("xml", "<!-- hi -->", 1),
        ("make", "# hi\n", 1),
        ("diff", "+hello\n", 2),
        ("scss", "// hi", 1),
        ("dockerfile", "FROM alpine\n", 3),
        ("html", "<script>const x=42</script>", 4),
        ("md", "~~~rust\nfn f(){}\n~~~\n", 6),
    ] {
        let colors = parse(ext, Rope::from_str(text), None)
            .map(|s| s.line_colors(0..s.source.len_lines()))
            .unwrap_or_default();
        if !colors.contains(&expected) {
            bad.push((ext, colors));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn shift_preserves_and_reuses_later_fence() {
    let text = "**first**\n\n~~~rust\nfn answer() { let n = 42; }\n~~~\n";
    let mut syntax = parse("md", Rope::from_str(text), None).unwrap();
    let colors = syntax.line_colors(3..4);
    assert!(colors.contains(&6));
    let fence = syntax.embedded.last().unwrap().1.clone();
    let mut changed = syntax.source.clone();
    changed.insert(3, "雪");
    syntax.shift(changed.clone());
    assert_eq!(syntax.line_colors(3..4), colors);
    let parsed = parse("md", changed, Some(syntax)).unwrap();
    assert!(Arc::ptr_eq(&fence, &parsed.embedded.last().unwrap().1));
    assert_eq!(parsed.line_colors(3..4), colors);
}
