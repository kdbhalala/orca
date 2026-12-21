//! Host metadata, platform, status, and SSH target summary RPC handlers.

use orca_core::models::host::{HostPlatformResult, SshTargetSummariesResult, StatusGetResult};
use orca_rpc::RpcError;
use serde_json::{Value, json};

use crate::{Deps, MethodRouter};

pub fn node_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    let runtime_id = deps.runtime_id.clone();
    let app_version = deps.app_version.clone();
    let capabilities = deps.capabilities.clone();
    let host_descriptor = deps.host_descriptor.clone();
    router.insert(
        "status.get",
        std::sync::Arc::new(move |params, _caller| {
            let runtime_id = runtime_id.clone();
            let app_version = app_version.clone();
            let capabilities = capabilities.clone();
            let host_descriptor = host_descriptor.clone();
            Box::pin(async move {
                if params.get("probe").and_then(Value::as_bool) == Some(true) {
                    return Ok(json!({
                        "runtimeId": runtime_id,
                        "graphStatus": "ready",
                    }));
                }
                let mut result = StatusGetResult {
                    ok: Some(true),
                    error: None,
                    runtime_id: Some(runtime_id),
                    capabilities: Some(capabilities),
                    host_descriptor,
                    extra: Default::default(),
                };
                result
                    .extra
                    .insert("appVersion".to_owned(), Value::String(app_version));
                serde_json::to_value(result)
                    .map_err(|e| RpcError::new("runtime_error", e.to_string()))
            })
        }),
    );

    router.insert(
        "host.platform",
        std::sync::Arc::new(|_params, _caller| {
            Box::pin(async move {
                let res = HostPlatformResult {
                    platform: node_platform().to_owned(),
                };
                serde_json::to_value(res).map_err(|e| RpcError::new("runtime_error", e.to_string()))
            })
        }),
    );

    let targets = deps.ssh_targets.clone();
    router.insert(
        "ssh.listTargetSummaries",
        std::sync::Arc::new(move |_params, _caller| {
            let targets = targets.clone();
            Box::pin(async move {
                let res = SshTargetSummariesResult { targets };
                serde_json::to_value(res).map_err(|e| RpcError::new("runtime_error", e.to_string()))
            })
        }),
    );

    router.insert(
        "ssh.getState",
        std::sync::Arc::new(|_params, _caller| {
            Box::pin(async move { Ok(json!({ "state": Value::Null })) })
        }),
    );
}
