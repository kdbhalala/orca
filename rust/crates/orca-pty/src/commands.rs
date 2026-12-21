//! Command lines Orca types or runs in a pane: quick commands and setup runners.
use crate::windows_shell::{
    encode_powershell, parse_wsl_unc, quote_posix, quote_powershell, split_drive, wsl_name_chars,
};

/// Join the lines of a quick command into one list, so a program never reads later lines as input.
pub fn flatten_quick_command(command: &str) -> String {
    if !command.contains(['\r', '\n']) {
        return command.to_owned();
    }
    command
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Bytes that insert a quick command in a running pane; `append_enter` also runs it.
pub fn quick_command_input(command: &str, append_enter: bool) -> Vec<u8> {
    let mut input = flatten_quick_command(command);
    if append_enter {
        input.push('\r');
    }
    input.into_bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneShell {
    /// cmd or PowerShell.
    Windows,
    GitBash,
    Wsl,
    /// Any shell on macOS or Linux.
    Unix,
}

/// On Windows a setup script becomes a `.cmd` batch file unless it starts with `#!`.
/// The user's terminal shell never decides this.
pub fn setup_script_is_batch(script: &str, windows_host: bool) -> bool {
    windows_host && !script.trim_start().starts_with("#!")
}

fn bash(path: &str) -> String {
    let plain = !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b));
    if plain {
        format!("bash {path}")
    } else {
        format!("bash {}", quote_posix(path))
    }
}

/// TS: `resolveSetupRunnerCommand`. The runner's extension picks its interpreter.
pub fn setup_runner_command(runner: &str, shell: PaneShell) -> String {
    if shell == PaneShell::Unix {
        return bash(runner);
    }
    if let Some((_, linux)) = parse_wsl_unc(runner) {
        return bash(&linux);
    }
    if runner.starts_with('/') && !runner.starts_with("//") {
        return bash(runner);
    }
    let lower = runner.to_ascii_lowercase();
    let batch = lower.ends_with(".cmd") || lower.ends_with(".bat");
    let posix_pane = shell != PaneShell::Windows;
    if !batch && (posix_pane || lower.ends_with(".sh")) {
        return bash(&match split_drive(runner) {
            Some((drive, tail)) => {
                let drive = drive.to_ascii_lowercase();
                if shell == PaneShell::Wsl {
                    format!("/mnt/{drive}/{}", wsl_name_chars(&tail))
                } else {
                    format!("/{drive}/{tail}")
                }
            }
            None => runner.replace('\\', "/"),
        });
    }
    // cmd expands these even inside quotes.
    let hostile = runner.contains([
        '%', '&', '|', '<', '>', '^', '(', ')', '!', ',', ';', '=', '$', '`',
    ]);
    if hostile || shell == PaneShell::Wsl {
        return delayed_cmd(runner);
    }
    if shell == PaneShell::GitBash {
        // MSYS rewrites `/c` to a path, so turn conversion off here; the runner restores it.
        return format!(
            r#"ORCA_MSYS_RESTORE=1 ORCA_ORIG_MSYS_NO_PATHCONV="${{MSYS_NO_PATHCONV-}}" ORCA_ORIG_MSYS2_ARG_CONV_EXCL="${{MSYS2_ARG_CONV_EXCL-}}" MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' cmd.exe /d /c {}"#,
            quote_posix(runner)
        );
    }
    format!("cmd.exe /c \"{}\"", runner.replace('"', "\"\""))
}

/// Carry the path in the environment: cmd does not rescan a delayed expansion.
fn delayed_cmd(runner: &str) -> String {
    let script = [
        &format!("$runner = {}", quote_powershell(runner)),
        "if ([string]::IsNullOrEmpty($runner)) { exit 1 }",
        "$processInfo = [System.Diagnostics.ProcessStartInfo]::new()",
        "$processInfo.FileName = $env:ComSpec",
        "if (-not $processInfo.FileName) { $processInfo.FileName = 'cmd.exe' }",
        r#"$processInfo.Arguments = '/d /s /v:on /c ""!ORCA_SETUP_RUNNER!""'"#,
        "$processInfo.UseShellExecute = $false",
        r#"$processInfo.EnvironmentVariables["ORCA_SETUP_RUNNER"] = $runner"#,
        "$process = [System.Diagnostics.Process]::Start($processInfo)",
        "$process.WaitForExit()",
        "exit $process.ExitCode",
    ]
    .join("; ");
    format!(
        "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
        encode_powershell(&script)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_bash_never_runs_a_batch_runner_through_a_bare_slash_c() {
        let run = |path, shell| setup_runner_command(path, shell);
        let cmd = run(r"C:\a b\run.cmd", PaneShell::GitBash);
        assert!(
            cmd.contains("MSYS_NO_PATHCONV=1") && cmd.ends_with(r"cmd.exe /d /c 'C:\a b\run.cmd'")
        );
        let guarded = run(r"C:\50%\run.cmd", PaneShell::GitBash);
        assert!(guarded.starts_with("powershell.exe -NoProfile"));
        assert!(run(r"C:\run.cmd", PaneShell::Wsl).starts_with("powershell.exe"));
        assert_eq!(
            run(r"C:\a b\run.cmd", PaneShell::Windows),
            r#"cmd.exe /c "C:\a b\run.cmd""#
        );
        assert_eq!(run(r"C:\a\run.sh", PaneShell::GitBash), "bash /c/a/run.sh");
        assert_eq!(run(r"C:\a\run.sh", PaneShell::Wsl), "bash /mnt/c/a/run.sh");
        assert_eq!(
            run(r"\\wsl$\U\a b\run.sh", PaneShell::Windows),
            "bash '/a b/run.sh'"
        );
        assert_eq!(run("/w/it's.sh", PaneShell::Unix), r"bash '/w/it'\''s.sh'");
    }

    #[test]
    fn quick_command_lines_become_one_list() {
        assert_eq!(quick_command_input(" a \r\n\n b", true), b"a; b\r");
        assert_eq!(quick_command_input("a ", false), b"a ");
        assert!(
            setup_script_is_batch("npm i", true) && !setup_script_is_batch("#!/bin/sh\n", true)
        );
    }
}
