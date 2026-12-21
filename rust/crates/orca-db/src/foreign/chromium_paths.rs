//! Where Chromium browsers keep cookies on each OS. Ports browser-cookie-source-profiles.ts,
//! linux-browser-root.ts and chromium-cookie-path.ts. Keychain and keyring names belong to T63.

use std::path::{Path, PathBuf};

use super::Env;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug)]
pub struct ChromiumBrowser {
    pub family: &'static str,
    pub label: &'static str,
    mac_root: Option<&'static str>,
    win_root: Option<&'static str>,
    linux_root: Option<&'static str>,
    linux_flatpak_id: Option<&'static str>,
    /// Relative to `$HOME`.
    linux_snap_root: Option<&'static str>,
}

const fn browser(family: &'static str, label: &'static str) -> ChromiumBrowser {
    ChromiumBrowser {
        family,
        label,
        mac_root: None,
        win_root: None,
        linux_root: None,
        linux_flatpak_id: None,
        linux_snap_root: None,
    }
}

pub const CHROMIUM_BROWSERS: [ChromiumBrowser; 8] = [
    ChromiumBrowser {
        mac_root: Some("Google/Chrome"),
        win_root: Some("Google/Chrome/User Data"),
        linux_root: Some("google-chrome"),
        linux_flatpak_id: Some("com.google.Chrome"),
        ..browser("chrome", "Google Chrome")
    },
    ChromiumBrowser {
        mac_root: Some("Microsoft Edge"),
        win_root: Some("Microsoft/Edge/User Data"),
        linux_root: Some("microsoft-edge"),
        linux_flatpak_id: Some("com.microsoft.Edge"),
        ..browser("edge", "Microsoft Edge")
    },
    ChromiumBrowser {
        mac_root: Some("Arc/User Data"),
        ..browser("arc", "Arc")
    },
    ChromiumBrowser {
        mac_root: Some("BraveSoftware/Brave-Browser"),
        win_root: Some("BraveSoftware/Brave-Browser/User Data"),
        linux_root: Some("BraveSoftware/Brave-Browser"),
        linux_flatpak_id: Some("com.brave.Browser"),
        linux_snap_root: Some("snap/brave/current/.config/BraveSoftware/Brave-Browser"),
        ..browser("brave", "Brave")
    },
    ChromiumBrowser {
        mac_root: Some("Chromium"),
        win_root: Some("Chromium/User Data"),
        linux_root: Some("chromium"),
        linux_flatpak_id: Some("org.chromium.Chromium"),
        linux_snap_root: Some("snap/chromium/common/chromium"),
        ..browser("chromium", "Chromium")
    },
    ChromiumBrowser {
        mac_root: Some("Comet"),
        win_root: Some("Perplexity/Comet/User Data"),
        ..browser("comet", "Comet")
    },
    ChromiumBrowser {
        mac_root: Some("net.imput.helium"),
        ..browser("helium", "Helium")
    },
    ChromiumBrowser {
        mac_root: Some("Vivaldi"),
        win_root: Some("Vivaldi/User Data"),
        linux_root: Some("vivaldi"),
        linux_flatpak_id: Some("com.vivaldi.Vivaldi"),
        linux_snap_root: Some("snap/vivaldi/current/.config/vivaldi"),
        ..browser("vivaldi", "Vivaldi")
    },
];

impl ChromiumBrowser {
    /// The profile root on `platform`; `None` when the browser has no install there. It also holds
    /// `Local State`, which carries the wrapped cookie key on Windows.
    pub fn root(&self, platform: Platform, env: Env<'_>) -> Option<PathBuf> {
        let dir = |name| {
            env(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        match platform {
            Platform::MacOs => Some(
                dir("HOME")?
                    .join("Library/Application Support")
                    .join(self.mac_root?),
            ),
            Platform::Windows => Some(dir("LOCALAPPDATA")?.join(self.win_root?)),
            Platform::Linux => self.linux_install(&dir("HOME")?, dir("XDG_CONFIG_HOME")),
        }
    }

    /// Native, Flatpak and Snap installs can coexist; the most recently used one wins.
    fn linux_install(&self, home: &Path, config: Option<PathBuf>) -> Option<PathBuf> {
        let root = self.linux_root?;
        let native = config.unwrap_or_else(|| home.join(".config")).join(root);
        let flatpak = self
            .linux_flatpak_id
            .map(|id| home.join(".var/app").join(id).join("config").join(root));
        let snap = self.linux_snap_root.map(|root| home.join(root));
        let newest = [Some(native.clone()), flatpak, snap]
            .into_iter()
            .flatten()
            .filter_map(|root| {
                let meta = root.join("Local State").metadata().ok()?;
                Some((meta.is_file().then(|| meta.modified().ok())??, root))
            })
            // `max_by_key` keeps the last of equals; reversing makes the native install win ties.
            .rev()
            .max_by_key(|(modified, _)| *modified);
        Some(newest.map_or(native, |(_, root)| root))
    }
}

/// The cookie database of one profile. `profile` comes from browser files, so it must be a plain
/// folder name. Chromium 96+ uses `Network/Cookies`; older profiles keep `Cookies` at the root.
pub fn cookies_path(root: &Path, profile: &str) -> Option<PathBuf> {
    if profile.is_empty()
        || profile == "."
        || profile.contains("..")
        || profile.contains(['/', '\\', '\0', ':'])
    {
        return None;
    }
    let profile = root.join(profile);
    [profile.join("Network/Cookies"), profile.join("Cookies")]
        .into_iter()
        .find(|path| path.exists())
}
