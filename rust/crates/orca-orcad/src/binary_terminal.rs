//! Binary terminal stream pump (`terminal-subscribe-binary.ts`) over an `orca_rpc::BinarySink`.
use orca_daemon::{Attachment, Frame, SessionId};
use orca_mobile::terminal_stream::{self, MAX_SNAPSHOT_CHUNK_BYTES, Opcode as TermOpcode};
use orca_rpc::BinarySink;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};

pub(crate) struct BinaryStreamArgs<S> {
    pub attachment: Attachment,
    pub sink: BinarySink,
    pub stream_id: u32,
    pub session_id: SessionId,
    pub initial_mode: String,
    pub modes: Arc<Mutex<HashMap<SessionId, String>>>,
    pub bin_streams: Arc<Mutex<HashMap<String, (u32, SessionId)>>>,
    pub sub_id: String,
    pub owner_conn: String,
    pub owner_req: String,
    pub cancel_rx: oneshot::Receiver<()>,
    pub tx: mpsc::Sender<Value>,
    pub release_sub: S,
}

pub(crate) fn handle_input(
    bin_streams: &Mutex<HashMap<String, (u32, SessionId)>>,
    sessions: &orca_daemon::Registry,
    connection_id: &str,
    payload: &[u8],
) {
    let Some(&(stream_id, session_id)) = bin_streams
        .lock()
        .ok()
        .as_ref()
        .and_then(|m| m.get(connection_id))
    else {
        return;
    };
    let Some(frame) = terminal_stream::decode(payload) else {
        return;
    };
    if frame.stream_id != stream_id {
        return;
    }
    let sessions = sessions.clone();
    match frame.opcode {
        TermOpcode::Input if !frame.payload.is_empty() => {
            let bytes = frame.payload.to_vec();
            tokio::spawn(async move {
                let _ = sessions.write(session_id, bytes).await;
            });
        }
        TermOpcode::Resize => {
            if let Ok(v) = serde_json::from_slice::<Value>(frame.payload)
                && let (Some(cols), Some(rows)) = (
                    v["cols"].as_u64().and_then(|n| u16::try_from(n).ok()),
                    v["rows"].as_u64().and_then(|n| u16::try_from(n).ok()),
                )
            {
                tokio::spawn(async move {
                    let _ = sessions.resize(session_id, cols, rows).await;
                });
            }
        }
        _ => {}
    }
}

fn current_mode(modes: &Mutex<HashMap<SessionId, String>>, id: SessionId) -> String {
    modes
        .lock()
        .ok()
        .and_then(|m| m.get(&id).cloned())
        .unwrap_or_else(|| "auto".into())
}

pub(crate) fn spawn<S>(mut args: BinaryStreamArgs<S>)
where
    S: FnOnce(&str, &str, &str) + Send + 'static,
{
    let (cols, rows) = (args.attachment.snapshot.cols, args.attachment.snapshot.rows);
    let _ = args.tx.try_send(json!({
        "type": "subscribed", "streamId": args.stream_id, "lines": [], "truncated": false,
        "cols": cols, "rows": rows, "displayMode": args.initial_mode,
    }));
    let stream_id = args.stream_id;
    let sink = args.sink;
    let mut cursor = 0u64;
    let mut send = move |op: TermOpcode, payload: &[u8]| -> bool {
        let seq = cursor;
        cursor = cursor.wrapping_add(1);
        sink.send(&terminal_stream::encode(op, stream_id, seq, 0, payload))
    };
    let start = json!({
        "kind": "scrollback", "cols": cols, "rows": rows,
        "displayMode": args.initial_mode, "truncated": false, "truncatedByByteBudget": false,
    });
    let ok = send(TermOpcode::SnapshotStart, start.to_string().as_bytes())
        && terminal_stream::chunk_utf8(
            &args.attachment.snapshot.snapshot_ansi,
            MAX_SNAPSHOT_CHUNK_BYTES,
        )
        .into_iter()
        .all(|chunk| send(TermOpcode::SnapshotChunk, chunk))
        && send(TermOpcode::SnapshotEnd, &[]);
    tokio::spawn(async move {
        if ok {
            loop {
                tokio::select! {
                    _ = args.tx.closed() => break,
                    _ = &mut args.cancel_rx => break,
                    frame = args.attachment.recv() => match frame {
                        Ok(Some(Frame::Output { bytes, .. })) => {
                            if !send(TermOpcode::Output, &bytes) { break; }
                        }
                        Ok(Some(Frame::Resized { cols, rows })) => {
                            let payload = json!({
                                "cols": cols, "rows": rows,
                                "displayMode": current_mode(&args.modes, args.session_id),
                                "reason": "apply-layout",
                            });
                            if !send(TermOpcode::Resized, payload.to_string().as_bytes()) { break; }
                        }
                        Ok(Some(Frame::Exit(_))) | Ok(None) | Err(_) => break,
                    }
                }
            }
        }
        args.attachment.detach();
        if let Ok(mut map) = args.bin_streams.lock() {
            map.remove(&args.owner_conn);
        }
        (args.release_sub)(&args.sub_id, &args.owner_conn, &args.owner_req);
        let _ = args.tx.try_send(json!({"type": "end"}));
    });
}
