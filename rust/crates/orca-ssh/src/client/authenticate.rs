use super::*;
pub(super) async fn authenticate(
    handle: &mut Handle<ClientHandler>,
    target: &SshTarget,
    resolved: Option<&SshResolvedConfig>,
    options: &SshClientOptions,
    host: &str,
    username: &str,
    prompter: &dyn CredentialPrompter,
) -> Result<(), SshError> {
    let identity_paths = resolve_identity_file_paths(target, resolved);
    let identities_only = is_identities_only_in_effect(target, resolved);

    // 1. SSH agent (Unix SSH_AUTH_SOCK / Windows OpenSSH agent pipe).
    if options.include_agent
        && let Some(agent_path) =
            resolve_agent_socket(target, resolved, options.agent_socket_override.as_deref())
        && try_agent_auth(
            handle,
            username,
            &agent_path,
            &identity_paths,
            identities_only,
        )
        .await?
    {
        return Ok(());
    }

    // 2. Private key files (IdentityFile or OpenSSH defaults).
    if options.include_private_keys
        && try_private_key_auth(handle, username, &identity_paths, prompter).await?
    {
        return Ok(());
    }

    // 3. Keyboard-interactive (RFC 4256, max rounds matching Orca).
    if try_keyboard_interactive_auth(handle, host, username, options, prompter).await? {
        return Ok(());
    }

    // 4. Password auth.
    if let Some(password) = tokio::time::timeout(
        options.credential_timeout,
        prompter.prompt_password(host, username),
    )
    .await
    .ok()
    .flatten()
    {
        let res = handle
            .authenticate_password(username, password)
            .await
            .map_err(SshError::from)?;
        if res.success() {
            return Ok(());
        }
    }

    Err(SshError::AuthFailed(format!(
        "All configured authentication methods failed for {username}@{host}"
    )))
}

async fn try_agent_auth(
    handle: &mut Handle<ClientHandler>,
    username: &str,
    agent_path: &str,
    identity_paths: &[PathBuf],
    identities_only: bool,
) -> Result<bool, SshError> {
    #[cfg(unix)]
    let agent_res = AgentClient::connect_uds(agent_path).await;
    #[cfg(windows)]
    let agent_res = AgentClient::connect_named_pipe(agent_path).await;
    #[cfg(not(any(unix, windows)))]
    let agent_res: Result<AgentClient<tokio::io::DuplexStream>, russh::keys::Error> = {
        let _ = agent_path;
        return Ok(false);
    };

    let Ok(mut agent) = agent_res else {
        return Ok(false);
    };
    let Ok(identities) = agent.request_identities().await else {
        return Ok(false);
    };
    let allowed = if identities_only {
        Some(load_allowed_public_keys(identity_paths))
    } else {
        None
    };

    for entry in identities {
        let russh::keys::agent::AgentIdentity::PublicKey { key: identity, .. } = entry else {
            continue;
        };
        if let Some(allowed_keys) = &allowed
            && !allowed_keys
                .iter()
                .any(|k| k.key_data() == identity.key_data())
        {
            continue;
        }
        let hash_alg = best_hash_alg_for_public_key(&identity);
        match handle
            .authenticate_publickey_with(username, identity, hash_alg, &mut agent)
            .await
        {
            Ok(AuthResult::Success) => return Ok(true),
            Ok(AuthResult::Failure { .. }) => continue,
            Err(e) => {
                tracing::debug!(target: "orca_ssh::auth", "agent auth attempt error: {e}");
                continue;
            }
        }
    }
    Ok(false)
}

async fn try_private_key_auth(
    handle: &mut Handle<ClientHandler>,
    username: &str,
    identity_paths: &[PathBuf],
    prompter: &dyn CredentialPrompter,
) -> Result<bool, SshError> {
    for path in identity_paths {
        let Ok(contents) = tokio::fs::read_to_string(path).await else {
            continue;
        };
        let key_pair = match decode_secret_key(&contents, None) {
            Ok(k) => k,
            Err(_) => {
                let Some(passphrase) = prompter.prompt_passphrase(path).await else {
                    continue;
                };
                match decode_secret_key(&contents, Some(&passphrase)) {
                    Ok(k) => k,
                    Err(e) => {
                        tracing::debug!(
                            target: "orca_ssh::auth",
                            "failed to decrypt key {}: {e}",
                            path.display()
                        );
                        continue;
                    }
                }
            }
        };
        let hash_alg = best_hash_alg_for_public_key(key_pair.public_key());
        let key_with_hash = PrivateKeyWithHashAlg::new(Arc::new(key_pair), hash_alg);
        match handle.authenticate_publickey(username, key_with_hash).await {
            Ok(AuthResult::Success) => return Ok(true),
            Ok(AuthResult::Failure { .. }) => continue,
            Err(e) => {
                tracing::debug!(
                    target: "orca_ssh::auth",
                    "key auth failed for {}: {e}",
                    path.display()
                );
                continue;
            }
        }
    }
    Ok(false)
}

async fn try_keyboard_interactive_auth(
    handle: &mut Handle<ClientHandler>,
    host: &str,
    username: &str,
    options: &SshClientOptions,
    prompter: &dyn CredentialPrompter,
) -> Result<bool, SshError> {
    let mut response = match handle
        .authenticate_keyboard_interactive_start(username, None)
        .await
    {
        Ok(r) => r,
        Err(_) => return Ok(false),
    };

    for _round in 0..options.kb_interactive_max_rounds {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let req = KeyboardInteractiveRequest {
                    host: host.to_string(),
                    name,
                    instructions,
                    prompts: prompts
                        .into_iter()
                        .map(|p| KeyboardInteractivePrompt {
                            prompt: p.prompt,
                            echo: p.echo,
                        })
                        .collect(),
                };
                let timeout = options.credential_timeout.max(KB_INTERACTIVE_READY_TIMEOUT);
                let answers =
                    match tokio::time::timeout(timeout, prompter.prompt_keyboard_interactive(req))
                        .await
                    {
                        Ok(Some(a)) => a,
                        Ok(None) => return Ok(false),
                        Err(_) => {
                            return Err(SshError::Timeout(
                                "Keyboard-interactive authentication timed out".to_string(),
                            ));
                        }
                    };
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(SshError::from)?;
            }
        }
    }
    Ok(false)
}

fn best_hash_alg_for_public_key(key: &PublicKey) -> Option<HashAlg> {
    if key.algorithm().is_rsa() {
        Some(HashAlg::Sha256)
    } else {
        None
    }
}
