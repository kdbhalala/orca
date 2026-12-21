//! Pairing offers: `orca://pair?code=<base64url(json)>` (`pairing.ts`, `mobile-relay-pairing-offer.ts`).
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const OFFER_VERSION: u8 = 2;
pub const CODE_MAX_CHARACTERS: usize = 128 * 1024;
pub const INPUT_MAX_CHARACTERS: usize = CODE_MAX_CHARACTERS + 1024;
const MAX_INVITE_TTL_MS: u64 = 10 * 60 * 1000;
const INVITE_EXPIRY_CLOCK_SKEW_MS: u64 = 30 * 1000;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Mobile,
    Runtime,
}

/// Field order is the TS zod output order, which `JSON.stringify` preserves.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Relay {
    pub v: u8,
    pub director_url: String,
    pub cell_url: String,
    pub assignment_epoch: u64,
    pub relay_host_id: String,
    pub invite_token: String,
    pub e2ee_framing: u8,
    pub invite_expires_at: u64,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub v: u8,
    pub endpoint: String,
    pub device_token: String,
    pub public_key_b64: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub paired_device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scope: Option<Scope>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub relay: Option<Relay>,
    /// Opaque: a descriptor this build cannot read is never a reason to refuse pairing.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub host_descriptor: Option<Value>,
}

fn url_safe(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn canonical_https_origin(value: &str) -> bool {
    let Some(host) = value.strip_prefix("https://") else {
        return false;
    };
    value.len() <= 2048
        && !host.is_empty()
        && host == host.to_ascii_lowercase()
        && !host.contains(['/', '?', '#', '@', ' ', '\\'])
}

fn canonical_key(value: &str) -> bool {
    value.len() == 44
        && STANDARD
            .decode(value)
            .is_ok_and(|b| b.len() == 32 && STANDARD.encode(b) == value)
}

impl Offer {
    pub fn validate(&self, now_ms: u64) -> Result<(), &'static str> {
        let within = |s: &str, max: usize| !s.is_empty() && s.len() <= max;
        if self.v != OFFER_VERSION {
            return Err("unsupported version");
        }
        if !within(&self.endpoint, 16 * 1024)
            || !within(&self.device_token, 64 * 1024)
            || !within(&self.public_key_b64, 4 * 1024)
            || self
                .paired_device_id
                .as_deref()
                .is_some_and(|d| !within(d, 128))
        {
            return Err("field out of bounds");
        }
        let Some(relay) = &self.relay else {
            return Ok(());
        };
        if self.scope == Some(Scope::Runtime) {
            return Err("Relay is invalid for runtime scope");
        }
        if !canonical_key(&self.public_key_b64) {
            return Err("Relay offers require a canonical 32-byte public key");
        }
        if relay.v != 1
            || relay.e2ee_framing != 2
            || !canonical_https_origin(&relay.director_url)
            || !canonical_https_origin(&relay.cell_url)
            || relay.assignment_epoch >= 1 << 53
            || !url_safe(&relay.relay_host_id, 16)
            || !url_safe(&relay.invite_token, 43)
        {
            return Err("invalid relay fields");
        }
        if relay.invite_expires_at <= now_ms
            || relay.invite_expires_at > now_ms + MAX_INVITE_TTL_MS + INVITE_EXPIRY_CLOCK_SKEW_MS
        {
            return Err("Expected a future invite expiry no more than 10 minutes away");
        }
        Ok(())
    }
}

pub fn encode_offer(offer: &Offer, now_ms: u64) -> Result<String, &'static str> {
    offer.validate(now_ms)?;
    let json = serde_json::to_vec(offer).map_err(|_| "unserializable offer")?;
    let code = URL_SAFE_NO_PAD.encode(json);
    if code.len() > CODE_MAX_CHARACTERS {
        return Err("Pairing offer exceeds safe size");
    }
    Ok(format!("orca://pair?code={code}"))
}

fn decode_code(code: &str, now_ms: u64) -> Option<Offer> {
    let normalized: String = code
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    let offer: Offer = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(normalized).ok()?).ok()?;
    offer.validate(now_ms).ok()?;
    Some(offer)
}

/// Accepts the copied deep link or the bare code, like the mobile paste field.
pub fn parse_pairing_code(input: &str, now_ms: u64) -> Option<Offer> {
    if input.len() > INPUT_MAX_CHARACTERS {
        return None;
    }
    let trimmed = input.trim();
    if trimmed.to_ascii_lowercase().starts_with("orca://") {
        let rest = trimmed.get("orca://".len()..)?;
        let (host, query) = rest.split_once('?')?;
        if !host.eq_ignore_ascii_case("pair") && !host.eq_ignore_ascii_case("pair/") {
            return None;
        }
        let code = query.split('&').find_map(|p| p.strip_prefix("code="))?;
        return decode_code(code, now_ms);
    }
    decode_code(trimmed, now_ms)
}
