#![cfg(unix)]
//! `claudeChat.*` against a real orcad and the fake CLI.
use orca_rpc::local_client::Client;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader as SyncReader},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::UnixStream,
    time::timeout,
};

type Stream = Lines<BufReader<UnixStream>>;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn daemon(root: &Path, scenario: &str) -> Daemon {
    let cli = root.join("claude");
    std::fs::write(&cli, include_bytes!("fake_claude.py")).unwrap();
    std::fs::set_permissions(cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_orcad"))
        .args([
            "serve",
            "--json",
            "--no-pairing",
            "--port",
            "0",
            "--data-dir",
        ])
        .arg(root)
        .env_clear()
        .current_dir(root)
        .env("HOME", root)
        .env("PATH", root)
        .env("ZDOTDIR", root)
        .env("HISTFILE", root.join("history"))
        .env("ORCA_BACKGROUND_LAUNCH", "1")
        .env("ORCA_SKIP_LOGIN_SHELL_PATH", "1")
        .env("FAKE_SCENARIO", scenario)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    SyncReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("orca_server_ready"));
    Daemon(child)
}

async fn subscribe(root: &Path, session: &Value, from: u64) -> Stream {
    let meta: Value =
        serde_json::from_slice(&std::fs::read(root.join("orca-runtime.json")).unwrap()).unwrap();
    let mut socket = UnixStream::connect(meta["transports"][0]["endpoint"].as_str().unwrap())
        .await
        .unwrap();
    let request = json!({"id":"s","authToken":meta["authToken"],"method":"claudeChat.subscribe",
        "params":{"sessionId":session,"fromSeq":from}});
    socket
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    BufReader::new(socket).lines()
}

async fn frame(stream: &mut Stream) -> Value {
    let line = stream.next_line().await.unwrap().unwrap();
    let mut reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    reply["result"].take()
}

/// Reads until an event of this type arrives.
async fn until(stream: &mut Stream, kind: &str) -> Value {
    loop {
        let mut frame = frame(stream).await;
        for event in frame["events"].as_array_mut().into_iter().flatten() {
            if event["type"] == kind {
                return event.take();
            }
        }
    }
}

#[tokio::test]
async fn replay_gap_shared_ask_and_slow_client() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _daemon = daemon(root, "rpc");
    timeout(Duration::from_secs(60), async {
        let rpc = Client::discover(root).unwrap();
        let started = rpc
            .call("claudeChat.start", json!({"cwd":root}))
            .await
            .unwrap();
        let session = started["sessionId"].clone();
        // Never read: it must not stall the session.
        let _slow = subscribe(root, &session, 0).await;
        rpc.call("claudeChat.send", json!({"sessionId":session,"text":"go"}))
            .await
            .unwrap();
        let mut first = subscribe(root, &session, 0).await;
        let ask = until(&mut first, "ask").await;
        drop(first);

        // Another connection must not end a subscription it does not own.
        let _third = subscribe(root, &session, 0).await;
        let stolen = rpc
            .call("claudeChat.unsubscribe", json!({"requestId":"s"}))
            .await
            .unwrap();
        assert_eq!(stolen["unsubscribed"], false);
        let mut second = subscribe(root, &session, 1).await;
        let ready = frame(&mut second).await;
        assert_eq!(ready["openAsks"][0]["askKey"], ask["askKey"]);
        let gap = frame(&mut second).await;
        assert_eq!(gap["type"], "chat.gap");
        assert!(gap["firstSeq"].as_u64().unwrap() > 1);

        let answer = json!({"sessionId":session,"askKey":ask["askKey"],"behavior":"allow"});
        let (a, b) = tokio::join!(
            rpc.call("claudeChat.answer", answer.clone()),
            rpc.call("claudeChat.answer", answer.clone()),
        );
        assert_eq!(u8::from(a.is_ok()) + u8::from(b.is_ok()), 1);
        until(&mut second, "turnEnd").await;

        // A reconnect continues at the next sequence number, without a gap.
        let from = ask["seq"].as_u64().unwrap() + 1;
        let mut third = subscribe(root, &session, from).await;
        let ready = frame(&mut third).await;
        assert_eq!(ready["openAsks"], json!([]));
        assert_eq!(frame(&mut third).await["events"][0]["seq"], from);

        rpc.call("claudeChat.close", json!({"sessionId":session}))
            .await
            .unwrap();
        for bad in [
            json!({"cwd":"relative"}),
            json!({"cwd":root,"executable":"/bin/sh"}),
            json!({"cwd":root,"env":{}}),
            json!({"cwd":root,"permissionMode":"full"}),
        ] {
            assert!(
                rpc.call("claudeChat.start", bad.clone()).await.is_err(),
                "{bad}"
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kill_daemon_with_detached_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut owner = daemon(root, "tree");
    let rpc = Client::discover(root).unwrap();
    rpc.call("claudeChat.start", json!({"cwd":root}))
        .await
        .unwrap();
    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    for pid in std::fs::read_to_string(root.join("pids"))
        .unwrap()
        .split_whitespace()
    {
        let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
        while nix::sys::signal::kill(pid, None).is_ok() {
            assert!(std::time::Instant::now() < until, "surviving process {pid}");
            std::thread::yield_now();
        }
    }
}

async fn history(rpc: &Client, session: &Value) -> Vec<Value> {
    let mut page = rpc
        .call("claudeChat.history", json!({"sessionId":session}))
        .await
        .unwrap();
    serde_json::from_value(page["items"].take()).unwrap()
}

fn of<'a>(items: &'a [Value], kind: &str) -> Option<&'a Value> {
    items.iter().map(|i| &i["body"]).find(|b| b["kind"] == kind)
}

#[tokio::test]
async fn a_killed_daemon_leaves_nothing_running_and_the_chat_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let first = daemon(root, "rpc");
    timeout(Duration::from_secs(60), async {
        let rpc = Client::discover(root).unwrap();
        let started = rpc
            .call("claudeChat.start", json!({"cwd":root}))
            .await
            .unwrap();
        let session = started["sessionId"].clone();
        rpc.call("claudeChat.send", json!({"sessionId":session,"text":"go"}))
            .await
            .unwrap();
        while of(&history(&rpc, &session).await, "approval").is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // SIGKILL, in the middle of the turn.
        drop(first);
        let _second = daemon(root, "rpc");
        let rpc = Client::discover(root).unwrap();
        let items = history(&rpc, &session).await;
        assert_eq!(of(&items, "turn").unwrap()["state"], "interrupted");
        let ask = of(&items, "approval").unwrap();
        assert_eq!(ask["resolution"]["state"], "cancelled");
        assert_eq!(of(&items, "message").unwrap()["role"], "user");
        let state = rpc
            .call("claudeChat.state", json!({"sessionId":session}))
            .await
            .unwrap();
        assert_eq!(state["open"], json!([]));
        rpc.call("claudeChat.start", json!({"cwd":root,"resume":session}))
            .await
            .unwrap();
        rpc.call(
            "claudeChat.send",
            json!({"sessionId":session,"text":"again"}),
        )
        .await
        .unwrap();
    })
    .await
    .unwrap();
}
