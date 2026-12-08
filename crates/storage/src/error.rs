use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("corrupt sidecar file: {0}")]
    CorruptSidecar(String),

    #[error("cryptographic error: {0}")]
    Crypto(String),

    #[error("download not found: {0}")]
    NotFound(String),
}

pub type StorageResult<T> = Result<T, StorageError>;
