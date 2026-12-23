use super::*;
use orca_rpc::desktop::{self as wire, Opcode, terminal_stream};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast::error::RecvError;

pub(super) async fn serve(
    host: &Orcad,
    mut p: Value,
    mut r: impl AsyncRead + Unpin,
    mut w: impl AsyncWrite + Unpin,
    reply: impl FnOnce(Value) -> String,
) -> Result<(), RpcError> {
    if p["runtimeId"] != host.runtime_id || p["protocol"] != wire::VERSION {
        return Err(RpcError::new(
            "incompatible",
            "Daemon changed or protocol mismatch",
        ));
    }
    if p["watchSettings"] == true {
        // Subscribed before the reply, so no write between them is missed.
        let mut changes = host.settings_changed.subscribe();
        let _ = w
            .write_all(reply(json!({"protocol":wire::VERSION})).as_bytes())
            .await;
        let mut eof = [0; 1];
        loop {
            tokio::select! {
                change = changes.recv() => {
                    if matches!(change, Err(RecvError::Closed)) || w.write_all(b"\n").await.is_err() {
                        break;
                    }
                }
                _ = r.read(&mut eof) => break,
            }
        }
        return Ok(());
    }
    let sessions = &host.sessions;
    if let Some(keep) = p["keepDesktop"].as_array() {
        let keep = keep
            .iter()
            .map(Value::as_u64)
            .collect::<Option<std::collections::HashSet<_>>>()
            .ok_or_else(|| RpcError::new("invalid_argument", "Invalid session list"))?;
        for id in sessions.desktop_ids().await {
            if !keep.contains(&id) {
                let registry = sessions.clone();
                // Not awaited: a slow exit must not spend the client's shared timeout.
                tokio::spawn(async move {
                    let _ = registry.retire(id, false).await;
                });
            }
        }
        let _ = w
            .write_all(reply(json!({"protocol":wire::VERSION})).as_bytes())
            .await;
        return Ok(());
    }
    let creating = p["session"].is_null();
    let id = if let Some(id) = p["session"].as_u64() {
        id
    } else if p["probe"] == true {
        let _ = w
            .write_all(reply(json!({"protocol":wire::VERSION})).as_bytes())
            .await;
        return Ok(());
    } else {
        let opts: PtyOptions = serde_json::from_value(p["options"].take())
            .map_err(|_| RpcError::new("invalid_argument", "Invalid local terminal options"))?;
        let history = p["history"]
            .as_u64()
            .unwrap_or(SCROLLBACK as u64)
            .clamp(1000, 50000) as usize;
        sessions.create(opts, history).await.map_err(failure)?
    };
    if !creating && let Some(agent) = p["retireAgent"].as_bool() {
        sessions.retire(id, !agent).await.map_err(failure)?;
        let _ = w
            .write_all(reply(json!({"protocol":wire::VERSION})).as_bytes())
            .await;
        return Ok(());
    }
    let opened = tokio::time::timeout(Duration::from_secs(3), async {
        let a = sessions.attach(id, None).await.ok()?;
        let pid = sessions.pid(id).await.ok()?;
        let pane = sessions.pane_key(id).await.ok()?;
        w.write_all(
            reply(
                json!({"session":id,"pid":pid,"paneKey":pane.as_deref(),"protocol":wire::VERSION}),
            )
            .as_bytes(),
        )
        .await
        .ok()?;
        if creating {
            let mut buf = vec![];
            wire::read(&mut r, &mut buf).await.ok()?;
            if terminal_stream::decode(&buf)?.opcode != Opcode::Ack {
                return None;
            }
            sessions.claim_desktop(id).await.ok()?;
        }
        Some(a)
    })
    .await;
    let Ok(Some(attachment)) = opened else {
        if creating {
            let _ = sessions.retire(id, false).await;
            return Ok(());
        }
        return Err(RpcError::new("gone", "Terminal closed"));
    };
    tokio::select! {_ = input(sessions,id,r)=>{},_ = output(sessions,id,attachment,w)=>{}}
    Ok(())
}

async fn input(s: &Registry, id: u64, mut r: impl AsyncRead + Unpin) -> Option<()> {
    let mut b = vec![];
    loop {
        wire::read(&mut r, &mut b).await.ok()?;
        let f = terminal_stream::decode(&b)?;
        match f.opcode {
            Opcode::Input => s.write(id, f.payload.to_vec()).await.ok()?,
            Opcode::Resize => {
                let size: Value = serde_json::from_slice(f.payload).ok()?;
                s.resize(
                    id,
                    dimension(&size, "cols", 80).ok()?,
                    dimension(&size, "rows", 24).ok()?,
                )
                .await
                .ok()?;
            }
            _ => return None,
        }
    }
}
async fn output(
    s: &Registry,
    id: u64,
    mut a: orca_daemon::Attachment,
    mut w: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let mut seq = 0;
    loop {
        let snap = &mut a.snapshot;
        let size =
            json!({"cols":snap.cols,"rows":snap.rows,"cwd":snap.cwd,"title":snap.last_title,"workingSince":a.working_since})
                .to_string();
        wire::send(&mut w, Opcode::SnapshotStart, seq, size.as_bytes()).await?;
        seq += 1;
        for part in [
            &mut snap.scrollback_ansi,
            &mut snap.rehydrate_sequences,
            &mut snap.snapshot_ansi,
            snap.pending_escape_tail_ansi.get_or_insert_default(),
        ] {
            for chunk in std::mem::take(part)
                .as_bytes()
                .chunks(terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES)
            {
                wire::send(&mut w, Opcode::SnapshotChunk, seq, chunk).await?;
                seq += 1;
            }
        }
        wire::send(&mut w, Opcode::SnapshotEnd, seq, &[]).await?;
        loop {
            seq += 1;
            match a.recv().await {
                Ok(Some(Frame::Output { bytes, .. })) => {
                    for (i, chunk) in bytes
                        .chunks(terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES)
                        .enumerate()
                    {
                        if i > 0 {
                            seq += 1;
                        }
                        wire::send(&mut w, Opcode::Output, seq, chunk).await?;
                    }
                }
                Ok(Some(Frame::Resized { cols, rows })) => {
                    wire::send(
                        &mut w,
                        Opcode::Resized,
                        seq,
                        json!({"cols":cols,"rows":rows}).to_string().as_bytes(),
                    )
                    .await?
                }
                Ok(Some(Frame::Exit(exit))) => {
                    return wire::send(
                        &mut w,
                        Opcode::Metadata,
                        seq,
                        json!({"exitCode":exit.code}).to_string().as_bytes(),
                    )
                    .await;
                }
                Err(DaemonError::Lagged) => {
                    a = s.attach(id, None).await.map_err(io::Error::other)?;
                    break;
                }
                _ => return Ok(()),
            }
        }
    }
}
