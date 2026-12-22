//! Monochrome design-system primitives mirroring `docs/STYLEGUIDE.md` and
//! `src/renderer/src/components/ui/`.

pub mod badge;
pub mod button;
pub mod dialog;
pub mod input;
pub mod menu;
pub mod pane_card;
pub mod popover;
pub mod scrollbar;
pub mod select;
pub mod settings_group;
pub mod shortcut;
pub mod toast;
pub mod tooltip;

pub use badge::{Badge, BadgeVariant};
pub use button::{Button, ButtonSize, ButtonVariant};
pub use dialog::{Dialog, DialogSurface, SecuritySurface};
pub use input::{Input, InputDensity};
pub use menu::{ContextMenu, DropdownMenu, MenuItem};
pub use pane_card::{PaneCard, PaneSurfacePolarity};
pub use popover::Popover;
pub use scrollbar::{Scrollbar, ScrollbarVariant};
pub use select::{Select, SelectOption};
pub use settings_group::{SettingsGroup, SettingsRow};
pub use shortcut::{ShortcutKeyCombo, ShortcutSize};
pub use toast::{Toast, ToastStack};
pub use tooltip::Tooltip;
