//! Shell wrappers: prompt markers (OSC 133), cwd reports (OSC 7) and startup commands the shell runs itself.
//! Scripts are generated from the Electron templates by `assets/shell/generate.ts`.
//! nushell emits OSC 7 and OSC 133 natively, so it needs no script.
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};

use crate::windows_shell;

pub(crate) type Env = BTreeMap<String, String>;

pub(crate) const FEATURES_ENV: &str = "ORCA_SHELL_FEATURES";
pub(crate) const STARTUP_ENV: &str = "ORCA_POSIX_SHELL_STARTUP_COMMAND";
const ZSH_MARKER_FILE: &str = ".orca-shell-wrapper";
const FISH_PREFIX_ENV: &str = "ORCA_FISH_XDG_DATA_DIRS_PREFIX";
/// Linux caps one environment string at 128 KiB (MAX_ARG_STRLEN).
const MAX_STARTUP_ENV_BYTES: usize = 100 * 1024;
const FISH_STARTUP: &str = include_str!("../assets/shell/startup.fish");

const FILES: &[(&str, &str)] = &[
    ("zsh/.zshenv", include_str!("../assets/shell/zshenv.zsh")),
    (
        "zsh/.orca-shell-wrapper",
        include_str!("../assets/shell/zsh-wrapper-marker"),
    ),
    ("bash/rcfile", include_str!("../assets/shell/rcfile.bash")),
    (
        "fish-xdg-data/fish/vendor_conf.d/orca-shell-integration.fish",
        include_str!("../assets/shell/vendor-conf.fish"),
    ),
    ("sh/env", include_str!("../assets/shell/sh-env.sh")),
];

/// How the startup command reaches the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupDelivery {
    /// No command, or the shell runs it itself.
    Shell,
    /// Write these bytes right after spawn: the shell has no ready marker.
    Type(Vec<u8>),
    /// Write these bytes once the shell-ready marker arrives.
    TypeWhenReady(Vec<u8>),
}

/// Write the wrapper tree under `base` and return its root. The root names the content, so a
/// newer build never overwrites wrappers that live shells still read.
pub fn install_shell_wrappers(base: &Path) -> std::io::Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    for (path, content) in FILES {
        hash.write(path.as_bytes());
        hash.write(content.as_bytes());
    }
    // The wrappers recognise their own directory by the `/shell-ready/zsh` suffix.
    let root = base
        .join(format!("{:016x}", hash.finish()))
        .join("shell-ready");
    for (path, content) in FILES {
        let path = root.join(path);
        if std::fs::read(&path).is_ok_and(|now| now == content.as_bytes()) {
            continue;
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Rename keeps a shell that starts now from reading half a file.
        let temp = path.with_file_name(format!(
            "tmp-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&temp, content)
            .and_then(|()| std::fs::rename(&temp, &path))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&temp);
            })?;
    }
    Ok(root)
}

pub(crate) fn shell_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Input for a shell that cannot run the command itself.
/// ponytail: lines over 1 KiB can be cut by the kernel's canonical mode; stage them in a file
/// (TS: `startup-command-staging.ts`) if long agent launches in sh, ksh, tcsh or nu need it.
pub(crate) fn typed(command: &str) -> Vec<u8> {
    let mut line = command.replace("\r\n", "\r").replace('\n', "\r");
    line.push('\r');
    line.into_bytes()
}

/// TS: `selectShellStartupFeatures`.
pub(crate) fn features(shell: &str, env: &Env, startup: bool) -> String {
    const OVERLAY: &[&str] = &[
        "ORCA_REMOTE_VIEWER_CLIPBOARD",
        "ORCA_DATA_ACCOUNT_DATA_HOME",
        "ORCA_OPENCODE_CONFIG_DIR",
        "ORCA_MIMOCODE_CONFIG_DIR",
        "ORCA_OMP_STATUS_EXTENSION",
        "ORCA_CODEX_HOME",
        "ORCA_AGENT_TEAMS_SHIM_DIR",
        "ORCA_REMOTE_CLI_BIN_DIR",
    ];
    let set = |key: &str| env.get(key).is_some_and(|v| !v.is_empty());
    let overlay = OVERLAY.iter().any(|key| set(key));
    let wrapped = overlay || startup;
    let history = shell == "zsh" && (set("ORCA_HISTFILE") || wrapped);
    let codex = env.get("ORCA_CODEX_ISOLATE").is_none_or(|v| v != "0") && !wrapped && !history;
    [
        (overlay, "overlay"),
        (history, "history"),
        (wrapped, "markers"),
        (startup, "ready,startup"),
        (codex, "codex"),
    ]
    .iter()
    .filter_map(|(on, name)| on.then_some(*name))
    .collect::<Vec<_>>()
    .join(",")
}

/// A real user ZDOTDIR, never one of Orca's own wrapper directories.
fn user_zdotdir(env: &Env) -> Option<String> {
    ["ZDOTDIR", "ORCA_ORIG_ZDOTDIR"].iter().find_map(|key| {
        let dir = env.get(*key).filter(|v| !v.is_empty())?;
        let ours = dir.trim_end_matches('/').ends_with("/shell-ready/zsh")
            || Path::new(dir).join(ZSH_MARKER_FILE).exists();
        (!ours && Path::new(dir).is_dir()).then(|| dir.clone())
    })
}

/// Fish loads the vendor snippet through XDG_DATA_DIRS; the snippet then removes that entry.
fn fish_vendor_env(root: &Path, args: &[String], env: &mut Env) {
    let dir = root.join("fish-xdg-data").to_string_lossy().into_owned();
    let no_config = args.iter().any(|arg| {
        (arg.len() > 5 && "--no-config".starts_with(arg.as_str()))
            || arg
                .strip_prefix('-')
                .is_some_and(|flags| !flags.starts_with('-') && flags.contains('N'))
    });
    if dir.contains(':') || no_config {
        return;
    }
    let inherited = env.get("XDG_DATA_DIRS").filter(|v| !v.is_empty()).cloned();
    let (prefix, dirs) = match inherited {
        Some(rest) => (dir.clone(), format!("{dir}:{rest}")),
        None => {
            let all = format!("{dir}:/usr/local/share:/usr/share");
            (all.clone(), all)
        }
    };
    env.insert("XDG_DATA_DIRS".into(), dirs);
    env.insert(FISH_PREFIX_ENV.into(), prefix);
}

/// Adapt `args` and `env` so the shell reports its state and runs `startup`.
/// `root` is `None` when the wrappers could not be written: the shell then starts unwrapped.
pub(crate) fn integrate(
    shell_path: &str,
    args: &mut Vec<String>,
    cwd: &Path,
    env: &mut Env,
    startup: Option<&str>,
    root: Option<&Path>,
) -> StartupDelivery {
    env.remove(FEATURES_ENV);
    env.remove(STARTUP_ENV);
    let shell = shell_name(shell_path);
    let startup = startup
        .map(|c| c.trim_end_matches(['\r', '\n']))
        .filter(|c| !c.trim().is_empty());
    // Prompts asked by rc files would block the first prompt.
    env.entry("POWERLEVEL9K_DISABLE_CONFIGURATION_WIZARD".into())
        .or_insert_with(|| "true".into());
    if startup.is_some() {
        env.entry("DISABLE_AUTO_UPDATE".into())
            .or_insert_with(|| "true".into());
    }
    if shell.ends_with(".exe") || matches!(shell.as_str(), "pwsh" | "powershell") {
        return windows_shell::integrate(&shell, args, cwd, env, startup, root);
    }

    let by_env = startup.filter(|c| c.len() <= MAX_STARTUP_ENV_BYTES);
    let wrapped = match (shell.as_str(), root) {
        ("zsh", Some(root)) => {
            let features = features("zsh", env, startup.is_some());
            if !features.is_empty() {
                match user_zdotdir(env) {
                    Some(dir) => env.insert("ORCA_ORIG_ZDOTDIR".into(), dir),
                    None => env.remove("ORCA_ORIG_ZDOTDIR"),
                };
                let dir = root.join("zsh").to_string_lossy().into_owned();
                env.insert("ZDOTDIR".into(), dir);
                env.insert(FEATURES_ENV.into(), features);
            }
            true
        }
        ("bash", Some(root)) => {
            let features = features("bash", env, startup.is_some());
            // The rcfile replaces `-l` and sources the login profile itself.
            if !features.is_empty() && args.as_slice() == ["-l"] {
                let rcfile = root.join("bash/rcfile").to_string_lossy().into_owned();
                *args = vec!["--rcfile".into(), rcfile];
                env.insert(FEATURES_ENV.into(), features);
            }
            true
        }
        ("fish", _) if by_env.is_some() => {
            *args = vec!["-l".into(), "-C".into(), FISH_STARTUP.into()];
            true
        }
        ("fish", Some(root)) => {
            fish_vendor_env(root, args, env);
            false
        }
        _ => false,
    };
    match (startup, by_env) {
        (None, _) => StartupDelivery::Shell,
        (Some(_), Some(command)) if wrapped => {
            env.insert(STARTUP_ENV.into(), command.into());
            StartupDelivery::Shell
        }
        // The wrapper prints the ready marker for a command that is too long for the environment.
        (Some(command), _) if wrapped => StartupDelivery::TypeWhenReady(typed(command)),
        (Some(command), _) => StartupDelivery::Type(typed(command)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        shell: &str,
        startup: Option<&str>,
        root: Option<&Path>,
    ) -> (Vec<String>, Env, StartupDelivery) {
        let (mut args, mut env) = (vec!["-l".to_owned()], Env::new());
        env.insert(STARTUP_ENV.into(), "inherited".into());
        let delivery = integrate(shell, &mut args, Path::new("/w"), &mut env, startup, root);
        (args, env, delivery)
    }

    #[test]
    fn inherited_startup_command_never_runs_and_missing_wrappers_fall_back_to_typing() {
        for shell in ["/bin/zsh", "/bin/bash", "/usr/bin/fish", "/bin/sh"] {
            let (_, env, delivery) = run(shell, None, Some(Path::new("/r/shell-ready")));
            assert!(!env.contains_key(STARTUP_ENV), "{shell}");
            assert_eq!(delivery, StartupDelivery::Shell);
        }
        let (args, env, delivery) = run("/bin/zsh", Some("a\nb\n"), None);
        assert_eq!(args, ["-l"]);
        assert!(!env.contains_key("ZDOTDIR") && !env.contains_key(STARTUP_ENV));
        assert_eq!(delivery, StartupDelivery::Type(b"a\rb\r".to_vec()));
    }

    #[test]
    fn oversized_command_is_typed_after_the_ready_marker() {
        let long = "x".repeat(MAX_STARTUP_ENV_BYTES + 1);
        let (_, env, delivery) = run("/bin/zsh", Some(&long), Some(Path::new("/r/shell-ready")));
        assert!(!env.contains_key(STARTUP_ENV));
        assert!(env[FEATURES_ENV].contains("ready"));
        assert!(matches!(delivery, StartupDelivery::TypeWhenReady(_)));
    }

    #[test]
    fn wrapper_tree_repairs_damaged_files() {
        let base = tempfile::tempdir().expect("temp dir");
        let root = install_shell_wrappers(base.path()).expect("install");
        std::fs::write(root.join("zsh/.zshenv"), "").expect("damage");
        assert_eq!(install_shell_wrappers(base.path()).expect("repair"), root);
        assert_eq!(
            std::fs::read_to_string(root.join("zsh/.zshenv")).expect("read"),
            FILES[0].1
        );
    }
}
