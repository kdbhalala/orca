//! Keep-awake holds and sleep/resume events.
//!
//! The OS assertion exists only while at least one guard is alive. Each OS also drops it when the
//! process dies, so a crash cannot leave the computer awake.

use std::any::Any;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::sync::broadcast;

#[cfg(target_os = "linux")]
#[path = "power/linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "power/macos.rs"]
mod os;
#[cfg(windows)]
#[path = "power/windows.rs"]
mod os;

/// Releases the OS assertion on drop.
type Assertion = Box<dyn Any + Send>;
type Acquire = fn(keep_screen_on: bool) -> io::Result<Assertion>;

struct State {
    acquire: Acquire,
    holds: usize,
    keep_screen_on: bool,
    assertion: Option<Assertion>,
}

impl State {
    fn take(&mut self) {
        // The old assertion stays until the new one exists, so there is no unheld gap.
        match (self.acquire)(self.keep_screen_on) {
            Ok(assertion) => self.assertion = Some(assertion),
            Err(error) => tracing::warn!(%error, "keep-awake was refused"),
        }
    }
}

/// One per process; every independent reason (agent turn, automation, user toggle, WSL host) takes
/// its own [`AwakeGuard`].
#[derive(Clone)]
pub struct KeepAwake(Arc<Mutex<State>>);

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // A panicking holder must still release.
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl KeepAwake {
    fn new(acquire: Acquire) -> Self {
        Self(Arc::new(Mutex::new(State {
            acquire,
            holds: 0,
            keep_screen_on: false,
            assertion: None,
        })))
    }

    #[must_use]
    pub fn system() -> Self {
        static SYSTEM: OnceLock<KeepAwake> = OnceLock::new();
        SYSTEM.get_or_init(|| Self::new(os::acquire)).clone()
    }

    #[must_use = "dropping the guard releases the hold"]
    pub fn hold(&self) -> AwakeGuard {
        let mut state = lock(&self.0);
        state.holds += 1;
        if state.assertion.is_none() {
            state.take();
        }
        AwakeGuard(self.clone())
    }

    /// Also holds the display. Off by default, as in Electron: the screen may sleep and lock.
    pub fn set_keep_screen_on(&self, keep_screen_on: bool) {
        let mut state = lock(&self.0);
        if state.keep_screen_on != keep_screen_on {
            state.keep_screen_on = keep_screen_on;
            if state.holds > 0 {
                state.take();
            }
        }
    }

    /// True while the OS has granted an assertion.
    #[must_use]
    pub fn is_active(&self) -> bool {
        lock(&self.0).assertion.is_some()
    }
}

#[must_use = "dropping the guard releases the hold"]
pub struct AwakeGuard(KeepAwake);

impl Drop for AwakeGuard {
    fn drop(&mut self) {
        let mut state = lock(&self.0.0);
        state.holds -= 1;
        if state.holds == 0 {
            state.assertion = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Suspend,
    Resume,
}

fn events() -> &'static broadcast::Sender<PowerEvent> {
    static EVENTS: OnceLock<broadcast::Sender<PowerEvent>> = OnceLock::new();
    EVENTS.get_or_init(|| broadcast::channel(8).0)
}

fn publish(event: PowerEvent) {
    #[cfg(windows)]
    if event == PowerEvent::Resume {
        // Windows may have ended the request across sleep.
        let system = KeepAwake::system();
        let mut state = lock(&system.0);
        if state.holds > 0 {
            state.take();
        }
    }
    let _ = events().send(event);
}

/// Sleep and resume notices. The OS calls in, so nothing wakes while the machine is idle.
#[must_use]
pub fn power_events() -> broadcast::Receiver<PowerEvent> {
    static WATCH: OnceLock<()> = OnceLock::new();
    let receiver = events().subscribe();
    WATCH.get_or_init(|| {
        if let Err(error) = os::watch() {
            tracing::warn!(%error, "sleep and resume events are unavailable");
        }
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);

    struct Fake;
    impl Drop for Fake {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn one_assertion_lives_exactly_while_any_hold_does() {
        let awake = KeepAwake::new(|_| {
            LIVE.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Fake))
        });
        let live = || LIVE.load(Ordering::SeqCst);
        let first = awake.hold();
        let second = awake.hold();
        awake.set_keep_screen_on(true);
        assert_eq!(live(), 1);
        drop(first);
        assert_eq!(live(), 1);
        drop(second);
        assert_eq!(live(), 0);
        let panicking = awake.clone();
        let holder = std::thread::spawn(move || {
            let _hold = panicking.hold();
            panic!("holder");
        });
        assert!(holder.join().is_err());
        assert_eq!(live(), 0);
    }
}
