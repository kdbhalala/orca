//! A chat tab: state, events from orcad, and the composer's actions.

use super::io::{self, Command, Event, Link};
use super::model::{Asks, Transcript, refuse_image};
use super::rows::{self, Docs, Row};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::StreamExt as _;
use gpui::*;
use orca_agents::status::TerminalStatusMachine;
use orca_rpc::local_client::Refusal;
use orca_terminal::OscEvent;
use orca_terminal_view::StatusSink;
use orca_ui::{TextField, TextFieldEvent};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub const MODELS: [(&str, &str); 4] = [
    ("", "Default model"),
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
];
pub const MODES: [(&str, &str); 5] = [
    ("default", "Ask first"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan"),
    ("auto", "Auto"),
    ("bypassPermissions", "Full access"),
];

pub enum ChatViewEvent {
    OpenFile(PathBuf),
    /// The stored chat this tab shows, or its title, changed.
    Changed,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Connection {
    Loading,
    Ready,
    Lost,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Picker {
    Model,
    Mode,
    /// The separate confirmation of full access.
    FullAccess,
}

pub struct Attached {
    pub media_type: &'static str,
    pub bytes: Arc<Image>,
}

/// What the person has chosen or typed on one open ask.
#[derive(Default)]
pub struct Draft {
    pub picked: Vec<BTreeSet<usize>>,
    /// Free text per question; one field for the reason of a denial.
    pub fields: Vec<Entity<TextField>>,
    pub sent: bool,
}

pub struct ChatView {
    pub(super) link: Link,
    pub session: Option<String>,
    pub(super) cwd: PathBuf,
    pub transcript: Transcript,
    pub(super) asks: Asks,
    pub(super) rows: Vec<Row>,
    pub(super) list: ListState,
    pub(super) docs: Docs,
    /// Tool and thinking rows the person flipped from their default.
    pub(super) toggled: HashSet<String>,
    pub(super) drafts: HashMap<String, Draft>,
    pub composer: Entity<TextField>,
    pub(super) images: Vec<Attached>,
    /// The message on its way, restored if it does not leave.
    outbox: Option<(String, Vec<Attached>)>,
    pub(super) connection: Connection,
    pub(super) error: Option<Refusal>,
    /// A fixed note about the CLI or the journal.
    pub(super) note: Option<String>,
    pub(super) chats: Vec<Value>,
    pub(super) model: usize,
    pub(super) mode: usize,
    /// Mode choices orcad has not answered yet; only the last answer is shown.
    unanswered_modes: usize,
    pub(super) picker: Option<Picker>,
    pub(super) loading_older: bool,
    pub(super) focus: FocusHandle,
    sink: Option<StatusSink>,
    status: TerminalStatusMachine,
    reported: &'static str,
    _subscriptions: Vec<Subscription>,
    _events: Task<()>,
}

impl EventEmitter<ChatViewEvent> for ChatView {}

impl Focusable for ChatView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChatView {
    pub fn new(
        session: Option<String>,
        workspace: String,
        cwd: PathBuf,
        sink: Option<StatusSink>,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            TextField::new("Message Claude…", cx)
                .submit_on_enter()
                .max_lines(10)
                .one_line_start()
                .borderless(true)
        });
        let subscribed = cx.subscribe(&composer, |this, _, event, cx| match event {
            TextFieldEvent::Submit => this.send(false, cx),
            TextFieldEvent::Cancel => this.stop(cx),
            TextFieldEvent::Changed(_) | TextFieldEvent::Focused => {}
        });
        let list = ListState::new(0, ListAlignment::Bottom, px(200.));
        list.set_follow_mode(FollowMode::Tail);
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |e, _, cx| {
            let start = e.visible_range.start;
            let _ = weak.update(cx, |this, cx| {
                if start < 4 {
                    this.older();
                }
                cx.notify();
            });
        });
        let (link, mut events) = io::start(
            session.clone(),
            workspace,
            cwd.to_string_lossy().into_owned(),
        );
        let task = cx.spawn(async move |this, cx| {
            while let Some(first) = events.next().await {
                let mut batch = vec![first];
                while let Ok(next) = events.try_recv() {
                    batch.push(next);
                }
                if this.update(cx, |this, cx| this.apply(batch, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            link,
            session,
            cwd,
            transcript: Transcript::default(),
            asks: Asks::default(),
            rows: Vec::new(),
            list,
            docs: Docs::default(),
            toggled: HashSet::new(),
            drafts: HashMap::new(),
            composer,
            images: Vec::new(),
            outbox: None,
            connection: Connection::Loading,
            error: None,
            note: None,
            chats: Vec::new(),
            model: 0,
            mode: 0,
            unanswered_modes: 0,
            picker: None,
            loading_older: false,
            focus: cx.focus_handle(),
            sink,
            status: TerminalStatusMachine::new(),
            reported: "done",
            _subscriptions: vec![subscribed],
            _events: task,
        }
    }

    fn apply(&mut self, batch: Vec<Event>, cx: &mut Context<Self>) {
        let mut items = false;
        for event in batch {
            match event {
                Event::Page(page) => {
                    items |= self.transcript.page(&page);
                }
                Event::Older(page) => {
                    self.loading_older = false;
                    items |= self.transcript.page(&page);
                }
                Event::Items(changed) => items |= self.transcript.changes(&changed),
                Event::OpenAsks(open) => {
                    self.asks.replace(&open);
                    items = true;
                }
                Event::Live(event) => {
                    self.asks.event(&event);
                    match event["type"].as_str() {
                        Some("ended") => {
                            let why = event["error"].as_str().filter(|e| !e.is_empty());
                            self.note = Some(match why {
                                Some(why) => format!("Claude stopped: {why}"),
                                None => "Claude stopped. The next message resumes.".into(),
                            });
                        }
                        Some("error") if event["kind"] == "journalWriteFailed" => {
                            self.note = Some("Chat history could not be saved.".into());
                        }
                        _ => {}
                    }
                    items = true;
                }
                Event::Mode(mode) => {
                    self.unanswered_modes = self.unanswered_modes.saturating_sub(1);
                    if self.unanswered_modes == 0 {
                        self.mode = MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0);
                    }
                }
                Event::Running(running) => {
                    if running {
                        self.note = None;
                    }
                }
                Event::Chats(chats) => {
                    self.chats = chats["chats"].as_array().cloned().unwrap_or_default();
                }
                Event::Session(session) => {
                    if self.session.as_ref() != Some(&session) {
                        self.session = Some(session);
                        cx.emit(ChatViewEvent::Changed);
                    }
                }
                Event::Connected => {
                    self.connection = Connection::Ready;
                    self.loading_older = false;
                }
                Event::Lost => {
                    self.connection = Connection::Lost;
                    self.asks.replace(&Value::Null);
                    // An answer that never arrived must be possible again.
                    for draft in self.drafts.values_mut() {
                        draft.sent = false;
                    }
                    items = true;
                }
                Event::Sent => {
                    self.outbox = None;
                    self.error = None;
                }
                Event::NotSent(refusal) => {
                    if let Some((text, images)) = self.outbox.take() {
                        // What was typed meanwhile stays; the unsent message goes before it.
                        let typed = self.composer.read(cx).value();
                        let text = if typed.is_empty() {
                            text
                        } else {
                            format!("{text}\n{typed}")
                        };
                        self.composer.update(cx, |f, cx| f.set_value(&text, cx));
                        self.images = images;
                    }
                    self.error = Some(refusal);
                }
                Event::Refused(refusal) => {
                    self.loading_older = false;
                    for draft in self.drafts.values_mut() {
                        draft.sent = false;
                    }
                    self.error = Some(refusal);
                }
            }
        }
        if items {
            self.rebuild(cx);
        }
        self.publish_status();
        cx.notify();
    }

    /// Rows from the transcript. Only the changed range of the list is replaced.
    pub(super) fn rebuild(&mut self, cx: &mut Context<Self>) {
        let rows = rows::build(self, cx);
        let same = |a: &Row, b: &Row| a.key == b.key;
        let head = self
            .rows
            .iter()
            .zip(&rows)
            .take_while(|(a, b)| same(a, b))
            .count();
        let tail = self.rows[head..]
            .iter()
            .rev()
            .zip(rows[head..].iter().rev())
            .take_while(|(a, b)| same(a, b))
            .count();
        let old = head..self.rows.len() - tail;
        let new = rows.len() - tail - head;
        let remeasure: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(i, row)| {
                let before = if *i < head {
                    self.rows.get(*i)
                } else if *i >= head + new {
                    self.rows.get(i + old.len() - new)
                } else {
                    None
                };
                before.is_some_and(|b| b.revision != row.revision)
            })
            .map(|(i, _)| i)
            .collect();
        // Rows added above leave the list's index where it was: hold the row in view instead.
        let prepended = self
            .rows
            .first()
            .is_some_and(|f| rows.iter().position(|r| r.key == f.key) > Some(0));
        let top = self.list.logical_scroll_top();
        let held = self
            .rows
            .get(top.item_ix)
            .filter(|_| prepended)
            .and_then(|row| {
                let ix = rows.iter().position(|r| r.key == row.key)?;
                Some(ListOffset {
                    item_ix: ix,
                    offset_in_item: top.offset_in_item,
                })
            });
        if self.rows.is_empty() {
            self.list.reset(rows.len());
            self.list.set_follow_mode(FollowMode::Tail);
        } else if !old.is_empty() || new > 0 {
            self.list.splice(old, new);
        }
        for i in remeasure {
            self.list.remeasure_items(i..i + 1);
        }
        if let Some(held) = held {
            self.list.scroll_to(held);
        }
        self.rows = rows;
        cx.notify();
    }

    fn older(&mut self) {
        if !self.loading_older
            && let Some(cursor) = self.transcript.older.clone()
        {
            self.loading_older = true;
            self.link.send(Command::Older(cursor));
        }
    }

    /// Whether orcad answers, so a message can leave.
    pub fn connected(&self) -> bool {
        self.connection == Connection::Ready
    }

    pub fn running(&self) -> bool {
        self.connection == Connection::Ready && self.transcript.running_turn()
    }

    /// The workspace row, through the same path as a terminal agent.
    fn publish_status(&mut self) {
        let state = if self.transcript.pending_ask() {
            "blocked"
        } else if self.transcript.running_turn() {
            "working"
        } else {
            "done"
        };
        if state == self.reported || self.connection != Connection::Ready {
            return;
        }
        self.reported = state;
        if let Some(sink) = &self.sink {
            let kind = if state == "blocked" {
                r#","kind":"permission""#
            } else {
                ""
            };
            let body = format!(r#"{{"state":"{state}","app":"claude-code"{kind}}}"#);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64);
            sink(
                self.status
                    .handle_osc_event(&OscEvent::AgentStatus(body.into_bytes()), now),
            );
        }
    }

    /// Work that closing the tab would stop.
    pub(crate) fn busy(&self) -> bool {
        self.outbox.is_some() || self.reported != "done"
    }

    /// The tab or its workspace goes: the chat's CLI stops. It stays stored.
    pub(crate) fn close(&mut self) {
        self.clear_status();
        self.link.close();
    }

    pub(crate) fn clear_status(&mut self) {
        if let Some(sink) = &self.sink {
            sink(self.status.clear());
        }
        self.reported = "done";
    }

    pub fn send(&mut self, steer: bool, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value();
        if self.outbox.is_some()
            || self.connection != Connection::Ready
            || (text.trim().is_empty() && self.images.is_empty())
        {
            return;
        }
        let images = std::mem::take(&mut self.images);
        let wire = images
            .iter()
            .map(|i| json!({"mediaType": i.media_type, "data": STANDARD.encode(&i.bytes.bytes)}))
            .collect();
        self.link.send(Command::Send {
            text: text.clone(),
            images: wire,
            steer: steer && self.running(),
            model: Some(MODELS[self.model].0.to_owned()).filter(|m| !m.is_empty()),
            mode: MODES[self.mode].0.to_owned(),
        });
        self.outbox = Some((text, images));
        self.composer.update(cx, |f, cx| f.clear(cx));
        self.error = None;
        self.picker = None;
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.picker.take().is_none() && self.running() {
            self.link.send(Command::Interrupt);
        }
        cx.notify();
    }

    pub(super) fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    pub(super) fn choose_model(&mut self, index: usize, cx: &mut Context<Self>) {
        self.model = index;
        self.picker = None;
        let model = MODELS[index].0;
        if !model.is_empty() {
            self.link.send(Command::SetModel(model.to_owned()));
        }
        cx.notify();
    }

    /// Full access takes a second, separate confirmation.
    pub(super) fn choose_mode(&mut self, index: usize, confirmed: bool, cx: &mut Context<Self>) {
        if MODES[index].0 == "bypassPermissions" && !confirmed {
            self.picker = Some(Picker::FullAccess);
        } else {
            self.mode = index;
            self.picker = None;
            self.unanswered_modes += 1;
            self.link.send(Command::SetMode(MODES[index].0.to_owned()));
        }
        cx.notify();
    }

    pub(super) fn open_chat(&mut self, session: String, cx: &mut Context<Self>) {
        self.chats.clear();
        self.connection = Connection::Loading;
        self.link.send(Command::Open(session));
        cx.notify();
    }

    pub(super) fn attach(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let held = self.images.iter().map(|i| i.bytes.bytes.len()).sum();
        if let Some(why) = refuse_image(self.images.len(), held, &bytes) {
            self.error = Some(Refusal {
                code: "image".into(),
                message: why.into(),
            });
        } else if let Some(media_type) = super::model::image_type(&bytes) {
            let format = match media_type {
                "image/png" => ImageFormat::Png,
                "image/jpeg" => ImageFormat::Jpeg,
                "image/gif" => ImageFormat::Gif,
                _ => ImageFormat::Webp,
            };
            self.images.push(Attached {
                media_type,
                bytes: Arc::new(Image::from_bytes(format, bytes)),
            });
            self.error = None;
        }
        cx.notify();
    }

    pub(super) fn remove_image(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.images.len() {
            self.images.remove(index);
            cx.notify();
        }
    }

    pub(super) fn drop_files(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        for path in paths.paths() {
            // Size first: a huge file is never read.
            let small = std::fs::metadata(path)
                .is_ok_and(|m| m.is_file() && m.len() <= super::model::MAX_IMAGE_BYTES as u64);
            match small.then(|| std::fs::read(path)) {
                Some(Ok(bytes)) => self.attach(bytes, cx),
                _ => {
                    self.error = Some(Refusal {
                        code: "image".into(),
                        message: "Only images up to 5 MB can be added.".into(),
                    });
                    cx.notify();
                }
            }
        }
    }

    /// An image on the clipboard goes to the attachments; text is left to the composer.
    pub(super) fn paste_image(&mut self, cx: &mut Context<Self>) -> bool {
        #[cfg(feature = "gate")]
        let item = super::gate::clipboard();
        #[cfg(not(feature = "gate"))]
        let item = cx.read_from_clipboard();
        let image = item.and_then(|item| {
            item.entries().iter().find_map(|e| match e {
                ClipboardEntry::Image(image) => Some(image.bytes.clone()),
                _ => None,
            })
        });
        let found = image.is_some();
        if let Some(bytes) = image {
            self.attach(bytes, cx);
        }
        found
    }

    pub(super) fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.toggled.remove(id) {
            self.toggled.insert(id.to_owned());
        }
        self.rebuild(cx);
    }

    /// Sends one decision; the card waits for orcad's item before it changes.
    pub(super) fn decide(&mut self, item: &str, allow: bool, cx: &mut Context<Self>) {
        let Some((key, _)) = self.asks.of(item) else {
            return;
        };
        let key = key.to_owned();
        let Some(draft) = self.drafts.get_mut(item) else {
            return;
        };
        if std::mem::replace(&mut draft.sent, true) {
            return;
        }
        let answer = if allow {
            json!({"behavior": "allow", "askKey": key})
        } else {
            let reason = draft
                .fields
                .last()
                .map(|f| f.read(cx).value())
                .unwrap_or_default();
            json!({"behavior": "deny", "askKey": key, "message": reason})
        };
        self.link.send(Command::Answer(answer));
        cx.notify();
    }

    /// The chosen options and free text of every answered question.
    pub(super) fn answer(&mut self, item: &str, cx: &mut Context<Self>) {
        let Some((key, input)) = self.asks.of(item) else {
            return;
        };
        let (key, input) = (key.to_owned(), input.clone());
        let Some(draft) = self.drafts.get_mut(item) else {
            return;
        };
        let mut answers = serde_json::Map::new();
        for (i, q) in input["questions"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let name = ["question", "header"]
                .iter()
                .find_map(|k| q[*k].as_str().filter(|s| !s.is_empty()))
                .map_or_else(|| format!("question-{}", i + 1), str::to_owned);
            let mut chosen: Vec<Value> = draft
                .picked
                .get(i)
                .into_iter()
                .flatten()
                .map(|&n| q["options"][n]["label"].clone())
                .collect();
            let typed = draft.fields.get(i).map(|f| f.read(cx).value());
            if let Some(typed) = typed.filter(|t| !t.trim().is_empty()) {
                chosen.push(json!(typed));
            }
            if q["multiSelect"] == true && !chosen.is_empty() {
                answers.insert(name, Value::Array(chosen));
            } else if let Some(last) = chosen.pop() {
                answers.insert(name, last);
            }
        }
        if answers.is_empty() || std::mem::replace(&mut draft.sent, true) {
            return;
        }
        self.link.send(Command::Answer(
            json!({"behavior": "answers", "askKey": key, "answers": answers}),
        ));
        cx.notify();
    }

    pub(super) fn pick(
        &mut self,
        item: &str,
        question: usize,
        option: usize,
        multi: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(picked) = self
            .drafts
            .get_mut(item)
            .and_then(|d| d.picked.get_mut(question))
        {
            if !picked.remove(&option) {
                if !multi {
                    picked.clear();
                }
                picked.insert(option);
            }
            cx.notify();
        }
    }
}
