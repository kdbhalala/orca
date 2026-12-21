//! Safe working directories for hidden probes and shared background filesystem slots.
use super::{ProcessError, ProcessHost, ProcessOutput, ProcessSpec};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{Mutex, Semaphore};

pub static BACKGROUND_FS: Semaphore = Semaphore::const_new(2);

pub struct HiddenProbeCwd {
    target: PathBuf,
    cached: Mutex<Option<Arc<PathBuf>>>,
}

impl HiddenProbeCwd {
    pub fn new(user_data: Option<PathBuf>) -> Self {
        let root = user_data
            .or_else(|| std::env::var_os("ORCA_USER_DATA_PATH").map(PathBuf::from))
            .filter(|p| p.is_absolute() && p.parent().is_some())
            .unwrap_or_else(|| std::env::temp_dir().join("orca-rate-limit-pty"));
        Self {
            target: root.join("rate-limit-pty-cwd"),
            cached: Mutex::new(None),
        }
    }

    pub async fn resolve(&self) -> io::Result<PathBuf> {
        Ok((*self.resolve_cached(None).await?).clone())
    }

    async fn resolve_cached(&self, failed: Option<&Arc<PathBuf>>) -> io::Result<Arc<PathBuf>> {
        let mut cached = self.cached.lock().await;
        if let Some(real) = cached.as_ref() {
            // A sibling may already have recreated the same path.
            if !failed.is_some_and(|old| Arc::ptr_eq(old, real)) {
                return Ok(real.clone());
            }
            if tokio::fs::try_exists(real.as_path()).await? {
                return Err(io::Error::other("probe directory still exists"));
            }
            *cached = None;
        }
        tokio::fs::create_dir_all(&self.target).await?;
        let real = tokio::fs::canonicalize(&self.target).await?;
        if real.parent().is_none() || !tokio::fs::metadata(&real).await?.is_dir() {
            return Err(io::Error::other("unsafe hidden probe directory"));
        }
        let real = Arc::new(real);
        *cached = Some(real.clone());
        Ok(real)
    }

    pub async fn invalidate(&self) {
        *self.cached.lock().await = None;
    }

    pub async fn run(
        &self,
        host: &impl ProcessHost,
        mut spec: ProcessSpec,
    ) -> Result<ProcessOutput, ProcessError> {
        let cwd = self.resolve_cached(None).await.map_err(ProcessError::Io)?;
        spec.cwd = Some((*cwd).clone());
        let result = host.run(spec.clone()).await;
        if matches!(&result, Err(ProcessError::Spawn {source,..}) if source.kind()==io::ErrorKind::NotFound)
            && let Ok(Ok(real)) =
                tokio::time::timeout(Duration::from_secs(2), self.resolve_cached(Some(&cwd))).await
        {
            spec.cwd = Some((*real).clone());
            return host.run(spec).await;
        }
        result
    }
}
