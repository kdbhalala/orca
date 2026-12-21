use crate::lock::LockError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Lock(#[from] LockError),
    #[error("database was written by a newer build whose write floor this build is below")]
    SchemaReadOnly,
    #[error("database is closed")]
    Closed,
    #[error("database job panicked")]
    Panicked,
    #[error("invalid config: {0}")]
    Config(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
