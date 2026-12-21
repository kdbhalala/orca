//! Relay reconnect pacing (`relay-retry-schedule.ts`, `relay-reconnect-pacing.ts`), timer-free:
//! the caller sleeps for the returned delay and passes the clock in.
pub const RETRY_BASE_MS: u64 = 1_000;
pub const RETRY_MAX_MS: u64 = 5 * 60_000;
const RECONNECT_SPREAD_MS: u64 = 3_000;
const DRAIN_SPREAD_MS: u64 = 10_000;
const AUTH_SPREAD_MS: u64 = 2_000;
const STABLE_CONNECTION_MS: u64 = 60_000;
const SHORT_LIVED_MAX_STEP: u32 = 6;
const FIRST_RECONNECT_MAX_MS: u64 = 60_000;
const DATA_PATH_RECOVERY_INTERVAL_MS: u64 = 60_000;
pub const CELL_CONNECT_RETRY_MAX_MS: u64 = 60_000;
pub const CLOSE_BAD_OUTER_CREDENTIAL: u16 = 4401;
pub const CLOSE_DRAINING: u16 = 4503;

pub struct RetrySchedule<R: FnMut() -> f64> {
    attempt: u32,
    random: R,
}

impl<R: FnMut() -> f64> RetrySchedule<R> {
    pub fn new(random: R) -> Self {
        Self { attempt: 0, random }
    }
    pub fn attempts(&self) -> u32 {
        self.attempt
    }
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
    pub fn limit_attempts(&mut self, attempts: u32) {
        self.attempt = self.attempt.min(attempts);
    }
    /// Jitter lands on top of Retry-After so a shared Retry-After does not resynchronize hosts.
    pub fn next_delay_ms(&mut self, retry_after_ms: u64, max_ms: u64, min_cap_ms: u64) -> u64 {
        let exponent = self.attempt.min(9); // ceil(log2(RETRY_MAX_MS / RETRY_BASE_MS))
        let ladder = max_ms.min(RETRY_MAX_MS).min(RETRY_BASE_MS << exponent);
        let cap = ladder.max(min_cap_ms.min(max_ms));
        self.attempt += 1;
        retry_after_ms + ((self.random)() * (cap + 1) as f64).floor() as u64
    }
}

#[derive(Clone, Copy)]
pub enum Cause {
    Drain,
    Close(u16),
    DataPath,
}

fn spread_for(cause: Cause) -> u64 {
    match cause {
        Cause::Drain | Cause::Close(CLOSE_DRAINING) => DRAIN_SPREAD_MS,
        Cause::Close(CLOSE_BAD_OUTER_CREDENTIAL) => AUTH_SPREAD_MS,
        _ => RECONNECT_SPREAD_MS,
    }
}

pub struct Pacing<R: FnMut() -> f64> {
    pub retry: RetrySchedule<R>,
    connected_at: Option<u64>,
    spread_ms: u64,
    last_data_path_recovery_at: Option<u64>,
    failed_cells: Vec<String>,
    /// Dial the alternate path later: the edge is likely overloaded.
    pub degraded: bool,
}

impl<R: FnMut() -> f64> Pacing<R> {
    pub fn new(random: R) -> Self {
        Self {
            retry: RetrySchedule::new(random),
            connected_at: None,
            spread_ms: 0,
            last_data_path_recovery_at: None,
            failed_cells: Vec::new(),
            degraded: false,
        }
    }

    pub fn connected(&mut self, now_ms: u64) {
        self.connected_at = Some(now_ms);
        self.failed_cells.clear();
    }

    pub fn allow_data_path_recovery(&mut self, now_ms: u64) -> bool {
        if self
            .last_data_path_recovery_at
            .is_some_and(|last| now_ms.saturating_sub(last) < DATA_PATH_RECOVERY_INTERVAL_MS)
        {
            return false;
        }
        self.last_data_path_recovery_at = Some(now_ms);
        true
    }

    /// Starts a recovery episode and returns its first-reconnect delay.
    pub fn begin(&mut self, cause: Cause, now_ms: u64) -> u64 {
        let stable = self
            .connected_at
            .is_some_and(|at| now_ms.saturating_sub(at) >= STABLE_CONNECTION_MS);
        if stable {
            self.retry.reset();
        } else {
            self.retry.limit_attempts(SHORT_LIVED_MAX_STEP);
        }
        self.spread_ms = spread_for(cause);
        self.degraded = !stable;
        self.retry
            .next_delay_ms(0, FIRST_RECONNECT_MAX_MS, self.spread_ms)
    }

    /// Delay for a scheduled retry; a cell named for the first time gets the short cap once.
    pub fn schedule_retry(&mut self, retry_after_ms: u64, answered_cell: Option<&str>) -> u64 {
        self.degraded = true;
        let new_cell = answered_cell.is_some_and(|c| {
            let repeated = self.failed_cells.iter().any(|f| f == c);
            if !repeated {
                self.failed_cells.push(c.to_string());
            }
            !repeated
        });
        let max = if new_cell {
            CELL_CONNECT_RETRY_MAX_MS
        } else {
            RETRY_MAX_MS
        };
        let min_cap = if retry_after_ms > 0 {
            self.spread_ms
        } else {
            0
        };
        self.retry.next_delay_ms(retry_after_ms, max, min_cap)
    }
}
