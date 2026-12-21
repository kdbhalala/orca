//! Push gateway host proof and send requests (`push-host-proof.ts`, `push-contract`).
use crate::legacy::{SharedKey, derive_shared_key, open_bytes_with_nonce};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;
use std::collections::HashMap;

pub const PROOF_DOMAIN: &str = "orca-push-host-proof/v1";
const CHALLENGE_DOMAIN: &str = "orca-push-host-challenge/v1";
const CLOCK_SKEW_MS: u64 = 30_000;
const MAX_CHALLENGE_WINDOW_MS: u64 = 10_000;
const FIELD_COUNT: usize = 10;

pub struct Challenge {
    pub challenge_id: String,
    pub gateway_ephemeral_public_key_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub expires_at: u64,
}

pub struct ProofContext<'a> {
    pub gateway_origin: &'a str,
    pub host_fingerprint: &'a str,
    pub host_public_key: [u8; 32],
    pub host_secret_key: [u8; 32],
    pub now_ms: u64,
}

fn canonical<const N: usize>(value: &str) -> Option<[u8; N]> {
    let bytes = STANDARD.decode(value).ok()?;
    (STANDARD.encode(&bytes) == value)
        .then_some(bytes)?
        .try_into()
        .ok()
}

fn parse_transcript(t: &[u8]) -> Option<HashMap<String, &[u8]>> {
    let mut fields = HashMap::new();
    let mut at = 0usize;
    let read_u32 = |at: usize| -> Option<usize> {
        Some(u32::from_be_bytes(t.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    while at < t.len() {
        let n = read_u32(at)?;
        let name = std::str::from_utf8(t.get(at + 4..at + 4 + n)?).ok()?;
        at += 4 + n;
        let n = read_u32(at)?;
        let value = t.get(at + 4..at + 4 + n)?;
        at += 4 + n;
        if fields.insert(name.to_string(), value).is_some() {
            return None;
        }
    }
    Some(fields)
}

fn u64_field(v: Option<&&[u8]>) -> Option<u64> {
    let n = u64::from_be_bytes((*v?).try_into().ok()?);
    (n < (1 << 53)).then_some(n)
}

/// Returns the base64 HMAC proof for a valid challenge, or `None` for anything else.
pub fn answer_challenge(challenge: &Challenge, ctx: &ProofContext) -> Option<String> {
    let peer: [u8; 32] = canonical(&challenge.gateway_ephemeral_public_key_b64)?;
    let nonce: [u8; 24] = canonical(&challenge.nonce_b64)?;
    let ciphertext = STANDARD.decode(&challenge.ciphertext_b64).ok()?;
    if STANDARD.encode(&ciphertext) != challenge.ciphertext_b64 {
        return None;
    }
    let key: SharedKey = derive_shared_key(&ctx.host_secret_key, &peer);
    let plain = open_bytes_with_nonce(&key, &nonce, &ciphertext)?;
    let domain = format!("{CHALLENGE_DOMAIN}\0");
    let d = domain.len();
    if plain.len() < d + 36 || &plain[..d] != domain.as_bytes() {
        return None;
    }
    let tlen = u32::from_be_bytes(plain[d..d + 4].try_into().ok()?) as usize;
    let (start, secret_start) = (d + 4, d + 4 + tlen);
    if secret_start + 32 != plain.len() {
        return None;
    }
    let transcript = &plain[start..secret_start];
    let secret = &plain[secret_start..];
    let f = parse_transcript(transcript)?;
    if f.len() != FIELD_COUNT {
        return None;
    }
    let issued = u64_field(f.get("issuedAt"))?;
    let expires = u64_field(f.get("expiresAt"))?;
    let eq = |name: &str, want: &[u8]| f.get(name).is_some_and(|v| *v == want);
    let ok = issued.saturating_sub(CLOCK_SKEW_MS) <= ctx.now_ms
        && ctx.now_ms.saturating_sub(CLOCK_SKEW_MS) <= challenge.expires_at
        && issued <= challenge.expires_at
        && challenge.expires_at - issued <= MAX_CHALLENGE_WINDOW_MS
        && expires == challenge.expires_at
        && eq("protocol", PROOF_DOMAIN.as_bytes())
        && eq("version", &[1])
        && eq("gatewayOrigin", ctx.gateway_origin.as_bytes())
        && eq("gatewayEphemeralPublicKey", &peer)
        && eq("challengeNonce", &nonce)
        && eq("challengeId", challenge.challenge_id.as_bytes())
        && eq("hostFingerprint", ctx.host_fingerprint.as_bytes())
        && eq("hostPublicKey", &ctx.host_public_key);
    if !ok {
        return None;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).ok()?;
    mac.update(format!("{PROOF_DOMAIN}\0ack\0").as_bytes());
    mac.update(transcript);
    Some(STANDARD.encode(mac.finalize().into_bytes()))
}

pub const MAX_REGISTRATION_IDS_PER_SEND: usize = 20;
const TITLE_MAX: usize = 80;
const BODY_MAX: usize = 180;
const MAX_NOTIFICATION_BYTES: usize = 3000;

/// Field order matches the TS schema, so the JSON bytes match `JSON.stringify`.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notification_id: Option<String>,
    pub notification_seq: u64,
    pub notification_epoch: String,
    pub source: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub agent_state: Value,
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_host: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendRequest<'a> {
    v: u8,
    registration_ids: Vec<&'a str>,
    notification: &'a Notification,
}

/// Validates and serializes a `/send` body: deduped ids (first seen order), size and shape limits.
pub fn build_send_request(
    registration_ids: &[String],
    n: &Notification,
) -> Result<Vec<u8>, &'static str> {
    let mut ids: Vec<&str> = Vec::new();
    for id in registration_ids {
        if !ids.contains(&id.as_str()) {
            ids.push(id);
        }
    }
    if ids.is_empty() || ids.len() > MAX_REGISTRATION_IDS_PER_SEND {
        return Err("registrationIds out of bounds");
    }
    let chars = |s: &str| s.chars().count();
    if n.title.is_empty() || chars(&n.title) > TITLE_MAX || chars(&n.body) > BODY_MAX {
        return Err("title or body out of bounds");
    }
    if n.kind.as_deref() == Some("dismiss") && n.notification_id.is_none() {
        return Err("dismiss requires notificationId");
    }
    if n.notification_id.as_deref().is_some_and(|i| {
        i.is_empty() || i.len() > 2048 || !i.bytes().all(|b| (0x20..=0x7e).contains(&b))
    }) {
        return Err("invalid notificationId");
    }
    if serde_json::to_vec(n).map_err(|_| "unserializable")?.len() > MAX_NOTIFICATION_BYTES {
        return Err("notification exceeds provider payload budget");
    }
    let body = SendRequest {
        v: 1,
        registration_ids: ids,
        notification: n,
    };
    serde_json::to_vec(&body).map_err(|_| "unserializable")
}
