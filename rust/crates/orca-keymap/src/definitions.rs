//! Port of `src/shared/keybindings/definitions*.ts` and `effective.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::parser::{
    canonicalize_digit_index_binding, normalize_keybinding_with_options,
    normalize_options_for_definition,
};
use crate::types::{
    KeybindingDefinition, KeybindingMatchOptions, KeybindingOverrides, KeybindingScope, Platform,
    TerminalShortcutPolicy,
};

pub const DIGIT_INDEX_ACTION_IDS: &[&str] = &["tab.selectByIndex", "workspace.selectByIndex"];

pub const FLOATING_WORKSPACE_INACTIVE_ACTION_IDS: &[&str] =
    &["floatingWorkspace.maximize", "floatingWorkspace.minimize"];

pub const TUI_AGENTS: &[&str] = &[
    "claude",
    "claude-agent-teams",
    "codebuddy",
    "openclaude",
    "codex",
    "devin",
    "ante",
    "trae",
    "muse",
    "dsh",
    "reasonix",
    "zcode",
    "autohand",
    "opencode",
    "opencode2",
    "mimo-code",
    "minimax-code",
    "pi",
    "omp",
    "prime-agent",
    "qoder",
    "qoder-cn",
    "gemini",
    "antigravity",
    "aider",
    "goose",
    "amp",
    "kilo",
    "kiro",
    "crush",
    "aug",
    "cline",
    "codebuff",
    "freebuff",
    "command-code",
    "continue",
    "cursor",
    "droid",
    "kimi",
    "mistral-vibe",
    "qwen-code",
    "rovo",
    "hermes",
    "openclaw",
    "copilot",
    "grok",
    "jcode",
];

#[path = "definitions_core_a.rs"]
mod core_a;
#[path = "definitions_core_b.rs"]
mod core_b;

static ALL_DEFINITIONS: OnceLock<Vec<KeybindingDefinition>> = OnceLock::new();

#[must_use]
pub fn keybinding_definitions() -> &'static [KeybindingDefinition] {
    ALL_DEFINITIONS
        .get_or_init(|| {
            let mut out = Vec::with_capacity(core_a::CORE_A.len() + core_b::CORE_B.len());
            out.extend_from_slice(core_a::CORE_A);
            out.extend_from_slice(core_b::CORE_B);
            out
        })
        .as_slice()
}

const TUI_CONFLICT_ACTIONS: &[&str] = &[
    "terminal.search",
    "terminal.clear",
    "terminal.selectAll",
    "terminal.splitRight",
    "terminal.splitDown",
    "terminal.closePane",
    "worktree.history.back",
    "worktree.history.forward",
];

fn defs_index() -> &'static HashMap<&'static str, &'static KeybindingDefinition> {
    static MAP: OnceLock<HashMap<&'static str, &'static KeybindingDefinition>> = OnceLock::new();
    MAP.get_or_init(|| keybinding_definitions().iter().map(|d| (d.id, d)).collect())
}

#[must_use]
pub fn get_keybinding_definition(action_id: &str) -> Option<&'static KeybindingDefinition> {
    defs_index().get(action_id).copied()
}

#[must_use]
pub fn is_digit_index_action_id(action_id: &str) -> bool {
    DIGIT_INDEX_ACTION_IDS.contains(&action_id)
}

#[must_use]
pub fn is_agent_tab_action_id(action_id: &str) -> bool {
    action_id
        .strip_prefix("tab.newAgent.")
        .is_some_and(|agent| TUI_AGENTS.contains(&agent))
}

/// Validates `plugin:<ns>.<name>/<command>` without pulling in `regex`.
#[must_use]
pub fn is_plugin_keybinding_action_id(value: &str) -> bool {
    if value.len() > 400 {
        return false;
    }
    let Some(rest) = value.strip_prefix("plugin:") else {
        return false;
    };
    let Some((plugin_id, command)) = rest.split_once('/') else {
        return false;
    };
    let Some((ns, name)) = plugin_id.split_once('.') else {
        return false;
    };
    if name.contains('.') || command.contains('/') {
        return false;
    }
    is_kebab_lower_alnum(ns) && is_kebab_lower_alnum(name) && is_plugin_command_segment(command)
}

fn is_kebab_lower_alnum(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.split('-').all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn is_plugin_command_segment(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    let mut prev_sep = false;
    for b in bytes {
        if b.is_ascii_alphanumeric() {
            prev_sep = false;
        } else if matches!(b, b'.' | b'_' | b'-') {
            if prev_sep {
                return false;
            }
            prev_sep = true;
        } else {
            return false;
        }
    }
    !prev_sep
}

#[must_use]
pub fn is_keybinding_action_id(value: &str) -> bool {
    defs_index().contains_key(value)
        || is_agent_tab_action_id(value)
        || is_plugin_keybinding_action_id(value)
}

#[must_use]
pub fn inactive_floating_workspace_action_ids(active: bool) -> &'static [&'static str] {
    if active {
        &[]
    } else {
        FLOATING_WORKSPACE_INACTIVE_ACTION_IDS
    }
}

#[must_use]
pub fn get_default_bindings(action_id: &str, platform: Platform) -> Vec<String> {
    let Some(def) = get_keybinding_definition(action_id) else {
        return Vec::new();
    };
    let opts = normalize_options_for_definition(Some(def));
    def.default_bindings
        .for_platform(platform)
        .iter()
        .map(|b| match normalize_keybinding_with_options(b, opts) {
            Ok(v) => v,
            Err(_) => (*b).to_owned(),
        })
        .collect()
}

#[must_use]
pub fn get_effective_bindings(
    action_id: &str,
    platform: Platform,
    overrides: &KeybindingOverrides,
) -> Vec<String> {
    if let Some(list) = overrides.get(action_id) {
        if is_digit_index_action_id(action_id) {
            let mut out = Vec::new();
            for b in list {
                if let Ok(canon) = canonicalize_digit_index_binding(b)
                    && !out.contains(&canon)
                {
                    out.push(canon);
                }
            }
            return out;
        }
        let opts = normalize_options_for_definition(get_keybinding_definition(action_id));
        return list
            .iter()
            .filter_map(|b| normalize_keybinding_with_options(b, opts).ok())
            .collect();
    }
    get_default_bindings(action_id, platform)
}

#[must_use]
pub fn conflict_groups(def: &KeybindingDefinition) -> Vec<KeybindingScope> {
    if !def.conflict_groups.is_empty() {
        return def.conflict_groups.to_vec();
    }
    if let Some(cg) = def.conflict_group {
        if cg == def.scope {
            vec![def.scope]
        } else {
            vec![cg, def.scope]
        }
    } else {
        vec![def.scope]
    }
}

#[must_use]
pub fn is_allowed_in_terminal(def: &KeybindingDefinition) -> bool {
    !TUI_CONFLICT_ACTIONS.contains(&def.id)
        && (def.scope == KeybindingScope::Terminal || def.allow_in_terminal)
}

#[must_use]
pub fn is_active_in_context(def: &KeybindingDefinition, options: KeybindingMatchOptions) -> bool {
    if options.context != crate::types::KeybindingContext::Terminal {
        return true;
    }
    if options.terminal_shortcut_policy == TerminalShortcutPolicy::OrcaFirst {
        return true;
    }
    is_allowed_in_terminal(def)
}

#[must_use]
pub fn all_action_ids() -> HashSet<&'static str> {
    keybinding_definitions().iter().map(|d| d.id).collect()
}
