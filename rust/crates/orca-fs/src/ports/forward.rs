use super::*;
use orca_ssh::{LocalForwardSpec, PortForwardHandle, SshClient, SshError};
use tokio::{
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

pub enum Forward {
    Local {
        address: SocketAddr,
        task: JoinHandle<()>,
    },
    Remote(PortForwardHandle),
}
impl Forward {
    pub async fn remote(
        client: &SshClient,
        local_port: u16,
        target: SocketAddr,
    ) -> Result<Self, SshError> {
        let spec = LocalForwardSpec::loopback(local_port, target.ip().to_string(), target.port());
        client.forward_local(spec).await.map(Self::Remote)
    }
    pub async fn local(local_port: u16, target: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", local_port)).await?;
        let address = listener.local_addr()?;
        if address == target {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                _=connections.join_next(),if !connections.is_empty()=>{},
                accepted=listener.accept(),if connections.len()<128=>{
                let Ok((mut stream,_))=accepted else{break};
                connections.spawn(async move{
                let mut upstream=TcpStream::connect(target).await?;
                tokio::io::copy_bidirectional(&mut stream,&mut upstream).await
                });
                }
                }
            }
        });
        Ok(Self::Local { address, task })
    }
    pub fn port(&self) -> u16 {
        match self {
            Self::Local { address, .. } => address.port(),
            Self::Remote(handle) => handle.local_port(),
        }
    }
}
impl Drop for Forward {
    fn drop(&mut self) {
        if let Self::Local { task, .. } = self {
            task.abort()
        }
    }
}
