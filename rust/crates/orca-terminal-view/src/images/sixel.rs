//! Pure-Rust bounded Sixel decoder (`DCS [P1;P2;P3] q ... ST`).
//! Handles raster attributes (`"`), color definitions (`#`, RGB & HLS),
//! repeat counts (`!`), carriage return (`$`), and graphics newline (`-`).

use super::{DecodedImage, ImageError, ImageLimits, ImageProtocol};

const MAX_PALETTE: usize = 256;

/// Decode the body of a Sixel DCS sequence (everything after `ESC P [params] q` up to `ESC \`).
/// `transparent_bg` corresponds to `P2 == 1`.
pub fn decode_sixel(
    body: &[u8],
    transparent_bg: bool,
    limits: &ImageLimits,
) -> Result<DecodedImage, ImageError> {
    if body.is_empty() {
        return Err(ImageError::Truncated);
    }
    if body.len() > limits.max_encoded_bytes {
        return Err(ImageError::PayloadTooLarge {
            bytes: body.len(),
            max_bytes: limits.max_encoded_bytes,
        });
    }

    let mut palette = default_palette();
    let mut color_idx: usize = 0;
    let mut x: usize = 0;
    let mut y: usize = 0;
    let mut width: usize = 0;
    let mut height: usize = 0;
    let mut raster_w: Option<u32> = None;
    let mut raster_h: Option<u32> = None;
    let mut pixels: Vec<u8> = Vec::new();
    let mut canvas_w: usize = 0;
    let mut canvas_h: usize = 0;

    let max_w = limits.max_width as usize;
    let max_h = limits.max_height as usize;

    let mut i = 0;
    while i < body.len() {
        let b = body[i];
        i += 1;
        match b {
            b'"' => {
                // Raster attributes: "Pan;Pad;Ph;Pv
                let params = read_params(body, &mut i);
                let rw = params.get(2).copied().unwrap_or(0);
                let rh = params.get(3).copied().unwrap_or(0);
                if rw > 0 && rh > 0 {
                    limits.validate_dimensions(rw, rh)?;
                    raster_w = Some(rw);
                    raster_h = Some(rh);
                    ensure_canvas(
                        &mut pixels,
                        &mut canvas_w,
                        &mut canvas_h,
                        rw as usize,
                        rh as usize,
                        transparent_bg,
                        limits,
                    )?;
                }
            }
            b'#' => {
                // Color introducer: #Pc or #Pc;Pu;Px;Py;Pz
                let params = read_params(body, &mut i);
                if let Some(&pc) = params.first() {
                    color_idx = (pc as usize).min(MAX_PALETTE - 1);
                    if params.len() >= 5 {
                        let mode = params[1];
                        let p1 = params[2];
                        let p2 = params[3];
                        let p3 = params[4];
                        palette[color_idx] = match mode {
                            1 => hls_to_rgba(p1, p2, p3),
                            2 => rgb_percent_to_rgba(p1, p2, p3),
                            _ => palette[color_idx],
                        };
                    }
                }
            }
            b'!' => {
                // Repeat introducer: !Pn<sixel>
                let params = read_params(body, &mut i);
                let count = params.first().copied().unwrap_or(1).max(1) as usize;
                if count > limits.max_sixel_repeat {
                    return Err(ImageError::MalformedControl("sixel repeat count too large"));
                }
                if i >= body.len() {
                    return Err(ImageError::Truncated);
                }
                let sixel_byte = body[i];
                i += 1;
                if !(0x3f..=0x7e).contains(&sixel_byte) {
                    continue;
                }
                let mask = sixel_byte - 0x3f;
                let end_x = x.saturating_add(count);
                if end_x > max_w || y.saturating_add(6) > max_h {
                    return Err(ImageError::DimensionsTooLarge {
                        width: end_x.min(u32::MAX as usize) as u32,
                        height: y.saturating_add(6).min(u32::MAX as usize) as u32,
                        max_width: limits.max_width,
                        max_height: limits.max_height,
                    });
                }
                width = width.max(end_x);
                height = height.max(y + 6);
                ensure_canvas(
                    &mut pixels,
                    &mut canvas_w,
                    &mut canvas_h,
                    width,
                    height,
                    transparent_bg,
                    limits,
                )?;
                paint_sixel_run(&mut pixels, canvas_w, x, y, count, mask, palette[color_idx]);
                x = end_x;
            }
            b'$' => {
                x = 0;
            }
            b'-' => {
                x = 0;
                y = y.saturating_add(6);
                if y > max_h {
                    return Err(ImageError::DimensionsTooLarge {
                        width: width.min(u32::MAX as usize) as u32,
                        height: y.min(u32::MAX as usize) as u32,
                        max_width: limits.max_width,
                        max_height: limits.max_height,
                    });
                }
            }
            0x3f..=0x7e => {
                let mask = b - 0x3f;
                let end_x = x.saturating_add(1);
                if end_x > max_w || y.saturating_add(6) > max_h {
                    return Err(ImageError::DimensionsTooLarge {
                        width: end_x.min(u32::MAX as usize) as u32,
                        height: y.saturating_add(6).min(u32::MAX as usize) as u32,
                        max_width: limits.max_width,
                        max_height: limits.max_height,
                    });
                }
                width = width.max(end_x);
                height = height.max(y + 6);
                ensure_canvas(
                    &mut pixels,
                    &mut canvas_w,
                    &mut canvas_h,
                    width,
                    height,
                    transparent_bg,
                    limits,
                )?;
                paint_sixel_run(&mut pixels, canvas_w, x, y, 1, mask, palette[color_idx]);
                x = end_x;
            }
            _ => {}
        }
    }

    let final_w = raster_w.unwrap_or(width as u32);
    let final_h = raster_h.unwrap_or(height as u32);
    if final_w == 0 || final_h == 0 {
        return Err(ImageError::InvalidDimensions {
            width: final_w,
            height: final_h,
        });
    }
    limits.validate_dimensions(final_w, final_h)?;

    let out = crop_canvas(&pixels, canvas_w, final_w as usize, final_h as usize);
    DecodedImage::from_rgba(ImageProtocol::Sixel, final_w, final_h, out, limits)
}

fn read_params(body: &[u8], i: &mut usize) -> Vec<u32> {
    let mut params = Vec::new();
    let mut cur: Option<u32> = None;
    while *i < body.len() {
        let b = body[*i];
        if b.is_ascii_digit() {
            let d = u32::from(b - b'0');
            cur = Some(cur.unwrap_or(0).saturating_mul(10).saturating_add(d));
            *i += 1;
        } else if b == b';' {
            params.push(cur.unwrap_or(0));
            cur = None;
            *i += 1;
        } else {
            break;
        }
    }
    if let Some(v) = cur {
        params.push(v);
    }
    params
}

fn ensure_canvas(
    pixels: &mut Vec<u8>,
    canvas_w: &mut usize,
    canvas_h: &mut usize,
    need_w: usize,
    need_h: usize,
    transparent_bg: bool,
    limits: &ImageLimits,
) -> Result<(), ImageError> {
    if need_w <= *canvas_w && need_h <= *canvas_h {
        return Ok(());
    }
    let new_w = (*canvas_w).max(need_w);
    let new_h = (*canvas_h).max(need_h);
    let bytes = limits.validate_dimensions(new_w as u32, new_h as u32)?;
    let fill_alpha = if transparent_bg { 0u8 } else { 0xffu8 };
    let mut next = vec![0u8; bytes];
    if fill_alpha == 0xff {
        for px in next.as_chunks_mut::<4>().0 {
            px[3] = 0xff;
        }
    }
    let old_row_bytes = (*canvas_w) * 4;
    let new_row_bytes = new_w * 4;
    for row in 0..*canvas_h {
        let src = &pixels[row * old_row_bytes..(row + 1) * old_row_bytes];
        let dst = &mut next[row * new_row_bytes..row * new_row_bytes + old_row_bytes];
        dst.copy_from_slice(src);
    }
    *pixels = next;
    *canvas_w = new_w;
    *canvas_h = new_h;
    Ok(())
}

fn paint_sixel_run(
    pixels: &mut [u8],
    canvas_w: usize,
    x: usize,
    y: usize,
    count: usize,
    mask: u8,
    rgba: [u8; 4],
) {
    if mask == 0 {
        return;
    }
    for bit in 0..6 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let row_start = (y + bit) * canvas_w * 4;
        for dx in 0..count {
            let off = row_start + (x + dx) * 4;
            if let Some(dst) = pixels.get_mut(off..off + 4) {
                dst.copy_from_slice(&rgba);
            }
        }
    }
}

fn crop_canvas(src: &[u8], src_w: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    if src_w == dst_w && src.len() == dst_w * dst_h * 4 {
        return src.to_vec();
    }
    let mut out = vec![0u8; dst_w * dst_h * 4];
    let copy_cols = src_w.min(dst_w) * 4;
    for row in 0..dst_h {
        let s_off = row * src_w * 4;
        let d_off = row * dst_w * 4;
        if let (Some(s), Some(d)) = (
            src.get(s_off..s_off + copy_cols),
            out.get_mut(d_off..d_off + copy_cols),
        ) {
            d.copy_from_slice(s);
        }
    }
    out
}

fn rgb_percent_to_rgba(r: u32, g: u32, b: u32) -> [u8; 4] {
    let scale = |v: u32| ((v.min(100) * 255) / 100) as u8;
    [scale(r), scale(g), scale(b), 0xff]
}

fn hls_to_rgba(h: u32, l: u32, s: u32) -> [u8; 4] {
    let hf = (h % 360) as f32 / 60.0;
    let lf = l.min(100) as f32 / 100.0;
    let sf = s.min(100) as f32 / 100.0;
    let c = (1.0 - (2.0 * lf - 1.0).abs()) * sf;
    let x = c * (1.0 - ((hf % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match hf as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = lf - c / 2.0;
    let to_u8 = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    [to_u8(r1), to_u8(g1), to_u8(b1), 0xff]
}

fn default_palette() -> [[u8; 4]; MAX_PALETTE] {
    let mut pal = [[0, 0, 0, 0xff]; MAX_PALETTE];
    const BASE16: [[u8; 3]; 16] = [
        [0, 0, 0],
        [51, 51, 204],
        [204, 33, 33],
        [51, 204, 51],
        [204, 51, 204],
        [51, 204, 204],
        [204, 204, 51],
        [135, 135, 135],
        [66, 66, 66],
        [84, 84, 153],
        [153, 66, 66],
        [84, 153, 84],
        [153, 84, 153],
        [84, 153, 153],
        [153, 153, 84],
        [204, 204, 204],
    ];
    for (slot, rgb) in pal.iter_mut().zip(BASE16.iter()) {
        *slot = [rgb[0], rgb[1], rgb[2], 0xff];
    }
    pal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_sixel_rgb_repeat_and_newline() {
        let limits = ImageLimits::default();
        // 4x12 image: red top band, blue bottom band.
        let data = b"\"1;1;4;12#1;2;100;0;0!4~-#2;2;0;0;100!4~";
        let img = decode_sixel(data, true, &limits).expect("decode sixel");
        assert_eq!((img.width, img.height), (4, 12));
        // BGRA red at (0, 0)
        assert_eq!(&img.bgra[..4], &[0, 0, 255, 255]);
        // BGRA blue at (0, 6)
        let row6 = 6 * 4 * 4;
        assert_eq!(&img.bgra[row6..row6 + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn rejects_oversized_raster_repeat_bomb_and_truncated_sixel() {
        let limits = ImageLimits {
            max_width: 64,
            max_height: 64,
            max_pixels: 4096,
            max_sixel_repeat: 64,
            ..ImageLimits::default()
        };
        assert!(matches!(
            decode_sixel(b"\"1;1;5000;5000#1~", true, &limits),
            Err(ImageError::DimensionsTooLarge { .. })
        ));
        assert!(matches!(
            decode_sixel(b"#1!999999~", true, &limits),
            Err(ImageError::MalformedControl(_))
        ));
        assert!(matches!(
            decode_sixel(b"#1!4", true, &limits),
            Err(ImageError::Truncated)
        ));
        assert!(matches!(
            decode_sixel(b"", true, &limits),
            Err(ImageError::Truncated)
        ));
        // HLS color definition works without panic.
        let hls = decode_sixel(b"#3;1;120;50;100~", false, &limits).expect("hls sixel");
        assert_eq!((hls.width, hls.height), (1, 6));
        assert!(hls.bgra[1] > 200); // Green channel high at hue 120.
    }
}
