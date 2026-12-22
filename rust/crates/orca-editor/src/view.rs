use super::{Buffer, syntax};
use gpui::*;
use orca_ui::OrcaTheme;
use std::{ops::Range, sync::Arc};
mod input;

pub trait Storage: Send + Sync {
    fn read(&self) -> Result<Vec<u8>, String>;
    fn save(&self, expected: &[u8], bytes: &[u8]) -> Result<bool, String>;
}
pub struct Editor {
    storage: Arc<dyn Storage>,
    ext: String,
    buffer: Option<Buffer>,
    watcher: Option<Task<()>>,
    busy: bool,
    matches: Vec<Range<usize>>,
    error: String,
    conflict: Option<Vec<u8>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    wrapped: ListState,
    anchor: Option<usize>,
    marked: Option<Range<usize>>,
    syntax: Option<syntax::Syntax>,
    parsed: Option<u64>,
    parse_task: Option<Task<()>>,
    find: Option<bool>,
    find_field: Option<Entity<orca_ui::TextField>>,
    replace_field: Option<Entity<orca_ui::TextField>>,
    _find_subs: Vec<Subscription>,
    query: String,
    replacement: String,
    regex: bool,
    case: bool,
    wrap: bool,
    pub closing: bool,
    pub discard: bool,
}
impl Editor {
    pub fn open(storage: Arc<dyn Storage>, ext: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self::empty(storage, ext, cx);
        if orca_fs::ops::has_binary_file_extension(&format!("file.{}", this.ext)) {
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
        this.syntax = syntax::parse(&this.ext, b.text().to_string(), None);
        this.buffer = Some(b);
        this
    }
    pub fn find_text(&mut self, query: String, cx: &mut Context<Self>) {
        self.find = Some(false);
        self.query.clone_from(&query);
        self.ensure_find_fields(cx);
        if let Some(f) = &self.find_field {
            f.update(cx, |f, cx| f.set_value(&query, cx));
        }
        cx.notify();
    }
    fn ensure_find_fields(&mut self, cx: &mut Context<Self>) {
        if self.find_field.is_some() {
            return;
        }
        let q = self.query.clone();
        let r = self.replacement.clone();
        let find_field = cx.new(|cx| {
            orca_ui::TextField::new("Find", cx)
                .with_value(q)
                .density(orca_ui::primitives::InputDensity::Compact)
        });
        let replace_field = cx.new(|cx| {
            orca_ui::TextField::new("Replace", cx)
                .with_value(r)
                .density(orca_ui::primitives::InputDensity::Compact)
        });
        let sub_f = cx.subscribe(
            &find_field,
            |this, _, event: &orca_ui::TextFieldEvent, cx| match event {
                orca_ui::TextFieldEvent::Changed(next) => {
                    this.query.clone_from(next);
                    cx.notify();
                }
                orca_ui::TextFieldEvent::Focused => {
                    this.find = Some(false);
                    cx.notify();
                }
                orca_ui::TextFieldEvent::Submit => {
                    this.search(false, cx);
                    cx.notify();
                }
                orca_ui::TextFieldEvent::Cancel => {
                    this.close_find(None, cx);
                }
            },
        );
        let sub_r = cx.subscribe(
            &replace_field,
            |this, _, event: &orca_ui::TextFieldEvent, cx| match event {
                orca_ui::TextFieldEvent::Changed(next) => {
                    this.replacement.clone_from(next);
                    cx.notify();
                }
                orca_ui::TextFieldEvent::Focused => {
                    this.find = Some(true);
                    cx.notify();
                }
                orca_ui::TextFieldEvent::Submit => {
                    this.search(false, cx);
                    cx.notify();
                }
                orca_ui::TextFieldEvent::Cancel => {
                    this.close_find(None, cx);
                }
            },
        );
        self.find_field = Some(find_field);
        self.replace_field = Some(replace_field);
        self._find_subs = vec![sub_f, sub_r];
    }
    pub(super) fn close_find(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.find = None;
        self.find_field = None;
        self.replace_field = None;
        self._find_subs.clear();
        if let Some(w) = window {
            w.focus(&self.focus, cx);
        }
        cx.notify();
    }
    fn empty(storage: Arc<dyn Storage>, ext: String, cx: &mut Context<Self>) -> Self {
        Self {
            storage,
            ext,
            buffer: None,
            watcher: None,
            busy: false,
            matches: vec![],
            error: String::new(),
            conflict: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            wrapped: ListState::new(0, ListAlignment::Top, px(64.)),
            anchor: None,
            marked: None,
            syntax: None,
            parsed: None,
            parse_task: None,
            find: None,
            find_field: None,
            replace_field: None,
            _find_subs: Vec::new(),
            query: String::new(),
            replacement: String::new(),
            regex: false,
            case: false,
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
                        this.buffer = Some(b);
                        this.parse_task = None;
                        this.conflict = None;
                        this.error.clear();
                        this.syntax = None;
                        this.parsed = None;
                        this.marked = None;
                        this.anchor = None;
                        this.changed(cx)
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
        cx.notify();
        let Some(b) = &self.buffer else { return };
        let rev = b.state.revision;
        if self.wrap && self.wrapped.item_count() != b.text().len_lines() {
            self.wrapped.reset(b.text().len_lines());
        }
        if b.text().len_bytes() > 1_000_000 {
            self.syntax = None;
            self.parse_task = None;
            self.parsed = None;
            return;
        }
        if self.parsed == Some(rev) {
            return;
        }
        let rope = b.text().clone();
        if let Some(s) = &mut self.syntax {
            s.shift(rope.to_string());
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
                .spawn(async move { syntax::parse(&ext, rope.to_string(), old) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.syntax = syntax;
                cx.notify()
            });
        }));
    }
    fn search(&mut self, replace: bool, cx: &mut Context<Self>) {
        let Some(b) = &mut self.buffer else { return };
        if self.query.is_empty() {
            return;
        }
        let pat = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        let re = match regex::RegexBuilder::new(&pat)
            .case_insensitive(!self.case)
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                self.error = e.to_string();
                return;
            }
        };
        let s = b.text().to_string();
        let pos = b.text().char_to_byte(b.state.selections[0].end);
        self.error.clear();
        if replace {
            let result = if self.regex {
                re.replace_all(&s, self.replacement.as_str())
            } else {
                re.replace_all(&s, regex::NoExpand(&self.replacement))
            };
            if result != s {
                b.select(std::iter::once(0..b.text().len_chars()).collect());
                b.insert(&result, false);
                self.changed(cx)
            }
        } else if let Some(m) = re.find_at(&s, pos).or_else(|| re.find(&s)) {
            let start = b.text().byte_to_char(m.start());
            if self.wrap {
                self.wrapped
                    .scroll_to_reveal_item(b.text().char_to_line(start));
            }
            let end = b.text().byte_to_char(m.end());
            self.scroll
                .scroll_to_item(b.text().char_to_line(start), ScrollStrategy::Nearest);
            b.select(std::iter::once(start..end).collect());
        } else {
            self.error = "No matches".into()
        }
    }
    fn line(&self, row: usize, cx: &Context<Self>) -> AnyElement {
        let theme = OrcaTheme::from_app(cx);
        let Some(b) = &self.buffer else {
            return div().into_any_element();
        };
        let rope = b.text();
        let byte = rope.line_to_byte(row);
        let mut s = rope.line(row).to_string();
        s.truncate(s.trim_end_matches(['\r', '\n']).len());
        let len = s.len();
        s.push(' ');
        let mut colors = Vec::new();
        let mut i = 0;
        let mut pos = rope.line_to_char(row);
        while i <= len {
            let mut end = i + s[i..].chars().next().map_or(1, char::len_utf8);
            let mut style = HighlightStyle::default();
            let offset = byte + i;
            let hit = self
                .matches
                .get(self.matches.partition_point(|r| r.end <= offset));
            if let Some(r) = b
                .state
                .selections
                .iter()
                .find(|r| r.contains(&pos) || r.end == pos)
            {
                style.background_color = Some(if r.end == pos {
                    theme.ring()
                } else {
                    theme.accent()
                });
            } else if hit.is_some_and(|r| r.contains(&offset)) {
                style.background_color = Some(theme.accent());
            } else if let Some(syntax) = &self.syntax
                && i < len
                && let Some(n) = syntax
                    .tree
                    .root_node()
                    .descendant_for_byte_range(byte + i, byte + i + 1)
            {
                let k = n.kind();
                style.color = if k.contains("comment") {
                    Some(theme.muted_foreground())
                } else if k.contains("string") || k.contains("number") {
                    Some(theme.status_success())
                } else if !n.is_named() || k.contains("type") {
                    Some(theme.status_warning_text())
                } else {
                    None
                };
                if n.child_count() == 0 {
                    end = n.end_byte().saturating_sub(byte).min(len).max(end);
                    if let Some(m) = hit {
                        end = end.min(m.start - byte);
                    }
                    for r in &b.state.selections {
                        if r.start > pos {
                            end = end.min(rope.char_to_byte(r.start) - byte)
                        }
                    }
                }
            }
            end = s.ceil_char_boundary(end);
            if style.color.is_some() || style.background_color.is_some() {
                colors.push((i..end, style))
            }
            pos += s[i..end].chars().count();
            i = end
        }
        let text = StyledText::new(s).with_highlights(colors);
        let layout = text.layout().clone();
        let entity = cx.entity();
        let other = entity.clone();
        let drag = layout.clone();
        div()
            .font_family(if cfg!(target_os = "macos") {
                "Menlo"
            } else if cfg!(windows) {
                "Consolas"
            } else {
                "DejaVu Sans Mono"
            })
            .flex()
            .child(
                div()
                    .w(px(52.))
                    .pr(px(12.))
                    .text_right()
                    .text_color(theme.muted_foreground())
                    .child((row + 1).to_string()),
            )
            .child(div().flex_1().child(text))
            .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                let idx = layout
                    .index_for_position(ev.position)
                    .unwrap_or_else(|n| n)
                    .min(len);
                entity.update(cx, |this, cx| {
                    w.focus(&this.focus, cx);
                    this.find = None;
                    if let Some(b) = &mut this.buffer {
                        let p = b.text().byte_to_char(byte + idx);
                        let a = if ev.modifiers.shift {
                            b.state.selections[0].start
                        } else {
                            p
                        };
                        this.anchor = Some(a);
                        let mut ranges = if ev.modifiers.alt {
                            b.state.selections.clone()
                        } else {
                            vec![]
                        };
                        ranges.push(a.min(p)..a.max(p));
                        b.select(ranges);
                        cx.notify()
                    }
                })
            })
            .on_mouse_move(move |ev, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    let idx = drag
                        .index_for_position(ev.position)
                        .unwrap_or_else(|n| n)
                        .min(len);
                    other.update(cx, |this, cx| {
                        if let (Some(a), Some(b)) = (this.anchor, &mut this.buffer) {
                            let p = b.text().byte_to_char(byte + idx);
                            b.select(std::iter::once(a.min(p)..a.max(p)).collect());
                            cx.notify()
                        }
                    })
                }
            })
            .into_any_element()
    }
}
impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.matches.clear();
        let mut count = String::new();
        if self.find.is_some()
            && !self.query.is_empty()
            && let Some(b) = &self.buffer
            && let Ok(re) = regex::RegexBuilder::new(&if self.regex {
                self.query.clone()
            } else {
                regex::escape(&self.query)
            })
            .case_insensitive(!self.case)
            .build()
        {
            self.matches
                .extend(re.find_iter(&b.text().to_string()).map(|m| m.range()));
            let cursor = b.text().char_to_byte(b.state.selections[0].end);
            count = format!(
                "{}/{}",
                self.matches.partition_point(|r| r.end <= cursor),
                self.matches.len()
            );
        }
        let theme = OrcaTheme::from_app(cx);
        let entity = cx.entity();
        let focus = self.focus.clone();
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
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        w.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx)
                    },
                )
                .absolute()
                .size_full(),
            );
        let button = |label: &'static str| {
            div()
                .id(label)
                .px(px(6.))
                .rounded(px(theme.radii().md))
                .bg(theme.muted())
                .cursor_pointer()
                .child(match label {
                    "Find" | "Replace" if self.find.is_some() => {
                        let rep = label == "Replace";
                        let field = if rep {
                            self.replace_field.as_ref()
                        } else {
                            self.find_field.as_ref()
                        };
                        div()
                            .w(px(130.))
                            .children(field.cloned())
                            .into_any_element()
                    }
                    "Previous" | "Next" | "Close" => orca_ui::primitives::Button::icon(
                        format!("find-{label}"),
                        if label == "Previous" {
                            orca_ui::LucideIcon::ChevronUp
                        } else if label == "Next" {
                            orca_ui::LucideIcon::ChevronDown
                        } else {
                            orca_ui::LucideIcon::X
                        },
                    )
                    .build(&theme),
                    "Regex" | "Case" | "Replace all" => {
                        orca_ui::primitives::Button::new(format!("find-{label}"), label)
                            .size(orca_ui::primitives::ButtonSize::Xs)
                            .variant(orca_ui::primitives::ButtonVariant::GhostInset)
                            .selected(
                                (label == "Regex" && self.regex) || (label == "Case" && self.case),
                            )
                            .build(&theme)
                    }
                    _ => div().child(label).into_any_element(),
                })
                .on_click(cx.listener(move |this, _, w, cx| {
                    if !matches!(label, "Find" | "Replace") {
                        w.focus(&this.focus, cx);
                    }
                    match label {
                        "Keep mine" => this.save(true, cx),
                        "Reload" => this.read(cx),
                        "Discard" => this.discard = true,
                        "Cancel" => this.closing = false,
                        "Find" => {
                            this.find = Some(false);
                            this.ensure_find_fields(cx);
                            if let Some(f) = &this.find_field {
                                orca_ui::text_field::focus_field(f, w, cx);
                            }
                        }
                        "Replace" => {
                            this.find = Some(true);
                            this.ensure_find_fields(cx);
                            if let Some(f) = &this.replace_field {
                                orca_ui::text_field::focus_field(f, w, cx);
                            }
                        }
                        "Previous" => {
                            if let Some(b) = &mut this.buffer {
                                let at = b.text().char_to_byte(b.state.selections[0].start);
                                if let Some(r) = this
                                    .matches
                                    .iter()
                                    .rev()
                                    .find(|r| r.start < at)
                                    .or_else(|| this.matches.last())
                                {
                                    let start = b.text().byte_to_char(r.start);
                                    let end = b.text().byte_to_char(r.end);
                                    if this.wrap {
                                        this.wrapped
                                            .scroll_to_reveal_item(b.text().char_to_line(start));
                                    }
                                    this.scroll.scroll_to_item(
                                        b.text().char_to_line(start),
                                        ScrollStrategy::Nearest,
                                    );
                                    b.select(std::iter::once(start..end).collect());
                                }
                            }
                        }
                        "Next" => this.search(false, cx),
                        "Replace all" => this.search(true, cx),
                        "Regex" => this.regex = !this.regex,
                        "Case" => this.case = !this.case,
                        "Wrap" => this.wrap = !this.wrap,
                        "Save" => this.save(false, cx),
                        _ => this.close_find(Some(w), cx),
                    }
                    cx.notify()
                }))
        };
        let mut bar = div().flex().gap(px(4.)).items_center();
        if self.busy {
            bar = bar.child("Working…")
        } else if self.closing {
            bar = bar
                .child("Discard unsaved changes?")
                .child(button("Cancel"))
                .child(button("Discard"))
        } else if self.conflict.is_some() {
            bar = bar
                .child("File changed on disk")
                .child(button("Keep mine"))
                .child(button("Reload"))
        } else if self.find.is_some() {
            bar = bar
                .child(button("Find"))
                .child(button("Replace"))
                .child(count)
                .child(button("Regex"))
                .child(button("Case"))
                .child(button("Previous"))
                .child(button("Next"))
                .child(button("Replace all"))
                .child(button("Close"))
        } else {
            bar = bar
                .child(button("Save"))
                .child(button("Find"))
                .child(button("Wrap"))
        }
        root = root.child(bar);
        if !self.error.is_empty() {
            root = root.child(
                div()
                    .text_color(theme.destructive())
                    .child(self.error.clone()),
            )
        }
        if let Some(b) = &self.buffer {
            let view = cx.entity();
            if self.wrap {
                if self.wrapped.item_count() != b.text().len_lines() {
                    self.wrapped.reset(b.text().len_lines());
                }
                root = root.child(
                    list(self.wrapped.clone(), move |row, _, cx| {
                        view.update(cx, |v, cx| v.line(row, cx))
                    })
                    .flex_1(),
                );
            } else {
                let list =
                    uniform_list("editor-lines", b.text().len_lines(), move |rows, _, cx| {
                        view.update(cx, |v, cx| rows.map(|r| v.line(r, cx)).collect())
                    })
                    .track_scroll(&self.scroll)
                    .flex_1();
                root = root.child(list.whitespace_nowrap());
            }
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
