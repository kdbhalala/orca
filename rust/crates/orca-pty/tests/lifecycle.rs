//! Cross-platform: the other PTY tests are Unix only.

#[tokio::test]
async fn live_session_is_not_exited_until_terminated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (shell_path, shell_args) = if cfg!(windows) {
        ("cmd.exe".to_owned(), vec!["/K".to_owned()])
    } else {
        (
            "/bin/sh".to_owned(),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
        )
    };
    let env = std::env::vars()
        .filter(|(k, _)| k.eq_ignore_ascii_case("PATH") || k.eq_ignore_ascii_case("SystemRoot"))
        .collect();
    let (session, _out) = orca_pty::spawn(&orca_pty::PtyOptions {
        shell_path,
        shell_args,
        cwd: dir.path().to_path_buf(),
        env,
        cols: 80,
        rows: 24,
    })
    .expect("spawn");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!session.has_exited());
    session.kill().expect("kill");
    tokio::time::timeout(std::time::Duration::from_secs(10), session.wait_exit())
        .await
        .expect("terminate ends the session");
    assert!(session.has_exited());
}
