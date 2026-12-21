//! Mobile device registry over the ticket and device-key rules, with optional atomic 0600 persistence.
use crate::{
    device_key::{
        DeviceKeyLookup, ForkError, lookup_device_key_row, plan_device_key_fork,
        retired_token_placeholder, sanitize_device_label,
    },
    tickets::{self, Device, ExchangeError, hash_token, matches, plan_signed_in_exchange},
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const DEVICE_REGISTRY_FILENAME: &str = "orca-devices.json";
const MAX_REGISTRY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedDevice {
    device_id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_scope")]
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    parent_device_id: Option<String>,
    #[serde(skip_serializing_if = "is_false", default)]
    ticket: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    credential_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    device_public_key_b64: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    forked_from: Option<String>,
    #[serde(skip_serializing_if = "is_false", default)]
    ephemeral: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    token_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    exchange_token_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    ticket_first_seen_at: Option<u64>,
    #[serde(skip_serializing_if = "is_zero", default)]
    credential_revision: u64,
    #[serde(skip_serializing_if = "is_false", default)]
    bearer_retired: bool,
    #[serde(default)]
    paired_at: u64,
    #[serde(default)]
    last_seen_at: u64,
}

fn default_scope() -> String {
    "mobile".to_owned()
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl From<&Device> for PersistedDevice {
    fn from(d: &Device) -> Self {
        Self {
            device_id: d.device_id.clone(),
            name: d.name.clone(),
            scope: if d.scope.is_empty() {
                default_scope()
            } else {
                d.scope.clone()
            },
            parent_device_id: d.parent_device_id.clone(),
            ticket: d.ticket,
            credential_kind: d.credential_kind.clone(),
            device_public_key_b64: d.device_public_key_b64.clone(),
            forked_from: d.forked_from.clone(),
            ephemeral: d.ephemeral,
            // Only hashes are persisted; plaintext tokens never touch disk.
            token_hash: d.token_hash.clone(),
            exchange_token_hash: d.exchange_token_hash.clone(),
            ticket_first_seen_at: d.ticket_first_seen_at,
            credential_revision: d.credential_revision,
            bearer_retired: d.bearer_retired,
            paired_at: d.paired_at,
            last_seen_at: d.last_seen_at,
        }
    }
}

impl From<PersistedDevice> for Option<Device> {
    fn from(p: PersistedDevice) -> Self {
        if p.device_id.is_empty() {
            return None;
        }
        let scope = if p.scope == "runtime" {
            "runtime".to_owned()
        } else {
            "mobile".to_owned()
        };
        let (credential_kind, device_public_key_b64, forked_from, ephemeral) =
            if p.credential_kind.as_deref() == Some("device-key") {
                (
                    Some("device-key".to_owned()),
                    p.device_public_key_b64
                        .filter(|k| crate::device_key::is_device_public_key_b64(k)),
                    p.forked_from,
                    p.ephemeral,
                )
            } else {
                (None, None, None, false)
            };
        Some(Device {
            device_id: p.device_id,
            name: p.name,
            scope,
            parent_device_id: p.parent_device_id,
            ticket: p.ticket,
            credential_kind,
            device_public_key_b64,
            forked_from,
            ephemeral,
            token_hash: p.token_hash.filter(|h| is_valid_sha256_hex(h)),
            exchange_token_hash: p.exchange_token_hash.filter(|h| is_valid_sha256_hex(h)),
            ticket_first_seen_at: p.ticket_first_seen_at,
            credential_revision: p.credential_revision,
            bearer_retired: p.bearer_retired,
            paired_at: p.paired_at,
            last_seen_at: p.last_seen_at,
        })
    }
}

fn set_owner_only(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn write_registry(path: &Path, devices: &[Device]) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let rows: Vec<PersistedDevice> = devices.iter().map(PersistedDevice::from).collect();
    let json = serde_json::to_vec(&rows).map_err(|e| io::Error::other(e.to_string()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    // Set 0600 on the temp file before writing or renaming so no world-readable window exists.
    set_owner_only(tmp.path())?;
    io::Write::write_all(&mut tmp, &json)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    set_owner_only(path)?;
    Ok(())
}

struct Inner {
    devices: Vec<Device>,
    path: Option<PathBuf>,
}

impl Inner {
    fn save(&self, next: &[Device]) -> io::Result<()> {
        if let Some(path) = &self.path {
            write_registry(path, next)?;
        }
        Ok(())
    }
}

pub struct PairingStore(Mutex<Inner>);

impl Default for PairingStore {
    fn default() -> Self {
        Self(Mutex::new(Inner {
            devices: Vec::new(),
            path: None,
        }))
    }
}

pub fn random_token() -> Option<String> {
    tickets::random_token_hex()
}

impl PairingStore {
    /// Opens or creates a persisted registry at `path` (0600). Unreadable/corrupt files fail closed.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let devices = if path.exists() {
            let meta = fs::metadata(&path)?;
            if meta.len() > MAX_REGISTRY_BYTES {
                return Err(io::Error::other(format!(
                    "Device registry at {} exceeds size limit",
                    path.display()
                )));
            }
            let _ = set_owner_only(&path);
            let raw = fs::read(&path)?;
            let parsed: Vec<PersistedDevice> = serde_json::from_slice(&raw).map_err(|_| {
                io::Error::other(format!(
                    "Cannot parse the device registry at {}; refusing to overwrite it",
                    path.display()
                ))
            })?;
            let loaded_len = parsed.len();
            let all: Vec<Device> = parsed
                .into_iter()
                .filter_map(Option::<Device>::from)
                .collect();
            if all.len() != loaded_len {
                return Err(io::Error::other(format!(
                    "Device registry at {} contains malformed rows; refusing to overwrite it",
                    path.display()
                )));
            }
            let before = all.len();
            let live: Vec<Device> = all.into_iter().filter(|d| !d.ephemeral).collect();
            if live.len() != before {
                write_registry(&path, &live)?;
            }
            live
        } else {
            Vec::new()
        };
        Ok(Self(Mutex::new(Inner {
            devices,
            path: Some(path),
        })))
    }

    /// Returns `(device_id, pairing_token)` for a fresh single-use ticket.
    pub fn mint_ticket(&self, device_id: String) -> Option<(String, String)> {
        self.mint_ticket_at(device_id, 0)
    }

    /// Returns `(device_id, pairing_token)` for a fresh single-use ticket with timestamp.
    pub fn mint_ticket_at(&self, device_id: String, now_ms: u64) -> Option<(String, String)> {
        let token = random_token()?;
        let row = Device {
            device_id: device_id.clone(),
            scope: "mobile".to_owned(),
            ticket: true,
            token_hash: Some(hash_token(&token)),
            paired_at: now_ms,
            ..Device::default()
        };
        let mut inner = self.0.lock().ok()?;
        let mut next = inner.devices.clone();
        next.push(row);
        inner.save(&next).ok()?;
        inner.devices = next;
        Some((device_id, token))
    }

    /// The device id a token signs in as; the first sign-in starts the exchange window, an
    /// exchange token retires the pairing token.
    pub fn authenticate(&self, token: &str, now_ms: u64) -> Option<String> {
        let mut inner = self.0.lock().ok()?;
        let at = inner.devices.iter().position(|d| {
            matches(&d.token_hash, token) || tickets::is_exchange_sign_in(d, token)
        })?;
        let mut next = inner.devices.clone();
        let mut dirty = false;
        if tickets::is_exchange_sign_in(&next[at], token) {
            next[at] = tickets::promote_exchanged_ticket(&next[at]).ok()?;
            next[at].last_seen_at = now_ms;
            dirty = true;
        } else if next[at].ticket && next[at].ticket_first_seen_at.is_none() {
            next[at].ticket_first_seen_at = Some(now_ms);
            next[at].last_seen_at = now_ms;
            dirty = true;
        }
        if dirty {
            inner.save(&next).ok()?;
            inner.devices = next;
        }
        Some(inner.devices[at].device_id.clone())
    }

    pub fn exchange(
        &self,
        device_id: &str,
        exchange_token: &str,
        now_ms: u64,
    ) -> Result<(), ExchangeError> {
        let mut inner = self.0.lock().map_err(|_| ExchangeError::DeviceNotFound)?;
        let next = plan_signed_in_exchange(&inner.devices, device_id, exchange_token, now_ms)?;
        inner
            .save(&next)
            .map_err(|_| ExchangeError::DeviceNotFound)?;
        inner.devices = next;
        Ok(())
    }

    pub fn get_device(&self, device_id: &str) -> Option<Device> {
        self.0
            .lock()
            .ok()?
            .devices
            .iter()
            .find(|d| d.device_id == device_id)
            .cloned()
    }

    pub fn lookup_device_key(&self, device_id: &str) -> DeviceKeyLookup {
        let Ok(inner) = self.0.lock() else {
            return DeviceKeyLookup::Unavailable;
        };
        lookup_device_key_row(&inner.devices, device_id)
    }

    pub fn fork_device_key(
        &self,
        legacy_device_id: &str,
        new_device_id: String,
        device_public_key_b64: &str,
        label: Option<&str>,
        now_ms: u64,
        ephemeral: bool,
    ) -> Result<Device, ForkError> {
        let mut inner = self.0.lock().map_err(|_| ForkError::DeviceNotFound)?;
        let fallback = inner
            .devices
            .iter()
            .find(|d| d.device_id == legacy_device_id)
            .map(|d| d.name.as_str())
            .unwrap_or("");
        let clean_label = sanitize_device_label(label, fallback);
        let outcome = plan_device_key_fork(
            &inner.devices,
            legacy_device_id,
            new_device_id,
            device_public_key_b64,
            &clean_label,
            now_ms,
            ephemeral,
        )?;
        if outcome.created {
            inner
                .save(&outcome.next_devices)
                .map_err(|_| ForkError::DeviceNotFound)?;
            inner.devices = outcome.next_devices;
        }
        Ok(outcome.entry)
    }

    pub fn refresh_device_label(&self, device_id: &str, label: Option<&str>) {
        let Some(raw) = label else { return };
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        let Some(at) = inner.devices.iter().position(|d| d.device_id == device_id) else {
            return;
        };
        let clean = sanitize_device_label(Some(raw), &inner.devices[at].name);
        if clean != inner.devices[at].name {
            let mut next = inner.devices.clone();
            next[at].name = clean;
            if inner.save(&next).is_ok() {
                inner.devices = next;
            }
        }
    }

    pub fn retire_forked_ticket(&self, signed_in_device_id: &str, now_ms: u64) {
        let Some(placeholder) = retired_token_placeholder() else {
            return;
        };
        let replacement_hash = hash_token(&placeholder);
        let Ok(mut inner) = self.0.lock() else {
            return;
        };
        let mut next = tickets::plan_forked_ticket_retirement(
            &inner.devices,
            signed_in_device_id,
            &replacement_hash,
        )
        .unwrap_or_else(|| inner.devices.clone());
        let mut dirty = next != inner.devices;
        if let Some(row) = next.iter_mut().find(|d| d.device_id == signed_in_device_id)
            && row.last_seen_at < now_ms
        {
            row.last_seen_at = now_ms;
            dirty = true;
        }
        if dirty && inner.save(&next).is_ok() {
            inner.devices = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_retires_the_pairing_token_on_first_sign_in() {
        let store = PairingStore::default();
        let (id, pairing) = store.mint_ticket("d1".into()).unwrap();
        assert_eq!(store.authenticate(&pairing, 1_000).as_deref(), Some("d1"));
        store.exchange(&id, "replacement-token", 2_000).unwrap();
        assert_eq!(store.authenticate(&pairing, 3_000).as_deref(), Some("d1"));
        assert_eq!(
            store.authenticate("replacement-token", 4_000).as_deref(),
            Some("d1")
        );
        assert_eq!(store.authenticate(&pairing, 5_000), None);
        assert_eq!(
            store.exchange(&id, "another", 6_000),
            Err(ExchangeError::NotATicket)
        );
    }

    #[test]
    fn exchange_after_window_is_refused() {
        let store = PairingStore::default();
        let (id, pairing) = store.mint_ticket("d1".into()).unwrap();
        store.authenticate(&pairing, 0);
        assert_eq!(
            store.exchange(&id, "late", tickets::TICKET_EXCHANGE_WINDOW_MS + 1),
            Err(ExchangeError::TicketWindowClosed)
        );
    }

    #[test]
    fn persisted_registry_survives_restart_with_0600_and_hashes_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DEVICE_REGISTRY_FILENAME);
        let (id, pairing) = {
            let store = PairingStore::open(&path).unwrap();
            let (id, pairing) = store.mint_ticket_at("dev-1".into(), 1_000).unwrap();
            assert_eq!(
                store.authenticate(&pairing, 1_500).as_deref(),
                Some("dev-1")
            );
            store.exchange(&id, "replacement-xyz", 2_000).unwrap();
            (id, pairing)
        };
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(&pairing));
        assert!(!raw.contains("replacement-xyz"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let reloaded = PairingStore::open(&path).unwrap();
        assert_eq!(
            reloaded.authenticate("replacement-xyz", 3_000).as_deref(),
            Some(id.as_str())
        );
        assert_eq!(reloaded.authenticate(&pairing, 3_500), None);
    }

    #[test]
    fn corrupt_registry_fails_closed_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DEVICE_REGISTRY_FILENAME);
        fs::write(&path, b"{not valid json").unwrap();
        assert!(PairingStore::open(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{not valid json");
    }
}
