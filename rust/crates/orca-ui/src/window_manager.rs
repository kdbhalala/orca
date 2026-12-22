//! Multi-window management and geometry persistence for Orca's GPUI windows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{
    AnyWindowHandle, App, BorrowAppContext as _, Bounds, Global, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowHandle, WindowKind,
    WindowOptions, point, px, size,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::platform::PlatformKind;

/// Minimum sane window dimensions enforced when restoring persisted geometry.
const MIN_WINDOW_WIDTH: f32 = 320.0;
const MIN_WINDOW_HEIGHT: f32 = 220.0;
const MAX_WINDOW_EXTENT: f32 = 16_384.0;

/// Typed errors for UI persistence and window lifecycle operations.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("failed to read window geometry at {path}: {source}")]
    ReadGeometry {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to write window geometry at {path}: {source}")]
    WriteGeometry {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse window geometry JSON at {path}: {source}")]
    ParseGeometry {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("failed to serialize window geometry JSON: {source}")]
    SerializeGeometry {
        #[source]
        source: serde_json::Error,
    },
    #[error("failed to open window: {0}")]
    OpenWindow(String),
}

/// Logical window roles matching Electron's main, pop-out dashboard, space, and floating terminal windows.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "kebab-case")]
pub enum WindowRole {
    Main,
    DashboardPopout,
    Space { space_id: String },
    FloatingTerminal { pane_id: String },
}

impl WindowRole {
    #[must_use]
    pub fn storage_key(&self) -> String {
        match self {
            Self::Main => "main".to_owned(),
            Self::DashboardPopout => "dashboard-popout".to_owned(),
            Self::Space { space_id } => format!("space:{space_id}"),
            Self::FloatingTerminal { pane_id } => format!("floating-terminal:{pane_id}"),
        }
    }

    #[must_use]
    pub fn default_title(&self) -> SharedString {
        match self {
            Self::Main => "Orca".into(),
            Self::DashboardPopout => "Orca — Dashboard".into(),
            Self::Space { space_id } => format!("Orca — {space_id}").into(),
            Self::FloatingTerminal { .. } => "Orca — Terminal".into(),
        }
    }

    #[must_use]
    pub const fn default_geometry(&self) -> WindowGeometry {
        match self {
            Self::Main => WindowGeometry {
                x: 120.0,
                y: 80.0,
                width: 1280.0,
                height: 800.0,
                maximized: false,
                display_id: None,
            },
            Self::DashboardPopout => WindowGeometry {
                x: 180.0,
                y: 120.0,
                width: 1080.0,
                height: 720.0,
                maximized: false,
                display_id: None,
            },
            Self::Space { .. } => WindowGeometry {
                x: 160.0,
                y: 100.0,
                width: 1120.0,
                height: 740.0,
                maximized: false,
                display_id: None,
            },
            Self::FloatingTerminal { .. } => WindowGeometry {
                x: 240.0,
                y: 160.0,
                width: 680.0,
                height: 420.0,
                maximized: false,
                display_id: None,
            },
        }
    }
}

/// Serializable window bounds stored per `WindowRole`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub display_id: Option<u32>,
}

impl WindowGeometry {
    /// Clamps invalid or corrupted dimensions loaded from disk into safe bounds.
    #[must_use]
    pub fn sanitized(self, fallback: Self) -> Self {
        let valid_coord = |v: f32, fb: f32| {
            if v.is_finite() && v.abs() <= MAX_WINDOW_EXTENT {
                v
            } else {
                fb
            }
        };
        let valid_extent = |v: f32, min: f32, fb: f32| {
            if v.is_finite() {
                v.clamp(min, MAX_WINDOW_EXTENT)
            } else {
                fb
            }
        };
        Self {
            x: valid_coord(self.x, fallback.x),
            y: valid_coord(self.y, fallback.y),
            width: valid_extent(self.width, MIN_WINDOW_WIDTH, fallback.width),
            height: valid_extent(self.height, MIN_WINDOW_HEIGHT, fallback.height),
            maximized: self.maximized,
            display_id: self.display_id,
        }
    }

    #[must_use]
    pub fn to_window_bounds(self) -> WindowBounds {
        let bounds = Bounds {
            origin: point(px(self.x), px(self.y)),
            size: size(px(self.width), px(self.height)),
        };
        if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }
}

/// Persisted map of `WindowRole::storage_key()` -> `WindowGeometry`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GeometryStore {
    #[serde(default)]
    pub windows: HashMap<String, WindowGeometry>,
}

impl GeometryStore {
    pub fn load(path: &Path) -> Result<Self, UiError> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let parsed: Self =
                    serde_json::from_slice(&bytes).map_err(|source| UiError::ParseGeometry {
                        path: path.to_path_buf(),
                        source,
                    })?;
                Ok(parsed)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(UiError::ReadGeometry {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), UiError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| UiError::WriteGeometry {
                path: path.to_path_buf(),
                source,
            })?;
        }
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|source| UiError::SerializeGeometry { source })?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes).map_err(|source| UiError::WriteGeometry {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, path).map_err(|source| UiError::WriteGeometry {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    }

    #[must_use]
    pub fn get(&self, role: &WindowRole) -> WindowGeometry {
        let fallback = role.default_geometry();
        self.windows
            .get(&role.storage_key())
            .copied()
            .map_or(fallback, |g| g.sanitized(fallback))
    }

    pub fn set(&mut self, role: &WindowRole, geometry: WindowGeometry) {
        let sanitized = geometry.sanitized(role.default_geometry());
        self.windows.insert(role.storage_key(), sanitized);
    }
}

/// Global registry tracking open windows and persisted bounds.
#[derive(Default)]
pub struct WindowRegistry {
    pub open: HashMap<WindowRole, AnyWindowHandle>,
    pub geometries: GeometryStore,
    pub geometry_path: Option<PathBuf>,
}

impl Global for WindowRegistry {}

impl WindowRegistry {
    pub fn init(cx: &mut App, geometry_path: Option<PathBuf>) {
        let geometries = geometry_path
            .as_deref()
            .and_then(|p| GeometryStore::load(p).ok())
            .unwrap_or_default();
        cx.set_global(Self {
            open: HashMap::new(),
            geometries,
            geometry_path,
        });
    }

    pub fn record_geometry(&mut self, role: &WindowRole, geometry: WindowGeometry) {
        self.geometries.set(role, geometry);
        if let Some(path) = &self.geometry_path {
            let _ = self.geometries.save(path);
        }
    }

    #[must_use]
    pub fn handle_for(&self, role: &WindowRole) -> Option<AnyWindowHandle> {
        self.open.get(role).copied()
    }
}

/// Returns true when `ORCA_BACKGROUND_LAUNCH=1` is set so windows never steal focus or appear.
#[must_use]
pub fn background_launch_enabled() -> bool {
    std::env::var("ORCA_BACKGROUND_LAUNCH")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Respects `ORCA_UI_GEOMETRY_PATH` override so tests and headless runs never touch real user state.
#[must_use]
pub fn default_geometry_path() -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("ORCA_UI_GEOMETRY_PATH") {
        return Some(PathBuf::from(override_path));
    }
    None
}

/// Build platform-appropriate `WindowOptions` for a logical Orca window role.
#[must_use]
pub fn window_options_for_role(
    role: &WindowRole,
    geometry: WindowGeometry,
    background_launch: bool,
) -> WindowOptions {
    let is_floating = matches!(role, WindowRole::FloatingTerminal { .. });
    let is_mac = PlatformKind::current().is_mac();
    let titlebar = if is_floating {
        None
    } else {
        Some(TitlebarOptions {
            title: Some(role.default_title()),
            appears_transparent: is_mac,
            traffic_light_position: if is_mac {
                Some(point(px(14.0), px(12.0)))
            } else {
                None
            },
        })
    };
    let window_decorations = if is_floating || cfg!(target_os = "linux") {
        Some(WindowDecorations::Client)
    } else {
        Some(WindowDecorations::Server)
    };
    WindowOptions {
        window_bounds: Some(
            geometry
                .sanitized(role.default_geometry())
                .to_window_bounds(),
        ),
        titlebar,
        focus: !background_launch,
        show: !background_launch,
        kind: if is_floating {
            WindowKind::Floating
        } else {
            WindowKind::Normal
        },
        is_movable: true,
        window_decorations,
        // A hidden window only draws on request, so the inactive throttle would just skip those.
        inactive_frame_interval: WindowOptions::default()
            .inactive_frame_interval
            .filter(|_| !background_launch),
        ..Default::default()
    }
}

/// Open a window for `role`, respecting `ORCA_BACKGROUND_LAUNCH` and registering its handle.
pub fn open_role_window<V: Render + 'static>(
    cx: &mut App,
    role: WindowRole,
    build_root: impl FnOnce(&mut Window, &mut App) -> gpui::Entity<V>,
) -> Result<WindowHandle<V>, UiError> {
    let geometry = cx
        .try_global::<WindowRegistry>()
        .map_or_else(|| role.default_geometry(), |r| r.geometries.get(&role));
    let options = window_options_for_role(&role, geometry, background_launch_enabled());
    let handle = cx
        .open_window(options, build_root)
        .map_err(|err| UiError::OpenWindow(err.to_string()))?;
    if cx.has_global::<WindowRegistry>() {
        cx.update_global::<WindowRegistry, _>(|reg, _| {
            reg.open.insert(role, handle.into());
        });
    }
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_store_round_trips_and_sanitizes_corrupt_values() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window-geometry.json");
        let mut store = GeometryStore::default();
        store.set(
            &WindowRole::Main,
            WindowGeometry {
                x: 42.0,
                y: 84.0,
                width: 1440.0,
                height: 900.0,
                maximized: false,
                display_id: Some(1),
            },
        );
        store.set(
            &WindowRole::FloatingTerminal {
                pane_id: "pane-1".to_owned(),
            },
            WindowGeometry {
                x: f32::NAN,
                y: 10.0,
                width: 10.0,
                height: 99_999.0,
                maximized: false,
                display_id: None,
            },
        );
        store.save(&path).expect("save geometry");

        let loaded = GeometryStore::load(&path).expect("load geometry");
        let main = loaded.get(&WindowRole::Main);
        assert_eq!(main.width, 1440.0);
        assert_eq!(main.height, 900.0);

        let floating = loaded.get(&WindowRole::FloatingTerminal {
            pane_id: "pane-1".to_owned(),
        });
        assert!(floating.x.is_finite());
        assert_eq!(floating.width, MIN_WINDOW_WIDTH);
        assert_eq!(floating.height, MAX_WINDOW_EXTENT);
    }

    #[test]
    fn background_launch_never_shows_or_focuses_window() {
        let opts =
            window_options_for_role(&WindowRole::Main, WindowRole::Main.default_geometry(), true);
        assert!(!opts.show);
        assert!(!opts.focus);
    }

    #[test]
    fn missing_geometry_file_returns_defaults_and_bad_json_errors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.json");
        assert!(
            GeometryStore::load(&missing)
                .expect("missing")
                .windows
                .is_empty()
        );

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, b"{not-json").expect("write");
        assert!(matches!(
            GeometryStore::load(&corrupt),
            Err(UiError::ParseGeometry { .. })
        ));
    }
}
