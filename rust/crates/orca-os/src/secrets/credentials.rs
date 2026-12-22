//! Blocking credential I/O. Run on a worker with a trusted parent of the private directory.
use super::{Error, Secret, SecretProtectionLevel, SecretStore, private_file::PrivateFile};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::path::Path;

#[derive(Clone, Copy)]
pub enum Format<'a> {
    ApiKey { prefix: &'a str },
    Integration,
    ProjectSecret,
    ProjectBindings,
}

fn decode64(data: &[u8]) -> Result<Secret, Error> {
    let mut bytes = Secret::new(vec![0; data.len()]);
    let len = STANDARD
        .decode_slice(data, &mut bytes.0)
        .map_err(|_| Error::Decrypt)?;
    bytes.0.truncate(len);
    Ok(bytes)
}

fn validate_bindings(store: &SecretStore, raw: &Secret) -> Result<Secret, Error> {
    #[derive(serde::Deserialize)]
    struct Bindings<'a> {
        version: u8,
        bindings: Vec<std::collections::HashMap<String, serde::de::IgnoredAny>>,
        #[serde(rename = "sealedBlobs", borrow)]
        sealed_blobs: std::collections::HashMap<String, &'a str>,
    }
    let bindings: Bindings<'_> =
        serde_json::from_slice(raw.expose()).map_err(|_| Error::Decrypt)?;
    if bindings.version != 1
        || bindings
            .bindings
            .iter()
            .any(|entry| !entry.contains_key("value"))
    {
        return Err(Error::Decrypt);
    }
    for blob in bindings.sealed_blobs.values() {
        Format::ProjectSecret.decode(store, &Secret::new(blob.as_bytes().to_vec()))?;
    }
    Ok(Secret::new(raw.expose().to_vec()))
}

impl Format<'_> {
    pub fn decode(self, store: &SecretStore, raw: &Secret) -> Result<Secret, Error> {
        let bytes = raw.expose();
        let result = match self {
            Self::ProjectBindings => validate_bindings(store, raw)?,
            Self::ApiKey { prefix } => {
                let rest = bytes
                    .strip_prefix(prefix.as_bytes())
                    .ok_or(Error::Decrypt)?;
                if let Some(data) = rest.strip_prefix(b"plaintext:") {
                    decode64(data)?
                } else {
                    let payload =
                        decode64(rest.strip_prefix(b"encrypted:").ok_or(Error::Decrypt)?)?;
                    store.unseal(payload.expose()).map_err(|_| Error::Decrypt)?
                }
            }
            Self::Integration
                if bytes.len() >= 3
                    && bytes[0] == b'v'
                    && bytes[1..3].iter().all(u8::is_ascii_digit) =>
            {
                store.unseal(bytes).map_err(|_| Error::Decrypt)?
            }
            Self::Integration => {
                if bytes.iter().any(u8::is_ascii_control) {
                    return Err(Error::Decrypt);
                }
                Secret::new(bytes.to_vec())
            }
            Self::ProjectSecret => {
                if store.protection() != SecretProtectionLevel::Os {
                    return Err(Error::Unavailable);
                }
                store
                    .unseal(decode64(bytes)?.expose())
                    .map_err(|_| Error::Decrypt)?
            }
        };
        if result.expose().is_empty() || std::str::from_utf8(result.expose()).is_err() {
            return Err(Error::Decrypt);
        }
        Ok(result)
    }

    pub fn encode(self, store: &SecretStore, value: &Secret) -> Result<Secret, Error> {
        if matches!(self, Self::ProjectSecret) && store.protection() != SecretProtectionLevel::Os {
            return Err(Error::Unavailable);
        }
        let data = match self {
            Self::ProjectBindings => return validate_bindings(store, value),
            Self::ApiKey { prefix } => {
                let trimmed = std::str::from_utf8(value.expose())
                    .map_err(|_| Error::Encrypt)?
                    .trim();
                let cipher = store.seal(&Secret::new(trimmed.as_bytes().to_vec()))?;
                format!("{prefix}encrypted:{}", STANDARD.encode(cipher)).into_bytes()
            }
            Self::Integration => store.seal(value)?,
            Self::ProjectSecret => STANDARD.encode(store.seal(value)?).into_bytes(),
        };
        Ok(Secret::new(data))
    }

    pub fn read(
        self,
        path: &Path,
        store: &SecretStore,
        limit: usize,
    ) -> Result<Option<Secret>, Error> {
        let Some(file) = PrivateFile::open(path, false)? else {
            return Ok(None);
        };
        file.read(limit)?
            .map(|raw| self.decode(store, &raw))
            .transpose()
    }

    pub fn save(
        self,
        path: &Path,
        store: &SecretStore,
        value: &Secret,
        limit: usize,
    ) -> Result<(), Error> {
        if value.expose().len() > limit {
            return Err(Error::File);
        }
        let data = self.encode(store, value)?;
        self.publish(path, store, data, limit)
    }

    /// Explicit legacy fallback for callers that can display a protection warning.
    pub fn save_with_warning(
        self,
        path: &Path,
        store: &SecretStore,
        value: &Secret,
        limit: usize,
        warn: impl FnOnce(&'static str),
    ) -> Result<(), Error> {
        if matches!(self, Self::ProjectSecret | Self::ProjectBindings) {
            return self.save(path, store, value, limit);
        }
        if store.is_available() {
            if let Some(gap) = store.protection_gap() {
                warn(gap)
            }
            return self.save(path, store, value, limit);
        }
        if value.expose().len() > limit {
            return Err(Error::File);
        }
        let data = match self {
            Self::ApiKey { prefix } => {
                let text = std::str::from_utf8(value.expose())
                    .map_err(|_| Error::Encrypt)?
                    .trim();
                let mut out = String::with_capacity(prefix.len() + 10 + text.len().div_ceil(3) * 4);
                out.push_str(prefix);
                out.push_str("plaintext:");
                STANDARD.encode_string(text, &mut out);
                Secret::new(out.into_bytes())
            }
            Self::Integration => Secret::new(value.expose().to_vec()),
            _ => return Err(Error::Unavailable),
        };
        self.decode(store, &data)?;
        warn("The OS keyring is unavailable. This credential will be stored in plaintext.");
        self.publish(path, store, data, limit)
    }

    fn publish(
        self,
        path: &Path,
        store: &SecretStore,
        data: Secret,
        limit: usize,
    ) -> Result<(), Error> {
        if data.expose().len() > limit {
            return Err(Error::File);
        }
        let file = PrivateFile::open(path, true)?.ok_or(Error::File)?;
        let old = file.read(limit)?;
        if let Some(raw) = &old {
            self.decode(store, raw)?;
        }
        file.publish(old.as_ref(), &data, limit)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    #[test]
    fn bindings_require_readable_sealed_values() {
        let value = Secret::new(b"sample".to_vec());
        let store = SecretStore::mac(&value).unwrap();
        let blob = Format::ProjectSecret.encode(&store, &value).unwrap();
        let mut json = br#"{"version":1,"bindings":[],"sealedBlobs":{"id":""#.to_vec();
        json.extend_from_slice(blob.expose());
        json.extend_from_slice(br#""}}"#);
        let raw = Secret::new(json);
        assert!(Format::ProjectBindings.decode(&store, &raw).is_ok());
        let wrong = SecretStore::mac(&Secret::new(b"wrong".to_vec())).unwrap();
        assert_eq!(
            Format::ProjectBindings.decode(&wrong, &raw).unwrap_err(),
            Error::Decrypt
        );
        assert!(
            Format::ProjectSecret
                .encode(&SecretStore::linux_basic(), &value)
                .is_err()
        );
    }
    #[test]
    fn refuses_unsafe_replacements() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("private/key");
        let format = Format::ApiKey { prefix: "test:" };
        let value = Secret::new(b"sample".to_vec());
        let store = SecretStore::mac(&value).unwrap();
        let save = || format.save(&path, &store, &value, 512);
        save().unwrap();
        let parent = path.parent().unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(format.read(&path, &store, 512).unwrap().unwrap().expose() == value.expose());
        assert_eq!(
            fs::metadata(parent).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        assert!(format.read(&path, &store, 1).is_err());
        fs::write(&path, b"invalid").unwrap();
        assert!(matches!(save(), Err(Error::Decrypt)));
        assert!(fs::read(&path).unwrap() == b"invalid");
        let link = root.path().join("link");
        fs::hard_link(&path, &link).unwrap();
        assert!(matches!(save(), Err(Error::File)));
        fs::remove_file(link).unwrap();
        fs::remove_file(&path).unwrap();
        save().unwrap();
        let file = PrivateFile::open(&path, true).unwrap().unwrap();
        let prior = file.read(512).unwrap();
        let other = root.path().join("other");
        fs::rename(&path, &other).unwrap();
        symlink(&other, &path).unwrap();
        assert!(file.publish(prior.as_ref(), &value, 512).is_err());
        assert!(path.is_symlink());
        assert!(fs::read(other).unwrap() == prior.unwrap().expose());
    }
}
