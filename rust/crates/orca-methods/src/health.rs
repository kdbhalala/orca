use crate::{
    Deps, MethodRouter,
    error::{invalid_argument, runtime_error},
    settings::read_settings,
};

use orca_health::Host;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    register_using(router, deps, Host::local)
}
fn register_using(router: &mut MethodRouter, deps: &Deps, create: fn() -> std::io::Result<Host>) {
    for method in [
        "environment.doctor",
        "preflight.check",
        "preflight.installedAgents",
        "preflight.detectAgents",
        "preflight.detectRemoteAgents",
        "preflight.refreshAgents",
    ] {
        let profile = deps.profile.clone();
        let fallback = deps.settings_fallback.clone();
        let catalog = deps.catalog.clone();
        let handler: crate::HandlerFn = Arc::new(move |params, _| {
            let profile = profile.clone();
            let fallback = fallback.clone();
            let catalog = catalog.clone();
            Box::pin(async move {
                let path = if method == "environment.doctor" {
                    Some(
                        params["path"]
                            .as_str()
                            .filter(|p| !p.trim().is_empty())
                            .ok_or_else(|| invalid_argument("Missing required path"))?
                            .to_owned(),
                    )
                } else {
                    None
                };
                let workspace = params["worktreeId"]
                    .as_str()
                    .and_then(|id| catalog.find_workspace(id));
                let repo = params["repoId"]
                    .as_str()
                    .and_then(|id| catalog.find_repo(id));
                let target = if method == "preflight.detectRemoteAgents" {
                    Some(
                        params["connectionId"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| invalid_argument("Missing connectionId"))?
                            .to_owned(),
                    )
                } else if let Some(w) = workspace {
                    if params["worktreeHostId"]
                        .as_str()
                        .is_some_and(|id| id != w.host_id.as_str())
                    {
                        return Err(invalid_argument("Workspace host mismatch"));
                    }
                    if w.host_id.is_local() {
                        None
                    } else {
                        Some(w.host_id.ssh_target_id().ok_or_else(|| {
                            invalid_argument("Request preflight on the execution host.")
                        })?)
                    }
                } else {
                    if params["worktreeHostId"]
                        .as_str()
                        .is_some_and(|h| h != "local")
                        || params.get("connectionId").is_some()
                    {
                        return Err(invalid_argument("Unknown execution host."));
                    }
                    repo.and_then(|r| r.connection_id)
                };
                let settings = if method == "preflight.installedAgents" {
                    let s = read_settings(profile.store(), &fallback).await?;
                    json!({"defaultTuiAgent":s.default_tui_agent,"disabledTuiAgents":s.disabled_tui_agents.unwrap_or_default()})
                } else {
                    Value::Null
                };
                let result = if let Some(target) = target {
                    let data = if let Some(distro) = target.strip_prefix("wsl:") {
                        let distro = distro.to_owned();
                        tokio::task::spawn_blocking(move || orca_health::remote::wsl(&distro))
                            .await
                            .ok()
                            .flatten()
                            .ok_or("Cannot check tools in this WSL distribution.")
                    } else {
                        orca_health::remote::alias(&target).await
                    };
                    data.map_err(runtime_error)?
                } else {
                    tokio::task::spawn_blocking(move || {
                        let mut host = create().map_err(|_| {
                            runtime_error("Cannot create a temporary check directory.")
                        })?;
                        let hydrated =
                            matches!(method, "environment.doctor" | "preflight.refreshAgents")
                                && host.refresh();
                        if let Some(path) = path {
                            return Ok(json!(host.doctor(Path::new(&path))));
                        }
                        if method == "preflight.check" {
                            return Ok(host.check());
                        }
                        let agents: Vec<_> = host.agents().iter().map(|a| a.spec.id).collect();
                        Ok::<_, orca_rpc::RpcError>(json!({"agents":agents,"hydrated":hydrated}))
                    })
                    .await
                    .map_err(|_| runtime_error("Health check stopped."))??
                };
                let agents = &result["agents"];
                Ok(match method {
                    "preflight.installedAgents" => json!({"agents":agents,"settings":settings}),
                    "preflight.refreshAgents" => {
                        json!({"agents":agents,"addedPathSegments":[],"shellHydrationOk":result["hydrated"]==true,"pathSource":if result["hydrated"]==true{"shell_hydrate"}else{"sync_seed_only"},"pathFailureReason":null})
                    }
                    "preflight.detectAgents" | "preflight.detectRemoteAgents" => agents.clone(),
                    _ => result,
                })
            })
        });
        router.insert(method, handler);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn setup_requires_explicit_cli_consent() {
        let dir = tempfile::tempdir().expect("workspace");
        std::fs::write(
            dir.path().join("orca.yaml"),
            "scripts:\n  setup: echo ran > marker\n",
        )
        .expect("setup");
        let mut router = MethodRouter::new();
        register_using(&mut router, &Deps::new("test", Default::default()), || {
            Host::with_path(Default::default())
        });
        let local = Host::with_path(Default::default())
            .expect("host")
            .doctor(dir.path());
        assert!(local.text().contains("Setup script is configured"));
        let result = router
            .dispatch(
                "environment.doctor",
                json!({"path":dir.path(),"runSetup":true}),
                orca_rpc::Caller::Desktop,
            )
            .await
            .expect("doctor");
        assert!(
            result["checks"]
                .as_array()
                .expect("checks")
                .iter()
                .any(|c| c["id"] == "setup.run" && c["status"] == "warn")
        );
        assert!(!dir.path().join("marker").exists());
    }
}
