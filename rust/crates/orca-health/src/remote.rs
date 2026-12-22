//! Run the same bounded probes in the guest. Never substitute local results on transport failure.
use orca_ssh::{ExecEvent, SshClient};
use serde_json::{Value, json};
use std::time::Duration;

const LIMIT: usize = 32768;
fn decode(bytes: &[u8]) -> Option<Value> {
    let raw: Value = serde_json::from_slice(bytes).ok()?;
    let mut result = json!({});
    for key in ["git", "gh", "glab", "claude", "codex"] {
        if matches!(key, "claude" | "codex") && raw.get(key).is_none() {
            continue;
        }
        let item = &raw[key];
        let mut tool = super::Tool {
            installed: item["installed"].as_bool()?,
            authenticated: item["authenticated"].as_bool(),
            auth_timed_out: item["authTimedOut"].as_bool().unwrap_or(false),
            ..Default::default()
        };
        if let Some(v) = item["version"].as_str() {
            tool.version = super::version("", v)
        }
        result[key] = json!(tool);
    }
    let agents: Vec<_> = super::agents::KNOWN_AGENTS
        .iter()
        .filter(|a| {
            raw["agents"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == a.id))
        })
        .map(|a| a.id)
        .collect();
    result["agents"] = json!(agents);
    Some(result)
}

pub async fn ssh(client: &SshClient) -> Option<Value> {
    let mut channel = tokio::time::timeout(
        Duration::from_secs(5),
        client.exec("orcad preflight", Default::default()),
    )
    .await
    .ok()?
    .ok()?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let mut bytes = vec![];
        let mut remaining = LIMIT;
        while let Some(event) = channel.next_event().await {
            match event {
                ExecEvent::Stdout(data) => {
                    remaining = remaining.checked_sub(data.len())?;
                    bytes.extend(data)
                }
                ExecEvent::Stderr(data) => remaining = remaining.checked_sub(data.len())?,
                ExecEvent::Exit(status) => {
                    return if status.success() {
                        decode(&bytes)
                    } else {
                        None
                    };
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    result
}
pub async fn alias(alias: &str) -> Option<Value> {
    let client = tokio::time::timeout(Duration::from_secs(15), orca_ssh::preflight::connect(alias))
        .await
        .ok()?
        .ok()?;
    ssh(&client).await
}

#[cfg(windows)]
pub fn wsl(distro: &str) -> Option<Value> {
    if !orca_wsl::valid_distro(distro) {
        return None;
    }
    let executable =
        std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join("System32/wsl.exe");
    let mut spec = super::ProcessSpec::new(
        executable.to_str()?,
        [
            "--distribution",
            distro,
            "--cd",
            "~",
            "--exec",
            "orcad",
            "preflight",
        ],
    );
    spec.timeout = Some(Duration::from_secs(35));
    spec.max_stdout_bytes = LIMIT;
    spec.max_stderr_bytes = LIMIT;
    let out = super::run_bounded_blocking(spec).ok()?;
    if out.exit_code != Some(0) || out.timed_out || out.stdout_truncated {
        return None;
    }
    decode(&out.stdout)
}
#[cfg(not(windows))]
pub fn wsl(_: &str) -> Option<Value> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_result_cannot_supply_arbitrary_output() {
        let raw = json!({"git":{"installed":true,"version":"2.43.0"},"gh":{"installed":false,"account":"SECRET"},"glab":{"installed":false},"agents":["SECRET","codex"]});
        let result = decode(raw.to_string().as_bytes()).expect("valid host");
        assert_eq!(result["agents"], json!(["codex"]));
        assert!(!result.to_string().contains("SECRET"));
        assert!(decode(b"malformed").is_none());
    }
}
