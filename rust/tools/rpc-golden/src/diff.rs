//! `rpc:diff` for two golden directories (`mobile/scripts/rpc-diff-report.ts`, `golden-difference.ts`).
use crate::golden::{canonical_json, Golden, OBSERVATION_FIELDS};
use crate::normalize::{first_difference, trunc};
use std::collections::BTreeMap;

fn checkpoint_keys(g: &Golden) -> Vec<String> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    g.checkpoints
        .iter()
        .map(|c| {
            let n = seen.entry(&c.id).and_modify(|n| *n += 1).or_insert(1);
            if *n == 1 {
                c.id.clone()
            } else {
                format!("{}#{n}", c.id)
            }
        })
        .collect()
}

/// Lines describing how `after` differs from `before`; empty when nothing moved.
pub fn describe_change(before: &Golden, after: &Golden, limit: usize) -> Vec<String> {
    let mut lines = vec![];
    if before.operation != after.operation {
        lines.push(format!(
            "operation: {:?} -> {:?}",
            before.operation, after.operation
        ));
    }
    if before.family != after.family {
        lines.push(format!("family: {:?} -> {:?}", before.family, after.family));
    }
    if before.named_deltas != after.named_deltas {
        lines.push(format!(
            "namedDeltas: {:?} -> {:?}",
            before.named_deltas, after.named_deltas
        ));
    }
    let (bk, ak) = (checkpoint_keys(before), checkpoint_keys(after));
    let missing: Vec<_> = bk.iter().filter(|k| !ak.contains(k)).collect();
    let extra: Vec<_> = ak.iter().filter(|k| !bk.contains(k)).collect();
    if !missing.is_empty() {
        lines.push(format!("checkpoints no longer recorded: {missing:?}"));
    }
    if !extra.is_empty() {
        lines.push(format!("checkpoints newly recorded: {extra:?}"));
    }
    let shared = |keys: &[String], other: &[String]| {
        keys.iter()
            .filter(|k| other.contains(k))
            .cloned()
            .collect::<Vec<_>>()
    };
    if shared(&bk, &ak) != shared(&ak, &bk) {
        lines.push("checkpoints recorded in a different order".into());
    }
    // Group repeated differences across checkpoints, as groupDifferences does.
    let mut groups: Vec<(String, Vec<String>, String)> = vec![];
    for (i, key) in bk.iter().enumerate() {
        let Some(j) = ak.iter().position(|k| k == key) else {
            continue;
        };
        for field in OBSERVATION_FIELDS {
            let (l, r) = (
                &before.checkpoints[i].fields[field],
                &after.checkpoints[j].fields[field],
            );
            if canonical_json(l) == canonical_json(r) {
                continue;
            }
            let (path, x, y) = first_difference(l, r, "");
            let sig = format!(
                "{field}{path}\0{}\0{}",
                canonical_json(&x),
                canonical_json(&y)
            );
            let text = format!(
                "field {field}{path}\n    was {}\n    now {}",
                trunc(&x),
                trunc(&y)
            );
            match groups.iter_mut().find(|g| g.0 == sig) {
                Some(g) => g.1.push(key.clone()),
                None => groups.push((sig, vec![key.clone()], text)),
            }
        }
    }
    for (_, cps, text) in groups.iter().take(limit) {
        let more = if cps.len() > 1 {
            format!(" (and {} later checkpoint(s))", cps.len() - 1)
        } else {
            String::new()
        };
        lines.push(format!("checkpoint {}{more} {text}", cps[0]));
    }
    if groups.len() > limit {
        lines.push(format!("… {} more differences", groups.len() - limit));
    }
    lines
}

pub fn diff_sets(before: &[Golden], after: &[Golden]) -> (String, usize) {
    let b: BTreeMap<&str, &Golden> = before.iter().map(|g| (g.id.as_str(), g)).collect();
    let a: BTreeMap<&str, &Golden> = after.iter().map(|g| (g.id.as_str(), g)).collect();
    let mut out = String::new();
    let mut changed_items = vec![];
    for (id, g) in &a {
        if let Some(prev) = b.get(id) {
            let lines = describe_change(prev, g, 5);
            if !lines.is_empty() {
                changed_items.push((g.family.as_str(), *id, lines));
            }
        }
    }
    changed_items.sort_by(|x, y| x.0.cmp(y.0).then(x.1.cmp(y.1)));
    let changed = changed_items.len();
    for (family, id, lines) in changed_items {
        out.push_str(&format!("\nchanged {id} [{family}]\n"));
        lines.iter().for_each(|l| out.push_str(&format!("  {l}\n")));
    }
    let mut added: Vec<_> = a
        .iter()
        .filter(|(k, _)| !b.contains_key(*k))
        .map(|(k, g)| (g.family.as_str(), *k))
        .collect();
    added.sort();
    let mut removed: Vec<_> = b
        .iter()
        .filter(|(k, _)| !a.contains_key(*k))
        .map(|(k, g)| (g.family.as_str(), *k))
        .collect();
    removed.sort();
    if !added.is_empty() {
        out.push_str(&format!(
            "\nadded:\n{}",
            added
                .iter()
                .map(|(f, id)| format!("  {id} [{f}]\n"))
                .collect::<String>()
        ));
    }
    if !removed.is_empty() {
        out.push_str(&format!(
            "\nremoved:\n{}",
            removed
                .iter()
                .map(|(f, id)| format!("  {id} [{f}]\n"))
                .collect::<String>()
        ));
    }
    let n = changed + added.len() + removed.len();
    let head = if n == 0 {
        "No recorded behaviour moved.\n".to_owned()
    } else {
        format!(
            "RPC recordings: {changed} changed, {} added, {} removed ({} goldens now)\n",
            added.len(),
            removed.len(),
            a.len()
        )
    };
    (head + &out, n)
}
