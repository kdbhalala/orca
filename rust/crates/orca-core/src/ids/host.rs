//! Execution host IDs matching `src/shared/execution-host/execution-host.ts`.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::IdParseError;
use super::percent::{decode_uri_component, encode_uri_component};

pub const LOCAL_EXECUTION_HOST_ID: &str = "local";
pub const ALL_EXECUTION_HOSTS_SCOPE: &str = "all";
pub const UNRESOLVED_OWNER_HOST_ID: &str = "runtime:unresolved-owner";
pub const RUNTIME_OWNED_SSH_TARGET_ID_PREFIX: &str = "runtime-ssh-";
pub const MACHINE_SSH_TARGET_ID_PREFIX: &str = "machine-";

/// Execution host transport kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HostIdKind {
    Local,
    Ssh,
    Runtime,
}

/// Parsed representation of a [`HostId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ParsedHostId {
    Local { id: String },
    Ssh { id: String, target_id: String },
    Runtime { id: String, environment_id: String },
}

impl ParsedHostId {
    pub fn kind(&self) -> HostIdKind {
        match self {
            Self::Local { .. } => HostIdKind::Local,
            Self::Ssh { .. } => HostIdKind::Ssh,
            Self::Runtime { .. } => HostIdKind::Runtime,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Local { id } | Self::Ssh { id, .. } | Self::Runtime { id, .. } => id,
        }
    }
}

/// Host identifier: `"local"`, `"ssh:<encodeURIComponent(targetId)>"`, or
/// `"runtime:<encodeURIComponent(environmentId)>"`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct HostId(String);

impl HostId {
    pub fn local() -> Self {
        Self(LOCAL_EXECUTION_HOST_ID.to_owned())
    }

    pub fn unresolved_owner() -> Self {
        Self(UNRESOLVED_OWNER_HOST_ID.to_owned())
    }

    pub fn to_ssh(target_id: &str) -> Self {
        Self(format!("ssh:{}", encode_uri_component(target_id)))
    }

    pub fn to_runtime(environment_id: &str) -> Self {
        Self(format!("runtime:{}", encode_uri_component(environment_id)))
    }

    /// Legacy `connectionId` spelling: absent/empty means local, present means `ssh:<target>`.
    pub fn from_connection_id(connection_id: Option<&str>) -> Self {
        match connection_id.filter(|s| !s.is_empty()) {
            Some(target) => Self::to_ssh(target),
            None => Self::local(),
        }
    }

    /// Parses an execution host ID preserving its original encoded form (matching TS `parseExecutionHostId`).
    pub fn parse_raw(value: &str) -> Result<ParsedHostId, IdParseError> {
        if value == LOCAL_EXECUTION_HOST_ID {
            return Ok(ParsedHostId::Local {
                id: LOCAL_EXECUTION_HOST_ID.to_owned(),
            });
        }
        let Some(normalized) = normalize_host_part(Some(value)) else {
            return Err(IdParseError::InvalidHostId(value.to_owned()));
        };
        if normalized == LOCAL_EXECUTION_HOST_ID {
            return Ok(ParsedHostId::Local {
                id: LOCAL_EXECUTION_HOST_ID.to_owned(),
            });
        }
        parse_prefixed_host(normalized).ok_or_else(|| IdParseError::InvalidHostId(value.to_owned()))
    }

    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        Self::parse_raw(value).map(|parsed| Self(parsed.id().to_owned()))
    }

    /// Re-encodes decoded target so equivalent spellings (e.g. `runtime:wsl:x` and `runtime:wsl%3Ax`) match.
    pub fn canonical(value: &str) -> Result<Self, IdParseError> {
        if value == LOCAL_EXECUTION_HOST_ID {
            return Ok(Self::local());
        }
        match Self::parse_raw(value)? {
            ParsedHostId::Local { .. } => Ok(Self::local()),
            ParsedHostId::Ssh { target_id, .. } => Ok(Self::to_ssh(&target_id)),
            ParsedHostId::Runtime { environment_id, .. } => Ok(Self::to_runtime(&environment_id)),
        }
    }

    /// Like [`Self::parse`], but rejects the non-routable `runtime:unresolved-owner` sentinel.
    pub fn parse_routable(value: &str) -> Result<ParsedHostId, IdParseError> {
        let parsed = Self::parse_raw(value)?;
        if parsed.id() == UNRESOLVED_OWNER_HOST_ID {
            return Err(IdParseError::UnresolvedOwnerHost);
        }
        Ok(parsed)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn parsed(&self) -> Option<ParsedHostId> {
        Self::parse_raw(&self.0).ok()
    }

    pub fn is_local(&self) -> bool {
        matches!(self.parsed(), Some(ParsedHostId::Local { .. }))
    }

    pub fn is_remote(&self) -> bool {
        !matches!(self.parsed(), None | Some(ParsedHostId::Local { .. }))
    }

    pub fn is_unresolved_owner(&self) -> bool {
        self.parsed()
            .is_some_and(|p| p.id() == UNRESOLVED_OWNER_HOST_ID)
    }

    pub fn ssh_target_id(&self) -> Option<String> {
        match self.parsed() {
            Some(ParsedHostId::Ssh { target_id, .. }) => Some(target_id),
            _ => None,
        }
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for HostId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for HostId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Trims a stored host id part; blank is absent.
pub fn normalize_host_part(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

/// True when work runs natively on this machine with no WSL distro.
pub fn is_native_local_location(execution_host_id: &str, wsl_distro: Option<&str>) -> bool {
    execution_host_id == LOCAL_EXECUTION_HOST_ID && wsl_distro.is_none()
}

pub fn is_runtime_owned_ssh_target_id(target_id: Option<&str>) -> bool {
    target_id.is_some_and(|id| id.starts_with(RUNTIME_OWNED_SSH_TARGET_ID_PREFIX))
}

pub fn is_owned_ssh_target_id(target_id: Option<&str>) -> bool {
    is_runtime_owned_ssh_target_id(target_id)
        || target_id.is_some_and(|id| id.starts_with(MACHINE_SSH_TARGET_ID_PREFIX))
}

fn parse_prefixed_host(normalized: &str) -> Option<ParsedHostId> {
    let (is_ssh, encoded) = if let Some(rest) = normalized.strip_prefix("ssh:") {
        (true, rest)
    } else {
        let rest = normalized.strip_prefix("runtime:")?;
        (false, rest)
    };
    // An unencoded `|` would rebind HostScopedWorktreeKey's first-delimiter split.
    if encoded.is_empty() || encoded.contains('|') {
        return None;
    }
    let decoded = decode_uri_component(encoded)?;
    if decoded.is_empty() {
        return None;
    }
    if is_ssh {
        Some(ParsedHostId::Ssh {
            id: format!("ssh:{encoded}"),
            target_id: decoded,
        })
    } else {
        Some(ParsedHostId::Runtime {
            id: format!("runtime:{encoded}"),
            environment_id: decoded,
        })
    }
}
