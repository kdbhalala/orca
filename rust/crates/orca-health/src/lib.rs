pub mod agents;
pub mod doctor;
pub mod remote;
use orca_os::process::{ProcessOutput, ProcessSpec, run_bounded_blocking};
use serde::Serialize;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authenticated: Option<bool>,
    pub auth_timed_out: bool,
}

pub struct Host {
    path: OsString,
    cwd: tempfile::TempDir,
    allow_login: bool,
}
impl Host {
    pub fn local() -> std::io::Result<Self> {
        let mut host = Self::with_path(orca_os::process::effective_path().unwrap_or_default())?;
        host.allow_login = true;
        Ok(host)
    }
    pub fn refresh(&mut self) -> bool {
        if !self.allow_login || std::env::var_os("ORCA_SKIP_LOGIN_SHELL_PATH").is_some() {
            return false;
        }
        let Some(shell) = agents::login_shell_path(Duration::from_secs(5)) else {
            return false;
        };
        self.path =
            orca_os::process::merge_paths(Some(&shell), std::env::var_os("PATH").as_deref())
                .unwrap_or_default();
        true
    }
    pub fn with_path(path: OsString) -> std::io::Result<Self> {
        Ok(Self {
            path,
            cwd: tempfile::tempdir()?,
            allow_login: false,
        })
    }
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        agents::resolve_executable(name, &self.path)
    }
    pub fn agents(&self) -> Vec<agents::InstalledAgent> {
        agents::detect_installed_in_path(Some(&self.path))
    }
    fn run(&self, program: &Path, args: &[&str], cwd: Option<&Path>) -> Option<ProcessOutput> {
        run_bounded_blocking(self.spec(program, args, cwd)?).ok()
    }
    fn spec(&self, program: &Path, args: &[&str], cwd: Option<&Path>) -> Option<ProcessSpec> {
        let mut spec = ProcessSpec::new(program.to_str()?, args.iter().copied());
        spec.cwd = Some(cwd.unwrap_or(self.cwd.path()).into());
        spec.env = vec![("PATH".into(), self.path.to_str()?.into())];
        for (key, value) in [
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GH_PROMPT_DISABLED", "1"),
            ("GLAB_CHECK_UPDATE", "false"),
            ("GLAB_SEND_TELEMETRY", "false"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            (
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            ),
            ("GIT_CONFIG_COUNT", "0"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("LC_ALL", "C"),
        ] {
            spec.env.push((key.into(), value.into()));
        }
        spec.max_stdout_bytes = 16384;
        spec.max_stderr_bytes = 16384;
        spec.timeout = Some(Duration::from_secs(10));
        spec.new_session = true;
        Some(spec)
    }
    pub fn tool(&self, name: &str) -> Tool {
        let auth: &[&str] = match name {
            "gh" | "glab" | "claude" => &["auth", "status"],
            "codex" => &["login", "status"],
            _ => &[],
        };
        let mut tool = Tool {
            authenticated: (!auth.is_empty()).then_some(false),
            ..Tool::default()
        };
        let Some(binary) = self.find(name) else {
            return tool;
        };
        tool.installed = true;
        if let Some(o) = self
            .run(&binary, &["--version"], None)
            .filter(|o| o.exit_code == Some(0))
        {
            tool.version = version(name, &String::from_utf8_lossy(&o.stdout));
        }
        if !auth.is_empty()
            && let Some(o) = self.run(&binary, auth, None)
        {
            tool.auth_timed_out = o.timed_out;
            tool.authenticated = Some(signed_in(name, &o));
        }
        tool
    }
    pub fn snapshot(&self) -> serde_json::Value {
        let mut result = std::thread::scope(|s| {
            let claude = s.spawn(|| self.tool("claude"));
            let codex = s.spawn(|| self.tool("codex"));
            let mut data = self.check();
            data["claude"] = serde_json::json!(claude.join().unwrap_or_default());
            data["codex"] = serde_json::json!(codex.join().unwrap_or_default());
            data
        });
        result["agents"] =
            serde_json::json!(self.agents().iter().map(|a| a.spec.id).collect::<Vec<_>>());
        result
    }
    pub fn check(&self) -> serde_json::Value {
        std::thread::scope(|s| {
            let git = s.spawn(|| self.tool("git"));
            let gh = s.spawn(|| self.tool("gh"));
            let glab = self.tool("glab");
            serde_json::json!({"git":git.join().unwrap_or_default(),"gh":gh.join().unwrap_or_default(),"glab":glab})
        })
    }
}

fn version(name: &str, text: &str) -> Option<String> {
    if name == "git" {
        let v = orca_git::GitVersion::parse(text)?;
        return Some(format!("{}.{}.{}", v.major, v.minor, v.patch));
    }
    let token = text
        .lines()
        .next()?
        .split_whitespace()
        .take(3)
        .map(|s| s.trim_start_matches('v'))
        .find(|s| s.starts_with(|c: char| c.is_ascii_digit()))?;
    let mut numbers = token.split('.').map(|s| s.parse::<u32>().ok());
    Some(format!(
        "{}.{}.{}",
        numbers.next()??,
        numbers.next()??,
        numbers.next()??
    ))
}
fn signed_in(name: &str, o: &ProcessOutput) -> bool {
    if o.timed_out || o.exit_code.is_none() {
        return false;
    }
    let ok = o.exit_code == Some(0);
    if !matches!(name, "gh" | "glab") {
        return ok;
    }
    [&o.stdout, &o.stderr].iter().any(|b| {
        let t = String::from_utf8_lossy(b);
        t.contains("Logged in") || (name == "gh" && t.contains("Active account: true"))
    }) || ok
        && [&o.stdout, &o.stderr].iter().all(|b| {
            let t = String::from_utf8_lossy(b).to_ascii_lowercase();
            !(name == "gh" && orca_git::review::signed_out(o.exit_code, &t))
                && ![
                    "no token",
                    "not logged in",
                    "401",
                    "invalid token",
                    "token is invalid",
                    "failed to log in",
                ]
                .iter()
                .any(|s| t.contains(s))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn timeout_reaps_descendants_and_keeps_hosts_separate() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tools");
        let fake = dir.path().join("gh");
        std::fs::write(&fake, "#!/bin/sh\n/bin/sleep 60 &\nwait\n").expect("script");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700))
            .expect("permissions");
        let host = Host::with_path(dir.path().into()).expect("host");
        let other = Host::with_path(Default::default()).expect("other");
        assert!(other.find("gh").is_none());
        let mut spec = host
            .spec(&host.find("gh").expect("fake"), &["auth", "status"], None)
            .expect("spec");
        spec.timeout = Some(Duration::from_millis(300));
        let out = run_bounded_blocking(spec).expect("process");
        assert!(out.timed_out);
        assert_eq!(out.tree_kill, Some(orca_os::process::KillVerdict::Exited));
    }
    #[test]
    fn mixed_hosts_and_private_output() {
        let o = ProcessOutput {
            exit_code: Some(1),
            stderr: b"github.com\n  OK Logged in to github.com\n  - Active account: true\n  - Token: SECRET".to_vec(),
            ..Default::default()
        };
        assert!(signed_in("gh", &o));
        let rejected = ProcessOutput {
            exit_code: Some(0),
            stdout: b"gitlab.com\n  x No token provided".to_vec(),
            ..Default::default()
        };
        assert!(!signed_in("glab", &rejected));
        let t = Tool {
            version: version("gh", "gh version 2.73.0 (2025-05-06)\nSECRET"),
            authenticated: Some(signed_in("gh", &o)),
            ..Default::default()
        };
        assert_eq!(t.version.as_deref(), Some("2.73.0"));
        assert!(!serde_json::json!(t).to_string().contains("SECRET"));
    }
}
