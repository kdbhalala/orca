//! The unread count on the app's dock or taskbar entry. The OS is touched only when it changes.

use crate::desktop::DesktopPermit;

#[cfg(target_os = "linux")]
#[path = "badge/linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "badge/macos.rs"]
mod os;
#[cfg(windows)]
#[path = "badge/windows.rs"]
mod os;

pub struct Badge {
    shown: u32,
    os: os::Badge,
}

impl Badge {
    #[must_use]
    pub fn new(_permit: DesktopPermit) -> Self {
        Self {
            shown: 0,
            os: os::Badge::new(),
        }
    }

    /// `window` is the main window's `HWND`; only Windows reads it. Call on the UI thread.
    pub fn set(&mut self, count: u32, window: Option<isize>) {
        if count != self.shown && self.os.apply(count, window) {
            self.shown = count;
        }
    }
}
