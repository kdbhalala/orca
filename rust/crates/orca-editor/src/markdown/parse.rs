//! Markdown to a flat list of render blocks. Runs off the UI thread; no markup is executable.

use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::{collections::HashMap, ops::Range, sync::Arc};

/// Longest text one block shapes; longer content continues in the next block.
const CHUNK_BYTES: usize = 2000;
const CHUNK_LINES: usize = 40;
const HIGHLIGHT_BYTES: usize = 256 * 1024;
const MAX_COLUMNS: usize = 32;
const MAX_ROW_IMAGES: usize = 32;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// Index into `syntax::palette`; 0 is plain.
    pub color: u8,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    #[default]
    Text,
    Heading(u8),
    Code,
    FrontMatter,
    Row {
        header: bool,
    },
    Rule,
    Image,
    /// A callout's title line, with its kind.
    Title(Callout),
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Callout {
    #[default]
    None,
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Image {
    pub url: String,
    /// Its alternative text within the block's text.
    pub alt: Range<usize>,
    pub link: Option<String>,
}

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
    pub indent: u8,
    /// The enclosing quotes, outermost first.
    pub quotes: Vec<Callout>,
    /// How many of those quotes the block above is also inside.
    pub joined: u8,
    /// Part of a list item written without blank lines.
    pub tight: bool,
    /// A task item's checkbox.
    pub task: Option<bool>,
    /// First and last block of a code, table or front matter run.
    pub first: bool,
    pub last: bool,
    /// Table cell ranges into `text`, and each column's share of the width.
    pub cells: Vec<Range<usize>>,
    pub columns: Arc<[f32]>,
    pub anchor: String,
    pub links: Vec<(Range<usize>, String)>,
    pub spans: Vec<(Range<usize>, Style)>,
    pub images: Vec<Image>,
}

/// The length of `text` that later text cannot change: up to the last blank line between two
/// top-level blocks. Lists, quotes, tables and fences stay open.
pub(super) fn settled(text: &str) -> usize {
    let (mut at, mut end, mut fence, mut blank) = (0, 0, None::<&str>, false);
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m));
        match (fence, marker) {
            (Some(open), Some(m)) if open == m => fence = None,
            (None, _) => {
                let starts_block = line.starts_with(|c: char| c.is_alphabetic() || c == '#')
                    || line.starts_with("```");
                if blank && starts_block && line.ends_with('\n') {
                    end = at;
                }
                fence = marker;
            }
            _ => {}
        }
        blank = fence.is_none() && line.trim().is_empty();
        at += line.len();
    }
    end
}

pub fn parse(source: &str) -> Vec<Arc<Block>> {
    let options = Options::ENABLE_GFM
        | Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    let mut p = State {
        budget: HIGHLIGHT_BYTES,
        ..State::default()
    };
    for event in Parser::new_ext(source, options) {
        p.event(event);
    }
    p.flush();
    p.out
}

#[derive(Default)]
struct State {
    out: Vec<Arc<Block>>,
    block: Block,
    style: Style,
    lists: Vec<Option<u64>>,
    quotes: Vec<Callout>,
    /// Quote levels still open since the last block.
    joined: usize,
    paragraph: bool,
    language: String,
    link: Option<(usize, String)>,
    cell: usize,
    in_table: bool,
    in_image: bool,
    in_comment: bool,
    table_start: usize,
    anchors: HashMap<String, usize>,
    budget: usize,
}

impl State {
    fn append(&mut self, text: &str, style: Style) {
        let start = self.block.text.len();
        self.block.text.push_str(text);
        if style != Style::default() && !text.is_empty() {
            self.block.spans.push((start..self.block.text.len(), style));
        }
    }

    fn event(&mut self, event: Event<'_>) {
        // Only space and links may stand between the images of one row.
        if self.block.kind == Kind::Image && !self.in_image {
            match &event {
                Event::SoftBreak | Event::HardBreak => return,
                Event::Text(t) if t.trim().is_empty() => return,
                Event::Text(_) | Event::Code(_) | Event::InlineHtml(_) => self.flush(),
                _ => {}
            }
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) if self.block.kind == Kind::Code => self.block.text.push_str(&t),
            Event::Text(t) if self.link.is_none() && !self.in_image => self.autolink(&t),
            Event::Text(t) => self.append(&t, self.style),
            // Raw HTML is shown as text and never interpreted; comments stay hidden.
            Event::Html(t) | Event::InlineHtml(t) => {
                self.in_comment |= t.trim_start().starts_with("<!--");
                if !self.in_comment {
                    self.append(&t, self.style);
                } else if t.contains("-->") {
                    self.in_comment = false;
                }
            }
            Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => self.append(
                &t,
                Style {
                    code: true,
                    ..self.style
                },
            ),
            // Today's preview keeps authored line breaks.
            Event::SoftBreak | Event::HardBreak => self.append("\n", self.style),
            Event::TaskListMarker(done) => {
                if self.block.text.ends_with("• ") {
                    self.block.text.truncate(self.block.text.len() - "• ".len());
                }
                self.block.task = Some(done);
            }
            Event::Rule => {
                self.flush();
                self.block.kind = Kind::Rule;
                self.flush();
            }
            Event::FootnoteReference(_) => {}
        }
    }

    fn autolink(&mut self, mut text: &str) {
        while let Some(at) = ["http://", "https://"]
            .iter()
            .filter_map(|s| text.find(s))
            .min()
        {
            let rest = &text[at..];
            let end = rest
                .find(|c: char| c.is_whitespace() || "<>\"`".contains(c))
                .unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ':', ';', '!', '?', ')', '\'']);
            self.append(&text[..at], self.style);
            let start = self.block.text.len();
            self.append(url, self.style);
            self.block
                .links
                .push((start..self.block.text.len(), url.to_owned()));
            text = &rest[url.len()..];
        }
        self.append(text, self.style);
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => self.paragraph = true,
            Tag::Heading { level, .. } => {
                self.flush();
                self.block.kind = Kind::Heading(level as u8);
            }
            Tag::Strong => self.style.bold = true,
            Tag::Emphasis => self.style.italic = true,
            Tag::Strikethrough => self.style.strike = true,
            Tag::List(start) => {
                self.flush();
                self.lists.push(start);
            }
            Tag::Item => {
                self.flush();
                match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let marker = format!("{n}. ");
                        *n = n.saturating_add(1);
                        self.block.text = marker;
                    }
                    _ => self.block.text.push_str("• "),
                }
            }
            Tag::BlockQuote(kind) => {
                self.flush();
                let (callout, title) = match kind {
                    None => (Callout::None, ""),
                    Some(BlockQuoteKind::Note) => (Callout::Note, "Note"),
                    Some(BlockQuoteKind::Tip) => (Callout::Tip, "Tip"),
                    Some(BlockQuoteKind::Important) => (Callout::Important, "Important"),
                    Some(BlockQuoteKind::Warning) => (Callout::Warning, "Warning"),
                    Some(BlockQuoteKind::Caution) => (Callout::Caution, "Caution"),
                };
                self.quotes.push(callout);
                if callout != Callout::None {
                    self.block.kind = Kind::Title(callout);
                    self.append(title, Style::default());
                    self.flush();
                }
            }
            Tag::Table(_) => {
                self.flush();
                self.in_table = true;
                self.table_start = self.out.len();
            }
            Tag::TableHead => {
                self.block.kind = Kind::Row { header: true };
                self.style.bold = true;
            }
            Tag::TableRow => self.block.kind = Kind::Row { header: false },
            Tag::TableCell => self.cell = self.block.text.len(),
            Tag::Link { dest_url, .. } => {
                self.link = Some((self.block.text.len(), dest_url.into_string()));
            }
            Tag::Image { dest_url, .. } if !self.in_table => {
                if self.block.kind != Kind::Image || self.block.images.len() >= MAX_ROW_IMAGES {
                    // A link that opens right here moves to the new block with the image.
                    if let Some((start, _)) = &mut self.link
                        && *start == self.block.text.len()
                    {
                        *start = 0;
                    }
                    self.flush();
                    self.block.kind = Kind::Image;
                } else {
                    self.block.text.push(' ');
                    if let Some((start, _)) = &mut self.link
                        && *start + 1 == self.block.text.len()
                    {
                        *start += 1;
                    }
                }
                self.in_image = true;
                let at = self.block.text.len();
                self.block.images.push(Image {
                    url: dest_url.into_string(),
                    alt: at..at,
                    link: None,
                });
            }
            Tag::MetadataBlock(_) => {
                self.flush();
                self.block.kind = Kind::FrontMatter;
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.block.kind = Kind::Code;
                self.language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split([' ', ',', '{'])
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    CodeBlockKind::Indented => String::new(),
                };
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Strong => {
                self.style.bold = matches!(self.block.kind, Kind::Row { header: true })
            }
            TagEnd::Emphasis => self.style.italic = false,
            TagEnd::Strikethrough => self.style.strike = false,
            TagEnd::Link => {
                if let Some((start, url)) = self.link.take()
                    && start < self.block.text.len()
                {
                    self.block.links.push((start..self.block.text.len(), url));
                }
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quotes.pop();
                self.joined = self.joined.min(self.quotes.len());
            }
            TagEnd::TableCell => {
                self.block.cells.push(self.cell..self.block.text.len());
                self.block.text.push('\t');
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                self.style.bold = false;
                if self.block.text.ends_with('\t') {
                    self.block.text.pop();
                }
                self.flush();
            }
            TagEnd::Table => {
                self.in_table = false;
                self.close_table();
            }
            TagEnd::Image if self.in_image => {
                self.in_image = false;
                if let Some(image) = self.block.images.last_mut() {
                    image.alt.end = self.block.text.len();
                    image.link = self
                        .link
                        .as_ref()
                        .filter(|(start, _)| *start == image.alt.start)
                        .map(|(_, url)| url.clone());
                }
            }
            TagEnd::Paragraph
            | TagEnd::Item
            | TagEnd::Heading(_)
            | TagEnd::CodeBlock
            | TagEnd::MetadataBlock(_)
            | TagEnd::HtmlBlock => self.flush(),
            _ => {}
        }
    }

    fn close_table(&mut self) {
        let rows = &mut self.out[self.table_start..];
        let mut widths: Vec<usize> = Vec::new();
        for row in rows.iter() {
            widths.resize(widths.len().max(row.cells.len()), 3);
            for (width, cell) in widths.iter_mut().zip(&row.cells) {
                let chars = row.text[cell.clone()].chars().take(60).count();
                *width = (*width).max(chars);
            }
        }
        let total = widths.iter().sum::<usize>().max(1) as f32;
        let columns: Arc<[f32]> = widths.iter().map(|w| *w as f32 / total).collect();
        let count = rows.len();
        for (i, row) in rows.iter_mut().enumerate() {
            let row = Arc::make_mut(row);
            row.columns = columns.clone();
            row.first = i == 0;
            row.last = i + 1 == count;
        }
    }

    fn highlight(&mut self) {
        let text = &self.block.text;
        if self.language.is_empty() || text.len() > self.budget {
            return;
        }
        self.budget = self.budget.saturating_sub(text.len() + 1024);
        let rope = ropey::Rope::from_str(text);
        let key = crate::language::detect(&self.language, &rope);
        let Some(syntax) = crate::syntax::parse(key, rope, None) else {
            return;
        };
        let colors = syntax.colors(0..text.len());
        let mut start = 0;
        while start < colors.len() {
            let color = colors[start];
            let end = start + colors[start..].iter().take_while(|c| **c == color).count();
            if color != 0 && text.get(start..end).is_some() {
                self.block.spans.push((
                    start..end,
                    Style {
                        color,
                        ..Style::default()
                    },
                ));
            }
            start = end;
        }
    }

    fn flush(&mut self) {
        if self.block.kind == Kind::Code {
            self.highlight();
        }
        let mut block = std::mem::take(&mut self.block);
        // A table row or image that is still open keeps collecting.
        let empty = block.text.is_empty() && block.cells.is_empty() && block.task.is_none();
        if empty && !matches!(block.kind, Kind::Rule | Kind::Image | Kind::Code) {
            self.block.kind = block.kind;
            return;
        }
        while block.text.ends_with('\n') {
            block.text.pop();
        }
        // The trim above may have shortened the text under any range.
        let end = block.text.len();
        let clamp = |r: &mut Range<usize>| *r = r.start.min(end)..r.end.min(end);
        block.images.iter_mut().for_each(|i| clamp(&mut i.alt));
        block.cells.iter_mut().for_each(clamp);
        block.spans.iter_mut().for_each(|s| clamp(&mut s.0));
        block.links.iter_mut().for_each(|l| clamp(&mut l.0));
        if let Kind::Heading(_) = block.kind {
            block.anchor = self.anchor(&block.text);
        }
        block.indent = self.lists.len().saturating_sub(1).min(8) as u8;
        block.quotes = self.quotes.iter().copied().take(8).collect();
        block.joined = self.joined.min(block.quotes.len()) as u8;
        self.joined = self.quotes.len();
        let paragraph = std::mem::take(&mut self.paragraph);
        block.tight = !self.lists.is_empty() && !paragraph;
        if block.kind == Kind::Image {
            block.first = true;
            block.last = true;
            self.out.push(Arc::new(block));
            return;
        }
        if matches!(block.kind, Kind::Row { .. })
            && block.cells.len() <= MAX_COLUMNS
            && block.text.len() <= CHUNK_BYTES * 2
        {
            self.out.push(Arc::new(block));
            return;
        }
        if matches!(block.kind, Kind::Row { .. }) {
            block.kind = Kind::Text;
            block.cells.clear();
        }
        split(block, &mut self.out);
    }

    fn anchor(&mut self, text: &str) -> String {
        let slug: String = text
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || " _-".contains(*c))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let count = self.anchors.entry(slug.clone()).or_insert(0);
        let anchor = if *count > 0 {
            format!("{slug}-{count}")
        } else {
            slug
        };
        *count += 1;
        anchor
    }
}

/// Byte length of the next chunk, and whether a newline ends it.
fn cut(text: &str) -> (usize, bool) {
    if let Some((at, _)) = text.match_indices('\n').nth(CHUNK_LINES - 1)
        && at <= CHUNK_BYTES
    {
        return (at, true);
    }
    if text.len() <= CHUNK_BYTES {
        return (text.len(), false);
    }
    let mut max = CHUNK_BYTES;
    while !text.is_char_boundary(max) {
        max -= 1;
    }
    match (text[..max].rfind('\n'), text[..max].rfind(' ')) {
        (Some(at), _) => (at, true),
        (None, Some(at)) if at > 0 => (at + 1, false),
        _ => (max, false),
    }
}

fn split(block: Block, out: &mut Vec<Arc<Block>>) {
    if cut(&block.text).0 == block.text.len() {
        let mut block = block;
        block.first = true;
        block.last = true;
        out.push(Arc::new(block));
        return;
    }
    let mut start = 0;
    // Both lists are in text order, so each chunk scans forward from the last one.
    let (mut spans, mut links) = (0, 0);
    let mut spans_sorted = block.spans.clone();
    spans_sorted.sort_by_key(|s| s.0.start);
    while start < block.text.len() {
        let (len, newline) = cut(&block.text[start..]);
        let end = start + len;
        let inside = |r: &Range<usize>| {
            let (a, b) = (r.start.max(start), r.end.min(end));
            (a < b).then(|| a - start..b - start)
        };
        while spans < spans_sorted.len() && spans_sorted[spans].0.end <= start {
            spans += 1;
        }
        while links < block.links.len() && block.links[links].0.end <= start {
            links += 1;
        }
        out.push(Arc::new(Block {
            text: block.text[start..end].to_owned(),
            first: start == 0,
            last: end + usize::from(newline) >= block.text.len(),
            spans: spans_sorted[spans..]
                .iter()
                .take_while(|s| s.0.start < end)
                .filter_map(|(r, s)| Some((inside(r)?, *s)))
                .collect(),
            links: block.links[links..]
                .iter()
                .take_while(|l| l.0.start < end)
                .filter_map(|(r, u)| Some((inside(r)?, u.clone())))
                .collect(),
            anchor: if start == 0 {
                block.anchor.clone()
            } else {
                String::new()
            },
            images: Vec::new(),
            quotes: block.quotes.clone(),
            joined: if start == 0 {
                block.joined
            } else {
                block.quotes.len() as u8
            },
            task: block.task.filter(|_| start == 0),
            columns: block.columns.clone(),
            cells: Vec::new(),
            ..block
        }));
        start = end + usize::from(newline);
    }
}
