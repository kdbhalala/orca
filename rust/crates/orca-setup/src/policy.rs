//! Which text runs, and whether it may run without asking.

use serde_json::Value;

use crate::trust::{self, Kind};
use crate::yaml::{Hooks, js_trim};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Shared,
    Local,
    Both,
}

impl Source {
    /// `resolveHookCommandSourcePolicy`. The stored words are TypeScript's.
    #[must_use]
    pub fn resolve(stored: Option<&str>, has_local: bool) -> Self {
        match stored {
            Some("local-only") => Self::Local,
            Some("run-both") => Self::Both,
            Some("shared-only") => Self::Shared,
            None if has_local => Self::Local,
            _ => Self::Shared,
        }
    }

    #[must_use]
    pub const fn stored(self) -> &'static str {
        match self {
            Self::Shared => "shared-only",
            Self::Local => "local-only",
            Self::Both => "run-both",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunPolicy {
    Ask,
    Run,
    Skip,
}

impl RunPolicy {
    /// Unset runs by default, as TypeScript. A word this build does not know asks.
    #[must_use]
    pub fn resolve(stored: Option<&str>) -> Self {
        match stored {
            None | Some("run-by-default") => Self::Run,
            Some("skip-by-default") => Self::Skip,
            _ => Self::Ask,
        }
    }

    #[must_use]
    pub const fn stored(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Run => "run-by-default",
            Self::Skip => "skip-by-default",
        }
    }
}

/// `repo.hookSettings`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub source: Option<String>,
    pub run: Option<String>,
    pub setup: String,
    pub archive: String,
}

impl Settings {
    #[must_use]
    pub fn from_json(hook_settings: Option<&Value>) -> Self {
        let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
        let at = |key: &str| hook_settings.and_then(|h| h.get(key));
        let script = |key: &str| text(at("scripts").and_then(|s| s.get(key))).unwrap_or_default();
        Self {
            source: text(at("commandSourcePolicy")),
            run: text(at("setupRunPolicy")),
            setup: script("setup"),
            archive: script("archive"),
        }
    }
}

/// One script after the source policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    /// The repo's part, which needs approval. Empty when the policy leaves it out.
    pub shared: String,
    /// The user's own part from settings.
    pub local: String,
}

impl Script {
    fn new(settings: &Settings, shared: Option<&str>, local: &str) -> Self {
        let local = js_trim(local);
        let source = Source::resolve(settings.source.as_deref(), !local.is_empty());
        Self {
            shared: match source {
                Source::Local => String::new(),
                _ => shared.map(js_trim).unwrap_or_default().to_owned(),
            },
            local: match source {
                Source::Shared => String::new(),
                _ => local.to_owned(),
            },
        }
    }

    /// The text that runs.
    #[must_use]
    pub fn command(&self) -> Option<String> {
        let parts: Vec<&str> = [&self.shared, &self.local]
            .into_iter()
            .map(String::as_str)
            .filter(|p| !p.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

#[must_use]
pub fn archive(settings: &Settings, hooks: Option<&Hooks>) -> Script {
    Script::new(
        settings,
        hooks.and_then(|h| h.archive.as_deref()),
        &settings.archive,
    )
}

#[must_use]
pub fn setup(settings: &Settings, hooks: Option<&Hooks>) -> Script {
    Script::new(
        settings,
        hooks.and_then(|h| h.setup.as_deref()),
        &settings.setup,
    )
}

/// Whether default-tab commands may run at all: a local-only project never runs shared text.
#[must_use]
pub fn shared_commands_allowed(settings: &Settings) -> bool {
    let has_local = !js_trim(&settings.setup).is_empty();
    Source::resolve(settings.source.as_deref(), has_local) != Source::Local
}

/// `getSetupTrustContent`: the setup script plus every default-tab command, or empty for a
/// local-only project.
#[must_use]
pub fn setup_trust_content(settings: &Settings, hooks: Option<&Hooks>) -> String {
    let Some(hooks) = hooks.filter(|_| shared_commands_allowed(settings)) else {
        return String::new();
    };
    let tabs = hooks
        .default_tabs
        .iter()
        .enumerate()
        .filter_map(|(i, tab)| {
            let command = tab.command.as_deref()?;
            let title = tab.title.as_deref().map(|t| format!(" {t}"));
            Some(format!(
                "# defaultTabs[{}]{}\n{command}",
                i + 1,
                title.unwrap_or_default()
            ))
        });
    hooks
        .setup
        .iter()
        .cloned()
        .chain(tabs)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What was approved for one repo text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    Always,
    Hashes(Vec<String>),
}

impl Approval {
    /// `several_hosts`: repo-wide trust is ignored then, as it could cover another host's script.
    #[must_use]
    pub fn stored(trust: &Value, repo: &str, kind: Kind, several_hosts: bool) -> Self {
        if !several_hosts && trust::always_trusted(trust, repo) {
            Self::Always
        } else {
            Self::Hashes(trust::approved_hashes(trust, repo, kind))
        }
    }

    /// Whether this exact text may run. Empty text runs nothing, so it is covered.
    #[must_use]
    pub fn covers(&self, content: &str) -> bool {
        match self {
            Self::Always => true,
            Self::Hashes(hashes) => {
                js_trim(content).is_empty() || hashes.contains(&trust::hash(content))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Run,
    Skip,
    /// `changed`: something was approved before, but not this text.
    Ask {
        changed: bool,
    },
}

/// `has_work`: a script or a tab command exists after the source policy.
#[must_use]
pub fn setup_decision(
    has_work: bool,
    run: RunPolicy,
    content: &str,
    approval: &Approval,
) -> Decision {
    if !has_work || run == RunPolicy::Skip {
        return Decision::Skip;
    }
    let approved = approval.covers(content);
    if approved && run == RunPolicy::Run {
        return Decision::Run;
    }
    Decision::Ask {
        changed: !approved && matches!(approval, Approval::Hashes(h) if !h.is_empty()),
    }
}

/// Removal has no run policy: unapproved repo text asks, anything else runs.
#[must_use]
pub fn archive_decision(script: &Script, approval: &Approval) -> Decision {
    if script.command().is_none() {
        Decision::Skip
    } else if approval.covers(&script.shared) {
        Decision::Run
    } else {
        Decision::Ask {
            changed: matches!(approval, Approval::Hashes(h) if !h.is_empty()),
        }
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
