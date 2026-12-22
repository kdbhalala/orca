use crate::*;
use std::sync::Arc;
pub fn aliases() -> Vec<String> {
    std::fs::read_to_string(crate::config::home_dir().join(".ssh/config"))
        .map(|s| parse_ssh_config(&s).into_iter().map(|h| h.host).collect())
        .unwrap_or_default()
}
pub fn options() -> SshClientOptions {
    SshClientOptions {
        strict_host_key_checking: Some("yes".into()),
        ..Default::default()
    }
}
pub async fn connect(alias: &str) -> Result<SshClient, String> {
    if !aliases().iter().any(|h| h == alias) {
        return Err("Unknown SSH alias".into());
    }
    let mut target = SshTarget::new(alias, 22, "");
    target.config_host = Some(alias.into());
    target.source = SshTargetSource::SshConfig;
    SshClient::connect(
        &target,
        &options(),
        Arc::new(NoopHostKeyStore),
        Arc::new(RejectUnknownPrompter),
        Arc::new(NoopCredentialPrompter),
    )
    .await
    .map_err(|e| e.to_string())
}
