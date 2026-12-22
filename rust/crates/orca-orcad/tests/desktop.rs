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

struct Guard(PathBuf);
impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(c) = Client::discover(&self.0) {
            let args = std::process::Command::new("ps")
                .args(["-ww", "-p", &c.pid.to_string(), "-o", "command="])
                .output()
                .unwrap();
            let cmd = String::from_utf8_lossy(&args.stdout);
            if cmd.contains(env!("CARGO_BIN_EXE_orcad")) && cmd.contains(self.0.to_str().unwrap()) {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(c.pid as i32),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
        }
    }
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
