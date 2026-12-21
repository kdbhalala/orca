use std::path::PathBuf;

use serde::{Deserialize, Serialize};

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SshTargetSource {
    #[default]
    Manual,
    SshConfig,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SshTargetOwner {
    #[default]
    User,
    EphemeralRuntime,
}

// TODO(T02): move to orca-core
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SshTarget {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub config_host: Option<String>,
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub identity_file_none: bool,
    #[serde(default)]
    pub identity_agent: Option<String>,
    #[serde(default)]
    pub identities_only: Option<bool>,
    #[serde(default)]
    pub gssapi_authentication: Option<bool>,
    #[serde(default)]
    pub proxy_command: Option<String>,
    #[serde(default)]
    pub jump_host: Option<String>,
    #[serde(default)]
    pub source: SshTargetSource,
    #[serde(default)]
    pub owner: SshTargetOwner,
}

fn default_ssh_port() -> u16 {
    22
}

impl SshTarget {
    pub fn new(host: impl Into<String>, port: u16, username: impl Into<String>) -> Self {
        let host = host.into();
        Self {
            id: host.clone(),
            label: host.clone(),
            host,
            port,
            username: username.into(),
            ..Default::default()
        }
    }

    pub fn is_openssh_config_backed(&self) -> bool {
        self.source == SshTargetSource::SshConfig || self.config_host.is_some()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HostKeyPolicy {
    #[default]
    Standard,
    /// Ephemeral VMs rotate keys each launch; accept first contact without accumulating stale trust.
    Ephemeral,
}

impl HostKeyPolicy {
    pub fn for_owner(owner: SshTargetOwner) -> Self {
        match owner {
            SshTargetOwner::EphemeralRuntime => Self::Ephemeral,
            SshTargetOwner::User => Self::Standard,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExecOptions {
    /// Wraps POSIX shell commands with bounded `printf %b` decoding (and optional gzip > 8 KiB).
    pub wrap_command: bool,
    pub compress_command: bool,
    pub env: Vec<(String, String)>,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            wrap_command: false,
            compress_command: true,
            env: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitStatus {
    pub code: Option<u32>,
    pub signal: Option<String>,
    pub error_message: Option<String>,
}

impl ExitStatus {
    pub fn success(&self) -> bool {
        self.code == Some(0) && self.signal.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: ExitStatus,
}

#[derive(Debug, Clone)]
pub struct PtyRequest {
    pub term: String,
    pub cols: u32,
    pub rows: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl Default for PtyRequest {
    fn default() -> Self {
        Self {
            term: "xterm-256color".to_string(),
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalForwardSpec {
    pub local_host: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
}

impl LocalForwardSpec {
    pub fn loopback(local_port: u16, remote_host: impl Into<String>, remote_port: u16) -> Self {
        Self {
            local_host: "127.0.0.1".to_string(),
            local_port,
            remote_host: remote_host.into(),
            remote_port,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SshClientOptions {
    pub resolve_ssh_config: bool,
    pub known_hosts_files: Option<Vec<PathBuf>>,
    pub strict_host_key_checking: Option<String>,
    pub host_key_policy: HostKeyPolicy,
    pub include_agent: bool,
    pub include_private_keys: bool,
    pub forward_agent: bool,
    pub keepalive_interval: std::time::Duration,
    pub keepalive_max: usize,
    pub connect_timeout: std::time::Duration,
    pub credential_timeout: std::time::Duration,
    pub kb_interactive_max_rounds: usize,
    /// When true and no known_hosts entry matches under default `ask` policy, invokes the
    /// `HostKeyPrompter`. When false, follows current Orca desktop policy (`accept-and-remember`).
    pub prompt_for_unknown_host_keys: bool,
    /// Optional explicit SSH binary path (defaults to `ORCA_SYSTEM_SSH_PATH` or `ssh`).
    pub ssh_binary: Option<String>,
    /// Optional override for the SSH agent socket or Windows named pipe path.
    pub agent_socket_override: Option<String>,
}

impl Default for SshClientOptions {
    fn default() -> Self {
        Self {
            resolve_ssh_config: true,
            known_hosts_files: None,
            strict_host_key_checking: None,
            host_key_policy: HostKeyPolicy::Standard,
            include_agent: true,
            include_private_keys: true,
            forward_agent: false,
            keepalive_interval: crate::timing::KEEPALIVE_INTERVAL,
            keepalive_max: crate::timing::KEEPALIVE_MAX,
            connect_timeout: crate::timing::CONNECT_TIMEOUT,
            credential_timeout: crate::timing::CREDENTIAL_TIMEOUT,
            kb_interactive_max_rounds: crate::timing::KB_INTERACTIVE_MAX_ROUNDS,
            prompt_for_unknown_host_keys: false,
            ssh_binary: None,
            agent_socket_override: None,
        }
    }
}
