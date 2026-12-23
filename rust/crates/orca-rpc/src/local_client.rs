use crate::desktop::{METHOD, VERSION};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    time::timeout,
};
#[cfg(unix)]
pub type Socket = tokio::net::UnixStream;
#[cfg(windows)]
pub type Socket = tokio::net::windows::named_pipe::NamedPipeClient;
/// Why a request failed. The code `transport` means orcad did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub message: String,
}
impl Refusal {
    fn transport(e: io::Error) -> Self {
        Self {
            code: "transport".into(),
            message: e.to_string(),
        }
    }
    /// The error of a reply frame, if it is one.
    pub fn of(reply: &Value) -> Option<Self> {
        (reply["ok"] != true).then(|| Self {
            code: reply["error"]["code"].as_str().unwrap_or_default().into(),
            message: reply["error"]["message"]
                .as_str()
                .unwrap_or("request failed")
                .into(),
        })
    }
}

/// The frames of one connection.
pub struct Frames(BufReader<Socket>);
impl Frames {
    /// The next reply or stream frame; `UnexpectedEof` when orcad is gone.
    pub async fn next_reply(&mut self) -> io::Result<Value> {
        loop {
            let mut line = Vec::new();
            (&mut self.0)
                .take(FRAME_LIMIT)
                .read_until(b'\n', &mut line)
                .await?;
            if !line.ends_with(b"\n") {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let reply: Value = serde_json::from_slice(&line)?;
            if reply["_keepalive"] != true {
                return Ok(reply);
            }
        }
    }
}
const FRAME_LIMIT: u64 = 8 * 1024 * 1024;
/// Images of one chat message, and their total bytes before base64; orcad enforces both.
pub const MAX_IMAGES: usize = 8;
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

#[derive(Clone)]
pub struct Client {
    pub root: PathBuf,
    pub instance: String,
    pub pid: u32,
    endpoint: String,
    token: String,
    timed_out: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Client {
    pub fn discover(root: &Path) -> io::Result<Self> {
        let file = root.join("orca-runtime.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            for path in [root, file.as_path()] {
                let m = path.symlink_metadata()?;
                if m.file_type().is_symlink()
                    || m.uid() != nix::unistd::Uid::effective().as_raw()
                    || m.mode() & 0o077 != 0
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
        }
        let v: Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let string = |v: &Value| {
            v.as_str()
                .map(str::to_owned)
                .ok_or(io::ErrorKind::InvalidData)
        };
        let t = &v["transports"][0];
        if t["kind"] != if cfg!(unix) { "unix" } else { "named-pipe" } {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            root: root.to_owned(),
            instance: string(&v["runtimeId"])?,
            pid: v["pid"]
                .as_u64()
                .and_then(|n| n.try_into().ok())
                .ok_or(io::ErrorKind::InvalidData)?,
            endpoint: string(&t["endpoint"])?,
            timed_out: Default::default(),
            token: string(&v["authToken"])?,
        })
    }
    async fn connect(&self) -> io::Result<Socket> {
        #[cfg(unix)]
        {
            let s = Socket::connect(&self.endpoint).await?;
            if s.peer_cred()?.uid() != nix::unistd::Uid::effective().as_raw() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(s)
        }
        #[cfg(windows)]
        {
            if self.endpoint
                != format!(
                    r"\\.\pipe\orca-{}-{}",
                    self.pid,
                    self.instance.get(..4).ok_or(io::ErrorKind::InvalidData)?
                )
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
            let pipe =
                tokio::net::windows::named_pipe::ClientOptions::new().open(&self.endpoint)?;
            let mut pid = 0;
            // SAFETY: the pipe owns a live handle and pid is writable.
            if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0
                || pid != self.pid
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(pipe)
        }
    }
    pub fn timed_out(&self) -> bool {
        self.timed_out.load(std::sync::atomic::Ordering::Acquire)
    }
    pub async fn open(&self, mut params: Value) -> io::Result<(Value, BufReader<Socket>)> {
        if self.timed_out() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let create = params.get("options").is_some();
        let result: io::Result<_> = timeout(Duration::from_millis(2900), async {
            if !params.is_object() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut s = self.connect().await?;
            params["runtimeId"] = json!(self.instance);
            params["protocol"] = json!(VERSION);
            let mut req = serde_json::to_vec(
                &json!({"method":METHOD,"authToken":self.token,"id":"desktop","params":params}),
            )?;
            req.push(b'\n');
            s.write_all(&req).await?;
            let mut r = BufReader::new(s);
            let mut line = vec![];
            (&mut r).take(8192).read_until(b'\n', &mut line).await?;
            let reply: Value = serde_json::from_slice(&line)?;
            if reply["error"]["code"] == "gone" {
                return Err(io::ErrorKind::NotFound.into());
            }
            if reply["ok"] != true
                || reply["_meta"]["runtimeId"] != self.instance
                || reply["result"]["protocol"] != VERSION
            {
                return Err(io::ErrorKind::Unsupported.into());
            }
            if create {
                crate::desktop::send(&mut r, crate::desktop::Opcode::Ack, 0, &[]).await?;
            }
            Ok((reply["result"].clone(), r))
        })
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::TimedOut)
        {
            self.timed_out
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result
    }
    /// One request on the local transport: the result, or the daemon's message.
    pub async fn call(&self, method: &str, params: Value) -> io::Result<Value> {
        timeout(Duration::from_secs(5), async {
            let mut s = self.connect().await?;
            let mut req = serde_json::to_vec(&json!({
                "method":method,"authToken":self.token,"id":"desktop","params":params
            }))?;
            req.push(b'\n');
            s.write_all(&req).await?;
            let mut lines = BufReader::new(s).take(8 * 1024 * 1024).lines();
            while let Some(line) = lines.next_line().await? {
                let mut reply: Value = serde_json::from_str(&line)?;
                if reply["_keepalive"] == true {
                    continue;
                }
                if reply["ok"] != true {
                    let message = reply["error"]["message"]
                        .as_str()
                        .unwrap_or("request failed");
                    return Err(io::Error::other(message.to_owned()));
                }
                return Ok(reply["result"].take());
            }
            Err(io::ErrorKind::UnexpectedEof.into())
        })
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
    }
    async fn write(&self, method: &str, params: Value) -> io::Result<BufReader<Socket>> {
        let mut s = self.connect().await?;
        // Field order matters: orcad allows a large line only after it has read the method.
        let mut req = format!(
            r#"{{"id":"desktop","authToken":{},"method":{},"params":"#,
            json!(self.token),
            json!(method)
        )
        .into_bytes();
        serde_json::to_writer(&mut req, &params)?;
        req.extend_from_slice(b"}\n");
        s.write_all(&req).await?;
        Ok(BufReader::new(s))
    }
    /// One request with its own time limit. A refusal keeps orcad's error code.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value, Refusal> {
        let reply = timeout(wait, async {
            let mut s = Frames(self.write(method, params).await?);
            s.next_reply().await
        })
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
        let mut reply = reply.map_err(Refusal::transport)?;
        match Refusal::of(&reply) {
            Some(refusal) => Err(refusal),
            None => Ok(reply["result"].take()),
        }
    }
    /// A streaming method: frames until the daemon or the caller ends it.
    pub async fn subscribe(&self, method: &str, params: Value) -> io::Result<Frames> {
        Ok(Frames(self.write(method, params).await?))
    }
    /// Waits for the orcad under `root`, starting `binary` if none answers. A first launch on a
    /// busy machine can take many seconds; a process we start never outlives a failed wait.
    pub async fn ensure(root: &Path, binary: &Path) -> io::Result<Self> {
        let mut started: Option<Child> = None;
        let result = Self::wait_for(root, binary, &mut started).await;
        if let Some(mut child) = started {
            if result.is_err() {
                let _ = child.kill();
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        result
    }

    async fn wait_for(root: &Path, binary: &Path, started: &mut Option<Child>) -> io::Result<Self> {
        let begun = Instant::now();
        loop {
            // Read before probing: a child that exits mid-probe is caught next time round.
            let exited = match started.as_mut() {
                Some(child) => child.try_wait()?.map(|status| (child.id(), status)),
                None => None,
            };
            if let Ok(client) = Self::discover(root) {
                match client.open(json!({"probe":true})).await {
                    Ok(_) => return Ok(client),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) => {}
                    Err(e) => return Err(e),
                }
            }
            if let Some((pid, status)) = exited
                && !owned_by_another(root, pid)
            {
                return Err(io::Error::other(format!(
                    "orcad exited before it was ready ({status})"
                )));
            }
            if started.is_none() {
                *started = Some(spawn(root, binary)?);
            }
            let waited = begun.elapsed();
            if waited >= START_LIMIT {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let pause = if waited < Duration::from_secs(1) {
                10
            } else {
                100
            };
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
    }
}

const START_LIMIT: Duration = Duration::from_secs(15);

fn spawn(root: &Path, binary: &Path) -> io::Result<Child> {
    let mut c = Command::new(binary);
    c.args(["serve", "--desktop", "--no-pairing", "--json", "--data-dir"])
        .arg(root)
        .env("ORCA_USER_DATA", root)
        .env("ORCA_USER_DATA_PATH", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches no Rust locks.
        unsafe {
            c.pre_exec(|| nix::unistd::setsid().map(|_| ()).map_err(Into::into));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x00000008 | 0x00000200);
    }
    c.spawn()
}

/// Whether the instance lock names a live process other than `ours`.
fn owned_by_another(root: &Path, ours: u32) -> bool {
    std::fs::read(root.join("orcad.lock"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v["pid"].as_u64())
        .and_then(|pid| u32::try_from(pid).ok())
        .is_some_and(|pid| pid != ours && alive(pid))
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    i32::try_from(pid)
        .is_ok_and(|p| matches!(kill(Pid::from_raw(p), None), Ok(()) | Err(Errno::EPERM)))
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is checked for null and closed exactly once.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        CloseHandle(handle);
        true
    }
}
