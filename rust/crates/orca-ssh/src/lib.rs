//! SSH client, SFTP, local port forwarding, and config/host-key policy for Orca.
//!
//! `~/.ssh/config` behavior matches Orca today:
//! - For connecting, `config::resolve_with_ssh_g` shells out to `ssh -G -- <host>`
//!   (honoring `ORCA_SYSTEM_SSH_PATH`, a 5 s timeout, and `-F ~/.ssh/config` when
//!   `HOME` diverges from the passwd home directory).
//! - For host-picker listings, `config::parse_ssh_config` parses concrete `Host` blocks.

pub mod auth;
pub mod client;
pub mod config;
pub mod drop_upload;
pub mod error;
pub mod exec_wrap;
pub mod host_key;
pub mod known_hosts;
pub mod managed_server;
pub mod proxy;
pub mod sftp;
pub mod timing;
pub mod types;

pub use auth::{
    CredentialPrompter, KeyboardInteractivePrompt, KeyboardInteractiveRequest,
    NoopCredentialPrompter, WINDOWS_OPENSSH_AGENT_PIPE,
};
pub use client::{ExecChannel, ExecEvent, PortForwardHandle, PtyChannel, SshClient};
pub use config::{SshConfigHost, SshResolvedConfig, parse_ssh_config, resolve_with_ssh_g};
pub use error::{
    HostKeyDisagreeingSource, HostKeyVerificationError, SshError, is_auth_error,
    is_transient_reconnect_error,
};
pub use host_key::{
    HostKeyAction, HostKeyDecision, HostKeyPromptRequest, HostKeyPromptResponse, HostKeyPrompter,
    HostKeyRecord, HostKeyStore, NoopHostKeyStore, RejectUnknownPrompter, StoreOutcome,
    decide_host_key,
};
pub use known_hosts::{
    KnownHostsEntry, KnownHostsEvidence, KnownHostsMarker, KnownHostsOutcome, KnownHostsQuery,
    format_host_key_fingerprint, match_known_hosts, parse_known_hosts, parse_known_hosts_line,
};
pub use sftp::{RemoteDirEntry, SftpClient, UploadFileOptions, WriteOptions};
pub use timing::{ReconnectDecision, ReconnectLadder};
pub use types::{
    ExecOptions, ExecOutput, ExitStatus, HostKeyPolicy, LocalForwardSpec, PtyRequest,
    SshClientOptions, SshTarget, SshTargetOwner, SshTargetSource,
};

pub mod preflight;
