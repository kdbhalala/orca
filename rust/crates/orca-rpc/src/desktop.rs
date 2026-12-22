pub use orca_mobile::terminal_stream::{self, Opcode};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
pub const METHOD: &str = "terminal.localStream";
pub const VERSION: u32 = 1;
pub const LIMIT: usize = terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES + terminal_stream::HEADER_BYTES;

pub async fn read(r: &mut (impl AsyncRead + Unpin), buf: &mut Vec<u8>) -> io::Result<()> {
    let len = r.read_u32().await? as usize;
    if !(terminal_stream::HEADER_BYTES..=LIMIT).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    buf.resize(len, 0);
    r.read_exact(buf).await?;
    if !terminal_stream::decode(buf).is_some_and(|f| f.stream_id == 1) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
pub async fn send(
    w: &mut (impl AsyncWrite + Unpin),
    op: Opcode,
    seq: u64,
    data: &[u8],
) -> io::Result<()> {
    if data.len() > terminal_stream::MAX_SNAPSHOT_CHUNK_BYTES {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if data.len() >= 4096 {
        let header = terminal_stream::encode(op, 1, seq, 0, &[]);
        let mut prefix = [0; 4 + terminal_stream::HEADER_BYTES];
        prefix[..4].copy_from_slice(&((header.len() + data.len()) as u32).to_be_bytes());
        prefix[4..].copy_from_slice(&header);
        w.write_all(&prefix).await?;
        return w.write_all(data).await;
    }
    let frame = terminal_stream::encode(op, 1, seq, 0, data);
    w.write_u32(frame.len() as u32).await?;
    w.write_all(&frame).await
}
