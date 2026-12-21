//! RPC and classified errors matching `src/shared/remote-runtime/` and `src/shared/errors/`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Canonical machine error codes observed in `src/shared/remote-runtime/`.
pub mod rpc_error_codes {
    pub const RUNTIME_ERROR: &str = "runtime_error";
    pub const INVALID_ARGUMENT: &str = "invalid_argument";
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const REMOTE_RUNTIME_UNAVAILABLE: &str = "remote_runtime_unavailable";
    pub const RUNTIME_TIMEOUT: &str = "runtime_timeout";
    pub const INVALID_RUNTIME_RESPONSE: &str = "invalid_runtime_response";
    pub const SELECTOR_NOT_FOUND: &str = "selector_not_found";
    pub const REPLY_STAGED: &str = "reply_staged";
    pub const REPLY_TOO_LARGE: &str = "reply_too_large";
    pub const ORCAD_INSTANCE_LOCK_HELD: &str = "orcad_instance_lock_held";
    pub const JSON_STRUCTURE_LIMIT_REASON: &str = "json_structure_limit";
    pub const HOST_KEY_MISMATCH_REASON: &str = "host_key_mismatch";
}

/// Pairing stage reported on client-side transport errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteRuntimePairingStage {
    Connect,
    HostIdentity,
    AccessGrant,
    Runtime,
}

/// Wire error payload embedded in `RuntimeRpcFailure.error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Error)]
#[error("{code}: {message}")]
#[serde(rename_all = "camelCase")]
pub struct RpcError {
    pub code: String,
    pub message: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_data"
    )]
    pub data: Option<Value>,
}

// Preserve explicit null in the optional, arbitrary JSON error payload.
fn deserialize_data<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(rpc_error_codes::INVALID_ARGUMENT, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(rpc_error_codes::UNAUTHORIZED, message)
    }

    pub fn runtime_error(message: impl Into<String>) -> Self {
        Self::new(rpc_error_codes::RUNTIME_ERROR, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(rpc_error_codes::REMOTE_RUNTIME_UNAVAILABLE, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(rpc_error_codes::RUNTIME_TIMEOUT, message)
    }

    pub fn invalid_response(message: impl Into<String>) -> Self {
        Self::new(rpc_error_codes::INVALID_RUNTIME_RESPONSE, message)
    }

    pub fn is_json_structure_limit(&self) -> bool {
        self.data
            .as_ref()
            .and_then(|v| v.get("reason"))
            .and_then(Value::as_str)
            == Some(rpc_error_codes::JSON_STRUCTURE_LIMIT_REASON)
    }

    pub fn has_code(&self, expected_code: &str) -> bool {
        has_runtime_rpc_error_code(self, expected_code)
    }
}

/// Checks exact `code` or message suffix token matching `runtime-rpc-error-code.ts`.
pub fn has_runtime_rpc_error_code(error: &RpcError, expected_code: &str) -> bool {
    error.code == expected_code || ends_with_code_token(&error.message, expected_code)
}

/// Reads a diagnostic code restricted to `known`; returns `"other_code"` if unknown.
pub fn read_runtime_rpc_error_code<'a>(error: &RpcError, known: &[&'a str]) -> Option<&'a str> {
    if error.code != rpc_error_codes::RUNTIME_ERROR && known.contains(&error.code.as_str()) {
        return known.iter().copied().find(|&k| k == error.code);
    }
    if let Some(specific) = known
        .iter()
        .copied()
        .find(|&k| k != rpc_error_codes::RUNTIME_ERROR && ends_with_code_token(&error.message, k))
    {
        return Some(specific);
    }
    if error.code == rpc_error_codes::RUNTIME_ERROR
        && known.contains(&rpc_error_codes::RUNTIME_ERROR)
    {
        return Some(rpc_error_codes::RUNTIME_ERROR);
    }
    if !error.code.is_empty() {
        Some("other_code")
    } else {
        None
    }
}

fn ends_with_code_token(text: &str, expected_code: &str) -> bool {
    let trimmed = text.trim_end();
    let Some(prefix) = trimmed.strip_suffix(expected_code) else {
        return false;
    };
    if prefix.trim().is_empty() {
        return true;
    }
    let without_horiz = prefix.trim_end_matches([' ', '\t']);
    without_horiz.ends_with('\n')
        || (without_horiz.ends_with(':') && prefix[without_horiz.len()..].starts_with(' '))
}

/// Category for `ClassifiedError` matching `src/shared/errors/classified-error.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClassifiedErrorType {
    PermissionDenied,
    NotFound,
    IssuesDisabled,
    ValidationError,
    RateLimited,
    NetworkError,
    Unknown,
}

/// Classified host/CLI error shape matching `src/shared/errors/classified-error.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClassifiedError {
    #[serde(rename = "type")]
    pub error_type: ClassifiedErrorType,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}
