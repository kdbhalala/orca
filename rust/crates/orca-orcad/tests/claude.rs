#![cfg(unix)]
use orca_agents::claude::{Answer, Error, Event, Image, Launch, Mode, Session};
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};
use tokio::sync::mpsc::Receiver;
use uuid::Uuid;

fn isolated(cmd: &mut Command, root: &Path, case: &str) {
    let file = root.join("claude");
    std::fs::write(&file, include_bytes!("fake_claude.py")).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
    cmd.env_clear()
        .current_dir(root)
        .env("HOME", root)
        .env("PATH", root)
        .env("ZDOTDIR", root)
        .env("HISTFILE", root.join("history"))
        .env("ORCA_BACKGROUND_LAUNCH", "1")
        .env("ORCA_SKIP_LOGIN_SHELL_PATH", "1")
        .env("FAKE_SCENARIO", case);
}

fn scenario(case: &str) {
    if std::env::var("FAKE_SCENARIO").as_deref() == Ok(case) {
        let root = std::env::current_dir().unwrap();
        assert_eq!(std::env::var_os("PATH"), std::env::var_os("HOME"));
        assert_eq!(
            std::fs::read(root.join("claude")).unwrap(),
            include_bytes!("fake_claude.py")
        );
        assert!(std::env::var_os("ORCA_SKIP_LOGIN_SHELL_PATH").is_some());
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(45), exercise(case, &root))
                    .await
                    .unwrap()
            });
    }
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    isolated(&mut cmd, dir.path(), case);
    assert!(
        cmd.args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture"
        ])
        .status()
        .unwrap()
        .success(),
        "{case}"
    );
}

#[test]
fn permission_boundaries() {
    scenario("permissions")
}
#[test]
fn interrupt_open_tool() {
    scenario("interrupt")
}
#[test]
fn crash_during_turn() {
    scenario("crash")
}
#[test]
fn resume_and_send() {
    scenario("resume")
}
#[test]
fn stop_tree() {
    scenario("tree")
}

async fn event(rx: &mut Receiver<Event>) -> Event {
    rx.recv().await.unwrap()
}
async fn prompt(rx: &mut Receiver<Event>) -> Uuid {
    loop {
        match event(rx).await {
            Event::Request { key, .. } => return key,
            Event::Frame(_) => {}
            Event::Ended(r) => panic!("ended {r:?}"),
            _ => panic!("expected request"),
        }
    }
}
async fn lost(rx: &mut Receiver<Event>, id: Uuid) {
    assert!(matches!(event(rx).await,Event::NotAnswered(k) if k==id));
}
fn gone(root: &Path) {
    for pid in std::fs::read_to_string(root.join("pids"))
        .unwrap()
        .split_whitespace()
    {
        let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
        assert_eq!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
}

async fn exercise(case: &str, root: &Path) {
    let mut launch = Launch::new(root.to_owned());
    launch.resume = case == "resume";
    let res = Session::start(launch, env!("CARGO_BIN_EXE_orcad").into()).await;
    let (s, mut rx) = res.unwrap();
    assert!(matches!(event(&mut rx).await, Event::Frame(_)));
    if case == "tree" {
        s.close().await.unwrap();
        gone(root);
        return;
    }
    s.send(
        "test",
        &[Image {
            media_type: "image/png".into(),
            bytes: vec![1, 2],
        }],
        false,
    )
    .await
    .unwrap();
    if case == "resume" {
        s.set_model("new").await.unwrap();
        s.set_mode(Mode::AcceptEdits).await.unwrap();
        s.send("queue", &[], false).await.unwrap();
        s.send("steer", &[], true).await.unwrap();
        for _ in 0..2 {
            assert!(matches!(event(&mut rx).await, Event::Frame(_)));
        }
        s.send("steer", &[], true).await.unwrap();
    } else {
        let id = prompt(&mut rx).await;
        match case {
            "crash" => {
                let open = prompt(&mut rx).await;
                s.answer(id, Answer::Deny("no".into())).await.unwrap();
                let mut pending = vec![id, open];
                for _ in 0..2 {
                    let Event::NotAnswered(key) = event(&mut rx).await else {
                        panic!("missing unresolved request")
                    };
                    pending.retain(|p| *p != key);
                }
                assert!(pending.is_empty());
                assert!(matches!(
                    event(&mut rx).await,
                    Event::Ended(Err(Error::Closed))
                ));
                assert!(s.answer(id, Answer::Allow).await.is_err());
                return;
            }
            "interrupt" => {
                s.interrupt().await.unwrap();
                lost(&mut rx, id).await;
            }
            "permissions" => {
                assert_eq!(
                    s.answer(Uuid::new_v4(), Answer::Allow).await,
                    Err(Error::Expired)
                );
                s.answer(id, Answer::Allow).await.unwrap();
                assert_eq!(s.answer(id, Answer::Allow).await, Err(Error::Expired));
                s.answer(
                    prompt(&mut rx).await,
                    Answer::Change(json!({"command":"after"})),
                )
                .await
                .unwrap();
                s.answer(prompt(&mut rx).await, Answer::Deny("stop".into()))
                    .await
                    .unwrap();
                let q = prompt(&mut rx).await;
                assert_eq!(s.answer(q, Answer::Allow).await, Err(Error::Invalid));
                s.answer(q, Answer::Questions(json!({"Pick":"a","Many":["b","c"]})))
                    .await
                    .unwrap();
                let cancel = prompt(&mut rx).await;
                lost(&mut rx, cancel).await;
                assert_eq!(s.answer(cancel, Answer::Allow).await, Err(Error::Expired));
                assert!(matches!(event(&mut rx).await, Event::Oversized));
                let unanswered = prompt(&mut rx).await;
                s.interrupt().await.unwrap();
                lost(&mut rx, unanswered).await;
                assert_eq!(
                    s.answer(unanswered, Answer::Allow).await,
                    Err(Error::Expired)
                );
            }
            _ => panic!(),
        }
    }
    assert!(matches!(event(&mut rx).await,Event::Frame(v) if v["type"]=="result"));
    s.close().await.unwrap();
}

#[cfg(feature = "chat-fixture")]
#[test]
fn kill_daemon_with_detached_tool() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
        time::Instant,
    };
    let temp = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_orcad"));
    isolated(&mut cmd, temp.path(), "tree");
    let mut owner = cmd
        .args([
            "serve",
            "--json",
            "--no-pairing",
            "--port",
            "0",
            "--fixture-chats",
            "1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(owner.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.contains("orca_server_ready"));
    let command = Command::new("/bin/ps")
        .args(["-p", &owner.id().to_string(), "-o", "command="])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&command.stdout)
            .contains("orcad serve --json --no-pairing --port 0 --fixture-chats 1")
    );
    owner.kill().unwrap();
    owner.wait().unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    for pid in std::fs::read_to_string(temp.path().join("pids"))
        .unwrap()
        .split_whitespace()
    {
        let pid = nix::unistd::Pid::from_raw(pid.parse().unwrap());
        while nix::sys::signal::kill(pid, None).is_ok() {
            assert!(Instant::now() < until, "surviving process {pid}");
            std::thread::yield_now();
        }
    }
    gone(temp.path());
}
