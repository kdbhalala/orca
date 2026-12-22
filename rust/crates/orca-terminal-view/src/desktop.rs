use super::*;
use orca_rpc::{
    desktop::{self as wire, Opcode, terminal_stream},
    local_client::Client,
};
use serde_json::json;
use std::{io, path::PathBuf};
use tokio::io::AsyncRead;

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static CLIENT: OnceLock<Result<Client, io::ErrorKind>> = OnceLock::new();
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
pub(super) struct Desktop {
    pub pid: Option<u32>,
    id: u64,
    cwd: PathBuf,
    tx: Outbox,
    exit: Arc<OnceLock<u32>>,
    stop: tokio_mpsc::Sender<bool>,
}
impl Desktop {
    pub(super) fn input(&self, bytes: Vec<u8>) -> bool {
        self.tx.push(Opcode::Input, bytes)
    }
    pub(super) fn retire(&self, agent: bool) {
        if let Some(Ok(c)) = CLIENT.get() {
            TerminalSession::retire_saved(&c.instance, self.id, agent);
        }
        let _ = self.stop.try_send(agent);
    }
}
fn client(
    root: &std::path::Path,
    rt: &tokio::runtime::Handle,
) -> Result<&'static Client, &'static io::ErrorKind> {
    CLIENT
        .get_or_init(|| {
            let exe = std::env::current_exe()
                .map_err(|e| e.kind())?
                .with_file_name(format!("orcad{}", std::env::consts::EXE_SUFFIX));
            rt.block_on(Client::ensure(root, &exe))
                .map_err(|e| e.kind())
        })
        .as_ref()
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
            std::thread::spawn(move || {
                let _ = client(path, rt);
            });
        }
    }
    pub fn daemon_identity(&self) -> Option<(&str, u64, &std::path::Path)> {
        let d = self.desktop.as_ref()?;
        Some((&CLIENT.get()?.as_ref().ok()?.instance, d.id, &d.cwd))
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
pub(super) fn open(
    opts: &mut PtyOptions,
    history: usize,
    saved: Option<(&str, u64)>,
) -> Option<Result<TerminalSession, TerminalSessionError>> {
    let root = ROOT.get()?;
    if cfg!(windows)
        && opts
            .shell_path
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case("wsl.exe") || n.eq_ignore_ascii_case("wsl"))
    {
        return None;
    }
    for name in ["ORCA_USER_DATA", "ORCA_USER_DATA_PATH"] {
        opts.env.retain(|k, _| !k.eq_ignore_ascii_case(name));
        opts.env
            .insert(name.into(), root.to_string_lossy().into_owned());
    }
    let rt = shared_runtime().ok()?;
    let client = client(root, rt).ok()?;
    let connected = rt.block_on(async {
        if let Some((instance, id)) = saved
            && client.instance == instance
        {
            match client.open(json!({"session":id})).await {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                other => return other,
            }
        }
        client.open(json!({"options":opts,"history":history})).await
    });
    let Ok((v, socket)) = connected else {
        return None;
    };
    let mut session = TerminalSession::headless(opts.cols.into(), opts.rows.into(), history);
    let tx = Outbox::default();
    let (stop, mut stopping) = tokio_mpsc::channel(1);
    let exit = Arc::new(OnceLock::new());
    let id = v["session"].as_u64()?;
    session.desktop = Some(Desktop {
        pid: v["pid"].as_u64().and_then(|p| p.try_into().ok()),
        id,
        cwd: opts.cwd.clone(),
        tx: tx.clone(),
        exit: exit.clone(),
        stop,
    });
    session.resize_tx = Some(Resize::Remote(tx.clone()));
    let mut sink = TerminalSession::headless(2, 1, 1000);
    sink.term = session.term.clone();
    sink.event_proxy = session.event_proxy.clone();
    sink.metadata = session.metadata.clone();
    sink.status = session.status.clone();
    sink.image_state = session.image_state.clone();
    sink.notify_tx = session.notify_tx.clone();
    sink.bytes_received = session.bytes_received.clone();
    sink.exited = session.exited.clone();

    rt.spawn(async move {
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
        let _ = sink.notify_tx.try_send(());
    });
    Some(Ok(session))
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
        if let Some(root) = ROOT.get()
            && let Ok(rt) = shared_runtime()
            && let Ok(c) = client(root, rt)
        {
            let keep: Vec<_> = saved
                .into_iter()
                .filter_map(|(instance, id)| (instance == c.instance).then_some(id))
                .collect();
            let _ = rt.block_on(c.open(json!({"keepDesktop":keep})));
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
