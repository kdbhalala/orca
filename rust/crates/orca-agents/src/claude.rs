//! Bounded Claude stream-json transport. Never log records or rejection prefixes.
use serde_json::Value;
use std::io::{self, Write};
use tokio::io::{AsyncWrite, AsyncWriteExt};

pub const MAX_LINE: usize = 8 * 1024 * 1024;
const PREFIX: usize = 64 * 1024;

#[derive(PartialEq)]
pub enum Record {
    Message(Value),
    Oversized { prefix: Vec<u8> },
}

#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
    skipping: bool,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(Record)) {
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            let end = piece.strip_suffix(b"\n");
            let data = end.unwrap_or(piece);
            if !self.skipping {
                if data.len() > MAX_LINE - self.pending.len() {
                    self.pending.truncate(PREFIX);
                    self.pending
                        .extend_from_slice(&data[..data.len().min(PREFIX - self.pending.len())]);
                    self.pending.shrink_to_fit();
                    self.skipping = true;
                } else if end.is_some() && self.pending.is_empty() {
                    parse(data, &mut emit);
                    continue;
                } else {
                    self.pending.extend_from_slice(data);
                }
            }
            if end.is_some() {
                self.finish(&mut emit);
            }
        }
    }

    /// Flush an unterminated record at EOF.
    pub fn finish(&mut self, mut emit: impl FnMut(Record)) {
        if std::mem::take(&mut self.skipping) {
            emit(Record::Oversized {
                prefix: std::mem::take(&mut self.pending),
            });
        } else {
            parse(&self.pending, &mut emit);
            self.pending.clear();
            if self.pending.capacity() > PREFIX {
                self.pending = Vec::new();
            }
        }
    }
}

fn parse(bytes: &[u8], emit: &mut impl FnMut(Record)) {
    if let Ok(value @ Value::Object(_)) = serde_json::from_slice(bytes) {
        emit(Record::Message(value));
    }
}

struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_LINE - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Claude message exceeds line limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serialize before touching the pipe. Discard the pipe on partial write or cancellation.
pub async fn send(pipe: &mut (impl AsyncWrite + Unpin), message: &Value) -> io::Result<()> {
    if !message.is_object() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected Claude object",
        ));
    }
    let mut line = Limited(Vec::new());
    serde_json::to_writer(&mut line, message)?;
    pipe.write_all(&line.0).await?;
    pipe.write_all(b"\n").await?;
    pipe.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn oversized_record_cannot_inject_a_frame_or_hide_the_next_one() {
        let mut decoder = Decoder::default();
        let mut records = Vec::new();
        let mut collect = |record| records.push(record);
        for _ in 0..256 {
            decoder.feed(&[b'x'; PREFIX], &mut collect);
        }
        decoder.feed(b"{}\n\nnoise\n", &mut collect);
        let expected = json!({"type":"future","extra":"🦀"});
        let mut wire = Vec::new();
        assert!(
            send(&mut wire, &json!({"data":"x".repeat(MAX_LINE)}))
                .await
                .is_err()
        );
        assert!(wire.is_empty());
        send(&mut wire, &expected).await.unwrap();
        for byte in wire {
            decoder.feed(&[byte], &mut collect);
        }
        assert!(
            records
                == [
                    Record::Oversized {
                        prefix: vec![b'x'; PREFIX]
                    },
                    Record::Message(expected)
                ]
        );
    }
}

mod process;
pub use process::{Error, Launch, Mode};
mod session;
pub use session::{Answer, Event, Image, Session};
mod sessions;
pub use sessions::{Listed, Sessions, Tap};
pub mod events;
mod log;
pub use events::{ChatEvent, Translated, Translator};
pub use log::{Log, Read, Snapshot};
