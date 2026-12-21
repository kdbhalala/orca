use crate::{Frame, READY, valid_distro};
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::mpsc,
    time::{interval, sleep, timeout},
};

fn wsl() -> io::Result<Command> {
    let root = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
    let mut cmd = Command::new(std::path::PathBuf::from(root).join("System32/wsl.exe"));
    cmd.creation_flags(0x08000000).kill_on_drop(true);
    Ok(cmd)
}
// src/main/wsl/discovery/distro-catalog.ts:140,227 and wsl-default-distro.ts:43
pub async fn distros(running: bool) -> io::Result<Vec<String>> {
    let mut cmd = wsl()?;
    cmd.arg("--list");
    if running {
        cmd.arg("--running");
    }
    let output = timeout(Duration::from_secs(10), cmd.arg("--quiet").output()).await??;
    if !output.status.success() {
        return Err(io::Error::other("WSL discovery failed"));
    }
    let bytes = output.stdout;
    let s = if bytes.contains(&0) || bytes.starts_with(&[255, 254]) {
        String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )
        .map_err(io::Error::other)?
    } else {
        String::from_utf8(bytes).map_err(io::Error::other)?
    };
    Ok(s.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| valid_distro(s))
        .map(str::to_owned)
        .collect())
}
pub async fn default_distro() -> io::Result<Option<String>> {
    Ok(distros(false).await?.into_iter().next())
}

pub struct Guest {
    pub distro: String,
    pub executable: String,
    pub token: String,
    pub port: u16,
    pub instance: String,
}
impl Guest {
    /// Dropping the request sender stops supervision. A disconnect invalidates outstanding requests.
    pub async fn supervise(
        &self,
        mut requests: mpsc::Receiver<Vec<u8>>,
        events: mpsc::Sender<io::Result<Vec<u8>>>,
    ) -> io::Result<()> {
        if !valid_distro(&self.distro)
            || !self.executable.starts_with('/')
            || self.port == 0
            || self.token.is_empty()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        loop {
            tokio::select! {
            _=events.closed()=>return Ok(()),
            result=self.session(&mut requests,&events)=>match result{
            Ok(())=>return Ok(()),
            Err(e)=>{if events.send(Err(e)).await.is_err(){return Ok(())}}
            }}
            sleep(Duration::from_secs(1)).await;
        }
    }
    async fn session(
        &self,
        requests: &mut mpsc::Receiver<Vec<u8>>,
        events: &mpsc::Sender<io::Result<Vec<u8>>>,
    ) -> io::Result<()> {
        let mut child = wsl()?
            .args(["--distribution", &self.distro, "--exec", &self.executable])
            .env(
                "WSLENV",
                "ORCA_AGENT_HOOK_TOKEN/u:ORCA_AGENT_HOOK_PORT/u:ORCA_WSL_HOOK_INSTANCE/u",
            )
            .env("ORCA_AGENT_HOOK_TOKEN", &self.token)
            .env("ORCA_AGENT_HOOK_PORT", self.port.to_string())
            .env("ORCA_WSL_HOOK_INSTANCE", &self.instance)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut out = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut ready = [0; READY.len()];
        timeout(Duration::from_secs(20), out.read_exact(&mut ready)).await??;
        if ready != READY {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut seq = 0u32;
        let mut ack = 0;
        let mut ping = interval(Duration::from_secs(5));
        loop {
            let read = timeout(Duration::from_secs(20), async {
                let mut header = [0; 13];
                out.read_exact(&mut header).await?;
                let n =
                    u32::from_be_bytes([header[9], header[10], header[11], header[12]]) as usize;
                if n > crate::MAX {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut payload = vec![0; n];
                out.read_exact(&mut payload).await?;
                Frame::read(std::io::Read::chain(&header[..], &payload[..]))
            });
            tokio::pin!(read);
            loop {
                let data = tokio::select! {
                frame=&mut read=>{let f=frame??;ack=f.seq;if let Some(data)=f.data && events.send(Ok(data)).await.is_err(){return Ok(())}break},
                _=ping.tick()=>None,
                msg=requests.recv()=>match msg{Some(data)=>Some(data),None=>return Ok(())}
                };
                seq = seq.wrapping_add(1);
                let mut buf = vec![];
                Frame { seq, ack, data }.write(&mut buf)?;
                timeout(Duration::from_secs(20), input.write_all(&buf)).await??;
            }
        }
    }
}
