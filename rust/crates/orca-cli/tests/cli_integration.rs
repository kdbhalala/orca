//! Integration tests for `orca` CLI (T80): spec tree, errors, offline status, and Unix socket RPC.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use serde_json::{Value, json};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ponytail: Unix socket paths are capped near 104 bytes (SUN_LEN), and macOS TMPDIR is longer.
fn short_socket_dir() -> TempDir {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from("/tmp").join(format!("orca-sock-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create socket dir");
    TempDir(dir)
}

fn orca_bin() -> &'static str {
    env!("CARGO_BIN_EXE_orca")
}

#[test]
fn offline_status_json_and_text_exit_codes() {
    let dir = TempDir::new("orca-cli-offline");

    let json_out = Command::new(orca_bin())
        .args(["status", "--json"])
        .env("ORCA_USER_DATA_PATH", &dir.0)
        .output()
        .expect("run orca status --json");
    assert_eq!(json_out.status.code(), Some(0));
    let v: Value = serde_json::from_slice(&json_out.stdout).expect("valid json");
    assert_eq!(v["ok"], true);
    assert_eq!(v["result"]["runtime"]["state"], "not_running");
    assert_eq!(v["result"]["runtime"]["reachable"], false);
    assert_eq!(v["result"]["app"]["running"], false);

    let text_out = Command::new(orca_bin())
        .args(["status"])
        .env("ORCA_USER_DATA_PATH", &dir.0)
        .output()
        .expect("run orca status");
    assert_eq!(text_out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("appRunning: false"));
    assert!(stdout.contains("runtimeState: not_running"));
}

#[test]
fn unimplemented_and_unknown_commands_match_contract() {
    let unsupported = Command::new(orca_bin())
        .args(["linear", "list", "--json"])
        .output()
        .expect("run unsupported command");
    assert_eq!(unsupported.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&unsupported.stdout).expect("valid json");
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "method_not_supported");
    assert_eq!(
        v["error"]["message"],
        "Not supported in this build: linear list"
    );

    let unsupported_text = Command::new(orca_bin())
        .args(["linear", "list"])
        .output()
        .expect("run unsupported text");
    assert_eq!(unsupported_text.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&unsupported_text.stderr)
            .contains("Not supported in this build: linear list")
    );

    let unknown = Command::new(orca_bin())
        .args(["does-not-exist", "--json"])
        .output()
        .expect("run unknown command");
    assert_eq!(unknown.status.code(), Some(1));
    let u: Value = serde_json::from_slice(&unknown.stdout).expect("valid json");
    assert_eq!(u["ok"], false);
    assert_eq!(u["error"]["code"], "invalid_argument");
    assert!(
        u["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Unknown command")
    );
}

#[test]
fn end_to_end_unix_socket_rpc_commands_and_keepalive() {
    let dir = TempDir::new("orca-cli-rpc");
    let sock_dir = short_socket_dir();
    let sock_path = sock_dir.0.join("o-test.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind unix socket");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();

    let server = thread::spawn(move || {
        for stream in listener.incoming() {
            if stop_srv.load(Ordering::Acquire) {
                break;
            }
            let Ok(stream) = stream else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let req: Value = serde_json::from_str(&line).expect("req json");
            assert_eq!(req["authToken"], "secret-token");
            let id = req["id"].as_str().expect("id");
            let method = req["method"].as_str().expect("method");
            let result = match method {
                "status.get" => json!({
                    "runtimeId": "rt-test",
                    "graphStatus": "ready",
                    "appVersion": "0.1.0",
                    "capabilities": []
                }),
                "terminal.list" => json!({
                    "terminals": [{ "handle": "terminal-1", "connected": true, "writable": true }],
                    "totalCount": 1,
                    "truncated": false
                }),
                "terminal.create" => json!({
                    "terminal": { "handle": "terminal-2", "title": "zsh" }
                }),
                "terminal.send" => json!({
                    "send": { "accepted": true, "handle": "terminal-2", "bytesWritten": 5 }
                }),
                "terminal.read" => json!({
                    "terminal": {
                        "handle": "terminal-2",
                        "status": "running",
                        "tail": ["hello"],
                        "truncated": false,
                        "nextCursor": null
                    }
                }),
                "worktree.list" => json!({
                    "worktrees": [{ "id": "wt-1", "branch": "main", "path": "/repo", "displayName": "main" }],
                    "totalCount": 1,
                    "truncated": false
                }),
                "repo.list" => json!({
                    "repos": [{ "id": "repo-1", "displayName": "orca", "path": "/repo" }]
                }),
                _ => json!({}),
            };
            let mut writer = stream;
            // Send a keepalive frame first to confirm client skips it cleanly.
            writeln!(writer, "{{\"_keepalive\":true}}").expect("keepalive");
            let reply = json!({
                "id": id,
                "ok": true,
                "result": result,
                "_meta": { "runtimeId": "rt-test" }
            });
            writeln!(writer, "{reply}").expect("reply");
            let _ = writer.flush();
        }
    });

    let meta = json!({
        "runtimeId": "rt-test",
        "pid": std::process::id(),
        "transports": [{ "kind": "unix", "endpoint": sock_path }],
        "authToken": "secret-token",
        "startedAt": 1
    });
    std::fs::write(dir.0.join("orca-runtime.json"), meta.to_string()).expect("write metadata");

    let run = |args: &[&str]| -> Value {
        let out = Command::new(orca_bin())
            .args(args)
            .env("ORCA_USER_DATA_PATH", &dir.0)
            .output()
            .expect("run orca");
        assert_eq!(
            out.status.code(),
            Some(0),
            "cmd {args:?} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("json output")
    };

    let status = run(&["status", "--json"]);
    assert_eq!(status["result"]["runtime"]["state"], "ready");
    assert_eq!(status["result"]["runtime"]["runtimeId"], "rt-test");

    let tlist = run(&["terminal", "list", "--json"]);
    assert_eq!(tlist["result"]["terminals"][0]["handle"], "terminal-1");

    let tcreate = run(&["terminal", "create", "--json"]);
    assert_eq!(tcreate["result"]["terminal"]["handle"], "terminal-2");

    let tsend = run(&[
        "terminal",
        "send",
        "--terminal",
        "terminal-2",
        "--text",
        "echo hi",
        "--enter",
        "--json",
    ]);
    assert_eq!(tsend["result"]["send"]["accepted"], true);

    let tread = run(&["terminal", "read", "--terminal", "terminal-2", "--json"]);
    assert_eq!(tread["result"]["terminal"]["tail"][0], "hello");

    let wt = run(&["worktree", "list", "--json"]);
    assert_eq!(wt["result"]["worktrees"][0]["id"], "wt-1");

    let repos = run(&["repo", "list", "--json"]);
    assert_eq!(repos["result"]["repos"][0]["id"], "repo-1");

    // Mutually exclusive --screen and --cursor must fail before RPC.
    let bad = Command::new(orca_bin())
        .args([
            "terminal",
            "read",
            "--terminal",
            "terminal-2",
            "--screen",
            "--cursor",
            "1",
            "--json",
        ])
        .env("ORCA_USER_DATA_PATH", &dir.0)
        .output()
        .expect("run bad read");
    assert_eq!(bad.status.code(), Some(1));

    stop.store(true, Ordering::Release);
    let _ = std::os::unix::net::UnixStream::connect(&sock_path);
    let _ = server.join();
}
