use super::*;
impl SshClient {
    pub async fn open_shell(
        &self,
        pty: PtyRequest,
        env: &[(String, String)],
    ) -> Result<PtyChannel, SshError> {
        self.open_pty(pty, env, None).await
    }

    pub async fn open_pty(
        &self,
        pty: PtyRequest,
        env: &[(String, String)],
        command: Option<&str>,
    ) -> Result<PtyChannel, SshError> {
        let channel = self
            .handle
            .channel_open_session()
            .await
            .map_err(|e| SshError::Channel(e.to_string()))?;
        channel
            .request_pty(
                true,
                &pty.term,
                pty.cols,
                pty.rows,
                pty.pixel_width,
                pty.pixel_height,
                &[],
            )
            .await
            .map_err(|e| SshError::Channel(format!("request_pty: {e}")))?;
        for (name, val) in env {
            let _ = channel.set_env(false, name, val).await;
        }
        if let Some(cmd) = command {
            channel
                .exec(true, cmd)
                .await
                .map_err(|e| SshError::Channel(e.to_string()))?;
        } else {
            channel
                .request_shell(true)
                .await
                .map_err(|e| SshError::Channel(format!("request_shell: {e}")))?;
        }
        Ok(PtyChannel { channel })
    }
}
pub struct PtyChannel {
    channel: Channel<Msg>,
}

impl PtyChannel {
    pub async fn read(&mut self) -> Option<ChannelMsg> {
        self.channel.wait().await
    }

    pub async fn write(&self, data: &[u8]) -> Result<(), SshError> {
        self.channel
            .data(data)
            .await
            .map_err(|e| SshError::Channel(format!("pty write: {e}")))
    }

    pub async fn write_vec(&self, data: CryptoVec) -> Result<(), SshError> {
        self.channel
            .data(&data[..])
            .await
            .map_err(|e| SshError::Channel(format!("pty write: {e}")))
    }

    pub async fn resize(&self, cols: u32, rows: u32) -> Result<(), SshError> {
        self.channel
            .window_change(cols, rows, 0, 0)
            .await
            .map_err(|e| SshError::Channel(format!("pty resize: {e}")))
    }

    pub async fn eof(&self) -> Result<(), SshError> {
        self.channel
            .eof()
            .await
            .map_err(|e| SshError::Channel(format!("pty eof: {e}")))
    }

    pub async fn close(&self) -> Result<(), SshError> {
        self.channel
            .close()
            .await
            .map_err(|e| SshError::Channel(format!("pty close: {e}")))
    }
}
