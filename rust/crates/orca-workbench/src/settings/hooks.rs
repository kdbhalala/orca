//! The agent status hooks behind their setting. Only the app's `main` supplies an installer.

use gpui::{Context, IntoElement, ParentElement as _, Styled as _, div, px};
use orca_agents::install::{Action, Choices, HookInstaller, State, Status};
use orca_ui::OrcaTheme;
use orca_ui::primitives::{SettingsGroup, SettingsRow};

use crate::WorkbenchShell;

#[derive(Default)]
pub struct Hooks {
    installer: Option<HookInstaller>,
    /// The switch as last acted on; `None` until the launch pass.
    applied: Option<bool>,
    status: Vec<Status>,
}

impl WorkbenchShell {
    /// Lets this shell install and remove the agent hooks. Call before `start_settings`.
    pub fn set_hook_installer(&mut self, installer: HookInstaller) {
        self.settings.hooks.installer = Some(installer);
    }

    /// Runs the launch pass once, then follows the switch.
    pub(super) fn sync_hooks(&mut self, cx: &mut Context<Self>) {
        // Unreadable settings could hide a user's "off".
        if self.settings.unavailable.is_some() {
            return;
        }
        let enabled = self.settings.values.flag("agentStatusHooksEnabled");
        let action = match self.settings.hooks.applied {
            None => Action::Startup,
            Some(applied) if applied == enabled => return,
            Some(_) if enabled => Action::Enable,
            Some(_) => Action::Disable,
        };
        self.settings.hooks.applied = Some(enabled);
        self.run_hooks(action, cx);
    }

    pub(super) fn run_hooks(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(installer) = &self.settings.hooks.installer else {
            return;
        };
        let values = &self.settings.values;
        let mut choices = Choices::from_settings(|key| values.0.get(key).cloned());
        choices.enabled = values.flag("agentStatusHooksEnabled");
        let (send, receive) = futures::channel::oneshot::channel();
        installer.request(action, choices, move |status| {
            let _ = send.send(status);
        });
        cx.spawn(async move |shell, cx| {
            let Ok(status) = receive.await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.settings.hooks.status = status;
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(feature = "gate")]
    #[must_use]
    pub fn gate_hook_status(&self) -> String {
        let states: Vec<String> = self
            .settings
            .hooks
            .status
            .iter()
            .map(|s| format!("{}={}", s.agent.id(), label(s.state)))
            .collect();
        states.join(", ")
    }
}

fn label(state: State) -> &'static str {
    match state {
        State::Installed => "Installed",
        State::Partial => "Partial",
        State::NotInstalled => "Not installed",
        State::Error => "Error",
        State::NotSupported => "Not supported",
    }
}

impl Hooks {
    /// Adds one row per agent below the hooks switch, with the reason under its name.
    pub(super) fn after(&self, key: &str, card: SettingsGroup, theme: &OrcaTheme) -> SettingsGroup {
        let shown = key == "agentStatusHooksEnabled";
        let rows = self.status.iter().filter(|_| shown).map(|status| {
            let color = if status.state == State::Error {
                theme.destructive()
            } else {
                theme.muted_foreground()
            };
            let name = match status.agent.id() {
                "claude" => "Claude",
                _ => "Codex",
            };
            let value = div()
                .flex_shrink_0()
                .text_size(px(theme.styleguide.body_font_px))
                .text_color(color)
                .child(label(status.state))
                .into_any_element();
            let row = SettingsRow::new(name, value);
            match &status.detail {
                Some(detail) => row.description(detail.clone()),
                None => row,
            }
        });
        rows.fold(card, SettingsGroup::row)
    }
}
