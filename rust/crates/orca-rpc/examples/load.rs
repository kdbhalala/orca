//! Run next to the release stub. Uses 48 local connections and two paired sockets.
#[cfg(unix)]
#[tokio::main(worker_threads = 4)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt},
        net::UnixStream,
        sync::Barrier,
    };
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let mut child = Command::new(std::env::current_exe()?.with_file_name("stub"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("no stdout")?).lines();
    let meta: Value = serde_json::from_slice(&std::fs::read(lines.next().ok_or("no path")??)?)?;
    let device = lines.next().ok_or("no token")??;
    let barrier = Arc::new(Barrier::new(50));
    let mut tasks = tokio::task::JoinSet::new();
    let started = Instant::now();
    for i in 0..50 {
        let barrier = barrier.clone();
        let meta = meta.clone();
        let token = device.clone();
        tasks.spawn(async move {
            let mut samples = Vec::with_capacity(3000);
            let mut socket = None;
            let mut ws = None;
            let mut line = String::new();
            let mut req = json!({"id":"x","method":"status.get"});
            if i < 48 {
                socket = Some(tokio::io::BufReader::new(
                    UnixStream::connect(
                        meta["transports"][0]["endpoint"]
                            .as_str()
                            .ok_or("endpoint")?,
                    )
                    .await?,
                ));
                req["authToken"] = meta["authToken"].clone();
            } else {
                ws = Some(
                    connect_async(meta["transports"][1]["endpoint"].as_str().ok_or("ws")?)
                        .await?
                        .0,
                );
                req["deviceToken"] = json!(token);
            }
            let req = format!("{req}\n");
            barrier.wait().await;
            let start = Instant::now();
            for n in 0..3000 {
                let due = start + Duration::from_micros(n * 1000);
                while Instant::now() < due {
                    tokio::task::yield_now().await
                }
                let sent = Instant::now();
                let reply = if let Some(s) = socket.as_mut() {
                    s.get_mut().write_all(req.as_bytes()).await?;
                    line.clear();
                    s.read_line(&mut line).await?;
                    line.as_str()
                } else {
                    let s = ws.as_mut().ok_or("missing socket")?;
                    s.send(Message::text(req.clone())).await?;
                    line = s.next().await.ok_or("closed")??.into_text()?.to_string();
                    &line
                };
                if !reply.contains("\"ok\":true") {
                    return Err("request failed".into());
                }
                samples.push(sent.elapsed().as_micros());
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(samples)
        });
    }
    let mut all = vec![];
    while let Some(r) = tasks.join_next().await {
        all.extend(r?.map_err(|e| e.to_string())?)
    }
    all.sort_unstable();
    println!(
        "{} calls in {:?}, p99 {} us",
        all.len(),
        started.elapsed(),
        all[all.len() * 99 / 100 - 1]
    );
    drop(child.stdin.take());
    child.wait()?;
    Ok(())
}
#[cfg(windows)]
fn main() {}
