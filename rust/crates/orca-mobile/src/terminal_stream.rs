//! Binary terminal stream framing (`terminal-stream-protocol.ts`).
//! Wire format: `[0x74, 1, opcode, flags, streamId(u32le), seqHigh(u32le), seqLow(u32le), ...payload]`.
pub const KIND: u8 = 0x74;
pub const VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 16;
pub const MAX_SNAPSHOT_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Opcode {
    Output = 1,
    SnapshotStart = 2,
    SnapshotChunk = 3,
    SnapshotEnd = 4,
    Resized = 5,
    Error = 6,
    Input = 7,
    Resize = 8,
    Subscribe = 9,
    Unsubscribe = 10,
    SnapshotRequest = 11,
    Metadata = 12,
    Ack = 13,
    ClaimViewport = 14,
    OutputSpan = 15,
    SetOutputPaused = 16,
    WriteUnavailable = 17,
    InputAck = 18,
    PausedOutputDropped = 19,
    SetOutputCadence = 20,
}

impl Opcode {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Output,
            2 => Self::SnapshotStart,
            3 => Self::SnapshotChunk,
            4 => Self::SnapshotEnd,
            5 => Self::Resized,
            6 => Self::Error,
            7 => Self::Input,
            8 => Self::Resize,
            9 => Self::Subscribe,
            10 => Self::Unsubscribe,
            11 => Self::SnapshotRequest,
            12 => Self::Metadata,
            13 => Self::Ack,
            14 => Self::ClaimViewport,
            15 => Self::OutputSpan,
            16 => Self::SetOutputPaused,
            17 => Self::WriteUnavailable,
            18 => Self::InputAck,
            19 => Self::PausedOutputDropped,
            20 => Self::SetOutputCadence,
            _ => return None,
        })
    }
}

#[derive(PartialEq, Eq, Debug)]
pub struct Frame<'a> {
    pub opcode: Opcode,
    pub flags: u8,
    pub stream_id: u32,
    pub seq: u64,
    pub payload: &'a [u8],
}

pub fn encode(opcode: Opcode, stream_id: u32, seq: u64, flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
    let seq_high = (seq >> 32) as u32;
    let seq_low = (seq & 0xffff_ffff) as u32;
    out.extend_from_slice(&[KIND, VERSION, opcode as u8, flags]);
    out.extend_from_slice(&stream_id.to_le_bytes());
    out.extend_from_slice(&seq_high.to_le_bytes());
    out.extend_from_slice(&seq_low.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn decode(bytes: &[u8]) -> Option<Frame<'_>> {
    if bytes.len() < HEADER_BYTES || bytes[0] != KIND || bytes[1] != VERSION {
        return None;
    }
    let opcode = Opcode::from_u8(bytes[2])?;
    let flags = bytes[3];
    let stream_id = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let seq_high = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as u64;
    let seq_low = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as u64;
    Some(Frame {
        opcode,
        flags,
        stream_id,
        seq: (seq_high << 32) | seq_low,
        payload: &bytes[HEADER_BYTES..],
    })
}

/// Splits UTF-8 text into chunks up to `max_bytes` without splitting a multi-byte character.
pub fn chunk_utf8(text: &str, max_bytes: usize) -> Vec<&[u8]> {
    if text.is_empty() || max_bytes == 0 {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        let mut end = (start + max_bytes).min(bytes.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = (start + 1).min(bytes.len());
            while end < bytes.len() && !text.is_char_boundary(end) {
                end += 1;
            }
        }
        chunks.push(&bytes[start..end]);
        start = end;
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip_matches_ts_header_layout() {
        let seq = (0x0102_0304u64 << 32) | 0x0506_0708;
        let encoded = encode(Opcode::Output, 42, seq, 1, b"hello");
        assert_eq!(encoded[0], 0x74);
        assert_eq!(encoded[1], 1);
        assert_eq!(encoded[2], Opcode::Output as u8);
        assert_eq!(encoded[3], 1);
        assert_eq!(&encoded[4..8], &42u32.to_le_bytes());
        assert_eq!(&encoded[8..12], &0x0102_0304u32.to_le_bytes());
        assert_eq!(&encoded[12..16], &0x0506_0708u32.to_le_bytes());
        let decoded = decode(&encoded).expect("decode");
        assert_eq!(decoded.opcode, Opcode::Output);
        assert_eq!(decoded.stream_id, 42);
        assert_eq!(decoded.seq, seq);
        assert_eq!(decoded.flags, 1);
        assert_eq!(decoded.payload, b"hello");
    }

    #[test]
    fn chunk_utf8_preserves_multibyte_boundaries() {
        let s = "a🚀b🚀c";
        let chunks = chunk_utf8(s, 4);
        let joined: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
        assert_eq!(joined, s.as_bytes());
        for c in chunks {
            assert!(std::str::from_utf8(c).is_ok());
        }
    }
}
