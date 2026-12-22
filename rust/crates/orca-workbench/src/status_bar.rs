//! Status bar matching `src/renderer/src/components/status-bar/StatusBarSurface.tsx`:
//! - Height 24px (`h-6`) on `theme.shell_frame()`
//! - Host indicator (Local / SSH / WSL)
//! - Branch / git summary (or `folder workspace` — never assumes git)
//! - Running agents count, background tasks count, update slot
//! - Shortcut chips sourced directly from `orca-keymap` via `ShortcutKeyCombo`

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Window, div, px,
};
use orca_keymap::{Platform as KeymapPlatform, get_default_bindings};
use orca_ui::PlatformKind;
use orca_ui::primitives::{Badge, BadgeVariant, ShortcutKeyCombo, ShortcutSize};
use orca_ui::{LucideIcon, OrcaTheme, icon};

use crate::data_source::{GitSummary, HostKind};

/// Update indicator state shown in the status bar update slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    UpToDate,
    Checking,
    Available {
        version: SharedString,
    },
}

/// Snapshot rendered by [`StatusBarView`].
#[derive(Clone, Debug)]
pub struct StatusBarState {
    pub host_kind: HostKind,
    pub host_label: SharedString,
    pub is_folder_workspace: bool,
    pub branch: Option<SharedString>,
    pub git_summary: Option<GitSummary>,
    pub running_agents: usize,
    pub background_tasks: usize,
    pub update_status: UpdateStatus,
}

impl Default for StatusBarState {
    fn default() -> Self {
        Self {
            host_kind: HostKind::Local,
            host_label: "Local".into(),
            is_folder_workspace: false,
            branch: Some("main".into()),
            git_summary: Some(GitSummary::default()),
            running_agents: 0,
            background_tasks: 0,
            update_status: UpdateStatus::UpToDate,
        }
    }
}

/// Single-line 24px bottom status bar.
pub struct StatusBarView {
    pub state: StatusBarState,
    platform: PlatformKind,
}

impl StatusBarView {
    #[must_use]
    pub fn new(state: StatusBarState) -> Self {
        Self {
            state,
            platform: PlatformKind::current(),
        }
    }

    #[must_use]
    pub const fn with_platform(mut self, platform: PlatformKind) -> Self {
        self.platform = platform;
        self
    }

    pub fn set_state(&mut self, state: StatusBarState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    fn keymap_platform(&self) -> KeymapPlatform {
        match self.platform {
            PlatformKind::MacOs => KeymapPlatform::Darwin,
            PlatformKind::Linux => KeymapPlatform::Linux,
            PlatformKind::Windows => KeymapPlatform::Win32,
        }
    }

    fn render_shortcut_chip(
        &self,
        action_id: &str,
        label: &'static str,
        theme: &OrcaTheme,
    ) -> Option<AnyElement> {
        let bindings = get_default_bindings(action_id, self.keymap_platform());
        let first = bindings.first()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    ShortcutKeyCombo::from_binding(first, self.platform)
                        .size(ShortcutSize::Compact)
                        .build(theme),
                )
                .child(
                    div()
                        .text_size(px(theme.fonts().xs2.px))
                        .text_color(theme.muted_foreground())
                        .child(label),
                )
                .into_any_element(),
        )
    }
}

impl Render for StatusBarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrcaTheme::from_app(cx);
        let host_icon = match self.state.host_kind {
            HostKind::Local => LucideIcon::Monitor,
            HostKind::Wsl => LucideIcon::Layers,
            HostKind::Ssh => LucideIcon::Server,
        };

        let mut left = div().flex().items_center().gap(px(12.0)).min_w_0().child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(icon(host_icon, px(12.0), theme.muted_foreground()))
                .child(
                    div()
                        .text_color(theme.foreground())
                        .font_weight(FontWeight::MEDIUM)
                        .child(self.state.host_label.clone()),
                ),
        );

        if self.state.is_folder_workspace {
            left = left.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(icon(LucideIcon::Folder, px(12.0), theme.muted_foreground()))
                    .child("Folder workspace"),
            );
        } else if let Some(branch) = &self.state.branch {
            let mut git_seg = div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(icon(
                    LucideIcon::GitBranch,
                    px(12.0),
                    theme.muted_foreground(),
                ))
                .child(
                    div()
                        .truncate()
                        .max_w(px(210.0))
                        .child(crate::data_source::short_branch(branch).to_owned()),
                );

            if let Some(summary) = self.state.git_summary
                && !summary.is_clean()
            {
                if summary.added > 0 {
                    git_seg = git_seg.child(
                        div()
                            .text_color(theme.git_added())
                            .child(format!("+{}", summary.added)),
                    );
                }
                if summary.modified > 0 {
                    git_seg = git_seg.child(
                        div()
                            .text_color(theme.git_modified())
                            .child(format!("~{}", summary.modified)),
                    );
                }
                if summary.deleted > 0 {
                    git_seg = git_seg.child(
                        div()
                            .text_color(theme.git_deleted())
                            .child(format!("-{}", summary.deleted)),
                    );
                }
            }
            left = left.child(git_seg);
        }

        let mut center_right = div().flex().items_center().gap(px(12.0)).flex_shrink_0();

        let agent_color = if self.state.running_agents > 0 {
            theme.status_warning_text()
        } else {
            theme.muted_foreground()
        };
        let agents_label = if self.state.running_agents == 1 {
            "1 agent".to_owned()
        } else {
            format!("{} agents", self.state.running_agents)
        };
        center_right = center_right.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_color(agent_color)
                .child(icon(LucideIcon::Sparkles, px(12.0), agent_color))
                .child(agents_label),
        );

        let tasks_label = if self.state.background_tasks == 1 {
            "1 task".to_owned()
        } else {
            format!("{} tasks", self.state.background_tasks)
        };
        center_right = center_right.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_color(theme.muted_foreground())
                .child(icon(LucideIcon::Cpu, px(12.0), theme.muted_foreground()))
                .child(tasks_label),
        );

        let update_el = match &self.state.update_status {
            UpdateStatus::UpToDate => div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_color(theme.muted_foreground())
                .child(icon(LucideIcon::Check, px(11.0), theme.status_success()))
                .child("Up to date")
                .into_any_element(),
            UpdateStatus::Checking => div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_color(theme.muted_foreground())
                .child(icon(
                    LucideIcon::RefreshCw,
                    px(11.0),
                    theme.muted_foreground(),
                ))
                .child("Checking…")
                .into_any_element(),
            UpdateStatus::Available { version } => Badge::new(format!("Update {version}"))
                .variant(BadgeVariant::CompactOutline)
                .build(&theme),
        };
        center_right = center_right.child(update_el);

        if let Some(chip) = self.render_shortcut_chip("sidebar.left.toggle", "Sidebar", &theme) {
            center_right = center_right.child(chip);
        }
        if let Some(chip) = self.render_shortcut_chip("worktree.palette", "Jump", &theme) {
            center_right = center_right.child(chip);
        }

        div()
            .flex()
            .w_full()
            .h(px(24.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .px(px(14.0))
            .bg(theme.shell_frame())
            .text_size(px(theme.fonts().xs2.px))
            .text_color(theme.muted_foreground())
            .child(left)
            .child(center_right)
    }
}
