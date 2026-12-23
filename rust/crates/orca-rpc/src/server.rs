use super::*;
#[cfg(unix)]
use crate::unix as local;
#[cfg(windows)]
use crate::windows as local;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    task::JoinSet,
    time::timeout,
};

pub struct Server {
    tasks: JoinSet<()>,
    file: PathBuf,
    id: String,
    endpoint: String,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.tasks.abort_all();
        if let Ok(data) = fs::read(&self.file)
            && let Ok(v) = serde_json::from_slice::<Value>(&data)
            && v["pid"] == std::process::id()
            && v["runtimeId"] == self.id
        {
            let _ = fs::remove_file(&self.file);
        }
        #[cfg(unix)]
        let _ = fs::remove_file(&self.endpoint);
    }
}
async fn bind_ws(preferred_port: u16) -> io::Result<TcpListener> {
    if preferred_port == 0 {
        return TcpListener::bind(("127.0.0.1", 0)).await;
    }
    let mut candidates = vec![preferred_port];
    candidates.extend(ws_fallback_port_ladder(preferred_port));
    for port in candidates {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) => {}
            Err(err) => return Err(err),
        }
    }
    TcpListener::bind(("127.0.0.1", 0)).await
}

impl Server {
    pub async fn start(
        dir: &Path,
        id: String,
        port: Option<u16>,
        dispatch: impl Dispatch,
        devices: Arc<dyn DeviceRegistry>,
    ) -> io::Result<Self> {
        Self::start_with_mobile(dir, id, port, dispatch, devices, None).await
    }

    /// `mobile` keys enable the E2EE v2 transport on the WebSocket listener.
    pub async fn start_with_mobile(
        dir: &Path,
        id: String,
        port: Option<u16>,
        dispatch: impl Dispatch,
        devices: Arc<dyn DeviceRegistry>,
        mobile: Option<Arc<HostKeys>>,
    ) -> io::Result<Self> {
        let state = Arc::new(State {
            id: id.clone(),
            secret: token()?,
            devices,
            mobile,
            dispatch,
            pools: [16, 16, 12, 8, 8].map(Semaphore::new),
        });
        let suffix: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .take(4)
            .collect();
        let (listener, endpoint) =
            local::bind(dir, if suffix.is_empty() { "rt" } else { &suffix })?;
        let mut server = Self {
            tasks: JoinSet::new(),
            file: dir.join("orca-runtime.json"),
            id,
            endpoint,
        };
        let mut transports = vec![
            json!({"kind":if cfg!(unix){"unix"}else{"named-pipe"},"endpoint":server.endpoint}),
        ];
        if let Some(port) = port {
            let tcp = bind_ws(port).await?;
            transports
                .push(json!({"kind":"websocket","endpoint":format!("ws://{}",tcp.local_addr()?)}));
            server.tasks.spawn(ws::serve(tcp, state.clone()));
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        #[cfg(windows)]
        local::secure(tmp.path())?;
        serde_json::to_writer(
            &mut tmp,
            &json!({"pid":std::process::id(),"runtimeId":server.id,"startedAt":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),"transports":transports,"authToken":state.secret}),
        )?;
        tmp.as_file().sync_all()?;
        tmp.persist(&server.file)?;
        server.tasks.spawn(local::serve(listener, state));
        Ok(server)
    }
}
pub(crate) async fn connection<D: Dispatch>(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send,
    state: Arc<State<D>>,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let mut first = Vec::new();
    let mut limited = (&mut reader).take(MAX as u64 + 1);
    if !matches!(timeout(Duration::from_secs(30),limited.read_until(b'\n',&mut first)).await,Ok(Ok(n)) if n>0)
    {
        return;
    }
    if first.len() <= MAX
        && first.ends_with(b"\n")
        && first
            .windows(desktop::METHOD.len())
            .any(|w| w == desktop::METHOD.as_bytes())
        && let Ok(v) = serde_json::from_slice::<Value>(&first)
        && v["method"] == desktop::METHOD
        && let Some(id) = field(&v, "id")
    {
        let result = match state.authenticate_local(&v) {
            Err(e) => Err(e),
            Ok(()) => {
                state
                    .dispatch
                    .desktop(v["params"].clone(), reader, &mut writer, |val| {
                        state.finalize_reply(id, Ok(val)) + "\n"
                    })
                    .await
            }
        };
        if let Err(e) = result {
            let _ = writer
                .write_all((state.finalize_reply(id, Err(e)) + "\n").as_bytes())
                .await;
        }
        return;
    }
    let mut reader = first.as_slice().chain(reader);
    let (tx, mut rx) = mpsc::channel::<String>(8);
    let write = async {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if !matches!(
                timeout(Duration::from_secs(5), writer.write_all(line.as_bytes())).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    };
    let read = async move {
        let mut buf = [0; 8192];
        let mut line = Vec::new();
        loop {
            let Ok(Ok(n)) = timeout(Duration::from_secs(30), reader.read(&mut buf)).await else {
                break;
            };
            if n == 0 {
                break;
            }
            for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                let size = line.len() + part.len();
                // The name is checked again once the line is whole.
                let limit =
                    if size > MAX && names_chat_send(if line.is_empty() { part } else { &line }) {
                        MAX_CHAT_SEND
                    } else {
                        MAX
                    };
                if size > limit {
                    let _ = tx.try_send(
                        error(
                            "unknown",
                            &state.id,
                            RpcError::new(
                                "request_too_large",
                                "RPC request exceeds the maximum size",
                            ),
                        )
                        .to_string(),
                    );
                    return;
                }
                line.extend_from_slice(part);
                if line.last() == Some(&b'\n') {
                    if line.len() > MAX
                        && !serde_json::from_slice::<Value>(&line)
                            .is_ok_and(|v| v["method"] == "claudeChat.send")
                    {
                        return;
                    }
                    if !line.trim_ascii().is_empty() {
                        let connection = format!("local-{}", uuid::Uuid::new_v4());
                        match state.request_ws(&line, None, &tx, &connection, false).await {
                            DispatchOutcome::Reply(reply) => {
                                if tx.send(reply).await.is_err() {
                                    return;
                                }
                            }
                            // The stream takes over the connection until the client closes it.
                            DispatchOutcome::Stream { id, rx } => {
                                let pump = crate::ws::pump_stream(id, state.id.clone(), rx, tx);
                                let mut probe = [0; 1];
                                tokio::select! {
                                    _ = pump => {}
                                    _ = reader.read(&mut probe) => {}
                                }
                                state.dispatch.on_connection_closed(&connection);
                                return;
                            }
                        }
                    }
                    line.clear();
                }
            }
        }
    };
    tokio::pin!(write);
    tokio::select! {_=&mut write=>{},_=read=>write.await}
}

/// Cheap look at the head of a large request; our client writes the method before the params.
fn names_chat_send(line: &[u8]) -> bool {
    const NAME: &[u8] = br#""method":"claudeChat.send""#;
    line[..line.len().min(512)]
        .windows(NAME.len())
        .any(|w| w == NAME)
}
