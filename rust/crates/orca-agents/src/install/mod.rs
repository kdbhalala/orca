//! Installs, reports and removes the managed Claude and Codex hooks on this computer. Every path
//! comes from the caller's [`HookHome`], so only the app's `main` can point at the real one.

mod claude;
mod codex;
mod entries;
mod file;
mod lock;
mod ownership;
mod presence;
mod trust;
mod worker;

#[cfg(all(test, unix))]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::Value;

pub use worker::HookInstaller;

/// The user's home and the agent config folders under it.
#[derive(Clone, Debug)]
pub struct HookHome {
    pub home: PathBuf,
    pub claude_dir: PathBuf,
    pub codex_dir: PathBuf,
}

impl HookHome {
    /// `claude_config_dir` is the user's `CLAUDE_CONFIG_DIR`, when set.
    #[must_use]
    pub fn new(home: PathBuf, claude_config_dir: Option<PathBuf>) -> Self {
        let claude_dir = claude_config_dir
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".claude"));
        let codex_dir = home.join(".codex");
        Self {
            home,
            claude_dir,
            codex_dir,
        }
    }

    fn script(&self, stem: &str) -> PathBuf {
        self.home
            .join(".orca")
            .join("agent-hooks")
            .join(format!("{stem}.sh"))
    }

    /// Test and gate builds never write the real account's files.
    fn check_writable(&self) -> Result<(), InstallError> {
        if cfg!(any(test, feature = "guard-real-home")) {
            guard(self, account_home().as_deref())?;
        }
        Ok(())
    }
}

/// Refuses any folder inside the account's home, and any home when it cannot be told.
fn guard(home: &HookHome, account: Option<&Path>) -> Result<(), InstallError> {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let account = account.map(real);
    let inside = |path: &Path| {
        account
            .as_ref()
            .is_none_or(|a| real(path).starts_with(a) || path.starts_with(a))
    };
    if [&home.home, &home.claude_dir, &home.codex_dir]
        .into_iter()
        .any(|p| inside(p))
    {
        return Err(InstallError::Refused(
            "a test build does not write the real home folder".into(),
        ));
    }
    Ok(())
}

/// The home in the account database, which `HOME` cannot change.
#[cfg(unix)]
fn account_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: `passwd` is plain data, and all zeros is a valid value of it.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call, and `buffer`'s length is passed with it.
    let code = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if code != 0 || found.is_null() || entry.pw_dir.is_null() {
        return None;
    }
    // SAFETY: a found entry's `pw_dir` is a NUL-terminated string inside `buffer`.
    let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes())))
}

#[cfg(not(unix))]
fn account_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("Could not parse {}", .0.display())]
    Unparsable(PathBuf),
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0}")]
    Refused(String),
}

impl InstallError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

/// The generated events, commands and hashes the TypeScript app writes.
fn plan() -> &'static Value {
    static PLAN: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("assets/plan.json")).unwrap_or_default()
    });
    &PLAN
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    /// Also the settings id and the CLI's name.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Installed,
    Partial,
    NotInstalled,
    Error,
    NotSupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub agent: Agent,
    pub state: State,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// App start: installs when hooks are on, and never removes.
    Startup,
    /// The user turned hooks on: also removes a disabled agent's hooks.
    Enable,
    /// The user turned hooks off.
    Disable,
    /// Reads only.
    Status,
}

/// The stored settings that decide what an action may do.
#[derive(Clone, Debug, Default)]
pub struct Choices {
    pub enabled: bool,
    pub disabled_agents: Vec<String>,
    pub command_overrides: Value,
    /// The `agentHookAdmission` setting.
    pub admission: Value,
}

impl Choices {
    #[must_use]
    pub fn from_settings(get: impl Fn(&str) -> Option<Value>) -> Self {
        Self {
            enabled: get("agentStatusHooksEnabled").and_then(|v| v.as_bool()) != Some(false),
            disabled_agents: get("disabledTuiAgents")
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default(),
            command_overrides: get("agentCmdOverrides").unwrap_or_default(),
            admission: get("agentHookAdmission").unwrap_or_default(),
        }
    }

    fn disabled(&self, agent: Agent) -> bool {
        self.disabled_agents.iter().any(|a| a == agent.id())
    }

    /// A new profile installs nothing until its admission leaves `waiting`.
    fn admitted(&self, agent: Agent) -> bool {
        if self.admission["version"] != 3 {
            return true;
        }
        self.admission["phase"] != "waiting"
            && self.admission["selectedHookIds"]
                .as_array()
                .is_none_or(|ids| ids.iter().any(|id| id == agent.id()))
    }
}
