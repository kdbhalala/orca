//! Which hook commands are Orca's. Removal takes only an entry whose whole command Orca wrote,
//! never one that merely mentions an Orca script. Mirrors the POSIX half of
//! `managed-hook-command-ownership.ts`; Windows forms are never written here.

use std::sync::LazyLock;

use regex::Regex;

const PARENT_CAPTURE: &str = r#"ORCA_HOOK_AGENT_PID="${PPID:-}"; export ORCA_HOOK_AGENT_PID; "#;
const ASYNC_FLAG: &str = "export ORCA_HOOK_ASYNC=1; ";
const DRAIN: &str = "{ command -p cat 2>/dev/null || cat; } >/dev/null 2>&1 || :";
const BACKGROUND_DRAIN: &str =
    "{ exec 3<&0; { { command -p cat 2>/dev/null || cat; } <&3 || :; } >/dev/null 2>&1 & }";
const EXEC_DRAIN_PREFIX: &str = r"trap '' PIPE; printf '{}\n' 2>/dev/null || :; if { [ -p /dev/stdin ] || [ -S /dev/stdin ]; } && [ -f /bin/cat ] && [ -x /bin/cat ]; then exec /bin/cat >/dev/null 2>&1; fi; ";
const GIT_BASH_GUARD: &str = r#"if [ -z "${ORCA_AGENT_HOOK_PORT-}" ] || [ -z "${ORCA_AGENT_HOOK_TOKEN-}" ] || [ -z "${ORCA_PANE_KEY-}" ]; then exit 0; fi"#;
const NEUTRAL: &str = r"printf '{}\n'";

fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static ENV_ASSIGNMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    regex(
        r#"^[A-Za-z_][A-Za-z0-9_]*=(?:'[^']*'(?:\\''[^']*')*|"[^"\r\n`$]*"|[^\s;&|<>\r\n`"'$]+)[ \t]+"#,
    )
});
static SHELL_PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"^(?:/bin/sh|sh|bash)[ \t]+"));
static FORM_PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"^:\s+orca-agent-hook-form=\d+;\s*"));
static PANE_EXIT_PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r#"^\[ -n "\$\{ORCA_PANE_KEY-[^"\r\n]*" \]\s*\|\|\s*exit 0;\s*"#));
static ENV_GUARD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    regex(
        r#"^\[ -[nz] "(?:\$\{(?:ORCA_PANE_KEY|ORCA_AGENT_PANE|ORCA_AGENT_HOOK_ROOT|ORCA_AGENT_HOOK_PORT|HOME)-\})+" \]$"#,
    )
});
static TEST_CLAUSE: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r#"^\[ (?:'[^']*'|"[^"]*"|\\.|[^'"\\\]])* \]"#));
static AND: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"^[ \t]+&&[ \t]+"));
static PRINTF_PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"^printf[ \t]+'%s\\n'[ \t]+'[^']*'(?:\\''[^']*')*;\s*"));
static NEUTRAL_PREFIX: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"^printf[ \t]+'\{\}\\n';\s*"));

fn matched<'a>(re: &LazyLock<Option<Regex>>, text: &'a str) -> Option<&'a str> {
    re.as_ref()?.find(text).map(|m| m.as_str())
}

fn strip<'a>(re: &LazyLock<Option<Regex>>, text: &'a str) -> &'a str {
    &text[matched(re, text).map_or(0, str::len)..]
}

/// A POSIX word made only of quoted parts, or one bare word without shell syntax.
fn unquote(token: &str) -> Option<String> {
    let token = token.trim();
    let mut out = String::new();
    let mut rest = token;
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix('\'') {
            let (word, tail) = inner.split_once('\'')?;
            out.push_str(word);
            rest = tail;
        } else if let Some(tail) = rest
            .strip_prefix("\\'")
            .or_else(|| rest.strip_prefix(r#""'""#))
        {
            out.push('\'');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix(r#""\\""#) {
            out.push('\\');
            rest = tail;
        } else {
            break;
        }
    }
    if rest.is_empty() && !token.is_empty() {
        return Some(out);
    }
    if token.len() >= 2 && token.starts_with('"') && token.ends_with('"') {
        let inner = &token[1..token.len() - 1];
        let plain = !inner.contains(['"', '`', '\r', '\n']) && !inner.contains("$(");
        return plain.then(|| inner.to_owned());
    }
    let composite = token.contains([';', '&', '|', '<', '>', '`'])
        || token.contains("$(")
        || token.contains(char::is_whitespace);
    (!composite && !token.is_empty()).then(|| token.to_owned())
}

/// Orca's script of this agent, under any platform suffix.
struct Script<'a>(&'a str);

impl Script<'_> {
    fn is_path(&self, path: &str) -> bool {
        let path = path.replace('\\', "/");
        path.rsplit_once('/').is_some_and(|(dir, file)| {
            (dir == "agent-hooks" || dir.ends_with("/agent-hooks"))
                && file.rsplit_once('.').is_some_and(|(stem, ext)| {
                    stem == self.0 && matches!(ext, "sh" | "cmd" | "ps1")
                })
        })
    }

    fn is_token(&self, token: &str) -> bool {
        unquote(token).is_some_and(|path| self.is_path(&path))
    }

    fn is_direct(&self, command: &str, exact: Option<&str>) -> bool {
        let mut rest = command.trim();
        rest = rest
            .strip_prefix(PARENT_CAPTURE)
            .map_or(rest, str::trim_start);
        while let Some(found) = matched(&ENV_ASSIGNMENT, rest) {
            rest = &rest[found.len()..];
        }
        rest = rest.strip_suffix(" || :").map_or(rest, str::trim_end);
        let rest = strip(&SHELL_PREFIX, rest);
        exact.map_or_else(|| self.is_token(rest), |path| rest == path)
    }

    fn is_condition(&self, condition: &str, exact: Option<&str>) -> bool {
        let mut rest = condition.trim();
        loop {
            let Some(clause) = matched(&TEST_CLAUSE, rest) else {
                return false;
            };
            let file_test = ["[ -f ", "[ -r ", "[ -x "]
                .iter()
                .find_map(|p| clause.strip_prefix(p))
                .and_then(|c| c.strip_suffix(" ]"))
                .is_some_and(|path| exact.map_or_else(|| self.is_token(path), |e| path == e));
            if !file_test && matched(&ENV_GUARD, clause).is_none() {
                return false;
            }
            rest = &rest[clause.len()..];
            if rest.is_empty() {
                return true;
            }
            let Some(and) = matched(&AND, rest) else {
                return false;
            };
            rest = &rest[and.len()..];
        }
    }

    /// `if <guards>; then <script>; elif …; else <drain>; fi`
    fn is_if_wrapper(&self, command: &str, exact: Option<&str>) -> bool {
        let Some(mut rest) = command
            .trim()
            .strip_prefix("if ")
            .and_then(|c| c.strip_suffix("; fi"))
        else {
            return false;
        };
        let (mut first, mut managed) = (true, false);
        while !rest.is_empty() {
            if !first {
                if let Some(fallback) = rest.strip_prefix("; else ") {
                    return managed && is_fallback(fallback);
                }
                let Some(next) = rest.strip_prefix("; elif ") else {
                    return false;
                };
                rest = next;
            }
            first = false;
            let Some((condition, after)) = rest.split_once("; then ") else {
                return false;
            };
            let end = [after.find("; elif "), after.find("; else ")]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or(after.len());
            if !self.is_condition(condition, exact) || !self.is_direct(&after[..end], exact) {
                return false;
            }
            managed = true;
            rest = &after[end..];
        }
        managed
    }

    /// The `if [ -z "${HOME-}" ] … case "${OSTYPE-}"` wrapper that runs one script per platform.
    fn is_runtime_home(&self, command: &str) -> Option<bool> {
        const PRE: &str = r#"if [ -z "${HOME-}" ]; then "#;
        const MID: &str = r#"; else case "${OSTYPE-}" in msys*|cygwin*|win32*) "#;
        let inner = command.strip_prefix(PRE)?.strip_suffix(" ;; esac; fi")?;
        let (missing, branches) = inner.split_once(MID)?;
        let (windows, posix) = branches.rsplit_once(" ;; *) ")?;
        let windows = windows.trim();
        let script = windows.split(r#"[ -f ""#).nth(1)?.split('"').next()?;
        let stem = script
            .strip_prefix("${HOME-}/.orca/agent-hooks/")?
            .strip_suffix(".cmd")?;
        let operand = format!(r#""${{HOME-}}/.orca/agent-hooks/{stem}.sh""#);
        Some(
            stem == self.0
                && is_runtime_home_fallback(missing)
                && self.is_if_wrapper(posix, Some(&operand)),
        )
    }

    fn owns(&self, command: &str) -> bool {
        if command.trim().is_empty() {
            return false;
        }
        if self.is_direct(command, None) {
            return true;
        }
        let mut rest = command.trim().to_owned();
        if let Some(word) = rest.strip_prefix("/bin/sh -c ") {
            match unquote(word) {
                Some(inner) => rest = inner.trim().to_owned(),
                None => return false,
            }
        }
        let mut rest = rest.as_str();
        rest = rest.strip_prefix(ASYNC_FLAG).unwrap_or(rest);
        rest = strip(&FORM_PREFIX, rest);
        rest = rest.strip_prefix(PARENT_CAPTURE).unwrap_or(rest);
        rest = strip(&PANE_EXIT_PREFIX, rest);
        self.is_runtime_home(rest)
            .unwrap_or_else(|| self.is_if_wrapper(rest, None))
    }
}

fn is_fallback(fallback: &str) -> bool {
    let mut rest = strip(&PRINTF_PREFIX, fallback.trim());
    rest = strip(&NEUTRAL_PREFIX, rest);
    if let Some(tail) = rest.strip_prefix(GIT_BASH_GUARD) {
        let tail = tail.trim_start();
        rest = tail.strip_prefix(';').map_or(tail, str::trim_start);
    }
    rest = rest
        .strip_suffix(&format!("; {NEUTRAL}"))
        .map_or(rest, str::trim_end);
    matches!(rest, "" | ":" | "exit 0" | DRAIN | BACKGROUND_DRAIN)
        || rest.strip_prefix(EXEC_DRAIN_PREFIX) == Some(DRAIN)
        || rest == "cat >/dev/null 2>&1 || :"
}

fn is_runtime_home_fallback(fallback: &str) -> bool {
    fallback
        .trim()
        .strip_prefix(r#"case "${OSTYPE-}" in msys*|cygwin*|win32*) "#)
        .and_then(|s| s.strip_suffix(" ;; esac"))
        .and_then(|s| s.split_once(" ;; *) "))
        .is_some_and(|(windows, posix)| is_fallback(windows) && is_fallback(posix))
}

/// `stem` is the script's name without its suffix, e.g. `claude-hook`.
pub(super) fn owns(command: &str, stem: &str) -> bool {
    Script(stem).owns(command)
}

#[cfg(test)]
mod tests {
    use super::owns;

    #[test]
    fn owns_only_whole_orca_commands() {
        let plan: serde_json::Value =
            serde_json::from_str(include_str!("assets/plan.json")).expect("plan");
        for (agent, stem) in [("claude", "claude-hook"), ("codex", "codex-hook")] {
            for event in plan[agent].as_array().expect("events") {
                let command = event["hook"]["command"].as_str().expect("command");
                assert!(owns(command, stem), "{command}");
                assert!(owns(&format!("export ORCA_HOOK_ASYNC=1; {command}"), stem));
                assert!(!owns(&format!("{command}; say done"), stem));
                assert!(!owns(&format!("say start; {command}"), stem));
                assert!(!owns(command, "other-hook"));
                if let Some(previous) = event["previous"].as_str() {
                    assert!(owns(previous, stem), "{previous}");
                }
            }
        }
        for mine in [
            "/bin/sh '/u/.orca/agent-hooks/claude-hook.sh'",
            r#"if [ -f '/u/.orca/agent-hooks/claude-hook.sh' ]; then /bin/sh '/u/.orca/agent-hooks/claude-hook.sh'; else cat >/dev/null 2>&1 || :; fi"#,
        ] {
            assert!(owns(mine, "claude-hook"), "{mine}");
        }
        for theirs in [
            "/bin/sh /u/.orca/agent-hooks/claude-hook.sh && say done",
            "/u/bin/claude-hook.sh",
            "echo /u/.orca/agent-hooks/claude-hook.sh",
            r#"if [ -n "$X" ]; then /bin/sh '/u/.orca/agent-hooks/claude-hook.sh'; fi"#,
        ] {
            assert!(!owns(theirs, "claude-hook"), "{theirs}");
        }
    }
}
