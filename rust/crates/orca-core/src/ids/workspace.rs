//! Project, worktree, workspace, and host-scoped identity types matching `src/shared/worktree/` and `src/shared/workspace/`.

use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::IdParseError;
use super::host::HostId;
use super::percent::{decode_uri_component, encode_uri_component};

pub const WORKTREE_ID_SEPARATOR: &str = "::";
pub const FOLDER_WORKSPACE_INSTANCE_SEPARATOR: &str = "::workspace:";
pub const OWNER_VIEW_ACCOUNT: &str = "~owner";

const HOST_SEPARATOR: char = '|';
const PERSON_PREFIX: &str = "person:";
const SHARED_FOLDER_PREFIX: &str = "shared~";
const SHARED_BOT_ENVIRONMENT_PREFIX: &str = "shared-bot-";

/// Durable project identifier.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ProjectId(String);

impl ProjectId {
    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if value.is_empty() {
            return Err(IdParseError::InvalidProjectId(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ProjectId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for ProjectId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Discriminates Git worktree workspaces from plain folder workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceKind {
    Worktree,
    Folder,
}

impl WorkspaceKind {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Worktree => "worktree:",
            Self::Folder => "folder:",
        }
    }
}

/// Parsed `<repoId>::<worktreePath>` pair.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedWorktreeId {
    pub repo_id: String,
    pub worktree_path: String,
}

/// Raw worktree ID (`<repoId>::<path>` or folder instance `<repoId>::<path>::workspace:<uuid>`).
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct WorktreeId(String);

impl WorktreeId {
    pub fn compose(repo_id: &str, worktree_path: &str) -> Self {
        Self(format!("{repo_id}{WORKTREE_ID_SEPARATOR}{worktree_path}"))
    }

    /// Computes a repo's main checkout ID matching TS `getRepoMainWorktreeId`.
    /// Git drive checkouts fold backslashes to `/` (`C:/...`); folder repos and upgraded folders keep saved spelling.
    pub fn main_for_repo(
        repo_id: &str,
        repo_path: &str,
        is_folder: bool,
        folder_upgrade_git_root_path: Option<&str>,
    ) -> Self {
        let composed = Self::compose(repo_id, repo_path);
        if is_folder || folder_upgrade_git_root_path.is_some() {
            composed
        } else {
            Self(windows_drive_separator_key(composed.as_str()))
        }
    }

    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if Self::split_raw(value).is_none() {
            return Err(IdParseError::InvalidWorktreeId(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn from_raw(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn split_raw(worktree_id: &str) -> Option<ParsedWorktreeId> {
        let sep = worktree_id.find(WORKTREE_ID_SEPARATOR)?;
        Some(ParsedWorktreeId {
            repo_id: worktree_id[..sep].to_owned(),
            worktree_path: worktree_id[sep + WORKTREE_ID_SEPARATOR.len()..].to_owned(),
        })
    }

    pub fn split(&self) -> Option<ParsedWorktreeId> {
        Self::split_raw(&self.0)
    }

    /// Splits a worktree ID for filesystem callers, stripping any trailing `::workspace:<uuid>` suffix.
    pub fn split_for_filesystem(&self) -> Option<ParsedWorktreeId> {
        let mut parsed = self.split()?;
        let (path, _suffix) = split_folder_workspace_suffix(&parsed.worktree_path);
        parsed.worktree_path = path.to_owned();
        Some(parsed)
    }

    pub fn repo_id(&self) -> &str {
        match self.0.find(WORKTREE_ID_SEPARATOR) {
            Some(sep) => &self.0[..sep],
            None => &self.0,
        }
    }

    pub fn is_folder_workspace_instance(&self) -> bool {
        has_folder_workspace_suffix(&self.0)
    }

    pub fn path_basename(&self) -> Option<String> {
        let parsed = self.split_for_filesystem()?;
        let trimmed = parsed.worktree_path.trim().trim_end_matches(['\\', '/']);
        if trimmed.is_empty() {
            return None;
        }
        let base = trimmed
            .rsplit(['\\', '/'])
            .find(|segment| !segment.is_empty())?
            .trim();
        if base.is_empty() {
            None
        } else {
            Some(base.to_owned())
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorktreeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for WorktreeId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for WorktreeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Normalizes backslashes to `/` for Windows drive checkout IDs (`repo::C:\...` -> `repo::C:/...`).
pub fn windows_drive_separator_key(worktree_id: &str) -> String {
    let Some(sep) = worktree_id.find(WORKTREE_ID_SEPARATOR) else {
        return worktree_id.to_owned();
    };
    let path_at = sep + WORKTREE_ID_SEPARATOR.len();
    let path = &worktree_id[path_at..];
    if path_at > WORKTREE_ID_SEPARATOR.len() && is_windows_drive_path(path) {
        format!("{}{}", &worktree_id[..path_at], path.replace('\\', "/"))
    } else {
        worktree_id.to_owned()
    }
}

fn is_windows_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn is_uuid_36_lower_or_hyphen(s: &str) -> bool {
    s.len() == 36
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

fn split_folder_workspace_suffix(worktree_path: &str) -> (&str, &str) {
    if let Some(suffix_at) = worktree_path.rfind(FOLDER_WORKSPACE_INSTANCE_SEPARATOR) {
        let instance_id = &worktree_path[suffix_at + FOLDER_WORKSPACE_INSTANCE_SEPARATOR.len()..];
        if suffix_at > 0 && is_uuid_36_lower_or_hyphen(instance_id) {
            return (&worktree_path[..suffix_at], &worktree_path[suffix_at..]);
        }
    }
    (worktree_path, "")
}

fn has_folder_workspace_suffix(worktree_id: &str) -> bool {
    let Some(suffix_at) = worktree_id.rfind(FOLDER_WORKSPACE_INSTANCE_SEPARATOR) else {
        return false;
    };
    let instance_id = &worktree_id[suffix_at + FOLDER_WORKSPACE_INSTANCE_SEPARATOR.len()..];
    is_uuid_36_lower_or_hyphen(instance_id)
}

/// Host-qualified worktree key: `<hostId>|<worktreeId>` or `|<worktreeId>` when host is absent.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct HostScopedWorktreeKey(String);

impl HostScopedWorktreeKey {
    pub fn compose(host_id: Option<&HostId>, worktree_id: &WorktreeId) -> Self {
        Self::compose_str(host_id.map(HostId::as_str), worktree_id.as_str())
    }

    pub fn compose_str(host_id: Option<&str>, worktree_id: &str) -> Self {
        Self(format!(
            "{}{HOST_SEPARATOR}{worktree_id}",
            host_id.unwrap_or("")
        ))
    }

    pub fn is_valid(identity: &str) -> bool {
        let Some(sep) = identity.find(HOST_SEPARATOR) else {
            return false;
        };
        sep == 0 || HostId::parse_raw(&identity[..sep]).is_ok()
    }

    pub fn parse(identity: &str) -> Result<Self, IdParseError> {
        if !Self::is_valid(identity) {
            return Err(IdParseError::InvalidHostScopedWorktreeKey(
                identity.to_owned(),
            ));
        }
        let host = Self::host_id_from(identity);
        let worktree = Self::worktree_id_from(identity);
        Ok(Self::compose_str(
            host.as_ref().map(HostId::as_str),
            worktree,
        ))
    }

    pub fn host_id_from(identity: &str) -> Option<HostId> {
        let sep = identity.find(HOST_SEPARATOR)?;
        if sep == 0 {
            return None;
        }
        HostId::parse(&identity[..sep]).ok()
    }

    pub fn worktree_id_from(identity: &str) -> &str {
        match identity.find(HOST_SEPARATOR) {
            Some(sep) => &identity[sep + 1..],
            None => identity,
        }
    }

    pub fn host_id(&self) -> Option<HostId> {
        Self::host_id_from(&self.0)
    }

    pub fn worktree_id(&self) -> &str {
        Self::worktree_id_from(&self.0)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostScopedWorktreeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for HostScopedWorktreeKey {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Scoped workspace key matching `src/shared/workspace/identity/workspace-scope.ts`:
/// `"worktree:<worktreeId>"` or `"folder:<folderWorkspaceId>"`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct WorkspaceId(String);

impl WorkspaceId {
    pub fn worktree(worktree_id: &WorktreeId) -> Self {
        Self(format!("worktree:{}", worktree_id.as_str()))
    }

    pub fn worktree_str(worktree_id: &str) -> Self {
        Self(format!("worktree:{worktree_id}"))
    }

    pub fn folder(folder_workspace_id: &str) -> Self {
        Self(format!("folder:{folder_workspace_id}"))
    }

    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if let Some(id) = value.strip_prefix("worktree:")
            && !id.is_empty()
        {
            return Ok(Self(value.to_owned()));
        }
        if let Some(id) = value.strip_prefix("folder:")
            && !id.is_empty()
        {
            return Ok(Self(value.to_owned()));
        }
        Err(IdParseError::InvalidWorkspaceId(value.to_owned()))
    }

    pub fn kind(&self) -> WorkspaceKind {
        if self.0.starts_with("folder:") {
            WorkspaceKind::Folder
        } else {
            WorkspaceKind::Worktree
        }
    }

    /// Inner identifier after `"worktree:"` or `"folder:"`.
    pub fn inner_id(&self) -> &str {
        if let Some(id) = self.0.strip_prefix("folder:") {
            id
        } else if let Some(id) = self.0.strip_prefix("worktree:") {
            id
        } else {
            &self.0
        }
    }

    /// Returns folder workspace ID for `folder:<id>` or `id:folder:<id>` selectors.
    pub fn folder_id_of_selector(selector: &str) -> Option<&str> {
        let stripped = selector.strip_prefix("id:").unwrap_or(selector);
        let id = stripped.strip_prefix("folder:")?;
        if id.is_empty() { None } else { Some(id) }
    }

    /// Strips `worktree:` prefix or `<hostId>|` scope; leaves bare IDs and `folder:` keys intact.
    pub fn normalize_session_key_to_workspace_id(value: &str) -> &str {
        if HostScopedWorktreeKey::is_valid(value) {
            return HostScopedWorktreeKey::worktree_id_from(value);
        }
        if let Some(rest) = value.strip_prefix("worktree:")
            && !rest.is_empty()
        {
            return rest;
        }
        value
    }

    /// Converts a sidebar row ID into a workspace key (a `folder:`/`worktree:` row stays as-is).
    pub fn from_row_id(id: &str) -> Self {
        Self::parse(id).unwrap_or_else(|_| Self::worktree_str(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for WorkspaceId {
    type Err = IdParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl AsRef<str> for WorkspaceId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Parsed teammate workspace reference (`person:<folderId>:<botId>:<accountId>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PersonWorkspaceRef {
    pub folder_workspace_id: String,
    pub bot_id: String,
    pub account_id: String,
}

/// Host-internal person workspace key matching `src/shared/workspace/identity/person-workspace-key.ts`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PersonWorkspaceKey(String);

impl PersonWorkspaceKey {
    pub fn compose(ref_parts: &PersonWorkspaceRef) -> Self {
        Self(format!(
            "{PERSON_PREFIX}{}:{}:{}",
            encode_uri_component(&ref_parts.folder_workspace_id),
            encode_uri_component(&ref_parts.bot_id),
            encode_uri_component(&ref_parts.account_id),
        ))
    }

    pub fn parse_ref(value: &str) -> Option<PersonWorkspaceRef> {
        let rest = value.strip_prefix(PERSON_PREFIX)?;
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 3 || !parts.iter().all(|part| is_encoded_person_part(part)) {
            return None;
        }
        Some(PersonWorkspaceRef {
            folder_workspace_id: decode_uri_component(parts[0])?,
            bot_id: decode_uri_component(parts[1])?,
            account_id: decode_uri_component(parts[2])?,
        })
    }

    pub fn parse(value: &str) -> Result<Self, IdParseError> {
        if Self::parse_ref(value).is_none() {
            return Err(IdParseError::InvalidPersonWorkspaceKey(value.to_owned()));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn home_workspace_id(&self) -> Option<WorkspaceId> {
        Self::parse_ref(&self.0).map(|r| WorkspaceId::folder(&r.folder_workspace_id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PersonWorkspaceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn is_encoded_person_part(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    let bytes = part.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return false;
            }
            i += 3;
        } else if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' | b'-'
            )
        {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// Parsed `shared~<shareId>~<rawFolderId>` identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedSharedFolderWorkspaceId {
    pub share_id: String,
    pub raw_folder_id: String,
}

impl ParsedSharedFolderWorkspaceId {
    pub fn parse(id: &str) -> Option<Self> {
        let rest = id.strip_prefix(SHARED_FOLDER_PREFIX)?;
        let sep = rest.find('~')?;
        if sep == 0 {
            return None;
        }
        let share_id = &rest[..sep];
        let raw_folder_id = &rest[sep + 1..];
        if raw_folder_id.is_empty() || !is_share_id(share_id) {
            return None;
        }
        Some(Self {
            share_id: share_id.to_owned(),
            raw_folder_id: raw_folder_id.to_owned(),
        })
    }

    pub fn compose(share_id: &str, raw_folder_id: &str) -> String {
        if let Some(parsed) = Self::parse(raw_folder_id) {
            if parsed.share_id == share_id {
                return raw_folder_id.to_owned();
            }
            return format!("{SHARED_FOLDER_PREFIX}{share_id}~{}", parsed.raw_folder_id);
        }
        format!("{SHARED_FOLDER_PREFIX}{share_id}~{raw_folder_id}")
    }

    pub fn share_id_of_environment(environment_id: &str) -> Option<&str> {
        let share_id = environment_id.strip_prefix(SHARED_BOT_ENVIRONMENT_PREFIX)?;
        is_share_id(share_id).then_some(share_id)
    }
}

fn is_share_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
