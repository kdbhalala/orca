//! Integration tests against a local `sshd` started on a random port in a temp dir.
//! Skips with a clear message if `sshd` or `ssh-keygen` is unavailable.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orca_ssh::{
    ExecEvent, ExecOptions, HostKeyPolicy, HostKeyPromptRequest, HostKeyPromptResponse,
    HostKeyPrompter, HostKeyRecord, HostKeyStore, LocalForwardSpec, NoopCredentialPrompter,
    PtyRequest, SshClient, SshClientOptions, SshError, SshTarget, StoreOutcome, UploadFileOptions,
    WriteOptions,
};
use russh::ChannelMsg;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn find_bin(candidates: &[&str]) -> Option<PathBuf> {
    for c in candidates {
        let p = Path::new(c);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    None
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    l.local_addr().expect("local_addr").port()
}

fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "root".to_string())
}

struct TempSshd {
    _dir: tempfile::TempDir,
    port: u16,
    username: String,
    client_key: PathBuf,
    host_pub_key: String,
    known_hosts_match: PathBuf,
    known_hosts_mismatch: PathBuf,
    known_hosts_revoked: PathBuf,
    child: Child,
}

impl TempSshd {
    fn start() -> Option<Self> {
        let sshd = find_bin(&["/usr/sbin/sshd", "/usr/bin/sshd", "/opt/homebrew/sbin/sshd"]);
        let keygen = find_bin(&["/usr/bin/ssh-keygen", "/opt/homebrew/bin/ssh-keygen"]);
        let (Some(sshd), Some(keygen)) = (sshd, keygen) else {
            eprintln!("SKIP: sshd or ssh-keygen not available on this host");
            return None;
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();

        let host_key = root.join("ssh_host_ed25519_key");
        let other_host_key = root.join("other_host_ed25519_key");
        let client_key = root.join("id_ed25519");

        for key in [&host_key, &other_host_key, &client_key] {
            let status = Command::new(&keygen)
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(key)
                .status()
                .expect("run ssh-keygen");
            assert!(status.success(), "ssh-keygen failed for {}", key.display());
        }

        let client_pub = std::fs::read_to_string(root.join("id_ed25519.pub")).expect("read pub");
        let auth_keys = root.join("authorized_keys");
        std::fs::write(&auth_keys, client_pub).expect("write authorized_keys");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&auth_keys, std::fs::Permissions::from_mode(0o600));
            let _ = std::fs::set_permissions(&client_key, std::fs::Permissions::from_mode(0o600));
            let _ = std::fs::set_permissions(&host_key, std::fs::Permissions::from_mode(0o600));
        }

        let port = free_port();
        let host_pub_key =
            std::fs::read_to_string(root.join("ssh_host_ed25519_key.pub")).expect("host pub");
        let other_pub_key =
            std::fs::read_to_string(root.join("other_host_ed25519_key.pub")).expect("other pub");

        let host_fields: Vec<&str> = host_pub_key.split_whitespace().collect();
        let other_fields: Vec<&str> = other_pub_key.split_whitespace().collect();
        let kh_host = format!("[127.0.0.1]:{port}");

        let known_hosts_match = root.join("known_hosts_match");
        std::fs::write(
            &known_hosts_match,
            format!("{kh_host} {} {}\n", host_fields[0], host_fields[1]),
        )
        .expect("write known_hosts_match");

        let known_hosts_mismatch = root.join("known_hosts_mismatch");
        std::fs::write(
            &known_hosts_mismatch,
            format!("{kh_host} {} {}\n", other_fields[0], other_fields[1]),
        )
        .expect("write known_hosts_mismatch");

        let known_hosts_revoked = root.join("known_hosts_revoked");
        std::fs::write(
            &known_hosts_revoked,
            format!("@revoked {kh_host} {} {}\n", host_fields[0], host_fields[1]),
        )
        .expect("write known_hosts_revoked");

        let sftp_server = find_bin(&[
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ])
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "internal-sftp".to_string());

        let pid_file = root.join("sshd.pid");
        let config_path = root.join("sshd_config");
        let config = format!(
            "Port {port}\n\
             ListenAddress 127.0.0.1\n\
             HostKey {}\n\
             AuthorizedKeysFile {}\n\
             PidFile {}\n\
             PasswordAuthentication no\n\
             KbdInteractiveAuthentication no\n\
             PubkeyAuthentication yes\n\
             UsePAM no\n\
             StrictModes no\n\
             AllowTcpForwarding yes\n\
             Subsystem sftp {sftp_server}\n\
             LogLevel ERROR\n",
            host_key.display(),
            auth_keys.display(),
            pid_file.display(),
        );
        std::fs::write(&config_path, config).expect("write sshd_config");

        let mut child = Command::new(&sshd)
            .args(["-D", "-e", "-f"])
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sshd");

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("SKIP: local sshd did not start listening on 127.0.0.1:{port}");
            return None;
        }

        Some(Self {
            _dir: dir,
            port,
            username: current_username(),
            client_key,
            host_pub_key,
            known_hosts_match,
            known_hosts_mismatch,
            known_hosts_revoked,
            child,
        })
    }

    fn target(&self) -> SshTarget {
        let mut t = SshTarget::new("127.0.0.1", self.port, &self.username);
        t.identity_file = Some(self.client_key.to_string_lossy().into_owned());
        t.identity_agent = Some("none".to_string());
        t
    }

    fn base_options(&self, known_hosts: PathBuf) -> SshClientOptions {
        SshClientOptions {
            resolve_ssh_config: false,
            known_hosts_files: Some(vec![known_hosts]),
            include_agent: false,
            include_private_keys: true,
            ..Default::default()
        }
    }
}

impl Drop for TempSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct MemoryHostKeyStore {
    records: Mutex<Vec<HostKeyRecord>>,
}

impl HostKeyStore for MemoryHostKeyStore {
    fn lookup(&self, host: &str, port: u16, key_type: &str, key: &[u8]) -> StoreOutcome {
        let guard = self.records.lock().unwrap();
        let mut saw_any = false;
        let mut saw_same_type = false;
        for rec in guard.iter() {
            if rec.host == host && rec.port == port {
                if rec.key == key {
                    return StoreOutcome::Match;
                }
                saw_any = true;
                saw_same_type |= rec.key_type == key_type;
            }
        }
        if !saw_any {
            StoreOutcome::Unknown
        } else if saw_same_type {
            StoreOutcome::Mismatch
        } else {
            StoreOutcome::UnknownTypeKnownHost
        }
    }

    fn remember(&self, record: HostKeyRecord) -> orca_ssh::host_key::BoxFuture<'_, ()> {
        let mut guard = self.records.lock().unwrap();
        guard.push(record);
        Box::pin(async {})
    }
}

struct RecordingPrompter {
    response: HostKeyPromptResponse,
    calls: Mutex<Vec<HostKeyPromptRequest>>,
}

impl HostKeyPrompter for RecordingPrompter {
    fn prompt(
        &self,
        request: HostKeyPromptRequest,
    ) -> orca_ssh::host_key::BoxFuture<'_, HostKeyPromptResponse> {
        self.calls.lock().unwrap().push(request);
        let resp = self.response;
        Box::pin(async move { resp })
    }
}

#[tokio::test]
async fn host_key_policies_match_mismatch_revoked_and_prompt() {
    let Some(sshd) = TempSshd::start() else {
        return;
    };
    let target = sshd.target();
    let cred = Arc::new(NoopCredentialPrompter);

    // 1. Mismatch in known_hosts must reject with typed error.
    let opts = sshd.base_options(sshd.known_hosts_mismatch.clone());
    let err = SshClient::connect(
        &target,
        &opts,
        Arc::new(MemoryHostKeyStore::default()),
        Arc::new(RecordingPrompter {
            response: HostKeyPromptResponse::AcceptOnce,
            calls: Mutex::new(Vec::new()),
        }),
        cred.clone(),
    )
    .await
    .err()
    .expect("mismatch must fail");
    assert!(matches!(err, SshError::HostKeyVerification(_)), "{err:?}");

    // 2. Revoked key in known_hosts must reject even with StrictHostKeyChecking=no.
    let mut opts = sshd.base_options(sshd.known_hosts_revoked.clone());
    opts.strict_host_key_checking = Some("no".to_string());
    let err = SshClient::connect(
        &target,
        &opts,
        Arc::new(MemoryHostKeyStore::default()),
        Arc::new(RecordingPrompter {
            response: HostKeyPromptResponse::AcceptOnce,
            calls: Mutex::new(Vec::new()),
        }),
        cred.clone(),
    )
    .await
    .err()
    .expect("revoked must fail");
    assert!(matches!(err, SshError::HostKeyVerification(_)), "{err:?}");

    // 3. Unknown host with prompt enabled invokes HostKeyPrompter and records trust.
    let empty_kh = sshd._dir.path().join("empty_known_hosts");
    std::fs::write(&empty_kh, "").unwrap();
    let mut opts = sshd.base_options(empty_kh);
    opts.prompt_for_unknown_host_keys = true;
    opts.host_key_policy = HostKeyPolicy::Standard;
    let store = Arc::new(MemoryHostKeyStore::default());
    let prompter = Arc::new(RecordingPrompter {
        response: HostKeyPromptResponse::AcceptAndRemember,
        calls: Mutex::new(Vec::new()),
    });
    let client = SshClient::connect(&target, &opts, store.clone(), prompter.clone(), cred)
        .await
        .expect("prompt accept should connect");
    assert!(
        client
            .accepted_fingerprint()
            .unwrap()
            .starts_with("SHA256:")
    );
    assert_eq!(prompter.calls.lock().unwrap().len(), 1);
    assert_eq!(store.records.lock().unwrap().len(), 1);
    let _ = sshd.host_pub_key;
    client.close().await.expect("close");
}

#[tokio::test]
async fn exec_streaming_wrapped_pty_forward_and_sftp_roundtrip() {
    let Some(sshd) = TempSshd::start() else {
        return;
    };
    let target = sshd.target();
    let opts = sshd.base_options(sshd.known_hosts_match.clone());
    let client = SshClient::connect(
        &target,
        &opts,
        Arc::new(MemoryHostKeyStore::default()),
        Arc::new(RecordingPrompter {
            response: HostKeyPromptResponse::Reject,
            calls: Mutex::new(Vec::new()),
        }),
        Arc::new(NoopCredentialPrompter),
    )
    .await
    .expect("connect to local sshd");

    // Raw exec streaming stdout/stderr/exit status.
    let mut ch = client
        .exec(
            "echo out_line; echo err_line >&2; exit 7",
            ExecOptions::default(),
        )
        .await
        .expect("exec");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut exit_code = None;
    while let Some(ev) = ch.next_event().await {
        match ev {
            ExecEvent::Stdout(b) => out.extend_from_slice(&b),
            ExecEvent::Stderr(b) => err.extend_from_slice(&b),
            ExecEvent::Exit(s) => exit_code = s.code,
        }
    }
    assert!(String::from_utf8_lossy(&out).contains("out_line"));
    assert!(String::from_utf8_lossy(&err).contains("err_line"));
    assert_eq!(exit_code, Some(7));

    // Wrapped POSIX exec with special characters.
    let wrapped_out = client
        .exec_output(
            "printf '%s\\n' 'hello! world'",
            ExecOptions {
                wrap_command: true,
                compress_command: true,
                ..Default::default()
            },
        )
        .await
        .expect("wrapped exec");
    assert!(wrapped_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&wrapped_out.stdout),
        "hello! world\n"
    );

    // PTY shell channel + resize.
    let mut pty = client
        .open_shell(PtyRequest::default(), &[])
        .await
        .expect("open_shell");
    pty.resize(120, 40).await.expect("resize");
    pty.write(b"echo ORCA_PTY_OK\nexit\n")
        .await
        .expect("pty write");
    let mut pty_buf = Vec::new();
    let pty_read = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(msg) = pty.read().await {
            if let ChannelMsg::Data { data } = msg {
                pty_buf.extend_from_slice(&data);
                if String::from_utf8_lossy(&pty_buf).contains("ORCA_PTY_OK") {
                    break;
                }
            }
        }
    })
    .await;
    assert!(pty_read.is_ok(), "timed out reading PTY output");
    assert!(String::from_utf8_lossy(&pty_buf).contains("ORCA_PTY_OK"));
    let _ = pty.close().await;

    // Local port forwarding against an in-process echo server.
    let echo_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("echo listener");
    let echo_port = echo_listener.local_addr().unwrap().port();
    let echo_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = echo_listener.accept().await {
            let mut buf = [0u8; 64];
            if let Ok(n) = s.read(&mut buf).await {
                let _ = s.write_all(&buf[..n]).await;
            }
        }
    });
    let fwd = client
        .forward_local(LocalForwardSpec::loopback(0, "127.0.0.1", echo_port))
        .await
        .expect("forward_local");
    let mut fwd_stream = tokio::net::TcpStream::connect(fwd.local_addr())
        .await
        .expect("connect forwarded port");
    fwd_stream.write_all(b"ping-orca").await.unwrap();
    let mut reply = [0u8; 9];
    fwd_stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ping-orca");
    drop(fwd_stream);
    fwd.close().await;
    echo_task.abort();

    // SFTP operations.
    let sftp = client.sftp().await.expect("sftp");
    let remote_root = sshd._dir.path().join("sftp_remote");
    let remote_root_str = remote_root.to_string_lossy().into_owned();
    sftp.create_dir_all(&format!("{remote_root_str}/nested"))
        .await
        .expect("create_dir_all");
    let fpath = format!("{remote_root_str}/nested/hello.txt");
    sftp.write_string(&fpath, "hello")
        .await
        .expect("write_string");
    sftp.write_file(
        &fpath,
        b"-sftp",
        WriteOptions {
            append: true,
            exclusive: false,
        },
    )
    .await
    .expect("append");
    assert_eq!(sftp.read_file(&fpath).await.unwrap(), b"hello-sftp");
    let meta = sftp.metadata(&fpath).await.expect("metadata");
    assert_eq!(meta.size, Some(10));

    let local_src = sshd._dir.path().join("upload_dir");
    std::fs::create_dir_all(local_src.join("sub")).unwrap();
    std::fs::write(local_src.join("a.txt"), b"alpha").unwrap();
    std::fs::write(local_src.join("sub/b.txt"), b"bravo").unwrap();
    let remote_up = format!("{remote_root_str}/uploaded");
    sftp.upload_directory(&local_src, &remote_up, UploadFileOptions::default())
        .await
        .expect("upload_directory");
    assert_eq!(
        sftp.read_file(&format!("{remote_up}/sub/b.txt"))
            .await
            .unwrap(),
        b"bravo"
    );

    let dl_dest = sshd._dir.path().join("downloaded.txt");
    sftp.download_file(&fpath, &dl_dest)
        .await
        .expect("download_file");
    assert_eq!(std::fs::read(&dl_dest).unwrap(), b"hello-sftp");

    let entries = sftp.read_dir(&remote_up).await.expect("read_dir");
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["a.txt", "sub"]);

    sftp.remove_dir_all(&remote_root_str)
        .await
        .expect("remove_dir_all");
    assert!(!remote_root.exists());

    sftp.close().await.expect("sftp close");
    client.close().await.expect("client close");
}

#[cfg(unix)]
#[tokio::test]
async fn workspace_files_stay_inside_the_resolved_root() {
    use std::os::unix::fs::symlink;
    let Some(sshd) = TempSshd::start() else {
        return;
    };
    let options = sshd.base_options(sshd.known_hosts_match.clone());
    let client = SshClient::connect(
        &sshd.target(),
        &options,
        Arc::new(MemoryHostKeyStore::default()),
        Arc::new(RecordingPrompter {
            response: HostKeyPromptResponse::Reject,
            calls: Mutex::new(Vec::new()),
        }),
        Arc::new(NoopCredentialPrompter),
    )
    .await
    .expect("connect");
    let sftp = client.sftp().await.expect("sftp");

    let dir = tempfile::tempdir().expect("tempdir");
    let (root, sibling) = (dir.path().join("work"), dir.path().join("work2"));
    for folder in [root.join("real"), sibling.clone()] {
        std::fs::create_dir_all(&folder).expect("mkdir");
        std::fs::write(folder.join("doc"), "original").expect("write");
    }
    symlink(root.join("real"), root.join("inside")).expect("symlink");
    symlink(&sibling, root.join("outside")).expect("symlink");
    let text = |p: PathBuf| p.to_str().expect("utf8").to_owned();
    let root_path = text(root.clone());

    let escapes = [root.join("outside/doc"), sibling.join("doc")];
    for path in escapes.map(text) {
        assert!(sftp.read_workspace_file(&root_path, &path).await.is_err());
        let saved = sftp
            .replace_if_unchanged(&path, &root_path, b"original", b"changed")
            .await;
        assert!(saved.is_err());
    }
    assert_eq!(std::fs::read(sibling.join("doc")).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(&sibling).unwrap().count(), 1);

    let inside = text(root.join("inside/doc"));
    let read = sftp.read_workspace_file(&root_path, &inside).await;
    assert_eq!(read.expect("inside read"), b"original");
    for (expected, saved) in [(&b"stale"[..], false), (b"original", true)] {
        let result = sftp
            .replace_if_unchanged(&inside, &root_path, expected, b"changed")
            .await;
        assert_eq!(result.expect("inside save"), saved);
    }
    assert_eq!(std::fs::read(root.join("real/doc")).unwrap(), b"changed");
    assert_eq!(std::fs::read_dir(root.join("real")).unwrap().count(), 1);

    let large = std::fs::File::create(root.join("large")).expect("create");
    let large_path = text(root.join("large"));
    large.set_len(10_000_000).expect("size");
    let read = sftp.read_workspace_file(&root_path, &large_path).await;
    assert_eq!(read.expect("limit").len(), 10_000_000);
    large.set_len(10_000_001).expect("size");
    let read = sftp.read_workspace_file(&root_path, &large_path).await;
    assert!(read.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn managed_slot_survives_disconnect_and_rejected_handover() {
    use orca_ssh::managed_server::{Activation, Artifact, Platform, Policy, Update};
    use sha2::{Digest, Sha256};
    if Command::new("zstd").arg("--version").output().is_err() {
        eprintln!("SKIP: zstd unavailable");
        return;
    }
    let Some(sshd) = TempSshd::start() else {
        return;
    };
    let target = sshd.target();
    let opts = sshd.base_options(sshd.known_hosts_match.clone());
    let connect = || async {
        SshClient::connect(
            &target,
            &opts,
            Arc::new(MemoryHostKeyStore::default()),
            Arc::new(RecordingPrompter {
                response: HostKeyPromptResponse::Reject,
                calls: Mutex::new(Vec::new()),
            }),
            Arc::new(NoopCredentialPrompter),
        )
        .await
        .expect("connect to local sshd")
    };
    let client = connect().await;

    let dir = tempfile::Builder::new()
        .prefix("slot ' ")
        .tempdir()
        .unwrap();
    let active = dir.path().join("active");
    std::fs::write(&active, "old").unwrap();
    let sftp = client.sftp().await.unwrap();
    let partial = dir.path().join(".upload-interrupted.zst");
    sftp.write_file(
        partial.to_str().unwrap(),
        b"\x28\xb5",
        WriteOptions::default(),
    )
    .await
    .unwrap();
    client.close().await.unwrap();
    assert_eq!(std::fs::read_to_string(&active).unwrap(), "old");
    let client = connect().await;
    let mut update = Update {
        directory: dir.path().to_str().unwrap(),
        platform: Platform::Posix,
        activation: Activation::Live,
        automatic: false,
        policy: Policy::ManualOnly,
    };
    let binary = br#"#!/bin/sh
echo '{"type":"orca_server_ready"}'
exec sleep 15
"#;
    let path = dir.path().join("release.zst");
    Artifact::pack(&binary[..], std::fs::File::create(&path).unwrap()).unwrap();
    let artifact = Artifact::new(path, Sha256::digest(binary).into());
    assert!(update.install_remote(&client, &artifact).await.is_err());
    assert_eq!(std::fs::read_to_string(&active).unwrap(), "old");
    update.activation = Activation::Stopped;
    update.install_remote(&client, &artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(active).unwrap(), artifact.digest());
    client.close().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pasted_files_never_overwrite_and_failures_leave_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let Some(sshd) = TempSshd::start() else {
        return;
    };
    let client = SshClient::connect(
        &sshd.target(),
        &sshd.base_options(sshd.known_hosts_match.clone()),
        Arc::new(MemoryHostKeyStore::default()),
        Arc::new(RecordingPrompter {
            response: HostKeyPromptResponse::AcceptOnce,
            calls: Mutex::new(Vec::new()),
        }),
        Arc::new(NoopCredentialPrompter),
    )
    .await
    .expect("connect");
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("local");
    let work = dir.path().join("work");
    let drops = work.join(".orca/drops");
    std::fs::create_dir_all(&drops).unwrap();
    std::fs::create_dir_all(local.join("broken")).unwrap();
    std::fs::create_dir_all(local.join("linked")).unwrap();
    std::fs::write(local.join("a.txt"), "new").unwrap();
    std::fs::write(drops.join("a.txt"), "old").unwrap();
    std::fs::write(local.join("broken/1"), "ok").unwrap();
    std::fs::write(local.join("broken/2"), "no").unwrap();
    std::fs::set_permissions(local.join("broken/2"), std::fs::Permissions::from_mode(0o0)).unwrap();
    std::os::unix::fs::symlink(local.join("a.txt"), local.join("linked/out")).unwrap();

    let sftp = client.sftp().await.expect("sftp");
    let sources = ["a.txt", "broken", "linked"].map(|name| local.join(name));
    let report = sftp
        .upload_drop(work.to_str().unwrap(), &sources)
        .await
        .expect("upload");

    assert_eq!(std::fs::read_to_string(drops.join("a.txt")).unwrap(), "old");
    assert_eq!(
        std::fs::read_to_string(drops.join("a copy.txt")).unwrap(),
        "new"
    );
    assert_eq!(report.paths.len(), 1);
    assert_eq!((report.symlinks, report.failed.len()), (1, 1));
    assert!(!drops.join("broken").exists());
    assert!(!drops.join("linked").exists());
    let mode = std::fs::metadata(&drops).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let (trap, outside) = (dir.path().join("trap"), dir.path().join("outside"));
    std::fs::create_dir_all(&trap).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, trap.join(".orca")).unwrap();
    let refused = sftp.upload_drop(trap.to_str().unwrap(), &sources).await;
    assert!(refused.is_err() && std::fs::read_dir(&outside).unwrap().next().is_none());
    client.close().await.expect("close");
}
