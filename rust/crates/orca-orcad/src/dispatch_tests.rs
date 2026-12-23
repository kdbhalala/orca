use super::*;

#[tokio::test]
async fn held_command_is_typed_only_after_the_ready_marker() {
    let sessions = Registry::default();
    let script = "stty -echo; sleep 0.3; read -t 1 early; printf '\\033]777;orca-shell-ready\\007'; read late; echo \"[$early|$late]\"; sleep 5";
    let opts = PtyOptions {
        shell_path: "/bin/bash".into(),
        shell_args: vec!["-c".into(), script.into()],
        cwd: std::env::temp_dir(),
        env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
        cols: 80,
        rows: 24,
    };
    let id = sessions.create(opts, SCROLLBACK).await.expect("create");
    let mut view = sessions.attach(id, Some(0)).await.expect("attach");
    tokio::spawn(type_when_ready(sessions.clone(), id, b"go\r".to_vec()));
    let mut seen = String::new();
    while !seen.contains("[|go]") {
        let frame = tokio::time::timeout(Duration::from_secs(10), view.recv())
            .await
            .unwrap_or_else(|_| panic!("timeout: {seen:?}"));
        if let Ok(Some(Frame::Output { bytes, .. })) = frame {
            seen.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    sessions.kill(id).await.expect("kill");
}

#[test]
fn create_request_refuses_values_that_cannot_spawn() {
    for bad in [
        json!({"env": {"A=B": "x"}}),
        json!({"env": {"A": "x\0"}}),
        json!({"env": {"A": 1}}),
        json!({"command": "a\0"}),
        json!({"command": ["a"]}),
    ] {
        assert!(shell_request(&bad).is_err(), "{bad}");
    }
}
