use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::shell_integration::shell_name;
use crate::shell_integration::{StartupDelivery, install_shell_wrappers, integrate};

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("No executable Unix shell found (tried: {0})")]
    NoShell(String),
    #[error("No safe default working directory is available for terminal launch.")]
    NoSafeCwd,
}

#[derive(Debug, Clone, Default)]
pub struct ShellRequest {
    pub shell_override: Option<String>,
    pub cwd: Option<PathBuf>,
    /// User shell args; ignored when a startup command is present.
    pub shell_args: Option<Vec<String>>,
    /// Command the new shell runs at its first prompt.
    pub startup_command: Option<String>,
    /// Private folder for the shell wrappers; `None` starts the shell unwrapped.
    pub wrapper_dir: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunchPlan {
    pub shell_path: String,
    pub shell_args: Vec<String>,
    pub cwd: PathBuf,
}

#[cfg(unix)]
const UNIX_SHELL_FALLBACKS: &[&str] = &["/bin/zsh", "/bin/bash", "/bin/sh"];

fn is_root_like(p: &Path) -> bool {
    p.as_os_str().is_empty() || p.parent().is_none()
}

/// TS: `resolveSafePtyDefaultCwd`. Root-like homes are refused.
pub fn safe_default_cwd(home: Option<&Path>) -> Result<PathBuf, LaunchError> {
    let env_home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let drive_home = std::env::var_os("HOMEDRIVE")
        .zip(std::env::var_os("HOMEPATH"))
        .filter(|_| cfg!(windows))
        .map(|(mut drive, path)| {
            drive.push(path);
            PathBuf::from(drive)
        });
    [home.map(Path::to_path_buf), env_home, drive_home]
        .into_iter()
        .flatten()
        .find(|p| !is_root_like(p))
        .ok_or(LaunchError::NoSafeCwd)
}

#[cfg(unix)]
fn is_executable(p: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// TS: `resolveUnixShellPath`. Relative names resolve through PATH at spawn time.
#[cfg(unix)]
fn resolve_unix_shell(preferred: &str) -> Result<String, LaunchError> {
    if !Path::new(preferred).is_absolute() {
        return Ok(preferred.to_owned());
    }
    let mut candidates = vec![preferred];
    candidates.extend(
        UNIX_SHELL_FALLBACKS
            .iter()
            .copied()
            .filter(|c| *c != preferred),
    );
    candidates
        .iter()
        .find(|c| is_executable(c))
        .map(|c| (*c).to_owned())
        .ok_or_else(|| LaunchError::NoShell(candidates.join(", ")))
}

/// Pick shell, args and cwd. `env` is the final PTY env (for `SHELL`).
pub fn plan_shell_launch(
    req: &ShellRequest,
    env: &std::collections::BTreeMap<String, String>,
) -> Result<ShellLaunchPlan, LaunchError> {
    let cwd = match &req.cwd {
        Some(c) if !c.as_os_str().is_empty() => c.clone(),
        _ => safe_default_cwd(req.home.as_deref())?,
    };
    if req.startup_command.is_some()
        && is_root_like(&cwd)
        && !(cfg!(windows) && req.cwd.is_some() && cwd.has_root())
    {
        return Err(LaunchError::NoSafeCwd);
    }
    #[cfg(windows)]
    {
        let mut shell = req
            .shell_override
            .clone()
            .or_else(|| env.get("ORCA_TERMINAL_WINDOWS_SHELL").cloned())
            .unwrap_or_else(|| "powershell.exe".to_owned());
        let lower = shell.to_ascii_lowercase();
        // A bare `bash.exe` on PATH is WSL's.
        if matches!(
            lower.as_str(),
            "git-bash.exe" | "git-bash" | "bash" | "bash.exe"
        ) {
            shell = ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
                .iter()
                .filter_map(|k| env.get(*k))
                .flat_map(|root| {
                    [r"Git\bin\bash.exe", r"Programs\Git\bin\bash.exe"]
                        .map(|p| Path::new(root).join(p))
                })
                .find(|p| p.is_file())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "powershell.exe".into());
        }
        // `PtyOptions::from_shell` adds the arguments of the known shells.
        let shell_args = req
            .shell_args
            .clone()
            .filter(|_| req.startup_command.is_none())
            .unwrap_or_default();
        Ok(ShellLaunchPlan {
            shell_path: shell,
            shell_args,
            cwd,
        })
    }
    #[cfg(unix)]
    {
        let preferred = req
            .shell_override
            .clone()
            .or_else(|| env.get("SHELL").cloned())
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "/bin/zsh".to_owned());
        let shell_path = resolve_unix_shell(&preferred)?;
        let user_args = if req.startup_command.is_some() {
            None
        } else {
            req.shell_args.clone()
        };
        let shell_args = user_args.unwrap_or_else(|| vec!["-l".to_owned()]);
        Ok(ShellLaunchPlan {
            shell_path,
            shell_args,
            cwd,
        })
    }
}

impl crate::PtyOptions {
    pub fn from_shell(
        req: &ShellRequest,
        environment: &crate::PtyEnvOptions,
        cols: u16,
        rows: u16,
    ) -> Result<(Self, StartupDelivery), LaunchError> {
        let mut env = crate::build_pty_env(environment);
        let ShellLaunchPlan {
            shell_path,
            mut shell_args,
            #[cfg_attr(unix, allow(unused_mut))]
            mut cwd,
        } = plan_shell_launch(req, &env)?;
        #[cfg(unix)]
        if !environment.delete.iter().any(|key| key == "SHELL")
            && Path::new(&shell_path).is_absolute()
        {
            env.insert("SHELL".into(), shell_path.clone());
        }
        #[cfg(windows)]
        if shell_path.to_ascii_lowercase().ends_with("bash.exe") {
            env.entry("CHERE_INVOKING".into())
                .or_insert_with(|| "1".into());
        }
        let root = req.wrapper_dir.as_deref().and_then(|dir| {
            install_shell_wrappers(dir)
                .inspect_err(|e| {
                    tracing::warn!("shell wrappers not written, starting a plain shell: {e}");
                })
                .ok()
        });
        let user_args = req.shell_args.is_some() && req.startup_command.is_none();
        let mut args = shell_args.clone();
        let startup = integrate(
            &shell_path,
            &mut args,
            &cwd,
            &mut env,
            req.startup_command.as_deref(),
            root.as_deref(),
        );
        if !user_args {
            shell_args = args;
        }
        #[cfg(windows)]
        if shell_name(&shell_path) == "wsl.exe" {
            // The guest script opens the folder; Windows cannot start in every WSL path.
            cwd = safe_default_cwd(req.home.as_deref())?;
        }
        Ok((
            Self {
                shell_path,
                shell_args,
                cwd,
                env,
                cols,
                rows,
            },
            startup,
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn missing_shell_falls_back_and_root_home_is_refused() {
        let mut env = BTreeMap::new();
        env.insert("SHELL".to_owned(), "/nonexistent/shell".to_owned());
        let req = ShellRequest {
            home: Some("/tmp".into()),
            ..Default::default()
        };
        let plan = plan_shell_launch(&req, &env).expect("plan");
        assert!(UNIX_SHELL_FALLBACKS.contains(&plan.shell_path.as_str()));
        assert_eq!(plan.shell_args, ["-l"]);
        assert_eq!(plan.cwd, Path::new("/tmp"));
        assert!(is_root_like(Path::new("/")));
    }
}
