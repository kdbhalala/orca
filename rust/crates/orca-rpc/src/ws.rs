use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{Instant, interval_at, timeout},
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

pub async fn serve<D: Dispatch>(listener: TcpListener, state: Arc<State<D>>) {
    let mut clients = JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        while clients.try_join_next().is_some() {}
        if clients.len() < 128 {
            clients.spawn(connection(stream, state.clone()));
        }
    }
}

pub(crate) async fn pump_stream(
    id: String,
    runtime_id: String,
    mut rx: mpsc::Receiver<Value>,
    out: mpsc::Sender<String>,
) {
    let mut saw_end = false;
    let mut lossless = false;
    while let Some(item) = rx.recv().await {
        if item.get("type").and_then(Value::as_str) == Some("end") {
            saw_end = true;
        }
        let item_is_chat = item["type"]
            .as_str()
            .is_some_and(|t| t.starts_with("chat."));
        let line = stream_frame(&id, &runtime_id, item);
        if line.len() > 4 * MAX {
            let err = error(
                &id,
                &runtime_id,
                RpcError::new("reply_too_large", "Stream frame exceeds the maximum size"),
            )
            .to_string();
            let _ = out.try_send(err);
            return;
        }
        // Chat streams replay from a bounded log, so they wait for the client. Half of the queue
        // stays free for replies.
        lossless |= item_is_chat;
        if lossless {
            let Ok(mut slots) = out.reserve_many(out.max_capacity() / 2).await else {
                return;
            };
            if let Some(slot) = slots.next() {
                slot.send(line);
            }
        // Slow-consumer eviction: drop only this lagging stream instead of stalling or buffering unboundedly.
        } else if out.try_send(line).is_err() {
            return;
        }
    }
    if !saw_end {
        let _ = out.try_send(stream_frame(&id, &runtime_id, json!({"type": "end"})));
    }
}

async fn connection<D: Dispatch>(stream: TcpStream, state: Arc<State<D>>) {
    let _ = stream.set_nodelay(true);
    let deadline = Instant::now() + Duration::from_secs(10);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX))
        .max_frame_size(Some(MAX))
        .read_buffer_size(8192)
        .write_buffer_size(0);
    let Ok(Ok(socket)) =
        tokio::time::timeout_at(deadline, accept_async_with_config(stream, Some(config))).await
    else {
        return;
    };
    let conn_id = uuid::Uuid::new_v4().to_string();
    let (mut sink, mut source) = socket.split();
    let (tx, mut rx) = mpsc::channel::<String>(STREAM_QUEUE_CAPACITY);
    let mut streams = JoinSet::new();
    let mut bound = None;
    let mut last = Instant::now();
    let tick = Duration::from_secs(15);
    let mut heartbeat = interval_at(last + tick, tick);

    loop {
        let msg = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline), if bound.is_none() => break,
            _ = heartbeat.tick() => {
                if last.elapsed() >= tick * 3 {
                    break;
                }
                Message::Ping(Default::default())
            }
            Some(line) = rx.recv() => Message::text(line),
            frame = source.next() => {
                last = Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        if bound.is_none()
                            && let Some(host) = state.mobile.clone()
                            && crate::e2ee::is_hello(text.as_str())
                        {
                            streams.abort_all();
                            crate::e2ee::run(sink, source, state.clone(), host, text.to_string(), conn_id.clone()).await;
                            return;
                        }
                        while streams.try_join_next().is_some() {}
                        match state
                            .request_ws(text.as_bytes(), Some(&mut bound), &tx, &conn_id, false)
                            .await
                        {
                            DispatchOutcome::Reply(reply) => {
                                if tx.try_send(reply).is_err() {
                                    break;
                                }
                            }
                            DispatchOutcome::Stream { id, rx: stream_rx } => {
                                streams.spawn(pump_stream(
                                    id,
                                    state.id.clone(),
                                    stream_rx,
                                    tx.clone(),
                                ));
                            }
                        }
                        continue;
                    }
                    Some(Ok(Message::Ping(b))) => Message::Pong(b),
                    Some(Ok(Message::Pong(_))) => continue,
                    _ => break,
                }
            }
        };
        if !matches!(
            timeout(Duration::from_secs(5), sink.send(msg)).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
    streams.abort_all();
    state.dispatch.on_connection_closed(&conn_id);
}
