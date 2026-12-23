//! One chat view's conversation with orcad, off the UI thread.

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use orca_rpc::local_client::{Client, Frames, Refusal};
use orca_terminal_view::TerminalSession;
use serde_json::{Value, json};
use std::{sync::OnceLock, time::Duration};
use tokio::{sync::mpsc, task::JoinSet};

/// The CLI may take long to answer its first request on a busy machine.
const START: Duration = Duration::from_secs(60);
const CALL: Duration = Duration::from_secs(10);
/// Items of the first page and of each older one.
const PAGE: usize = 100;

pub enum Command {
    Send {
        text: String,
        images: Vec<Value>,
        steer: bool,
        model: Option<String>,
        mode: String,
    },
    Older(String),
    Interrupt,
    Answer(Value),
    SetModel(String),
    SetMode(String),
    /// Show a stored chat in this view.
    Open(String),
    /// Stop the chat's CLI, then end the driver.
    Close,
}

pub enum Event {
    /// The newest page; also after a reconnect.
    Page(Value),
    Older(Value),
    Items(Value),
    /// The permission mode the CLI still has, after it refused another.
    Mode(String),
    /// Live events: asks, the end of the CLI, a failed journal write.
    Live(Value),
    OpenAsks(Value),
    Running(bool),
    Chats(Value),
    Session(String),
    Connected,
    Lost,
    Sent,
    /// The message did not leave: the text and images go back to the composer.
    NotSent(Refusal),
    Refused(Refusal),
}

fn runtime() -> Option<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("orca-chat")
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
}

/// Ends the driver, and its subscriptions, when the view goes.
pub struct Link {
    commands: mpsc::UnboundedSender<Command>,
    driver: Option<tokio::task::AbortHandle>,
}

impl Link {
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// The driver outlives the view until orcad has the close.
    pub fn close(&mut self) {
        self.send(Command::Close);
        self.driver = None;
    }
}

/// Stops a chat that no view holds.
pub fn close_session(session: String) {
    if let Some(rt) = runtime() {
        rt.spawn(async move {
            if let Some(client) = connect().await {
                let params = json!({"sessionId": session});
                let _ = client.request("claudeChat.close", params, CALL).await;
            }
        });
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(driver) = &self.driver {
            driver.abort();
        }
    }
}

pub fn start(
    session: Option<String>,
    workspace: String,
    cwd: String,
) -> (Link, UnboundedReceiver<Event>) {
    let (commands, rx) = mpsc::unbounded_channel();
    let (events, out) = unbounded();
    let driver = Driver {
        session,
        workspace,
        cwd,
        events,
        running: false,
        following: false,
        mode: "default".into(),
        head: None,
        closing: false,
    };
    let driver = runtime().map(|rt| rt.spawn(driver.run(rx)).abort_handle());
    (Link { commands, driver }, out)
}

struct Driver {
    session: Option<String>,
    workspace: String,
    cwd: String,
    events: UnboundedSender<Event>,
    /// Whether orcad has a CLI for this chat.
    running: bool,
    /// Whether the stored items are followed.
    following: bool,
    /// The permission mode this view shows. A running CLI is held to it, so it
    /// never keeps more access than the person can see.
    mode: String,
    /// The journal head at the first page. Following from it again brings every
    /// later change, also of items that the newest page no longer has.
    head: Option<i64>,
    /// The tab closed: stop the CLI and end.
    closing: bool,
}

/// What ends a connection to one orcad.
enum End {
    Lost,
    Switch,
    Closed,
}

async fn connect() -> Option<Client> {
    let root = TerminalSession::daemon_root()?;
    let exe = std::env::current_exe().ok()?;
    let orcad = exe.with_file_name(format!("orcad{}", std::env::consts::EXE_SUFFIX));
    Client::ensure(root, &orcad).await.ok()
}

impl Driver {
    fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut lost = false;
        loop {
            let Some(client) = connect().await else {
                // No orcad to reach, so no CLI is left to stop.
                if self.closing || commands.is_closed() {
                    return;
                }
                if !lost {
                    lost = true;
                    self.emit(Event::Lost);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            match self.serve(&client, &mut commands).await {
                End::Closed => return,
                End::Switch => {}
                End::Lost => {
                    lost = true;
                    self.running = false;
                    self.emit(Event::Lost);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }

    async fn serve(
        &mut self,
        client: &Client,
        commands: &mut mpsc::UnboundedReceiver<Command>,
    ) -> End {
        let mut streams = JoinSet::new();
        self.following = false;
        if self.load(client, &mut streams).await.is_err() {
            return End::Lost;
        }
        self.emit(Event::Connected);
        loop {
            if self.closing {
                let params = json!({"sessionId": self.session});
                return match client.request("claudeChat.close", params, CALL).await {
                    // Asked again on the next connection.
                    Err(e) if e.code == "transport" => End::Lost,
                    _ => End::Closed,
                };
            }
            let command = tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => command,
                    None => return End::Closed,
                },
                // A subscription that stops without its end frame means orcad is gone.
                Some(done) = streams.join_next() => {
                    if done.is_ok_and(|ended| ended) {
                        continue;
                    }
                    return End::Lost;
                }
            };
            if let Command::Open(session) = command {
                self.session = Some(session.clone());
                self.running = false;
                self.head = None;
                self.emit(Event::Session(session));
                return End::Switch;
            }
            if self.command(client, command, &mut streams).await.is_err() {
                return End::Lost;
            }
        }
    }

    /// The stored chat and its subscriptions, or the earlier chats for a new one.
    async fn load(&mut self, client: &Client, streams: &mut JoinSet<bool>) -> Result<(), Refusal> {
        let Some(session) = self.session.clone() else {
            let chats = client
                .request(
                    "claudeChat.chats",
                    json!({"workspaceId": self.workspace}),
                    CALL,
                )
                .await;
            match chats {
                Ok(chats) => self.emit(Event::Chats(chats)),
                Err(e) if e.code == "transport" => return Err(e),
                Err(e) => self.emit(Event::Refused(e)),
            }
            return Ok(());
        };
        self.follow(client, &session, streams).await?;
        self.live(client, &session, streams).await
    }

    /// The newest page, then every item written after it.
    async fn follow(
        &mut self,
        client: &Client,
        session: &str,
        streams: &mut JoinSet<bool>,
    ) -> Result<(), Refusal> {
        let params = json!({"sessionId": session, "limit": PAGE});
        let page = match client.request("claudeChat.history", params, CALL).await {
            Ok(page) => page,
            // Nothing is stored yet, or the chat is unknown.
            Err(e) if e.code == "not_found" => return Ok(()),
            Err(e) if e.code == "transport" => return Err(e),
            Err(e) => {
                self.emit(Event::Refused(e));
                return Ok(());
            }
        };
        let head = page["headSequence"].as_i64().unwrap_or_default();
        let after = *self.head.get_or_insert(head);
        self.emit(Event::Page(page));
        let params = json!({"sessionId": session, "afterSequence": after});
        let frames = client
            .subscribe("claudeChat.subscribe", params)
            .await
            .map_err(|_| transport())?;
        streams.spawn(items(frames, self.events.clone()));
        self.following = true;
        Ok(())
    }

    /// Whether a CLI runs this chat, and if so its asks and its end.
    async fn live(
        &mut self,
        client: &Client,
        session: &str,
        streams: &mut JoinSet<bool>,
    ) -> Result<(), Refusal> {
        let list = client
            .request("claudeChat.list", json!({}), CALL)
            .await
            .map_err(|_| transport())?;
        self.running = list["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["sessionId"] == session && s["ended"] != true);
        self.emit(Event::Running(self.running));
        if self.running {
            self.apply_mode(client, session).await?;
        }
        if self.running {
            let frames = client
                .subscribe("claudeChat.subscribe", json!({"sessionId": session}))
                .await
                .map_err(|_| transport())?;
            streams.spawn(live(frames, self.events.clone()));
        }
        Ok(())
    }

    /// Every choice is answered with the mode that holds, so an older answer
    /// never stays on screen over a newer one.
    async fn set_mode(&mut self, client: &Client, mode: String) -> Result<(), Refusal> {
        let mut result = Ok(());
        if self.running {
            let params = json!({"sessionId": self.session, "mode": mode});
            result = client
                .request("claudeChat.setPermissionMode", params, CALL)
                .await
                .map(drop);
        }
        // An unanswered choice may have arrived: keep it, and apply it again on reconnect.
        if !matches!(&result, Err(e) if e.code != "transport") {
            self.mode = mode;
        }
        self.emit(Event::Mode(self.mode.clone()));
        match result {
            Ok(()) => Ok(()),
            Err(e) => self.refused(e),
        }
    }

    /// Holds a CLI found running to the shown mode, or ends it.
    async fn apply_mode(&mut self, client: &Client, session: &str) -> Result<(), Refusal> {
        let params = json!({"sessionId": session, "mode": self.mode});
        let Err(e) = client
            .request("claudeChat.setPermissionMode", params, CALL)
            .await
        else {
            return Ok(());
        };
        if e.code != "transport" {
            // It may have more access than the person sees. The next message resumes.
            let params = json!({"sessionId": session});
            client.request("claudeChat.close", params, CALL).await?;
            self.running = false;
            self.emit(Event::Running(false));
        }
        self.refused(e)
    }

    async fn command(
        &mut self,
        client: &Client,
        command: Command,
        streams: &mut JoinSet<bool>,
    ) -> Result<(), Refusal> {
        let session = self.session.clone();
        let (method, params) = match command {
            Command::Send {
                text,
                images,
                steer,
                model,
                mode,
            } => {
                return self
                    .message(client, text, images, steer, model, mode, streams)
                    .await;
            }
            Command::Older(before) => {
                let params = json!({"sessionId": session, "before": before, "limit": PAGE});
                match client.request("claudeChat.history", params, CALL).await {
                    Ok(page) => self.emit(Event::Older(page)),
                    Err(e) => self.refused(e)?,
                }
                return Ok(());
            }
            Command::Interrupt => ("claudeChat.interrupt", json!({"sessionId": session})),
            Command::Answer(mut answer) => {
                answer["sessionId"] = json!(session);
                ("claudeChat.answer", answer)
            }
            Command::SetModel(model) => (
                "claudeChat.setModel",
                json!({"sessionId": session, "model": model}),
            ),
            Command::SetMode(mode) => return self.set_mode(client, mode).await,
            Command::Close => {
                self.closing = true;
                return Ok(());
            }
            Command::Open(_) => return Ok(()),
        };
        // Without a CLI these have nothing to act on; the next start carries the choices.
        if self.running
            && let Err(e) = client.request(method, params, CALL).await
        {
            self.refused(e)?;
        }
        Ok(())
    }

    fn refused(&self, e: Refusal) -> Result<(), Refusal> {
        if e.code == "transport" {
            return Err(e);
        }
        self.emit(Event::Refused(e));
        Ok(())
    }

    /// Starts or resumes the CLI if needed, then sends.
    #[allow(clippy::too_many_arguments)]
    async fn message(
        &mut self,
        client: &Client,
        text: String,
        images: Vec<Value>,
        steer: bool,
        model: Option<String>,
        mode: String,
        streams: &mut JoinSet<bool>,
    ) -> Result<(), Refusal> {
        self.mode.clone_from(&mode);
        // A CLI that ended since the last message must be resumed.
        if let Some(session) = &self.session
            && self.running
        {
            let list = client.request("claudeChat.list", json!({}), CALL).await;
            self.running = list?["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|s| s["sessionId"] == session.as_str() && s["ended"] != true);
        }
        if self.running {
            let params = json!({"sessionId": self.session, "mode": mode});
            if let Err(e) = client
                .request("claudeChat.setPermissionMode", params, CALL)
                .await
            {
                let lost = e.code == "transport";
                self.emit(Event::NotSent(e.clone()));
                return if lost { Err(e) } else { Ok(()) };
            }
        } else {
            let mut params = json!({"cwd": self.cwd, "workspaceId": self.workspace,
                "permissionMode": mode});
            if let Some(model) = model {
                params["model"] = json!(model);
            }
            // A chat with nothing stored has no conversation to resume.
            if self.following {
                params["resume"] = json!(self.session);
            }
            let started = match client.request("claudeChat.start", params, START).await {
                Ok(started) => started,
                Err(e) => {
                    let lost = e.code == "transport";
                    self.emit(Event::NotSent(e.clone()));
                    return if lost { Err(e) } else { Ok(()) };
                }
            };
            let Some(session) = started["sessionId"].as_str().map(str::to_owned) else {
                return Ok(());
            };
            self.session = Some(session.clone());
            self.emit(Event::Session(session.clone()));
            self.live(client, &session, streams).await?;
        }
        let params = json!({"sessionId": self.session, "text": text, "images": images,
            "steer": steer});
        match client.request("claudeChat.send", params, CALL).await {
            Ok(_) => self.emit(Event::Sent),
            Err(e) => {
                let lost = e.code == "transport";
                let mut shown = e.clone();
                if lost {
                    // orcad may have it: never say that it was not sent.
                    shown.code = "maybe_sent".into();
                }
                self.emit(Event::NotSent(shown));
                return if lost { Err(e) } else { Ok(()) };
            }
        }
        if !self.following
            && let Some(session) = self.session.clone()
        {
            self.follow(client, &session, streams).await?;
        }
        Ok(())
    }
}

fn transport() -> Refusal {
    Refusal {
        code: "transport".into(),
        message: String::new(),
    }
}

/// Stored items. True when the stream ended as it should.
async fn items(mut frames: Frames, events: UnboundedSender<Event>) -> bool {
    while let Ok(mut reply) = frames.next_reply().await {
        if let Some(refusal) = Refusal::of(&reply) {
            let _ = events.unbounded_send(Event::Refused(refusal));
            return true;
        }
        let mut frame = reply["result"].take();
        match frame["type"].as_str() {
            Some("chat.items") => {
                let _ = events.unbounded_send(Event::Items(frame["items"].take()));
            }
            Some("chat.journalError") => {
                let _ = events.unbounded_send(Event::Refused(Refusal {
                    code: "chat_journal_failed".into(),
                    message: String::new(),
                }));
            }
            Some("end") => return true,
            _ => {}
        }
    }
    false
}

/// Live events. Text deltas are skipped: the stored items carry the text.
async fn live(mut frames: Frames, events: UnboundedSender<Event>) -> bool {
    let mut seen = false;
    while let Ok(mut reply) = frames.next_reply().await {
        if Refusal::of(&reply).is_some() {
            return true;
        }
        let mut frame = reply["result"].take();
        match frame["type"].as_str() {
            Some("chat.ready") => {
                let _ = events.unbounded_send(Event::OpenAsks(frame["openAsks"].take()));
            }
            // Records are gone: connect again for the open asks. A gap before the
            // first batch is only old history, and the ready frame already has them.
            Some("chat.gap") if seen => return false,
            Some("chat.events") => {
                seen = true;
                for event in frame["events"].as_array_mut().into_iter().flatten() {
                    if matches!(
                        event["type"].as_str(),
                        Some("ask" | "answered" | "notAnswered" | "ended" | "error")
                    ) {
                        let _ = events.unbounded_send(Event::Live(event.take()));
                    }
                }
            }
            Some("end") => return true,
            _ => {}
        }
    }
    false
}
