//! Core types for Orca's cross-platform keybindings, diagnostics, and layout snapshots.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Desktop platform identifier matching Electron's `KeybindingPlatform`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Darwin,
    Linux,
    Win32,
}

impl Platform {
    #[must_use]
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Darwin
        }
        #[cfg(target_os = "windows")]
        {
            Self::Win32
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }

    #[must_use]
    pub const fn is_mac(self) -> bool {
        matches!(self, Self::Darwin)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Darwin => "darwin",
            Self::Linux => "linux",
            Self::Win32 => "win32",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "darwin" => Some(Self::Darwin),
            "linux" => Some(Self::Linux),
            "win32" => Some(Self::Win32),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeybindingScope {
    Global,
    Tabs,
    Terminal,
    Browser,
    Editor,
    FileExplorer,
    Composer,
    Chat,
    Settings,
    BotItem,
}

impl KeybindingScope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Tabs => "tabs",
            Self::Terminal => "terminal",
            Self::Browser => "browser",
            Self::Editor => "editor",
            Self::FileExplorer => "fileExplorer",
            Self::Composer => "composer",
            Self::Chat => "chat",
            Self::Settings => "settings",
            Self::BotItem => "botItem",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeybindingContext {
    #[default]
    App,
    Terminal,
    Browser,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TerminalShortcutPolicy {
    #[default]
    OrcaFirst,
    TerminalFirst,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeybindingMatchOptions {
    pub context: KeybindingContext,
    pub terminal_shortcut_policy: TerminalShortcutPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModifierToken {
    Mod,
    Cmd,
    Ctrl,
    Alt,
    Shift,
}

impl ModifierToken {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mod => "Mod",
            Self::Cmd => "Cmd",
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeybindingInput {
    pub key: String,
    pub code: Option<String>,
    pub meta: bool,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// `None` means unknown (matches DOM `getModifierState` absent).
    pub alt_graph: Option<bool>,
    pub double_tap_modifier: Option<ModifierToken>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ParsedKeybinding {
    pub mod_key: bool,
    pub meta: bool,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
    pub double_tap_modifier: Option<ModifierToken>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NormalizeKeybindingOptions {
    pub allow_bare_keybindings: bool,
    pub allow_shift_only_keybindings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformBindings {
    pub darwin: &'static [&'static str],
    pub linux: &'static [&'static str],
    pub win32: &'static [&'static str],
}

impl PlatformBindings {
    #[must_use]
    pub const fn same(bindings: &'static [&'static str]) -> Self {
        Self {
            darwin: bindings,
            linux: bindings,
            win32: bindings,
        }
    }

    #[must_use]
    pub const fn for_platform(self, platform: Platform) -> &'static [&'static str] {
        match platform {
            Platform::Darwin => self.darwin,
            Platform::Linux => self.linux,
            Platform::Win32 => self.win32,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct KeybindingDefinition {
    pub id: &'static str,
    pub title: &'static str,
    pub group: &'static str,
    pub scope: KeybindingScope,
    pub default_bindings: PlatformBindings,
    pub allow_in_terminal: bool,
    pub allow_in_text_field_non_default: bool,
    pub runs_in_chat_prompt: bool,
    pub allow_bare_keybindings: bool,
    pub allow_shift_only_keybindings: bool,
    pub conflict_group: Option<KeybindingScope>,
    pub conflict_groups: &'static [KeybindingScope],
    pub implicit_default_yields: bool,
}

pub type KeybindingOverrides = BTreeMap<String, Vec<String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReasonCode {
    InvalidFormat,
    MixedModifiers,
    ModifierRequired,
    DigitKeyRequired,
    ModifierOnly,
    InvalidBindingValue,
    StringArrayRequired,
    FileNotObject,
}

impl ReasonCode {
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidFormat => "Use a shortcut like Ctrl+Shift+P or Cmd+K.",
            Self::MixedModifiers => "Use either Mod or a platform-specific modifier, not both.",
            Self::ModifierRequired => "Include at least one modifier key.",
            Self::DigitKeyRequired => {
                "Pick a number key 1–9 with a modifier, like Cmd+1 or Ctrl+1."
            }
            Self::ModifierOnly => "Press a key, not only a modifier.",
            Self::InvalidBindingValue => "Use a string, string array, null, or false.",
            Self::StringArrayRequired => "Use a string array.",
            Self::FileNotObject => "Keybindings file must contain a JSON object.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiagnosticCode {
    SectionNotObject,
    UnknownAction,
    ShortcutIgnored,
    PlatformsNotObject,
    UnknownPlatform,
    ConflictingOverrides,
    ReadFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingFileDiagnostic {
    pub severity: DiagnosticSeverity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    pub code: DiagnosticCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<ReasonCode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeybindingFileSnapshot {
    pub path: PathBuf,
    pub platform: Platform,
    pub exists: bool,
    pub overrides: KeybindingOverrides,
    pub default_overrides: KeybindingOverrides,
    pub common_overrides: KeybindingOverrides,
    pub platform_overrides: BTreeMap<Platform, KeybindingOverrides>,
    pub diagnostics: Vec<KeybindingFileDiagnostic>,
    pub floating_workspace_shortcuts_active: bool,
    pub generation: u64,
}

impl KeybindingFileSnapshot {
    #[must_use]
    pub fn empty(platform: Platform) -> Self {
        Self {
            path: PathBuf::new(),
            platform,
            exists: false,
            overrides: KeybindingOverrides::new(),
            default_overrides: KeybindingOverrides::new(),
            common_overrides: KeybindingOverrides::new(),
            platform_overrides: BTreeMap::new(),
            diagnostics: Vec::new(),
            floating_workspace_shortcuts_active: false,
            generation: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeybindingConflict {
    pub binding: String,
    pub action_ids: Vec<String>,
}

#[derive(Debug, Error)]
pub enum KeymapError {
    #[error("JSONC syntax error at line {line}, column {column}: {message}")]
    JsoncSyntax {
        line: usize,
        column: usize,
        message: String,
    },
    #[error("{0}")]
    InvalidJson(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid keybinding for `{action_id}`: {reason}")]
    InvalidBinding { action_id: String, reason: String },
    #[error("Unknown keybinding action `{0}`")]
    UnknownAction(String),
    #[error("{0}")]
    Conflict(String),
}
