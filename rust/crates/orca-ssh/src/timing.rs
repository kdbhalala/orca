use std::time::{Duration, Instant};

// Mirror src/main/ssh/connection/ssh-connection-timing.ts and ssh-reconnect-ladder.ts.
pub const INITIAL_RETRY_ATTEMPTS: usize = 5;
pub const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(2_000);
pub const RECONNECT_BACKOFF_MS: [u64; 9] = [
    1_000, 2_000, 5_000, 5_000, 10_000, 10_000, 10_000, 30_000, 30_000,
];
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
pub const KEEPALIVE_MAX: usize = 3;
pub const CREDENTIAL_TIMEOUT: Duration = Duration::from_secs(120);
pub const KB_INTERACTIVE_READY_TIMEOUT: Duration = Duration::from_secs(125);
pub const KB_INTERACTIVE_MAX_ROUNDS: usize = 8;
pub const SSH_G_TIMEOUT: Duration = Duration::from_secs(5);
pub const HOST_KEY_SOURCE_READ_TIMEOUT: Duration = Duration::from_secs(5);

pub const STABLE_CONNECTION: Duration = Duration::from_secs(60);
pub const RELAY_REESTABLISH_BUDGET: Duration = Duration::from_secs(20);
pub const MIN_SSH_RELAY_GRACE_PERIOD_SECS: u64 = 60;

/// Cap flap delay inside minimum relay grace after handshake and reattach budgets.
pub fn flap_delay_cap_ms() -> u64 {
    let budget_ms = (MIN_SSH_RELAY_GRACE_PERIOD_SECS * 1_000)
        .saturating_sub(CONNECT_TIMEOUT.as_millis() as u64)
        .saturating_sub(RELAY_REESTABLISH_BUDGET.as_millis() as u64);
    RECONNECT_BACKOFF_MS
        .iter()
        .copied()
        .filter(|&d| d < budget_ms)
        .max()
        .unwrap_or(RECONNECT_BACKOFF_MS[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectDecision {
    Retry {
        delay: Duration,
        attempt_index: usize,
    },
    GiveUp,
}

/// Advances delay on every retry, but counts only failed handshakes toward give-up.
#[derive(Debug, Clone, Default)]
pub struct ReconnectLadder {
    delay_index: usize,
    consecutive_failed_attempts: usize,
    connected_at: Option<Instant>,
}

impl ReconnectLadder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next_at(&mut self, now: Instant) -> ReconnectDecision {
        if let Some(connected_at) = self.connected_at.take()
            && now.duration_since(connected_at) >= STABLE_CONNECTION
        {
            self.delay_index = 0;
        }
        // The initial failure schedules the first retry.
        if self.consecutive_failed_attempts > RECONNECT_BACKOFF_MS.len() {
            return ReconnectDecision::GiveUp;
        }
        let attempt_index = self.delay_index.min(RECONNECT_BACKOFF_MS.len() - 1);
        self.delay_index = attempt_index + 1;
        let table_delay_ms = RECONNECT_BACKOFF_MS[attempt_index];
        // Clamp only live-relay flaps to grace; failed handshakes use full dead-host backoff.
        let delay_ms = if self.consecutive_failed_attempts == 0 {
            table_delay_ms.min(flap_delay_cap_ms())
        } else {
            table_delay_ms
        };
        ReconnectDecision::Retry {
            delay: Duration::from_millis(delay_ms),
            attempt_index,
        }
    }

    pub fn failed_attempt_streak(&self) -> usize {
        self.consecutive_failed_attempts
    }

    pub fn mark_connected_at(&mut self, now: Instant) {
        self.consecutive_failed_attempts = 0;
        self.connected_at = Some(now);
    }

    pub fn mark_attempt_failed(&mut self) {
        self.consecutive_failed_attempts += 1;
        self.connected_at = None;
    }

    pub fn reset(&mut self) {
        self.delay_index = 0;
        self.consecutive_failed_attempts = 0;
        self.connected_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flap_delay_cap_matches_orca_budget() {
        // 60_000 - 30_000 - 20_000 = 10_000 -> strictly less is 5_000.
        assert_eq!(flap_delay_cap_ms(), 5_000);
    }

    #[test]
    fn reconnect_ladder_backs_off_and_gives_up_after_nine_failures() {
        let mut ladder = ReconnectLadder::new();
        let start = Instant::now();
        let mut delays = Vec::new();
        for _ in 0..RECONNECT_BACKOFF_MS.len() {
            ladder.mark_attempt_failed();
            match ladder.next_at(start) {
                ReconnectDecision::Retry { delay, .. } => delays.push(delay.as_millis() as u64),
                ReconnectDecision::GiveUp => panic!("expected retry"),
            }
        }
        assert_eq!(delays, RECONNECT_BACKOFF_MS.to_vec());
        ladder.mark_attempt_failed();
        assert_eq!(ladder.next_at(start), ReconnectDecision::GiveUp);
    }

    #[test]
    fn stable_connection_resets_delay_ladder_once() {
        let mut ladder = ReconnectLadder::new();
        let start = Instant::now();
        ladder.mark_attempt_failed();
        let _ = ladder.next_at(start);
        ladder.mark_attempt_failed();
        let _ = ladder.next_at(start);
        ladder.mark_connected_at(start);
        let later = start + STABLE_CONNECTION;
        assert_eq!(
            ladder.next_at(later),
            ReconnectDecision::Retry {
                delay: Duration::from_millis(1_000),
                attempt_index: 0,
            }
        );
    }

    #[test]
    fn flap_clamps_delay_without_giving_up() {
        let mut ladder = ReconnectLadder::new();
        let start = Instant::now();
        for _ in 0..12 {
            ladder.mark_connected_at(start);
            match ladder.next_at(start) {
                ReconnectDecision::Retry { delay, .. } => {
                    assert!(delay.as_millis() as u64 <= flap_delay_cap_ms());
                }
                ReconnectDecision::GiveUp => panic!("flaps must not exhaust failure streak"),
            }
        }
    }
}
