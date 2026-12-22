//! The one place that decides whether Orca may touch the user's desktop.

/// Required by every notification, dock or tray call. Holding one means the launch is interactive.
#[derive(Debug, Clone, Copy)]
pub struct DesktopPermit(());

impl DesktopPermit {
    /// `None` for agent-launched and test runs (`ORCA_BACKGROUND_LAUNCH=1`).
    #[must_use]
    pub fn acquire() -> Option<Self> {
        let background = std::env::var("ORCA_BACKGROUND_LAUNCH")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        (!background).then_some(Self(()))
    }
}
