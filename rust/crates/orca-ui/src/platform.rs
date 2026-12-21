//! Cross-platform UI rules matching `docs/STYLEGUIDE.md`.

/// Desktop operating systems supported by the Orca GPUI shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlatformKind {
    MacOs,
    Linux,
    Windows,
}

impl PlatformKind {
    #[must_use]
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }

    #[must_use]
    pub const fn is_mac(self) -> bool {
        matches!(self, Self::MacOs)
    }

    #[must_use]
    pub const fn mod_key_label(self) -> &'static str {
        if self.is_mac() { "⌘" } else { "Ctrl" }
    }

    #[must_use]
    pub const fn shift_key_label(self) -> &'static str {
        if self.is_mac() { "⇧" } else { "Shift" }
    }

    #[must_use]
    pub const fn alt_key_label(self) -> &'static str {
        if self.is_mac() { "⌥" } else { "Alt" }
    }

    /// Mirrors `.titlebar-traffic-light-pad` in `main.css` (`80px / zoom`).
    #[must_use]
    pub fn traffic_light_pad(self, zoom_factor: f32) -> f32 {
        if !self.is_mac() {
            return 0.0;
        }
        let zoom = if zoom_factor.is_finite() && zoom_factor > 0.1 {
            zoom_factor
        } else {
            1.0
        };
        80.0 / zoom
    }

    /// Whether shortcut combos render adjacent glyphs (macOS) or `+` separators.
    #[must_use]
    pub const fn uses_compact_shortcut_glyphs(self) -> bool {
        self.is_mac()
    }
}

#[must_use]
pub const fn is_mac() -> bool {
    PlatformKind::current().is_mac()
}

#[must_use]
pub const fn mod_key_label() -> &'static str {
    PlatformKind::current().mod_key_label()
}

#[must_use]
pub const fn shift_key_label() -> &'static str {
    PlatformKind::current().shift_key_label()
}

#[must_use]
pub fn traffic_light_pad(zoom_factor: f32) -> f32 {
    PlatformKind::current().traffic_light_pad(zoom_factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_light_pad_scales_on_macos_and_is_zero_elsewhere() {
        assert_eq!(PlatformKind::MacOs.traffic_light_pad(1.0), 80.0);
        assert_eq!(PlatformKind::MacOs.traffic_light_pad(2.0), 40.0);
        assert_eq!(PlatformKind::MacOs.traffic_light_pad(0.0), 80.0);
        assert_eq!(PlatformKind::Linux.traffic_light_pad(1.0), 0.0);
        assert_eq!(PlatformKind::Windows.traffic_light_pad(1.0), 0.0);
    }

    #[test]
    fn shortcut_labels_match_platform() {
        assert_eq!(PlatformKind::MacOs.mod_key_label(), "⌘");
        assert_eq!(PlatformKind::Linux.mod_key_label(), "Ctrl");
        assert_eq!(PlatformKind::Windows.mod_key_label(), "Ctrl");
        assert_eq!(PlatformKind::MacOs.shift_key_label(), "⇧");
        assert_eq!(PlatformKind::Windows.shift_key_label(), "Shift");
    }
}
