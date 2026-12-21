//! Run on the execution host with the workspace's terminal and service PIDs.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::sync::watch;
pub mod forward;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
pub struct Listener {
    pub pid: u32,
    pub address: SocketAddr,
}

fn walk(roots: &[u32], mut visit: impl FnMut(u32, &mut Vec<u32>)) {
    let mut todo = roots.to_vec();
    let mut seen = HashSet::new();
    while let Some(pid) = todo.pop() {
        if pid > 0 && pid <= i32::MAX as u32 && seen.insert(pid) {
            visit(pid, &mut todo)
        }
    }
}
pub fn scan(roots: &[u32]) -> io::Result<Vec<Listener>> {
    if roots.is_empty() {
        return Ok(vec![]);
    }
    #[cfg(target_os = "linux")]
    use linux as platform;
    #[cfg(target_os = "macos")]
    use macos as platform;
    #[cfg(windows)]
    use windows as platform;
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        let mut rows = platform::scan(roots)?;
        rows.sort_unstable();
        rows.dedup();
        Ok(rows)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    Err(io::ErrorKind::Unsupported.into())
}

/// Send None when hidden. Process changes coalesce until the next poll.
pub async fn monitor(
    mut view: watch::Receiver<Option<Vec<u32>>>,
    output: watch::Sender<io::Result<Vec<Listener>>>,
) {
    use tokio::time::{Instant, sleep_until};
    let mut next = Instant::now();
    loop {
        let roots = view.borrow_and_update().clone();
        let Some(roots) = roots.filter(|r| !r.is_empty()) else {
            if output.send(Ok(vec![])).is_err() {
                return;
            }
            tokio::select! {
                _ = output.closed() => return,
                changed = view.changed() => if changed.is_err() { return }
            }
            continue;
        };
        tokio::select! {
            _ = output.closed() => return,
            changed = view.changed() => {
                if changed.is_err() { return }
                continue
            },
            _ = sleep_until(next) => {}
        }
        tokio::task::yield_now().await;
        let result = tokio::task::spawn_blocking(move || scan(&roots))
            .await
            .unwrap_or_else(|e| Err(io::Error::other(e)));
        next = Instant::now() + Duration::from_secs(2);
        match view.has_changed() {
            Err(_) => return,
            Ok(true) => continue,
            Ok(false) => {
                if output.send(result).is_err() {
                    return;
                }
            }
        }
    }
}

pub type PacResolver = std::sync::Arc<dyn Fn(&reqwest::Url) -> Option<String> + Send + Sync>;

/// With no override reqwest uses environment and system proxy settings.
/// Pass a per-URL resolver for an already loaded PAC policy.
pub fn http_client(
    proxy: Option<&str>,
    pac: Option<PacResolver>,
) -> reqwest::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder();
    if let Some(url) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(url)?.no_proxy(reqwest::NoProxy::from_env()))
    } else if let Some(resolve) = pac {
        builder = builder.proxy(reqwest::Proxy::custom(move |url| resolve(url)))
    }
    builder.build()
}
