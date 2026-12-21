//! WSL host integration and guest relay management for Orca.
use std::io::{self, Read, Write};
#[cfg(windows)]
pub mod host;

pub fn valid_distro(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\', ':', '\0'])
}
pub fn to_linux(path: &str, distro: &str) -> Option<String> {
    if !valid_distro(distro) {
        return None;
    }
    let p = path.replace('\\', "/");
    if let Some(rest) = p.strip_prefix("//") {
        let mut parts = rest.splitn(3, '/');
        if !matches!(
            parts.next()?.to_ascii_lowercase().as_str(),
            "wsl$" | "wsl.localhost"
        ) || !parts.next()?.eq_ignore_ascii_case(distro)
        {
            return None;
        }
        return Some(format!("/{}", parts.next().unwrap_or_default()));
    }
    let (drive, tail) = p.split_once(":/")?;
    (drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic())
        .then(|| format!("/mnt/{}/{tail}", drive.to_ascii_lowercase()))
}
pub fn to_windows(path: &str, distro: &str) -> Option<String> {
    if !valid_distro(distro) || path.contains(['\\', '\0', ':']) {
        return None;
    }
    let tail = path.strip_prefix('/')?;
    if tail.split('/').any(|c| c == "..") {
        return None;
    }
    if let Some(rest) = tail.strip_prefix("mnt/") {
        let (drive, suffix) = rest.split_once('/').unwrap_or((rest, ""));
        if drive.len() == 1 && drive.as_bytes()[0].is_ascii_lowercase() {
            return Some(format!("{}:/{suffix}", drive.to_ascii_uppercase()).replace('/', "\\"));
        }
    }
    Some(format!("//wsl.localhost/{distro}/{tail}").replace('/', "\\"))
}

// src/wsl-guest/transport/wire/protocol.ts:8-15,145-180
pub const READY: &[u8] = b"ORCA-RELAY v0.1.0 READY\n";
pub const MAX: usize = 16 * 1024 * 1024;
#[derive(Debug)]
pub struct Frame {
    pub seq: u32,
    pub ack: u32,
    pub data: Option<Vec<u8>>,
}
impl Frame {
    pub fn read(mut input: impl Read) -> io::Result<Self> {
        let mut kind = [0];
        input.read_exact(&mut kind)?;
        let mut word = || {
            let mut b = [0; 4];
            input.read_exact(&mut b)?;
            Ok::<_, io::Error>(u32::from_be_bytes(b))
        };
        let seq = word()?;
        let ack = word()?;
        let size = word()? as usize;
        let data = match kind[0] {
            9 if size == 0 => None,
            1 if size <= MAX => {
                let mut bytes = vec![0; size];
                input.read_exact(&mut bytes)?;
                Some(bytes)
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        Ok(Self { seq, ack, data })
    }
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        let bytes = self.data.as_deref().unwrap_or_default();
        if bytes.len() > MAX {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        out.write_all(&[if self.data.is_some() { 1 } else { 9 }])?;
        for n in [self.seq, self.ack, bytes.len() as u32] {
            out.write_all(&n.to_be_bytes())?
        }
        out.write_all(bytes)?;
        out.flush()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        for p in [r"\\wsl$\Ubuntu\a b", r"\\WSL.localhost\ubuntu\a b"] {
            assert_eq!(to_linux(p, "Ubuntu").as_deref(), Some("/a b"));
            assert!(to_linux(p, "Debian").is_none())
        }
        assert_eq!(
            to_windows("/a b", "Ubuntu").as_deref(),
            Some(r"\\wsl.localhost\Ubuntu\a b")
        );
        assert_eq!(to_windows("/mnt/c/a", "Ubuntu").as_deref(), Some(r"C:\a"));
        assert_eq!(to_linux(r"C:\a", "Ubuntu").as_deref(), Some("/mnt/c/a"));
    }
    #[test]
    fn wire() -> io::Result<()> {
        let mut bytes = vec![];
        Frame {
            seq: 256,
            ack: 2,
            data: Some(b"{}".to_vec()),
        }
        .write(&mut bytes)?;
        assert_eq!(bytes, [1, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0, 0, 2, 123, 125]);
        assert_eq!(Frame::read(&bytes[..])?.seq, 256);
        bytes[9] = 1;
        assert_eq!(
            Frame::read(&bytes[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }
}
