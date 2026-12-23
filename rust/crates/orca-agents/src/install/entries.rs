//! Orca's entries inside a `hooks` object, leaving every other entry as the user wrote it.

use std::path::Path;

use serde_json::{Map, Value};

use super::InstallError;
use super::ownership::owns;

const DIRECT_KEYS: [&str; 3] = ["command", "bash", "powershell"];

fn has_args(value: &Value) -> bool {
    value
        .get("args")
        .is_some_and(|a| a.as_array().is_none_or(|a| !a.is_empty()))
}

/// True when this handler object runs one of Orca's commands and nothing else.
pub(super) fn is_ours(hook: &Value, stem: &str) -> bool {
    let Some(command) = hook.get("command").and_then(Value::as_str) else {
        return false;
    };
    if !has_args(hook) {
        return owns(command, stem);
    }
    let shell = matches!(command.trim(), "/bin/sh" | "sh" | "bash");
    match hook["args"].as_array().map(Vec::as_slice) {
        Some([script]) if shell => script.as_str().is_some_and(|s| owns(s, stem)),
        Some([flag, script]) if shell && flag == "-c" => {
            script.as_str().is_some_and(|s| owns(s, stem))
        }
        _ => false,
    }
}

fn direct_is_ours(definition: &Value, key: &str, stem: &str) -> bool {
    !has_args(definition)
        && definition
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|c| owns(c, stem))
}

/// `definitions` without Orca's commands; a group left with no command is dropped.
pub(super) fn without_ours(definitions: &[Value], stem: &str) -> Vec<Value> {
    definitions
        .iter()
        .filter_map(|definition| {
            let Some(object) = definition.as_object() else {
                return Some(definition.clone());
            };
            let nested = definition.get("hooks").and_then(Value::as_array);
            let direct: Vec<&str> = DIRECT_KEYS
                .into_iter()
                .filter(|key| direct_is_ours(definition, key, stem))
                .collect();
            let kept: Option<Vec<Value>> = nested.map(|hooks| {
                hooks
                    .iter()
                    .filter(|h| !is_ours(h, stem))
                    .cloned()
                    .collect()
            });
            let nested_changed = kept.as_ref().map(Vec::len) != nested.map(Vec::len);
            if direct.is_empty() && !nested_changed {
                return Some(definition.clone());
            }
            let mut next = object.clone();
            for key in direct {
                next.shift_remove(key);
            }
            if nested_changed {
                match kept {
                    Some(hooks) if !hooks.is_empty() => {
                        next.insert("hooks".into(), Value::Array(hooks));
                    }
                    _ => {
                        next.shift_remove("hooks");
                    }
                }
            }
            let runs = DIRECT_KEYS
                .iter()
                .any(|k| next.get(*k).is_some_and(Value::is_string))
                || next
                    .get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(|h| !h.is_empty());
            runs.then_some(Value::Object(next))
        })
        .collect()
}

/// The `hooks` object, or an empty one. Any other shape is left alone.
pub(super) fn hooks_of(
    config: &Map<String, Value>,
    path: &Path,
) -> Result<Map<String, Value>, InstallError> {
    match config.get("hooks") {
        None => Ok(Map::new()),
        Some(Value::Object(hooks)) if hooks.values().all(Value::is_array) => Ok(hooks.clone()),
        Some(_) => Err(InstallError::Unparsable(path.to_owned())),
    }
}

pub(super) fn event<'a>(hooks: &'a Map<String, Value>, name: &str) -> &'a [Value] {
    hooks
        .get(name)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Sets an event's groups in place, removing the event when none is left.
pub(super) fn set_event(hooks: &mut Map<String, Value>, name: &str, definitions: Vec<Value>) {
    if definitions.is_empty() {
        hooks.shift_remove(name);
    } else {
        hooks.insert(name.to_owned(), Value::Array(definitions));
    }
}

/// Removes Orca's commands from every event. `false` when there were none.
pub(super) fn remove_all(hooks: &mut Map<String, Value>, stem: &str) -> bool {
    let mut changed = false;
    let names: Vec<String> = hooks.keys().cloned().collect();
    for name in names {
        let next = without_ours(event(hooks, &name), stem);
        if next != event(hooks, &name) {
            changed = true;
            set_event(hooks, &name, next);
        }
    }
    changed
}
