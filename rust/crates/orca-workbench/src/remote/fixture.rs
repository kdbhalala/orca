use super::*;
use russh::{
    Channel, ChannelId,
    keys::{Algorithm, PrivateKey},
    server::{self, Msg, Session},
};
use russh_sftp::protocol::{
    File, FileAttributes, Handle, Name, SftpHandle, SftpString, Status, StatusCode,
};
use std::collections::HashMap;

struct Password;
impl CredentialPrompter for Password {
    fn prompt_password(
        &self,
        _: &str,
        _: &str,
    ) -> orca_ssh::host_key::BoxFuture<'_, Option<String>> {
        Box::pin(async { Some("fixture".into()) })
    }
}
#[derive(Default)]
struct Server(HashMap<ChannelId, Channel<Msg>>);
impl server::Handler for Server {
    type Error = russh::Error;
    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        c: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.0.insert(c.id(), c);
        reply.accept().await;
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        let chan = self.0.remove(&id).unwrap();
        s.channel_success(id)?;
        russh_sftp::server::run(chan.into_stream(), Directory(false)).await;
        Ok(())
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        s.channel_success(id)
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = std::str::from_utf8(data).unwrap();
        assert!(cmd.starts_with("exec /bin/sh -c "));
        if cmd.contains("ORCA_MARKER") {
            assert!(cmd.contains(r"\0134\0047\0134\0047\0047; echo ORCA_MARKER"));
        }
        s.channel_success(id)?;
        if cmd.contains("exec \"$SHELL\"") {
            assert_eq!(
                cmd,
                wrap_remote_command_for_posix_shell(r#"cd '/topic' && exec "$SHELL" -i"#, false)
            );
            s.data(id, "fixture-ready")?;
            return Ok(());
        }
        if cmd.contains("git --literal-pathspecs add --") {
            assert!(cmd.contains("ORCA_MARKER"));
        } else if cmd.contains("rev-parse") {
            s.data(id, "a".repeat(40))?;
        } else if cmd.contains("status --porcelain") {
            s.data(id, "? demo.txt\0")?;
        } else {
            assert!(cmd.contains("test -r .") || cmd.contains("worktree add -b \\0047topic\\0047"));
        }
        s.exit_status_request(id, 0)?;
        s.eof(id)?;
        s.close(id)
    }
}
struct Directory(bool);
impl russh_sftp::server::Handler for Directory {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }
    async fn readdir(&mut self, id: u32, _: SftpHandle) -> Result<Name, StatusCode> {
        if self.0 {
            return Err(StatusCode::Eof);
        }
        self.0 = true;
        Ok(Name {
            id,
            files: vec![File::new("demo.txt", FileAttributes::dummy())],
        })
    }
    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
}

#[tokio::test]
async fn only_pinned_server_can_open_remote_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let pin = |k: &PrivateKey| {
        format!(
            "[127.0.0.1]:{port} {}\n",
            k.public_key().to_openssh().unwrap()
        )
    };
    let good = pin(&key);
    let bad = pin(&PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap());
    let config = Arc::new(server::Config {
        keys: vec![key],
        auth_rejection_time: std::time::Duration::ZERO,
        ..Default::default()
    });
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let config = config.clone();
            tokio::spawn(async move {
                if let Ok(s) = server::run_stream(config, socket, Server::default()).await {
                    let _ = s.await;
                }
            });
        }
    });
    let mut target = SshTarget::new("127.0.0.1", port, "fixture");
    target.identity_file_none = true;
    let opts = SshClientOptions {
        resolve_ssh_config: false,
        known_hosts_files: Some(vec![known.clone()]),
        include_agent: false,
        include_private_keys: false,
        ..orca_ssh::preflight::options()
    };
    let login = || {
        SshClient::connect(
            &target,
            &opts,
            Arc::new(NoopHostKeyStore),
            Arc::new(RejectUnknownPrompter),
            Arc::new(Password),
        )
    };
    for rejected in [String::new(), bad] {
        std::fs::write(&known, rejected).unwrap();
        assert!(matches!(
            login().await,
            Err(SshError::HostKeyVerification(_))
        ));
    }
    std::fs::write(known, good).unwrap();
    let client = login().await.unwrap();
    panel(
        &client,
        "cd /repo &&",
        Request::Git(
            ScAction::StageFile(r"file\'; echo ORCA_MARKER; #".into()),
            String::new(),
            false,
        ),
        true,
    )
    .await
    .unwrap();
    let folder = save(&client, temp.path(), "build", "/demo", None)
        .await
        .unwrap();
    assert_eq!(folder.host_kind, HostKind::Ssh);
    let ws = save(
        &client,
        temp.path(),
        "build",
        "/repo",
        Some(("main", "topic")),
    )
    .await
    .unwrap();
    assert_eq!(ws.path.as_deref(), Some("/topic"));
    let (_w, input) = mpsc::unbounded_channel();
    let (_s, size) = mpsc::unbounded_channel();
    let (req, requests) = mpsc::unbounded_channel();
    let (tx, mut rx) = mpsc::channel(8);
    req.send(Request::Files("/topic".into())).unwrap();
    req.send(Request::Git(ScAction::Refresh, String::new(), false))
        .unwrap();
    let task = tokio::spawn(serve(
        Arc::new(client),
        "/topic".into(),
        true,
        input,
        size,
        requests,
        tx,
    ));
    let mut seen = 0;
    for _ in 0..3 {
        match tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::Output(b) => {
                assert_eq!(b, b"fixture-ready");
                seen |= 1
            }
            Event::Files(_, f) => {
                assert_eq!(f[0].name, "demo.txt");
                seen |= 2
            }
            Event::Git(g, _) => {
                assert_eq!(g.entries[0].path, "demo.txt");
                seen |= 4
            }
            Event::Error(e) => panic!("{e}"),
        }
    }
    assert_eq!(seen, 7);
    drop(req);
    task.await.unwrap().unwrap();
}
