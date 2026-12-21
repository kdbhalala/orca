//! Tab, pane, PTY, and minted session IDs matching `src/shared/terminal/`, `src/shared/workspace-layout/`, and `src/shared/remote-runtime/`.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::IdParseError;
use super::host::{HostId, ParsedHostId};
use super::percent::{decode_uri_component, encode_uri_component};
use super::workspace::{
    PersonWorkspaceKey, WORKTREE_ID_SEPARATOR, WorkspaceId, windows_drive_separator_key,
};

pub const WEB_TERMINAL_SURFACE_TAB_PREFIX: &str = "web-terminal-";
pub const HOST_TERMINAL_SURFACE_SEPARATOR: &str = "::";
pub const PTY_SESSION_ID_SEPARATOR: &str = "@@";

const SSH_PTY_ID_PREFIX: &str = "ssh:";
const REMOTE_PTY_ID_PREFIX: &str = "remote:";
const LOCAL_PTY_PREFIX: &str = "local|";
const SERVE_PTY_SESSION_TAG: &str = "serve-";

/// Terminal tab identifier (non-empty and contains no `:`).
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TabId(String);

impl TabId {
    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if value.is_empty() || value.contains(':') {
            return Err(IdParseError::InvalidTabId(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn is_valid_host_tab_id(value: &str) -> bool {
        !value.is_empty() && !value.contains(':') && !Self::is_web_terminal_surface(value)
    }

    pub fn is_web_terminal_surface(value: &str) -> bool {
        value.starts_with(WEB_TERMINAL_SURFACE_TAB_PREFIX)
    }

    pub fn to_web_terminal_surface(host_surface_id: &str) -> Self {
        Self(format!(
            "{WEB_TERMINAL_SURFACE_TAB_PREFIX}{}",
            encode_uri_component(host_surface_id)
        ))
    }

    pub fn to_host_session_tab_id(tab_id: &str) -> String {
        match tab_id.strip_prefix(WEB_TERMINAL_SURFACE_TAB_PREFIX) {
            Some(encoded) => decode_uri_component(encoded).unwrap_or_else(|| tab_id.to_owned()),
            None => tab_id.to_owned(),
        }
    }

    pub fn is_valid_mirrored_host_tab_id(value: &str) -> bool {
        Self::is_web_terminal_surface(value)
            && Self::is_valid_host_tab_id(&Self::to_host_session_tab_id(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for TabId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for TabId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Durable layout-leaf UUID (lowercase v1–v5 matching `stable-pane-id.ts`).
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PaneId(String);

impl PaneId {
    pub fn is_valid(value: &str) -> bool {
        let b = value.as_bytes();
        if b.len() != 36 {
            return false;
        }
        for (idx, &ch) in b.iter().enumerate() {
            match idx {
                8 | 13 | 18 | 23 => {
                    if ch != b'-' {
                        return false;
                    }
                }
                14 => {
                    if !matches!(ch, b'1'..=b'5') {
                        return false;
                    }
                }
                19 => {
                    if !matches!(ch, b'8' | b'9' | b'a' | b'b') {
                        return false;
                    }
                }
                _ => {
                    if !matches!(ch, b'0'..=b'9' | b'a'..=b'f') {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if !Self::is_valid(value) {
            return Err(IdParseError::InvalidPaneId(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PaneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PaneId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for PaneId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Composite pane key `<tabId>:<paneId>` matching `stable-pane-id.ts`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PaneKey(String);

impl PaneKey {
    pub fn make(tab_id: &TabId, pane_id: &PaneId) -> Self {
        Self(format!("{}:{}", tab_id.as_str(), pane_id.as_str()))
    }

    pub fn parse_parts(pane_key: &str) -> Option<(TabId, PaneId)> {
        let first = pane_key.find(':')?;
        if first == 0 || first != pane_key.rfind(':')? || first == pane_key.len() - 1 {
            return None;
        }
        let tab_id = TabId::parse(&pane_key[..first]).ok()?;
        let pane_id = PaneId::parse(&pane_key[first + 1..]).ok()?;
        Some((tab_id, pane_id))
    }

    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        let Some((tab, pane)) = Self::parse_parts(value) else {
            return Err(IdParseError::InvalidPaneKey(value.to_owned()));
        };
        Ok(Self::make(&tab, &pane))
    }

    /// Maps a mirrored `web-terminal-<encoded>::<leaf>` pane key back to the host's parent tab pane key.
    pub fn to_host_session_pane_key(pane_key: &str) -> String {
        let Some((tab, pane)) = Self::parse_parts(pane_key) else {
            return pane_key.to_owned();
        };
        let decoded = TabId::to_host_session_tab_id(tab.as_str());
        let host_tab = decoded
            .split(HOST_TERMINAL_SURFACE_SEPARATOR)
            .next()
            .unwrap_or("");
        if let Ok(valid_tab) = TabId::parse(host_tab) {
            Self::make(&valid_tab, &pane).0
        } else {
            pane_key.to_owned()
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PaneKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PaneKey {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Parsed SSH PTY identifier (`ssh:<encodedConnectionId>@@<relayPtyId>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedSshPtyId {
    pub connection_id: String,
    pub relay_pty_id: String,
}

/// Parsed mirrored runtime PTY identifier (`remote:<encodedEnv>@@<encodedHandle>` or `remote:<handle>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedRemotePtyId {
    pub environment_id: Option<String>,
    pub handle: String,
}

/// Application-level PTY identifier across local, SSH (`ssh:`), and paired runtime (`remote:`) hosts.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PtyId(String);

impl PtyId {
    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if value.is_empty() {
            return Err(IdParseError::InvalidPtyId(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn from_raw(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn parse_app_ssh(pty_id: &str) -> Option<ParsedSshPtyId> {
        let rest = pty_id.strip_prefix(SSH_PTY_ID_PREFIX)?;
        let sep = rest.find(PTY_SESSION_ID_SEPARATOR)?;
        let encoded_conn = &rest[..sep];
        let relay_pty_id = &rest[sep + PTY_SESSION_ID_SEPARATOR.len()..];
        if encoded_conn.is_empty() || relay_pty_id.is_empty() {
            return None;
        }
        Some(ParsedSshPtyId {
            connection_id: decode_uri_component(encoded_conn)?,
            relay_pty_id: relay_pty_id.to_owned(),
        })
    }

    pub fn to_app_ssh(connection_id: &str, relay_pty_id: &str) -> Result<Self, IdParseError> {
        let normalized_conn = normalize_ssh_connection_id(connection_id);
        if let Some(parsed) = Self::parse_app_ssh(relay_pty_id) {
            if parsed.connection_id != normalized_conn {
                return Err(IdParseError::SshPtyConnectionMismatch {
                    pty_id: relay_pty_id.to_owned(),
                    owner: parsed.connection_id,
                    expected: normalized_conn.to_owned(),
                });
            }
            return Ok(Self(relay_pty_id.to_owned()));
        }
        Ok(Self(format!(
            "{SSH_PTY_ID_PREFIX}{}{PTY_SESSION_ID_SEPARATOR}{relay_pty_id}",
            encode_uri_component(&normalized_conn)
        )))
    }

    pub fn to_relay_ssh(connection_id: &str, pty_id: &str) -> Result<String, IdParseError> {
        let Some(parsed) = Self::parse_app_ssh(pty_id) else {
            return Ok(pty_id.to_owned());
        };
        let normalized_conn = normalize_ssh_connection_id(connection_id);
        if parsed.connection_id != normalized_conn {
            return Err(IdParseError::SshPtyConnectionMismatch {
                pty_id: pty_id.to_owned(),
                owner: parsed.connection_id,
                expected: normalized_conn,
            });
        }
        Ok(parsed.relay_pty_id)
    }

    pub fn to_remote_runtime(handle: &str, environment_id: Option<&str>) -> Self {
        let owner = environment_id.map(str::trim).filter(|s| !s.is_empty());
        match owner {
            None => Self(format!("{REMOTE_PTY_ID_PREFIX}{handle}")),
            Some(env_id) => Self(format!(
                "{REMOTE_PTY_ID_PREFIX}{}{PTY_SESSION_ID_SEPARATOR}{}",
                encode_uri_component(env_id),
                encode_uri_component(handle)
            )),
        }
    }

    pub fn parse_remote_runtime(pty_id: &str) -> Option<ParsedRemotePtyId> {
        let rest = pty_id.strip_prefix(REMOTE_PTY_ID_PREFIX)?;
        let Some(sep) = rest.find(PTY_SESSION_ID_SEPARATOR) else {
            return Some(ParsedRemotePtyId {
                environment_id: None,
                handle: rest.to_owned(),
            });
        };
        Some(ParsedRemotePtyId {
            environment_id: Some(decode_uri_component(&rest[..sep])?),
            handle: decode_uri_component(&rest[sep + PTY_SESSION_ID_SEPARATOR.len()..])?,
        })
    }

    pub fn is_remote_runtime(&self) -> bool {
        self.0.starts_with(REMOTE_PTY_ID_PREFIX)
    }

    pub fn is_remote_execution_host(&self) -> bool {
        self.is_remote_runtime() || Self::parse_app_ssh(&self.0).is_some()
    }

    pub fn decode_saved_local(raw: &str) -> &str {
        match raw.strip_prefix(LOCAL_PTY_PREFIX) {
            Some(rest) if !rest.is_empty() => rest,
            _ => raw,
        }
    }

    pub fn is_local_counter(&self) -> bool {
        !self.0.is_empty() && self.0.bytes().all(|b| b.is_ascii_digit())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PtyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PtyId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for PtyId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn normalize_ssh_connection_id(connection_id: &str) -> String {
    match HostId::parse_raw(connection_id) {
        Ok(ParsedHostId::Ssh { target_id, .. }) => target_id,
        _ => connection_id.to_owned(),
    }
}

/// Minted PTY session ID (`<worktreeId>@@<tag>` or `<worktreeId>@@serve-<uuid>`).
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if value.is_empty() {
            return Err(IdParseError::InvalidSessionId(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn mint_serve(worktree_id: &str, uuid: &str) -> Self {
        Self(format!(
            "{worktree_id}{PTY_SESSION_ID_SEPARATOR}{SERVE_PTY_SESSION_TAG}{uuid}"
        ))
    }

    pub fn is_serve_minted(&self) -> bool {
        let tag = match self.0.rfind(PTY_SESSION_ID_SEPARATOR) {
            Some(sep) => &self.0[sep + PTY_SESSION_ID_SEPARATOR.len()..],
            None => &self.0,
        };
        tag.starts_with(SERVE_PTY_SESSION_TAG)
    }

    /// Parses the owning workspace ID from a minted session ID, matching `parsePtySessionId`.
    pub fn worktree_id(&self) -> Option<String> {
        let ssh_inner = PtyId::parse_app_ssh(&self.0);
        let session_id = match ssh_inner.as_ref() {
            Some(parsed) => parsed.relay_pty_id.as_str(),
            None => self.0.as_str(),
        };
        let idx = session_id.rfind(PTY_SESSION_ID_SEPARATOR)?;
        if idx == 0 {
            return None;
        }
        let candidate = &session_id[..idx];
        if WorkspaceId::parse(candidate)
            .ok()
            .is_some_and(|w| w.kind() == super::workspace::WorkspaceKind::Folder)
            || PersonWorkspaceKey::parse_ref(candidate).is_some()
        {
            return Some(candidate.to_owned());
        }
        let sep_idx = candidate.find(WORKTREE_ID_SEPARATOR)?;
        if sep_idx == 0 || sep_idx + WORKTREE_ID_SEPARATOR.len() >= candidate.len() {
            return None;
        }
        Some(candidate.to_owned())
    }

    /// False only when minted for a different worktree; unminted IDs return true.
    pub fn is_owned_by_worktree(&self, worktree_id: &str) -> bool {
        let Some(sep_idx) = self.0.rfind(PTY_SESSION_ID_SEPARATOR) else {
            return true;
        };
        let owner = &self.0[..sep_idx];
        owner == worktree_id
            || windows_drive_separator_key(owner) == windows_drive_separator_key(worktree_id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SessionId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
