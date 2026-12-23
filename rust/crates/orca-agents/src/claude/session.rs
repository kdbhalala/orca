//! The daemon retains the command handle and drains the receiver into the replay log.
use super::{
    Decoder, Error, Launch, MAX_LINE, Mode, Record,
    log::MAX_RECORD,
    process::{Process, classify},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::{Instant, timeout},
};
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(30);
const CAPACITY: usize = 32;

pub struct Image {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

pub enum Answer {
    Allow,
    Change(Value),
    Deny(String),
    Questions(Value),
}

pub enum Event {
    Frame(Value),
    Request { key: Uuid, request: Value },
    Answered(Uuid),
    NotAnswered(Uuid),
    Oversized,
    Ended(Result<(), Error>),
}

type Reply = oneshot::Sender<Result<(), Error>>;
enum Action {
    Message(Value, bool),
    Control(Value),
    Answer(Uuid, Answer),
    Close,
}

#[derive(Clone)]
pub struct Session {
    tx: mpsc::Sender<(Action, Reply)>,
    closing: Arc<Notify>,
    pub id: Uuid,
}

impl Session {
    /// Use the current orcad executable as the supervised process trampoline.
    pub async fn start(
        launch: Launch,
        daemon: PathBuf,
    ) -> Result<(Self, mpsc::Receiver<Event>), Error> {
        let (events, stream) = mpsc::channel(CAPACITY);
        let session = Self::start_into(launch, daemon, events).await?;
        Ok((session, stream))
    }

    /// The caller drains `events` from the start, so a chatty startup cannot fill it.
    pub async fn start_into(
        launch: Launch,
        daemon: PathBuf,
        events: mpsc::Sender<Event>,
    ) -> Result<Self, Error> {
        let id = launch.id;
        let process = Process::start(&launch, daemon).await?;
        let (tx, rx) = mpsc::channel(8);
        let (ready, wait) = oneshot::channel();
        let closing = Arc::new(Notify::new());
        let stopping = closing.clone();
        let end = events
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| Error::Closed)?;
        tokio::spawn(async move {
            let mut driver = Driver {
                process,
                events,
                rx,
                pending: HashMap::new(),
                controls: HashMap::new(),
                ready: Some(ready),
                init: Uuid::new_v4().to_string(),
                close: None,
                stopping,
                discard: false,
                active: false,
                compacting: false,
                next: false,
                bypass: launch.mode == Mode::FullAccess,
            };
            let result = driver.run(launch.prompt_suggestions).await;
            driver.expire_all();
            let stop = driver.process.stop().await;
            let result = match stop {
                Err(e) => Err(e),
                Ok(e) if driver.ready.is_some() && e != Error::Startup => Err(e),
                Ok(_) => result,
            };
            if let Some(ready) = driver.ready.take() {
                let _ = ready.send(Err(match result {
                    Err(Error::Closed) | Ok(()) => Error::Startup,
                    Err(e) => e,
                }));
            }
            if let Some(reply) = driver.close.take() {
                let _ = reply.send(result);
            }
            end.send(Event::Ended(result));
        });
        wait.await.map_err(|_| Error::Startup)??;
        Ok(Self { tx, closing, id })
    }

    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    async fn call(&self, action: Action) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send((action, tx))
            .await
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }

    pub async fn send(&self, text: &str, images: &[Image], steer: bool) -> Result<Uuid, Error> {
        let id = Uuid::new_v4();
        self.send_as(id, text, images, steer).await?;
        Ok(id)
    }

    /// `send` with a message id the caller has already recorded.
    pub async fn send_as(
        &self,
        id: Uuid,
        text: &str,
        images: &[Image],
        steer: bool,
    ) -> Result<(), Error> {
        if text.len() > MAX_LINE || images.len() > 64 || (text.is_empty() && images.is_empty()) {
            return Err(Error::Invalid);
        }
        let mut size = text.len();
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(json!({"type":"text","text":text}));
        }
        for image in images {
            size = size.saturating_add(image.bytes.len().saturating_mul(4) / 3);
            if size > MAX_LINE
                || !matches!(
                    image.media_type.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                )
            {
                return Err(Error::Invalid);
            }
            content.push(json!({"type":"image","source":{"type":"base64","media_type":image.media_type,"data":STANDARD.encode(&image.bytes)}}));
        }
        self.call(Action::Message(
            json!({"type":"user","uuid":id,"session_id":self.id,"parent_tool_use_id":null,
            "message":{"role":"user","content":content}}),
            steer,
        ))
        .await
    }

    pub async fn interrupt(&self) -> Result<(), Error> {
        self.call(Action::Control(json!({"subtype":"interrupt"})))
            .await
    }
    pub async fn set_model(&self, model: &str) -> Result<(), Error> {
        if model.is_empty() || model.len() > 256 {
            return Err(Error::Invalid);
        }
        self.call(Action::Control(
            json!({"subtype":"set_model","model":model}),
        ))
        .await
    }
    pub async fn set_mode(&self, mode: Mode) -> Result<(), Error> {
        self.call(Action::Control(
            json!({"subtype":"set_permission_mode","mode":mode.wire()}),
        ))
        .await
    }
    pub async fn answer(&self, key: Uuid, answer: Answer) -> Result<(), Error> {
        self.call(Action::Answer(key, answer)).await
    }
    pub async fn close(&self) -> Result<(), Error> {
        // A full event stream must not delay the close.
        self.closing.notify_one();
        self.call(Action::Close).await
    }
}

struct Pending {
    key: Uuid,
    request: Value,
    sent: bool,
    // Even a full event channel must have room to settle every open permission.
    lost: mpsc::OwnedPermit<Event>,
}
impl Pending {
    fn expire(self) {
        self.lost.send(Event::NotAnswered(self.key));
    }
    fn response(&self, answer: Answer) -> Result<Value, Error> {
        let input = &self.request["input"];
        let question = self.request["tool_name"] == "AskUserQuestion";
        let mut result = match answer {
            Answer::Allow if !question => json!({"behavior":"allow","updatedInput":input}),
            Answer::Change(value) if !question && value.is_object() => {
                json!({"behavior":"allow","updatedInput":value})
            }
            Answer::Deny(message) => json!({"behavior":"deny","message":message}),
            Answer::Questions(answers) if question => {
                let map = answers
                    .as_object()
                    .filter(|m| !m.is_empty())
                    .ok_or(Error::Invalid)?;
                let questions = input["questions"].as_array().ok_or(Error::Invalid)?;
                for (key, value) in map {
                    let valid = questions.iter().enumerate().any(|(i, q)| {
                        let fallback = format!("question-{}", i + 1);
                        let name = ["question", "header"]
                            .into_iter()
                            .find_map(|k| q[k].as_str().filter(|s| !s.is_empty()))
                            .unwrap_or(&fallback);
                        let text = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
                        name == key
                            && if q["multiSelect"] == true {
                                value
                                    .as_array()
                                    .is_some_and(|v| !v.is_empty() && v.iter().all(text))
                            } else {
                                text(value)
                            }
                    });
                    if !valid {
                        return Err(Error::Invalid);
                    }
                }
                let mut changed = input.clone();
                changed["answers"] = answers;
                json!({"behavior":"allow","updatedInput":changed})
            }
            _ => return Err(Error::Invalid),
        };
        result["toolUseID"] = self.request["tool_use_id"].clone();
        Ok(result)
    }
}

struct Driver {
    process: Process,
    events: mpsc::Sender<Event>,
    rx: mpsc::Receiver<(Action, Reply)>,
    pending: HashMap<String, Pending>,
    controls: HashMap<String, (Instant, Reply)>,
    ready: Option<Reply>,
    init: String,
    close: Option<Reply>,
    stopping: Arc<Notify>,
    discard: bool,
    active: bool,
    compacting: bool,
    next: bool,
    bypass: bool,
}

fn control(id: &str, request: Value) -> Value {
    json!({"type":"control_request","request_id":id,"request":request})
}

fn valid_id(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty() && s.len() <= 256)
}

impl Driver {
    fn expire_all(&mut self) {
        for (_, p) in self.pending.drain() {
            p.expire()
        }
    }
    async fn emit(&mut self, event: Event) -> Result<(), Error> {
        if self.discard {
            return Ok(());
        }
        tokio::select! {
            sent = self.events.send(event) => sent.map_err(|_| Error::Closed),
            _ = self.stopping.notified() => {
                self.discard = true;
                Ok(())
            }
        }
    }
    async fn write(&mut self, value: &Value) -> Result<(), Error> {
        timeout(WAIT, super::send(&mut self.process.input, value))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidInput {
                    Error::Invalid
                } else {
                    Error::Closed
                }
            })
    }

    async fn run(&mut self, suggestions: bool) -> Result<(), Error> {
        let mut init = json!({"subtype":"initialize","supportedDialogKinds":[]});
        if suggestions {
            init["promptSuggestions"] = json!(true);
        }
        self.write(&control(&self.init, init)).await?;
        let mut decoder = Decoder::default();
        let mut buf = vec![0; 8192];
        let startup = Instant::now() + WAIT;
        loop {
            let deadline = if self.ready.is_some() {
                Some(startup)
            } else {
                self.controls.values().map(|(at, _)| *at).min()
            };
            tokio::select! {
                _ = self.events.closed() => return Ok(()),
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if self.ready.is_some() { return Err(Error::Timeout) }
                    for (_, (_, reply)) in self.controls.extract_if(|_, (at, _)| *at <= Instant::now()) {
                        let _ = reply.send(Err(Error::Timeout));
                    }
                }
                n = self.process.read(&mut buf) => {
                    let n = n.map_err(|_| Error::Closed)?;
                    let mut records = Vec::new();
                    if n == 0 {
                        decoder.finish(|r| records.push(r));
                    } else {
                        decoder.feed(&buf[..n], |r| records.push(r));
                    }
                    for record in records {
                        match record {
                            Record::Oversized { prefix } => self.oversized(&prefix).await?,
                            Record::Message(v) => self.frame(v).await?,
                        }
                    }
                    if n == 0 { return Err(Error::Closed) }
                }
                action = self.rx.recv() => {
                    let Some((action, reply)) = action else { return Ok(()) };
                    if reply.is_closed() { continue }
                    if matches!(action, Action::Close) {
                        self.close = Some(reply);
                        return Ok(())
                    }
                    self.action(action, reply).await?;
                }
            }
        }
    }

    async fn action(&mut self, action: Action, reply: Reply) -> Result<(), Error> {
        let result = match action {
            Action::Message(mut message, steer) => {
                if steer && !self.active {
                    Err(Error::Expired)
                } else {
                    if steer {
                        message["priority"] = json!(if self.compacting && self.next {
                            "next"
                        } else {
                            "now"
                        });
                    }
                    let r = self.write(&message).await;
                    if r.is_ok() {
                        self.active = true
                    }
                    r
                }
            }
            Action::Control(request) => {
                if self.controls.len() >= CAPACITY
                    || (!self.bypass && request["mode"] == "bypassPermissions")
                {
                    Err(Error::Rejected)
                } else if request["subtype"] == "interrupt" && !self.active {
                    Err(Error::Expired)
                } else {
                    if request["subtype"] == "interrupt" {
                        self.expire_all();
                    }
                    let id = Uuid::new_v4().to_string();
                    self.write(&control(&id, request)).await?;
                    self.controls.insert(id, (Instant::now() + WAIT, reply));
                    return Ok(());
                }
            }
            Action::Answer(key, answer) => self.answer(key, answer).await,
            Action::Close => Ok(()),
        };
        let _ = reply.send(result);
        match result {
            Err(Error::Timeout | Error::Closed) => result,
            _ => Ok(()),
        }
    }

    async fn answer(&mut self, key: Uuid, answer: Answer) -> Result<(), Error> {
        let (id, p) = self
            .pending
            .iter()
            .find(|(_, p)| p.key == key && !p.sent)
            .ok_or(Error::Expired)?;
        let id = id.clone();
        let result = p.response(answer)?;
        self.write(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":result}})).await?;
        if let Some(p) = self.pending.get_mut(&id) {
            p.sent = true
        }
        self.emit(Event::Answered(key)).await
    }

    async fn refuse(&mut self, id: &str) -> Result<(), Error> {
        self.write(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Request refused"}})).await
    }

    /// An oversized request is refused by id. Without an id Claude would wait forever.
    async fn oversized(&mut self, prefix: &[u8]) -> Result<(), Error> {
        let head = String::from_utf8_lossy(prefix).replace(' ', "");
        if head.contains(r#""type":"control_request""#) {
            let id = head
                .split_once(r#""request_id":""#)
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(id, _)| id)
                .filter(|id| !id.is_empty() && id.len() <= 256 && !id.contains('\\'))
                .ok_or(Error::Invalid)?;
            self.refuse(id).await?;
        }
        self.emit(Event::Oversized).await
    }

    async fn frame(&mut self, v: Value) -> Result<(), Error> {
        match v["type"].as_str() {
            Some("control_response") => {
                let response = &v["response"];
                let Some(id) = valid_id(&response["request_id"]) else {
                    return Ok(());
                };
                let success = response["subtype"] == "success";
                if id == self.init && self.ready.is_some() {
                    let body = &response["response"];
                    if !success || !body.is_object() {
                        return Err(classify(response["error"].as_str().unwrap_or_default()));
                    }
                    let account = &body["account"];
                    if account["tokenSource"] == "none"
                        && matches!(account["apiKeySource"].as_str(), None | Some("none" | ""))
                    {
                        return Err(Error::SignedOut);
                    }
                    if let Some(ready) = self.ready.take() {
                        let _ = ready.send(Ok(()));
                    }
                    if let Some(pending) = response["pending_permission_requests"].as_array() {
                        for p in pending {
                            self.request(p).await?;
                        }
                    }
                    return self.emit(Event::Frame(v)).await;
                }
                if let Some((_, reply)) = self.controls.remove(id) {
                    let _ = reply.send(if success {
                        Ok(())
                    } else {
                        Err(Error::Rejected)
                    });
                }
                return Ok(());
            }
            Some("control_cancel_request") => {
                if let Some(id) = valid_id(&v["request_id"]) {
                    if self.ready.is_some() && id == self.init {
                        return Err(Error::Startup);
                    }
                    if let Some(p) = self.pending.remove(id) {
                        p.expire()
                    }
                    if let Some((_, tx)) = self.controls.remove(id) {
                        let _ = tx.send(Err(Error::Expired));
                    }
                }
                return Ok(());
            }
            Some("control_request") => return self.request(&v).await,
            Some("system") => match v["subtype"].as_str() {
                Some("init") => {
                    if let Some(version) = v["claude_code_version"].as_str() {
                        let mut parts = version.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
                        self.next = [
                            parts.next().unwrap_or(0),
                            parts.next().unwrap_or(0),
                            parts.next().unwrap_or(0),
                        ] >= [2, 1, 339];
                    }
                }
                Some("status") => self.compacting = v["status"] == "compacting",
                Some("compact_boundary") => self.compacting = false,
                _ => {}
            },
            Some("user") => {
                if v["isReplay"] == true && v["parent_tool_use_id"].is_null() {
                    self.active = true;
                }
                if let Some(blocks) = v["message"]["content"].as_array() {
                    for block in blocks {
                        if block["type"] == "tool_result" {
                            for (_, p) in self
                                .pending
                                .extract_if(|_, p| p.request["tool_use_id"] == block["tool_use_id"])
                            {
                                if !p.sent {
                                    p.expire()
                                }
                            }
                        }
                    }
                }
            }
            Some("result")
                if v["parent_tool_use_id"].is_null() && v["error"] != "authentication_failed" =>
            {
                self.active = false;
                self.compacting = false;
                self.expire_all();
            }
            Some("assistant" | "result") if v["error"] == "authentication_failed" => {
                return Err(Error::SignedOut);
            }
            _ => {}
        }
        self.emit(Event::Frame(v)).await
    }

    async fn request(&mut self, v: &Value) -> Result<(), Error> {
        let Some(id) = valid_id(&v["request_id"]) else {
            return Ok(());
        };
        let request = &v["request"];
        if let Some(previous) = self.pending.get(id) {
            // A redelivery is ignored; a reused id with other content voids both.
            if previous.request == *request {
                return Ok(());
            }
            if let Some(previous) = self.pending.remove(id) {
                previous.expire();
            }
            return self.refuse(id).await;
        }
        // No card can show an MCP form or a dialog yet: answer as a decline.
        let declined = match request["subtype"].as_str() {
            Some("elicitation") => Some(json!({"action":"decline"})),
            Some("request_user_dialog") => Some(json!({"behavior":"cancelled"})),
            _ => None,
        };
        if let Some(response) = declined {
            return self.write(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":response}})).await;
        }
        // The log record carries the input and the raw frame: nobody may allow what it cannot hold.
        if request["subtype"] == "can_use_tool" && v.to_string().len() > (MAX_RECORD - 1024) / 2 {
            self.refuse(id).await?;
            return self.emit(Event::Oversized).await;
        }
        if request["subtype"] != "can_use_tool"
            || valid_id(&request["tool_name"]).is_none()
            || valid_id(&request["tool_use_id"]).is_none()
            || !request["input"].is_object()
            || self.pending.len() >= CAPACITY / 2
        {
            return self.refuse(id).await;
        }
        let key = Uuid::new_v4();
        // The consumer only appends to a log, so a slot always comes free.
        let lost = self
            .events
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| Error::Closed)?;
        self.pending.insert(
            id.to_owned(),
            Pending {
                key,
                request: request.clone(),
                sent: false,
                lost,
            },
        );
        self.emit(Event::Request {
            key,
            request: v.clone(),
        })
        .await
    }
}
