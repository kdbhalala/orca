//! Windows shells. The code builds and is tested on every host; only Windows reaches it at runtime.
use base64::{Engine, engine::general_purpose::STANDARD};
use std::path::Path;

use crate::shell_integration::{Env, FEATURES_ENV, STARTUP_ENV, StartupDelivery, features, typed};

const BOOTSTRAP: &str = include_str!("../assets/shell/bootstrap.ps1");
const STARTUP_MARK: &str = include_str!("../assets/shell/startup-mark.ps1");
const WSL_INTERACTIVE: &str = include_str!("../assets/shell/wsl-interactive.sh");
const WSL_CAPTURED: &str = include_str!("../assets/shell/wsl-captured.sh");
const CMD_UTF8: &str = "chcp 65001 > nul";
const MAX_STARTUP_CHARS: usize = 6000;
/// Leaves room for the executable path under the 32,767 character CreateProcess limit.
/// The bootstrap alone takes about 29,000, so Electron's 28,400 budget never fits a command.
const MAX_ENCODED_CHARS: usize = 32_000;

pub(crate) fn quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// PowerShell reads curly single quotes as quotes too, so each kind is doubled.
pub(crate) fn quote_powershell(value: &str) -> String {
    let mut out = String::from("'");
    for c in value.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

pub(crate) fn encode_powershell(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    STANDARD.encode(bytes)
}

/// `(distro, linux path)` of a `\\wsl.localhost\` or `\\wsl$\` path.
pub(crate) fn parse_wsl_unc(path: &str) -> Option<(String, String)> {
    let path = path.replace('\\', "/");
    let rest = path.strip_prefix("//")?;
    let rest = match rest.get(..6) {
        Some(p) if p.eq_ignore_ascii_case("?/unc/") || p.eq_ignore_ascii_case("./unc/") => {
            &rest[6..]
        }
        _ => rest,
    };
    let (host, rest) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("wsl.localhost") && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    let (distro, tail) = rest.split_once('/').unwrap_or((rest, ""));
    // A leading dash would be read as a wsl.exe option.
    if distro.is_empty() || distro.starts_with('-') {
        return None;
    }
    Some((distro.into(), format!("/{}", wsl_name_chars(tail))))
}

/// Windows shows characters it cannot store in a name as private-use stand-ins.
pub(crate) fn wsl_name_chars(tail: &str) -> String {
    tail.chars()
        .map(|c| match c {
            '\u{f05c}' => '\\',
            '\u{f03a}' => ':',
            '\u{f02a}' => '*',
            '\u{f03f}' => '?',
            '\u{f022}' => '"',
            '\u{f03c}' => '<',
            '\u{f03e}' => '>',
            '\u{f07c}' => '|',
            c => c,
        })
        .collect()
}

/// `C:\a` as `('C', "a")` with forward slashes.
pub(crate) fn split_drive(path: &str) -> Option<(char, String)> {
    let mut chars = path.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    let tail = chars.as_str().strip_prefix(':')?;
    let tail = tail.strip_prefix(['/', '\\'])?;
    Some((drive, tail.replace('\\', "/")))
}

/// Never blocks the pane: a missing folder falls back to `$HOME`.
fn wsl_cd(cwd: &str) -> String {
    const HOME: &str = r#"cd "$HOME" 2>/dev/null || cd /"#;
    if let Some((_, path)) = parse_wsl_unc(cwd) {
        return format!("cd {}", quote_posix(&path));
    }
    let Some((drive, tail)) = split_drive(cwd) else {
        return format!("{{ cd /mnt/c 2>/dev/null || {HOME}; }}");
    };
    let tail = format!("/{}", wsl_name_chars(&tail));
    let default = quote_posix(&format!("/mnt/{}{tail}", drive.to_ascii_lowercase()));
    let (drive, tail) = (drive.to_ascii_uppercase(), quote_posix(&tail));
    // The distro may mount drives outside /mnt, so ask it first.
    format!(
        r#"{{ orca_drive=$(wslpath -u '{drive}:\' 2>/dev/null) && case "$orca_drive" in /*) ;; *) false ;; esac && cd "${{orca_drive%/}}"{tail} 2>/dev/null || cd {default} 2>/dev/null || {{ echo "Orca could not open the project folder in this WSL distro; starting in your home folder." >&2; {HOME}; }}; }}"#
    )
}

fn wsl_args(cwd: &str) -> Vec<String> {
    let setup = format!(
        r#"{} && export PATH="$HOME/.local/bin:$PATH" && {WSL_INTERACTIVE}"#,
        wsl_cd(cwd)
    );
    let mut args = match parse_wsl_unc(cwd) {
        Some((distro, _)) => vec!["-d".into(), distro],
        None => Vec::new(),
    };
    // `--exec` keeps wsl.exe from expanding `$name` in the script.
    args.extend(["--exec".into(), "sh".into(), "-c".into(), setup]);
    args
}

fn export_to_wsl(env: &mut Env, entry: &str) {
    let name = entry.split('/').next().unwrap_or_default();
    let current = env.get("WSLENV").cloned().unwrap_or_default();
    let mut entries: Vec<&str> = current
        .split(':')
        .filter(|e| !e.is_empty() && e.split('/').next() != Some(name))
        .collect();
    entries.push(entry);
    let joined = entries.join(":");
    env.insert("WSLENV".into(), joined);
}

fn powershell_args(cwd: &str, startup: Option<&str>) -> (Vec<String>, bool) {
    // Profiles may change the folder, so restore it after they ran.
    let base = format!(
        "{BOOTSTRAP}\ntry {{ Set-Location -LiteralPath {} -ErrorAction Stop }} catch {{ Write-Warning \"Failed to restore working directory: $_\" }}",
        quote_powershell(cwd)
    );
    let with_startup = startup
        .filter(|c| c.encode_utf16().count() <= MAX_STARTUP_CHARS)
        .map(|c| encode_powershell(&format!("{base}\n{STARTUP_MARK}\n{c}")))
        .filter(|encoded| encoded.len() <= MAX_ENCODED_CHARS);
    let delivered = with_startup.is_some();
    let encoded = with_startup.unwrap_or_else(|| encode_powershell(&base));
    let args = ["-NoLogo", "-NoExit", "-EncodedCommand", &encoded];
    (args.map(str::to_owned).into(), delivered)
}

pub(crate) fn integrate(
    shell: &str,
    args: &mut Vec<String>,
    cwd: &Path,
    env: &mut Env,
    startup: Option<&str>,
    root: Option<&Path>,
) -> StartupDelivery {
    let cwd = cwd.to_string_lossy();
    let delivered = match shell {
        "powershell.exe" | "pwsh.exe" | "powershell" | "pwsh" => {
            let (new, delivered) = powershell_args(&cwd, startup);
            *args = new;
            delivered
        }
        "cmd.exe" => {
            // cmd /K loses quotes, a trailing backslash and everything after a line break.
            let inline = startup.filter(|c| {
                c.encode_utf16().count() <= MAX_STARTUP_CHARS
                    && !c.contains(['"', '\r', '\n'])
                    && !c.ends_with('\\')
            });
            let line = inline.map_or_else(|| CMD_UTF8.into(), |c| format!("{CMD_UTF8} & {c}"));
            *args = vec!["/K".into(), line];
            inline.is_some()
        }
        "bash.exe" => {
            let rcfile = root.map(|r| {
                let path = r.join("bash").join("rcfile");
                quote_posix(&path.to_string_lossy().replace('\\', "/"))
            });
            // Git Bash inherits the OEM code page; TUIs need UTF-8.
            let login = rcfile.as_ref().map_or_else(
                || "--login -i".to_owned(),
                |path| format!("--rcfile {path} -i"),
            );
            *args = vec![
                "-c".into(),
                format!(r#"chcp.com 65001 >/dev/null 2>&1; exec "$BASH" {login}"#),
            ];
            // One Windows environment variable holds at most 32,767 characters.
            let by_env = startup.filter(|c| rcfile.is_some() && c.len() < 30_000);
            if rcfile.is_some() {
                env.insert(FEATURES_ENV.into(), features("bash", env, by_env.is_some()));
            }
            if let Some(command) = by_env {
                env.insert(STARTUP_ENV.into(), command.into());
            }
            by_env.is_some()
        }
        "wsl.exe" => {
            *args = wsl_args(&cwd);
            if let Some(root) = root {
                let root = root.to_string_lossy().into_owned();
                env.insert("ORCA_SHELL_READY_ROOT".into(), root);
                export_to_wsl(env, "ORCA_SHELL_READY_ROOT/p");
            }
            // The guest script prints the marker for every guest shell.
            if let Some(command) = startup {
                env.insert(FEATURES_ENV.into(), "ready".into());
                export_to_wsl(env, "ORCA_SHELL_FEATURES/u");
                return StartupDelivery::TypeWhenReady(typed(command));
            }
            false
        }
        _ => false,
    };
    match startup {
        Some(command) if !delivered => StartupDelivery::Type(typed(command)),
        _ => StartupDelivery::Shell,
    }
}

/// A command for `sh -c` in a WSL distro. It runs in the user's login shell, and markers
/// separate its output from banners that rc files print.
#[derive(Debug, Clone)]
pub struct CapturedLoginCommand {
    pub command: String,
    begin: String,
    end: String,
}

impl CapturedLoginCommand {
    /// `nonce` must be unique per call and hold only `[A-Za-z0-9_]`.
    pub fn new(command: &str, nonce: &str) -> Self {
        const BEGIN: &str = "__ORCA_WSL_CAPTURE_BEGIN_";
        const END: &str = "__ORCA_WSL_CAPTURE_END_";
        // Split markers: an echo of the command must not look like a marker.
        let fenced = format!(
            "printf %s {BEGIN} {nonce}__\n{command}\n_orca_capture_status=$?\nprintf %s {END} {nonce}__\nexit $_orca_capture_status"
        );
        Self {
            command: WSL_CAPTURED.replace("'__ORCA_COMMAND__'", &quote_posix(&fenced)),
            begin: format!("{BEGIN}{nonce}__"),
            end: format!("{END}{nonce}__"),
        }
    }

    /// `None` when the command never started. A missing end marker keeps the remaining output.
    pub fn read_stdout<'a>(&self, stdout: &'a str) -> Option<&'a str> {
        let payload = &stdout[stdout.rfind(&self.begin)? + self.begin.len()..];
        Some(payload.split(&self.end).next().unwrap_or(payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(shell: &str, cwd: &str, startup: &str) -> (Vec<String>, Env, StartupDelivery) {
        let (mut args, mut env) = (Vec::new(), Env::new());
        let root = Some(Path::new("C:/data/x/shell-ready"));
        let delivery = integrate(
            shell,
            &mut args,
            Path::new(cwd),
            &mut env,
            Some(startup),
            root,
        );
        (args, env, delivery)
    }

    #[test]
    fn powershell_runs_the_command_after_restoring_a_quoted_folder() {
        let (args, _, delivery) = run("pwsh.exe", r"C:\it's\d’x", "echo hi");
        let bytes = STANDARD.decode(&args[3]).expect("base64");
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let script = String::from_utf16(&units).expect("utf-16");
        assert!(script.contains(r"-LiteralPath 'C:\it''s\d’’x' "));
        assert!(script.ends_with("\necho hi"));
        assert_eq!(delivery, StartupDelivery::Shell);
        assert!(args[3].len() < MAX_ENCODED_CHARS);
        let long = "x".repeat(MAX_STARTUP_CHARS + 1);
        assert!(matches!(
            run("pwsh.exe", "C:\\", &long).2,
            StartupDelivery::Type(_)
        ));
    }

    #[test]
    fn cmd_types_what_its_command_line_would_corrupt() {
        assert_eq!(
            run("cmd.exe", "C:\\", "dir").0,
            ["/K", "chcp 65001 > nul & dir"]
        );
        for command in ["echo \"a\"", "a\nb", "dir C:\\"] {
            let (args, _, delivery) = run("cmd.exe", "C:\\", command);
            assert_eq!(args, ["/K", "chcp 65001 > nul"]);
            assert_eq!(delivery, StartupDelivery::Type(typed(command)));
        }
    }

    #[test]
    fn wsl_keeps_the_distro_folder_and_waits_for_the_marker() {
        let (args, env, delivery) = run("wsl.exe", r"\\wsl.localhost\Ubuntu\home\a'b", "ls");
        assert_eq!(args[..5], ["-d", "Ubuntu", "--exec", "sh", "-c"]);
        assert!(args[5].starts_with(r"cd '/home/a'\''b' && "));
        assert_eq!(
            env["WSLENV"],
            "ORCA_SHELL_READY_ROOT/p:ORCA_SHELL_FEATURES/u"
        );
        assert_eq!(delivery, StartupDelivery::TypeWhenReady(b"ls\r".to_vec()));
        assert!(run("wsl.exe", r"D:\my proj", "ls").0[3].contains("cd '/mnt/d/my proj'"));
        assert_eq!(parse_wsl_unc(r"\\wsl$\-e\x"), None);
    }

    #[cfg(unix)]
    #[test]
    fn captured_command_drops_banners_and_keeps_the_exit_code() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(home.path().join(".profile"), "echo BANNER\n").expect("profile");
        let captured = CapturedLoginCommand::new("printf '%s' \"it's\"; (exit 3)", "n1");
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &captured.command])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .env("SHELL", "/bin/sh")
            .output()
            .expect("sh");
        let stdout = String::from_utf8(out.stdout).expect("utf-8");
        assert_eq!(captured.read_stdout(&stdout), Some("it's"));
        assert_eq!(out.status.code(), Some(3));
    }
}
