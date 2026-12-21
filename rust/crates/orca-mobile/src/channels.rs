//! Binary channel frames and multiplexer (`runtime-binary-channel.ts`, `runtime-binary-channels.ts`).
use std::collections::HashMap;

pub const CAPABILITY: &str = "rpc.binary-channels.v1";
pub const REQUEST_FIELD: &str = "binaryChannel";
pub const HEADER_BYTES: usize = 8;
const KIND: u8 = 0x6d;
const VERSION: u8 = 1;
pub const MAX_CLIENT_PAYLOAD_BYTES: usize = 1024 * 1024 - 128 - HEADER_BYTES;
pub const MAX_HOST_PAYLOAD_BYTES: usize = 8 * 1024 * 1024 - 82 - HEADER_BYTES;
pub const MAX_OPEN_CHANNELS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Opcode {
    Data = 1,
    Close = 2,
}

#[derive(PartialEq, Eq, Debug)]
pub struct Frame<'a> {
    pub opcode: Opcode,
    pub channel: u32,
    pub payload: &'a [u8],
}

pub fn is_channel_kind(bytes: &[u8]) -> bool {
    bytes.first() == Some(&KIND)
}

/// Channel numbers run from 1 to 2^32-1.
pub fn encode(opcode: Opcode, channel: u32, payload: &[u8]) -> Option<Vec<u8>> {
    if channel == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
    out.extend_from_slice(&[KIND, VERSION, opcode as u8, 0]);
    out.extend_from_slice(&channel.to_le_bytes());
    out.extend_from_slice(payload);
    Some(out)
}

/// `None` for anything that is not a well-formed channel frame.
pub fn decode(bytes: &[u8]) -> Option<Frame<'_>> {
    if bytes.len() < HEADER_BYTES || bytes[0] != KIND || bytes[1] != VERSION || bytes[3] != 0 {
        return None;
    }
    let opcode = match bytes[2] {
        1 => Opcode::Data,
        2 => Opcode::Close,
        _ => return None,
    };
    let channel = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    (channel != 0).then_some(Frame {
        opcode,
        channel,
        payload: &bytes[HEADER_BYTES..],
    })
}

/// Wraps one channel's outbound payload; `None` when the payload exceeds the host limit.
pub fn wrap_outbound(channel: u32, payload: &[u8]) -> Option<Vec<u8>> {
    (payload.len() <= MAX_HOST_PAYLOAD_BYTES).then(|| encode(Opcode::Data, channel, payload))?
}

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    TooMany,
    InvalidChannel,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Opened {
    pub connection_id: String,
    /// True when this request opened the channel; only the opener releases it.
    pub opener: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Routed<'a> {
    /// Not a channel frame, or the socket never opened a channel: the socket's own handlers take it.
    NotChannel,
    /// Dropped: malformed, late, or for a closed channel.
    Dropped,
    Deliver {
        connection_id: &'a str,
        payload: &'a [u8],
    },
    Closed {
        connection_id: String,
    },
}

/// Per-socket channel tables. The caller aborts and releases each returned connection id.
#[derive(Default)]
pub struct BinaryChannels {
    by_socket: HashMap<String, HashMap<u32, String>>,
}

impl BinaryChannels {
    pub fn open(&mut self, socket: &str, channel: u32) -> Result<Opened, OpenError> {
        if channel == 0 {
            return Err(OpenError::InvalidChannel);
        }
        let table = self.by_socket.entry(socket.to_string()).or_default();
        if let Some(id) = table.get(&channel) {
            return Ok(Opened {
                connection_id: id.clone(),
                opener: false,
            });
        }
        if table.len() >= MAX_OPEN_CHANNELS {
            return Err(OpenError::TooMany);
        }
        let id = format!("{socket}#{channel}");
        table.insert(channel, id.clone());
        Ok(Opened {
            connection_id: id,
            opener: true,
        })
    }

    pub fn is_open(&self, socket: &str, channel: u32) -> bool {
        self.by_socket
            .get(socket)
            .is_some_and(|t| t.contains_key(&channel))
    }

    pub fn route<'a>(&'a mut self, socket: &str, bytes: &'a [u8]) -> Routed<'a> {
        if !self.by_socket.contains_key(socket) || !is_channel_kind(bytes) {
            return Routed::NotChannel;
        }
        let Some(frame) = decode(bytes) else {
            return Routed::Dropped;
        };
        if frame.opcode == Opcode::Close {
            return match self.close(socket, frame.channel) {
                Some(connection_id) => Routed::Closed { connection_id },
                None => Routed::Dropped,
            };
        }
        match self
            .by_socket
            .get(socket)
            .and_then(|t| t.get(&frame.channel))
        {
            Some(id) => Routed::Deliver {
                connection_id: id,
                payload: frame.payload,
            },
            None => Routed::Dropped,
        }
    }

    /// The socket keeps its (possibly empty) table so its late frames stay dropped.
    pub fn close(&mut self, socket: &str, channel: u32) -> Option<String> {
        self.by_socket.get_mut(socket)?.remove(&channel)
    }

    pub fn close_socket(&mut self, socket: &str) -> Vec<String> {
        self.by_socket
            .remove(socket)
            .map(|t| t.into_values().collect())
            .unwrap_or_default()
    }
}
