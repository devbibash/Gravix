use gravix_net_bind::NetBindError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    #[error("unsupported URL scheme: {0}")]
    UnsupportedScheme(String),

    #[error("insecure plain-HTTP download blocked by HTTPS-only security policy: {0}")]
    InsecureSchemeBlocked(String),

    #[error("blocked insecure HTTPS-to-HTTP redirect downgrade ({from} -> {to})")]
    SchemeDowngradeBlocked { from: String, to: String },

    #[error("network error: {0}")]
    Network(#[from] NetBindError),

    #[error("TLS error: {0}")]
    Tls(String),

    #[error("HTTP protocol error: {0}")]
    Http(String),

    #[error("too many redirects (limit {0})")]
    TooManyRedirects(usize),

    #[error("link expired or unauthorized (HTTP {status})")]
    LinkExpired { status: u16, message: String },

    #[error("server returned HTTP {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("Content-Range validation failed: {0}")]
    ContentRangeMismatch(String),

    #[error("stream I/O error: {0}")]
    StreamIo(String),
}

pub type ProtocolResult<T> = Result<T, ProtocolError>;
