//! Image bytes to a GPU-ready image, with limits checked before pixels are allocated.

use ::image::{AnimationDecoder, Frame, ImageFormat, ImageReader, Limits, codecs::gif::GifDecoder};
use gpui::RenderImage;
use resvg::{tiny_skia, usvg};
use std::{io::Cursor, sync::Arc};

pub const MAX_BYTES: usize = 32 * 1024 * 1024;
/// Also the total across the frames of an animation.
const MAX_PIXELS: u64 = 24_000_000;

pub fn supported(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico"
    )
}

#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

fn check(width: u32, height: u32) -> Result<(), String> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || width > 16384 || height > 16384 || pixels > MAX_PIXELS {
        return Err("Image exceeds 24 megapixels or 16384 pixels on a side".into());
    }
    Ok(())
}

fn svg(bytes: &[u8]) -> Result<Frame, String> {
    static FONTS: std::sync::LazyLock<Arc<usvg::fontdb::Database>> =
        std::sync::LazyLock::new(|| {
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            Arc::new(fonts)
        });
    let text = std::str::from_utf8(bytes).map_err(|_| "Unknown image format")?;
    if text.contains("<!ENTITY") {
        return Err("SVG entities are not supported".into());
    }
    let mut options = usvg::Options {
        // Nothing an SVG names is loaded.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };
    if text.contains("<text") {
        options.fontdb = FONTS.clone();
    }
    let tree = usvg::Tree::from_str(text, &options).map_err(|_| "Unknown image format")?;
    let size = tree.size().to_int_size();
    let (width, height) = (size.width(), size.height());
    check(width, height)?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("Invalid SVG size")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    let mut data = pixmap.take();
    for pixel in data.as_chunks_mut::<4>().0 {
        gpui::swap_rgba_pa_to_bgra(pixel);
    }
    let buffer = ::image::RgbaImage::from_raw(width, height, data).ok_or("Invalid SVG")?;
    Ok(Frame::new(buffer))
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_alloc = Some(192 * 1024 * 1024);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits
}

fn bgra(frame: &mut Frame) {
    for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// `animate` keeps every GIF frame; otherwise only the first is decoded.
pub fn decode(bytes: &[u8], animate: bool) -> Result<Picture, String> {
    if bytes.len() > MAX_BYTES {
        return Err("Image exceeds 32 MiB".into());
    }
    let error = |_: ::image::ImageError| "The image is damaged or too large to decode".to_owned();
    let mut frames = Vec::new();
    match ::image::guess_format(bytes) {
        Err(_) => frames.push(svg(bytes)?),
        Ok(
            format @ (ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::WebP
            | ImageFormat::Bmp
            | ImageFormat::Ico),
        ) => {
            let reader = || {
                let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
                reader.limits(limits());
                reader
            };
            let (width, height) = reader().into_dimensions().map_err(error)?;
            check(width, height)?;
            if format == ImageFormat::Gif && animate {
                use ::image::ImageDecoder;
                let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(error)?;
                decoder.set_limits(limits()).map_err(error)?;
                let most = MAX_PIXELS / (u64::from(width) * u64::from(height));
                for frame in decoder.into_frames().take(most as usize) {
                    frames.push(frame.map_err(error)?);
                }
            } else {
                frames.push(Frame::new(reader().decode().map_err(error)?.into_rgba8()));
            }
            frames.iter_mut().for_each(bgra);
        }
        Ok(_) => return Err("Unsupported image format".into()),
    }
    let (width, height) = frames.first().ok_or("Empty image")?.buffer().dimensions();
    Ok(Picture {
        image: Arc::new(RenderImage::new(frames)),
        width,
        height,
        bytes: bytes.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_apply_before_decoding() {
        assert!(decode(&vec![0; MAX_BYTES + 1], false).is_err());
        // A 70-byte GIF header that claims 65535 x 65535 pixels.
        let bomb = b"GIF89a\xff\xff\xff\xff\x00\x00\x00,\x00\x00\x00\x00\xff\xff\xff\xff\x00\x02\x02D\x01\x00;";
        assert!(decode(bomb, true).is_err());
        let huge = br#"<svg xmlns="http://www.w3.org/2000/svg" width="6000" height="5000"/>"#;
        assert!(decode(huge, false).is_err());
        assert!(decode(&[1, 2], false).is_err());
        assert!(decode(b"\x89PNG\r\n\x1a\nbroken", false).is_err());
    }

    #[test]
    fn svg_loads_nothing_external() {
        let dir = tempfile::tempdir().unwrap();
        let red = dir.path().join("red.svg");
        std::fs::write(
            &red,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#,
        )
        .unwrap();
        let doc = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><script>x()</script><image href="{}" width="2" height="2"/></svg>"#,
            red.display()
        );
        let picture = decode(doc.as_bytes(), false).unwrap();
        assert_eq!(picture.image.as_bytes(0), Some(&[0u8; 16][..]));
    }
}
