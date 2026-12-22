//! Electron sync formats from electron/v45.6.1/patches/chromium/revert_oscrypt_remove_sync_backend.patch.
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::AeadInPlace};
use std::fmt;
use zeroize::Zeroizing;

pub struct Secret(Zeroizing<Vec<u8>>);
impl Secret {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SecretProtectionLevel {
    Os,
    Obfuscated,
    Unavailable,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("credential file unavailable")]
    File,
    #[error("cannot decrypt")]
    Decrypt,
    #[error("cannot encrypt")]
    Encrypt,
    #[error("secret storage unavailable")]
    Unavailable,
}

pub struct SecretStore(Backend);

enum Backend {
    Mac(Zeroizing<[u8; 16]>),
    Linux(Zeroizing<[u8; 16]>),
    LinuxBasic,
    Windows(Zeroizing<[u8; 32]>),
    Unavailable,
}

fn derive(password: &[u8], rounds: u32) -> Zeroizing<[u8; 16]> {
    let mut key = Zeroizing::new([0; 16]);
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", rounds, key.as_mut());
    key
}

// Electron shares these unauthenticated CBC blobs during migration. Only detectable corruption fails.
const IV: [u8; 16] = [32; 16];
fn seal_cbc(key: &[u8; 16], prefix: &[u8; 3], plain: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Zeroizing::new(vec![0; 3 + plain.len() + 16]);
    out[..3].copy_from_slice(prefix);
    let n = cbc::Encryptor::<aes::Aes128>::new(key.into(), (&IV).into())
        .encrypt_padded_b2b_mut::<Pkcs7>(plain, &mut out[3..])
        .map_err(|_| Error::Encrypt)?
        .len();
    out.truncate(3 + n);
    Ok(std::mem::take(&mut *out))
}
fn open_cbc(key: &[u8; 16], body: &[u8]) -> Result<Secret, Error> {
    if body.is_empty() || !body.len().is_multiple_of(16) {
        return Err(Error::Decrypt);
    }
    let mut out = Secret::new(body.to_vec());
    let n = cbc::Decryptor::<aes::Aes128>::new(key.into(), (&IV).into())
        .decrypt_padded_mut::<Pkcs7>(&mut out.0)
        .map_err(|_| Error::Decrypt)?
        .len();
    out.0.truncate(n);
    Ok(out)
}

impl SecretStore {
    pub fn unavailable() -> Self {
        Self(Backend::Unavailable)
    }
    pub fn linux_basic() -> Self {
        Self(Backend::LinuxBasic)
    }
    /// Pass the decoded os_crypt.encrypted_key from Electron Local State.
    pub fn windows(
        blob: &[u8],
        unprotect: impl FnOnce(&[u8]) -> Result<Secret, Error>,
    ) -> Result<Self, Error> {
        let wrapped = blob
            .strip_prefix(b"DPAPI")
            .filter(|v| !v.is_empty())
            .ok_or(Error::Decrypt)?;
        let raw = unprotect(wrapped).map_err(|_| Error::Decrypt)?;
        let mut key = Zeroizing::new([0; 32]);
        if raw.expose().len() != 32 {
            return Err(Error::Decrypt);
        }
        key.copy_from_slice(raw.expose());
        Ok(Self(Backend::Windows(key)))
    }

    pub fn mac(password: &Secret) -> Result<Self, Error> {
        if password.expose().is_empty() {
            return Err(Error::Unavailable);
        }
        Ok(Self(Backend::Mac(derive(password.expose(), 1003))))
    }
    pub fn linux(password: &Secret) -> Result<Self, Error> {
        if password.expose().is_empty() {
            return Err(Error::Unavailable);
        }
        Ok(Self(Backend::Linux(derive(password.expose(), 1))))
    }
    pub fn protection(&self) -> SecretProtectionLevel {
        match &self.0 {
            Backend::LinuxBasic => SecretProtectionLevel::Obfuscated,
            Backend::Unavailable => SecretProtectionLevel::Unavailable,
            _ => SecretProtectionLevel::Os,
        }
    }
    pub fn protection_gap(&self) -> Option<&'static str> {
        match self.protection() {
            SecretProtectionLevel::Os => None,
            SecretProtectionLevel::Obfuscated => Some(
                "Secrets use a built-in key. Install and unlock gnome-keyring or kwallet, then restart Orca.",
            ),
            SecretProtectionLevel::Unavailable if cfg!(target_os = "linux") => Some(
                "Unlock the OS keyring. Select --password-store=gnome-libsecret or --password-store=kwallet6 on KDE.",
            ),
            SecretProtectionLevel::Unavailable => {
                Some("The OS keychain is unavailable. Unlock it and restart Orca.")
            }
        }
    }
    pub fn is_available(&self) -> bool {
        !matches!(self.0, Backend::Unavailable)
    }
    pub fn seal(&self, plain: &Secret) -> Result<Vec<u8>, Error> {
        let p = plain.expose();
        std::str::from_utf8(p).map_err(|_| Error::Encrypt)?;
        if p.is_empty() {
            return Err(Error::Encrypt);
        }
        match &self.0 {
            Backend::Mac(k) => seal_cbc(k, b"v10", p),
            Backend::Linux(k) => seal_cbc(k, b"v11", p),
            Backend::LinuxBasic => seal_cbc(&derive(b"peanuts", 1), b"v10", p),
            Backend::Windows(k) => {
                let mut nonce = [0; 12];
                getrandom::fill(&mut nonce).map_err(|_| Error::Encrypt)?;
                seal_windows(k, &nonce, p)
            }
            Backend::Unavailable => Err(Error::Unavailable),
        }
    }
    pub fn unseal(&self, blob: &[u8]) -> Result<Secret, Error> {
        if !self.is_available() {
            return Err(Error::Unavailable);
        }
        let (prefix, body) = blob.split_at_checked(3).ok_or(Error::Decrypt)?;
        let out = match (&self.0, prefix) {
            (Backend::Mac(k), b"v10") | (Backend::Linux(k), b"v11") => open_cbc(k, body)?,
            (Backend::LinuxBasic | Backend::Linux(_), b"v10") => {
                open_cbc(&derive(b"peanuts", 1), body)?
            }
            (Backend::Windows(k), b"v10") if body.len() > 28 => {
                let (nonce, data) = body.split_at(12);
                let mut out = Secret::new(data.to_vec());
                Aes256Gcm::new((&**k).into())
                    .decrypt_in_place(Nonce::from_slice(nonce), b"", &mut *out.0)
                    .map_err(|_| Error::Decrypt)?;
                out
            }
            _ => return Err(Error::Decrypt),
        };
        std::str::from_utf8(out.expose()).map_err(|_| Error::Decrypt)?;
        Ok(out)
    }
}

fn seal_windows(key: &[u8; 32], nonce: &[u8; 12], plain: &[u8]) -> Result<Vec<u8>, Error> {
    let mut data = Zeroizing::new(Vec::with_capacity(plain.len() + 16));
    data.extend_from_slice(plain);
    Aes256Gcm::new(key.into())
        .encrypt_in_place(nonce.into(), b"", &mut *data)
        .map_err(|_| Error::Encrypt)?;
    Ok([b"v10".as_slice(), nonce, &data].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn node_crypto_vectors() {
        let password = Secret::new(b"fixture".to_vec());
        let plain = Secret::new(b"sample".to_vec());
        assert_eq!(format!("{plain:?}"), "[REDACTED]");
        let windows = SecretStore::windows(b"DPAPIwrapped", |data| {
            assert!(data == b"wrapped");
            Ok(Secret::new(vec![7; 32]))
        })
        .unwrap();
        let expected = [
            b"v10".as_slice(),
            &[4; 12],
            &[
                38, 82, 69, 184, 10, 140, 14, 178, 176, 26, 155, 195, 39, 55, 186, 8, 120, 88, 196,
                22, 81, 129,
            ],
        ]
        .concat();
        assert!(seal_windows(&[7; 32], &[4; 12], plain.expose()).unwrap() == expected);
        assert!(windows.unseal(&expected).unwrap().expose() == plain.expose());
        for (store, prefix, data) in [
            (
                SecretStore::mac(&password).unwrap(),
                b"v10",
                [
                    160, 241, 53, 159, 22, 33, 130, 174, 154, 156, 211, 80, 234, 183, 196, 54,
                ],
            ),
            (
                SecretStore::linux_basic(),
                b"v10",
                [
                    82, 30, 155, 154, 102, 200, 179, 21, 18, 51, 114, 31, 173, 2, 80, 94,
                ],
            ),
            (
                SecretStore::linux(&password).unwrap(),
                b"v11",
                [
                    131, 27, 30, 10, 72, 38, 58, 85, 16, 7, 79, 72, 4, 83, 36, 44,
                ],
            ),
        ] {
            let mut blob = [prefix.as_slice(), &data].concat();
            assert!(store.seal(&plain).unwrap() == blob);
            assert!(store.unseal(&blob).unwrap().expose() == plain.expose());
            for i in 0..blob.len() {
                assert_eq!(store.unseal(&blob[..i]).unwrap_err(), Error::Decrypt);
            }
            let wrong = Secret::new(b"wrong".to_vec());
            let other = if prefix == b"v11" {
                SecretStore::linux(&wrong)
            } else {
                SecretStore::mac(&wrong)
            }
            .unwrap();
            assert_eq!(other.unseal(&blob).unwrap_err(), Error::Decrypt);
            blob[5] ^= 1;
            assert_eq!(
                store.unseal(&blob).unwrap_err().to_string(),
                "cannot decrypt"
            );
            blob[0] = 0;
            assert_eq!(store.unseal(&blob).unwrap_err(), Error::Decrypt);
        }
        let invalid = seal_cbc(&derive(password.expose(), 1), b"v11", &[255]).unwrap();
        assert_eq!(
            SecretStore::linux(&password)
                .unwrap()
                .unseal(&invalid)
                .unwrap_err(),
            Error::Decrypt
        );
    }
}

mod session;
pub use session::SecretSession;
#[cfg(windows)]
pub mod dpapi;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn random_password() -> Result<Secret, Error> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut random = Zeroizing::new([0; 16]);
    getrandom::fill(random.as_mut()).map_err(|_| Error::Unavailable)?;
    Ok(Secret::new(STANDARD.encode(random.as_slice()).into_bytes()))
}

#[cfg(any(unix, windows))]
pub mod credentials;
#[cfg(windows)]
#[path = "secrets/windows_file.rs"]
mod private_file;
#[cfg(unix)]
mod private_file;
