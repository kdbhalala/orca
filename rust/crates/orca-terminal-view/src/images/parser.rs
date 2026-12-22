//! Streaming byte scanner extracting Kitty APC, iTerm2 OSC 1337, and Sixel DCS
//! sequences across arbitrary PTY chunk boundaries.

use super::iterm2::parse_iterm2_file;
use super::kitty::{KittyAssembler, KittyDelete, KittyResult};
use super::sixel::decode_sixel;
use super::{DecodedImage, ImageLimits, ImageSizeHint};

#[derive(Clone, Debug)]
pub enum ImageDeleteTarget {
    All,
    ById(u64),
}

#[derive(Clone, Debug)]
pub enum ImageCommand {
    Show {
        id: Option<u64>,
        image: DecodedImage,
        display: bool,
        size_hint: ImageSizeHint,
    },
    Delete(ImageDeleteTarget),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanState {
    Ground,
    Esc,
    /// Saw `ESC _`, waiting for `G`.
    ApcStart,
    /// Inside Kitty APC `G...`, collecting until `ESC \`.
    KittyBody,
    KittyEsc,
    /// Inside `ESC ]`, checking for `1337;File=`.
    OscPrefix,
    /// Collecting iTerm2 `1337;File=...` body until BEL or `ESC \`.
    ItermBody,
    ItermEsc,
    /// Inside `ESC P`, reading DCS params until `q` (Sixel) or abort.
    DcsParams,
    /// Inside Sixel DCS body until `ESC \`.
    SixelBody,
    SixelEsc,
}

/// Stateful parser safe for untrusted PTY streams (strictly bounded buffers).
#[derive(Debug)]
pub struct InlineImageScanner {
    state: ScanState,
    buf: Vec<u8>,
    overflow: bool,
    dcs_transparent: bool,
    limits: ImageLimits,
    kitty: KittyAssembler,
}

impl Default for InlineImageScanner {
    fn default() -> Self {
        Self::new(ImageLimits::default())
    }
}

impl InlineImageScanner {
    #[must_use]
    pub fn new(limits: ImageLimits) -> Self {
        Self {
            state: ScanState::Ground,
            buf: Vec::new(),
            overflow: false,
            dcs_transparent: false,
            limits,
            kitty: KittyAssembler::new(),
        }
    }

    #[must_use]
    pub const fn limits(&self) -> &ImageLimits {
        &self.limits
    }

    /// Scans `data`, pushing any decoded image commands into `out`.
    pub fn scan(&mut self, data: &[u8], out: &mut Vec<ImageCommand>) {
        let mut i = 0;
        let len = data.len();
        while i < len {
            if self.state == ScanState::Ground {
                match data[i..].iter().position(|&b| b == 0x1b) {
                    Some(rel) => {
                        self.state = ScanState::Esc;
                        i += rel + 1;
                    }
                    None => break,
                }
                continue;
            }
            let b = data[i];
            i += 1;
            match self.state {
                ScanState::Ground => {
                    if b == 0x1b {
                        self.state = ScanState::Esc;
                    }
                }
                ScanState::Esc => match b {
                    b'_' => self.state = ScanState::ApcStart,
                    b']' => {
                        self.buf.clear();
                        self.overflow = false;
                        self.state = ScanState::OscPrefix;
                    }
                    b'P' => {
                        self.buf.clear();
                        self.overflow = false;
                        self.dcs_transparent = false;
                        self.state = ScanState::DcsParams;
                    }
                    0x1b => {}
                    _ => self.state = ScanState::Ground,
                },
                ScanState::ApcStart => {
                    if b == b'G' {
                        self.buf.clear();
                        self.overflow = false;
                        self.state = ScanState::KittyBody;
                    } else if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::KittyBody => match b {
                    0x1b => self.state = ScanState::KittyEsc,
                    0x18 | 0x1a => self.abort(),
                    _ => self.push_bounded(b, self.max_b64_buf()),
                },
                ScanState::KittyEsc => {
                    if b == b'\\' {
                        self.finish_kitty(out);
                    } else {
                        self.abort();
                    }
                }
                ScanState::OscPrefix => match b {
                    0x07 | 0x18 | 0x1a => self.abort(),
                    0x1b => self.state = ScanState::Esc,
                    _ => {
                        self.buf.push(b);
                        const PREFIX: &[u8] = b"1337;File=";
                        if self.buf == PREFIX {
                            self.buf.clear();
                            self.state = ScanState::ItermBody;
                        } else if !PREFIX.starts_with(&self.buf) {
                            self.abort();
                        }
                    }
                },
                ScanState::ItermBody => match b {
                    0x07 => self.finish_iterm(out),
                    0x1b => self.state = ScanState::ItermEsc,
                    0x18 | 0x1a => self.abort(),
                    _ => self.push_bounded(b, self.max_b64_buf()),
                },
                ScanState::ItermEsc => {
                    if b == b'\\' {
                        self.finish_iterm(out);
                    } else {
                        self.abort();
                    }
                }
                ScanState::DcsParams => match b {
                    b'q' => {
                        let text = std::str::from_utf8(&self.buf).unwrap_or("");
                        let p2 = text.split(';').nth(1).unwrap_or("");
                        self.dcs_transparent = p2 == "1";
                        self.buf.clear();
                        self.overflow = false;
                        self.state = ScanState::SixelBody;
                    }
                    b'0'..=b'9' | b';' if self.buf.len() < 32 => self.buf.push(b),
                    0x1b => self.state = ScanState::Esc,
                    _ => self.abort(),
                },
                ScanState::SixelBody => match b {
                    0x1b => self.state = ScanState::SixelEsc,
                    0x18 | 0x1a => self.abort(),
                    _ => self.push_bounded(b, self.limits.max_encoded_bytes),
                },
                ScanState::SixelEsc => {
                    if b == b'\\' {
                        self.finish_sixel(out);
                    } else {
                        self.abort();
                    }
                }
            }
        }
    }

    fn max_b64_buf(&self) -> usize {
        self.limits
            .max_encoded_bytes
            .saturating_mul(4)
            .saturating_div(3)
            .saturating_add(4096)
    }

    fn push_bounded(&mut self, b: u8, cap: usize) {
        if self.buf.len() >= cap {
            self.overflow = true;
        } else {
            self.buf.push(b);
        }
    }

    fn abort(&mut self) {
        self.buf.clear();
        self.overflow = false;
        self.state = ScanState::Ground;
    }

    fn finish_kitty(&mut self, out: &mut Vec<ImageCommand>) {
        self.state = ScanState::Ground;
        let body = std::mem::take(&mut self.buf);
        if self.overflow {
            self.overflow = false;
            self.kitty.reset();
            return;
        }
        if let Ok(result) = self.kitty.feed(&body, &self.limits) {
            match result {
                KittyResult::Image {
                    id,
                    image,
                    display,
                    size_hint,
                } => out.push(ImageCommand::Show {
                    id,
                    image,
                    display,
                    size_hint,
                }),
                KittyResult::Delete(target) => {
                    let mapped = match target {
                        KittyDelete::All => ImageDeleteTarget::All,
                        KittyDelete::ById(id) => ImageDeleteTarget::ById(id),
                    };
                    out.push(ImageCommand::Delete(mapped));
                }
                KittyResult::PendingChunk | KittyResult::Ignored => {}
            }
        }
    }

    fn finish_iterm(&mut self, out: &mut Vec<ImageCommand>) {
        self.state = ScanState::Ground;
        let body = std::mem::take(&mut self.buf);
        if self.overflow {
            self.overflow = false;
            return;
        }
        if let Ok(Some(parsed)) = parse_iterm2_file(&body, &self.limits) {
            out.push(ImageCommand::Show {
                id: None,
                image: parsed.image,
                display: true,
                size_hint: parsed.size_hint,
            });
        }
    }

    fn finish_sixel(&mut self, out: &mut Vec<ImageCommand>) {
        self.state = ScanState::Ground;
        let body = std::mem::take(&mut self.buf);
        if self.overflow {
            self.overflow = false;
            return;
        }
        if let Ok(image) = decode_sixel(&body, self.dcs_transparent, &self.limits) {
            out.push(ImageCommand::Show {
                id: None,
                image,
                display: true,
                size_hint: ImageSizeHint::default(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::tests::encode_test_png;
    use base64::Engine as _;

    #[test]
    fn scans_all_three_protocols_across_split_chunks() {
        let mut scanner = InlineImageScanner::default();
        let mut out = Vec::new();
        let png = encode_test_png(2, 2, [20, 40, 60, 255]);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);

        let stream = format!(
            "hello \x1b_Ga=T,f=100;{b64}\x1b\\\
             mid \x1b]1337;File=inline=1:{b64}\x07\
             end \x1bP0;1q\"1;1;2;6#1;2;0;100;0!2~\x1b\\"
        );
        let bytes = stream.as_bytes();
        // Split across tiny chunks to exercise streaming state transitions.
        for chunk in bytes.chunks(7) {
            scanner.scan(chunk, &mut out);
        }
        assert_eq!(out.len(), 3);
        assert!(matches!(out[0], ImageCommand::Show { .. }));
        assert!(matches!(out[1], ImageCommand::Show { .. }));
        assert!(matches!(out[2], ImageCommand::Show { .. }));
    }

    #[test]
    fn oversized_sequence_is_dropped_without_blocking_later_images() {
        let limits = ImageLimits {
            max_encoded_bytes: 128,
            ..ImageLimits::default()
        };
        let mut scanner = InlineImageScanner::new(limits);
        let mut out = Vec::new();
        let mut bad = Vec::from(&b"\x1b_Ga=T,f=100;"[..]);
        bad.extend(std::iter::repeat_n(b'A', 512));
        bad.extend_from_slice(b"\x1b\\");
        scanner.scan(&bad, &mut out);
        assert!(out.is_empty());

        scanner.scan(b"\x1bP0;1q\"1;1;2;6#1;2;100;0;0!2~\x1b\\", &mut out);
        assert_eq!(out.len(), 1);
    }
}
