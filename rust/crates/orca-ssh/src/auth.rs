//! Authentication resolution and credential callback traits matching `ssh-auth-resolution.ts`.

use std::path::{Path, PathBuf};

use crate::config::{SshResolvedConfig, resolve_ssh_config_home_path};
use crate::host_key::BoxFuture;
use crate::types::SshTarget;

pub const WINDOWS_OPENSSH_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

const DEFAULT_KEY_NAMES: &[&str] = &["id_ed25519", "id_rsa", "id_ecdsa", "id_dsa", "id_xmss"];

#[derive(Debug, Clone)]
pub struct KeyboardInteractivePrompt {
    pub prompt: String,
    pub echo: bool,
}

#[derive(Debug, Clone)]
pub struct KeyboardInteractiveRequest {
    pub host: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<KeyboardInteractivePrompt>,
}

/// Callback trait for passphrases, passwords, and RFC 4256 keyboard-interactive prompts.
pub trait CredentialPrompter: Send + Sync {
    fn prompt_passphrase(&self, _key_path: &Path) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { None })
    }

    fn prompt_password(&self, _host: &str, _username: &str) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { None })
    }

    fn prompt_keyboard_interactive(
        &self,
        _request: KeyboardInteractiveRequest,
    ) -> BoxFuture<'_, Option<Vec<String>>> {
        Box::pin(async { None })
    }
}

#[derive(Debug, Default)]
pub struct NoopCredentialPrompter;

impl CredentialPrompter for NoopCredentialPrompter {}

pub fn default_identity_file_paths() -> Vec<String> {
    DEFAULT_KEY_NAMES
        .iter()
        .map(|name| resolve_ssh_config_home_path(&format!("~/.ssh/{name}")))
        .collect()
}

pub fn expand_identity_agent_env(value: &str) -> Option<String> {
    if value == "SSH_AUTH_SOCK" {
        return std::env::var("SSH_AUTH_SOCK")
            .ok()
            .filter(|s| !s.is_empty());
    }
    let mut out = String::with_capacity(value.len());
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '{' {
            let Some(rel_end) = chars[i + 2..].iter().position(|&c| c == '}') else {
                out.push('$');
                i += 1;
                continue;
            };
            let name: String = chars[i + 2..i + 2 + rel_end].iter().collect();
            let val = std::env::var(&name).ok()?;
            out.push_str(&val);
            i += 2 + rel_end + 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
            j += 1;
        }
        if j == i + 1 {
            out.push('$');
            i += 1;
            continue;
        }
        let name: String = chars[i + 1..j].iter().collect();
        let val = std::env::var(&name).ok()?;
        out.push_str(&val);
        i = j;
    }
    Some(out)
}

pub fn default_agent_socket() -> Option<String> {
    if let Ok(sock) = std::env::var("SSH_AUTH_SOCK")
        && !sock.is_empty()
    {
        return Some(sock);
    }
    #[cfg(windows)]
    {
        return Some(WINDOWS_OPENSSH_AGENT_PIPE.to_string());
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn resolve_agent_socket(
    target: &SshTarget,
    resolved: Option<&SshResolvedConfig>,
    override_socket: Option<&str>,
) -> Option<String> {
    if let Some(s) = override_socket {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        return Some(trimmed.to_string());
    }
    let configured = if target.is_openssh_config_backed() {
        resolved
            .and_then(|r| r.identity_agent.as_deref())
            .or(target.identity_agent.as_deref())
    } else {
        target
            .identity_agent
            .as_deref()
            .or_else(|| resolved.and_then(|r| r.identity_agent.as_deref()))
    };
    if let Some(raw) = configured {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        return expand_identity_agent_env(&resolve_ssh_config_home_path(trimmed));
    }
    default_agent_socket()
}

pub fn is_identities_only_in_effect(
    target: &SshTarget,
    resolved: Option<&SshResolvedConfig>,
) -> bool {
    if target.is_openssh_config_backed() {
        resolved
            .map(|r| r.identities_only)
            .or(target.identities_only)
            .unwrap_or(false)
    } else {
        target.identities_only == Some(true) || resolved.is_some_and(|r| r.identities_only)
    }
}

pub fn resolve_identity_file_paths(
    target: &SshTarget,
    resolved: Option<&SshResolvedConfig>,
) -> Vec<PathBuf> {
    let raw: Vec<String> = if target.is_openssh_config_backed()
        && let Some(r) = resolved
    {
        r.identity_file.clone()
    } else if let Some(path) = &target.identity_file {
        vec![path.clone()]
    } else if let Some(r) = resolved {
        r.identity_file.clone()
    } else if target.identity_file_none {
        Vec::new()
    } else {
        default_identity_file_paths()
    };

    raw.into_iter()
        .map(|p| PathBuf::from(resolve_ssh_config_home_path(&p)))
        .collect()
}

/// Reads public key blobs matching the configured IdentityFile list so `IdentitiesOnly` can filter agent keys.
pub fn load_allowed_public_keys(identity_paths: &[PathBuf]) -> Vec<russh::keys::PublicKey> {
    let mut keys = Vec::new();
    for path in identity_paths {
        let pub_path = PathBuf::from(format!("{}.pub", path.display()));
        if let Ok(key) = russh::keys::load_public_key(&pub_path) {
            keys.push(key);
            continue;
        }
        if let Ok(secret) = russh::keys::load_secret_key(path, None) {
            keys.push(secret.public_key().clone());
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_agent_none_disables_agent() {
        let mut target = SshTarget::new("host", 22, "alice");
        target.identity_agent = Some("none".to_string());
        assert_eq!(resolve_agent_socket(&target, None, None), None);
    }

    #[test]
    fn identity_agent_override_takes_precedence() {
        let target = SshTarget::new("host", 22, "alice");
        assert_eq!(
            resolve_agent_socket(&target, None, Some("/tmp/test-agent.sock")).as_deref(),
            Some("/tmp/test-agent.sock")
        );
        assert_eq!(resolve_agent_socket(&target, None, Some("none")), None);
    }
}
