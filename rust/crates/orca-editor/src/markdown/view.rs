//! Document state: parsing, images, selection, find and navigation.

use super::{Block, Resources, Target, parse, target};
use crate::picture::{self, Picture};
use gpui::*;
use orca_os::desktop::DesktopPermit;
use orca_ui::{TextField, TextFieldEvent};
use ropey::Rope;
use std::{collections::HashMap, ops::Range, path::PathBuf, sync::Arc, time::Duration};

/// Decoded pixels one document keeps; later images show their alt text.
const IMAGE_PIXELS: u64 = 48_000_000;
const MAX_MATCHES: usize = 10_000;

/// A link the host must open; anchors and web links are handled here.
pub enum Open {
    File(PathBuf, Option<String>),
    Outside(PathBuf),
}

/// A block and a byte offset in its text.
pub type At = (usize, usize);

pub(super) enum Loaded {
    Loading,
    Ready(Picture),
    Failed,
}

pub struct MarkdownView {
    files: Arc<dyn Resources>,
    pub(super) root: PathBuf,
    pub(super) base: PathBuf,
    pub(super) blocks: Vec<Arc<Block>>,
    pub(super) list: ListState,
    /// Pane width, read before the list is borrowed for drawing.
    pub(super) width: Pixels,
    /// No page margins: the host draws its own box around the text.
    pub flush: bool,
    source: Option<Rope>,
    parse_task: Option<Task<()>>,
    /// Whether the blocks lag behind the source.
    stale: bool,
    pub(super) images: HashMap<String, Loaded>,
    pub(super) focus: FocusHandle,
    pub(super) selection: Option<(At, At)>,
    pub(super) dragging: bool,
    pub(super) find: Option<Entity<TextField>>,
    find_sub: Option<Subscription>,
    query: String,
    pub(super) matches: Vec<(usize, Range<usize>)>,
    pub(super) current: usize,
    anchor: Option<String>,
    /// Growing text: the bytes before this are parsed for good, into these blocks.
    stable: (String, Vec<Arc<Block>>),
}

impl EventEmitter<Open> for MarkdownView {}

impl MarkdownView {
    /// Whether the last block's end is in view.
    #[must_use]
    pub fn at_end(&self) -> bool {
        self.blocks.len().checked_sub(1).is_some_and(|last| {
            self.list
                .bounds_for_item(last)
                .is_some_and(|b| b.bottom() <= self.list.viewport_bounds().bottom() + gpui::px(1.))
        })
    }

    /// Links and images stay inside `root`.
    pub fn new(files: Arc<dyn Resources>, root: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            for (_, image) in this.images.drain() {
                if let Loaded::Ready(p) = image {
                    cx.drop_image(p.image, None);
                }
            }
        })
        .detach();
        Self {
            files,
            base: root.clone(),
            root,
            blocks: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            flush: false,
            width: px(0.),
            source: None,
            parse_task: None,
            stale: false,
            images: HashMap::new(),
            focus: cx.focus_handle(),
            selection: None,
            dragging: false,
            find: None,
            find_sub: None,
            query: String::new(),
            matches: Vec::new(),
            current: 0,
            anchor: None,
            stable: Default::default(),
        }
    }

    /// Parses at once, and for text that only grew, only what follows its last finished block.
    /// For a host that draws the blocks itself with `row`.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !text.starts_with(self.stable.0.as_str()) {
            self.stable = Default::default();
        }
        let from = self.stable.0.len();
        let end = from + super::settled(&text[from..]);
        if end > from {
            self.stable.1.extend(parse(&text[from..end]));
            self.stable.0.push_str(&text[from..end]);
        }
        let mut blocks = self.stable.1.clone();
        blocks.extend(parse(&text[end..]));
        self.set_blocks(blocks, cx);
    }

    /// Shows blocks the host built, such as plain text or a diff.
    pub fn set_blocks(&mut self, blocks: Vec<Arc<Block>>, cx: &mut Context<Self>) {
        self.show(blocks, cx);
    }

    /// Shows `text` whose relative links start at `base`. Changes are parsed at most every 100 ms.
    pub fn set_source(&mut self, text: impl Into<Rope>, base: PathBuf, cx: &mut Context<Self>) {
        let text = text.into();
        if self.source.as_ref() == Some(&text) && self.base == base {
            return;
        }
        let wait = if self.source.is_none() { 0 } else { 100 };
        self.source = Some(text.clone());
        self.base = base;
        self.stale = true;
        // Replacing the task drops a parse that has not started yet.
        self.parse_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait))
                .await;
            let blocks = cx
                .background_executor()
                .spawn(async move { parse(&text.to_string()) })
                .await;
            let _ = this.update(cx, |this, cx| this.show(blocks, cx));
        }));
    }

    /// Replaces only the blocks that changed, so the rest keep their layout and scroll position.
    fn show(&mut self, blocks: Vec<Arc<Block>>, cx: &mut Context<Self>) {
        let head = self
            .blocks
            .iter()
            .zip(&blocks)
            .take_while(|(a, b)| a == b)
            .count();
        let tail = self.blocks[head..]
            .iter()
            .rev()
            .zip(blocks[head..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old = head..self.blocks.len() - tail;
        if self.blocks.is_empty() {
            // A splice would push an empty list's scroll position past the new items.
            self.list.reset(blocks.len());
        } else if !old.is_empty() || blocks.len() != self.blocks.len() {
            self.selection = None;
            self.list.splice(old, blocks.len() - tail - head);
        }
        self.blocks = blocks;
        self.stale = false;
        // A block's bottom gap depends on the block after it.
        if head > 0 {
            self.list.remeasure_items(head - 1..head);
        }
        let used: std::collections::HashSet<&str> = self
            .blocks
            .iter()
            .flat_map(|b| b.images.iter().map(|i| i.url.as_str()))
            .collect();
        self.images.retain(|url, image| {
            let keep = used.contains(url.as_str());
            if !keep && let Loaded::Ready(p) = image {
                cx.drop_image(p.image.clone(), None);
            }
            keep
        });
        self.search();
        if let Some(anchor) = self.anchor.take() {
            self.reveal_anchor(&anchor, cx);
        }
        cx.notify();
    }

    /// Scrolls to a heading, now or once the document is parsed.
    pub fn reveal_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if self.blocks.is_empty() || self.stale {
            self.anchor = Some(anchor.to_owned());
        } else if let Some(i) = self.blocks.iter().position(|b| b.anchor == anchor) {
            self.list.scroll_to(ListOffset {
                item_ix: i,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn blocks(&self) -> &[Arc<Block>] {
        &self.blocks
    }

    pub fn scroll_top(&self) -> usize {
        self.list.logical_scroll_top().item_ix
    }

    pub fn scroll_to_block(&self, block: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: block,
            offset_in_item: px(0.),
        });
    }

    /// Where a block was last drawn.
    pub fn block_bounds(&self, block: usize) -> Option<Bounds<Pixels>> {
        self.list.bounds_for_item(block)
    }

    pub fn failed_images(&self) -> usize {
        self.images
            .values()
            .filter(|i| matches!(i, Loaded::Failed))
            .count()
    }

    /// True once every image on screen is decoded or has failed.
    pub fn settled(&self) -> bool {
        !self.images.values().any(|i| matches!(i, Loaded::Loading))
    }

    pub fn open_url(&mut self, url: &str, cx: &mut Context<Self>) {
        match target(&self.base, &self.root, url) {
            Some(Target::Anchor(anchor)) => self.reveal_anchor(&anchor, cx),
            Some(Target::External(url)) => {
                if let Some(permit) = DesktopPermit::acquire() {
                    orca_ui::desktop::open_external(cx, permit, &url);
                }
            }
            Some(Target::File(path, anchor)) => cx.emit(Open::File(path, anchor)),
            Some(Target::Outside(path)) => cx.emit(Open::Outside(path)),
            None => {}
        }
    }

    /// Loads an image the first time its block is drawn.
    pub(super) fn load(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.images.contains_key(url) {
            return;
        }
        let remote = url.starts_with("http://") || url.starts_with("https://");
        // Only workspace files are read for local images.
        let path = match target(&self.base, &self.root, url) {
            Some(Target::File(path, _)) if !remote => Some(path),
            _ => None,
        };
        if !remote && path.is_none() {
            self.images.insert(url.to_owned(), Loaded::Failed);
            return;
        }
        self.images.insert(url.to_owned(), Loaded::Loading);
        let files = self.files.clone();
        let url = url.to_owned();
        let source = url.clone();
        let task = cx.background_executor().spawn(async move {
            let bytes = match path {
                Some(path) => files.read_file(&path),
                None => files.fetch(&source),
            }?;
            picture::decode(&bytes, false)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.images.contains_key(&url) {
                    return;
                }
                let used: u64 = this
                    .images
                    .values()
                    .filter_map(|i| match i {
                        Loaded::Ready(p) => Some(u64::from(p.width) * u64::from(p.height)),
                        _ => None,
                    })
                    .sum();
                let image = match result {
                    Ok(p) if used + u64::from(p.width) * u64::from(p.height) <= IMAGE_PIXELS => {
                        Loaded::Ready(p)
                    }
                    _ => Loaded::Failed,
                };
                for (i, block) in this.blocks.iter().enumerate() {
                    if block.images.iter().any(|i| i.url == url) {
                        this.list.remeasure_items(i..i + 1);
                    }
                }
                this.images.insert(url, image);
                cx.notify();
            });
        })
        .detach();
    }

    /// The selected text as copied to the clipboard.
    pub fn selection_text(&self) -> String {
        let Some((a, b)) = self.selection else {
            return String::new();
        };
        let (from, to) = (a.min(b), a.max(b));
        let mut out = String::new();
        let count = (to.0 + 1).saturating_sub(from.0);
        for (i, block) in self.blocks.iter().enumerate().skip(from.0).take(count) {
            let start = if i == from.0 { from.1 } else { 0 };
            let end = if i == to.0 { to.1 } else { block.text.len() };
            if i > from.0 {
                let joined = !block.first || matches!(block.kind, super::Kind::Row { .. });
                out.push_str(if joined { "\n" } else { "\n\n" });
            }
            out.push_str(block.text.get(start..end).unwrap_or_default());
        }
        out
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.blocks.last() {
            self.selection = Some(((0, 0), (self.blocks.len() - 1, last.text.len())));
            cx.notify();
        }
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let query = self.query.clone();
            let field = cx.new(|cx| {
                TextField::new("Find in preview", cx)
                    .with_value(query)
                    .density(orca_ui::primitives::InputDensity::Compact)
            });
            self.find_sub = Some(cx.subscribe(&field, |this, _, event, cx| match event {
                TextFieldEvent::Changed(next) => this.find_text(next.clone(), cx),
                TextFieldEvent::Submit => this.find_next(false, cx),
                TextFieldEvent::Cancel => this.close_find(cx),
                TextFieldEvent::Focused => {}
            }));
            self.find = Some(field);
            self.search();
        }
        if let Some(field) = &self.find {
            orca_ui::text_field::focus_field(field, window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, cx: &mut Context<Self>) {
        self.find = None;
        self.find_sub = None;
        self.matches.clear();
        cx.notify();
    }

    pub fn find_text(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self.search();
        self.current = 0;
        self.reveal_match();
        cx.notify();
    }

    /// The current match position and the number of matches.
    pub fn match_count(&self) -> (usize, usize) {
        let at = if self.matches.is_empty() {
            0
        } else {
            self.current + 1
        };
        (at, self.matches.len())
    }

    fn search(&mut self) {
        self.matches.clear();
        if self.query.is_empty() {
            return;
        }
        let Ok(regex) = regex::RegexBuilder::new(&regex::escape(&self.query))
            .case_insensitive(true)
            .build()
        else {
            return;
        };
        self.matches = self
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(i, b)| regex.find_iter(&b.text).map(move |m| (i, m.range())))
            .take(MAX_MATCHES)
            .collect();
        self.current = self.current.min(self.matches.len().saturating_sub(1));
    }

    pub(super) fn find_next(&mut self, back: bool, cx: &mut Context<Self>) {
        let n = self.matches.len();
        if n > 0 {
            self.current = (self.current + if back { n - 1 } else { 1 }) % n;
            self.reveal_match();
            cx.notify();
        }
    }

    fn reveal_match(&self) {
        if let Some((block, _)) = self.matches.get(self.current) {
            self.list.scroll_to_reveal_item(*block);
        }
    }

    pub(super) fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let m = e.keystroke.modifiers;
        let cmd = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        };
        let key = e.keystroke.key.as_str();
        // Keys bubbling out of the find field belong to the field.
        if !self.focus.is_focused(w) && !matches!((cmd, key), (true, "f") | (false, "escape")) {
            return;
        }
        let page = self.list.viewport_bounds().size.height * 0.9;
        match (cmd, key) {
            (false, "up") => self.list.scroll_by(px(-40.)),
            (false, "down") => self.list.scroll_by(px(40.)),
            (false, "pageup") => self.list.scroll_by(-page),
            (false, "pagedown") => self.list.scroll_by(page),
            (false, "space") if self.find.is_none() => {
                self.list.scroll_by(if m.shift { -page } else { page });
            }
            (false, "home") | (true, "up") => self.scroll_to_block(0),
            (false, "end") | (true, "down") => self.list.scroll_to_end(),
            (true, "a") => self.select_all(cx),
            (true, "f") => self.open_find(w, cx),
            (true, "c") => {
                let text = self.selection_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            (false, "enter") if self.find.is_some() => self.find_next(m.shift, cx),
            (false, "escape") if self.find.is_some() => self.close_find(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}
