//! Direct-socket E2EE v2 transport: hello/ready, token or device-key auth, sealed RPC and binary channels.
use super::*;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use orca_mobile::{
    channels::{self, BinaryChannels, OpenError, Routed},
    desktop::{ClassifiedAuth, HostKeys, Session, error_message},
    device_key::{ProofPurpose, verify_device_proof},
};
use std::sync::Mutex;
use tokio::{
    net::TcpStream,
    task::JoinSet,
    time::{Instant, interval_at, timeout},
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

type Sink = SplitSink<WebSocketStream<TcpStream>, Message>;
type Source = SplitStream<WebSocketStream<TcpStream>>;

const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);

pub(crate) fn is_hello(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|v| v["type"] == "e2ee_hello" && v["v"] == 2)
}

async fn send(sink: &mut Sink, msg: Message) -> bool {
    matches!(
        timeout(Duration::from_secs(5), sink.send(msg)).await,
        Ok(Ok(()))
    )
}

async fn send_sealed(sink: &mut Sink, session: &mut Session, plaintext: &str) -> bool {
    match session.seal_text(plaintext) {
        Some(frame) => send(sink, Message::text(frame)).await,
        None => false,
    }
}

fn error_message_with_device(code: &str, device_id: &str) -> String {
    json!({"type": "e2ee_error", "error": {"code": code, "deviceId": device_id}}).to_string()
}

struct AuthenticatedSession {
    session: Session,
    device: Device,
    client_capabilities: Vec<String>,
    is_token_auth: bool,
}

async fn handshake<D: Dispatch>(
    sink: &mut Sink,
    source: &mut Source,
    state: &State<D>,
    host: &HostKeys,
    hello: &str,
) -> Option<AuthenticatedSession> {
    let hello: Value = serde_json::from_str(hello).ok()?;
    let (ready, mut session) = Session::accept_hello(&hello, host)?;
    if !send(sink, Message::text(ready.to_string())).await {
        return None;
    }
    let deadline = Instant::now() + HANDSHAKE_DEADLINE;
    let Ok(Some(Ok(Message::Text(frame)))) = tokio::time::timeout_at(deadline, source.next()).await
    else {
        return None;
    };
    let Some(plain) = session.open_text(frame.as_str()) else {
        send_sealed(sink, &mut session, &error_message("bad_auth")).await;
        return None;
    };
    let Some(auth) = session.classify_auth(&plain) else {
        send_sealed(sink, &mut session, &error_message("bad_auth")).await;
        return None;
    };
    match auth {
        ClassifiedAuth::Token {
            device_token,
            client_capabilities,
        } => match state.devices.authenticate(&device_token) {
            Some(device) if device.scope == Scope::Mobile => {
                let reply = session.authenticated_message();
                send_sealed(sink, &mut session, &reply)
                    .await
                    .then_some(())?;
                Some(AuthenticatedSession {
                    session,
                    device,
                    client_capabilities,
                    is_token_auth: true,
                })
            }
            _ => {
                send_sealed(sink, &mut session, &error_message("unauthorized")).await;
                None
            }
        },
        ClassifiedAuth::DeviceKey {
            device_id,
            device_proof_b64,
            client_capabilities,
        } => {
            let Some(lookup) = state.devices.lookup_device_key(&device_id) else {
                send_sealed(sink, &mut session, &error_message("bad_auth")).await;
                return None;
            };
            let (device, pk_b64) = match lookup {
                DeviceKeyLookup::Found {
                    device,
                    device_public_key_b64,
                } => (device, device_public_key_b64),
                DeviceKeyLookup::Unknown => {
                    send_sealed(
                        sink,
                        &mut session,
                        &error_message_with_device("device_revoked", &device_id),
                    )
                    .await;
                    return None;
                }
                DeviceKeyLookup::NotKeyed => {
                    send_sealed(sink, &mut session, &error_message("bad_auth")).await;
                    return None;
                }
                DeviceKeyLookup::Refused => {
                    send_sealed(sink, &mut session, &error_message("unauthorized")).await;
                    return None;
                }
                DeviceKeyLookup::Unavailable => {
                    send_sealed(sink, &mut session, &error_message("registry_unavailable")).await;
                    return None;
                }
            };
            if device.scope != Scope::Mobile {
                send_sealed(sink, &mut session, &error_message("unauthorized")).await;
                return None;
            }
            if !verify_device_proof(
                &pk_b64,
                &device_proof_b64,
                ProofPurpose::Auth,
                &session.transcript_hash_b64,
            ) {
                send_sealed(sink, &mut session, &error_message("bad_proof")).await;
                return None;
            }
            state.devices.on_device_key_authenticated(&device.id);
            let reply = session.authenticated_message();
            send_sealed(sink, &mut session, &reply)
                .await
                .then_some(())?;
            Some(AuthenticatedSession {
                session,
                device,
                client_capabilities,
                is_token_auth: false,
            })
        }
    }
}

struct ChannelGuard<D: Dispatch> {
    state: Arc<State<D>>,
    channels: Arc<Mutex<BinaryChannels>>,
    socket_conn_id: String,
    channel: u32,
}

impl<D: Dispatch> Drop for ChannelGuard<D> {
    fn drop(&mut self) {
        let closed = self
            .channels
            .lock()
            .ok()
            .and_then(|mut c| c.close(&self.socket_conn_id, self.channel));
        if let Some(ch_conn_id) = closed {
            self.state.dispatch.on_connection_closed(&ch_conn_id);
        }
    }
}

enum ChannelRequest<D: Dispatch> {
    None,
    Opened {
        conn_id: String,
        sink: BinarySink,
        guard: Option<ChannelGuard<D>>,
    },
    Error(String, String),
}

fn prepare_channel<D: Dispatch>(
    plain: &str,
    client_capabilities: &[String],
    state: &Arc<State<D>>,
    channels: &Arc<Mutex<BinaryChannels>>,
    socket_conn_id: &str,
    bin_tx: &mpsc::Sender<Vec<u8>>,
) -> ChannelRequest<D> {
    let Ok(v) = serde_json::from_str::<Value>(plain) else {
        return ChannelRequest::None;
    };
    let Some(raw) = v.get(channels::REQUEST_FIELD) else {
        return ChannelRequest::None;
    };
    let id = field(&v, "id").unwrap_or("unknown").to_owned();
    if !client_capabilities
        .iter()
        .any(|c| c == channels::CAPABILITY)
    {
        return ChannelRequest::Error(
            id,
            "Binary channels are not available on this connection.".into(),
        );
    }
    let Some(ch) = raw
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
    else {
        return ChannelRequest::Error(
            id,
            "Binary channel must be an integer from 1 to 2^32-1.".into(),
        );
    };
    let opened = {
        let Ok(mut map) = channels.lock() else {
            return ChannelRequest::Error(id, "Binary channels unavailable.".into());
        };
        map.open(socket_conn_id, ch)
    };
    match opened {
        Ok(opened) => ChannelRequest::Opened {
            conn_id: opened.connection_id,
            sink: BinarySink::new(ch, bin_tx.clone()),
            guard: opened.opener.then(|| ChannelGuard {
                state: state.clone(),
                channels: channels.clone(),
                socket_conn_id: socket_conn_id.to_owned(),
                channel: ch,
            }),
        },
        Err(OpenError::TooMany) => ChannelRequest::Error(
            id,
            "Too many binary channels are open on this connection.".into(),
        ),
        Err(OpenError::InvalidChannel) => ChannelRequest::Error(
            id,
            "Binary channel must be an integer from 1 to 2^32-1.".into(),
        ),
    }
}

pub(crate) async fn run<D: Dispatch>(
    mut sink: Sink,
    mut source: Source,
    state: Arc<State<D>>,
    host: Arc<HostKeys>,
    hello: String,
    conn_id: String,
) {
    let Some(auth) = handshake(&mut sink, &mut source, &state, &host, &hello).await else {
        return;
    };
    let AuthenticatedSession {
        mut session,
        device,
        client_capabilities,
        is_token_auth,
    } = auth;
    let transcript_hash_b64 = session.transcript_hash_b64.clone();
    let mut bound = Some(device.id.clone());
    let channels = Arc::new(Mutex::new(BinaryChannels::default()));
    let (tx, mut rx) = mpsc::channel::<String>(STREAM_QUEUE_CAPACITY);
    let (bin_tx, mut bin_rx) = mpsc::channel::<Vec<u8>>(STREAM_QUEUE_CAPACITY);
    let mut streams = JoinSet::new();
    let mut last = Instant::now();
    let tick = Duration::from_secs(15);
    let mut heartbeat = interval_at(last + tick, tick);
    loop {
        let msg = tokio::select! {
            biased;
            _ = heartbeat.tick() => {
                if last.elapsed() >= tick * 3 { break; }
                Message::Ping(Default::default())
            }
            Some(line) = rx.recv() => match session.seal_text(&line) {
                Some(frame) => Message::text(frame),
                None => break,
            },
            Some(payload) = bin_rx.recv() => match session.seal_binary(&payload) {
                Some(frame) => Message::Binary(frame.into()),
                None => break,
            },
            frame = source.next() => {
                last = Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        let Some(plain) = session.open_text(text.as_str()) else { break };
                        while streams.try_join_next().is_some() {}
                        let (req_conn_id, binary_sink, guard) = match prepare_channel(
                            &plain,
                            &client_capabilities,
                            &state,
                            &channels,
                            &conn_id,
                            &bin_tx,
                        ) {
                            ChannelRequest::None => (conn_id.clone(), None, None),
                            ChannelRequest::Opened { conn_id, sink, guard } => {
                                (conn_id, Some(sink), guard)
                            }
                            ChannelRequest::Error(req_id, message) => {
                                let reply = error(&req_id, &state.id, RpcError::new("bad_request", message)).to_string();
                                if tx.try_send(reply).is_err() { break; }
                                continue;
                            }
                        };
                        let ctx = CallContext {
                            transcript_hash_b64: Some(transcript_hash_b64.clone()),
                            is_token_auth,
                            client_capabilities: client_capabilities.clone(),
                            ..Default::default()
                        };
                        match state
                            .request_ws_ext(
                                plain.as_bytes(),
                                Some(&mut bound),
                                Some(&device),
                                ctx,
                                binary_sink,
                                &tx,
                                &req_conn_id,
                                true,
                            )
                            .await
                        {
                            DispatchOutcome::Reply(reply) => {
                                drop(guard);
                                if tx.try_send(reply).is_err() { break; }
                            }
                            DispatchOutcome::Stream { id, rx: stream_rx } => {
                                let runtime_id = state.id.clone();
                                let tx = tx.clone();
                                streams.spawn(async move {
                                    let _guard = guard;
                                    ws::pump_stream(id, runtime_id, stream_rx, tx).await;
                                });
                            }
                        }
                        continue;
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        let Some(plain) = session.open_binary(&bytes) else { break };
                        let closed = {
                            let Ok(mut map) = channels.lock() else { break };
                            match map.route(&conn_id, &plain) {
                                Routed::NotChannel => {
                                    drop(map);
                                    state.dispatch.on_binary(&conn_id, &plain);
                                    None
                                }
                                Routed::Deliver { connection_id, payload } => {
                                    let owned_id = connection_id.to_owned();
                                    let owned_payload = payload.to_vec();
                                    drop(map);
                                    state.dispatch.on_binary(&owned_id, &owned_payload);
                                    None
                                }
                                Routed::Closed { connection_id } => Some(connection_id),
                                Routed::Dropped => None,
                            }
                        };
                        if let Some(ch_conn_id) = closed {
                            state.dispatch.on_connection_closed(&ch_conn_id);
                        }
                        continue;
                    }
                    Some(Ok(Message::Ping(b))) => Message::Pong(b),
                    Some(Ok(Message::Pong(_))) => continue,
                    _ => break,
                }
            }
        };
        if !send(&mut sink, msg).await {
            break;
        }
    }
    streams.abort_all();
    let closed_channels = channels
        .lock()
        .map(|mut map| map.close_socket(&conn_id))
        .unwrap_or_default();
    for ch_conn_id in closed_channels {
        state.dispatch.on_connection_closed(&ch_conn_id);
    }
    state.dispatch.on_connection_closed(&conn_id);
}
