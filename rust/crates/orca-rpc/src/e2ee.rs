//! Direct-socket E2EE v2 transport: hello/ready, token auth, then sealed RPC text frames.
use super::*;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use orca_mobile::desktop::{HostKeys, Session, error_message};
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

/// Returns the authenticated device token, or `None` after closing the exchange.
async fn handshake<D: Dispatch>(
    sink: &mut Sink,
    source: &mut Source,
    state: &State<D>,
    host: &HostKeys,
    hello: &str,
) -> Option<(Session, String, String)> {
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
    let token = session
        .open_text(frame.as_str())
        .and_then(|plain| session.parse_auth(&plain))
        .map(|a| a.device_token);
    let Some(token) = token else {
        send_sealed(sink, &mut session, &error_message("bad_auth")).await;
        return None;
    };
    match state.devices.authenticate(&token) {
        Some(device) if device.scope == Scope::Mobile => {
            let reply = session.authenticated_message();
            send_sealed(sink, &mut session, &reply)
                .await
                .then_some(())?;
            Some((session, token, device.id))
        }
        _ => {
            send_sealed(sink, &mut session, &error_message("unauthorized")).await;
            None
        }
    }
}

fn with_token(text: &str, token: &str) -> Vec<u8> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(mut map)) => {
            if map
                .get("deviceToken")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                map.insert("deviceToken".into(), json!(token));
            }
            Value::Object(map).to_string().into_bytes()
        }
        _ => text.as_bytes().to_vec(),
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
    let Some((mut session, token, device_id)) =
        handshake(&mut sink, &mut source, &state, &host, &hello).await
    else {
        return;
    };
    let mut bound = Some(device_id);
    let (tx, mut rx) = mpsc::channel::<String>(STREAM_QUEUE_CAPACITY);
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
            frame = source.next() => {
                last = Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        let Some(plain) = session.open_text(text.as_str()) else { break };
                        while streams.try_join_next().is_some() {}
                        let request = with_token(&plain, &token);
                        match state.request_ws(&request, Some(&mut bound), &tx, &conn_id, true).await {
                            DispatchOutcome::Reply(reply) => {
                                if tx.try_send(reply).is_err() { break; }
                            }
                            DispatchOutcome::Stream { id, rx: stream_rx } => {
                                streams.spawn(ws::pump_stream(id, state.id.clone(), stream_rx, tx.clone()));
                            }
                        }
                        continue;
                    }
                    // ponytail: no binary stream producer in orcad yet; frames must still authenticate.
                    Some(Ok(Message::Binary(bytes))) => {
                        if session.open_binary(&bytes).is_none() { break; }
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
    state.dispatch.on_connection_closed(&conn_id);
}
