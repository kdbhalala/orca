//! File previews, image signature sniffing, and raster dimension parsing (T26).

use std::io::Seek;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::ops::FsError;
use crate::ops::path_guard::{ResolveOptions, WorkspacePathGuard};
use crate::ops::read::{
    LOCAL_PREVIEWABLE_BINARY_MAX_BYTES, MOBILE_FILE_READ_MAX_BYTES, is_binary_buffer,
    open_regular_file, read_file_bounded, read_file_prefix,
};

pub const MAX_RASTER_IMAGE_PREVIEW_DIMENSION_PX: u32 = 32_768;
pub const MAX_RASTER_IMAGE_PREVIEW_PIXELS: u64 = 32 * 1024 * 1024;
pub const RASTER_IMAGE_PREVIEW_HEADER_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const IMAGE_SIGNATURE_BYTES: usize = 12;
const ICO_MAX_IMAGES: usize = 1_024;
const FTYP_SCAN_MAX_BYTES: usize = 4_096;
const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const JPEG_SIGNATURE: [u8; 3] = [0xff, 0xd8, 0xff];

/// Serialized JSON overhead of an empty binary preview payload, matching `file-preview-budget.ts`.
const PREVIEWABLE_BINARY_EMPTY_RESULT_BYTES: usize = 85;

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RasterImageDimensions {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilePreviewKind {
    Image,
    Pdf,
    Audio,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreviewDescriptor {
    pub kind: FilePreviewKind,
    pub mime_type: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFileSignature {
    pub mime_type: &'static str,
    pub extension: &'static str,
}

// TODO(T02): move to orca-core
/// File preview payload covering text head previews, binary stubs, and image/PDF metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePreviewResult {
    pub content: String,
    pub is_binary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_image: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_dimensions: Option<RasterImageDimensions>,
    pub truncated: bool,
    pub byte_length: u64,
}

/// Options for generating a file preview.
#[derive(Debug, Clone, Copy)]
pub struct PreviewOptions {
    /// Maximum text bytes returned in the preview head.
    pub max_text_bytes: usize,
    /// Maximum binary bytes encoded as base64 (`None` uses `LOCAL_PREVIEWABLE_BINARY_MAX_BYTES`).
    pub max_binary_bytes: Option<usize>,
    /// When true, return image metadata/dimensions without base64 body bytes.
    pub image_metadata_only: bool,
    /// When true, return `FileTooLarge` instead of truncating text larger than `max_text_bytes`.
    pub reject_oversized_text: bool,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            max_text_bytes: MOBILE_FILE_READ_MAX_BYTES,
            max_binary_bytes: None,
            image_metadata_only: false,
            reject_oversized_text: false,
        }
    }
}

/// Computes max raw binary bytes whose base64 preview fits in `max_content_bytes`.
pub fn previewable_binary_byte_limit(max_content_bytes: usize) -> usize {
    let base64_bytes = max_content_bytes.saturating_sub(PREVIEWABLE_BINARY_EMPTY_RESULT_BYTES);
    (base64_bytes / 4) * 3
}

/// Returns lowercase `.ext` for `file_path`, or `""` for extensionless names and dotfiles (`.env`).
pub fn file_preview_extension(file_path: &str) -> String {
    let sep = file_path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let name = &file_path[sep..];
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Looks up the preview MIME type for images and PDFs (matching `IMAGE_AND_PDF_PREVIEW_MIME_TYPES`).
pub fn image_or_pdf_mime_type(extension: &str) -> Option<&'static str> {
    match extension {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".svg" => Some("image/svg+xml"),
        ".webp" => Some("image/webp"),
        ".bmp" => Some("image/bmp"),
        ".ico" => Some("image/x-icon"),
        ".avif" => Some("image/avif"),
        ".pdf" => Some("application/pdf"),
        _ => None,
    }
}

/// Looks up the preview MIME type for audio/video files (matching `MEDIA_FILE_MIME_TYPES`).
pub fn media_mime_type(extension: &str) -> Option<&'static str> {
    match extension {
        ".mp3" => Some("audio/mpeg"),
        ".wav" => Some("audio/wav"),
        ".m4a" => Some("audio/mp4"),
        ".aac" => Some("audio/aac"),
        ".ogg" | ".oga" | ".opus" => Some("audio/ogg"),
        ".flac" => Some("audio/flac"),
        ".mp4" | ".m4v" => Some("video/mp4"),
        ".mov" => Some("video/quicktime"),
        ".webm" => Some("video/webm"),
        _ => None,
    }
}

/// Returns the viewer classification for `file_path`, or `None` for plain text / generic binary.
pub fn file_preview_for_path(file_path: &str) -> Option<FilePreviewDescriptor> {
    let ext = file_preview_extension(file_path);
    if let Some(mime) = image_or_pdf_mime_type(&ext) {
        return Some(FilePreviewDescriptor {
            kind: if mime == "application/pdf" {
                FilePreviewKind::Pdf
            } else {
                FilePreviewKind::Image
            },
            mime_type: mime,
        });
    }
    if let Some(mime) = media_mime_type(&ext) {
        return Some(FilePreviewDescriptor {
            kind: if mime.starts_with("audio/") {
                FilePreviewKind::Audio
            } else {
                FilePreviewKind::Video
            },
            mime_type: mime,
        });
    }
    None
}

pub fn is_known_raster_image_mime_type(mime_type: &str) -> bool {
    let base = mime_type.split(';').next().unwrap_or("").trim();
    matches!(
        base.to_ascii_lowercase().as_str(),
        "image/apng"
            | "image/bmp"
            | "image/gif"
            | "image/ico"
            | "image/jpeg"
            | "image/jpg"
            | "image/pjpeg"
            | "image/png"
            | "image/vnd.microsoft.icon"
            | "image/webp"
            | "image/x-bmp"
            | "image/x-icon"
            | "image/x-ms-bmp"
    )
}

/// Detects inline raster formats (PNG, JPEG, GIF, WebP) from magic bytes.
pub fn detect_image_file_signature(bytes: &[u8]) -> Option<ImageFileSignature> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        return Some(ImageFileSignature {
            mime_type: "image/png",
            extension: "png",
        });
    }
    if bytes.starts_with(&JPEG_SIGNATURE) {
        return Some(ImageFileSignature {
            mime_type: "image/jpeg",
            extension: "jpg",
        });
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(ImageFileSignature {
            mime_type: "image/gif",
            extension: "gif",
        });
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFileSignature {
            mime_type: "image/webp",
            extension: "webp",
        });
    }
    None
}

/// Detects broader image extensions including HEIC/HEIF/AVIF/TIFF/BMP.
pub fn detect_image_file_extension(bytes: &[u8]) -> Option<&'static str> {
    if let Some(sig) = detect_image_file_signature(bytes) {
        return Some(sig.extension);
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = iso_media_brand(&bytes[8..12])?;
        if brand == "heif" && ftyp_lists_only_avif_codec(bytes) {
            return Some("avif");
        }
        return Some(brand);
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2a, 0x00]) || bytes.starts_with(&[0x4d, 0x4d, 0x00, 0x2a])
    {
        return Some("tiff");
    }
    if bytes.len() >= 10 && &bytes[0..2] == b"BM" && bytes[6..10] == [0, 0, 0, 0] {
        return Some("bmp");
    }
    None
}

fn iso_media_brand(brand: &[u8]) -> Option<&'static str> {
    match brand {
        b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" => Some("heic"),
        b"mif1" | b"msf1" => Some("heif"),
        b"avif" | b"avis" => Some("avif"),
        _ => None,
    }
}

fn ftyp_lists_only_avif_codec(bytes: &[u8]) -> bool {
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = box_size.min(bytes.len()).min(FTYP_SCAN_MAX_BYTES);
    let mut lists_avif = false;
    let mut offset = 16usize;
    while offset + 4 <= end {
        if let Some(codec) = iso_media_brand(&bytes[offset..offset + 4]) {
            if codec == "heic" {
                return false;
            }
            if codec == "avif" {
                lists_avif = true;
            }
        }
        offset += 4;
    }
    lists_avif
}

/// Checks that raster dimensions are positive and within Orca's preview safety bounds.
pub fn is_valid_raster_dimensions(dims: RasterImageDimensions) -> bool {
    dims.width > 0
        && dims.height > 0
        && dims.width <= MAX_RASTER_IMAGE_PREVIEW_DIMENSION_PX
        && dims.height <= MAX_RASTER_IMAGE_PREVIEW_DIMENSION_PX
        && (dims.width as u64) * (dims.height as u64) <= MAX_RASTER_IMAGE_PREVIEW_PIXELS
}

fn positive_dims(width: u32, height: u32) -> Option<RasterImageDimensions> {
    if width > 0 && height > 0 {
        Some(RasterImageDimensions { width, height })
    } else {
        None
    }
}

fn u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u16_be(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn u24_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off + 3)?;
    Some((s[0] as u32) | ((s[1] as u32) << 8) | ((s[2] as u32) << 16))
}

fn u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn i32_le(bytes: &[u8], off: usize) -> Option<i32> {
    let s = bytes.get(off..off + 4)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

pub fn read_png_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    if bytes.len() < 24 || !bytes.starts_with(&PNG_SIGNATURE) {
        return None;
    }
    if u32_be(bytes, 8)? != 13 || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    positive_dims(u32_be(bytes, 16)?, u32_be(bytes, 20)?)
}

fn read_gif_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    if bytes.len() < 10 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return None;
    }
    positive_dims(u16_le(bytes, 6)? as u32, u16_le(bytes, 8)? as u32)
}

fn read_jpeg_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2usize;
    while offset < bytes.len() {
        while offset < bytes.len() && bytes[offset] != 0xff {
            offset += 1;
        }
        while offset < bytes.len() && bytes[offset] == 0xff {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        if marker == 0x00 || marker == 0xd9 || marker == 0xda {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            continue;
        }
        let seg_len = u16_be(bytes, offset)? as usize;
        if seg_len < 2 || offset.saturating_add(seg_len) > bytes.len() {
            return None;
        }
        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) {
            if seg_len < 7 {
                return None;
            }
            let h = u16_be(bytes, offset + 3)? as u32;
            let w = u16_be(bytes, offset + 5)? as u32;
            return positive_dims(w, h);
        }
        offset += seg_len;
    }
    None
}

fn read_webp_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    if bytes.len() < 20 || bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let tag = bytes.get(offset..offset + 4)?;
        let chunk_size = u32_le(bytes, offset + 4)? as usize;
        let data_off = offset + 8;
        let data_end = data_off.checked_add(chunk_size)?;

        if tag == b"VP8X" && chunk_size >= 10 && data_off + 10 <= bytes.len() {
            return positive_dims(
                u24_le(bytes, data_off + 4)? + 1,
                u24_le(bytes, data_off + 7)? + 1,
            );
        }
        if tag == b"VP8L"
            && chunk_size >= 5
            && data_off + 5 <= bytes.len()
            && bytes[data_off] == 0x2f
        {
            let b0 = bytes[data_off + 1] as u32;
            let b1 = bytes[data_off + 2] as u32;
            let b2 = bytes[data_off + 3] as u32;
            let b3 = bytes[data_off + 4] as u32;
            let w = 1 + (((b1 & 0x3f) << 8) | b0);
            let h = 1 + (((b3 & 0x0f) << 10) | (b2 << 2) | ((b1 & 0xc0) >> 6));
            return positive_dims(w, h);
        }
        if tag == b"VP8 "
            && chunk_size >= 10
            && data_off + 10 <= bytes.len()
            && bytes[data_off + 3] == 0x9d
            && bytes[data_off + 4] == 0x01
            && bytes[data_off + 5] == 0x2a
        {
            let w = (u16_le(bytes, data_off + 6)? & 0x3fff) as u32;
            let h = (u16_le(bytes, data_off + 8)? & 0x3fff) as u32;
            return positive_dims(w, h);
        }
        if data_end > bytes.len() {
            return None;
        }
        offset = data_end.saturating_add(chunk_size % 2);
    }
    None
}

fn read_dib_dimensions(bytes: &[u8], offset: usize) -> Option<RasterImageDimensions> {
    let header_size = u32_le(bytes, offset)?;
    if header_size == 12 {
        return positive_dims(
            u16_le(bytes, offset + 4)? as u32,
            u16_le(bytes, offset + 6)? as u32,
        );
    }
    if header_size < 40 {
        return None;
    }
    let w = i32_le(bytes, offset + 4)?.unsigned_abs();
    let h = i32_le(bytes, offset + 8)?.unsigned_abs();
    positive_dims(w, h)
}

fn read_bmp_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    if bytes.starts_with(b"BM") {
        read_dib_dimensions(bytes, 14)
    } else {
        None
    }
}

fn read_ico_dib_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    let dib = read_dib_dimensions(bytes, 0)?;
    // ICO DIB headers double height to cover both XOR color bitmap and AND mask.
    positive_dims(dib.width, dib.height.div_ceil(2))
}

fn read_ico_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    if bytes.len() < 6 || u16_le(bytes, 0)? != 0 || u16_le(bytes, 2)? != 1 {
        return None;
    }
    let count = u16_le(bytes, 4)? as usize;
    if count == 0 || count > ICO_MAX_IMAGES || bytes.len() < 6 + count * 16 {
        return None;
    }
    let mut max_w = 0u32;
    let mut max_h = 0u32;
    for i in 0..count {
        let off = 6 + i * 16;
        let encoded_size = u32_le(bytes, off + 8)? as usize;
        let img_off = u32_le(bytes, off + 12)? as usize;
        let img_end = img_off.checked_add(encoded_size)?;
        let payload = bytes.get(img_off..img_end)?;
        let embedded = read_png_dimensions(payload).or_else(|| read_ico_dib_dimensions(payload));
        let w = embedded.map(|d| d.width).unwrap_or(if bytes[off] == 0 {
            256
        } else {
            bytes[off] as u32
        });
        let h = embedded
            .map(|d| d.height)
            .unwrap_or(if bytes[off + 1] == 0 {
                256
            } else {
                bytes[off + 1] as u32
            });
        max_w = max_w.max(w);
        max_h = max_h.max(h);
    }
    positive_dims(max_w, max_h)
}

/// Reads encoded raster dimensions in O(1) memory without invoking an image decoder.
pub fn read_raster_image_dimensions(bytes: &[u8]) -> Option<RasterImageDimensions> {
    read_png_dimensions(bytes)
        .or_else(|| read_gif_dimensions(bytes))
        .or_else(|| read_jpeg_dimensions(bytes))
        .or_else(|| read_webp_dimensions(bytes))
        .or_else(|| read_bmp_dimensions(bytes))
        .or_else(|| read_ico_dimensions(bytes))
}

/// Validates encoded raster dimensions against Orca's preview safety bounds.
pub fn assert_raster_image_within_limits(
    bytes: &[u8],
    mime_type: &str,
) -> Result<Option<RasterImageDimensions>, FsError> {
    if !is_known_raster_image_mime_type(mime_type) {
        return Ok(None);
    }
    let Some(dims) = read_raster_image_dimensions(bytes) else {
        return Err(FsError::InvalidImagePreview(
            "Image preview has invalid or unsupported raster dimensions".into(),
        ));
    };
    if !is_valid_raster_dimensions(dims) {
        return Err(FsError::InvalidImagePreview(
            "Image dimensions exceed the preview safety limit".into(),
        ));
    }
    Ok(Some(dims))
}

/// Reads a bounded file preview (text head, binary detection, or image/PDF metadata/base64).
pub fn read_file_preview_sync(
    guard: &WorkspacePathGuard,
    path: &Path,
    options: &PreviewOptions,
) -> Result<FilePreviewResult, FsError> {
    let resolved = guard.resolve(path, ResolveOptions::default())?;
    let (mut file, meta) = open_regular_file(&resolved)?;
    let byte_length = meta.len();

    let ext = file_preview_extension(&resolved.to_string_lossy());
    let mut mime_type = image_or_pdf_mime_type(&ext);
    if mime_type.is_none() && ext.is_empty() {
        let sig_bytes = read_file_prefix(&mut file, IMAGE_SIGNATURE_BYTES)?;
        mime_type = detect_image_file_signature(&sig_bytes).map(|s| s.mime_type);
        file.seek(SeekFrom::Start(0))?;
    }

    if let Some(mime) = mime_type {
        if options.image_metadata_only {
            let header = read_file_prefix(&mut file, RASTER_IMAGE_PREVIEW_HEADER_MAX_BYTES)?;
            let image_dimensions = if is_known_raster_image_mime_type(mime) {
                read_raster_image_dimensions(&header)
            } else {
                None
            };
            return Ok(FilePreviewResult {
                content: String::new(),
                is_binary: true,
                is_image: Some(true),
                mime_type: Some(mime.to_string()),
                image_dimensions,
                truncated: byte_length > header.len() as u64,
                byte_length,
            });
        }
        let max_bin = options
            .max_binary_bytes
            .unwrap_or(LOCAL_PREVIEWABLE_BINARY_MAX_BYTES);
        let bytes = read_file_bounded(&mut file, max_bin, byte_length)?;
        let image_dimensions = if is_known_raster_image_mime_type(mime) {
            assert_raster_image_within_limits(&bytes, mime)?
        } else {
            None
        };
        return Ok(FilePreviewResult {
            content: BASE64.encode(&bytes),
            is_binary: true,
            is_image: Some(true),
            mime_type: Some(mime.to_string()),
            image_dimensions,
            truncated: false,
            byte_length: bytes.len() as u64,
        });
    }

    if options.reject_oversized_text && byte_length > options.max_text_bytes as u64 {
        return Err(FsError::FileTooLarge {
            actual: byte_length,
            limit: options.max_text_bytes as u64,
        });
    }

    let bytes = if options.reject_oversized_text {
        read_file_bounded(&mut file, options.max_text_bytes, byte_length)?
    } else {
        read_file_prefix(&mut file, options.max_text_bytes)?
    };
    if is_binary_buffer(&bytes) {
        return Ok(FilePreviewResult {
            content: String::new(),
            is_binary: true,
            is_image: None,
            mime_type: None,
            image_dimensions: None,
            truncated: false,
            byte_length,
        });
    }
    let truncated = byte_length > bytes.len() as u64;
    Ok(FilePreviewResult {
        content: String::from_utf8_lossy(&bytes).into_owned(),
        is_binary: false,
        is_image: None,
        mime_type: None,
        image_dimensions: None,
        truncated,
        byte_length,
    })
}

/// Async wrapper around `read_file_preview_sync`.
pub async fn read_file_preview(
    guard: WorkspacePathGuard,
    path: PathBuf,
    options: PreviewOptions,
) -> Result<FilePreviewResult, FsError> {
    tokio::task::spawn_blocking(move || read_file_preview_sync(&guard, &path, &options))
        .await
        .map_err(|e| FsError::Join(e.to_string()))?
}
