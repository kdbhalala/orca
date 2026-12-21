//! Integration tests for streaming RPC over WebSocket and cleanup on disconnect.

use futures_util::{SinkExt, StreamExt};
use orca_rpc::{Caller, Dispatch, MemoryRegistry, RpcError, Scope, Server};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

struct Stub {
    closed: Arc<AtomicUsize>,
}

impl Dispatch for Stub {
    async fn call(&self, method: &str, _params: Value, _caller: Caller) -> Result<Value, RpcError> {
        match method {
            "host.platform" => Ok(json!({"platform": "test"})),
            _ => Err(RpcError::new("method_not_found", method)),
        }
    }

    async fn subscribe(
        &self,
        method: &str,
        _params: Value,
        _caller: Caller,
        _connection_id: &str,
        _request_id: &str,
    ) -> Result<mpsc::Receiver<Value>, RpcError> {
        match method {
            "runtime.clientEvents.subscribe" => {
                let (tx, rx) = mpsc::channel(4);
                tokio::spawn(async move {
                    let _ = tx
                        .send(json!({"type": "ready", "subscriptionId": "sub-1"}))
                        .await;
                    let _ = tx.send(json!({"type": "event", "seq": 1})).await;
                });
                Ok(rx)
            }
            "terminal.subscribe" => {
                let (tx, rx) = mpsc::channel(4);
                tokio::spawn(async move {
                    let _ = tx.send(json!({"type": "scrollback", "lines": []})).await;
                    tx.closed().await;
                });
                Ok(rx)
            }
            _ => Err(RpcError::new("method_not_supported", method)),
        }
    }

    fn on_connection_closed(&self, _connection_id: &str) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_streams_frames_emits_end_and_cleans_up_on_disconnect() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let devices = Arc::new(MemoryRegistry::default());
    let (_dev, token) = devices.pair(Scope::Mobile).expect("pair");
    let closed = Arc::new(AtomicUsize::new(0));
    let _server = Server::start(
        tmp.path(),
        "stream-rt".into(),
        Some(0),
        Stub {
            closed: closed.clone(),
        },
        devices,
    )
    .await
    .expect("start");
    let meta: Value =
        serde_json::from_slice(&std::fs::read(tmp.path().join("orca-runtime.json")).expect("meta"))
            .expect("json");
    let ws_url = meta["transports"]
        .as_array()
        .expect("transports")
        .iter()
        .find(|t| t["kind"] == "websocket")
        .and_then(|t| t["endpoint"].as_str())
        .expect("ws endpoint");

    let (mut ws, _) = connect_async(ws_url).await.expect("connect");
    ws.send(Message::text(
        json!({
            "id": "s1",
            "deviceToken": token,
            "method": "runtime.clientEvents.subscribe",
            "params": {}
        })
        .to_string(),
    ))
    .await
    .expect("send");

    let mut seen = Vec::new();
    for _ in 0..3 {
        let msg = ws.next().await.expect("frame").expect("ok");
        let v: Value = serde_json::from_str(msg.to_text().expect("text")).expect("json");
        assert_eq!(v["id"], "s1");
        assert_eq!(v["ok"], true);
        assert_eq!(v["streaming"], true);
        assert_eq!(v["_meta"]["runtimeId"], "stream-rt");
        seen.push(v["result"]["type"].as_str().unwrap_or_default().to_owned());
    }
    assert_eq!(seen, vec!["ready", "event", "end"]);

    // Verify unary calls still work alongside an open stream.
    ws.send(Message::text(
        json!({
            "id": "s2",
            "deviceToken": token,
            "method": "terminal.subscribe",
            "params": {"terminal": "terminal-1"}
        })
        .to_string(),
    ))
    .await
    .expect("send term sub");
    let first: Value = serde_json::from_str(
        ws.next()
            .await
            .expect("frame")
            .expect("ok")
            .to_text()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(first["result"]["type"], "scrollback");

    ws.send(Message::text(
        json!({
            "id": "u1",
            "deviceToken": token,
            "method": "host.platform",
            "params": null
        })
        .to_string(),
    ))
    .await
    .expect("send unary");
    let unary: Value = serde_json::from_str(
        ws.next()
            .await
            .expect("frame")
            .expect("ok")
            .to_text()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(unary["id"], "u1");
    assert_eq!(unary["result"]["platform"], "test");

    drop(ws);
    for _ in 0..50 {
        if closed.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(closed.load(Ordering::SeqCst), 1);
}
