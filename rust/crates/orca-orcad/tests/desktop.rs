#![cfg(unix)]
use orca_rpc::{
    desktop::{self, Opcode, terminal_stream},
    local_client::Client,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{Duration, timeout},
};

/// Kills every process started for this temp root, including one that never became ready.
struct Guard(PathBuf);
impl Drop for Guard {
    fn drop(&mut self) {
        for pid in daemons(&self.0) {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}
/// The root is unique to one test, so its `--data-dir` argument identifies our processes.
fn daemons(root: &Path) -> Vec<i32> {
    let Ok(ps) = std::process::Command::new("ps")
        .args(["-axww", "-o", "pid=,command="])
        .output()
    else {
        return Vec::new();
    };
    let ours = format!(
        " serve --desktop --no-pairing --json --data-dir {}",
        root.display()
    );
    String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter(|line| line.ends_with(&ours))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}
/// An orcad stand-in that runs `body`.
fn script(root: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("orcad-stand-in");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[tokio::test]
async fn a_slow_first_launch_is_waited_for_and_a_dead_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _guard = Guard(root.to_owned());
    let dead = script(root, "exit 3");
    let begun = std::time::Instant::now();
    let error = Client::ensure(root, &dead).await.err().unwrap();
    assert!(error.to_string().contains("exited"), "{error}");
    assert!(begun.elapsed() < Duration::from_secs(5));
    let real = env!("CARGO_BIN_EXE_orcad");
    let slow = script(root, &format!("sleep 4\nexec '{real}' \"$@\""));
    let client = Client::ensure(root, &slow).await.unwrap();
    assert_eq!(daemons(root), [client.pid as i32]);
}

#[tokio::test]
async fn desktop_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let guard = Guard(root.to_owned());
    let exe = Path::new(env!("CARGO_BIN_EXE_orcad"));
    let (a, b) = tokio::join!(Client::ensure(root, exe), Client::ensure(root, exe));
    let c = a.unwrap();
    assert_eq!(c.instance, b.unwrap().instance);
    assert!(!orca_state::profile_state_db_file(root, "default").exists());
    let (resp,s)=c.open(json!({"options":{"shell_path":"/bin/sh","shell_args":["-i"],"cwd":root,"env":{"HOME":root,"HISTFILE":root.join("history"),"ZDOTDIR":root},"cols":80,"rows":24}})).await.unwrap();
    drop(s);
    let p = json!({"session":resp["session"]});
    let v: Value =
        serde_json::from_slice(&std::fs::read(root.join("orca-runtime.json")).unwrap()).unwrap();
    let mut socket = UnixStream::connect(v["transports"][0]["endpoint"].as_str().unwrap())
        .await
        .unwrap();
    let mut buf=json!({"id":"1","authToken":v["authToken"],"method":desktop::METHOD,"params":{"runtimeId":c.instance,"protocol":desktop::VERSION,"session":resp["session"]}}).to_string().into_bytes();
    buf.push(b'\n');
    desktop::send(&mut buf, Opcode::Input, 0, b"printf 'SAVED%s\\n' SCREEN\n")
        .await
        .unwrap();
    socket.write_all(&buf).await.unwrap();
    let mut stream = BufReader::new(socket);
    stream.read_line(&mut String::new()).await.unwrap();
    timeout(Duration::from_secs(5), async {
        let mut output = Vec::new();
        while !output.windows(11).any(|w| w == b"SAVEDSCREEN") {
            desktop::read(&mut stream, &mut buf).await.unwrap();
            output.extend_from_slice(terminal_stream::decode(&buf).unwrap().payload);
        }
        stream.write_u32(desktop::LIMIT as u32 + 1).await.unwrap();
        let _ = stream.read_to_end(&mut vec![]).await;
        let (r, mut attached) = c.open(p).await.unwrap();
        assert_eq!(r["pid"], resp["pid"]);
        let mut screen = vec![];
        loop {
            desktop::read(&mut attached, &mut buf).await.unwrap();
            let f = terminal_stream::decode(&buf).unwrap();
            if f.opcode == Opcode::SnapshotEnd {
                break;
            }
            screen.extend_from_slice(f.payload);
        }
        assert!(screen.windows(11).any(|w| w == b"SAVEDSCREEN"));
        drop(guard);
        assert!(desktop::read(&mut attached, &mut buf).await.is_err());
    })
    .await
    .unwrap();
}

async fn request(meta: &Value, method: &str, params: Value) -> Value {
    let mut stream = BufReader::new(
        UnixStream::connect(meta["transports"][0]["endpoint"].as_str().unwrap())
            .await
            .unwrap(),
    );
    let line = json!({"id":"test","authToken":meta["authToken"],"method":method,"params":params});
    stream
        .write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    let mut reply = String::new();
    stream.read_line(&mut reply).await.unwrap();
    let v: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(v["ok"], true);
    v["result"].clone()
}
fn fixture_signal(root: &Path, c: &Client, signal: nix::sys::signal::Signal) {
    let pid = c.pid;
    let args = std::process::Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output()
        .unwrap();
    let cmd = String::from_utf8_lossy(&args.stdout);
    assert_eq!(
        cmd.trim(),
        format!(
            "{} serve --desktop --no-pairing --json --data-dir {}",
            env!("CARGO_BIN_EXE_orcad"),
            root.display()
        )
    );
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), signal).unwrap();
}
#[tokio::test]
async fn abandoned_create_and_desktop_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _guard = Guard(root.to_owned());
    let c = Client::ensure(root, Path::new(env!("CARGO_BIN_EXE_orcad")))
        .await
        .unwrap();
    let meta: Value =
        serde_json::from_slice(&std::fs::read(root.join("orca-runtime.json")).unwrap()).unwrap();
    let env = json!({"HOME":root,"ZDOTDIR":root,"HISTFILE":root.join("history")});
    let opts = json!({"shell_path":"/bin/sh","shell_args":["-i"],"cwd":root,"env":env,"cols":40,"rows":24});
    // Disconnect after receiving the JSON reply without accepting ownership.
    request(
        &meta,
        desktop::METHOD,
        json!({"runtimeId":c.instance,"protocol":desktop::VERSION,"options":opts}),
    )
    .await;
    timeout(Duration::from_secs(5), async {
        while request(&meta, "terminal.list", json!({})).await["totalCount"] != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let cli = request(&meta, "terminal.create", json!({"cwd":root,"env":env})).await;
    let (keep, _stream) = c.open(json!({"options":opts})).await.unwrap();
    let (lost, mut stream) = c.open(json!({"options":opts})).await.unwrap();
    desktop::read(&mut stream, &mut vec![]).await.unwrap();
    drop(stream);
    c.open(json!({"keepDesktop":[keep["session"]]}))
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let list = request(&meta, "terminal.list", json!({})).await;
            if list["totalCount"] == 2 {
                assert_eq!(list["terminals"][0]["handle"], cli["terminal"]["handle"]);
                assert_eq!(
                    list["terminals"][1]["handle"],
                    format!("terminal-{}", keep["session"])
                );
                assert!(c.open(json!({"session":lost["session"]})).await.is_err());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn stopped_daemon_has_one_shared_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _guard = Guard(root.to_owned());
    let c = Client::ensure(root, Path::new(env!("CARGO_BIN_EXE_orcad")))
        .await
        .unwrap();
    fixture_signal(root, &c, nix::sys::signal::Signal::SIGSTOP);
    let result = timeout(Duration::from_secs(3), async {
        for id in 1..=20 {
            assert_eq!(
                c.open(json!({"session":id})).await.err().unwrap().kind(),
                std::io::ErrorKind::TimedOut
            );
        }
    })
    .await;
    fixture_signal(root, &c, nix::sys::signal::Signal::SIGCONT);
    result.unwrap();
    assert!(c.timed_out());
}

#[tokio::test]
async fn settings_round_trip_keeps_unknown_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _guard = Guard(root.to_owned());
    let c = Client::ensure(root, Path::new(env!("CARGO_BIN_EXE_orcad")))
        .await
        .unwrap();
    let (_, mut ticks) = c.open(json!({"watchSettings":true})).await.unwrap();
    c.call(
        "settings.update",
        json!({"fromANewerApp":{"a":[1]},"theme":"dark"}),
    )
    .await
    .unwrap();
    timeout(Duration::from_secs(5), ticks.read_exact(&mut [0]))
        .await
        .unwrap()
        .unwrap();
    c.call("settings.update", json!({"theme":"light"}))
        .await
        .unwrap();
    let got = c.call("settings.get", json!({})).await.unwrap();
    assert_eq!(got["settings"]["theme"], "light");
    assert_eq!(got["settings"]["fromANewerApp"], json!({"a":[1]}));
    assert!(orca_state::profile_state_db_file(root, "default").exists());
}
