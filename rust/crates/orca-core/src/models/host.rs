//! Host metadata, platform, SSH target summary, and `status.get` wire models.

use std::collections::BTreeMap;

use crate::HostId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Response payload for `host.platform`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostPlatformResult {
    pub platform: String,
}

/// Summary row in `ssh.listTargetSummaries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SshTargetSummary {
    pub id: String,
    pub label: String,
}

/// Response payload for `ssh.listTargetSummaries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SshTargetSummariesResult {
    pub targets: Vec<SshTargetSummary>,
}

/// Persistent installation descriptor (`src/shared/remote-runtime/host-status/runtime-host-descriptor.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeHostDescriptor {
    pub installation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_binding: Option<String>,
}

/// Error payload allowed inside `status.get` golden recordings (string or structured object).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum StatusGetError {
    Message(String),
    Object {
        message: String,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
}

/// Response payload for `status.get`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusGetResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<StatusGetError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_descriptor: Option<RuntimeHostDescriptor>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeListingHostScope {
    pub host_ids: Vec<HostId>,
    pub omitted_host_ids: Vec<HostId>,
}
