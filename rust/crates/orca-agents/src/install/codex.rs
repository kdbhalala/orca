//! Codex's `~/.codex/hooks.json` and the approvals that let it run Orca's entry unprompted.
//! Mirrors the real-home pass of `codex-real-home-hook-{install,entry-plan,sweep}.ts`, with the
//! approval hashes computed here instead of asked from `codex app-server`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::entries::{self, event, hooks_of, is_ours, set_event, without_ours};
use super::trust::{self, Approval, Edit};
use super::{HookHome, InstallError, State, file, plan};

pub(super) const STEM: &str = "codex-hook";
const SCRIPT: &str = include_str!("assets/codex-hook.sh");
const COMMAND_FORM: u32 = 2;
const FORM_MARKER: &str = "orca-agent-hook-form=";

struct Planned {
    name: &'static str,
    label: &'static str,
    hook: &'static Value,
}

fn planned() -> Vec<Planned> {
    plan()["codex"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Planned {
                name: e["event"].as_str()?,
                label: e["label"].as_str()?,
                hook: &e["hook"],
            })
        })
        .collect()
}

pub(super) fn config_path(home: &HookHome) -> PathBuf {
    home.codex_dir.join("hooks.json")
}

fn toml_path(home: &HookHome) -> PathBuf {
    home.codex_dir.join("config.toml")
}

/// Codex keys approvals by the home as spelled or with its links resolved.
fn source_paths(home: &HookHome) -> Vec<String> {
    let spelled = config_path(home).display().to_string();
    let resolved =
        fs::canonicalize(&home.codex_dir).map(|dir| dir.join("hooks.json").display().to_string());
    match resolved {
        Ok(resolved) if resolved != spelled => vec![spelled, resolved],
        _ => vec![spelled],
    }
}

type Object = Map<String, Value>;

/// The file's object and its `hooks`. Codex skips files with other keys, so adding to one could lose what the user keeps there.
fn read_hooks(home: &HookHome, text: Option<&str>) -> Result<(Object, Object), InstallError> {
    let path = config_path(home);
    let config = file::parse_object(&path, text)?;
    if config.keys().any(|k| k != "hooks" && k != "description") {
        return Err(InstallError::Refused(format!(
            "Orca cannot add its hook to {}",
            path.display()
        )));
    }
    let hooks = hooks_of(&config, &path)?;
    Ok((config, hooks))
}

fn form_of(command: &str, current: &str) -> u32 {
    if command == current {
        return COMMAND_FORM;
    }
    command
        .split_once(FORM_MARKER)
        .and_then(|(_, rest)| {
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

/// Where each of the user's handlers sits, so its approval can follow it.
fn user_slots(hooks: &Map<String, Value>) -> HashMap<String, Vec<(usize, usize)>> {
    hooks
        .keys()
        .map(|name| {
            let slots = event(hooks, name)
                .iter()
                .enumerate()
                .flat_map(|(group, definition)| {
                    definition["hooks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .filter(|(_, h)| !is_ours(h, STEM))
                        .map(move |(handler, _)| (group, handler))
                })
                .collect();
            (name.clone(), slots)
        })
        .collect()
}

fn label_of(event_name: &str) -> Option<&'static str> {
    Some(match event_name {
        "SessionStart" => "session_start",
        "SessionEnd" => "session_end",
        "UserPromptSubmit" => "user_prompt_submit",
        "SubagentStart" => "subagent_start",
        "SubagentStop" => "subagent_stop",
        "PreToolUse" => "pre_tool_use",
        "PermissionRequest" => "permission_request",
        "PostToolUse" => "post_tool_use",
        "Stop" => "stop",
        "Interrupt" => "interrupt",
        "PreCompact" => "pre_compact",
        "PostCompact" => "post_compact",
        _ => return None,
    })
}

fn key(source: &str, label: &str, group: usize, handler: usize) -> String {
    format!("{source}:{label}:{group}:{handler}")
}

/// Approvals of user handlers that a removal shifted.
fn moves(
    home: &HookHome,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) -> Result<Edit, InstallError> {
    let states = trust::read(&toml_path(home))?;
    let (old, new) = (user_slots(before), user_slots(after));
    let mut edit = Edit::default();
    for source in source_paths(home) {
        for (name, slots) in &old {
            let Some(label) = label_of(name) else {
                continue;
            };
            for (&(g, h), &(ng, nh)) in slots.iter().zip(new.get(name).into_iter().flatten()) {
                let old_key = key(&source, label, g, h);
                if (g, h) != (ng, nh)
                    && let Some(approval) = states.get(&old_key)
                {
                    edit.remove.push(old_key);
                    edit.write
                        .push((key(&source, label, ng, nh), approval.clone()));
                }
            }
        }
    }
    Ok(edit)
}

fn write_hooks(
    home: &HookHome,
    seen: Option<&str>,
    mut config: Map<String, Value>,
    hooks: Map<String, Value>,
) -> Result<bool, InstallError> {
    config.insert("hooks".into(), Value::Object(hooks));
    let next = file::to_json(&config)?;
    file::publish(&config_path(home), seen, &next, None)
}

struct Plan {
    /// Groups Orca no longer wants; they are removed first so approvals can move with them.
    prune: bool,
    hooks: Map<String, Value>,
    changed: HashSet<&'static str>,
    /// Orca's group index per managed event.
    slots: Vec<(Planned, usize)>,
}

fn entry_plan(hooks: &Map<String, Value>) -> Plan {
    let mut plan = Plan {
        prune: false,
        hooks: hooks.clone(),
        changed: HashSet::new(),
        slots: Vec::new(),
    };
    let mut pruned = hooks.clone();
    for wanted in planned() {
        let current = event(hooks, wanted.name);
        let command = wanted.hook["command"].as_str().unwrap_or_default();
        let ours = || {
            current
                .iter()
                .enumerate()
                .flat_map(|(group, d)| {
                    d["hooks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(move |h| (group, h))
                })
                .filter(|(_, h)| is_ours(h, STEM))
        };
        // A newer Orca's entry stays as it is.
        if ours().any(|(_, h)| {
            form_of(h["command"].as_str().unwrap_or_default(), command) > COMMAND_FORM
        }) {
            continue;
        }
        let keeper = ours().find(|(group, _)| {
            current[*group].as_object().is_some_and(|d| {
                d.len() == 1
                    && d["hooks"]
                        .as_array()
                        .is_some_and(|hs| hs.iter().all(|h| is_ours(h, STEM)))
            })
        });
        let mut next = without_ours(current, STEM);
        let slot = keeper.map_or(next.len(), |(group, _)| {
            without_ours(&current[..group], STEM).len()
        });
        if let Some((_, hook)) = keeper {
            next.insert(slot, json!({ "hooks": [hook] }));
        }
        if next != current {
            set_event(&mut pruned, wanted.name, next);
            plan.prune = true;
            continue;
        }
        if keeper.map(|(_, h)| h) != Some(wanted.hook) {
            let mut definitions = current.to_vec();
            let group = json!({ "hooks": [wanted.hook] });
            match definitions.get_mut(slot) {
                Some(held) => *held = group,
                None => definitions.push(group),
            }
            set_event(&mut plan.hooks, wanted.name, definitions);
            plan.changed.insert(wanted.label);
        }
        plan.slots.push((wanted, slot));
    }
    if plan.prune {
        plan.hooks = pruned;
    }
    plan
}

/// Approvals Orca's entries need, and leftovers of entries that are gone.
fn approval_edit(home: &HookHome, plan: &Plan) -> Result<Edit, InstallError> {
    let states = trust::read(&toml_path(home))?;
    let mut edit = Edit::default();
    let mut held = HashSet::new();
    for source in source_paths(home) {
        for (wanted, slot) in &plan.slots {
            let key = key(&source, wanted.label, *slot, 0);
            held.insert(key.clone());
            // An enabled approval of an unchanged entry may carry Codex's own hash; keep it.
            let keep = !plan.changed.contains(wanted.label)
                && states
                    .get(&key)
                    .is_some_and(|a| a.enabled != Some(false) && a.trusted_hash.is_some());
            if !keep {
                edit.write.push((
                    key,
                    Approval {
                        trusted_hash: Some(trust::hash(wanted.label, wanted.hook)),
                        enabled: Some(true),
                    },
                ));
            }
        }
    }
    edit.remove = our_approvals(home, &states)
        .filter(|key| !held.contains(key))
        .collect();
    Ok(edit)
}

/// Keys under our `hooks.json` whose hash is one Orca computes: nobody else's approval.
fn our_approvals<'a>(
    home: &HookHome,
    states: &'a HashMap<String, Approval>,
) -> impl Iterator<Item = String> + 'a {
    let ours: Vec<(String, String)> = source_paths(home)
        .iter()
        .flat_map(|source| {
            planned().into_iter().map(move |p| {
                (
                    format!("{source}:{}:", p.label),
                    trust::hash(p.label, p.hook),
                )
            })
        })
        .collect();
    states
        .iter()
        .filter(move |(key, approval)| {
            ours.iter().any(|(prefix, hash)| {
                key.starts_with(prefix) && approval.trusted_hash.as_ref() == Some(hash)
            })
        })
        .map(|(key, _)| key.clone())
}

pub(super) fn install(home: &HookHome) -> Result<(), InstallError> {
    let path = config_path(home);
    for _ in 0..4 {
        let seen = file::read(&path)?;
        let (config, hooks) = read_hooks(home, seen.as_deref())?;
        let plan = entry_plan(&hooks);
        if plan.prune {
            let moved = moves(home, &hooks, &plan.hooks)?;
            if write_hooks(home, seen.as_deref(), config, plan.hooks)? {
                trust::edit(&toml_path(home), &moved)?;
            }
            continue;
        }
        let edit = approval_edit(home, &plan)?;
        let approvals = Edit {
            remove: Vec::new(),
            write: edit.write,
        };
        trust::check(&toml_path(home), &approvals)?;
        file::write_script(&home.script(STEM), SCRIPT)?;
        // Approve before the entry exists, so Codex never asks about it.
        trust::edit(&toml_path(home), &approvals)?;
        if plan.hooks != hooks && !write_hooks(home, seen.as_deref(), config, plan.hooks)? {
            continue;
        }
        return trust::edit(
            &toml_path(home),
            &Edit {
                remove: edit.remove,
                write: Vec::new(),
            },
        );
    }
    Err(InstallError::Refused(format!(
        "{} kept changing while Orca was updating it",
        path.display()
    )))
}

pub(super) fn remove(home: &HookHome) -> Result<(), InstallError> {
    let path = config_path(home);
    let mut done = false;
    for _ in 0..3 {
        let seen = file::read(&path)?;
        let (config, hooks) = read_hooks(home, seen.as_deref())?;
        let mut next = hooks.clone();
        if !entries::remove_all(&mut next, STEM) {
            done = true;
            break;
        }
        let moved = moves(home, &hooks, &next)?;
        if write_hooks(home, seen.as_deref(), config, next)? {
            trust::edit(&toml_path(home), &moved)?;
            done = true;
            break;
        }
    }
    if !done {
        return Err(InstallError::Refused(format!(
            "{} kept changing while Orca was updating it",
            path.display()
        )));
    }
    let states = trust::read(&toml_path(home))?;
    trust::edit(
        &toml_path(home),
        &Edit {
            remove: our_approvals(home, &states).collect(),
            write: Vec::new(),
        },
    )
}

pub(super) fn refresh_script(home: &HookHome) -> Result<(), InstallError> {
    let path = home.script(STEM);
    if path.exists() {
        file::write_script(&path, SCRIPT)?;
    }
    Ok(())
}

pub(super) fn status(home: &HookHome) -> Result<(State, Option<String>), InstallError> {
    let seen = file::read(&config_path(home))?;
    let (_, hooks) = read_hooks(home, seen.as_deref())?;
    let states = trust::read(&toml_path(home))?;
    let sources = source_paths(home);
    let (mut missing, mut unapproved) = (Vec::new(), Vec::new());
    let events = planned();
    for wanted in &events {
        let slot = event(&hooks, wanted.name)
            .iter()
            .enumerate()
            .find_map(|(group, d)| {
                let handler = d["hooks"]
                    .as_array()?
                    .iter()
                    .position(|h| h["command"] == wanted.hook["command"])?;
                Some((group, handler))
            });
        let Some((group, handler)) = slot else {
            missing.push(wanted.name);
            continue;
        };
        let hash = trust::hash(wanted.label, wanted.hook);
        let approved = sources.iter().any(|source| {
            states
                .get(&key(source, wanted.label, group, handler))
                .is_some_and(|a| a.enabled != Some(false) && a.trusted_hash.as_ref() == Some(&hash))
        });
        if !approved {
            unapproved.push(wanted.name);
        }
    }
    if missing.len() == events.len() {
        return Ok((State::NotInstalled, None));
    }
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("Missing for events: {}", missing.join(", ")));
    }
    if !unapproved.is_empty() {
        parts.push(format!(
            "Approval not confirmed for events: {}. Check /hooks in Codex",
            unapproved.join(", ")
        ));
    }
    Ok(if parts.is_empty() {
        (State::Installed, None)
    } else {
        (State::Partial, Some(parts.join("; ")))
    })
}
