//! Host-key trust decision engine and callback traits matching `ssh-host-key-decision.ts`.

use std::future::Future;
use std::pin::Pin;

use crate::error::HostKeyDisagreeingSource;
use crate::known_hosts::{KnownHostsEvidence, KnownHostsOutcome};
use crate::types::HostKeyPolicy;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyAction {
    Accept,
    AcceptAndRemember,
    Reject,
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyDecision {
    pub action: HostKeyAction,
    pub outcome: KnownHostsOutcome,
    pub disagreeing_source: Option<HostKeyDisagreeingSource>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOutcome {
    Match,
    Mismatch,
    UnknownTypeKnownHost,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct HostKeyRecord {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub key: Vec<u8>,
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct HostKeyPromptRequest {
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint: String,
    pub outcome: KnownHostsOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyPromptResponse {
    AcceptAndRemember,
    AcceptOnce,
    Reject,
}

/// Callback trait for interactive host-key trust prompts.
pub trait HostKeyPrompter: Send + Sync {
    fn prompt(&self, request: HostKeyPromptRequest) -> BoxFuture<'_, HostKeyPromptResponse>;
}

/// Default prompter that rejects unknown host keys when prompting is enabled without a UI.
#[derive(Debug, Default)]
pub struct RejectUnknownPrompter;

impl HostKeyPrompter for RejectUnknownPrompter {
    fn prompt(&self, _request: HostKeyPromptRequest) -> BoxFuture<'_, HostKeyPromptResponse> {
        Box::pin(async { HostKeyPromptResponse::Reject })
    }
}

/// Callback trait for Orca's persisted trusted host-key store (outside `~/.ssh/known_hosts`).
pub trait HostKeyStore: Send + Sync {
    fn lookup(&self, host: &str, port: u16, key_type: &str, key: &[u8]) -> StoreOutcome;

    fn stored_key_types(&self, _host: &str, _port: u16) -> Vec<String> {
        Vec::new()
    }

    fn store_file_path(&self) -> Option<&str> {
        None
    }

    fn remember(&self, record: HostKeyRecord) -> BoxFuture<'_, ()>;
}

#[derive(Debug, Default)]
pub struct NoopHostKeyStore;

impl HostKeyStore for NoopHostKeyStore {
    fn lookup(&self, _host: &str, _port: u16, _key_type: &str, _key: &[u8]) -> StoreOutcome {
        StoreOutcome::Unknown
    }

    fn remember(&self, _record: HostKeyRecord) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[derive(Debug, Clone, Default)]
pub struct HostKeyTrustSources {
    pub site_may_restrict: bool,
    pub known_hosts: KnownHostsEvidence,
}

pub struct HostKeyDecisionInput<'a> {
    pub known_hosts_outcome: KnownHostsOutcome,
    pub store_outcome: StoreOutcome,
    pub strict_host_key_checking: &'a str,
    pub policy: HostKeyPolicy,
    pub site_config_suppressed: bool,
    pub known_hosts_unreadable: bool,
    pub display_host: &'a str,
    pub port: u16,
    pub is_host_key_alias: bool,
    pub host_key_store_file: Option<&'a str>,
    pub prompt_for_unknown: bool,
}

fn keygen_remove_target(display_host: &str, port: u16, is_host_key_alias: bool) -> String {
    if port == 22 || is_host_key_alias {
        display_host.to_string()
    } else {
        format!("'[{display_host}]:{port}'")
    }
}

fn changed_key_hint(host_key_store_file: Option<&str>) -> String {
    match host_key_store_file {
        Some(file) => format!(
            "If you rebuilt or reprovisioned this machine, remove its entry from {file} and reconnect."
        ),
        None => "If you rebuilt or reprovisioned this machine, remove the saved key and reconnect."
            .to_string(),
    }
}

fn rejection(display_host: &str, detail: &str) -> String {
    format!("Host key verification failed for {display_host}. {detail}")
}

fn is_strict(value: &str) -> bool {
    matches!(value, "true" | "yes" | "always")
}

fn is_lax(value: &str) -> bool {
    matches!(value, "false" | "no" | "off")
}

pub fn decide_host_key(input: &HostKeyDecisionInput<'_>) -> HostKeyDecision {
    let strict = input.strict_host_key_checking.to_ascii_lowercase();

    // Revoked keys are known bad, overriding even lax checking.
    if input.known_hosts_outcome == KnownHostsOutcome::Revoked {
        return HostKeyDecision {
            action: HostKeyAction::Reject,
            outcome: KnownHostsOutcome::Revoked,
            disagreeing_source: Some(HostKeyDisagreeingSource::KnownHosts),
            reason: Some(rejection(
                input.display_host,
                "This host key has been revoked.",
            )),
        };
    }

    if input.known_hosts_outcome == KnownHostsOutcome::Mismatch {
        let target = keygen_remove_target(input.display_host, input.port, input.is_host_key_alias);
        return HostKeyDecision {
            action: HostKeyAction::Reject,
            outcome: KnownHostsOutcome::Mismatch,
            disagreeing_source: Some(HostKeyDisagreeingSource::KnownHosts),
            reason: Some(rejection(
                input.display_host,
                &format!(
                    "The key does not match the entry in your known_hosts file. ssh and git will refuse this host too. Run: ssh-keygen -R {target}"
                ),
            )),
        };
    }

    if input.known_hosts_outcome == KnownHostsOutcome::Match {
        return HostKeyDecision {
            action: HostKeyAction::Accept,
            outcome: KnownHostsOutcome::Match,
            disagreeing_source: None,
            reason: None,
        };
    }

    if input.store_outcome == StoreOutcome::Mismatch {
        let hint = changed_key_hint(input.host_key_store_file);
        return HostKeyDecision {
            action: HostKeyAction::Reject,
            outcome: KnownHostsOutcome::Mismatch,
            disagreeing_source: Some(HostKeyDisagreeingSource::OrcaStore),
            reason: Some(rejection(
                input.display_host,
                &format!("The key changed since you last connected. {hint}"),
            )),
        };
    }

    if input.store_outcome == StoreOutcome::Match {
        return HostKeyDecision {
            action: HostKeyAction::Accept,
            outcome: KnownHostsOutcome::Match,
            disagreeing_source: None,
            reason: None,
        };
    }

    if input.known_hosts_outcome == KnownHostsOutcome::UnknownTypeKnownHost
        || input.store_outcome == StoreOutcome::UnknownTypeKnownHost
    {
        let from_kh = input.known_hosts_outcome == KnownHostsOutcome::UnknownTypeKnownHost;
        let remedy = if from_kh {
            let target =
                keygen_remove_target(input.display_host, input.port, input.is_host_key_alias);
            format!("ssh and git will refuse this host too. Run: ssh-keygen -R {target}")
        } else {
            changed_key_hint(input.host_key_store_file)
        };
        return HostKeyDecision {
            action: HostKeyAction::Reject,
            outcome: KnownHostsOutcome::UnknownTypeKnownHost,
            disagreeing_source: Some(if from_kh {
                HostKeyDisagreeingSource::KnownHosts
            } else {
                HostKeyDisagreeingSource::OrcaStore
            }),
            reason: Some(rejection(
                input.display_host,
                &format!(
                    "The host offered a key of a type we have not seen for it before, while a key of another type is already known. This can mean the host was rebuilt, or that something is impersonating it. {remedy}"
                ),
            )),
        };
    }

    let unknown_outcome = if input.known_hosts_outcome == KnownHostsOutcome::CaOnly {
        KnownHostsOutcome::CaOnly
    } else {
        KnownHostsOutcome::Unknown
    };

    if is_strict(&strict) {
        return HostKeyDecision {
            action: HostKeyAction::Reject,
            outcome: unknown_outcome,
            disagreeing_source: None,
            reason: Some(rejection(
                input.display_host,
                "The host is not listed in your known_hosts file and StrictHostKeyChecking is enabled.",
            )),
        };
    }

    if input.policy == HostKeyPolicy::Ephemeral {
        return HostKeyDecision {
            action: HostKeyAction::Accept,
            outcome: unknown_outcome,
            disagreeing_source: None,
            reason: None,
        };
    }

    if input.site_config_suppressed {
        return HostKeyDecision {
            action: HostKeyAction::Reject,
            outcome: unknown_outcome,
            disagreeing_source: None,
            reason: Some(rejection(
                input.display_host,
                "The host is unknown and the system SSH configuration could not be read, so its host key policy cannot be checked.",
            )),
        };
    }

    if input.known_hosts_unreadable {
        return HostKeyDecision {
            action: HostKeyAction::Accept,
            outcome: unknown_outcome,
            disagreeing_source: None,
            reason: None,
        };
    }

    if is_lax(&strict) {
        return HostKeyDecision {
            action: HostKeyAction::Accept,
            outcome: unknown_outcome,
            disagreeing_source: None,
            reason: None,
        };
    }

    let action = if input.prompt_for_unknown && strict != "accept-new" {
        HostKeyAction::Prompt
    } else {
        HostKeyAction::AcceptAndRemember
    };

    HostKeyDecision {
        action,
        outcome: unknown_outcome,
        disagreeing_source: None,
        reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input(
        kh: KnownHostsOutcome,
        store: StoreOutcome,
        strict: &str,
    ) -> HostKeyDecisionInput<'_> {
        HostKeyDecisionInput {
            known_hosts_outcome: kh,
            store_outcome: store,
            strict_host_key_checking: strict,
            policy: HostKeyPolicy::Standard,
            site_config_suppressed: false,
            known_hosts_unreadable: false,
            display_host: "example.com",
            port: 2222,
            is_host_key_alias: false,
            host_key_store_file: Some("/tmp/store.json"),
            prompt_for_unknown: false,
        }
    }

    #[test]
    fn revoked_overrides_lax_checking() {
        let d = decide_host_key(&base_input(
            KnownHostsOutcome::Revoked,
            StoreOutcome::Match,
            "no",
        ));
        assert_eq!(d.action, HostKeyAction::Reject);
        assert_eq!(d.outcome, KnownHostsOutcome::Revoked);
    }

    #[test]
    fn mismatch_includes_keygen_command() {
        let d = decide_host_key(&base_input(
            KnownHostsOutcome::Mismatch,
            StoreOutcome::Unknown,
            "ask",
        ));
        assert_eq!(d.action, HostKeyAction::Reject);
        assert!(
            d.reason
                .as_deref()
                .unwrap()
                .contains("ssh-keygen -R '[example.com]:2222'")
        );
    }

    #[test]
    fn known_hosts_match_beats_stale_store_mismatch() {
        let d = decide_host_key(&base_input(
            KnownHostsOutcome::Match,
            StoreOutcome::Mismatch,
            "yes",
        ));
        assert_eq!(d.action, HostKeyAction::Accept);
    }

    #[test]
    fn strict_rejects_unknown_even_for_ephemeral() {
        let mut input = base_input(KnownHostsOutcome::Unknown, StoreOutcome::Unknown, "true");
        input.policy = HostKeyPolicy::Ephemeral;
        assert_eq!(decide_host_key(&input).action, HostKeyAction::Reject);
    }

    #[test]
    fn prompt_flag_requests_callback_for_ask_only() {
        let mut input = base_input(KnownHostsOutcome::Unknown, StoreOutcome::Unknown, "ask");
        input.prompt_for_unknown = true;
        assert_eq!(decide_host_key(&input).action, HostKeyAction::Prompt);
        input.strict_host_key_checking = "accept-new";
        assert_eq!(
            decide_host_key(&input).action,
            HostKeyAction::AcceptAndRemember
        );
    }
}
