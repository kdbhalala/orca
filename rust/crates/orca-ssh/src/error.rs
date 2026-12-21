use std::fmt;

use thiserror::Error;

use crate::known_hosts::KnownHostsOutcome;

/// Typed denial stops credential prompts before any secret is offered to a possibly impersonated host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyVerificationError {
    pub message: String,
    pub outcome: KnownHostsOutcome,
    pub disagreeing_source: Option<HostKeyDisagreeingSource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyDisagreeingSource {
    KnownHosts,
    OrcaStore,
}

impl fmt::Display for HostKeyVerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostKeyVerificationError {}

#[derive(Debug, Error)]
pub enum SshError {
    #[error("{0}")]
    HostKeyVerification(#[from] HostKeyVerificationError),

    #[error("SSH authentication failed: {0}")]
    AuthFailed(String),

    #[error("SSH authentication cancelled for {0}")]
    AuthCancelled(String),

    #[error("SSH connection timed out: {0}")]
    Timeout(String),

    #[error("SSH connection closed: {0}")]
    ConnectionClosed(String),

    #[error("SSH connection not established")]
    NotConnected,

    #[error("SSH operation aborted")]
    Aborted,

    #[error("SSH configuration error: {0}")]
    Config(String),

    #[error("SSH proxy error: {0}")]
    Proxy(String),

    #[error("SSH agent error: {0}")]
    Agent(String),

    #[error("SSH key error: {0}")]
    Key(String),

    #[error("SSH channel error: {0}")]
    Channel(String),

    #[error("SFTP error: {0}")]
    Sftp(String),

    #[error("Port forward error: {0}")]
    PortForward(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SSH protocol error: {0}")]
    Protocol(#[from] russh::Error),
}

const DEFINITE_HOST_FAILURE_FRAGMENTS: &[&str] = &[
    "no route to host",
    "network is unreachable",
    "network is down",
    "host is down",
    "temporary failure in name resolution",
    "name or service not known",
    "nodename nor servname",
    "could not resolve hostname",
];

const NETWORK_LIKE_FAILURE_FRAGMENTS: &[&str] = &[
    "no route to host",
    "network is unreachable",
    "network is down",
    "host is down",
    "temporary failure in name resolution",
    "name or service not known",
    "nodename nor servname",
    "could not resolve hostname",
    "system ssh connection timed out",
    "timed out while waiting for handshake",
    "connection timed out",
    "operation timed out",
    "connection refused",
    "connection reset",
    "broken pipe",
    "kex_exchange_identification",
    "ssh_exchange_identification",
    "lost connection",
    "connection lost before handshake",
    "remote end closed",
    "connection closed by remote",
];

pub fn is_passphrase_error_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("passphrase") || lower.contains("encrypted key") || lower.contains("bad decrypt")
}

pub fn is_auth_error(err: &SshError) -> bool {
    match err {
        SshError::AuthFailed(_) | SshError::AuthCancelled(_) => true,
        SshError::Key(msg) => is_passphrase_error_message(msg),
        SshError::Protocol(e) => is_auth_error_message(&e.to_string()),
        _ => false,
    }
}

pub fn is_auth_error_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("all configured authentication methods failed")
        || lower.contains("authentication failed")
        || lower.contains("too many authentication failures")
        || lower.contains("fido_err_pin")
        || lower.contains("cannot sign with security key")
        || lower.contains("user verification required")
        || lower.contains("permission denied")
}

pub fn is_definite_host_failure_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    DEFINITE_HOST_FAILURE_FRAGMENTS
        .iter()
        .any(|frag| lower.contains(frag))
}

/// Keeps auth and typed host-key denials permanent; broad network faults enter the bounded ladder.
pub fn is_transient_reconnect_error(err: &SshError) -> bool {
    match err {
        SshError::HostKeyVerification(_) => false,
        SshError::AuthFailed(_) | SshError::AuthCancelled(_) => false,
        SshError::Key(msg) if is_passphrase_error_message(msg) => false,
        SshError::Timeout(_) | SshError::ConnectionClosed(_) => true,
        SshError::Io(io_err) => matches!(
            io_err.kind(),
            std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::HostUnreachable
                | std::io::ErrorKind::NetworkUnreachable
        ),
        other => {
            let lower = other.to_string().to_ascii_lowercase();
            if is_auth_error_message(&lower) || is_passphrase_error_message(&lower) {
                return false;
            }
            NETWORK_LIKE_FAILURE_FRAGMENTS
                .iter()
                .any(|frag| lower.contains(frag))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_denial_is_never_retried() {
        let err = SshError::HostKeyVerification(HostKeyVerificationError {
            message: "connection reset while checking key".to_string(),
            outcome: KnownHostsOutcome::Mismatch,
            disagreeing_source: Some(HostKeyDisagreeingSource::KnownHosts),
        });
        assert!(!is_transient_reconnect_error(&err));
    }

    #[test]
    fn auth_failure_is_never_retried() {
        let err = SshError::AuthFailed("permission denied (publickey)".to_string());
        assert!(!is_transient_reconnect_error(&err));
        assert!(is_auth_error(&err));
    }

    #[test]
    fn timeout_and_reset_are_transient() {
        assert!(is_transient_reconnect_error(&SshError::Timeout(
            "handshake".to_string()
        )));
        let io_err = SshError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "reset",
        ));
        assert!(is_transient_reconnect_error(&io_err));
    }
}
