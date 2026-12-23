use super::*;
use orca_rpc::{
    desktop::{self as wire, Opcode, terminal_stream},
    local_client::Client,
};
use serde_json::json;
use std::{
    io,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::io::AsyncRead;
use tokio::sync::watch;

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static CLIENT: OnceLock<Result<Client, io::ErrorKind>> = OnceLock::new();
static STARTED: OnceLock<Instant> = OnceLock::new();
/// Saved sessions to keep, asked for before orcad answered.
static KEEP: Mutex<Option<Vec<(String, u64)>>> = Mutex::new(None);
/// How long opening a pane may block; after it the pane attaches in the background.
const GRACE: Duration = Duration::from_millis(500);
static WARNED: AtomicBool = AtomicBool::new(false);
type Message = (Opcode, Vec<u8>);
#[derive(Clone, Default)]
pub(crate) struct Outbox {
    bounds: Arc<Mutex<Option<(u16, u16)>>>,
    queue: Arc<Mutex<std::collections::VecDeque<Message>>>,
    wake: Arc<tokio::sync::Notify>,
}
impl Outbox {
    fn push(&self, op: Opcode, data: Vec<u8>) -> bool {
        let Ok(mut q) = self.queue.lock() else {
            return false;
        };
        if let Some((prev, bytes)) = q.back_mut()
            && *prev == op
        {
            if op == Opcode::Resize {
                *bytes = data;
                return true;
            }
            if bytes.len() + data.len() <= terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES {
                bytes.extend(data);
                return true;
            }
        }
        if q.len() >= 256
            || q.iter()
                .map(|(_, b)| b.len())
                .sum::<usize>()
                .saturating_add(data.len())
                > 32 * 1024 * 1024
        {
            return false;
        }
        q.push_back((op, data));
        self.wake.notify_one();
        true
    }
    async fn next(&self) -> Message {
        loop {
            if let Some(msg) = self
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
            {
                return msg;
            }
            self.wake.notified().await;
        }
    }
}
#[derive(Clone)]
pub(crate) enum Resize {
    Local(tokio_mpsc::UnboundedSender<(u16, u16)>),
    Remote(Outbox),
}
impl Resize {
    pub(super) fn send(&self, (cols, rows): (u16, u16)) {
        match self {
            Self::Local(s) => {
                let _ = s.send((cols, rows));
            }
            Self::Remote(s) => {
                let Ok(mut bounds) = s.bounds.lock() else {
                    return;
                };
                if *bounds == Some((cols, rows)) {
                    return;
                }
                if s.push(
                    Opcode::Resize,
                    json!({"cols":cols,"rows":rows}).to_string().into_bytes(),
                ) {
                    *bounds = Some((cols, rows))
                }
            }
        }
    }
}
/// The daemon session, or the local shell that replaced it; unset while orcad starts.
#[derive(Default)]
struct Live {
    pid: Option<u32>,
    session: Option<(String, u64)>,
}
pub(super) struct Desktop {
    live: Arc<OnceLock<Live>>,
    saved: Option<(String, u64)>,
    cwd: PathBuf,
    tx: Outbox,
    exit: Arc<OnceLock<u32>>,
    stop: tokio_mpsc::Sender<bool>,
}
impl Desktop {
    pub(super) fn input(&self, bytes: Vec<u8>) -> bool {
        self.tx.push(Opcode::Input, bytes)
    }
    pub(super) fn pid(&self) -> Option<u32> {
        self.live.get()?.pid
    }
    pub(super) fn retire(&self, agent: bool) {
        if let Some((instance, id)) = self.live.get().and_then(|l| l.session.as_ref()) {
            TerminalSession::retire_saved(instance, *id, agent);
        }
        let _ = self.stop.try_send(agent);
    }
}
fn ready() -> &'static watch::Sender<bool> {
    static READY: OnceLock<watch::Sender<bool>> = OnceLock::new();
    READY.get_or_init(|| watch::channel(false).0)
}
async fn until_ready() -> Option<&'static Client> {
    // The sender is static, so the wait only ends when the client is published.
    let _ = ready().subscribe().wait_for(|ready| *ready).await;
    CLIENT.get()?.as_ref().ok()
}
/// The client, waiting only for what is left of the launch grace; `None` while still starting.
fn client_within_grace(
    rt: &tokio::runtime::Handle,
) -> Option<&'static Result<Client, io::ErrorKind>> {
    let left = STARTED
        .get()
        .map_or(Duration::ZERO, |at| GRACE.saturating_sub(at.elapsed()));
    if CLIENT.get().is_none() && !left.is_zero() {
        let _ = rt.block_on(async { tokio::time::timeout(left, until_ready()).await });
    }
    CLIENT.get()
}
/// Starts orcad and publishes the client, after dropping the sessions no layout refers to.
fn start_client(root: &std::path::Path, rt: &tokio::runtime::Handle) {
    let client = std::env::current_exe().and_then(|exe| {
        let orcad = exe.with_file_name(format!("orcad{}", std::env::consts::EXE_SUFFIX));
        rt.block_on(Client::ensure(root, &orcad))
    });
    if let Err(e) = &client {
        tracing::warn!("orcad is unavailable: {e}");
    }
    let mut keep = KEEP.lock().unwrap_or_else(|e| e.into_inner());
    if let (Ok(client), Some(saved)) = (&client, keep.take()) {
        rt.block_on(keep_only(client, &saved));
    }
    let _ = CLIENT.set(client.map_err(|e| e.kind()));
    ready().send_replace(true);
}
async fn keep_only(client: &Client, saved: &[(String, u64)]) {
    let keep: Vec<_> = saved
        .iter()
        .filter_map(|(instance, id)| (*instance == client.instance).then_some(*id))
        .collect();
    let _ = client.open(json!({"keepDesktop":keep})).await;
}
impl TerminalSession {
    pub fn daemon_unavailable() -> bool {
        CLIENT
            .get()
            .is_some_and(|v| v.as_ref().map_or(true, Client::timed_out))
    }
    pub fn daemon_root() -> Option<&'static std::path::Path> {
        ROOT.get().map(PathBuf::as_path)
    }
    pub fn configure_daemon(root: PathBuf) {
        if ROOT.set(root).is_ok()
            && let Some(path) = ROOT.get()
            && let Ok(rt) = shared_runtime()
        {
            hooks::start(path, rt);
            let _ = STARTED.set(Instant::now());
            std::thread::spawn(move || start_client(path, rt));
        }
    }
    /// The session this pane holds, or is still waiting to reattach to.
    pub fn daemon_identity(&self) -> Option<(&str, u64, &std::path::Path)> {
        let d = self.desktop.as_ref()?;
        let session = match d.live.get() {
            Some(live) => live.session.as_ref(),
            None => d.saved.as_ref(),
        };
        session.map(|(instance, id)| (instance.as_str(), *id, d.cwd.as_path()))
    }
    pub fn exit_code(&self) -> Option<u32> {
        self.desktop.as_ref()?.exit.get().copied()
    }
}
pub(super) fn warn_once(session: &TerminalSession) {
    if let Some(client) = CLIENT.get()
        && !WARNED.swap(true, Ordering::Relaxed)
    {
        let kind = client
            .as_ref()
            .err()
            .map_or("disconnected".to_owned(), |e| e.to_string());
        session.feed_bytes(
            format!(
                "Orcad unavailable ({kind}). Using a local shell. This shell closes on quit.\r\n"
            )
            .as_bytes(),
        );
    }
}
type Connection = (
    serde_json::Value,
    tokio::io::BufReader<orca_rpc::local_client::Socket>,
);
async fn connect(
    client: &Client,
    opts: &PtyOptions,
    history: usize,
    saved: Option<&(String, u64)>,
) -> io::Result<Connection> {
    if let Some((instance, id)) = saved
        && client.instance == *instance
    {
        match client.open(json!({"session":id})).await {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            other => return other,
        }
    }
    client.open(json!({"options":opts,"history":history})).await
}
pub(super) fn is_wsl(opts: &PtyOptions) -> bool {
    cfg!(windows)
        && opts
            .shell_path
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case("wsl.exe") || n.eq_ignore_ascii_case("wsl"))
}
pub(super) fn open(
    opts: &mut PtyOptions,
    history: usize,
    saved: Option<(&str, u64)>,
    hooks: Option<&hooks::PaneHooks>,
) -> Option<Result<TerminalSession, TerminalSessionError>> {
    let root = ROOT.get()?;
    if is_wsl(opts) {
        return None;
    }
    for name in ["ORCA_USER_DATA", "ORCA_USER_DATA_PATH"] {
        opts.env.retain(|k, _| !k.eq_ignore_ascii_case(name));
        opts.env
            .insert(name.into(), root.to_string_lossy().into_owned());
    }
    let rt = shared_runtime().ok()?;
    let saved = saved.map(|(instance, id)| (instance.to_owned(), id));
    let connected = match client_within_grace(rt) {
        Some(client) => {
            let client = client.as_ref().ok()?;
            let connection = rt.block_on(connect(client, opts, history, saved.as_ref()));
            Some((client, connection.ok()?))
        }
        None => None,
    };
    let mut session = TerminalSession::headless(opts.cols.into(), opts.rows.into(), history);
    let tx = Outbox::default();
    let (stop, stopping) = tokio_mpsc::channel(1);
    let live = Arc::new(OnceLock::new());
    let exit = Arc::new(OnceLock::new());
    session.desktop = Some(Desktop {
        live: live.clone(),
        saved: saved.clone(),
        cwd: opts.cwd.clone(),
        tx: tx.clone(),
        exit: exit.clone(),
        stop,
    });
    session.resize_tx = Some(Resize::Remote(tx.clone()));
    if let Some(hooks) = hooks {
        hooks.bind(&mut session);
    }
    let pane = Pane {
        sink: sink_for(&session),
        tx,
        live,
        exit,
        stopping,
    };
    match connected {
        Some((client, connection)) => {
            let socket = pane.attached(client, connection)?;
            rt.spawn(pane.run(socket));
        }
        None => {
            // Saved with its folder even though no daemon session exists yet.
            session.initial_cwd = Some(opts.cwd.clone());
            session.feed_bytes("Starting terminal\u{2026}".as_bytes());
            rt.spawn(pane.wait(opts.clone(), history, saved));
        }
    }
    Some(Ok(session))
}
/// A second handle on the grid, for the task that fills it.
fn sink_for(session: &TerminalSession) -> TerminalSession {
    let mut sink = TerminalSession::headless(2, 1, 1000);
    sink.term = session.term.clone();
    sink.event_proxy = session.event_proxy.clone();
    sink.metadata = session.metadata.clone();
    sink.status = session.status.clone();
    sink.hooks = session.hooks.clone();
    sink.image_state = session.image_state.clone();
    sink.notify_tx = session.notify_tx.clone();
    sink.notify_pending = session.notify_pending.clone();
    sink.bytes_received = session.bytes_received.clone();
    sink.exited = session.exited.clone();
    sink
}
struct Pane {
    sink: TerminalSession,
    tx: Outbox,
    live: Arc<OnceLock<Live>>,
    exit: Arc<OnceLock<u32>>,
    stopping: tokio_mpsc::Receiver<bool>,
}
impl Pane {
    fn attached(
        &self,
        client: &Client,
        (v, socket): Connection,
    ) -> Option<tokio::io::BufReader<orca_rpc::local_client::Socket>> {
        // A surviving shell keeps the identity it was started with.
        if let (Some(hooks), Some(key)) = (&self.sink.hooks, v["paneKey"].as_str()) {
            hooks.rebind(key);
        }
        let _ = self.live.set(Live {
            pid: v["pid"].as_u64().and_then(|p| p.try_into().ok()),
            session: Some((client.instance.clone(), v["session"].as_u64()?)),
        });
        Some(socket)
    }
    async fn run(self, socket: tokio::io::BufReader<orca_rpc::local_client::Socket>) {
        let Self {
            sink,
            tx,
            exit,
            mut stopping,
            ..
        } = self;
        let (mut r, mut w) = tokio::io::split(socket);
        let code = tokio::select! {
            _=stopping.recv()=>return,
            _=transmit(&mut w,tx)=>None,
            code=receive(&mut r,&sink)=>code,
        };
        sink.exited.store(true, Ordering::Release);
        sink.clear_status();
        if let Some(code) = code {
            let _ = exit.set(code);
        } else {
            sink.feed_bytes(
                b"\r\nOrcad disconnected. Open a new terminal tab to start a shell.\r\n",
            );
        }
        let _ = sink.notify_tx.clone().try_send(());
    }
    /// Attaches once orcad answers, or becomes a local shell. Typing stays queued meanwhile.
    async fn wait(mut self, opts: PtyOptions, history: usize, saved: Option<(String, u64)>) {
        let client = tokio::select! {
            client = until_ready() => client,
            closed = self.stopping.recv() => {
                if let (Some(agent), Some((instance, id))) = (closed, saved) {
                    until_ready().await;
                    TerminalSession::retire_saved(&instance, id, agent);
                }
                return;
            }
        };
        if let Some(client) = client
            && let Ok(connection) = connect(client, &opts, history, saved.as_ref()).await
            && let Some(socket) = self.attached(client, connection)
        {
            // Closed while attaching: the session exists now, so retire it.
            if let Ok(agent) = self.stopping.try_recv() {
                if let Some((instance, id)) = self.live.get().and_then(|l| l.session.as_ref()) {
                    TerminalSession::retire_saved(instance, *id, agent);
                }
                return;
            }
            return self.run(socket).await;
        }
        self.run_locally(opts).await;
    }
    async fn run_locally(mut self, opts: PtyOptions) {
        self.sink.feed_bytes(b"\x1bc\x1b[3J");
        warn_once(&self.sink);
        if let Err(e) = self.sink.start_pty(&opts) {
            self.sink
                .feed_bytes(format!("Could not start a shell: {e}\r\n").as_bytes());
            self.sink.exited.store(true, Ordering::Release);
            return;
        }
        let _ = self.live.set(Live {
            pid: self.sink.pid(),
            session: None,
        });
        loop {
            tokio::select! {
                closed = self.stopping.recv() => {
                    if let Some(agent) = closed {
                        self.sink.terminate_async(agent);
                    }
                    return;
                }
                (op, bytes) = self.tx.next() => match op {
                    Opcode::Resize => {
                        if let Ok(size) = serde_json::from_slice::<serde_json::Value>(&bytes)
                            && apply_size(&self.sink, &size).is_some()
                            && let Some(resize) = &self.sink.resize_tx
                        {
                            let grid = self.sink.grid_size();
                            resize.send((grid.cols as u16, grid.rows as u16));
                        }
                    }
                    _ => self.sink.write_bytes(bytes),
                }
            }
        }
    }
}
async fn transmit(w: &mut (impl tokio::io::AsyncWrite + Unpin), tx: Outbox) -> io::Result<()> {
    let mut seq = 0;
    loop {
        let (op, bytes) = tx.next().await;
        for part in bytes.chunks(terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES) {
            wire::send(w, op, seq, part).await?;
            seq += 1;
        }
    }
}
fn apply_size(sink: &TerminalSession, v: &serde_json::Value) -> Option<()> {
    let size = GridSize::clamped(v["cols"].as_u64()? as usize, v["rows"].as_u64()? as usize);
    sink.term.lock().resize(size);
    Some(())
}
fn restore_status(sink: &TerminalSession, working: Option<i64>) {
    if let Ok(mut cell) = sink.status.lock() {
        // Hook state is newer than the daemon's terminal-only reading.
        if cell.machine.hooks_seen() {
            return;
        }
        let mut update = cell.machine.clear();
        if let Some(at) = working {
            update = cell.machine.handle_osc_event(
                &OscEvent::ProgramStatus(b"state=working:app=agent".to_vec()),
                at,
            );
            update.transition = None;
        }
        if let Some(cb) = &cell.sink {
            cb(update)
        } else {
            cell.restored = Some(update)
        }
    }
}
async fn receive(r: &mut (impl AsyncRead + Unpin), sink: &TerminalSession) -> Option<u32> {
    let mut b = vec![];
    loop {
        wire::read(r, &mut b).await.ok()?;
        let f = terminal_stream::decode(&b)?;
        match f.opcode {
            Opcode::SnapshotStart => {
                let v: serde_json::Value = serde_json::from_slice(f.payload).ok()?;
                if let Ok(mut m) = sink.metadata.lock() {
                    m.cwd = v["cwd"].as_str().map(str::to_owned);
                    m.title = v["title"].as_str().map(str::to_owned);
                }
                *sink.parser.lock().ok()? = Processor::new();
                *sink.osc.lock().ok()? = OscScanner::new();
                *sink.image_scanner.lock().ok()? = InlineImageScanner::default();
                apply_size(sink, &v)?;
                restore_status(sink, v["workingSince"].as_i64());
                sink.parser
                    .lock()
                    .ok()?
                    .advance(&mut *sink.term.lock(), b"\x1bc\x1b[3J");
            }
            Opcode::SnapshotChunk => {
                sink.parser
                    .lock()
                    .ok()?
                    .advance(&mut *sink.term.lock(), f.payload);
                drop(sink.event_proxy.take_replies());
            }
            Opcode::Output => {
                sink.feed_bytes(f.payload);
                // The daemon already answers VT queries, including while detached.
                drop(sink.event_proxy.take_replies());
            }
            Opcode::Metadata => {
                return serde_json::from_slice::<serde_json::Value>(f.payload).ok()?["exitCode"]
                    .as_u64()?
                    .try_into()
                    .ok();
            }
            Opcode::SnapshotEnd | Opcode::Resized => {
                if f.opcode == Opcode::Resized {
                    apply_size(sink, &serde_json::from_slice(f.payload).ok()?)?;
                }
                let _ = sink.notify_tx.clone().try_send(());
            }
            _ => return None,
        }
    }
}
static RETIRING: Mutex<usize> = Mutex::new(0);
static DRAINED: std::sync::Condvar = std::sync::Condvar::new();
impl TerminalSession {
    pub fn finish_retirements() {
        if let Ok(n) = RETIRING.lock() {
            drop(DRAINED.wait_timeout_while(n, std::time::Duration::from_secs(2), |n| *n != 0));
        }
    }
    pub fn reconcile_desktop(saved: Vec<(&str, u64)>) {
        let saved: Vec<(String, u64)> = saved
            .into_iter()
            .map(|(instance, id)| (instance.to_owned(), id))
            .collect();
        let mut keep = KEEP.lock().unwrap_or_else(|e| e.into_inner());
        match CLIENT.get() {
            Some(Ok(client)) => {
                if let Ok(rt) = shared_runtime() {
                    rt.block_on(keep_only(client, &saved));
                }
            }
            Some(Err(_)) => {}
            None => *keep = Some(saved),
        }
    }
    pub fn retire_saved(instance: &str, id: u64, agent: bool) {
        if let Some(Ok(c)) = CLIENT.get()
            && c.instance == instance
            && let Ok(rt) = shared_runtime()
        {
            if let Ok(mut n) = RETIRING.lock() {
                *n += 1;
            }
            rt.spawn(async move {
                if c.open(json!({"session":id,"retireAgent":agent}))
                    .await
                    .is_err()
                {
                    tracing::warn!("Could not confirm terminal retirement");
                }
                if let Ok(mut n) = RETIRING.lock() {
                    *n -= 1;
                    DRAINED.notify_all();
                }
            });
        }
    }
}
