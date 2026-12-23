//! Codex hook approvals: `[hooks.state."<hooks.json>:<event>:<group>:<handler>"]` in `config.toml`.

use std::collections::HashMap;
use std::path::Path;

use sha2::{Digest as _, Sha256};
use toml_edit::{DocumentMut, Item, TableLike, value};

use super::{InstallError, file};

/// Codex hashes the normalized handler; keys are written in sorted order on purpose.
pub(super) fn hash(label: &str, hook: &serde_json::Value) -> String {
    let timeout = hook["timeout"].as_u64().unwrap_or(600);
    let mut handler = serde_json::Map::new();
    handler.insert(
        "async".into(),
        hook["async"].as_bool().unwrap_or(false).into(),
    );
    handler.insert("command".into(), hook["command"].clone());
    if let Some(message) = hook.get("statusMessage") {
        handler.insert("statusMessage".into(), message.clone());
    }
    let timeout = if matches!(label, "interrupt" | "session_end") {
        timeout.clamp(1, 3)
    } else {
        timeout.max(1)
    };
    handler.insert("timeout".into(), timeout.into());
    handler.insert("type".into(), "command".into());
    let identity = serde_json::json!({ "event_name": label, "hooks": [handler] });
    let digest = Sha256::digest(identity.to_string().as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Approval {
    pub trusted_hash: Option<String>,
    pub enabled: Option<bool>,
}

fn parse(path: &Path, text: &str) -> Result<DocumentMut, InstallError> {
    text.parse()
        .map_err(|_| InstallError::Unparsable(path.to_owned()))
}

fn states(doc: &DocumentMut) -> Option<&dyn TableLike> {
    doc.get("hooks")?
        .as_table_like()?
        .get("state")?
        .as_table_like()
}

fn states_mut(doc: &mut DocumentMut) -> Option<&mut dyn TableLike> {
    doc.get_mut("hooks")?
        .as_table_like_mut()?
        .get_mut("state")?
        .as_table_like_mut()
}

fn approval(item: &Item) -> Option<Approval> {
    let table = item.as_table_like()?;
    Some(Approval {
        trusted_hash: table
            .get("trusted_hash")
            .and_then(Item::as_str)
            .map(str::to_owned),
        enabled: table.get("enabled").and_then(Item::as_bool),
    })
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

pub(super) fn read(path: &Path) -> Result<HashMap<String, Approval>, InstallError> {
    let text = file::read(path)?.unwrap_or_default();
    let doc = parse(path, strip_bom(&text))?;
    Ok(states(&doc)
        .into_iter()
        .flat_map(|t| t.iter())
        .filter_map(|(key, item)| Some((key.to_owned(), approval(item)?)))
        .collect())
}

/// Changes to the approval tables: removals, then writes.
#[derive(Default)]
pub(super) struct Edit {
    pub remove: Vec<String>,
    pub write: Vec<(String, Approval)>,
}

fn block(key: &str, approval: &Approval) -> String {
    let quote = |s: &str| serde_json::Value::from(s).to_string();
    let mut block = format!("[hooks.state.{}]", quote(key));
    if let Some(enabled) = approval.enabled {
        block.push_str(&format!("\nenabled = {enabled}"));
    }
    if let Some(hash) = &approval.trusted_hash {
        block.push_str(&format!("\ntrusted_hash = {}", quote(hash)));
    }
    block
}

fn apply(path: &Path, text: &str, edit: &Edit) -> Result<Option<String>, InstallError> {
    let mut doc = parse(path, text)?;
    let mut changed = false;
    let mut appended = Vec::new();
    if let Some(table) = states_mut(&mut doc) {
        for key in &edit.remove {
            changed |= table.remove(key).is_some();
        }
    }
    for (key, wanted) in &edit.write {
        let held = states_mut(&mut doc).and_then(|t| t.get_mut(key));
        match held {
            Some(item) if approval(item).as_ref() == Some(wanted) => {}
            Some(item) => {
                let table = item
                    .as_table_like_mut()
                    .ok_or_else(|| InstallError::Unparsable(path.to_owned()))?;
                if let Some(enabled) = wanted.enabled {
                    table.insert("enabled", value(enabled));
                }
                if let Some(hash) = &wanted.trusted_hash {
                    table.insert("trusted_hash", value(hash.as_str()));
                }
                changed = true;
            }
            None => appended.push(block(key, wanted)),
        }
    }
    if !changed && appended.is_empty() {
        return Ok(None);
    }
    let mut next = if changed {
        let out = doc.to_string();
        if text.contains("\r\n") && !out.contains('\r') {
            out.replace('\n', "\r\n")
        } else {
            out
        }
    } else {
        text.to_owned()
    };
    if !appended.is_empty() {
        let gap = match () {
            () if next.is_empty() || next.ends_with("\n\n") => "",
            () if next.ends_with('\n') => "\n",
            () => "\n\n",
        };
        next = format!("{next}{gap}{}\n", appended.join("\n\n"));
    }
    // Inline or dotted `hooks.state` cannot take another table without breaking the file.
    if next.parse::<DocumentMut>().is_err() {
        return Err(InstallError::Refused(format!(
            "{} keeps hook approvals inline, so Orca cannot add its own",
            path.display()
        )));
    }
    Ok(Some(next))
}

pub(super) fn edit(path: &Path, change: &Edit) -> Result<(), InstallError> {
    file::edit(path, Some(0o600), |seen| {
        apply(path, strip_bom(seen.unwrap_or_default()), change)
    })
}

/// Fails, writing nothing, when `change` could not be applied.
pub(super) fn check(path: &Path, change: &Edit) -> Result<(), InstallError> {
    let text = file::read(path)?.unwrap_or_default();
    apply(path, strip_bom(&text), change).map(|_| ())
}
