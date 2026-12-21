use serde::{Deserialize, Serialize};

/// sRGB color with normalized channels in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    /// Matches `ACCENT_INK_DARK` (`#171717`) in `src/shared/color/accent-ink.ts`.
    pub const ACCENT_INK_DARK: Self = Self::from_rgb_u8(0x17, 0x17, 0x17);
    /// Matches `ACCENT_INK_LIGHT` (`#fafafa`) in `src/shared/color/accent-ink.ts`.
    pub const ACCENT_INK_LIGHT: Self = Self::from_rgb_u8(0xfa, 0xfa, 0xfa);

    #[must_use]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    #[must_use]
    pub const fn from_rgb_u8(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    #[must_use]
    pub const fn from_rgba_u8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    #[must_use]
    pub fn to_rgb_u8(self) -> [u8; 3] {
        [
            clamp_channel_u8(self.r),
            clamp_channel_u8(self.g),
            clamp_channel_u8(self.b),
        ]
    }

    #[must_use]
    pub fn to_hex_rgb(self) -> String {
        let [r, g, b] = self.to_rgb_u8();
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    /// Parses `#rgb`, `#rrggbb`, or `#rrggbbaa`.
    #[must_use]
    pub fn from_hex(input: &str) -> Option<Self> {
        let hex = input.trim().strip_prefix('#')?;
        match hex.len() {
            3 => {
                let r = parse_hex_nibble(hex.as_bytes()[0])?;
                let g = parse_hex_nibble(hex.as_bytes()[1])?;
                let b = parse_hex_nibble(hex.as_bytes()[2])?;
                Some(Self::from_rgb_u8(r * 17, g * 17, b * 17))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::from_rgb_u8(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::from_rgba_u8(r, g, b, a as f32 / 255.0))
            }
            _ => None,
        }
    }

    /// WCAG relative luminance, 0.0 (black) to 1.0 (white).
    #[must_use]
    pub fn luminance(self) -> f32 {
        0.2126 * linearize(self.r) + 0.7152 * linearize(self.g) + 0.0722 * linearize(self.b)
    }

    /// WCAG contrast ratio between two opaque colors.
    #[must_use]
    pub fn contrast_ratio(self, other: Self) -> f32 {
        let l1 = self.luminance();
        let l2 = other.luminance();
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// Alpha-composites `self` over an opaque `background`.
    #[must_use]
    pub fn over(self, background: Self) -> Self {
        let a = self.a.clamp(0.0, 1.0);
        Self {
            r: self.r * a + background.r * (1.0 - a),
            g: self.g * a + background.g * (1.0 - a),
            b: self.b * a + background.b * (1.0 - a),
            a: 1.0,
        }
    }

    /// Equivalent to CSS `color-mix(in srgb, self percent%, other)`.
    #[must_use]
    pub fn mix(self, other: Self, percent: f32) -> Self {
        let p = (percent / 100.0).clamp(0.0, 1.0);
        let q = 1.0 - p;
        Self {
            r: self.r * p + other.r * q,
            g: self.g * p + other.g * q,
            b: self.b * p + other.b * q,
            a: self.a * p + other.a * q,
        }
    }

    /// Picks near-black or near-white ink with higher contrast on `self`.
    #[must_use]
    pub fn accent_ink(self) -> Self {
        if self.contrast_ratio(Self::ACCENT_INK_LIGHT) > self.contrast_ratio(Self::ACCENT_INK_DARK)
        {
            Self::ACCENT_INK_LIGHT
        } else {
            Self::ACCENT_INK_DARK
        }
    }

    /// Pushes `self` toward black (on light surfaces) or white until contrast >= `minimum`.
    #[must_use]
    pub fn readable_on(self, surfaces: &[Self], light: bool, minimum: f32) -> Self {
        let extreme = if light { Self::BLACK } else { Self::WHITE };
        for step in 0..=20 {
            let candidate = extreme.mix(self, (step as f32 / 20.0) * 100.0);
            if surfaces
                .iter()
                .all(|surface| candidate.contrast_ratio(*surface) >= minimum)
            {
                return candidate;
            }
        }
        extreme
    }
}

/// Design-token color value preserving unresolved external CSS variable references.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorValue {
    Rgba(Rgba),
    /// References a CSS custom property defined outside `main.css` (for example Tailwind palette).
    ExternalRef(&'static str),
    /// Depends on a runtime theme expression that cannot be folded statically.
    Dynamic(&'static str),
}

impl ColorValue {
    #[must_use]
    pub const fn as_rgba(self) -> Option<Rgba> {
        match self {
            Self::Rgba(c) => Some(c),
            Self::ExternalRef(_) | Self::Dynamic(_) => None,
        }
    }
}

/// Parses `#hex`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`, and basic keywords.
#[must_use]
pub fn parse_css_color(input: &str) -> Option<Rgba> {
    let trimmed = input.trim();
    if trimmed.eq_ignore_ascii_case("transparent") {
        return Some(Rgba::TRANSPARENT);
    }
    if trimmed.eq_ignore_ascii_case("black") {
        return Some(Rgba::BLACK);
    }
    if trimmed.eq_ignore_ascii_case("white") {
        return Some(Rgba::WHITE);
    }
    if trimmed.starts_with('#') {
        return Rgba::from_hex(trimmed);
    }
    if let Some(inner) = strip_fn(trimmed, "rgb").or_else(|| strip_fn(trimmed, "rgba")) {
        return parse_rgb_fn(inner);
    }
    if let Some(inner) = strip_fn(trimmed, "hsl").or_else(|| strip_fn(trimmed, "hsla")) {
        return parse_hsl_fn(inner);
    }
    None
}

fn clamp_channel_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn parse_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn linearize(channel: f32) -> f32 {
    let c = channel.clamp(0.0, 1.0);
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn strip_fn<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(name)?;
    let rest = rest.strip_prefix('(')?.strip_suffix(')')?;
    Some(rest.trim())
}

fn parse_alpha(token: &str) -> Option<f32> {
    let t = token.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let v = pct.trim().parse::<f32>().ok()?;
        Some((v / 100.0).clamp(0.0, 1.0))
    } else {
        let v = t.parse::<f32>().ok()?;
        Some(v.clamp(0.0, 1.0))
    }
}

fn parse_rgb_fn(inner: &str) -> Option<Rgba> {
    let (channels, alpha) = if let Some((left, right)) = inner.split_once('/') {
        (left.trim(), Some(parse_alpha(right)?))
    } else {
        (inner, None)
    };
    let parts: Vec<&str> = if channels.contains(',') {
        channels.split(',').map(str::trim).collect()
    } else {
        channels.split_whitespace().collect()
    };
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let parse_chan = |s: &str| -> Option<f32> {
        if let Some(pct) = s.strip_suffix('%') {
            Some((pct.trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0))
        } else {
            Some((s.parse::<f32>().ok()? / 255.0).clamp(0.0, 1.0))
        }
    };
    let a = if let Some(a) = alpha {
        a
    } else if parts.len() == 4 {
        parse_alpha(parts[3])?
    } else {
        1.0
    };
    Some(Rgba::new(
        parse_chan(parts[0])?,
        parse_chan(parts[1])?,
        parse_chan(parts[2])?,
        a,
    ))
}

fn parse_hsl_fn(inner: &str) -> Option<Rgba> {
    let (channels, alpha) = if let Some((left, right)) = inner.split_once('/') {
        (left.trim(), Some(parse_alpha(right)?))
    } else {
        (inner, None)
    };
    let parts: Vec<&str> = if channels.contains(',') {
        channels.split(',').map(str::trim).collect()
    } else {
        channels.split_whitespace().collect()
    };
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let h = parts[0]
        .strip_suffix("deg")
        .unwrap_or(parts[0])
        .parse::<f32>()
        .ok()?
        .rem_euclid(360.0)
        / 360.0;
    let s = (parts[1].strip_suffix('%')?.parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
    let l = (parts[2].strip_suffix('%')?.parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
    let a = if let Some(a) = alpha {
        a
    } else if parts.len() == 4 {
        parse_alpha(parts[3])?
    } else {
        1.0
    };

    let (r, g, b) = if s == 0.0 {
        (l, l, l)
    } else {
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        (
            hue_to_rgb(p, q, h + 1.0 / 3.0),
            hue_to_rgb(p, q, h),
            hue_to_rgb(p, q, h - 1.0 / 3.0),
        )
    };
    Some(Rgba::new(r, g, b, a))
}

fn hue_to_rgb(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 1.0 / 2.0 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}
