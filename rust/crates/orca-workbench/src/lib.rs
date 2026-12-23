//! Orca GPUI workbench chrome (T74 slice 1):
//! - App rail (`app_rail`)
//! - Virtualized left sidebar with per-ID entity observation (`sidebar`, `sidebar_state`)
//! - `WorkspaceDataSource` trait backed by `orca-state` or fixtures (`data_source`)
//! - Pane-group tab bar, drag reorder, drag-to-split into T15 layout (`tab_groups`, `tab_bar`)
//! - Status bar with `orca-keymap` shortcut chips (`status_bar`)
//! - Composed [`WorkbenchShell`] (`workbench`)

pub mod app_rail;
pub mod data_source;
pub mod sidebar;
pub mod sidebar_state;
pub mod status_bar;
pub mod tab_bar;
pub mod tab_groups;
pub mod workbench;

pub use app_rail::{
    APP_RAIL_SLOT_PX, APP_RAIL_WIDTH, ActiveRailItem, AppRailConfig, AppRailPartition, AppRailView,
    RailDestination, app_rail_slot_capacity, partition_app_rail,
};
pub use data_source::{
    AgentStatus, FixtureDataSource, GitSummary, HostKind, HostRecord, OrcaStateDataSource,
    ProjectRecord, WorkspaceDataSource, WorkspaceEntryKind, WorkspaceRecord, WorkspaceTreeSnapshot,
};
pub use sidebar::{LeftSidebarView, SIDEBAR_ROW_HEIGHT_PX, SIDEBAR_WIDTH_PX, WorkspaceRowView};
pub use sidebar_state::{RowRenderStats, SidebarModel, SidebarRow, SidebarTree, WorkspaceRowState};
pub use status_bar::{StatusBarState, StatusBarView, UpdateStatus};
pub use tab_bar::TabGroupTreeView;
pub use tab_groups::{
    ActiveTabDrag, GroupId, GroupSplitNode, TabDropZone, TabGroupLayout, TabGroupState, TabId,
    WorkbenchTab, WorkbenchTabKind, ZoneRect, resolve_drop_zone, resolve_pane_column_edge_zone,
};
pub use workbench::WorkbenchShell;

pub mod agent_status;
pub mod agents;
pub mod catalog;
pub mod chat;
pub mod checks;
pub mod confirm;
mod editor;
#[cfg(feature = "gate")]
pub mod gate_bounds;
pub mod palette;
mod remote;
mod remote_image;
pub mod review;
pub mod right_sidebar;
pub mod right_sidebar_state;
pub mod scripts;
pub mod settings;
mod source_conflicts;
mod spinner;
mod tab_hooks;
mod tab_spawn;
pub mod workspace_tabs;

mod restart;
pub use tab_spawn::Startup;
