//! Every Settings row. Keys, defaults and ranges are the TypeScript app's (`src/shared/settings`).
//! Text is `(catalog id, English)`; the fixture test keeps both equal to `en.json`.

/// `(id in src/renderer/src/i18n/locales/en.json, English text)`.
pub type Text = (&'static str, &'static str);

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// `inverted`: the stored flag is the opposite of the switch (`skip…` keys).
    Toggle { default: bool, inverted: bool },
    Select {
        default: &'static str,
        options: &'static [(&'static str, Text)],
    },
    Number {
        default: f64,
        min: f64,
        max: f64,
        step: f64,
    },
    /// A font family name typed by the user; an unknown family falls back.
    Font { default: &'static str },
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    /// `a.b` addresses field `b` of the object setting `a`.
    pub key: &'static str,
    pub label: Text,
    pub help: Option<Text>,
    pub kind: Kind,
    /// Toggle key that must be on for this row to be editable.
    pub needs: Option<&'static str>,
    pub platforms: &'static [&'static str],
}

#[derive(Clone, Copy, Debug)]
pub struct Group {
    pub title: Option<Text>,
    pub rows: &'static [Row],
}

#[derive(Clone, Copy, Debug)]
pub struct Section {
    pub title: Text,
    pub groups: &'static [Group],
}

const ALL: &[&str] = &["macos", "linux", "windows"];

const fn row(key: &'static str, label: Text, help: Option<Text>, kind: Kind) -> Row {
    Row {
        key,
        label,
        help,
        kind,
        needs: None,
        platforms: ALL,
    }
}

const fn needs(key: &'static str, mut row: Row) -> Row {
    row.needs = Some(key);
    row
}

const fn on(default: bool) -> Kind {
    Kind::Toggle {
        default,
        inverted: false,
    }
}

#[must_use]
pub const fn default_terminal_font() -> &'static str {
    if cfg!(target_os = "macos") {
        "SF Mono"
    } else if cfg!(target_os = "windows") {
        "Cascadia Mono"
    } else {
        "DejaVu Sans Mono"
    }
}

macro_rules! settings_text {
    ($suffix:literal, $en:literal) => {
        (concat!("auto.components.settings.", $suffix), $en)
    };
}

pub const SECTIONS: &[Section] = &[
    Section {
        title: ("settings.pages.general", "General"),
        groups: &[
            Group {
                title: None,
                rows: &[
                    row(
                        "computerAwakeMode",
                        (
                            "auto.components.settings.agent-awake-copy.modeTitle",
                            "Keep computer awake",
                        ),
                        None,
                        Kind::Select {
                            default: "off",
                            options: &[
                                (
                                    "on",
                                    ("auto.components.settings.AgentAwakeSetting.on", "On"),
                                ),
                                (
                                    "auto",
                                    ("auto.components.settings.AgentAwakeSetting.auto", "Agent"),
                                ),
                                (
                                    "off",
                                    ("auto.components.settings.AgentAwakeSetting.off", "Off"),
                                ),
                            ],
                        },
                    ),
                    row(
                        "keepScreenOn",
                        ("settings.keepScreenOn.title", "Keep the screen on"),
                        Some((
                            "settings.keepScreenOn.description",
                            "The screen stays on while Orca keeps this computer awake. When this is off, the screen can turn off and lock.",
                        )),
                        on(false),
                    ),
                ],
            },
            Group {
                title: Some(("settings.general.confirmations.title", "Confirmations")),
                rows: &[row(
                    "skipCloseTerminalWithRunningProcessConfirm",
                    (
                        "settings.general.confirmations.running",
                        "Closing a running chat or terminal",
                    ),
                    Some((
                        "settings.general.confirmations.runningHelp",
                        "Ask before stopping an agent or command that’s still running.",
                    )),
                    Kind::Toggle {
                        default: false,
                        inverted: true,
                    },
                )],
            },
            Group {
                title: Some(("settings.pages.agents", "Agents")),
                rows: &[row(
                    "agentStatusHooksEnabled",
                    settings_text!("agent-status-hooks-copy.7707c15abb", "Agent status hooks"),
                    Some(settings_text!(
                        "agent-status-hooks-copy.a68a642835",
                        "Show when agents are working, waiting or done. Turning this off removes Orca’s hooks."
                    )),
                    on(true),
                )],
            },
        ],
    },
    Section {
        title: ("settings.pages.appearance", "Appearance"),
        groups: &[Group {
            title: None,
            rows: &[
                row(
                    "theme",
                    settings_text!("AppearancePane.932ff1fbff", "Theme"),
                    None,
                    Kind::Select {
                        default: "system",
                        options: &[
                            (
                                "system",
                                settings_text!("AppearancePane.fb0e0b4453", "System"),
                            ),
                            ("dark", settings_text!("AppearancePane.7d26ccabe8", "Dark")),
                            (
                                "light",
                                settings_text!("AppearancePane.fd89b5487c", "Light"),
                            ),
                        ],
                    },
                ),
                row(
                    "appFontFamily",
                    settings_text!("AppearancePane.657a7230a2", "Interface font"),
                    None,
                    Kind::Font { default: "Geist" },
                ),
            ],
        }],
    },
    Section {
        title: ("settings.pages.terminal", "Terminal"),
        groups: &[Group {
            title: None,
            rows: &[
                row(
                    "terminalFontFamily",
                    settings_text!("TerminalAppearanceSection.a157b95a08", "Font family"),
                    None,
                    Kind::Font {
                        default: default_terminal_font(),
                    },
                ),
                row(
                    "terminalFontSize",
                    settings_text!("TerminalFontSizeSetting.a653570abf", "Font size"),
                    Some(settings_text!(
                        "TerminalFontSizeSetting.0f4c92e595",
                        "Default terminal font size for new panes and live updates."
                    )),
                    Kind::Number {
                        default: 14.0,
                        min: 10.0,
                        max: 24.0,
                        step: 1.0,
                    },
                ),
                row(
                    "terminalLineHeight",
                    settings_text!("TerminalAppearanceSection.d9c0df9673", "Line height"),
                    None,
                    Kind::Number {
                        default: 1.0,
                        min: 1.0,
                        max: 3.0,
                        step: 0.1,
                    },
                ),
                row(
                    "terminalCursorStyle",
                    settings_text!("TerminalAppearanceSection.4adb9364f4", "Cursor shape"),
                    Some(settings_text!(
                        "TerminalAppearanceSection.d455f2ef4f",
                        "Default cursor appearance for Orca terminal panes."
                    )),
                    Kind::Select {
                        default: "block",
                        options: &[
                            (
                                "bar",
                                settings_text!("TerminalAppearanceSection.e070e8aeba", "Bar"),
                            ),
                            (
                                "block",
                                settings_text!("TerminalAppearanceSection.52854a5608", "Block"),
                            ),
                            (
                                "underline",
                                settings_text!("TerminalAppearanceSection.2e5aec3cf6", "Underline"),
                            ),
                        ],
                    },
                ),
                row(
                    "terminalScrollbackRows",
                    settings_text!("TerminalPane.143ca8e340", "Scrollback rows"),
                    None,
                    Kind::Number {
                        default: 5_000.0,
                        min: 1_000.0,
                        max: 50_000.0,
                        step: 1_000.0,
                    },
                ),
                row(
                    "terminalClipboardOnSelect",
                    settings_text!("TerminalPane.8f3e7bc91f", "Copy on select"),
                    Some((
                        "components.settings.TerminalInteraction.copyOnSelectDescription",
                        "Copy selected text in terminals and chats automatically.",
                    )),
                    on(false),
                ),
            ],
        }],
    },
    Section {
        title: ("settings.pages.notifications", "Notifications"),
        groups: &[Group {
            title: None,
            rows: &[
                row(
                    "notifications.enabled",
                    settings_text!("NotificationsPane.9c41a0d367", "Enable notifications"),
                    Some(settings_text!(
                        "NotificationsPane.deff6d30da",
                        "Native system notifications for background events."
                    )),
                    on(true),
                ),
                needs(
                    "notifications.enabled",
                    row(
                        "notifications.agentTaskComplete",
                        settings_text!("NotificationsPane.0acae1066d", "Agent task complete"),
                        Some(settings_text!(
                            "NotificationsPane.55f901a59b",
                            "A coding agent finishes and becomes idle."
                        )),
                        on(true),
                    ),
                ),
                needs(
                    "notifications.enabled",
                    row(
                        "notifications.agentNeedsInput",
                        settings_text!("NotificationsPane.05f5c5ab50", "Agent needs input"),
                        Some(settings_text!(
                            "NotificationsPane.e1b1724793",
                            "A coding agent asks for permission or has a question."
                        )),
                        on(true),
                    ),
                ),
                needs(
                    "notifications.enabled",
                    row(
                        "notifications.suppressWhenFocused",
                        settings_text!("NotificationsPane.badd7ed4cf", "Mute while focused"),
                        Some(settings_text!(
                            "NotificationsPane.2772d2f257",
                            "Skip notifications when the triggering worktree is already visible."
                        )),
                        on(true),
                    ),
                ),
            ],
        }],
    },
    Section {
        title: ("settings.pages.integrations", "Integrations"),
        groups: &[],
    },
    // Rows are per project, so `projects.rs` draws them.
    Section {
        title: (
            "auto.components.settings.SettingsSidebar.5c9669ff9c",
            "Projects",
        ),
        groups: &[],
    },
];

pub fn rows() -> impl Iterator<Item = &'static Row> {
    SECTIONS.iter().flat_map(|s| s.groups).flat_map(|g| g.rows)
}

#[must_use]
pub fn find(key: &str) -> Option<&'static Row> {
    rows().find(|r| r.key == key)
}
