#![cfg(unix)]
//! Real shells: the wrappers must keep user config, run the startup command once and report marks.
use std::path::Path;
use std::time::Duration;

use orca_pty::{PtyEnvOptions, PtyOptions, ShellRequest, StartupDelivery, spawn};
use orca_terminal::{OscEvent, OscScanner};

async fn run(shell: &str, command: &str) -> Option<(String, Vec<OscEvent>)> {
    if !Path::new(shell).exists() {
        return None;
    }
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("ho me");
    std::fs::create_dir(&home).expect("home");
    for rc in [".zshrc", ".bash_profile", ".config/fish/config.fish"] {
        let path = home.join(rc);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("config dir");
        std::fs::write(path, "export USER_RC=loaded\n").expect("rc");
    }
    let mut env = PtyEnvOptions::default();
    env.inherited.insert("PATH".into(), "/usr/bin:/bin".into());
    env.inherited
        .insert("HOME".into(), home.to_string_lossy().into_owned());
    let request = ShellRequest {
        shell_override: Some(shell.into()),
        cwd: Some(home),
        startup_command: Some(command.into()),
        wrapper_dir: Some(dir.path().join("wrappers")),
        ..Default::default()
    };
    let (options, startup) = PtyOptions::from_shell(&request, &env, 200, 24).expect("launch");
    assert_eq!(startup, StartupDelivery::Shell);
    let (session, mut output) = spawn(&options).expect("spawn");
    let (mut text, mut events, mut scanner) = (String::new(), Vec::new(), OscScanner::new());
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut asked = false;
        while let Some(chunk) = output.recv().await {
            scanner.scan(&chunk, &mut events);
            text.push_str(&String::from_utf8_lossy(&chunk));
            let done = events
                .iter()
                .any(|e| matches!(e, OscEvent::CommandFinished(_)));
            if done && !asked {
                asked = true;
                let line = b"echo left=${ORCA_POSIX_SHELL_STARTUP_COMMAND-none}${ORCA_SHELL_FEATURES-none}; exit\r";
                session.write(line.to_vec()).await.expect("write");
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{shell} timed out: {text:?}"));
    Some((text, events))
}

#[tokio::test]
async fn startup_command_runs_once_with_user_config_and_reports_its_exit_code() {
    // Quotes, a line break and `$` must survive delivery.
    let command = "echo \"rc=$USER_RC\" 'it'\\''s'\necho $((6*7)) >> count; (exit 5)";
    for shell in ["/bin/zsh", "/bin/bash"] {
        let Some((text, events)) = run(shell, command).await else {
            continue;
        };
        assert!(text.contains("rc=loaded it's"), "{shell}: {text:?}");
        assert!(text.contains("left=nonenone"), "{shell}: {text:?}");
        assert!(
            events.contains(&OscEvent::ShellReady),
            "{shell}: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, OscEvent::Cwd(p) if p.ends_with("/ho me"))),
            "{shell}: {events:?}"
        );
        let codes: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, OscEvent::CommandFinished(_)))
            .collect();
        assert_eq!(
            codes[0],
            &OscEvent::CommandFinished(Some(5)),
            "{shell}: {events:?}"
        );
    }
}
