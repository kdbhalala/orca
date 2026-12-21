//! pty-bridge-v1 over split Unix streams, named pipes or child stdio.
//! Keep one reader per connection. Dropping a partially read frame closes the protocol.
use crate::PtyOptions;
use serde_json::{Value, json};
use std::io::{self, Error, ErrorKind};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

// The native host is binary-only. Compile its framing contract directly.
pub mod wire {
    include!("../../../../native/orca-terminal-host/src/wire.rs");
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Json(Value),
    Data {
        pty_id: u32,
        foreground_group: i32,
        bytes: Vec<u8>,
    },
}

pub async fn read_event(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Event>> {
    let mut header = [0; 5];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let [a, b, c, d, kind] = header;
    let len = u32::from_be_bytes([a, b, c, d]) as usize;
    if len > wire::MAX_FRAME_PAYLOAD_BYTES {
        return Err(Error::new(ErrorKind::InvalidData, "oversized host event"));
    }
    match kind {
        wire::KIND_EVT_JSON => {
            let mut buf = vec![0; len];
            reader.read_exact(&mut buf).await?;
            Ok(Some(Event::Json(serde_json::from_slice(&buf)?)))
        }
        wire::KIND_EVT_DATA if len >= 8 => {
            let pty_id = reader.read_u32().await?;
            let foreground_group = reader.read_i32().await?;
            let mut bytes = vec![0; len - 8];
            reader.read_exact(&mut bytes).await?;
            Ok(Some(Event::Data {
                pty_id,
                foreground_group,
                bytes,
            }))
        }
        _ => Err(Error::new(ErrorKind::InvalidData, "invalid host event")),
    }
}

pub struct Commands<W>(pub W);
impl<W: AsyncWrite + Unpin> Commands<W> {
    async fn frame(&mut self, kind: u8, prefix: &[u8], bytes: &[u8]) -> io::Result<()> {
        let len = prefix.len().saturating_add(bytes.len());
        if len > wire::MAX_FRAME_PAYLOAD_BYTES {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "oversized host command",
            ));
        }
        self.0.write_u32(len as u32).await?;
        self.0.write_u8(kind).await?;
        self.0.write_all(prefix).await?;
        self.0.write_all(bytes).await?;
        self.0.flush().await
    }

    /// Includes hello, claimController and resumeStream for detached owners.
    pub async fn command(&mut self, value: Value) -> io::Result<()> {
        self.frame(wire::KIND_CMD_JSON, &[], &serde_json::to_vec(&value)?)
            .await
    }

    pub async fn spawn(&mut self, id: u64, pty_id: u32, opts: &PtyOptions) -> io::Result<()> {
        let cwd = opts
            .cwd
            .to_str()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "non-UTF8 cwd"))?;
        let env: Vec<_> = opts.env.iter().collect();
        self.command(
            json!({"id":id,"op":"spawn","ptyId":pty_id,"file":opts.shell_path,
            "args":opts.shell_args,"cwd":cwd,"env":env,"cols":opts.cols,"rows":opts.rows}),
        )
        .await
    }

    pub async fn resize(&mut self, id: u64, pty_id: u32, cols: u16, rows: u16) -> io::Result<()> {
        self.command(json!({"op":"resize","id":id,"ptyId":pty_id,"rows":rows,"cols":cols}))
            .await
    }

    pub async fn kill(&mut self, id: u64, pty_id: u32) -> io::Result<()> {
        self.command(json!({"op":"kill","id":id,"ptyId":pty_id}))
            .await
    }

    pub async fn write(
        &mut self,
        pty_id: u32,
        expected_group: Option<i32>,
        bytes: &[u8],
    ) -> io::Result<()> {
        if let Some(group) = expected_group {
            let mut prefix = [0; 8];
            prefix[..4].copy_from_slice(&pty_id.to_be_bytes());
            prefix[4..].copy_from_slice(&group.to_be_bytes());
            self.frame(wire::KIND_CMD_FENCED_WRITE, &prefix, bytes)
                .await
        } else {
            self.frame(wire::KIND_CMD_WRITE, &pty_id.to_be_bytes(), bytes)
                .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn host_frames_interoperate() {
        let mut bytes = Vec::new();
        wire::write_data_frame(&mut bytes, 71, -1, b"x").expect("data");
        assert_eq!(
            read_event(&mut bytes.as_slice()).await.expect("read"),
            Some(Event::Data {
                pty_id: 71,
                foreground_group: -1,
                bytes: vec![b'x']
            })
        );
        let mut commands = Commands(Vec::new());
        commands.write(71, Some(11), b"x").await.expect("write");
        assert_eq!(commands.0, [0, 0, 0, 9, 3, 0, 0, 0, 71, 0, 0, 0, 11, b'x']);
    }
}
