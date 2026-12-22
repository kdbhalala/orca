//! Local WSL cutovers are separate from the profile database. The host owns
//! project transfer and acknowledges each step only after its effects are durable.
use crate::{
    Error, Result,
    schema::{canonical_json, sha256_hex},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, PartialEq, Eq, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Prepared,
    SourceFenced,
    Quiesced,
    DestinationStaged,
    BlobsTransferred,
    DestinationCommitted,
    ClientRewritten,
    Retained,
}

impl Phase {
    pub fn next(self) -> Option<Self> {
        use Phase::*;
        Some(match self {
            Prepared => SourceFenced,
            SourceFenced => Quiesced,
            Quiesced => DestinationStaged,
            DestinationStaged => BlobsTransferred,
            BlobsTransferred => DestinationCommitted,
            DestinationCommitted => ClientRewritten,
            ClientRewritten => Retained,
            Retained => return None,
        })
    }

    pub fn can_remove(self) -> bool {
        matches!(self, Self::Prepared | Self::SourceFenced | Self::Retained)
    }
}

fn invalid(reason: &str) -> Error {
    Error::InvalidMutation(format!("WSL cutover: {reason}"))
}

/// An active chain head, loaded under the move service's exclusive journal lock.
pub struct Cutover {
    record: Value,
    phase: Phase,
}

impl Cutover {
    pub fn resume(record: Value) -> Result<Self> {
        let phase = serde_json::from_value(record["phase"].clone())?;
        let manifest = &record["manifest"];
        let source = &manifest["source"];
        let distro = source["distro"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("missing distro"))?;
        let mut unsigned = manifest
            .as_object()
            .ok_or_else(|| invalid("missing manifest"))?
            .clone();
        unsigned.remove("manifestSha256");
        let version = if record["mappedDrives"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            2
        } else {
            1
        };
        if record["version"] != version
            || source["kind"] != "local-wsl"
            || record["journalKey"] != format!("local-wsl:{}", distro.to_lowercase())
            || record["manifestSha256"] != sha256_hex(&canonical_json(&Value::Object(unsigned))?)
            || ["migrationId", "destinationEnvironmentId", "manifestSha256"]
                .iter()
                .any(|k| {
                    record[*k].as_str().is_none_or(str::is_empty) || record[*k] != manifest[*k]
                })
        {
            return Err(invalid("manifest binding mismatch"));
        }
        let stores = record["rewrittenStores"]
            .as_array()
            .ok_or_else(|| invalid("missing rewrite ledger"))?;
        let mut ids = HashSet::new();
        if stores
            .iter()
            .any(|v| v.as_str().is_none_or(|s| s.is_empty() || !ids.insert(s)))
        {
            return Err(invalid("invalid rewrite ledger"));
        }
        Ok(Self { record, phase })
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn record(&self) -> &Value {
        &self.record
    }

    /// The writer must compare the current journal with the first argument before replacing it.
    pub fn checkpoint(
        &mut self,
        next: Value,
        registry: Option<&[&str]>,
        write: impl FnOnce(&Value, &Value) -> Result<()>,
    ) -> Result<()> {
        let candidate = Self::resume(next)?;
        let prior = &self.record;
        let next = &candidate.record;
        if self.phase != candidate.phase && self.phase.next() != Some(candidate.phase) {
            return Err(invalid("phase skipped or regressed"));
        }
        if [
            "manifestSha256",
            "supersedesMigrationId",
            "mappedDrives",
            "automationsToReenable",
            "startedAt",
        ]
        .iter()
        .any(|key| prior.get(key) != next.get(key))
        {
            return Err(invalid("binding changed"));
        }
        if prior.get("terminalRestoreHints") != next.get("terminalRestoreHints")
            && !(prior.get("terminalRestoreHints").is_none()
                && self.phase == Phase::SourceFenced
                && candidate.phase == Phase::Quiesced)
        {
            return Err(invalid("restore hints changed"));
        }
        for key in [
            "rewrittenStores",
            "seededHostWorkspaceIds",
            "reenabledAutomationIds",
        ] {
            let before = ledger(prior, key)?;
            let after = ledger(next, key)?;
            if !before.iter().all(|v| after.contains(v))
                || (key == "rewrittenStores" && !after.starts_with(before))
                || (before != after
                    && !(self.phase == Phase::DestinationCommitted
                        && candidate.phase == self.phase))
            {
                return Err(invalid("rewrite ledger changed"));
            }
        }
        for key in ["repoIds", "folderWorkspaceIds"] {
            let before = ledger(&prior["released"], key)?;
            let after = ledger(&next["released"], key)?;
            if !before.iter().all(|v| after.contains(v))
                || (before != after && candidate.phase != Phase::Retained)
            {
                return Err(invalid("invalid release"));
            }
        }
        if self.phase == Phase::DestinationCommitted && candidate.phase == Phase::ClientRewritten {
            let completed = ledger(next, "rewrittenStores")?;
            if registry.is_none_or(|all| {
                all.is_empty() || all.iter().any(|id| !completed.iter().any(|v| v == id))
            }) {
                return Err(invalid("rewrite incomplete"));
            }
        }
        write(prior, next)?;
        *self = candidate;
        Ok(())
    }

    /// Resolve drive and MSYS spellings from the immutable preview mapping, never the current machine.
    pub fn mapped_share(&self, path: &str) -> Option<String> {
        let path = path.replace('\\', "/");
        let (letter, tail) = if let Some(rest) = path.strip_prefix('/') {
            rest.split_once('/')?
        } else {
            path.split_once(":/")?
        };
        if letter.len() != 1 || !letter.as_bytes()[0].is_ascii_alphabetic() {
            return None;
        }
        let drive = self.record["mappedDrives"]
            .as_array()?
            .iter()
            .find(|d| d["letter"] == letter.to_ascii_uppercase())?;
        let share = drive["share"].as_str()?.replace('/', "\\");
        let mut parts = share.strip_prefix(r"\\")?.split('\\');
        if !matches!(
            parts.next()?.to_ascii_lowercase().as_str(),
            "wsl$" | "wsl.localhost"
        ) || !parts
            .next()?
            .eq_ignore_ascii_case(self.record["manifest"]["source"]["distro"].as_str()?)
            || parts.any(|p| p == ".." || p == ".")
        {
            return None;
        }
        let mut result = vec![];
        for segment in tail.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    result.pop()?;
                }
                s if s.contains([':', '\0']) => return None,
                s => result.push(s),
            }
        }
        let base = share.trim_end_matches('\\');
        Some(if result.is_empty() {
            base.to_owned()
        } else {
            format!("{}\\{}", base, result.join("\\"))
        })
    }
}

fn ledger<'a>(record: &'a Value, key: &str) -> Result<&'a [Value]> {
    match record.get(key) {
        None => Ok(&[]),
        Some(Value::Array(v)) if v.iter().all(Value::is_string) => Ok(v),
        _ => Err(invalid("invalid ledger")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cannot_release_the_fence_before_rewrites_are_durable() {
        let hash = "ed9633e919a9e99c0900719098d0994cf3e9d100089a87cbf054a609f8035bd0";
        let record = json!({"version":2,"migrationId":"m","phase":"destination-committed",
            "journalKey":"local-wsl:ubuntu","destinationEnvironmentId":"dest",
            "manifestSha256":hash,"manifest":{"manifestSha256":hash,"migrationId":"m","destinationEnvironmentId":"dest","source":{"kind":"local-wsl","distro":"Ubuntu"}},
            "mappedDrives":[{"letter":"W","share":r"\\wsl$\Ubuntu\home"}],"rewrittenStores":[]});
        let mut cutover = Cutover::resume(record.clone()).unwrap();
        assert_eq!(
            cutover.mapped_share("/w/Repo/.git").as_deref(),
            Some(r"\\wsl$\Ubuntu\home\Repo\.git")
        );
        assert_eq!(cutover.mapped_share(r"W:\..\other"), None);
        let mut next = record.clone();
        next["phase"] = json!("client-rewritten");
        let registry = Some(["settings"].as_slice());
        assert!(cutover.checkpoint(next, registry, |_, _| Ok(())).is_err());
        let mut updated = record;
        updated["rewrittenStores"] = json!(["settings"]);
        assert!(
            cutover
                .checkpoint(updated.clone(), registry, |_, _| Err(Error::ReadOnly))
                .is_err()
        );
        assert_eq!(cutover.record()["rewrittenStores"], json!([]));
        cutover
            .checkpoint(updated.clone(), registry, |_, _| Ok(()))
            .unwrap();
        updated["phase"] = json!("client-rewritten");
        cutover
            .checkpoint(updated, registry, |_, _| Ok(()))
            .unwrap();
        assert_eq!(cutover.phase(), Phase::ClientRewritten);
    }
}
