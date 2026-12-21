use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{Instant, interval_at, timeout},
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
pub async fn serve<D: Dispatch>(listener: TcpListener, state: Arc<State<D>>) {
    let mut clients = JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        while clients.try_join_next().is_some() {}
        if clients.len() < 128 {
            clients.spawn(connection(stream, state.clone()));
        }
    }
}
async fn connection<D: Dispatch>(stream: TcpStream, state: Arc<State<D>>) {
    let _ = stream.set_nodelay(true);
    let deadline = Instant::now() + Duration::from_secs(10);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX))
        .max_frame_size(Some(MAX))
        .read_buffer_size(8192)
        .write_buffer_size(0);
    let Ok(Ok(socket)) =
        tokio::time::timeout_at(deadline, accept_async_with_config(stream, Some(config))).await
    else {
        return;
    };
    let (mut sink, mut source) = socket.split();
    let (tx, mut rx) = mpsc::channel::<String>(8);
    let mut bound = None;
    let mut last = Instant::now();
    let tick = Duration::from_secs(15);
    let mut heartbeat = interval_at(last + tick, tick);
    loop {
        let msg = tokio::select! {
        biased;
        _=tokio::time::sleep_until(deadline),if bound.is_none()=>return,
        _=heartbeat.tick()=>{if last.elapsed()>=tick*3{return}Message::Ping(Default::default())},
        Some(line)=rx.recv()=>Message::text(line),
        frame=source.next()=>{
        last=Instant::now();
        match frame{
        Some(Ok(Message::Text(text)))=>{
        let reply=state.request(text.as_bytes(),Some(&mut bound),&tx).await;
        if tx.try_send(reply).is_err(){return}
        continue
        }
        Some(Ok(Message::Ping(b)))=>Message::Pong(b),
        Some(Ok(Message::Pong(_)))=>continue,
        _=>return
        }
        }};
        if !matches!(
            timeout(Duration::from_secs(5), sink.send(msg)).await,
            Ok(Ok(()))
        ) {
            return;
        }
    }
}
