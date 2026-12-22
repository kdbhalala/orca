use super::*;
use orca_rpc::desktop::{self as wire, Opcode, terminal_stream};
use std::io;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

pub(super) async fn serve(
    host: &Orcad,
    mut p: Value,
    r: impl AsyncRead + Unpin,
    mut w: impl AsyncWrite + Unpin,
    reply: impl FnOnce(Value) -> String,
) -> Result<(), RpcError> {
    if p["runtimeId"] != host.runtime_id || p["protocol"] != wire::VERSION {
        return Err(RpcError::new(
            "incompatible",
            "Daemon changed or protocol mismatch",
        ));
    }
    let sessions = &host.sessions;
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
        sessions.create(opts, SCROLLBACK).await.map_err(failure)?
    };
    let Ok(attachment) = sessions.attach(id, None).await else {
        return Err(RpcError::new("gone", "Terminal closed"));
    };
    let pid = sessions.pid(id).await.map_err(failure)?;
    if w.write_all(reply(json!({"session":id,"pid":pid,"protocol":wire::VERSION})).as_bytes())
        .await
        .is_ok()
    {
        tokio::select! {_ = input(sessions,id,r)=>{},_ = output(sessions,id,attachment,w)=>{}}
    }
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
            Opcode::Unsubscribe if f.payload == b"kill" || f.payload == b"retire" => {
                return s.retire(id, f.payload == b"retire").await.ok();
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
        let snap = std::mem::take(&mut a.snapshot.snapshot_ansi);
        let size = json!({"cols":a.snapshot.cols,"rows":a.snapshot.rows}).to_string();
        wire::send(&mut w, Opcode::SnapshotStart, seq, size.as_bytes()).await?;
        seq += 1;
        for chunk in snap
            .as_bytes()
            .chunks(terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES)
        {
            wire::send(&mut w, Opcode::SnapshotChunk, seq, chunk).await?;
            seq += 1;
        }
        drop(snap);
        wire::send(&mut w, Opcode::SnapshotEnd, seq, &[]).await?;
        loop {
            seq += 1;
            match a.recv().await {
                Ok(Some(Frame::Output { bytes, .. })) => {
                    wire::send(&mut w, Opcode::Output, seq, &bytes).await?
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
