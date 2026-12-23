//! When to read a review again, and which results still count.

use std::time::Duration;

const IDLE: Duration = Duration::from_secs(60);
const PENDING: Duration = Duration::from_secs(15);
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// Identifies one read. A result whose ticket is no longer current is discarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

/// Times are epoch seconds or offsets on any monotonic clock the caller picks, as long as it
/// picks one; `quota` times are epoch seconds.
#[derive(Debug, Default)]
pub struct Schedule {
    generation: u64,
    in_flight: bool,
    last: Option<Duration>,
    failures: u32,
    pending_checks: bool,
    /// Epoch seconds; survives a workspace change because the quota is the account's.
    blocked_until: Option<u64>,
}

impl Schedule {
    /// The selected workspace changed: older results are stale and the new one is due now.
    pub fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            blocked_until: self.blocked_until,
            ..Self::default()
        };
    }

    /// The new workspace may use another provider, whose quota this is not.
    pub fn unblock(&mut self) {
        self.blocked_until = None;
    }

    /// Something changed remotely (a write): due now, and a running read is stale.
    pub fn invalidate(&mut self) {
        self.generation += 1;
        self.in_flight = false;
        self.last = None;
        self.failures = 0;
    }

    /// Back on a workspace read `last` ago: keeps the once-a-minute rule across a switch.
    pub fn resume(&mut self, last: Duration, pending_checks: bool) {
        self.last = Some(last);
        self.pending_checks = pending_checks;
    }

    /// The running read was cancelled.
    pub fn cancel(&mut self) {
        if self.in_flight {
            self.generation += 1;
            self.in_flight = false;
        }
    }

    /// How long to wait before the next read; `None` while one is running.
    #[must_use]
    pub fn delay(&self, now: Duration, epoch: u64) -> Option<Duration> {
        if self.in_flight {
            return None;
        }
        let interval = if self.failures > 0 {
            IDLE.saturating_mul(1 << (self.failures - 1).min(8))
                .min(MAX_BACKOFF)
        } else if self.pending_checks {
            PENDING
        } else {
            IDLE
        };
        let due = self
            .last
            .map_or(Duration::ZERO, |last| (last + interval).saturating_sub(now));
        Some(due.max(self.blocked(epoch)))
    }

    #[must_use]
    pub fn blocked(&self, epoch: u64) -> Duration {
        Duration::from_secs(self.blocked_until.unwrap_or(0).saturating_sub(epoch))
    }

    /// `None` when an equal read is already running or the quota is spent.
    pub fn start(&mut self, epoch: u64) -> Option<Ticket> {
        if self.in_flight || !self.blocked(epoch).is_zero() {
            return None;
        }
        self.in_flight = true;
        Some(Ticket(self.generation))
    }

    /// False when the result is stale and must be thrown away.
    pub fn finish(
        &mut self,
        ticket: Ticket,
        now: Duration,
        epoch: u64,
        result: &Result<bool, super::ReviewError>,
        quota_resets_at: Option<u64>,
    ) -> bool {
        if ticket.0 != self.generation {
            return false;
        }
        self.in_flight = false;
        self.last = Some(now);
        self.blocked_until = quota_resets_at;
        match result {
            Ok(pending) => {
                self.failures = 0;
                self.pending_checks = *pending;
            }
            Err(error) => {
                self.failures = self.failures.saturating_add(1);
                if let super::ReviewError::RateLimited { resets_at } = error {
                    self.blocked_until = Some(resets_at.unwrap_or(epoch + MAX_BACKOFF.as_secs()));
                }
            }
        }
        true
    }
}
