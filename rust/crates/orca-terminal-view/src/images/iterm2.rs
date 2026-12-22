//! iTerm2 inline image protocol parser (`OSC 1337;File=[params]:<base64> BEL|ST`).

use super::{
    DecodedImage, ImageError, ImageLimits, ImageProtocol, ImageSizeHint, decode_base64_bounded,
    decode_png,
};

#[derive(Clone, Debug)]
pub struct ITerm2Image {
    pub image: DecodedImage,
    pub size_hint: ImageSizeHint,
}

/// Parse the body after `OSC 1337;File=`. Returns `Ok(None)` when `inline=1` is absent.
pub fn parse_iterm2_file(
    body: &[u8],
    limits: &ImageLimits,
) -> Result<Option<ITerm2Image>, ImageError> {
    let Some(colon) = body.iter().position(|&b| b == b':') else {
        return Err(ImageError::MalformedControl("missing ':' in OSC 1337 File"));
    };
    let param_bytes = &body[..colon];
    let payload_b64 = &body[colon + 1..];

    let param_str = std::str::from_utf8(param_bytes)
        .map_err(|_| ImageError::MalformedControl("non-utf8 OSC 1337 params"))?;

    let mut inline = false;
    let mut preserve_aspect = true;
    let mut cols = None;
    let mut rows = None;

    for pair in param_str.split(';') {
        if pair.is_empty() {
            continue;
        }
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        match k {
            "inline" => inline = v == "1",
            "preserveAspectRatio" => preserve_aspect = v != "0",
            "width" => cols = parse_cell_dimension(v),
            "height" => rows = parse_cell_dimension(v),
            "size" => {
                if let Ok(sz) = v.parse::<usize>()
                    && sz > limits.max_encoded_bytes
                {
                    return Err(ImageError::PayloadTooLarge {
                        bytes: sz,
                        max_bytes: limits.max_encoded_bytes,
                    });
                }
            }
            _ => {}
        }
    }

    if !inline {
        return Ok(None);
    }
    if payload_b64.is_empty() {
        return Err(ImageError::Truncated);
    }

    let raw = decode_base64_bounded(payload_b64, limits.max_encoded_bytes)?;
    let image = decode_png(ImageProtocol::ITerm2, &raw, limits)?;
    Ok(Some(ITerm2Image {
        image,
        size_hint: ImageSizeHint {
            cols,
            rows,
            preserve_aspect,
        },
    }))
}

fn parse_cell_dimension(spec: &str) -> Option<u32> {
    if spec == "auto" || spec.ends_with("px") || spec.ends_with('%') {
        return None;
    }
    spec.parse::<u32>().ok().filter(|&n| n > 0 && n <= 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::tests::encode_test_png;
    use base64::Engine as _;

    #[test]
    fn parses_valid_inline_png_and_rejects_bad_inputs() {
        let limits = ImageLimits::default();
        let png = encode_test_png(3, 2, [0xaa, 0xbb, 0xcc, 0xff]);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let body = format!("inline=1;width=6;height=2;preserveAspectRatio=0:{b64}");
        let parsed = parse_iterm2_file(body.as_bytes(), &limits)
            .expect("parse ok")
            .expect("inline image");
        assert_eq!((parsed.image.width, parsed.image.height), (3, 2));
        assert_eq!(parsed.size_hint.cols, Some(6));
        assert_eq!(parsed.size_hint.rows, Some(2));
        assert!(!parsed.size_hint.preserve_aspect);
        assert_eq!(&parsed.image.bgra[..4], &[0xcc, 0xbb, 0xaa, 0xff]);

        // Non-inline downloads are skipped.
        assert!(matches!(
            parse_iterm2_file(format!("inline=0:{b64}").as_bytes(), &limits),
            Ok(None)
        ));

        // Oversized declared size rejected without decoding.
        assert!(matches!(
            parse_iterm2_file(b"inline=1;size=999999999:AAAA", &limits),
            Err(ImageError::PayloadTooLarge { .. })
        ));

        // Missing colon, empty payload, and truncated PNG rejected cleanly.
        assert!(matches!(
            parse_iterm2_file(b"inline=1", &limits),
            Err(ImageError::MalformedControl(_))
        ));
        assert!(matches!(
            parse_iterm2_file(b"inline=1:", &limits),
            Err(ImageError::Truncated)
        ));
        let half_b64 = base64::engine::general_purpose::STANDARD.encode(&png[..png.len() / 2]);
        assert!(parse_iterm2_file(format!("inline=1:{half_b64}").as_bytes(), &limits).is_err());
    }
}
