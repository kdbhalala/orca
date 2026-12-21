use std::collections::BTreeMap;

/// Inputs for the base PTY environment (TS: `createDaemonPtyEnvironment`).
#[derive(Debug, Clone, Default)]
pub struct PtyEnvOptions {
    /// Inherited environment, usually `std::env::vars()`.
    pub inherited: BTreeMap<String, String>,
    /// Caller overrides; win over the Orca defaults except for pane identity scrubbing.
    pub requested: BTreeMap<String, String>,
    /// Keys the caller wants removed.
    pub delete: Vec<String>,
    pub app_version: Option<String>,
}

const PANE_IDENTITY_KEYS: &[&str] = &[
    "ORCA_PANE_KEY",
    "ORCA_TAB_ID",
    "ORCA_WORKTREE_ID",
    "ORCA_AGENT_LAUNCH_TOKEN",
    "ORCA_WSL_CLI_DIR",
    "JCODE_RUNTIME_DIR",
    "Q_TERM",
    "Q_TERM_TMUX",
    "QTERM_SESSION_ID",
    "ORCA_WSL_ORCAD_HOST",
    "ORCA_WSL_DISTRO_GUID",
    "ORCA_SERVE_APPIMAGE",
    "ORCA_ORCAD_IDLE_TIMEOUT_MS",
    "ORCA_ORCAD_MANAGED_ACTIVATION_ROOT",
    "ORCA_HISTFILE",
];
const ALWAYS_REMOVED: &[&str] = &["ELECTRON_RUN_AS_NODE", "BUN_BE_BUN", "NO_COLOR"];

/// A pane never inherits another pane's identity; only explicit values survive.
pub fn build_pty_env(opts: &PtyEnvOptions) -> BTreeMap<String, String> {
    let mut env = opts.inherited.clone();
    for (k, v) in [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "Orca"),
        ("FORCE_HYPERLINK", "1"),
    ] {
        env.insert(k.to_owned(), v.to_owned());
    }
    env.insert(
        "TERM_PROGRAM_VERSION".to_owned(),
        opts.app_version
            .clone()
            .or_else(|| opts.inherited.get("ORCA_APP_VERSION").cloned())
            .unwrap_or_else(|| "0.0.0-dev".to_owned()),
    );
    for key in PANE_IDENTITY_KEYS {
        env.remove(*key);
    }
    env.extend(opts.requested.clone());
    for key in ALWAYS_REMOVED {
        env.remove(*key);
    }
    for key in &opts.delete {
        env.remove(key);
    }

    env.entry("LANG".to_owned())
        .or_insert_with(|| "en_US.UTF-8".to_owned());
    #[cfg(windows)]
    {
        let path = opts
            .requested
            .iter()
            .chain(env.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.clone());
        env.retain(|k, _| !k.eq_ignore_ascii_case("PATH"));
        if let Some(path) = path
            && !opts.delete.iter().any(|k| k.eq_ignore_ascii_case("PATH"))
        {
            env.insert("PATH".into(), path);
        }
        if let Some(value) = env.get_mut("PATHEXT") {
            let entries: Vec<_> = value
                .split(';')
                .map(str::trim)
                .filter(|v| v.starts_with('.') && v.len() > 1)
                .collect();
            *value = if entries.is_empty() {
                ".COM;.EXE;.BAT;.CMD".into()
            } else {
                entries.join(";")
            };
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_identity_and_applies_overrides() {
        let mut o = PtyEnvOptions::default();
        o.inherited.insert("ORCA_PANE_KEY".into(), "old".into());
        o.inherited.insert("NO_COLOR".into(), "1".into());
        o.requested.insert("ORCA_TAB_ID".into(), "t1".into());
        o.requested.insert("TERM".into(), "screen".into());
        let env = build_pty_env(&o);
        assert!(!env.contains_key("ORCA_PANE_KEY"));
        assert!(!env.contains_key("NO_COLOR"));
        assert_eq!(env["ORCA_TAB_ID"], "t1");
        assert_eq!(env["TERM"], "screen");
        assert_eq!(env["COLORTERM"], "truecolor");
        assert_eq!(env["LANG"], "en_US.UTF-8");
    }
}
