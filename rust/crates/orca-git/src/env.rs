//! Environment hardening for every git child. Ports the TS recipe in
//! `src/main/git/command-runner/git-environment/git-process-env.ts`.

use std::collections::HashMap;

/// `src/shared/git/commands/git-output-locale.ts:3-5`: English diagnostics so parsers can match stderr.
const UNTRANSLATED_OUTPUT: [(&str, &str); 3] = [
    ("LANGUAGE", "en"),
    ("LC_ALL", "en_US.UTF-8"),
    ("LANG", "en_US.UTF-8"),
];

/// `git-process-env.ts:63-68`: an inherited pathspec mode would reinterpret every pathspec Orca writes.
const PATHSPEC_RESET: [(&str, &str); 4] = [
    ("GIT_LITERAL_PATHSPECS", "0"),
    ("GIT_GLOB_PATHSPECS", "0"),
    ("GIT_NOGLOB_PATHSPECS", "0"),
    ("GIT_ICASE_PATHSPECS", "0"),
];

/// Changes to apply on top of the inherited environment, so the parent env is never copied.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EnvDelta {
    pub set: Vec<(String, String)>,
    pub remove: Vec<String>,
}

impl EnvDelta {
    fn put(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.set.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => self.set.push((key.to_owned(), value)),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.set
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct EnvOptions {
    /// `git-process-env.ts:25-27`: `GIT_OPTIONAL_LOCKS=0` (reads). Writes leave git's default so index refreshes persist.
    pub optional_locks_disabled: bool,
    /// Extra `-c key=value` equivalents, appended via the `GIT_CONFIG_COUNT` protocol.
    pub config: Vec<(String, String)>,
    /// Block every network transport and lazy fetch (`OFFLINE_GIT_ENV`, `git-process-env.ts:43`).
    pub offline: bool,
}

/// Disable interactive Git prompts while preserving configured askpass programs.
pub fn prompt_guards(inherited: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut delta = EnvDelta::default();
    // `git-credential-prompt-env.ts:62-72`: scalar guards only; keep caller askpass programs.
    delta.put("GIT_TERMINAL_PROMPT", "0");
    delta.put(
        "GIT_ASKPASS",
        inherited.get("GIT_ASKPASS").cloned().unwrap_or_default(),
    );
    delta.put(
        "SSH_ASKPASS",
        inherited.get("SSH_ASKPASS").cloned().unwrap_or_default(),
    );
    delta.put("GCM_INTERACTIVE", "never");

    delta.set
}

pub fn build_env(inherited: &HashMap<String, String>, options: &EnvOptions) -> EnvDelta {
    let mut delta = EnvDelta::default();
    for (k, v) in UNTRANSLATED_OUTPUT.iter().chain(PATHSPEC_RESET.iter()) {
        delta.put(k, *v);
    }

    delta.set.extend(prompt_guards(inherited));

    // `git-process-env.ts:104-110`: never hang on ssh host-key or password prompts.
    if !inherited.contains_key("GIT_SSH_COMMAND") && !inherited.contains_key("GIT_SSH") {
        delta.put("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    if cfg!(windows) {
        delta.put("WSL_UTF8", "1");
    }

    // `git-no-prompt-env.ts:2`: Git for Windows may launch GIT_ASK_YESNO for locked files.
    for key in inherited.keys() {
        if key.eq_ignore_ascii_case("GIT_ASK_YESNO") {
            delta.remove.push(key.clone());
        }
    }

    if options.optional_locks_disabled {
        delta.put("GIT_OPTIONAL_LOCKS", "0");
    }
    if options.offline {
        delta.put("GIT_NO_LAZY_FETCH", "1");
        delta.put("GIT_ALLOW_PROTOCOL", "");
    }
    apply_config(inherited, &options.config, &mut delta);
    delta
}

fn is_config_protocol_key(key: &str) -> bool {
    key == "GIT_CONFIG_COUNT"
        || indexed_suffix(key, "GIT_CONFIG_KEY_").is_some()
        || indexed_suffix(key, "GIT_CONFIG_VALUE_").is_some()
}

fn indexed_suffix(key: &str, prefix: &str) -> Option<usize> {
    let digits = key.strip_prefix(prefix)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Port of `readValidGitConfigEnvCount` (`git-credential-prompt-env.ts:32-62`): the protocol is
/// valid only when COUNT matches complete, gap-free KEY/VALUE pairs.
fn valid_config_count(inherited: &HashMap<String, String>) -> Option<usize> {
    let indexed = inherited
        .keys()
        .filter(|k| {
            indexed_suffix(k, "GIT_CONFIG_KEY_").is_some()
                || indexed_suffix(k, "GIT_CONFIG_VALUE_").is_some()
        })
        .count();
    let Some(raw) = inherited.get("GIT_CONFIG_COUNT") else {
        return (indexed == 0).then_some(0);
    };
    if raw.is_empty()
        || !raw.bytes().all(|b| b.is_ascii_digit())
        || (raw.len() > 1 && raw.starts_with('0'))
    {
        return None;
    }
    let count: usize = raw.parse().ok()?;
    if indexed != count.checked_mul(2)? {
        return None;
    }
    (0..count)
        .all(|i| {
            inherited.contains_key(&format!("GIT_CONFIG_KEY_{i}"))
                && inherited.contains_key(&format!("GIT_CONFIG_VALUE_{i}"))
        })
        .then_some(count)
}

/// Append overrides after a valid inherited protocol. A broken inherited one (agents scrub names
/// containing KEY and leave COUNT, so git refuses every command, #26594) is dropped entirely.
fn apply_config(
    inherited: &HashMap<String, String>,
    config: &[(String, String)],
    delta: &mut EnvDelta,
) {
    let start = match valid_config_count(inherited) {
        Some(count) => count,
        None => {
            for key in inherited.keys().filter(|k| is_config_protocol_key(k)) {
                delta.remove.push(key.clone());
            }
            0
        }
    };
    if config.is_empty() {
        return;
    }
    for (offset, (key, value)) in config.iter().enumerate() {
        delta.put(&format!("GIT_CONFIG_KEY_{}", start + offset), key.clone());
        delta.put(
            &format!("GIT_CONFIG_VALUE_{}", start + offset),
            value.clone(),
        );
    }
    delta.put("GIT_CONFIG_COUNT", (start + config.len()).to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn guards_prompts_and_pins_locale() {
        let delta = build_env(&env(&[]), &EnvOptions::default());
        assert_eq!(delta.get("GIT_TERMINAL_PROMPT"), Some("0"));
        assert_eq!(delta.get("GCM_INTERACTIVE"), Some("never"));
        assert_eq!(delta.get("LC_ALL"), Some("en_US.UTF-8"));
        assert_eq!(delta.get("GIT_LITERAL_PATHSPECS"), Some("0"));
        assert_eq!(delta.get("GIT_SSH_COMMAND"), Some("ssh -o BatchMode=yes"));
        assert_eq!(delta.get("GIT_OPTIONAL_LOCKS"), None);
    }

    #[test]
    fn keeps_caller_askpass_and_ssh_command() {
        let inherited = env(&[("GIT_ASKPASS", "/bin/ask"), ("GIT_SSH", "/bin/ssh")]);
        let delta = build_env(&inherited, &EnvOptions::default());
        assert_eq!(delta.get("GIT_ASKPASS"), Some("/bin/ask"));
        assert_eq!(delta.get("SSH_ASKPASS"), Some(""));
        assert_eq!(delta.get("GIT_SSH_COMMAND"), None);
    }

    #[test]
    fn reads_disable_optional_locks() {
        let options = EnvOptions {
            optional_locks_disabled: true,
            ..EnvOptions::default()
        };
        assert_eq!(
            build_env(&env(&[]), &options).get("GIT_OPTIONAL_LOCKS"),
            Some("0")
        );
    }

    #[test]
    fn appends_config_after_valid_inherited_protocol() {
        let inherited = env(&[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "a.b"),
            ("GIT_CONFIG_VALUE_0", "1"),
        ]);
        let options = EnvOptions {
            config: vec![("core.quotepath".into(), "false".into())],
            ..EnvOptions::default()
        };
        let delta = build_env(&inherited, &options);
        assert_eq!(delta.get("GIT_CONFIG_COUNT"), Some("2"));
        assert_eq!(delta.get("GIT_CONFIG_KEY_1"), Some("core.quotepath"));
        assert_eq!(delta.get("GIT_CONFIG_VALUE_1"), Some("false"));
        assert!(delta.remove.is_empty());
    }

    #[test]
    fn drops_scrubbed_config_protocol_that_would_make_git_refuse() {
        let inherited = env(&[("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_VALUE_0", "1")]);
        let delta = build_env(&inherited, &EnvOptions::default());
        let mut removed = delta.remove.clone();
        removed.sort();
        assert_eq!(removed, ["GIT_CONFIG_COUNT", "GIT_CONFIG_VALUE_0"]);
    }

    #[test]
    fn removes_yes_no_prompt_case_insensitively() {
        let delta = build_env(&env(&[("git_ask_yesno", "x")]), &EnvOptions::default());
        assert_eq!(delta.remove, ["git_ask_yesno"]);
    }
}
