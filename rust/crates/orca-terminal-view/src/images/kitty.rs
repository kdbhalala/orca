//! Kitty graphics protocol parser (`APC G <key=val,...>;<base64> ST`).
//! Supports direct PNG (`f=100`), raw RGBA (`f=32`), raw RGB (`f=24`),
//! zlib compression (`o=z`), chunked transmissions (`m=1`/`m=0`), and delete (`a=d`).

use std::io::Read as _;

use flate2::read::ZlibDecoder;

use super::{
    DecodedImage, ImageError, ImageLimits, ImageProtocol, ImageSizeHint, decode_base64_bounded,
    decode_png,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyAction {
    Transmit,
    TransmitAndDisplay,
    Put,
    Delete,
    Query,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KittyDelete {
    All,
    ById(u64),
}

#[derive(Clone, Debug)]
pub struct KittyParams {
    pub action: KittyAction,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub image_id: Option<u64>,
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    pub compressed: bool,
    pub more_chunks: bool,
    pub delete_target: KittyDelete,
}

impl Default for KittyParams {
    fn default() -> Self {
        Self {
            action: KittyAction::TransmitAndDisplay,
            format: 32,
            width: 0,
            height: 0,
            image_id: None,
            cols: None,
            rows: None,
            compressed: false,
            more_chunks: false,
            delete_target: KittyDelete::All,
        }
    }
}

#[derive(Clone, Debug)]
pub enum KittyResult {
    Image {
        id: Option<u64>,
        image: DecodedImage,
        display: bool,
        size_hint: ImageSizeHint,
    },
    Delete(KittyDelete),
    PendingChunk,
    Ignored,
}

/// Stateful chunk assembler for Kitty graphics APC payloads.
#[derive(Debug, Default)]
pub struct KittyAssembler {
    pending_params: Option<KittyParams>,
    pending_b64: Vec<u8>,
}

impl KittyAssembler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.pending_params = None;
        self.pending_b64.clear();
    }

    /// Process the body of a Kitty APC sequence (everything after `ESC _ G` up to `ESC \`).
    pub fn feed(&mut self, body: &[u8], limits: &ImageLimits) -> Result<KittyResult, ImageError> {
        let (ctrl_bytes, payload_bytes) = match body.iter().position(|&b| b == b';') {
            Some(semi) => (&body[..semi], &body[semi + 1..]),
            None => (body, &[][..]),
        };
        let params = parse_params(ctrl_bytes)?;

        if params.action == KittyAction::Delete {
            self.reset();
            return Ok(KittyResult::Delete(params.delete_target));
        }
        if matches!(params.action, KittyAction::Query | KittyAction::Put) {
            return Ok(KittyResult::Ignored);
        }

        let max_b64 = limits
            .max_encoded_bytes
            .saturating_mul(4)
            .saturating_div(3)
            .saturating_add(16);

        let is_continuation = self.pending_params.is_some();
        if !is_continuation {
            if payload_bytes.len() > max_b64 {
                self.reset();
                return Err(ImageError::PayloadTooLarge {
                    bytes: payload_bytes.len(),
                    max_bytes: max_b64,
                });
            }
            if params.more_chunks {
                self.pending_params = Some(params);
                self.pending_b64.clear();
                self.pending_b64.extend_from_slice(payload_bytes);
                return Ok(KittyResult::PendingChunk);
            }
            return decode_kitty_payload(&params, payload_bytes, limits);
        }

        let next_len = self.pending_b64.len().saturating_add(payload_bytes.len());
        if next_len > max_b64 {
            self.reset();
            return Err(ImageError::PayloadTooLarge {
                bytes: next_len,
                max_bytes: max_b64,
            });
        }
        self.pending_b64.extend_from_slice(payload_bytes);

        if params.more_chunks {
            return Ok(KittyResult::PendingChunk);
        }

        let Some(first_params) = self.pending_params.take() else {
            self.reset();
            return Err(ImageError::MalformedControl("missing chunk header"));
        };
        let combined = std::mem::take(&mut self.pending_b64);
        decode_kitty_payload(&first_params, &combined, limits)
    }
}

fn parse_params(raw: &[u8]) -> Result<KittyParams, ImageError> {
    let mut p = KittyParams::default();
    if raw.is_empty() {
        return Ok(p);
    }
    let text = std::str::from_utf8(raw)
        .map_err(|_| ImageError::MalformedControl("non-utf8 kitty control header"))?;
    let mut delete_mode: Option<char> = None;

    for pair in text.split(',') {
        if pair.is_empty() {
            continue;
        }
        let Some((k, v)) = pair.split_once('=') else {
            return Err(ImageError::MalformedControl("missing '=' in kitty param"));
        };
        match k {
            "a" => {
                p.action = match v {
                    "t" => KittyAction::Transmit,
                    "T" => KittyAction::TransmitAndDisplay,
                    "p" => KittyAction::Put,
                    "d" => KittyAction::Delete,
                    "q" => KittyAction::Query,
                    _ => return Err(ImageError::Unsupported("kitty action")),
                };
            }
            "f" => {
                p.format = v
                    .parse::<u32>()
                    .map_err(|_| ImageError::MalformedControl("invalid kitty format"))?;
            }
            "s" => {
                p.width = v
                    .parse::<u32>()
                    .map_err(|_| ImageError::MalformedControl("invalid kitty width"))?;
            }
            "v" => {
                p.height = v
                    .parse::<u32>()
                    .map_err(|_| ImageError::MalformedControl("invalid kitty height"))?;
            }
            "i" => {
                let id = v
                    .parse::<u64>()
                    .map_err(|_| ImageError::MalformedControl("invalid kitty image id"))?;
                p.image_id = (id != 0).then_some(id);
            }
            "c" => {
                p.cols = v.parse::<u32>().ok().filter(|&n| n > 0 && n <= 1024);
            }
            "r" => {
                p.rows = v.parse::<u32>().ok().filter(|&n| n > 0 && n <= 1024);
            }
            "o" => {
                if v == "z" {
                    p.compressed = true;
                } else {
                    return Err(ImageError::Unsupported("kitty compression"));
                }
            }
            "m" => {
                p.more_chunks = match v {
                    "0" => false,
                    "1" => true,
                    _ => return Err(ImageError::MalformedControl("invalid kitty chunk flag")),
                };
            }
            "d" => {
                delete_mode = v.chars().next();
            }
            "t" => {
                // Only direct transmission (`d`) is allowed; refuse arbitrary file/shm reads.
                if v != "d" {
                    return Err(ImageError::Unsupported("non-direct kitty transmission"));
                }
            }
            _ => {}
        }
    }

    if p.action == KittyAction::Delete {
        p.delete_target = match (delete_mode, p.image_id) {
            (Some('i' | 'I'), Some(id)) => KittyDelete::ById(id),
            _ => KittyDelete::All,
        };
    }

    Ok(p)
}

fn decode_kitty_payload(
    params: &KittyParams,
    b64: &[u8],
    limits: &ImageLimits,
) -> Result<KittyResult, ImageError> {
    if b64.is_empty() {
        return Err(ImageError::Truncated);
    }
    let decoded_raw = decode_base64_bounded(b64, limits.max_encoded_bytes)?;
    let data = if params.compressed {
        decompress_zlib_bounded(&decoded_raw, limits.max_decoded_bytes)?
    } else {
        decoded_raw
    };

    let image = match params.format {
        100 => decode_png(ImageProtocol::Kitty, &data, limits)?,
        32 => DecodedImage::from_rgba(
            ImageProtocol::Kitty,
            params.width,
            params.height,
            data,
            limits,
        )?,
        24 => {
            let expected_rgba = limits.validate_dimensions(params.width, params.height)?;
            let expected_rgb = (expected_rgba / 4).saturating_mul(3);
            if data.len() != expected_rgb {
                return Err(ImageError::PixelLengthMismatch {
                    actual: data.len(),
                    expected: expected_rgb,
                });
            }
            let mut rgba = Vec::with_capacity(expected_rgba);
            for rgb in data.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 0xff]);
            }
            DecodedImage::from_rgba(
                ImageProtocol::Kitty,
                params.width,
                params.height,
                rgba,
                limits,
            )?
        }
        _ => return Err(ImageError::Unsupported("kitty pixel format")),
    };

    Ok(KittyResult::Image {
        id: params.image_id,
        image,
        display: params.action == KittyAction::TransmitAndDisplay,
        size_hint: ImageSizeHint {
            cols: params.cols,
            rows: params.rows,
            preserve_aspect: true,
        },
    })
}

fn decompress_zlib_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, ImageError> {
    let cap = max_bytes.saturating_add(1);
    let mut decoder = ZlibDecoder::new(input).take(cap as u64);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|_| ImageError::Decompress)?;
    if out.len() > max_bytes {
        return Err(ImageError::DecodedTooLarge {
            bytes: out.len(),
            max_bytes,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::tests::encode_test_png;
    use base64::Engine as _;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write as _;

    #[test]
    fn decodes_kitty_png_chunked_rgba_rgb_and_zlib() {
        let limits = ImageLimits::default();
        let mut asm = KittyAssembler::new();

        // PNG chunked across 2 messages.
        let png = encode_test_png(2, 2, [10, 20, 30, 255]);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let mid = b64.len() / 2;
        let first = format!("a=T,f=100,i=7,c=4,r=2,m=1;{}", &b64[..mid]);
        let second = format!("m=0;{}", &b64[mid..]);
        assert!(matches!(
            asm.feed(first.as_bytes(), &limits),
            Ok(KittyResult::PendingChunk)
        ));
        match asm.feed(second.as_bytes(), &limits).expect("chunked png") {
            KittyResult::Image {
                id,
                image,
                display,
                size_hint,
            } => {
                assert_eq!(id, Some(7));
                assert!(display);
                assert_eq!((image.width, image.height), (2, 2));
                assert_eq!((size_hint.cols, size_hint.rows), (Some(4), Some(2)));
                assert_eq!(&image.bgra[..4], &[30, 20, 10, 255]);
            }
            other => panic!("expected image, got {other:?}"),
        }

        // Raw RGB24.
        let rgb = vec![100u8, 150, 200, 255, 0, 128];
        let rgb_b64 = base64::engine::general_purpose::STANDARD.encode(&rgb);
        let seq = format!("a=T,f=24,s=2,v=1;{rgb_b64}");
        match asm.feed(seq.as_bytes(), &limits).expect("rgb") {
            KittyResult::Image { image, .. } => {
                assert_eq!(&image.bgra[..4], &[200, 150, 100, 255]);
            }
            other => panic!("expected image, got {other:?}"),
        }

        // Zlib-compressed RGBA32.
        let rgba = vec![1u8, 2, 3, 255];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&rgba).expect("write zlib");
        let z = enc.finish().expect("finish zlib");
        let z_b64 = base64::engine::general_purpose::STANDARD.encode(&z);
        let seq = format!("a=T,f=32,s=1,v=1,o=z;{z_b64}");
        match asm.feed(seq.as_bytes(), &limits).expect("zlib") {
            KittyResult::Image { image, .. } => {
                assert_eq!(&image.bgra, &[3, 2, 1, 255]);
            }
            other => panic!("expected image, got {other:?}"),
        }
    }

    #[test]
    fn rejects_zlib_bomb_file_transmission_oversized_and_truncated() {
        let limits = ImageLimits {
            max_width: 16,
            max_height: 16,
            max_pixels: 256,
            max_decoded_bytes: 1024,
            max_encoded_bytes: 2048,
            ..ImageLimits::default()
        };
        let mut asm = KittyAssembler::new();

        // Refuses non-direct file transmission (security boundary).
        assert!(matches!(
            asm.feed(b"a=T,t=f,f=100;L2V0Yy9wYXNzd2Q=", &limits),
            Err(ImageError::Unsupported(_))
        ));

        // Rejects zlib bomb exceeding max_decoded_bytes.
        let bomb_raw = vec![0u8; 4096];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&bomb_raw).expect("encode bomb");
        let z = enc.finish().expect("finish bomb");
        let z_b64 = base64::engine::general_purpose::STANDARD.encode(&z);
        let seq = format!("a=T,f=32,s=16,v=16,o=z;{z_b64}");
        assert!(matches!(
            asm.feed(seq.as_bytes(), &limits),
            Err(ImageError::DecodedTooLarge { .. })
        ));

        // Rejects oversized dimensions and truncated payloads cleanly.
        assert!(matches!(
            asm.feed(b"a=T,f=32,s=9999,v=1;AAAA", &limits),
            Err(ImageError::DimensionsTooLarge { .. })
        ));
        assert!(matches!(
            asm.feed(b"a=T,f=100;", &limits),
            Err(ImageError::Truncated)
        ));
        assert!(matches!(
            asm.feed(b"a=T,f=32,s=2,v=2;AAA", &limits),
            Err(ImageError::InvalidBase64)
        ));
        assert!(matches!(
            asm.feed(b"a=T,f=32,s=2,v=2;AAAA", &limits),
            Err(ImageError::PixelLengthMismatch { .. })
        ));

        // Delete command.
        assert!(matches!(
            asm.feed(b"a=d,d=i,i=42", &limits),
            Ok(KittyResult::Delete(KittyDelete::ById(42)))
        ));
    }
}
