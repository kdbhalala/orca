//! RPC response and keepalive envelopes matching `src/shared/remote-runtime/rpc/runtime-rpc-envelope.ts`.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::RpcError;

/// `_meta` attached to a successful RPC response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RpcSuccessMeta {
    pub runtime_id: String,
}

/// `_meta` attached to a failed RPC response (`runtimeId` may be null).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RpcFailureMeta {
    pub runtime_id: Option<String>,
}

fn deserialize_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let val = bool::deserialize(deserializer)?;
    if val {
        Ok(true)
    } else {
        Err(serde::de::Error::custom("expected true"))
    }
}

fn deserialize_false<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let val = bool::deserialize(deserializer)?;
    if !val {
        Ok(false)
    } else {
        Err(serde::de::Error::custom("expected false"))
    }
}

/// Successful RPC response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RpcSuccess<T> {
    pub id: String,
    #[serde(deserialize_with = "deserialize_true")]
    pub ok: bool,
    pub result: T,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RpcSuccessMeta>,
}

impl<T> RpcSuccess<T> {
    pub fn new(id: impl Into<String>, result: T, runtime_id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ok: true,
            result,
            meta: Some(RpcSuccessMeta {
                runtime_id: runtime_id.into(),
            }),
        }
    }
}

/// Some mobile recordings acknowledge a call without a result key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RpcAck {
    pub id: String,
    #[serde(deserialize_with = "deserialize_true")]
    pub ok: bool,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RpcSuccessMeta>,
}

/// Failed RPC response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RpcFailure {
    pub id: String,
    #[serde(deserialize_with = "deserialize_false")]
    pub ok: bool,
    pub error: RpcError,
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RpcFailureMeta>,
}

impl RpcFailure {
    pub fn new(id: impl Into<String>, error: RpcError, runtime_id: Option<String>) -> Self {
        Self {
            id: id.into(),
            ok: false,
            error,
            meta: runtime_id.map(|id| RpcFailureMeta {
                runtime_id: Some(id),
            }),
        }
    }
}

/// Keepalive frame (`{ "_keepalive": true }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RpcKeepalive {
    #[serde(rename = "_keepalive", deserialize_with = "deserialize_true")]
    pub keepalive: bool,
}

impl Default for RpcKeepalive {
    fn default() -> Self {
        Self { keepalive: true }
    }
}

/// Response union: success or failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RpcResponse<T> {
    Success(RpcSuccess<T>),
    Failure(RpcFailure),
}

/// Top-level wire frame: keepalive or RPC response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RpcFrame<T> {
    Keepalive(RpcKeepalive),
    Response(RpcResponse<T>),
}

/// Target runtime identity verified before dispatching a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpectedRuntimeSource {
    pub source_id: String,
    pub runtime_id: String,
}
