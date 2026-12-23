use futures_util::{SinkExt, StreamExt};
use orca_rpc::*;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_tungstenite::tungstenite::Message;

struct Echo;
impl Dispatch for Echo {
    async fn call(&self, _: &str, p: Value, _: Caller) -> Result<Value, RpcError> {
        Ok(p)
    }
}
#[tokio::test]
async fn paired_identity_cannot_change_or_survive_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let devices = Arc::new(MemoryRegistry::default());
    let (device, t) = devices.pair(Scope::Mobile).unwrap();
    let (_, other) = devices.pair(Scope::Mobile).unwrap();
    let _server = Server::start(dir.path(), "fixture".into(), Some(0), Echo, devices.clone())
        .await
        .unwrap();
    let meta: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("orca-runtime.json")).unwrap())
            .unwrap();
    let (mut ws, _) =
        tokio_tungstenite::connect_async(meta["transports"][1]["endpoint"].as_str().unwrap())
            .await
            .unwrap();
    for (token, method, code) in [
        (&t, "status.get", ""),
        (&other, "status.get", "unauthorized"),
        (&t, "accounts.addClaudeFromConfigDir", "forbidden"),
        (&t, "status.get", "unauthorized"),
    ] {
        ws.send(Message::text(
            json!({"id":"i","method":method,"deviceToken":token,"caller":"desktop"}).to_string(),
        ))
        .await
        .unwrap();
        let v: Value =
            serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(v["ok"], code.is_empty());
        assert_eq!(v["error"]["code"].as_str().unwrap_or_default(), code);
        if code == "forbidden" {
            devices.revoke(&device.id).unwrap();
        }
    }
}
#[cfg(unix)]
#[tokio::test]
async fn local_frames_require_bearer_and_reject_overflow() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let _server = Server::start(
        dir.path(),
        "fixture".into(),
        None,
        Echo,
        Arc::new(MemoryRegistry::default()),
    )
    .await
    .unwrap();
    let path = dir.path().join("orca-runtime.json");
    let meta: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let endpoint = meta["transports"][0]["endpoint"].as_str().unwrap();
    for p in [path.as_path(), std::path::Path::new(endpoint)] {
        assert_eq!(
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let (r, mut w) = tokio::net::UnixStream::connect(endpoint)
        .await
        .unwrap()
        .into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"\n{\n{\"id\":\"a\",\"method\":\"status.get\",\"authToken\":\"bad\"}\n")
        .await
        .unwrap();
    for (id, code, message) in [
        ("unknown", "bad_request", "Invalid JSON request"),
        ("a", "unauthorized", "Invalid auth token"),
    ] {
        let reply: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(
            reply,
            json!({"id":id,"ok":false,"error":{"code":code,"message":message},"_meta":{"runtimeId":"fixture"}})
        );
    }
    w.write_all(&vec![b'x'; 1048577]).await.unwrap();
    assert!(
        lines
            .next_line()
            .await
            .unwrap()
            .unwrap()
            .contains("request_too_large")
    );
    assert!(lines.next_line().await.unwrap().is_none());
}

#[tokio::test]
async fn claude_chat_is_refused_to_mobile_devices() {
    let dir = tempfile::tempdir().unwrap();
    let devices = Arc::new(MemoryRegistry::default());
    let (_, mobile) = devices.pair(Scope::Mobile).unwrap();
    let scope = Scope::Runtime {
        desktop_control: false,
    };
    let (_, runtime) = devices.pair(scope).unwrap();
    let _server = Server::start(dir.path(), "fixture".into(), Some(0), Echo, devices)
        .await
        .unwrap();
    let meta: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("orca-runtime.json")).unwrap())
            .unwrap();
    for (token, allowed) in [(mobile, false), (runtime, true)] {
        let url = meta["transports"][1]["endpoint"].as_str().unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        for method in ["claudeChat.start", "claudeChat.answer", "claudeChat.list"] {
            let request = json!({"id":"i","method":method,"deviceToken":token});
            ws.send(Message::text(request.to_string())).await.unwrap();
            let v: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(v["ok"], allowed, "{method}");
        }
    }
}
