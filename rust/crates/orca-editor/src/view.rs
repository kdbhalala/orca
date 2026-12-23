use super::{Buffer, markdown, picture, syntax};
use gpui::prelude::FluentBuilder;
use gpui::*;
use markdown::{MarkdownView, Resources};
use orca_ui::OrcaTheme;
use orca_ui::buffer::Indent;
use std::{ops::Range, path::Path, sync::Arc};
mod bar;
mod conflicts;
pub use conflicts::{Choice, ConflictFiles, OpenConflict};
mod find;
mod input;
mod layout;
pub use layout::text_run;
mod preview;
mod tabs;
mod viewer;

pub trait Storage: Resources {
    fn read(&self) -> Result<Vec<u8>, String>;
    fn save(&self, expected: &[u8], bytes: &[u8]) -> Result<bool, String>;
    /// The open file and its workspace folder; previews need them.
    fn path(&self) -> Option<&Path> {
        None
    }
    fn root(&self) -> Option<&Path> {
        None
    }
}
pub struct Editor {
    review: Option<conflicts::Review>,
    viewer: viewer::Viewer,
    preview: Option<Entity<MarkdownView>>,
    /// Whether the rendered view (Markdown or SVG) replaces the source.
    rendered: bool,
    storage: Arc<dyn Storage>,
    ext: String,
    buffer: Option<Buffer>,
    indent: Option<Indent>,
    watcher: Option<Task<()>>,
    busy: bool,
    error: String,
    conflict: Option<Vec<u8>>,
    focus: FocusHandle,
    refocus: bool,
    view: layout::View,
    /// Char to scroll to on the next frame, and whether to center it.
    reveal: Option<(usize, bool)>,
    /// Column each caret aims for across vertical moves.
    goal: Vec<Option<Pixels>>,
    drag: Option<layout::Drag>,
    marked: Option<Range<usize>>,
    syntax: Option<syntax::Syntax>,
    parsed: Option<u64>,
    parse_task: Option<Task<()>>,
    find: Option<bool>,
    find_field: Option<Entity<orca_ui::TextField>>,
    replace_field: Option<Entity<orca_ui::TextField>>,
    goto_field: Option<Entity<orca_ui::TextField>>,
    _find_subs: Vec<Subscription>,
    query: String,
    replacement: String,
    regex: bool,
    case: bool,
    matches: Vec<Range<usize>>,
    matched: Option<find::Query>,
    matching: Option<(find::Query, Task<()>)>,
    /// Last Cmd-D selection, and whether it matches whole words only.
    occurrence: Option<(Range<usize>, bool)>,
    wrap: bool,
    pub closing: bool,
    pub discard: bool,
}
impl Editor {
    pub fn open(storage: Arc<dyn Storage>, ext: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self::empty(storage, ext, cx);
        this.add_preview(cx);
        this.rendered = this.preview.is_some() || picture::supported(&this.ext);
        if this.ext == "svg" {
            this.read(cx);
        } else if picture::supported(&this.ext) {
            this.load_picture(cx)
        } else if orca_fs::ops::has_binary_file_extension(&format!("file.{}", this.ext)) {
            this.error = "Cannot edit binary files".into()
        } else {
            this.read(cx);
        }
        this
    }
    pub fn from_buffer(
        storage: Arc<dyn Storage>,
        ext: String,
        b: Buffer,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::empty(storage, ext, cx);

        this.indent = Some(b.detect_indent());
        this.buffer = Some(b);
        this.changed(cx);
        this
    }
    pub fn find_text(&mut self, query: String, cx: &mut Context<Self>) {
        self.find = Some(false);
        self.rendered = false;
        self.changed(cx);
        self.query.clone_from(&query);
        self.ensure_find_fields(cx);
        if let Some(f) = &self.find_field {
            f.update(cx, |f, cx| f.set_value(&query, cx));
        }
        cx.notify();
    }
    fn empty(storage: Arc<dyn Storage>, ext: String, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(old) = this.viewer.picture.take() {
                cx.drop_image(old.image, None)
            }
        })
        .detach();
        Self {
            viewer: Default::default(),
            review: None,
            preview: None,
            rendered: false,
            storage,
            ext,
            buffer: None,
            indent: None,
            watcher: None,
            busy: false,
            error: String::new(),
            conflict: None,
            focus: cx.focus_handle(),
            refocus: false,
            view: layout::View::default(),
            reveal: None,
            goal: Vec::new(),
            drag: None,
            marked: None,
            syntax: None,
            parsed: None,
            parse_task: None,
            find: None,
            find_field: None,
            replace_field: None,
            goto_field: None,
            _find_subs: Vec::new(),
            query: String::new(),
            replacement: String::new(),
            regex: false,
            case: false,
            matches: Vec::new(),
            matched: None,
            matching: None,
            occurrence: None,
            wrap: false,
            closing: false,
            discard: false,
        }
    }
    fn read(&mut self, cx: &mut Context<Self>) {
        let before = self.buffer.as_ref().map(|b| b.state.revision);

        self.busy = true;
        let storage = self.storage.clone();
        let task = cx
            .background_executor()
            .spawn(async move { Buffer::load(&storage.read()?).map_err(|e| e.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(b) if before != this.buffer.as_ref().map(|buf| buf.state.revision) => {
                        this.conflict = Some(b.bytes());
                        this.error = "Reload cancelled because you edited the file.".into();
                    }
                    Ok(b) => {
                        this.indent = Some(b.detect_indent());
                        this.buffer = Some(b);
                        this.parse_task = None;
                        this.matched = None;
                        this.matching = None;
                        this.matches.clear();
                        this.goal.clear();
                        this.conflict = None;
                        this.error.clear();
                        this.syntax = None;
                        this.parsed = None;
                        this.marked = None;
                        this.changed(cx);
                        if before.is_none() {
                            this.reveal_block()
                        }
                        // Editable SVG shows the picture of what was just read.
                        if picture::supported(&this.ext) {
                            this.load_picture(cx)
                        }
                    }
                    Err(e) => this.error = e,
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub fn dirty(&self) -> bool {
        self.buffer.as_ref().is_some_and(Buffer::dirty)
    }
    pub fn text(&self) -> Option<String> {
        self.buffer.as_ref().map(|b| b.text().to_string())
    }
    fn save(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.busy || (!force && (self.conflict.is_some() || !self.dirty())) {
            return;
        }
        let Some(b) = &mut self.buffer else { return };
        self.busy = true;
        let expected = if force {
            self.conflict.take().unwrap_or_default()
        } else {
            b.original()
        };
        let snapshot = b.begin_save();
        let bytes = b.encode(&snapshot);
        let storage = self.storage.clone();
        let task = cx.background_executor().spawn(async move {
            if storage.save(&expected, &bytes)? {
                Ok(None)
            } else {
                let disk = storage.read()?;
                Buffer::load(&disk).map_err(|e| e.to_string())?;
                Ok::<_, String>(Some(disk))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.error.clear();
                match result {
                    Ok(None) => {
                        if let Some(b) = &mut this.buffer {
                            b.saved = snapshot;
                        }
                    }
                    Ok(disk) => this.conflict = disk,
                    Err(e) => this.error = e,
                }
                cx.notify()
            });
        })
        .detach()
    }
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.refresh_blocks();
        cx.notify();
        self.update_preview(cx);
        // The source is not on screen, so its syntax tree would only hold memory.
        if self.rendered && self.preview.is_some() {
            self.syntax = None;
            self.parse_task = None;
            self.parsed = None;
            return;
        }
        let Some(b) = &self.buffer else { return };
        let rev = b.state.revision;
        if b.text().len_bytes() > 10_000_000 {
            self.syntax = None;
            self.parse_task = None;
            self.parsed = None;
            return;
        }
        // Restarting a first parse on every key would pile up full parses.
        if self.parsed == Some(rev) || (self.syntax.is_none() && self.parse_task.is_some()) {
            return;
        }
        let rope = b.text().clone();
        if let Some(s) = &mut self.syntax {
            s.shift(rope.clone());
        }
        let old = self.syntax.clone();
        let ext = self.ext.clone();
        self.parsed = Some(rev);
        self.parse_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(35))
                .await;
            let syntax = cx
                .background_executor()
                .spawn(async move { syntax::parse(&ext, rope, old) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // A parse that ran out of time keeps the old colors.
                if syntax.is_some() {
                    this.syntax = syntax;
                }
                this.parse_task = None;
                cx.notify();
                // Catch up with what was typed during a first parse.
                if this
                    .buffer
                    .as_ref()
                    .is_some_and(|b| b.state.revision != rev)
                {
                    this.changed(cx);
                }
            });
        }));
    }
}
impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            w.focus(&self.focus, cx);
        }
        self.refresh_matches(cx);
        let theme = OrcaTheme::from_app(cx);
        let mut root = div()
            .p(px(8.))
            .gap(px(6.))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background())
            .text_color(theme.foreground())
            .text_size(px(theme.styleguide.subtext_font_px))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .children(self.conflict_bar(cx))
            .when(!self.picture_only(), |d| d.child(self.bar(cx)));
        if !self.error.is_empty() {
            root = root.child(
                div()
                    .text_color(theme.destructive())
                    .child(self.error.clone()),
            )
        }
        if self.picture_only() || (self.rendered && picture::supported(&self.ext)) {
            return root.child(self.picture_view(cx));
        }
        if self.rendered
            && let Some(preview) = &self.preview
        {
            return root.child(div().flex_1().min_h_0().child(preview.clone()));
        }
        if self.buffer.is_some() {
            root = root.child(self.surface(cx));
        }
        root
    }
}

impl Editor {
    pub fn watch_local(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        use orca_fs::watch::{WatchManager, paths_equal_clean};
        static MANAGER: std::sync::LazyLock<WatchManager> =
            std::sync::LazyLock::new(WatchManager::new);
        let storage = self.storage.clone();
        self.watcher = Some(cx.spawn(async move |this, cx| {
            let Some((path, mut sub)) = cx
                .background_executor()
                .spawn(async move {
                    let file = orca_fs::ops::canonicalize_clean(&path);
                    let sub = MANAGER.watch_default(file.parent()?).ok()?;
                    Some((file, sub))
                })
                .await
            else {
                return;
            };
            while let Some(events) = sub.recv().await {
                if !events
                    .iter()
                    .any(|e| paths_equal_clean(&path, std::path::Path::new(&e.absolute_path)))
                {
                    continue;
                }
                if this
                    .update(cx, |this, cx| {
                        if this.picture_only() {
                            this.load_picture(cx);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(true)
                {
                    continue;
                }
                let file = storage.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes = file.read()?;
                        Buffer::load(&bytes).map_err(|e| e.to_string())?;
                        Ok::<_, String>(bytes)
                    })
                    .await;
                if this
                    .update(cx, |this, cx| {
                        if this.busy {
                            return;
                        }
                        if let Some(b) = &this.buffer {
                            match result {
                                Ok(bytes) => {
                                    this.conflict = (bytes != b.original()).then_some(bytes)
                                }
                                Err(e) => this.error = e,
                            }
                            cx.notify()
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}
