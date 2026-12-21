//! Local runtime discovery and NDJSON RPC client over Unix socket / named pipe.
//! Matches `src/cli/runtime/profile/metadata.ts` and `src/cli/runtime/connection/transport.ts`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::CliError;

pub const PRIMARY_RUNTIME_METADATA_FILE: &str = "orca-runtime.json";
pub const MAX_LOCAL_RPC_MESSAGE_BYTES: usize = 1024 * 1024;
const SHORT_DAEMON_SOCKET_DIR_PREFIX: &str = "/tmp/.orca-daemon-";
pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(30);
pub const STATUS_RPC_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Deserialize)]
pub struct RuntimeTransportMetadata {
    pub kind: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMetadata {
    #[serde(default)]
    pub runtime_id: String,
    #[serde(default)]
    pub pid: i64,
    #[serde(default)]
    pub transports: Option<Vec<RuntimeTransportMetadata>>,
    #[serde(default)]
    pub transport: Option<RuntimeTransportMetadata>,
    #[serde(default)]
    pub auth_token: Option<String>,
}

impl RuntimeMetadata {
    pub fn find_local_transport(&self) -> Option<&RuntimeTransportMetadata> {
        let is_local = |kind: &str| {
            if cfg!(windows) {
                kind == "named-pipe"
            } else {
                kind == "unix"
            }
        };
        if let Some(ref list) = self.transports
            && let Some(found) = list.iter().find(|t| is_local(&t.kind))
        {
            return Some(found);
        }
        self.transport.as_ref().filter(|t| is_local(&t.kind))
    }
}

/// Resolves the Orca profile data dir, matching `getDefaultUserDataPath` in `metadata.ts`.
pub fn default_user_data_path() -> Result<PathBuf, CliError> {
    if let Some(dir) = std::env::var_os("ORCA_USER_DATA_PATH").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                CliError::new(
                    "runtime_unavailable",
                    "HOME is not set, so the Orca runtime metadata path cannot be resolved.",
                )
            })?;
        return Ok(PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("orca"));
    }
    if cfg!(target_os = "windows") {
        let app_data = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                CliError::new(
                    "runtime_unavailable",
                    "APPDATA is not set, so the Orca runtime metadata path cannot be resolved.",
                )
            })?;
        return Ok(PathBuf::from(app_data).join("orca"));
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("orca"));
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            CliError::new(
                "runtime_unavailable",
                "HOME is not set, so the Orca runtime metadata path cannot be resolved.",
            )
        })?;
    Ok(PathBuf::from(home).join(".config").join("orca"))
}

pub fn runtime_metadata_path(user_data_path: &Path) -> PathBuf {
    user_data_path.join(PRIMARY_RUNTIME_METADATA_FILE)
}

pub fn try_read_metadata(user_data_path: &Path) -> Option<RuntimeMetadata> {
    let path = runtime_metadata_path(user_data_path);
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn read_metadata(user_data_path: &Path) -> Result<RuntimeMetadata, CliError> {
    let path = runtime_metadata_path(user_data_path);
    let bytes = std::fs::read(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            CliError::new(
                "runtime_access_denied",
                format!(
                    "Access denied reading Orca runtime metadata at {}.",
                    path.display()
                ),
            )
        } else {
            CliError::new(
                "runtime_unavailable",
                format!(
                    "Could not read Orca runtime metadata at {}.",
                    path.display()
                ),
            )
        }
    })?;
    let meta: RuntimeMetadata = serde_json::from_slice(&bytes).map_err(|_| {
        CliError::new(
            "runtime_unavailable",
            format!("Orca runtime metadata is incomplete at {}", path.display()),
        )
    })?;
    if meta.find_local_transport().is_none() || meta.auth_token.as_deref().is_none_or(str::is_empty)
    {
        return Err(CliError::new(
            "runtime_unavailable",
            format!("Orca runtime metadata is incomplete at {}", path.display()),
        ));
    }
    Ok(meta)
}

/// Checks if a PID is alive (`kill(pid, 0)` on Unix; conservative true on non-Unix).
pub fn is_process_running(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(pid_t) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: kill(pid, 0) sends no signal and only probes process existence.
        let rc = unsafe { libc::kill(pid_t, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// Rejects relocated `/tmp/.orca-daemon-<uid>/...` sockets not owned privately by this uid.
#[cfg(unix)]
fn is_daemon_socket_dir_trusted(socket_path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid() has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let prefix = format!("{SHORT_DAEMON_SOCKET_DIR_PREFIX}{uid}/");
    if !socket_path.starts_with(&prefix) {
        return true;
    }
    let path = Path::new(socket_path);
    let Some(runtime_dir) = path.parent() else {
        return false;
    };
    let Some(base_dir) = runtime_dir.parent() else {
        return false;
    };
    for dir in [base_dir, runtime_dir] {
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        if !meta.is_dir() || meta.uid() != uid || (meta.mode() & 0o077) != 0 {
            return false;
        }
    }
    true
}

#[cfg(not(unix))]
fn is_daemon_socket_dir_trusted(_socket_path: &str) -> bool {
    true
}

fn disconnect_error(message: &str) -> CliError {
    CliError::new("runtime_unavailable", message).with_data(json!({
        "nextSteps": [
            "Orca is usually busy or restarting: wait a few seconds, then retry.",
            "Do not run 'orca open' to recover. Run it only if the user asks, or if 'orca status --json' reports Orca is not running or still cannot connect after about 30 seconds of retries."
        ]
    }))
}

/// Sends a single NDJSON RPC request and returns the full response envelope JSON value.
pub fn send_request(
    metadata: &RuntimeMetadata,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, CliError> {
    let transport = metadata.find_local_transport().ok_or_else(|| {
        CliError::new(
            "runtime_unavailable",
            "No compatible transport found in Orca runtime metadata.",
        )
    })?;
    if !cfg!(windows) && !is_daemon_socket_dir_trusted(&transport.endpoint) {
        return Err(CliError::new(
            "runtime_unavailable",
            "Orca runtime socket directory is not private to this user.",
        ));
    }
    let auth_token = metadata.auth_token.as_deref().ok_or_else(|| {
        CliError::new(
            "runtime_unavailable",
            "Orca runtime metadata is missing authToken.",
        )
    })?;

    let request_id = Uuid::new_v4().to_string();
    let mut request = serde_json::Map::new();
    request.insert("id".to_owned(), Value::String(request_id.clone()));
    request.insert("authToken".to_owned(), Value::String(auth_token.to_owned()));
    request.insert("method".to_owned(), Value::String(method.to_owned()));
    request.insert("params".to_owned(), params);
    let mut serialized = serde_json::to_string(&Value::Object(request))
        .map_err(|e| CliError::new("internal_error", e.to_string()))?;
    serialized.push('\n');

    if serialized.len() > MAX_LOCAL_RPC_MESSAGE_BYTES {
        return Err(CliError::new(
            "invalid_argument",
            format!(
                "The serialized runtime request exceeds the {MAX_LOCAL_RPC_MESSAGE_BYTES}-byte local transport limit. Shorten the request before retrying."
            ),
        ));
    }

    send_ndjson_roundtrip(
        &transport.endpoint,
        &serialized,
        &request_id,
        &metadata.runtime_id,
        timeout,
    )
}

#[cfg(unix)]
fn send_ndjson_roundtrip(
    endpoint: &str,
    serialized: &str,
    request_id: &str,
    expected_runtime_id: &str,
    timeout: Duration,
) -> Result<Value, CliError> {
    use std::os::unix::net::UnixStream;
    let stream = UnixStream::connect(endpoint).map_err(|err| {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            CliError::new(
                "runtime_access_denied",
                format!("Access denied connecting to Orca socket at {endpoint}."),
            )
        } else {
            disconnect_error("This terminal could not connect to Orca.")
        }
    })?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let mut writer = stream
        .try_clone()
        .map_err(|_| disconnect_error("This terminal could not connect to Orca."))?;
    writer
        .write_all(serialized.as_bytes())
        .and_then(|()| writer.flush())
        .map_err(|_| disconnect_error("This terminal could not send a request to Orca."))?;
    drop(writer);

    read_ndjson_response(
        BufReader::new(stream),
        request_id,
        expected_runtime_id,
        timeout,
    )
}

#[cfg(windows)]
fn send_ndjson_roundtrip(
    endpoint: &str,
    serialized: &str,
    request_id: &str,
    expected_runtime_id: &str,
    timeout: Duration,
) -> Result<Value, CliError> {
    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(endpoint)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::PermissionDenied {
                CliError::new(
                    "runtime_access_denied",
                    format!("Access denied connecting to Orca pipe at {endpoint}."),
                )
            } else {
                disconnect_error("This terminal could not connect to Orca.")
            }
        })?;
    pipe.write_all(serialized.as_bytes())
        .and_then(|()| pipe.flush())
        .map_err(|_| disconnect_error("This terminal could not send a request to Orca."))?;

    read_ndjson_response(
        BufReader::new(pipe),
        request_id,
        expected_runtime_id,
        timeout,
    )
}

fn read_ndjson_response<R: BufRead>(
    mut reader: R,
    request_id: &str,
    expected_runtime_id: &str,
    timeout: Duration,
) -> Result<Value, CliError> {
    let start = Instant::now();
    let mut line = String::new();
    loop {
        if start.elapsed() > timeout {
            return Err(CliError::new(
                "runtime_timeout",
                "Timed out waiting for the Orca runtime to respond.",
            ));
        }
        line.clear();
        let n = reader.read_line(&mut line).map_err(|err| {
            if matches!(
                err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) {
                CliError::new(
                    "runtime_timeout",
                    "Timed out waiting for the Orca runtime to respond.",
                )
            } else {
                disconnect_error("Orca closed the connection before responding.")
            }
        })?;
        if n == 0 {
            return Err(disconnect_error(
                "Orca closed the connection before responding.",
            ));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let frame: Value = serde_json::from_str(trimmed).map_err(|_| {
            CliError::new(
                "invalid_runtime_response",
                "The Orca runtime returned an invalid response frame.",
            )
        })?;
        if frame.get("_keepalive") == Some(&Value::Bool(true)) {
            continue;
        }
        if frame.get("id").and_then(Value::as_str) != Some(request_id) {
            return Err(CliError::new(
                "invalid_runtime_response",
                "The Orca runtime returned a mismatched response id.",
            ));
        }
        if let Some(resp_rt) = frame
            .get("_meta")
            .and_then(|m| m.get("runtimeId"))
            .and_then(Value::as_str)
            && !expected_runtime_id.is_empty()
            && resp_rt != expected_runtime_id
        {
            return Err(CliError::new(
                "runtime_unavailable",
                "The Orca runtime changed while the request was in flight.",
            )
            .with_data(json!({ "nextSteps": ["Retry the command."] })));
        }
        if frame.get("ok") == Some(&Value::Bool(false)) {
            let err_obj = frame.get("error");
            let code = err_obj
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("runtime_error");
            let message = err_obj
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Runtime error");
            let mut cli_err = CliError::new(code, message).with_runtime_id(
                frame
                    .get("_meta")
                    .and_then(|m| m.get("runtimeId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
            if let Some(data) = err_obj.and_then(|e| e.get("data")) {
                cli_err = cli_err.with_data(data.clone());
            }
            return Err(cli_err);
        }
        return Ok(frame);
    }
}
