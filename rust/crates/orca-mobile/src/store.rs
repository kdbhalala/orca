//! In-memory mobile device registry over the ticket rules: mint, sign in, exchange.
use crate::tickets::{self, Device, ExchangeError, hash_token, matches, plan_signed_in_exchange};
use std::sync::Mutex;

#[derive(Default)]
pub struct PairingStore(Mutex<Vec<Device>>);

pub fn random_token() -> Option<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl PairingStore {
    /// Returns `(device_id, pairing_token)` for a fresh single-use ticket.
    pub fn mint_ticket(&self, device_id: String) -> Option<(String, String)> {
        let token = random_token()?;
        let row = Device {
            device_id: device_id.clone(),
            ticket: true,
            token_hash: Some(hash_token(&token)),
            ..Device::default()
        };
        self.0.lock().ok()?.push(row);
        Some((device_id, token))
    }

    /// The device id a token signs in as; the first sign-in starts the exchange window, an
    /// exchange token retires the pairing token.
    pub fn authenticate(&self, token: &str, now_ms: u64) -> Option<String> {
        let mut rows = self.0.lock().ok()?;
        let at = rows.iter().position(|d| {
            matches(&d.token_hash, token) || tickets::is_exchange_sign_in(d, token)
        })?;
        if tickets::is_exchange_sign_in(&rows[at], token) {
            rows[at] = tickets::promote_exchanged_ticket(&rows[at]).ok()?;
        } else if rows[at].ticket && rows[at].ticket_first_seen_at.is_none() {
            rows[at].ticket_first_seen_at = Some(now_ms);
        }
        Some(rows[at].device_id.clone())
    }

    pub fn exchange(
        &self,
        device_id: &str,
        exchange_token: &str,
        now_ms: u64,
    ) -> Result<(), ExchangeError> {
        let mut rows = self.0.lock().map_err(|_| ExchangeError::DeviceNotFound)?;
        *rows = plan_signed_in_exchange(&rows, device_id, exchange_token, now_ms)?;
        Ok(())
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
}
