//! GPUI app shell, window management, fine-grained reactive store, and monochrome
//! design-system primitives sourced exclusively from `orca-theme`.

pub mod desktop;
pub mod gallery;
#[cfg(feature = "headless-render")]
pub mod headless;
pub mod icons;
pub mod platform;
pub mod primitives;
pub mod shell;
pub mod store;
pub mod theme;
pub mod window_manager;

pub use gallery::PrimitivesGallery;
pub use icons::{LucideIcon, OrcaAssets, icon};
pub use platform::{PlatformKind, is_mac, mod_key_label, shift_key_label, traffic_light_pad};
pub use shell::AppShell;
pub use store::{
    AppStore, PaneItem, PaneKind, TabItem, ThemeState, ToastItem, ToastTone, WorkspaceHostKind,
    WorkspaceItem, WorkspaceKind, seed_demo_state,
};
pub use theme::{OrcaTheme, SecurityPalette, orca_rgba_to_hsla, to_box_shadows};
pub use window_manager::{
    GeometryStore, UiError, WindowGeometry, WindowRegistry, WindowRole, background_launch_enabled,
    default_geometry_path, open_role_window, window_options_for_role,
};
