//! Device-key proofs, label sanitization, and key-fork planning (`device-key-proof.ts`, `device-key-fork.ts`).
use crate::tickets::{Device, random_token_hex};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};

pub const DEVICE_KEY_CAPABILITY: &str = "pairing.device-key.v1";
pub const DEVICE_KEY_EPHEMERAL_CAPABILITY: &str = "pairing.device-key-ephemeral.v1";
pub const DEVICE_LABEL_REFRESH_CAPABILITY: &str = "pairing.device-label-refresh.v1";
pub const E2EE_V2_TOKEN_CAPABILITIES_CAPABILITY: &str = "pairing.e2ee-v2-token-capabilities.v1";
pub const E2EE_V2_AES256GCM_CAPABILITY: &str = "pairing.e2ee-v2-aes256gcm.v1";

pub const REGISTER_DEVICE_KEY_METHOD: &str = "pairing.registerDeviceKey";
pub const MAX_FORKS_PER_TOKEN_ROW: usize = 32;

const PROOF_DOMAIN: &str = "orca-device-proof/v1";
const PUBLIC_KEY_BYTES: usize = 32;
const SIGNATURE_BYTES: usize = 64;
const TRANSCRIPT_HASH_BYTES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofPurpose {
    Auth,
    Redeem,
    Register,
    ShareSend,
}

impl ProofPurpose {
    fn as_str(self) -> &'static str {
        match self {
            ProofPurpose::Auth => "auth",
            ProofPurpose::Redeem => "redeem",
            ProofPurpose::Register => "register",
            ProofPurpose::ShareSend => "share-send",
        }
    }
}

/// `orca-device-proof/v1\0<purpose>\0<transcriptHash>`.
pub fn encode_proof_message(purpose: ProofPurpose, transcript_hash: &[u8; 32]) -> Vec<u8> {
    let prefix = format!("{PROOF_DOMAIN}\0{}\0", purpose.as_str());
    let mut out = Vec::with_capacity(prefix.len() + TRANSCRIPT_HASH_BYTES);
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(transcript_hash);
    out
}

fn decode_canonical<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.is_empty() || value.len() > 256 {
        return None;
    }
    let bytes = STANDARD.decode(value).ok()?;
    if bytes.len() != N || STANDARD.encode(&bytes) != value {
        return None;
    }
    bytes.try_into().ok()
}

pub fn is_device_public_key_b64(value: &str) -> bool {
    decode_canonical::<PUBLIC_KEY_BYTES>(value).is_some()
}

pub fn is_device_proof_b64(value: &str) -> bool {
    decode_canonical::<SIGNATURE_BYTES>(value).is_some()
}

pub fn verify_device_proof(
    device_public_key_b64: &str,
    device_proof_b64: &str,
    purpose: ProofPurpose,
    transcript_hash_b64: &str,
) -> bool {
    let (Some(pk_bytes), Some(sig_bytes), Some(hash_bytes)) = (
        decode_canonical::<PUBLIC_KEY_BYTES>(device_public_key_b64),
        decode_canonical::<SIGNATURE_BYTES>(device_proof_b64),
        decode_canonical::<TRANSCRIPT_HASH_BYTES>(transcript_hash_b64),
    ) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&pk_bytes) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_bytes);
    let msg = encode_proof_message(purpose, &hash_bytes);
    key.verify_strict(&msg, &sig).is_ok()
}

fn is_stripped_label_char(c: char) -> bool {
    // Control, format/bidi (Cf), line/paragraph separators (Zl/Zp).
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202F}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// Remove controls/bidi and collapse whitespace; limit to 64 UTF-16 code units.
pub fn sanitize_device_label(value: Option<&str>, fallback: &str) -> String {
    let Some(raw) = value else {
        return fallback.to_owned();
    };
    let stripped: String = raw
        .chars()
        .filter(|&c| !is_stripped_label_char(c))
        .collect();
    let collapsed = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return fallback.to_owned();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in collapsed.chars() {
        let next = ch.len_utf16();
        if units + next > 64 {
            break;
        }
        out.push(ch);
        units += next;
    }
    if out.is_empty() {
        fallback.to_owned()
    } else {
        out
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ForkError {
    DeviceNotFound,
    DeviceAlreadyKeyed,
    DelegatedDevice,
    DeviceKeyInUse,
    TooManyDeviceKeys,
}

impl ForkError {
    pub fn code(&self) -> &'static str {
        match self {
            ForkError::DeviceNotFound => "device_not_found",
            ForkError::DeviceAlreadyKeyed => "device_already_keyed",
            ForkError::DelegatedDevice => "delegated_device",
            ForkError::DeviceKeyInUse => "device_key_in_use",
            ForkError::TooManyDeviceKeys => "too_many_device_keys",
        }
    }
}

pub struct ForkOutcome {
    pub next_devices: Vec<Device>,
    pub entry: Device,
    pub created: bool,
}

/// Fork a token row to a keyed row while retaining the token row for other holders/retries.
pub fn plan_device_key_fork(
    devices: &[Device],
    legacy_device_id: &str,
    new_device_id: String,
    device_public_key_b64: &str,
    label: &str,
    now_ms: u64,
    ephemeral: bool,
) -> Result<ForkOutcome, ForkError> {
    let legacy = devices
        .iter()
        .find(|d| d.device_id == legacy_device_id)
        .ok_or(ForkError::DeviceNotFound)?;
    if legacy.credential_kind.as_deref() == Some("device-key") || legacy.token_hash.is_none() {
        return Err(ForkError::DeviceAlreadyKeyed);
    }
    if legacy.parent_device_id.is_some() {
        return Err(ForkError::DelegatedDevice);
    }
    let same_key: Vec<&Device> = devices
        .iter()
        .filter(|d| d.device_public_key_b64.as_deref() == Some(device_public_key_b64))
        .collect();
    if let Some(existing) = same_key
        .iter()
        .find(|d| d.forked_from.as_deref() == Some(legacy_device_id))
    {
        return Ok(ForkOutcome {
            next_devices: devices.to_vec(),
            entry: (*existing).clone(),
            created: false,
        });
    }
    if !same_key.is_empty() {
        return Err(ForkError::DeviceKeyInUse);
    }
    let fork_count = devices
        .iter()
        .filter(|d| d.forked_from.as_deref() == Some(legacy_device_id))
        .count();
    if fork_count >= MAX_FORKS_PER_TOKEN_ROW {
        return Err(ForkError::TooManyDeviceKeys);
    }
    let entry = Device {
        device_id: new_device_id,
        name: label.to_owned(),
        scope: legacy.scope.clone(),
        parent_device_id: None,
        ticket: false,
        credential_kind: Some("device-key".to_owned()),
        device_public_key_b64: Some(device_public_key_b64.to_owned()),
        forked_from: Some(legacy.device_id.clone()),
        ephemeral,
        token_hash: None,
        exchange_token_hash: None,
        ticket_first_seen_at: None,
        credential_revision: 0,
        bearer_retired: false,
        paired_at: now_ms,
        last_seen_at: now_ms,
    };
    let mut next_devices = devices.to_vec();
    next_devices.push(entry.clone());
    Ok(ForkOutcome {
        next_devices,
        entry,
        created: true,
    })
}

/// Generates an opaque hex placeholder used when retiring an anchor row's bearer hash.
pub(crate) fn retired_token_placeholder() -> Option<String> {
    random_token_hex()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKeyLookup {
    Found {
        device: Box<Device>,
        device_public_key_b64: String,
    },
    Unknown,
    NotKeyed,
    Refused,
    Unavailable,
}

pub fn lookup_device_key_row(devices: &[Device], device_id: &str) -> DeviceKeyLookup {
    let Some(row) = devices.iter().find(|d| d.device_id == device_id) else {
        return DeviceKeyLookup::Unknown;
    };
    if row.credential_kind.as_deref() != Some("device-key") {
        return DeviceKeyLookup::NotKeyed;
    }
    let Some(key) = row
        .device_public_key_b64
        .as_deref()
        .filter(|k| is_device_public_key_b64(k))
    else {
        return DeviceKeyLookup::NotKeyed;
    };
    DeviceKeyLookup::Found {
        device: Box::new(row.clone()),
        device_public_key_b64: key.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn verifies_ed25519_proof_and_rejects_wrong_purpose_or_hash() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk_b64 = STANDARD.encode(sk.verifying_key().to_bytes());
        let hash = [0x42u8; 32];
        let hash_b64 = STANDARD.encode(hash);
        let sig = sk.sign(&encode_proof_message(ProofPurpose::Register, &hash));
        let sig_b64 = STANDARD.encode(sig.to_bytes());

        assert!(verify_device_proof(
            &pk_b64,
            &sig_b64,
            ProofPurpose::Register,
            &hash_b64
        ));
        assert!(!verify_device_proof(
            &pk_b64,
            &sig_b64,
            ProofPurpose::Auth,
            &hash_b64
        ));
        let other_hash = STANDARD.encode([0x43u8; 32]);
        assert!(!verify_device_proof(
            &pk_b64,
            &sig_b64,
            ProofPurpose::Register,
            &other_hash
        ));
    }

    #[test]
    fn sanitize_strips_controls_and_caps_utf16() {
        assert_eq!(
            sanitize_device_label(Some("  iPhone\u{202E}   16\nPro  "), "fallback"),
            "iPhone 16Pro"
        );
        assert_eq!(sanitize_device_label(Some("\u{200B}  "), "fb"), "fb");
        let long = "a".repeat(100);
        assert_eq!(sanitize_device_label(Some(&long), "fb").len(), 64);
    }

    #[test]
    fn fork_is_idempotent_and_rejects_key_reuse() {
        let legacy = Device {
            device_id: "leg".into(),
            name: "Phone".into(),
            scope: "mobile".into(),
            token_hash: Some(crate::tickets::hash_token("tok")),
            ticket: true,
            ..Device::default()
        };
        let pk = STANDARD.encode([9u8; 32]);
        let first = plan_device_key_fork(
            std::slice::from_ref(&legacy),
            "leg",
            "f1".into(),
            &pk,
            "iOS",
            10,
            false,
        )
        .unwrap();
        assert!(first.created);
        assert_eq!(first.entry.forked_from.as_deref(), Some("leg"));
        assert!(first.entry.token_hash.is_none());

        let second = plan_device_key_fork(
            &first.next_devices,
            "leg",
            "f2".into(),
            &pk,
            "iOS",
            11,
            false,
        )
        .unwrap();
        assert!(!second.created);
        assert_eq!(second.entry.device_id, "f1");

        let other = Device {
            device_id: "other".into(),
            token_hash: Some(crate::tickets::hash_token("tok2")),
            ..Device::default()
        };
        let mut both = first.next_devices;
        both.push(other);
        assert_eq!(
            plan_device_key_fork(&both, "other", "f3".into(), &pk, "iOS", 12, false).err(),
            Some(ForkError::DeviceKeyInUse)
        );
    }
}
