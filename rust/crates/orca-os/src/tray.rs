//! The menu bar / notification area icon: open, active agent count, quit.

use tokio::sync::mpsc::UnboundedSender;

use crate::desktop::DesktopPermit;

#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod os;
#[cfg(any(target_os = "macos", windows))]
#[path = "tray/native.rs"]
mod os;

const OPEN: &str = "Open Orca";
const QUIT: &str = "Quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Quit,
}

pub struct Tray {
    agents: usize,
    os: os::Tray,
}

fn agents_label(count: usize) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} active agent{plural}")
}

impl Tray {
    /// `None` when the desktop has no place for the icon. Call on the UI thread.
    #[must_use]
    pub fn new(_permit: DesktopPermit, actions: UnboundedSender<TrayAction>) -> Option<Self> {
        let os = os::Tray::new(actions, &agents_label(0))
            .inspect_err(|error| tracing::warn!("No tray icon: {error}"))
            .ok()?;
        Some(Self { agents: 0, os })
    }

    pub fn set_active_agents(&mut self, count: usize) {
        if count != self.agents {
            self.agents = count;
            self.os.set_agents(agents_label(count));
        }
    }
}
