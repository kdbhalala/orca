use super::{Error, SecretStore};
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::sync::watch;

type ResultChannel = watch::Receiver<Option<Arc<SecretStore>>>;

/// Keep one per application session. Cancelling a waiter cannot restart the probe.
#[derive(Default)]
pub struct SecretSession(OnceLock<ResultChannel>);

impl SecretSession {
    pub async fn get(
        &self,
        probe: impl FnOnce() -> Result<SecretStore, Error> + Send + 'static,
    ) -> Arc<SecretStore> {
        self.resolve(
            std::env::var_os("ORCA_BACKGROUND_LAUNCH").is_some_and(|s| s == "1"),
            probe,
        )
        .await
    }

    async fn resolve(
        &self,
        background: bool,
        probe: impl FnOnce() -> Result<SecretStore, Error> + Send + 'static,
    ) -> Arc<SecretStore> {
        let mut rx = self
            .0
            .get_or_init(|| {
                let (tx, rx) = watch::channel(None);
                if !background {
                    tokio::spawn(async move {
                        let (send, recv) = tokio::sync::oneshot::channel();
                        // A stuck OS prompt must not hold up tokio runtime shutdown.
                        let _ = std::thread::Builder::new()
                            .name("secret-probe".into())
                            .spawn(move || {
                                let _ = send.send(probe());
                            });
                        if let Ok(Ok(Ok(store))) =
                            tokio::time::timeout(Duration::from_secs(10), recv).await
                        {
                            tx.send_replace(Some(Arc::new(store)));
                        }
                    });
                }
                rx
            })
            .clone();
        let result = rx.wait_for(Option::is_some).await;
        result
            .ok()
            .and_then(|v| v.clone())
            .unwrap_or_else(|| Arc::new(SecretStore::unavailable()))
    }

    #[cfg(windows)]
    pub async fn windows(&self, wrapped_key: Vec<u8>) -> Arc<SecretStore> {
        self.get(move || SecretStore::windows(&wrapped_key, super::dpapi::unprotect))
            .await
    }

    #[cfg(target_os = "macos")]
    pub async fn mac(&self, development: bool) -> Arc<SecretStore> {
        self.get(move || mac_store(development)).await
    }
}

#[cfg(target_os = "macos")]
fn mac_store(development: bool) -> Result<SecretStore, Error> {
    use super::Secret;
    use security_framework::os::macos::{keychain::SecKeychain, passwords::find_generic_password};
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some() {
        return Err(Error::Unavailable);
    }
    let account = if development { "Orca Dev" } else { "Orca" };
    let service = format!("{account} Safe Storage");
    let password = match find_generic_password(None, &service, account) {
        Ok((value, _)) => Secret::new(value.to_vec()),
        Err(e) if e.code() == -25300 => {
            let password = super::random_password()?;
            SecKeychain::default()
                .and_then(|chain| chain.add_generic_password(&service, account, password.expose()))
                .map_err(|_| Error::Unavailable)?;
            password
        }
        Err(_) => return Err(Error::Unavailable),
    };
    SecretStore::mac(&password)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn background_and_denial_are_terminal() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        for background in [true, false] {
            let calls = Arc::new(AtomicUsize::new(0));
            let session = SecretSession::default();
            for _ in 0..2 {
                let count = calls.clone();
                let store = session
                    .resolve(background, move || {
                        count.fetch_add(1, Ordering::SeqCst);
                        Err(Error::Unavailable)
                    })
                    .await;
                assert!(!store.is_available());
            }
            assert_eq!(calls.load(Ordering::SeqCst), usize::from(!background));
        }
    }
}
