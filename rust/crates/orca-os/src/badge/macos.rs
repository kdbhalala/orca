use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_foundation::NSString;

pub(super) struct Badge;

impl Badge {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn apply(&mut self, count: u32, _window: Option<isize>) -> bool {
        let Some(main) = MainThreadMarker::new() else {
            return false;
        };
        let label = match count {
            0 => None,
            1..=99 => Some(NSString::from_str(&count.to_string())),
            _ => Some(NSString::from_str("99+")),
        };
        NSApplication::sharedApplication(main)
            .dockTile()
            .setBadgeLabel(label.as_deref());
        true
    }
}
