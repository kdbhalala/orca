//! Stored values in, running app out. Every change applies at once; orcad saves it after.

use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt as _;
use gpui::{App, Context, SharedString, Task, Window, WindowAppearance, font};
use orca_os::notifications::NotificationSettings;
use orca_os::power::{AwakeGuard, KeepAwake};
use orca_terminal_view::{CursorShape, TerminalPrefs};
use orca_theme::ThemeScheme;
use orca_ui::AppStore;
use serde_json::{Map, Value};

use super::model::Values;
use super::page::Page;
use super::schema::{Kind, Row, find};
use super::state::State;
use super::sync::{Command, Event, start};
use crate::WorkbenchShell;

const DEBOUNCE: Duration = Duration::from_millis(300);
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Settings {
    /// What the app shows: stored values plus changes orcad has not confirmed yet.
    pub values: Values,
    state: State,
    writer: Option<tokio::sync::mpsc::UnboundedSender<Command>>,
    /// Why nothing can be saved.
    pub(super) unavailable: Option<SharedString>,
    pub(super) failure: Option<SharedString>,
    debounce: Option<Task<()>>,
    events: Option<Task<()>>,
    appearance: Option<gpui::Subscription>,
    scheme_override: Option<ThemeScheme>,
    pub(crate) ui_font: Option<SharedString>,
    awake: Option<AwakeGuard>,
    pub(crate) page: Option<Page>,
    pub(super) project_job: Option<Task<()>>,
    pub(super) hooks: super::hooks::Hooks,
}

impl WorkbenchShell {
    /// Applies the values read at launch and starts saving through the orcad under `root`.
    pub fn start_settings(
        &mut self,
        root: PathBuf,
        (stored, unreadable): (Map<String, Value>, Option<String>),
        scheme_override: Option<ThemeScheme>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.scheme_override = scheme_override;
        self.settings.state = State::new(stored);
        self.settings.values = self.settings.state.values();
        match unreadable {
            // Writing over a database this build cannot read would lose it.
            Some(reason) => self.settings.unavailable = Some(reason.into()),
            None => {
                let (writer, mut events) = start(root);
                self.settings.writer = Some(writer);
                self.settings.events = Some(cx.spawn(async move |shell, cx| {
                    while let Some(event) = events.next().await {
                        if shell
                            .update(cx, |shell, cx| shell.settings_event(event, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                }));
            }
        }
        self.settings.appearance =
            Some(cx.observe_window_appearance(window, |shell, window, cx| {
                shell.apply_theme(window.appearance(), cx);
            }));
        self.apply_settings(window.appearance(), cx);
    }

    fn settings_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Loaded(stored) => self.settings.state.loaded(stored),
            Event::Saved(stored) => self.settings.state.saved(stored),
            Event::Failed(message) => {
                self.settings.state.failed();
                self.settings.failure = Some(format!("Couldn’t save: {message}").into());
            }
            Event::Unavailable(reason) => {
                self.settings.unavailable = Some(reason.into());
                self.settings.writer = None;
                self.settings.state.abandon();
            }
        }
        let values = self.settings.state.values();
        if values != self.settings.values {
            self.settings.values = values;
            self.apply_settings(cx.window_appearance(), cx);
        }
        cx.notify();
    }

    pub fn set_theme(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = find("theme") {
            let theme = if dark { "dark" } else { "light" };
            self.change_setting(row, &Value::from(theme), window, cx);
        }
    }

    pub(super) fn change_setting(
        &mut self,
        row: &'static Row,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.unavailable.is_some() {
            return;
        }
        let writes = self.settings.values.set(row, value);
        if writes.is_empty() {
            return;
        }
        if row.key == "theme" {
            self.settings.scheme_override = None;
        }
        self.settings.failure = None;
        self.settings.state.edit(writes);
        if matches!(row.kind, Kind::Number { .. }) {
            self.settings.debounce = Some(cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(DEBOUNCE).await;
                let _ = shell.update(cx, |shell, _| shell.send_settings());
            }));
        } else {
            self.send_settings();
        }
        self.apply_settings(window.appearance(), cx);
        cx.notify();
    }

    pub(super) fn send_settings(&mut self) {
        if let Some(writer) = &self.settings.writer
            && let Some(writes) = self.settings.state.send()
        {
            let _ = writer.send(Command::Set(writes));
        }
    }

    /// Saves what is still debounced, waiting a bounded time for orcad. Call before quitting.
    pub fn flush_settings(&mut self) {
        self.send_settings();
        let Some(writer) = &self.settings.writer else {
            return;
        };
        let (done, saved) = std::sync::mpsc::channel();
        if writer.send(Command::Flush(done)).is_ok() {
            let _ = saved.recv_timeout(FLUSH_LIMIT);
        }
    }

    fn apply_theme(&self, appearance: WindowAppearance, cx: &mut App) {
        let scheme = self.settings.scheme_override.unwrap_or_else(|| {
            match self.settings.values.text("theme").as_str() {
                "light" => ThemeScheme::Light,
                "dark" => ThemeScheme::Dark,
                _ => match appearance {
                    WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeScheme::Light,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeScheme::Dark,
                },
            }
        });
        AppStore::set_scheme(cx, scheme);
        cx.refresh_windows();
    }

    fn apply_settings(&mut self, appearance: WindowAppearance, cx: &mut Context<Self>) {
        self.apply_theme(appearance, cx);
        let values = &self.settings.values;
        // An unknown family resolves like any other unknown one; keep the built-in font then.
        let text = cx.text_system();
        let unknown = text.resolve_font(&font("orca-no-such-font"));
        let installed = |name: String| {
            let name = SharedString::from(name);
            (text.resolve_font(&font(name.clone())) != unknown).then_some(name)
        };
        let ui_font = installed(values.text("appFontFamily"));
        let prefs = TerminalPrefs {
            font_family: installed(values.text("terminalFontFamily")).map(|f| f.to_string()),
            font_size: values.number("terminalFontSize") as f32,
            line_height: values.number("terminalLineHeight") as f32,
            cursor: match values.text("terminalCursorStyle").as_str() {
                "bar" => CursorShape::Beam,
                "underline" => CursorShape::Underline,
                _ => CursorShape::Block,
            },
            copy_on_select: values.flag("terminalClipboardOnSelect"),
        };
        orca_terminal_view::set_scrollback(values.number("terminalScrollbackRows") as usize);
        self.agent_status.set_settings(NotificationSettings {
            enabled: values.flag("notifications.enabled"),
            agent_task_complete: values.flag("notifications.agentTaskComplete"),
            agent_needs_input: values.flag("notifications.agentNeedsInput"),
            suppress_when_focused: values.flag("notifications.suppressWhenFocused"),
            muted_source_ids: values
                .0
                .get("notifications")
                .and_then(|n| n["mutedSourceIds"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect(),
            ..NotificationSettings::default()
        });
        let confirm = !values.flag("skipCloseTerminalWithRunningProcessConfirm");
        self.settings.ui_font = ui_font;
        self.sync_hooks(cx);
        self.tab_groups
            .update(cx, |tabs, _| tabs.confirm_running_close = confirm);
        cx.set_global(prefs);
        self.sync_keep_awake(cx);
    }

    pub(crate) fn sync_keep_awake(&mut self, cx: &mut Context<Self>) {
        let hold = match self.settings.values.text("computerAwakeMode").as_str() {
            "on" => true,
            "auto" => self.sidebar_model.read(cx).running_agent_count() > 0,
            _ => false,
        };
        if hold {
            let keep_awake = KeepAwake::system();
            keep_awake.set_keep_screen_on(self.settings.values.flag("keepScreenOn"));
            self.settings.awake.get_or_insert_with(|| keep_awake.hold());
        } else {
            self.settings.awake = None;
        }
    }
}

impl WorkbenchShell {
    pub(crate) fn diff_side(&self) -> bool {
        self.settings
            .values
            .0
            .get("diffDefaultView")
            .and_then(Value::as_str)
            == Some("side-by-side")
    }
    pub(crate) fn set_diff_side(&mut self, side: bool) {
        if self.settings.unavailable.is_some() {
            return;
        }
        let key = "diffDefaultView".to_string();
        let value = Value::from(if side { "side-by-side" } else { "inline" });
        self.settings.values.0.insert(key.clone(), value.clone());
        self.settings.state.edit(vec![(key, value)]);
        self.send_settings();
    }
}
