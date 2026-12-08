use gravix_protocols::ProtocolError;
use gravix_storage::StorageError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),

    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    #[error("file I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("download not found: {0}")]
    NotFound(String),

    #[error("invalid state: {0}")]
    InvalidState(String),

    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },

    /// No network may be used: all are switched off, or none of the networks
    /// chosen for this download is available.
    #[error("{0}")]
    NoNetworkAvailable(String),

    #[error("torrent error: {0}")]
    Torrent(String),

    #[error("stream ended prematurely: received {received} of {expected} bytes")]
    PrematureEof { received: u64, expected: u64 },
}

pub type EngineResult<T> = Result<T, EngineError>;
