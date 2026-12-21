//! Async SSH client built on `russh`.

use std::borrow::Cow;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse, Msg};
use russh::keys::agent::client::AgentClient;
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKey, decode_secret_key};
use russh::{Channel, ChannelMsg, CryptoVec, Disconnect, Preferred, Sig};
use russh_sftp::client::SftpSession;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::auth::{
    CredentialPrompter, KeyboardInteractivePrompt, KeyboardInteractiveRequest,
    is_identities_only_in_effect, load_allowed_public_keys, resolve_agent_socket,
    resolve_identity_file_paths,
};
use crate::config::{
    SshResolvedConfig, resolve_effective_ssh_endpoint, resolve_with_ssh_g,
    site_config_may_restrict_host_keys,
};
use crate::error::{HostKeyVerificationError, SshError};
use crate::exec_wrap::wrap_remote_command_for_posix_shell;
use crate::host_key::{
    HostKeyAction, HostKeyDecisionInput, HostKeyPromptRequest, HostKeyPromptResponse,
    HostKeyPrompter, HostKeyRecord, HostKeyStore, HostKeyTrustSources, decide_host_key,
};
use crate::known_hosts::{
    KnownHostsQuery, format_host_key_fingerprint, load_known_hosts_evidence, match_known_hosts,
    order_server_host_key_algorithms, read_host_key_type, resolve_known_hosts_files,
    resolve_known_hosts_lookup_host,
};
use crate::proxy::{resolve_effective_proxy, spawn_proxy_stream};
use crate::sftp::SftpClient;
use crate::timing::{HOST_KEY_SOURCE_READ_TIMEOUT, KB_INTERACTIVE_READY_TIMEOUT};
use crate::types::{
    ExecOptions, ExecOutput, ExitStatus, LocalForwardSpec, PtyRequest, SshClientOptions, SshTarget,
};

struct HandlerState {
    host: String,
    port: u16,
    is_host_key_alias: bool,
    strict_host_key_checking: String,
    host_key_policy: crate::types::HostKeyPolicy,
    prompt_for_unknown: bool,
    trust_sources: HostKeyTrustSources,
    host_key_store: Arc<dyn HostKeyStore>,
    host_key_prompter: Arc<dyn HostKeyPrompter>,
    accepted_fingerprint: Mutex<Option<String>>,
    rejection: Mutex<Option<HostKeyVerificationError>>,
}

struct ClientHandler {
    state: Arc<HandlerState>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key_bytes = server_public_key
            .public_key()
            .to_openssh()
            .ok()
            .and_then(|line| decode_openssh_key_blob(&line));
        let Some(key_blob) = key_bytes else {
            let err = HostKeyVerificationError {
                message: format!(
                    "Host key verification failed for {}. The host offered a key that could not be read as an SSH host key.",
                    self.state.host
                ),
                outcome: crate::known_hosts::KnownHostsOutcome::Unknown,
                disagreeing_source: None,
            };
            *self
                .state
                .rejection
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(err);
            return Ok(false);
        };

        let Some(key_type) = read_host_key_type(&key_blob) else {
            let err = HostKeyVerificationError {
                message: format!(
                    "Host key verification failed for {}. The host offered a malformed host key.",
                    self.state.host
                ),
                outcome: crate::known_hosts::KnownHostsOutcome::Unknown,
                disagreeing_source: None,
            };
            *self
                .state
                .rejection
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(err);
            return Ok(false);
        };

        let fingerprint = format_host_key_fingerprint(&key_blob);
        let kh_outcome = match_known_hosts(
            &self.state.trust_sources.known_hosts.entries,
            &KnownHostsQuery {
                host: &self.state.host,
                port: self.state.port,
                key_type,
                key: &key_blob,
                is_host_key_alias: self.state.is_host_key_alias,
            },
        );
        let store_outcome = self.state.host_key_store.lookup(
            &self.state.host,
            self.state.port,
            key_type,
            &key_blob,
        );
        let decision = decide_host_key(&HostKeyDecisionInput {
            known_hosts_outcome: kh_outcome,
            store_outcome,
            strict_host_key_checking: &self.state.strict_host_key_checking,
            policy: self.state.host_key_policy,
            site_config_suppressed: self.state.trust_sources.site_may_restrict,
            known_hosts_unreadable: self.state.trust_sources.known_hosts.unreadable_file_count > 0,
            display_host: &self.state.host,
            port: self.state.port,
            is_host_key_alias: self.state.is_host_key_alias,
            host_key_store_file: self.state.host_key_store.store_file_path(),
            prompt_for_unknown: self.state.prompt_for_unknown,
        });

        let (accepted, should_remember) = match decision.action {
            HostKeyAction::Accept => (true, false),
            HostKeyAction::AcceptAndRemember => (true, true),
            HostKeyAction::Reject => {
                let err = HostKeyVerificationError {
                    message: decision
                        .reason
                        .unwrap_or_else(|| "Host key verification failed.".to_string()),
                    outcome: decision.outcome,
                    disagreeing_source: decision.disagreeing_source,
                };
                *self
                    .state
                    .rejection
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(err);
                (false, false)
            }
            HostKeyAction::Prompt => {
                let resp = self
                    .state
                    .host_key_prompter
                    .prompt(HostKeyPromptRequest {
                        host: self.state.host.clone(),
                        port: self.state.port,
                        key_type: key_type.to_string(),
                        fingerprint: fingerprint.clone(),
                        outcome: decision.outcome,
                    })
                    .await;
                match resp {
                    HostKeyPromptResponse::AcceptAndRemember => (true, true),
                    HostKeyPromptResponse::AcceptOnce => (true, false),
                    HostKeyPromptResponse::Reject => {
                        let err = HostKeyVerificationError {
                            message: format!(
                                "Host key verification failed for {}. The host key was rejected.",
                                self.state.host
                            ),
                            outcome: decision.outcome,
                            disagreeing_source: None,
                        };
                        *self
                            .state
                            .rejection
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(err);
                        (false, false)
                    }
                }
            }
        };

        if accepted {
            *self
                .state
                .accepted_fingerprint
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(fingerprint.clone());
            if should_remember {
                self.state
                    .host_key_store
                    .remember(HostKeyRecord {
                        host: self.state.host.clone(),
                        port: self.state.port,
                        key_type: key_type.to_string(),
                        key: key_blob,
                        fingerprint,
                    })
                    .await;
            }
        }
        Ok(accepted)
    }
}

fn decode_openssh_key_blob(openssh_line: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    let b64 = openssh_line.split_whitespace().nth(1)?;
    STANDARD.decode(b64).ok()
}

pub struct SshClient {
    handle: Arc<Handle<ClientHandler>>,
    accepted_fingerprint: Option<String>,
    resolved_config: Option<SshResolvedConfig>,
    host: String,
    port: u16,
    username: String,
}

impl SshClient {
    pub async fn connect(
        target: &SshTarget,
        options: &SshClientOptions,
        host_key_store: Arc<dyn HostKeyStore>,
        host_key_prompter: Arc<dyn HostKeyPrompter>,
        credential_prompter: Arc<dyn CredentialPrompter>,
    ) -> Result<Self, SshError> {
        let (resolved_config, used_dash_f) = if options.resolve_ssh_config {
            let lookup_key = target
                .config_host
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if !target.host.is_empty() {
                        &target.host
                    } else {
                        &target.label
                    }
                });
            match resolve_with_ssh_g(lookup_key, options.ssh_binary.as_deref()).await? {
                Some((cfg, dash_f)) => (Some(cfg), dash_f),
                None => (None, false),
            }
        } else {
            (None, false)
        };

        let (host, port, username) =
            resolve_effective_ssh_endpoint(target, resolved_config.as_ref());
        if host.is_empty() {
            return Err(SshError::Config("SSH host is empty".to_string()));
        }

        let (lookup_host, is_host_key_alias) =
            resolve_known_hosts_lookup_host(resolved_config.as_ref(), &host);
        let lookup_host = lookup_host.to_string();

        let trust_sources =
            load_trust_sources(options, resolved_config.as_ref(), used_dash_f).await;

        let strict = options
            .strict_host_key_checking
            .clone()
            .or_else(|| {
                resolved_config
                    .as_ref()
                    .map(|r| r.strict_host_key_checking.clone())
            })
            .unwrap_or_else(|| "ask".to_string());

        let stored_key_types = host_key_store.stored_key_types(&lookup_host, port);
        let mut preferred = Preferred::default();
        let default_key_algs: Vec<String> = preferred
            .key
            .iter()
            .map(|a| a.as_str().to_string())
            .collect();
        if let Some(ordered) = order_server_host_key_algorithms(
            &trust_sources.known_hosts.entries,
            &lookup_host,
            port,
            &default_key_algs,
            &stored_key_types,
            is_host_key_alias,
        ) {
            let reordered: Vec<Algorithm> = ordered
                .iter()
                .filter_map(|name| Algorithm::new(name).ok())
                .collect();
            if !reordered.is_empty() {
                preferred.key = Cow::Owned(reordered);
            }
        }

        let config = Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: (!options.keepalive_interval.is_zero())
                .then_some(options.keepalive_interval),
            keepalive_max: options.keepalive_max,
            preferred,
            nodelay: true,
            ..Default::default()
        });

        let handler_state = Arc::new(HandlerState {
            host: lookup_host,
            port,
            is_host_key_alias,
            strict_host_key_checking: strict,
            host_key_policy: options.host_key_policy,
            prompt_for_unknown: options.prompt_for_unknown_host_keys,
            trust_sources,
            host_key_store,
            host_key_prompter,
            accepted_fingerprint: Mutex::new(None),
            rejection: Mutex::new(None),
        });
        let handler = ClientHandler {
            state: handler_state.clone(),
        };

        let proxy = resolve_effective_proxy(target, resolved_config.as_ref());
        let connect_fut = async {
            if let Some(proxy_spec) = proxy {
                let stream = spawn_proxy_stream(
                    &proxy_spec,
                    &host,
                    port,
                    &username,
                    options.ssh_binary.as_deref(),
                )?;
                client::connect_stream(config, stream, handler)
                    .await
                    .map_err(SshError::from)
            } else {
                let tcp = TcpStream::connect((host.as_str(), port)).await?;
                let _ = tcp.set_nodelay(true);
                client::connect_stream(config, tcp, handler)
                    .await
                    .map_err(SshError::from)
            }
        };

        let mut handle = match tokio::time::timeout(options.connect_timeout, connect_fut).await {
            Ok(Ok(h)) => h,
            Ok(Err(err)) => {
                if let Some(rejection) = handler_state
                    .rejection
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    return Err(SshError::HostKeyVerification(rejection));
                }
                return Err(err);
            }
            Err(_) => {
                if let Some(rejection) = handler_state
                    .rejection
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    return Err(SshError::HostKeyVerification(rejection));
                }
                return Err(SshError::Timeout(format!(
                    "Timed out connecting to {host}:{port}"
                )));
            }
        };

        let accepted_fingerprint = handler_state
            .accepted_fingerprint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        authenticate(
            &mut handle,
            target,
            resolved_config.as_ref(),
            options,
            &host,
            &username,
            credential_prompter.as_ref(),
        )
        .await?;

        Ok(Self {
            handle: Arc::new(handle),
            accepted_fingerprint,
            resolved_config,
            host,
            port,
            username,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn accepted_fingerprint(&self) -> Option<&str> {
        self.accepted_fingerprint.as_deref()
    }

    pub fn resolved_config(&self) -> Option<&SshResolvedConfig> {
        self.resolved_config.as_ref()
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecChannel, SshError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|e| SshError::Channel(format!("open session: {e}")))?;
        for (name, val) in &options.env {
            let _ = channel.set_env(false, name, val).await;
        }
        let wire_cmd = if options.wrap_command {
            wrap_remote_command_for_posix_shell(command, options.compress_command)
        } else {
            command.to_string()
        };
        channel
            .exec(true, wire_cmd)
            .await
            .map_err(|e| SshError::Channel(format!("exec: {e}")))?;
        Ok(ExecChannel::new(channel))
    }

    pub async fn exec_output(
        &self,
        command: &str,
        options: ExecOptions,
    ) -> Result<ExecOutput, SshError> {
        let mut channel = self.exec(command, options).await?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        while let Some(msg) = channel.channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, ext: 1 } => stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => {
                    channel.status.code = Some(exit_status);
                }
                ChannelMsg::ExitSignal {
                    signal_name,
                    error_message,
                    ..
                } => {
                    channel.status.signal = Some(signal_name_to_string(signal_name));
                    if !error_message.is_empty() {
                        channel.status.error_message = Some(error_message);
                    }
                }
                ChannelMsg::Close | ChannelMsg::Eof => {}
                _ => {}
            }
        }
        Ok(ExecOutput {
            stdout,
            stderr,
            status: channel.status,
        })
    }

    pub async fn open_shell(
        &self,
        pty: PtyRequest,
        env: &[(String, String)],
    ) -> Result<PtyChannel, SshError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|e| SshError::Channel(format!("open shell session: {e}")))?;
        channel
            .request_pty(
                true,
                &pty.term,
                pty.cols,
                pty.rows,
                pty.pixel_width,
                pty.pixel_height,
                &[],
            )
            .await
            .map_err(|e| SshError::Channel(format!("request_pty: {e}")))?;
        for (name, val) in env {
            let _ = channel.set_env(false, name, val).await;
        }
        channel
            .request_shell(true)
            .await
            .map_err(|e| SshError::Channel(format!("request_shell: {e}")))?;
        Ok(PtyChannel { channel })
    }

    pub async fn forward_local(
        &self,
        spec: LocalForwardSpec,
    ) -> Result<PortForwardHandle, SshError> {
        let listener = TcpListener::bind((spec.local_host.as_str(), spec.local_port))
            .await
            .map_err(|e| {
                SshError::PortForward(format!(
                    "failed to listen on {}:{}: {e}",
                    spec.local_host, spec.local_port
                ))
            })?;
        let local_addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = mpsc::channel::<()>(1);
        let handle = self.handle.clone();
        let remote_host = spec.remote_host.clone();
        let remote_port = spec.remote_port;

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.recv() => break,
                    accept_res = listener.accept() => {
                        let Ok((mut tcp, peer_addr)) = accept_res else {
                            break;
                        };
                        // Disable Nagle so tunneled RPC/keystroke echoes don't stall behind unacked segments.
                        let _ = tcp.set_nodelay(true);
                        let handle = handle.clone();
                        let remote_host = remote_host.clone();
                        tokio::spawn(async move {
                            let origin_ip = peer_addr.ip().to_string();
                            let origin_port = peer_addr.port() as u32;
                            let Ok(channel) = handle
                                .channel_open_direct_tcpip(
                                    &remote_host,
                                    remote_port as u32,
                                    &origin_ip,
                                    origin_port,
                                )
                                .await
                            else {
                                return;
                            };
                            let mut stream = channel.into_stream();
                            let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
                        });
                    }
                }
            }
        });

        Ok(PortForwardHandle {
            local_addr,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    pub async fn sftp(&self) -> Result<SftpClient, SshError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|e| SshError::Sftp(format!("open sftp session: {e}")))?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|e| SshError::Sftp(format!("request sftp subsystem: {e}")))?;
        let session = SftpSession::new(channel.into_stream())
            .await
            .map_err(|e| SshError::Sftp(format!("sftp init: {e}")))?;
        Ok(SftpClient::new(session))
    }

    pub async fn close(&self) -> Result<(), SshError> {
        self.handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await
            .map_err(SshError::from)
    }
}

async fn load_trust_sources(
    options: &SshClientOptions,
    resolved: Option<&SshResolvedConfig>,
    used_dash_f: bool,
) -> HostKeyTrustSources {
    let kh_files = match &options.known_hosts_files {
        Some(explicit) => explicit.clone(),
        None => resolve_known_hosts_files(resolved).await,
    };
    let site_may_restrict = if used_dash_f && options.known_hosts_files.is_none() {
        tokio::time::timeout(
            HOST_KEY_SOURCE_READ_TIMEOUT,
            site_config_may_restrict_host_keys(None),
        )
        .await
        .unwrap_or(true)
    } else {
        false
    };
    let known_hosts = tokio::time::timeout(
        HOST_KEY_SOURCE_READ_TIMEOUT,
        load_known_hosts_evidence(&kh_files),
    )
    .await
    .unwrap_or_else(|_| crate::known_hosts::KnownHostsEvidence {
        entries: Vec::new(),
        unreadable_file_count: 1,
    });
    HostKeyTrustSources {
        site_may_restrict,
        known_hosts,
    }
}

mod authenticate;
use authenticate::authenticate;
fn signal_name_to_string(sig: Sig) -> String {
    match sig {
        Sig::Custom(name) => name,
        standard => format!("{standard:?}"),
    }
}

pub enum ExecEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit(ExitStatus),
}

pub struct ExecChannel {
    channel: Channel<Msg>,
    status: ExitStatus,
}

impl ExecChannel {
    fn new(channel: Channel<Msg>) -> Self {
        Self {
            channel,
            status: ExitStatus::default(),
        }
    }

    pub async fn next_event(&mut self) -> Option<ExecEvent> {
        loop {
            let msg = self.channel.wait().await?;
            match msg {
                ChannelMsg::Data { data } => return Some(ExecEvent::Stdout(data.to_vec())),
                ChannelMsg::ExtendedData { data, ext: 1 } => {
                    return Some(ExecEvent::Stderr(data.to_vec()));
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    self.status.code = Some(exit_status);
                    return Some(ExecEvent::Exit(self.status.clone()));
                }
                ChannelMsg::ExitSignal {
                    signal_name,
                    error_message,
                    ..
                } => {
                    self.status.signal = Some(signal_name_to_string(signal_name));
                    if !error_message.is_empty() {
                        self.status.error_message = Some(error_message);
                    }
                    return Some(ExecEvent::Exit(self.status.clone()));
                }
                ChannelMsg::Close | ChannelMsg::Eof => continue,
                _ => continue,
            }
        }
    }

    pub async fn write_stdin(&self, data: &[u8]) -> Result<(), SshError> {
        self.channel
            .data(data)
            .await
            .map_err(|e| SshError::Channel(format!("write stdin: {e}")))
    }

    pub async fn eof(&self) -> Result<(), SshError> {
        self.channel
            .eof()
            .await
            .map_err(|e| SshError::Channel(format!("stdin eof: {e}")))
    }

    pub async fn wait(mut self) -> ExitStatus {
        while let Some(msg) = self.channel.wait().await {
            match msg {
                ChannelMsg::ExitStatus { exit_status } => self.status.code = Some(exit_status),
                ChannelMsg::ExitSignal {
                    signal_name,
                    error_message,
                    ..
                } => {
                    self.status.signal = Some(signal_name_to_string(signal_name));
                    if !error_message.is_empty() {
                        self.status.error_message = Some(error_message);
                    }
                }
                _ => {}
            }
        }
        self.status
    }

    pub fn exit_status(&self) -> &ExitStatus {
        &self.status
    }

    pub async fn close(&self) -> Result<(), SshError> {
        self.channel
            .close()
            .await
            .map_err(|e| SshError::Channel(format!("close exec channel: {e}")))
    }
}

pub struct PtyChannel {
    channel: Channel<Msg>,
}

impl PtyChannel {
    pub async fn read(&mut self) -> Option<ChannelMsg> {
        self.channel.wait().await
    }

    pub async fn write(&self, data: &[u8]) -> Result<(), SshError> {
        self.channel
            .data(data)
            .await
            .map_err(|e| SshError::Channel(format!("pty write: {e}")))
    }

    pub async fn write_vec(&self, data: CryptoVec) -> Result<(), SshError> {
        self.channel
            .data(&data[..])
            .await
            .map_err(|e| SshError::Channel(format!("pty write: {e}")))
    }

    pub async fn resize(&self, cols: u32, rows: u32) -> Result<(), SshError> {
        self.channel
            .window_change(cols, rows, 0, 0)
            .await
            .map_err(|e| SshError::Channel(format!("pty resize: {e}")))
    }

    pub async fn eof(&self) -> Result<(), SshError> {
        self.channel
            .eof()
            .await
            .map_err(|e| SshError::Channel(format!("pty eof: {e}")))
    }

    pub async fn close(&self) -> Result<(), SshError> {
        self.channel
            .close()
            .await
            .map_err(|e| SshError::Channel(format!("pty close: {e}")))
    }
}

pub struct PortForwardHandle {
    local_addr: SocketAddr,
    shutdown_tx: Option<mpsc::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl PortForwardHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn local_port(&self) -> u16 {
        self.local_addr.port()
    }

    pub async fn close(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(()).await;
        }
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
    }
}

impl Drop for PortForwardHandle {
    fn drop(&mut self) {
        self.shutdown_tx.take();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
