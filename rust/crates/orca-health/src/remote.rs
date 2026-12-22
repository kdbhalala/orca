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

const TIMEOUT: &str = "Tools check timed out.";
const CONNECTION: &str = "Cannot connect to the SSH host.";
const INVALID: &str = "The SSH host returned an incomplete tools report.";
const FALLBACK: &str = include_str!("preflight.sh");

async fn execute(
    client: &SshClient,
    cmd: &str,
    input: Option<&[u8]>,
) -> Result<(u32, Vec<u8>), &'static str> {
    let mut channel =
        tokio::time::timeout(Duration::from_secs(5), client.exec(cmd, Default::default()))
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| CONNECTION)?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        if let Some(input) = input {
            channel.write_stdin(input).await.map_err(|_| CONNECTION)?;
            channel.eof().await.map_err(|_| CONNECTION)?;
        }
        let mut remaining = LIMIT;
        let mut bytes = vec![];
        while let Some(event) = channel.next_event().await {
            match event {
                ExecEvent::Stdout(data) => {
                    remaining = remaining.checked_sub(data.len()).ok_or(INVALID)?;
                    bytes.extend(data)
                }
                ExecEvent::Stderr(data) => {
                    remaining = remaining.checked_sub(data.len()).ok_or(INVALID)?
                }
                ExecEvent::Exit(status) => return Ok((status.code.ok_or(INVALID)?, bytes)),
            }
        }
        Err(CONNECTION)
    })
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    result.map_err(|_| TIMEOUT)?
}

pub async fn ssh(client: &SshClient) -> Result<Value, &'static str> {
    let (code, bytes) = execute(client, "orcad preflight", None).await?;
    match code {
        0 => return decode(&bytes).ok_or(INVALID),
        127 => {}
        _ => return Err("The remote orcad tools check failed."),
    }
    use super::agents::{KNOWN_AGENTS, commands};
    let names = KNOWN_AGENTS
        .iter()
        .flat_map(commands)
        .filter(|name| *name != "orca")
        .collect::<std::collections::BTreeSet<_>>();
    let input = names
        .into_iter()
        .map(|name| format!("{name}\n"))
        .collect::<String>();
    let (code, bytes) = execute(client, FALLBACK, Some(input.as_bytes())).await?;
    if code == 124 {
        return Err(TIMEOUT);
    }
    if code != 0 {
        return Err("The SSH host could not run the tools check.");
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| INVALID)?;
    if text.lines().last() != Some("end") {
        return Err(INVALID);
    }
    let mut result = json!({});
    for key in ["git", "gh", "glab", "claude", "codex"] {
        let mut tool = super::Tool::default();
        if let Some(line) = text
            .lines()
            .find(|l| l.split_whitespace().next() == Some(key))
        {
            let mut fields = line.splitn(3, ' ');
            fields.next();
            let status = fields.next().ok_or(INVALID)?;
            tool.installed = true;
            tool.authenticated = (key != "git").then_some(status == "0");
            tool.auth_timed_out = matches!(status, "124" | "137");
            tool.version = super::version(key, fields.next().unwrap_or_default());
        } else if key != "git" {
            tool.authenticated = Some(false)
        }
        result[key] = json!(tool);
    }
    let has = |cmd: &str| {
        text.lines()
            .any(|line| line.strip_prefix("agent ") == Some(cmd))
    };
    let agents: Vec<_> = KNOWN_AGENTS
        .iter()
        .filter(|a| commands(a).any(has) && (a.id != "claude-agent-teams" || has("claude")))
        .map(|a| a.id)
        .collect();
    result["agents"] = json!(agents);
    Ok(result)
}
pub async fn alias(alias: &str) -> Result<Value, &'static str> {
    let client = tokio::time::timeout(Duration::from_secs(15), orca_ssh::preflight::connect(alias))
        .await
        .map_err(|_| TIMEOUT)?
        .map_err(|e| {
            if e == "Unknown SSH alias" {
                "Unknown SSH host."
            } else {
                CONNECTION
            }
        })?;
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
