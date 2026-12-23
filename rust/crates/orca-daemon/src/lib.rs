//! Local session ownership for T16. See HANDOVER.md before attempting a restart.
use orca_pty::{PtyError, PtyExit, PtyOptions, PtyOutput, PtySession};
use orca_terminal::{Engine, EngineConfig, IdleEngine, OscEvent, TerminalSnapshot};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{Mutex, mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Pty(#[from] PtyError),
    #[error("session closed")]
    Closed,
    #[error("client fell behind, reattach for a snapshot")]
    Lagged,
    #[error("unsupported terminal dimensions")]
    Dimensions,
    #[error("session identifiers exhausted")]
    Exhausted,
}
type Result<T> = std::result::Result<T, Error>;
pub type SessionId = u64;

#[derive(Clone, Debug)]
pub enum Frame {
    Output {
        bytes: Arc<[u8]>,
        events: Arc<[OscEvent]>,
    },
    Resized {
        cols: u16,
        rows: u16,
    },
    Exit(PtyExit),
}

/// Send the snapshot before reading frames. Drop or detach to unsubscribe.
pub struct Attachment {
    pub snapshot: TerminalSnapshot,
    pub working_since: Option<i64>,
    frames: mpsc::Receiver<Frame>,
    ended: bool,
}

impl Attachment {
    pub async fn recv(&mut self) -> Result<Option<Frame>> {
        if self.ended {
            return Ok(None);
        }
        let Some(frame) = self.frames.recv().await else {
            self.ended = true;
            return Err(Error::Lagged);
        };
        self.ended = matches!(frame, Frame::Exit(_));
        Ok(Some(frame))
    }
    pub fn detach(self) {}
}

enum Request {
    Attach(Option<usize>, oneshot::Sender<Attachment>),
    Resize(u16, u16, oneshot::Sender<Result<()>>),
}

#[derive(Clone)]
struct Handle {
    desktop: bool,
    pty: Arc<PtySession>,
    requests: mpsc::Sender<Request>,
    /// The hook identity in the shell's environment, for a client that reattaches.
    pane_key: Option<Arc<str>>,
}
#[derive(Default)]
struct Sessions {
    next: u64,
    live: HashMap<SessionId, Handle>,
}

#[derive(Clone, Default)]
pub struct Registry(Arc<Mutex<Sessions>>);

fn validate(cols: u16, rows: u16) -> Result<()> {
    if !(2..=1024).contains(&cols) || !(1..=1024).contains(&rows) {
        return Err(Error::Dimensions);
    }
    Ok(())
}

impl Registry {
    pub async fn create(&self, opts: PtyOptions, scrollback: usize) -> Result<SessionId> {
        validate(opts.cols, opts.rows)?;
        #[cfg(windows)]
        let opts = {
            use orca_os::process::path_budget::{BoundOptions, bound_path_env};
            let mut env = opts.env.into_iter().collect();
            bound_path_env(&mut env, &BoundOptions::default());
            PtyOptions {
                env: env.into_iter().collect(),
                ..opts
            }
        };
        let config = EngineConfig {
            cols: opts.cols.into(),
            rows: opts.rows.into(),
            scrollback,
        };
        let pane_key = opts.env.get("ORCA_PANE_KEY").map(|k| Arc::from(k.as_str()));
        let id = {
            let mut sessions = self.0.lock().await;
            sessions.next = sessions.next.checked_add(1).ok_or(Error::Exhausted)?;
            sessions.next
        };
        // Complete spawn and cleanup even if the RPC caller cancels.
        let registry = Arc::downgrade(&self.0);
        let (send, recv) = oneshot::channel();
        tokio::spawn(async move {
            let (pty, output) = match orca_pty::spawn_async(opts).await {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = send.send(Err(Error::Pty(e)));
                    return;
                }
            };
            let (requests, rx) = mpsc::channel(16);
            if let Some(owner) = registry.upgrade() {
                let mut sessions = owner.lock().await;
                sessions.live.insert(
                    id,
                    Handle {
                        desktop: false,
                        pty: pty.clone(),
                        requests,
                        pane_key,
                    },
                );
                if send.send(Ok(id)).is_err() {
                    sessions.live.remove(&id);
                }
            }
            run(pty, output, rx, config).await;
            if let Some(owner) = registry.upgrade() {
                owner.lock().await.live.remove(&id);
            }
        });
        recv.await.map_err(|_| Error::Closed)?
    }

    pub async fn claim_desktop(&self, id: SessionId) -> Result<()> {
        self.0
            .lock()
            .await
            .live
            .get_mut(&id)
            .ok_or(Error::Closed)?
            .desktop = true;
        Ok(())
    }
    pub async fn desktop_ids(&self) -> Vec<SessionId> {
        self.0
            .lock()
            .await
            .live
            .iter()
            .filter_map(|(&id, h)| h.desktop.then_some(id))
            .collect()
    }
    pub async fn list(&self) -> Vec<SessionId> {
        self.0.lock().await.live.keys().copied().collect()
    }
    async fn get(&self, id: SessionId) -> Result<Handle> {
        self.0
            .lock()
            .await
            .live
            .get(&id)
            .cloned()
            .ok_or(Error::Closed)
    }
    pub async fn attach(&self, id: SessionId, history: Option<usize>) -> Result<Attachment> {
        let (tx, rx) = oneshot::channel();
        self.get(id)
            .await?
            .requests
            .send(Request::Attach(history, tx))
            .await
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)
    }
    pub async fn resize(&self, id: SessionId, cols: u16, rows: u16) -> Result<()> {
        validate(cols, rows)?;
        let (tx, rx) = oneshot::channel();
        self.get(id)
            .await?
            .requests
            .send(Request::Resize(cols, rows, tx))
            .await
            .map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)?
    }
    pub async fn write(&self, id: SessionId, data: Vec<u8>) -> Result<()> {
        Ok(self.get(id).await?.pty.write(data).await?)
    }
    pub async fn shutdown(&self) {
        let items: Vec<_> = self
            .0
            .lock()
            .await
            .live
            .values()
            .map(|h| (h.pty.clone(), false))
            .collect();
        let _ = tokio::task::spawn_blocking(move || {
            orca_pty::retire_many(
                &items,
                orca_os::process::pty_retire::ROOT_SHELL_HANGUP_GRACE,
            )
        })
        .await;
    }
    pub async fn pane_key(&self, id: SessionId) -> Result<Option<Arc<str>>> {
        Ok(self.get(id).await?.pane_key)
    }
    pub async fn pid(&self, id: SessionId) -> Result<Option<u32>> {
        Ok(self.get(id).await?.pty.pid())
    }
    pub async fn retire(&self, id: SessionId, preserve: bool) -> Result<()> {
        let pty = self.get(id).await?.pty;
        tokio::task::spawn_blocking(move || {
            pty.terminate_graceful(
                preserve,
                std::time::Instant::now() + orca_os::process::pty_retire::ROOT_SHELL_HANGUP_GRACE,
            )
        })
        .await
        .map_err(|_| Error::Closed)
    }
    pub async fn kill(&self, id: SessionId) -> Result<()> {
        Ok(self.get(id).await?.pty.kill_async().await?)
    }
}

#[derive(Default)]
struct Clients(Vec<mpsc::Sender<Frame>>);
impl Clients {
    fn subscribe(&mut self, snapshot: TerminalSnapshot) -> Attachment {
        self.0.retain(|client| !client.is_closed());
        // T11 caps chunks at 64 KiB. Each viewer can retain 32 chunks.
        let (tx, frames) = mpsc::channel(32);
        self.0.push(tx);
        Attachment {
            working_since: None,
            snapshot,
            frames,
            ended: false,
        }
    }
    fn publish(&mut self, frame: Frame) {
        self.0
            .retain(|client| client.try_send(frame.clone()).is_ok());
    }
}

enum Screen {
    Active(Box<Engine>),
    Parked(Option<Box<IdleEngine>>),
}
impl Screen {
    fn active(&mut self) -> &mut Engine {
        if let Self::Parked(slot) = self {
            let idle = slot.take().expect("parked engine");
            *self = Self::Active(Box::new(idle.resume()));
        }
        match self {
            Self::Active(e) => e,
            Self::Parked(_) => unreachable!(),
        }
    }
}

async fn run(
    pty: Arc<PtySession>,
    mut output: PtyOutput,
    mut requests: mpsc::Receiver<Request>,
    config: EngineConfig,
) {
    let mut status = orca_agents::status::TerminalStatusMachine::new();
    let mut screen = Screen::Active(Box::new(Engine::new(config)));
    let mut clients = Clients::default();
    let mut bytes = Vec::new();
    let (answers, mut replies) = mpsc::channel::<Vec<u8>>(16);
    let writer = pty.clone();
    tokio::spawn(async move {
        while let Some(bytes) = replies.recv().await {
            if writer.write(bytes).await.is_err() {
                break;
            }
        }
    });
    loop {
        let deadline = match &screen {
            Screen::Active(e) => e
                .sync_deadline()
                .map(tokio::time::Instant::from_std)
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(2)),
            Screen::Parked(_) => tokio::time::Instant::now(),
        };
        tokio::select! {
            request = requests.recv() => match request {
                None => {
                    let _ = pty.kill_async().await;
                    break;
                }
                Some(Request::Attach(limit, tx)) => {
                    let engine = screen.active();
                    engine.flush_sync();
                    let mut a=clients.subscribe(engine.snapshot(limit));
                    if status.display_status().is_working(){a.working_since=Some(status.snapshot().updated_at_ms);}
                    let _ = tx.send(a);
                }
                Some(Request::Resize(cols, rows, tx)) => {
                    let result = pty.resize_async(cols, rows).await;
                    if result.is_ok() {
                        screen.active().resize(cols.into(), rows.into());
                        clients.publish(Frame::Resized { cols, rows });
                    }
                    let _ = tx.send(result.map_err(Error::Pty));
                }
            },
            available = output.recv_into(&mut bytes) => {
                if !available {
                    clients.publish(Frame::Exit(pty.wait_exit().await));
                    break;
                };
                let outcome = screen.active().write(&bytes);
                for event in &outcome.events {
                    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                    let _=status.handle_osc_event(event,now.as_millis() as i64);
                }
                clients.publish(Frame::Output {
                    bytes: Arc::from(bytes.as_slice()),
                    events: outcome.events.into(),
                });
                // A child flooding queries without reading replies must not block output.
                if !outcome.replies.is_empty() {
                    let _ = answers.try_send(outcome.replies);
                }
                // A continuously readable PTY must let the socket pump drain its queue.
                tokio::task::yield_now().await;
            },
            _ = tokio::time::sleep_until(deadline), if matches!(screen, Screen::Active(_)) => {
                if let Screen::Active(mut engine) = screen {
                    if engine.sync_deadline().is_some() {
                        engine.flush_sync();
                        screen = Screen::Active(engine);
                    } else {
                        screen = Screen::Parked(Some(Box::new(engine.park())));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn overflow_only_evicts_the_stalled_viewer() {
        let mut clients = Clients::default();
        let mut slow = clients.subscribe(TerminalSnapshot::default());
        let mut fast = clients.subscribe(TerminalSnapshot::default());
        for cols in 2..=34 {
            clients.publish(Frame::Resized { cols, rows: 24 });
            assert!(matches!(fast.recv().await,Ok(Some(Frame::Resized{cols:n,..})) if n==cols));
        }
        for _ in 0..32 {
            assert!(slow.recv().await.expect("queued").is_some())
        }
        assert!(matches!(slow.recv().await, Err(Error::Lagged)));
        clients.publish(Frame::Exit(PtyExit { code: 7 }));
        assert!(matches!(
            fast.recv().await,
            Ok(Some(Frame::Exit(PtyExit { code: 7 })))
        ));
        assert!(fast.recv().await.expect("end").is_none());
    }
}
