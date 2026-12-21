//! Managed slots in a private, pre-existing absolute directory. The launcher reads
//! "active" (a SHA-256 digest) and runs orcad-<digest>[.exe]. Hosts need zstd.
//! Only pass Stopped after fencing startup. Live updates require an installed
//! handover-v75 controller that returns success only after adoption and health.
//! T13 currently cannot adopt live PTYs, so missing controllers must fail closed.

use crate::{ExecOptions, SshClient, SshError, UploadFileOptions};
use std::path::PathBuf;
use std::{io, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

#[derive(Clone, Copy)]
pub enum Policy {
    Disabled,
    ManualOnly,
    Automatic,
}
#[derive(Clone, Copy)]
pub enum Activation {
    Stopped,
    Live,
}
#[derive(Clone, Copy)]
pub enum Platform {
    Posix,
    Windows,
}

pub struct Update<'a> {
    pub directory: &'a str,
    pub platform: Platform,
    pub policy: Policy,
    pub automatic: bool,
    pub activation: Activation,
}

pub struct Artifact {
    compressed: PathBuf,
    digest: String,
}

impl Artifact {
    /// Use the uncompressed SHA-256 from trusted release metadata.
    pub fn new(compressed: PathBuf, expected: [u8; 32]) -> Self {
        use sha2::digest::Output;
        let digest = Output::<sha2::Sha256>::from(expected);
        Self {
            compressed,
            digest: format!("{digest:x}"),
        }
    }

    /// Run during release packaging, outside the resident manager.
    pub fn pack(binary: impl io::Read, output: impl io::Write) -> io::Result<()> {
        zstd::stream::copy_encode(binary, output, 3)
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }
}

impl Update<'_> {
    fn plan(&self, a: &Artifact) -> io::Result<(String, String)> {
        if matches!(self.policy, Policy::Disabled)
            || (self.automatic && matches!(self.policy, Policy::ManualOnly))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "managed updates disabled",
            ));
        }
        let root = self.directory;
        let windows = matches!(self.platform, Platform::Windows);
        let absolute = if windows {
            root.as_bytes().get(1..3) == Some(b":/") && root.as_bytes()[0].is_ascii_alphabetic()
        } else {
            root.starts_with('/')
        };
        if !absolute || root.contains(['\0', '\r', '\n']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected absolute path with forward slashes",
            ));
        }
        let name = format!(".upload-{:032x}.zst", rand::random::<u128>());
        let live = u8::from(matches!(self.activation, Activation::Live));
        let hash = &a.digest;
        let script = if windows {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let dir = STANDARD.encode(root);
            format!(
                "& {{\n$root=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{dir}'))\n$file='{name}'\n$hash='{hash}'\n$live={live}\n{}\n}}\n\n",
                include_str!("install.ps1")
            )
        } else {
            let dir = root.replace('\'', "'\\''");
            format!(
                "{{\nroot='{dir}'\nfile='{name}'\nhash='{hash}'\nlive={live}\n{}\n}}\n",
                include_str!("install.sh")
            )
        };
        Ok((format!("{root}/{name}"), script))
    }

    pub async fn install_remote(&self, client: &SshClient, a: &Artifact) -> Result<(), SshError> {
        let (path, script) = self.plan(a)?;
        let sftp = client.sftp().await?;
        let result = async {
            sftp.upload_file(&a.compressed, &path, UploadFileOptions { exclusive: true })
                .await?;
            let command = match self.platform {
                Platform::Posix => "sh -s",
                Platform::Windows => "powershell.exe -NoProfile -NonInteractive -Command -",
            };
            let channel = client.exec(command, ExecOptions::default()).await?;
            channel.write_stdin(script.as_bytes()).await?;
            channel.eof().await?;
            if !channel.wait().await.success() {
                return Err(SshError::Channel(
                    "managed activation failed; inspect active slot".into(),
                ));
            }
            Ok(())
        }
        .await;
        let _ = sftp.remove_file(&path).await;
        result
    }

    pub async fn install_local(&self, a: &Artifact) -> io::Result<()> {
        let (path, script) = self.plan(a)?;
        let mut file = tokio::fs::File::create_new(&path).await?;
        let result = async {
            let mut source = tokio::fs::File::open(&a.compressed).await?;
            tokio::io::copy(&mut source, &mut file).await?;
            file.flush().await?;
            drop(file);
            let mut cmd = match self.platform {
                Platform::Posix => Command::new("sh"),
                Platform::Windows => {
                    let mut cmd = Command::new("powershell.exe");
                    cmd.args(["-NoProfile", "-NonInteractive", "-Command", "-"]);
                    cmd
                }
            };
            let mut child = cmd.stdin(Stdio::piped()).spawn()?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("missing installer stdin"))?;
            let sent = stdin.write_all(script.as_bytes()).await;
            drop(stdin);
            let status = child.wait().await?;
            sent?;
            if !status.success() {
                return Err(io::Error::other("managed activation failed"));
            }
            Ok(())
        }
        .await;
        let _ = tokio::fs::remove_file(path).await;
        result
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_or_corrupt_upload_preserves_previous_slot() {
        if std::process::Command::new("zstd")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let active = root.path().join("active");
        std::fs::write(&active, "previous").unwrap();
        let mut update = Update {
            directory: root.path().to_str().unwrap(),
            platform: Platform::Posix,
            activation: Activation::Stopped,
            automatic: true,
            policy: Policy::ManualOnly,
        };
        let binary = b"#!/bin/sh\nexit 1\n";
        use sha2::{Digest, Sha256};
        let path = root.path().join("artifact.zst");
        let artifact = Artifact::new(path.clone(), Sha256::digest(binary).into());
        assert_eq!(
            update.install_local(&artifact).await.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        update.automatic = false;
        let frame = zstd::encode_all(&binary[..], 3).unwrap();
        std::fs::write(&path, &frame[..frame.len() / 2]).unwrap();
        assert!(update.install_local(&artifact).await.is_err());
        std::fs::write(&path, zstd::encode_all(&b"wrong"[..], 3).unwrap()).unwrap();
        assert!(update.install_local(&artifact).await.is_err());
        std::fs::write(&path, frame).unwrap();
        assert!(update.install_local(&artifact).await.is_err());
        assert_eq!(std::fs::read_to_string(active).unwrap(), "previous");
        assert!(!root.path().join("update.lock").exists());
    }
}
