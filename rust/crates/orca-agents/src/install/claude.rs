//! Claude Code's `settings.json`. The events, commands and version floors are generated from the
//! TypeScript app (`assets/plan.json`), so an install over its install changes nothing.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::entries::{self, event, hooks_of, set_event, without_ours};
use super::{HookHome, InstallError, State, file, plan};

pub(super) const STEM: &str = "claude-hook";
const SCRIPT: &str = include_str!("assets/claude-hook.sh");
const ASYNC_FLAG: &str = "export ORCA_HOOK_ASYNC=1; ";
/// What an unprobed Claude is assumed to know.
const UNKNOWN_VERSION: Version = (1, 0, 64);
const ASYNC_PROMPT_SINCE: Version = (2, 1, 280);

pub(super) type Version = (u32, u32, u32);

/// Only Claude's own `x.y.z (Claude Code)` line counts, not a launcher's version.
pub(super) fn parse_version(output: &str) -> Option<Version> {
    let lower = output.to_lowercase();
    let line = lower.lines().find(|l| l.contains("(claude code)"))?;
    let word = line
        .split("(claude code)")
        .next()?
        .split_whitespace()
        .last()?;
    version(word)
}

fn version(text: &str) -> Option<Version> {
    let mut parts = text
        .split(['-', '+'])
        .next()?
        .split('.')
        .map(|p| p.parse().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

pub(super) fn config_path(home: &HookHome) -> PathBuf {
    home.claude_dir.join("settings.json")
}

struct Event<'a> {
    name: &'a str,
    matcher: Option<&'a str>,
    hook: &'a Value,
    previous: Option<&'a str>,
    wanted: bool,
}

fn events(cli: Option<Version>) -> Vec<Event<'static>> {
    let known = cli.unwrap_or(UNKNOWN_VERSION);
    plan()["claude"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Event {
                name: e["event"].as_str()?,
                matcher: e["matcher"].as_str(),
                hook: &e["hook"],
                previous: e["previous"].as_str(),
                wanted: version(e["since"].as_str()?)? <= known,
            })
        })
        .collect()
}

fn async_form(mut hook: Value) -> Value {
    let command = format!(
        "{ASYNC_FLAG}{}",
        hook["command"].as_str().unwrap_or_default()
    );
    hook["command"] = Value::from(command);
    hook["timeout"] = Value::from(10);
    hook
}

fn entry(event: &Event<'_>, current: &[Value], cli: Option<Version>) -> Value {
    let mut hook = event.hook.clone();
    if let Some(object) = hook.as_object_mut() {
        if event.name == "UserPromptSubmit" {
            // Claude holds the model request for a blocking prompt hook.
            if cli.is_some_and(|v| v >= ASYNC_PROMPT_SINCE) {
                object.insert("async".into(), Value::Bool(true));
            }
        } else if let Some(chosen) = current
            .iter()
            .filter_map(|d| d["hooks"].as_array())
            .flatten()
            .find(|h| h["async"].is_boolean() && entries::is_ours(h, STEM))
        {
            object.insert("async".into(), chosen["async"].clone());
        }
    }
    if event.name == "PermissionRequest" && hook["async"] == true {
        hook = async_form(hook);
    }
    match event.matcher {
        Some(matcher) => json!({ "matcher": matcher, "hooks": [hook] }),
        None => json!({ "hooks": [hook] }),
    }
}

pub(super) fn install(home: &HookHome, cli: Option<Version>) -> Result<(), InstallError> {
    let path = config_path(home);
    // A broken file stops the install before anything is written.
    let held = file::read(&path)?;
    hooks_of(&file::parse_object(&path, held.as_deref())?, &path)?;
    file::write_script(&home.script(STEM), SCRIPT)?;
    file::edit_json(&path, |config: &mut Map<String, Value>| {
        let mut hooks = hooks_of(config, &path)?;
        for planned in events(cli) {
            let current = event(&hooks, planned.name).to_vec();
            if planned.wanted {
                let mut next = without_ours(&current, STEM);
                next.push(entry(&planned, &current, cli));
                set_event(&mut hooks, planned.name, next);
            } else if cli.is_some() && !current.is_empty() {
                // An unprobed CLI must not retire what a known one installed.
                set_event(&mut hooks, planned.name, without_ours(&current, STEM));
            }
        }
        config.insert("hooks".into(), Value::Object(hooks));
        Ok(())
    })
}

pub(super) fn remove(home: &HookHome) -> Result<(), InstallError> {
    let path = config_path(home);
    file::edit_json(&path, |config| {
        let mut hooks = hooks_of(config, &path)?;
        if entries::remove_all(&mut hooks, STEM) {
            config.insert("hooks".into(), Value::Object(hooks));
        }
        Ok(())
    })
}

pub(super) fn refresh_script(home: &HookHome) -> Result<(), InstallError> {
    let path = home.script(STEM);
    if path.exists() {
        file::write_script(&path, SCRIPT)?;
    }
    Ok(())
}

pub(super) fn status(
    home: &HookHome,
    cli: Option<Version>,
) -> Result<(State, Option<String>), InstallError> {
    let path = config_path(home);
    let config = file::parse_object(&path, file::read(&path)?.as_deref())?;
    let hooks = hooks_of(&config, &path)?;
    let mut missing = Vec::new();
    let mut present = 0;
    for planned in events(cli).into_iter().filter(|e| e.wanted) {
        let current = planned.hook["command"].as_str().unwrap_or_default();
        let mut forms = vec![current.to_owned()];
        forms.extend(planned.previous.map(str::to_owned));
        if planned.name == "PermissionRequest" {
            let asynced: Vec<String> = forms.iter().map(|f| format!("{ASYNC_FLAG}{f}")).collect();
            forms.extend(asynced);
        }
        let found = event(&hooks, planned.name)
            .iter()
            .filter_map(|d| d["hooks"].as_array())
            .flatten()
            .any(|h| {
                h["command"]
                    .as_str()
                    .is_some_and(|c| forms.iter().any(|f| f == c))
            });
        if found {
            present += 1;
        } else {
            missing.push(planned.name);
        }
    }
    Ok(match (present, missing.is_empty()) {
        (_, true) => (State::Installed, None),
        (0, _) => (State::NotInstalled, None),
        _ => (
            State::Partial,
            Some(format!("Missing for events: {}", missing.join(", "))),
        ),
    })
}
