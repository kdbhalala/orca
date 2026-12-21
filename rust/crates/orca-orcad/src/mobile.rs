//! Mobile mount: persisted E2EE keypair, the device registry adapter and pairing offer minting.
use base64::{Engine, engine::general_purpose::STANDARD};
use orca_mobile::{
    desktop::{HostKeys, new_host_keys},
    device_key::{
        DeviceKeyLookup as MobileKeyLookup, ProofPurpose, is_device_proof_b64,
        is_device_public_key_b64, verify_device_proof,
    },
    pairing::{Offer, Scope, encode_offer},
    store::PairingStore,
};
use orca_rpc::{
    CallContext, Caller, Device, DeviceKeyLookup, DeviceRegistry, RpcError, Scope as RpcScope,
};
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

    fn lookup_device_key(&self, device_id: &str) -> Option<DeviceKeyLookup> {
        Some(match self.0.lookup_device_key(device_id) {
            MobileKeyLookup::Found {
                device,
                device_public_key_b64,
            } => DeviceKeyLookup::Found {
                device: Device {
                    id: device.device_id,
                    scope: if device.scope == "runtime" {
                        RpcScope::Runtime {
                            desktop_control: false,
                        }
                    } else {
                        RpcScope::Mobile
                    },
                },
                device_public_key_b64,
            },
            MobileKeyLookup::Unknown => DeviceKeyLookup::Unknown,
            MobileKeyLookup::NotKeyed => DeviceKeyLookup::NotKeyed,
            MobileKeyLookup::Refused => DeviceKeyLookup::Refused,
            MobileKeyLookup::Unavailable => DeviceKeyLookup::Unavailable,
        })
    }

    fn on_device_key_authenticated(&self, device_id: &str) {
        self.0.retire_forked_ticket(device_id, now_ms());
    }
}

/// Handles `pairing.registerDeviceKey` matching `registerSocketDeviceKey`.
pub fn register_device_key(
    store: Option<&PairingStore>,
    params: &Value,
    caller: &Caller,
    ctx: &CallContext,
) -> Result<Value, RpcError> {
    let (Some(store), Caller::Paired(device)) = (store, caller) else {
        return Err(RpcError::new(
            "runtime_error",
            "device_key_registration_unavailable",
        ));
    };
    let Some(transcript_hash) = ctx.transcript_hash_b64.as_deref() else {
        return Err(RpcError::new(
            "runtime_error",
            "device_key_requires_e2ee_v2",
        ));
    };
    let Some(obj) = params.as_object() else {
        return Err(RpcError::new("invalid_argument", "Invalid params"));
    };
    let allowed = [
        "devicePublicKeyB64",
        "deviceProofB64",
        "deviceLabel",
        "ephemeral",
    ];
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(RpcError::new("invalid_argument", "Unexpected parameter"));
    }
    let pk = obj
        .get("devicePublicKeyB64")
        .and_then(Value::as_str)
        .filter(|k| is_device_public_key_b64(k))
        .ok_or_else(|| RpcError::new("invalid_argument", "expected a 32-byte Ed25519 key"))?;
    let proof = obj
        .get("deviceProofB64")
        .and_then(Value::as_str)
        .filter(|s| is_device_proof_b64(s))
        .ok_or_else(|| RpcError::new("invalid_argument", "expected a 64-byte signature"))?;
    let label = match obj.get("deviceLabel") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.len() <= 256 => Some(s.as_str()),
        _ => return Err(RpcError::new("invalid_argument", "Invalid deviceLabel")),
    };
    let ephemeral = match obj.get("ephemeral") {
        None => false,
        Some(Value::Bool(true)) => true,
        _ => return Err(RpcError::new("invalid_argument", "Invalid ephemeral")),
    };
    if !verify_device_proof(pk, proof, ProofPurpose::Register, transcript_hash) {
        return Err(RpcError::new("runtime_error", "bad_proof"));
    }
    let legacy = store
        .get_device(&device.id)
        .ok_or_else(|| RpcError::new("unauthorized", "unauthorized"))?;
    let refresh = legacy.scope == "mobile"
        && legacy.credential_kind.as_deref() == Some("device-key")
        && legacy.parent_device_id.is_none()
        && !legacy.ephemeral;
    if refresh && legacy.device_public_key_b64.as_deref() != Some(pk) {
        return Err(RpcError::new("runtime_error", "bad_proof"));
    }
    let entry = if refresh {
        legacy
    } else {
        store
            .fork_device_key(
                &device.id,
                uuid::Uuid::new_v4().to_string(),
                pk,
                label,
                now_ms(),
                ephemeral,
            )
            .map_err(|e| RpcError::new("runtime_error", e.code()))?
    };
    if entry.scope == "mobile" {
        store.refresh_device_label(&entry.device_id, label);
    }
    Ok(json!({
        "deviceId": entry.device_id,
        "credentialRevision": entry.credential_revision,
    }))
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
        .mint_ticket_at(uuid::Uuid::new_v4().to_string(), now_ms())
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
