//! Bounded git concurrency with tiers. Ports the budgets in
//! `src/shared/git/admission/git-admission-state.ts:1-14` (general 4+2, checkout 2+1).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    /// User-driven calls; may use the reserved headroom slots.
    Interactive,
    Status,
    Checkout,
    Background,
}

#[derive(Debug, Clone)]
pub struct AdmissionConfig {
    pub general_cap: usize,
    /// Extra slots only `Tier::Interactive` may take, so refresh storms never block a click.
    pub general_headroom: usize,
    pub checkout_cap: usize,
    /// A queued non-interactive call older than this is served before younger ones.
    pub aging: Duration,
}

impl Default for AdmissionConfig {
    fn default() -> Self {
        let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            general_cap: parallelism.saturating_sub(4).clamp(2, 4),
            general_headroom: 2,
            checkout_cap: 2,
            aging: Duration::from_secs(15),
        }
    }
}

struct Waiter {
    tx: oneshot::Sender<Permit>,
    since: Instant,
}

#[derive(Default)]
struct State {
    general_used: usize,
    checkout_used: usize,
    interactive: VecDeque<Waiter>,
    status: VecDeque<Waiter>,
    background: VecDeque<Waiter>,
    checkout: VecDeque<Waiter>,
}

struct Shared {
    config: AdmissionConfig,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct Admission {
    shared: Arc<Shared>,
}

/// Holds one slot; dropping it frees the slot and wakes the next waiter.
pub struct Permit {
    shared: Arc<Shared>,
    tier: Tier,
    pub queue_wait: Duration,
}

impl Default for Admission {
    fn default() -> Self {
        Self::new(AdmissionConfig::default())
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // A poisoned lock only means another thread panicked mid-bookkeeping; counters stay usable.
    state.lock().unwrap_or_else(|e| e.into_inner())
}

impl Admission {
    pub fn new(mut config: AdmissionConfig) -> Self {
        config.general_cap = config.general_cap.max(1);
        config.checkout_cap = config.checkout_cap.max(1);
        Self {
            shared: Arc::new(Shared {
                config,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Wait for a slot. Dropping the returned future while queued gives the slot back.
    pub async fn acquire(&self, tier: Tier) -> Permit {
        loop {
            let (tx, rx) = oneshot::channel();
            let grants = {
                let mut state = lock(&self.shared.state);
                queue_for(&mut state, tier).push_back(Waiter {
                    tx,
                    since: Instant::now(),
                });
                dispatch(&self.shared, &mut state)
            };
            deliver(grants);
            if let Ok(permit) = rx.await {
                return permit;
            }
        }
    }

    pub fn running(&self) -> (usize, usize) {
        let state = lock(&self.shared.state);
        (state.general_used, state.checkout_used)
    }
}

fn queue_for(state: &mut State, tier: Tier) -> &mut VecDeque<Waiter> {
    match tier {
        Tier::Interactive => &mut state.interactive,
        Tier::Status => &mut state.status,
        Tier::Background => &mut state.background,
        Tier::Checkout => &mut state.checkout,
    }
}

fn aged(queue: &VecDeque<Waiter>, now: Instant, config: &AdmissionConfig) -> bool {
    queue
        .front()
        .is_some_and(|w| now.duration_since(w.since) >= config.aging)
}

fn is_checkout(tier: Tier) -> bool {
    tier == Tier::Checkout
}

/// Pick every waiter that can start now. Sending happens after the lock is released
/// because a failed send drops a `Permit`, which re-locks.
fn dispatch(shared: &Arc<Shared>, state: &mut State) -> Vec<(oneshot::Sender<Permit>, Permit)> {
    let config = &shared.config;
    let mut grants = Vec::new();
    loop {
        let now = Instant::now();
        let base = [Tier::Interactive, Tier::Status, Tier::Background];
        let mut ranked = [
            (false, 0usize),
            (!aged(&state.status, now, config), 1),
            (!aged(&state.background, now, config), 2),
        ];
        ranked.sort();
        let order = ranked.map(|(_, i)| base[i]);

        let mut chosen = None;
        for tier in order {
            let limit = config
                .general_cap
                .saturating_add(if tier == Tier::Interactive {
                    config.general_headroom
                } else {
                    0
                });
            if state.general_used < limit && !queue_for(state, tier).is_empty() {
                chosen = Some(tier);
                break;
            }
        }
        if chosen.is_none()
            && state.checkout_used < config.checkout_cap
            && !state.checkout.is_empty()
        {
            chosen = Some(Tier::Checkout);
        }
        let Some(tier) = chosen else { break };
        let Some(waiter) = queue_for(state, tier).pop_front() else {
            break;
        };
        if waiter.tx.is_closed() {
            continue;
        }
        if is_checkout(tier) {
            state.checkout_used += 1;
        } else {
            state.general_used += 1;
        }
        let permit = Permit {
            shared: Arc::clone(shared),
            tier,
            queue_wait: now.duration_since(waiter.since),
        };
        grants.push((waiter.tx, permit));
    }
    grants
}

fn deliver(grants: Vec<(oneshot::Sender<Permit>, Permit)>) {
    for (tx, permit) in grants {
        // A receiver that went away returns the permit here; dropping it frees the slot.
        drop(tx.send(permit));
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let grants = {
            let mut state = lock(&self.shared.state);
            if is_checkout(self.tier) {
                state.checkout_used = state.checkout_used.saturating_sub(1);
            } else {
                state.general_used = state.general_used.saturating_sub(1);
            }
            dispatch(&self.shared, &mut state)
        };
        deliver(grants);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Admission {
        Admission::new(AdmissionConfig {
            general_cap: 2,
            general_headroom: 1,
            checkout_cap: 1,
            aging: Duration::from_secs(60),
        })
    }

    #[tokio::test]
    async fn interactive_uses_headroom_when_background_is_saturated() {
        let admission = small();
        let _a = admission.acquire(Tier::Background).await;
        let _b = admission.acquire(Tier::Background).await;
        let queued = tokio::spawn({
            let admission = admission.clone();
            async move { admission.acquire(Tier::Background).await.queue_wait }
        });
        tokio::task::yield_now().await;
        let granted = tokio::time::timeout(
            Duration::from_millis(500),
            admission.acquire(Tier::Interactive),
        )
        .await;
        assert!(granted.is_ok(), "interactive must take the headroom slot");
        assert!(!queued.is_finished());
        queued.abort();
    }

    #[tokio::test]
    async fn interactive_jumps_the_queue_and_cap_holds() {
        let admission = small();
        let a = admission.acquire(Tier::Background).await;
        let b = admission.acquire(Tier::Background).await;
        let (order_tx, mut order_rx) = tokio::sync::mpsc::unbounded_channel();
        for (name, tier) in [("bg", Tier::Background), ("ui", Tier::Interactive)] {
            let admission = admission.clone();
            let order_tx = order_tx.clone();
            tokio::spawn(async move {
                let permit = admission.acquire(tier).await;
                let _ = order_tx.send(name);
                tokio::time::sleep(Duration::from_millis(20)).await;
                drop(permit);
            });
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(admission.running().0 <= 3);
        drop((a, b));
        assert_eq!(order_rx.recv().await, Some("ui"));
        assert_eq!(order_rx.recv().await, Some("bg"));
    }

    #[tokio::test]
    async fn cancelled_waiter_does_not_leak_a_slot() {
        let admission = small();
        let a = admission.acquire(Tier::Status).await;
        let b = admission.acquire(Tier::Status).await;
        let waiter = tokio::spawn({
            let admission = admission.clone();
            async move { admission.acquire(Tier::Status).await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        waiter.abort();
        let _ = waiter.await;
        drop((a, b));
        assert_eq!(admission.running(), (0, 0));
        let _ = admission.acquire(Tier::Status).await;
    }

    #[tokio::test]
    async fn checkout_has_its_own_budget() {
        let admission = small();
        let _a = admission.acquire(Tier::Background).await;
        let _b = admission.acquire(Tier::Background).await;
        let granted = tokio::time::timeout(
            Duration::from_millis(500),
            admission.acquire(Tier::Checkout),
        )
        .await;
        assert!(granted.is_ok());
    }
}
