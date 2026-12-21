//! Single-use pairing tickets (`pairing-ticket-exchange.ts`, `device-token-hash.ts`); stored rows carry hashes only.
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub const TICKET_EXCHANGE_WINDOW_MS: u64 = 10 * 60_000;
pub const MAX_PAIRING_TOKEN_LENGTH: usize = 512;

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Device {
    pub device_id: String,
    pub name: String,
    pub scope: String,
    pub parent_device_id: Option<String>,
    pub ticket: bool,
    pub credential_kind: Option<String>,
    pub device_public_key_b64: Option<String>,
    pub forked_from: Option<String>,
    pub ephemeral: bool,
    pub token_hash: Option<String>,
    pub exchange_token_hash: Option<String>,
    pub ticket_first_seen_at: Option<u64>,
    pub credential_revision: u64,
    pub bearer_retired: bool,
    pub paired_at: u64,
    pub last_seen_at: u64,
}

pub(crate) fn random_token_hex() -> Option<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Debug, PartialEq, Eq)]
pub enum ExchangeError {
    DeviceNotFound,
    NotATicket,
    DelegatedDevice,
    TicketAlreadyExchanged,
    DeviceTokenInUse,
    TicketWindowClosed,
    TicketExchangePending,
}

pub fn hash_token(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

pub(crate) fn matches(stored: &Option<String>, candidate: &str) -> bool {
    if candidate.is_empty() || candidate.len() > MAX_PAIRING_TOKEN_LENGTH {
        return false;
    }
    stored
        .as_ref()
        .is_some_and(|s| bool::from(s.as_bytes().ct_eq(hash_token(candidate).as_bytes())))
}

pub fn is_within_ticket_window(row: &Device, at: u64) -> bool {
    row.ticket_first_seen_at
        .is_some_and(|first| at.saturating_sub(first) <= TICKET_EXCHANGE_WINDOW_MS)
}

/// The client proposes its own replacement token; the pairing token keeps working until first sign-in with it.
pub fn plan_ticket_exchange(
    devices: &[Device],
    device_id: &str,
    presented_token: &str,
    exchange_token: &str,
    now_ms: u64,
) -> Result<Vec<Device>, ExchangeError> {
    use ExchangeError::*;
    let row = devices
        .iter()
        .find(|d| d.device_id == device_id)
        .ok_or(DeviceNotFound)?;
    if row.parent_device_id.is_some() {
        return Err(DelegatedDevice);
    }
    if !row.ticket || row.credential_kind.is_some() || row.token_hash.is_none() {
        return Err(NotATicket);
    }
    if !matches(&row.token_hash, presented_token) {
        return Err(TicketAlreadyExchanged);
    }
    plan_signed_in_exchange(devices, device_id, exchange_token, now_ms)
}

/// Same as `plan_ticket_exchange` for a caller already signed in with the pairing token.
pub fn plan_signed_in_exchange(
    devices: &[Device],
    device_id: &str,
    exchange_token: &str,
    now_ms: u64,
) -> Result<Vec<Device>, ExchangeError> {
    use ExchangeError::*;
    let row = devices
        .iter()
        .find(|d| d.device_id == device_id)
        .ok_or(DeviceNotFound)?;
    if row.parent_device_id.is_some() {
        return Err(DelegatedDevice);
    }
    if !row.ticket || row.credential_kind.is_some() || row.token_hash.is_none() {
        return Err(NotATicket);
    }
    if matches(&row.exchange_token_hash, exchange_token) {
        return Ok(devices.to_vec());
    }
    if row.exchange_token_hash.is_some() {
        return Err(TicketExchangePending);
    }
    if !is_within_ticket_window(row, now_ms) {
        return Err(TicketWindowClosed);
    }
    if devices.iter().any(|d| {
        matches(&d.token_hash, exchange_token) || matches(&d.exchange_token_hash, exchange_token)
    }) {
        return Err(DeviceTokenInUse);
    }
    let hash = hash_token(exchange_token);
    Ok(devices
        .iter()
        .map(|d| {
            if d.device_id == row.device_id {
                Device {
                    exchange_token_hash: Some(hash.clone()),
                    ..d.clone()
                }
            } else {
                d.clone()
            }
        })
        .collect())
}

/// The row after its client first signed in with the replacement; retires the pairing token.
pub fn promote_exchanged_ticket(row: &Device) -> Result<Device, ExchangeError> {
    let promoted = row
        .exchange_token_hash
        .clone()
        .ok_or(ExchangeError::NotATicket)?;
    Ok(Device {
        token_hash: Some(promoted),
        exchange_token_hash: None,
        ticket: false,
        credential_revision: row.credential_revision + 1,
        ..row.clone()
    })
}

pub fn is_exchange_sign_in(device: &Device, token: &str) -> bool {
    matches(&device.exchange_token_hash, token)
}

/// Retires a ticket row once a non-ephemeral device-key fork signs in with its key.
pub fn plan_forked_ticket_retirement(
    devices: &[Device],
    signed_in_device_id: &str,
    replacement_token_hash: &str,
) -> Option<Vec<Device>> {
    let fork = devices
        .iter()
        .find(|d| d.device_id == signed_in_device_id)?;
    if fork.credential_kind.as_deref() != Some("device-key") || fork.ephemeral {
        return None;
    }
    let anchor_id = fork.forked_from.as_deref()?;
    let ticket = devices.iter().find(|d| d.device_id == anchor_id)?;
    if !ticket.ticket
        || ticket.token_hash.is_none()
        || ticket.parent_device_id.is_some()
        || ticket.exchange_token_hash.is_some()
        || !is_within_ticket_window(ticket, fork.paired_at)
    {
        return None;
    }
    let mut next = devices.to_vec();
    if let Some(row) = next.iter_mut().find(|d| d.device_id == anchor_id) {
        row.token_hash = Some(replacement_token_hash.to_owned());
        row.exchange_token_hash = None;
        row.ticket = false;
        row.bearer_retired = true;
        row.credential_revision += 1;
    }
    Some(next)
}
