//! Inline terminal image protocols (Kitty graphics, iTerm2 OSC 1337, Sixel)
//! decoded into bounded BGRA GPU textures with LRU eviction and idle freeing.

pub mod cache;
pub mod iterm2;
pub mod kitty;
pub mod parser;
pub mod sixel;

use std::sync::Arc;

use alacritty_terminal::index::Point;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use thiserror::Error;

pub use cache::{DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_IDLE, ImageCacheStats, ImageTextureCache};
pub use parser::{ImageCommand, ImageDeleteTarget, InlineImageScanner};

/// Hard safety bounds enforced for untrusted terminal image payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
    pub max_width: u32,
    pub max_height: u32,
    pub max_pixels: u64,
    pub max_encoded_bytes: usize,
    pub max_decoded_bytes: usize,
    pub max_sixel_repeat: usize,
    pub max_placements: usize,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self {
            max_width: 2048,
            max_height: 2048,
            max_pixels: 2048 * 2048,
            max_encoded_bytes: 16 * 1024 * 1024,
            max_decoded_bytes: 16 * 1024 * 1024,
            max_sixel_repeat: 4096,
            max_placements: 128,
        }
    }
}

impl ImageLimits {
    /// Validate image dimensions and return the RGBA byte count if within bounds.
    pub fn validate_dimensions(&self, width: u32, height: u32) -> Result<usize, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::InvalidDimensions { width, height });
        }
        if width > self.max_width || height > self.max_height {
            return Err(ImageError::DimensionsTooLarge {
                width,
                height,
                max_width: self.max_width,
                max_height: self.max_height,
            });
        }
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        if pixels > self.max_pixels {
            return Err(ImageError::TooManyPixels {
                pixels,
                max_pixels: self.max_pixels,
            });
        }
        let rgba_bytes = pixels
            .checked_mul(4)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(ImageError::DecodedTooLarge {
                bytes: usize::MAX,
                max_bytes: self.max_decoded_bytes,
            })?;
        if rgba_bytes > self.max_decoded_bytes {
            return Err(ImageError::DecodedTooLarge {
                bytes: rgba_bytes,
                max_bytes: self.max_decoded_bytes,
            });
        }
        Ok(rgba_bytes)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageProtocol {
    Kitty,
    ITerm2,
    Sixel,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ImageError {
    #[error("encoded payload exceeds limit ({bytes} > {max_bytes} bytes)")]
    PayloadTooLarge { bytes: usize, max_bytes: usize },
    #[error("decoded payload exceeds limit ({bytes} > {max_bytes} bytes)")]
    DecodedTooLarge { bytes: usize, max_bytes: usize },
    #[error("invalid image dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("image dimensions {width}x{height} exceed {max_width}x{max_height}")]
    DimensionsTooLarge {
        width: u32,
        height: u32,
        max_width: u32,
        max_height: u32,
    },
    #[error("image pixel count {pixels} exceeds {max_pixels}")]
    TooManyPixels { pixels: u64, max_pixels: u64 },
    #[error("invalid base64 payload")]
    InvalidBase64,
    #[error("truncated or incomplete image payload")]
    Truncated,
    #[error("malformed control sequence: {0}")]
    MalformedControl(&'static str),
    #[error("unsupported format or option: {0}")]
    Unsupported(&'static str),
    #[error("image decode error: {0}")]
    Decode(String),
    #[error("zlib decompression failed")]
    Decompress,
    #[error("pixel byte length {actual} does not match expected {expected}")]
    PixelLengthMismatch { actual: usize, expected: usize },
}

/// Optional placement sizing requested by terminal escape sequences.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImageSizeHint {
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    pub preserve_aspect: bool,
}

/// Decoded image in BGRA byte order ready for `gpui::RenderImage`.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub protocol: ImageProtocol,
    pub width: u32,
    pub height: u32,
    /// BGRA8 pixels (`width * height * 4` bytes).
    pub bgra: Vec<u8>,
}

impl DecodedImage {
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.bgra.len()
    }

    /// Build from RGBA8 pixels, swapping R and B channels for GPUI's BGRA `RenderImage`.
    pub fn from_rgba(
        protocol: ImageProtocol,
        width: u32,
        height: u32,
        mut rgba: Vec<u8>,
        limits: &ImageLimits,
    ) -> Result<Self, ImageError> {
        let expected = limits.validate_dimensions(width, height)?;
        if rgba.len() != expected {
            return Err(ImageError::PixelLengthMismatch {
                actual: rgba.len(),
                expected,
            });
        }
        rgba_to_bgra_in_place(&mut rgba);
        Ok(Self {
            protocol,
            width,
            height,
            bgra: rgba,
        })
    }

    /// Convert to a GPUI `RenderImage` (takes ownership without copying pixels).
    pub fn into_render_image(self) -> Option<Arc<RenderImage>> {
        let img = RgbaImage::from_raw(self.width, self.height, self.bgra)?;
        let frame = Frame::new(img);
        Some(Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1))))
    }
}

/// Converts RGBA bytes to BGRA in place (GPUI `RenderImage` expects BGRA).
pub(crate) fn rgba_to_bgra_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// Decode a PNG byte slice strictly within `limits` (header pre-check + `image::Limits`).
pub fn decode_png(
    protocol: ImageProtocol,
    bytes: &[u8],
    limits: &ImageLimits,
) -> Result<DecodedImage, ImageError> {
    if bytes.is_empty() {
        return Err(ImageError::Truncated);
    }
    if bytes.len() > limits.max_encoded_bytes {
        return Err(ImageError::PayloadTooLarge {
            bytes: bytes.len(),
            max_bytes: limits.max_encoded_bytes,
        });
    }
    let cursor = std::io::Cursor::new(bytes);
    let reader = image::ImageReader::with_format(cursor, image::ImageFormat::Png);
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| ImageError::Decode(e.to_string()))?;
    limits.validate_dimensions(w, h)?;

    let mut img_limits = image::Limits::default();
    img_limits.max_image_width = Some(limits.max_width);
    img_limits.max_image_height = Some(limits.max_height);
    img_limits.max_alloc = Some(limits.max_decoded_bytes as u64);
    let cursor = std::io::Cursor::new(bytes);
    let mut reader = image::ImageReader::with_format(cursor, image::ImageFormat::Png);
    reader.limits(img_limits);
    let dynamic = reader
        .decode()
        .map_err(|e| ImageError::Decode(e.to_string()))?;
    let rgba = dynamic.to_rgba8();
    let (rw, rh) = rgba.dimensions();
    DecodedImage::from_rgba(protocol, rw, rh, rgba.into_raw(), limits)
}

/// Strip ASCII whitespace from base64 input and reject oversized encoded payloads before decode.
pub(crate) fn decode_base64_bounded(raw: &[u8], max_decoded: usize) -> Result<Vec<u8>, ImageError> {
    use base64::Engine as _;

    // Quick upper-bound check: every 4 non-whitespace chars yield at most 3 bytes.
    let mut compact = Vec::with_capacity(raw.len().min(max_decoded.saturating_mul(4) / 3 + 4));
    let max_compact = max_decoded
        .saturating_mul(4)
        .saturating_div(3)
        .saturating_add(4);
    for &b in raw {
        if b.is_ascii_whitespace() {
            continue;
        }
        if compact.len() >= max_compact {
            return Err(ImageError::PayloadTooLarge {
                bytes: compact.len() + 1,
                max_bytes: max_compact,
            });
        }
        compact.push(b);
    }
    if compact.is_empty() {
        return Ok(Vec::new());
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&compact)
        .map_err(|_| ImageError::InvalidBase64)?;
    if decoded.len() > max_decoded {
        return Err(ImageError::PayloadTooLarge {
            bytes: decoded.len(),
            max_bytes: max_decoded,
        });
    }
    Ok(decoded)
}

/// Placement of a cached inline image anchored to a grid `Point` in `alacritty_terminal`.
#[derive(Clone, Debug)]
pub struct ImagePlacement {
    pub image_id: u64,
    pub protocol: ImageProtocol,
    pub anchor: Point,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    pub preserve_aspect: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn encode_test_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut out);
        img.write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode test png");
        out
    }

    #[test]
    fn decode_png_swaps_to_bgra_and_rejects_oversized_and_truncated() {
        let limits = ImageLimits {
            max_width: 32,
            max_height: 32,
            max_pixels: 32 * 32,
            ..ImageLimits::default()
        };
        let png = encode_test_png(4, 2, [0x11, 0x22, 0x33, 0xff]);
        let decoded = decode_png(ImageProtocol::Kitty, &png, &limits).expect("decode png");
        assert_eq!((decoded.width, decoded.height), (4, 2));
        // BGRA order: B=0x33, G=0x22, R=0x11, A=0xff.
        assert_eq!(&decoded.bgra[..4], &[0x33, 0x22, 0x11, 0xff]);

        let too_wide = encode_test_png(64, 2, [0, 0, 0, 255]);
        assert!(matches!(
            decode_png(ImageProtocol::Kitty, &too_wide, &limits),
            Err(ImageError::DimensionsTooLarge { .. })
        ));

        let truncated = &png[..png.len() / 2];
        assert!(decode_png(ImageProtocol::Kitty, truncated, &limits).is_err());
        assert!(matches!(
            decode_png(ImageProtocol::Kitty, &[], &limits),
            Err(ImageError::Truncated)
        ));
    }
}
