//! Mobile mount: persisted E2EE keypair, the device registry adapter and pairing offer minting.
use base64::{Engine, engine::general_purpose::STANDARD};
use orca_mobile::{
    desktop::{HostKeys, new_host_keys},
    pairing::{Offer, Scope, encode_offer},
    store::PairingStore,
};
use orca_rpc::{Device, DeviceRegistry, Scope as RpcScope};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

const KEYPAIR_FILE: &str = "orca-e2ee-keypair.json";
const MAX_KEYPAIR_BYTES: u64 = 8 * 1024;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn read_keypair(path: &Path) -> Option<HostKeys> {
    if fs::metadata(path).ok()?.len() > MAX_KEYPAIR_BYTES {
        return None;
    }
    let file: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let key = |name: &str| -> Option<[u8; 32]> {
        STANDARD.decode(file[name].as_str()?).ok()?.try_into().ok()
    };
    (file["v"] == 1).then_some(())?;
    Some(HostKeys {
        secret: key("secretKeyB64")?,
        public: key("publicKeyB64")?,
    })
}

fn write_keypair(path: &Path, keys: &HostKeys) -> io::Result<()> {
    let body = json!({
        "v": 1,
        "publicKeyB64": STANDARD.encode(keys.public),
        "secretKeyB64": STANDARD.encode(keys.secret),
    });
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    io::Write::write_all(&mut tmp, body.to_string().as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// A readable keypair is reused; an unreadable existing file is an error, never overwritten.
pub fn load_or_create_keys(root: &Path) -> io::Result<HostKeys> {
    let path = root.join(KEYPAIR_FILE);
    if path.exists() {
        return read_keypair(&path).ok_or_else(|| {
            io::Error::other(format!(
                "Cannot read the E2EE keypair at {}; refusing to regenerate it",
                path.display()
            ))
        });
    }
    let keys = new_host_keys();
    write_keypair(&path, &keys)?;
    Ok(keys)
}

pub struct Registry(pub Arc<PairingStore>);

impl DeviceRegistry for Registry {
    fn authenticate(&self, token: &str) -> Option<Device> {
        self.0.authenticate(token, now_ms()).map(|id| Device {
            id,
            scope: RpcScope::Mobile,
        })
    }
}

pub struct MintedOffer {
    pub url: String,
    pub device_id: String,
}

/// Mints a single-use mobile ticket and encodes its `orca://pair` offer.
pub fn mint_offer(
    store: &PairingStore,
    keys: &HostKeys,
    endpoint: &str,
) -> Result<MintedOffer, String> {
    let (device_id, token) = store
        .mint_ticket(uuid::Uuid::new_v4().to_string())
        .ok_or("random source unavailable")?;
    let offer = Offer {
        v: orca_mobile::pairing::OFFER_VERSION,
        endpoint: endpoint.to_owned(),
        device_token: token,
        public_key_b64: STANDARD.encode(keys.public),
        paired_device_id: Some(device_id.clone()),
        scope: Some(Scope::Mobile),
        relay: None,
        host_descriptor: None,
    };
    let url = encode_offer(&offer, now_ms()).map_err(str::to_owned)?;
    Ok(MintedOffer { url, device_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypair_persists_and_corrupt_file_is_not_overwritten() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = load_or_create_keys(dir.path()).expect("create");
        let again = load_or_create_keys(dir.path()).expect("reload");
        assert_eq!(first.public, again.public);
        fs::write(dir.path().join(KEYPAIR_FILE), b"garbage").expect("write");
        assert!(load_or_create_keys(dir.path()).is_err());
        assert_eq!(
            fs::read(dir.path().join(KEYPAIR_FILE)).expect("read"),
            b"garbage"
        );
    }

    #[test]
    fn minted_offer_round_trips_and_authenticates_once_exchanged() {
        let store = PairingStore::default();
        let keys = new_host_keys();
        let minted = mint_offer(&store, &keys, "ws://127.0.0.1:6768").expect("offer");
        let offer = orca_mobile::pairing::parse_pairing_code(&minted.url, now_ms()).expect("parse");
        assert_eq!(offer.scope, Some(Scope::Mobile));
        assert_eq!(
            offer.paired_device_id.as_deref(),
            Some(minted.device_id.as_str())
        );
        assert_eq!(
            store.authenticate(&offer.device_token, now_ms()).as_deref(),
            Some(minted.device_id.as_str())
        );
    }
}
