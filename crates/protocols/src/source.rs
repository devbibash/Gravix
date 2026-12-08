use crate::error::ProtocolResult;
use crate::range::{ByteRange, ContentRange};
use bytes::Bytes;
use futures_util::Stream;
use gravix_net_bind::BoundConnector;
use std::future::Future;
use std::pin::Pin;

#[derive(Debug, Clone)]
pub struct ProbeMetadata {
    pub final_url: String,
    pub total_size: Option<u64>,
    pub accepts_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub suggested_filename: String,
    pub content_type: Option<String>,
    pub tls_pq_hybrid: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub expected_total_size: Option<u64>,
}

impl Validators {
    /// Preferred `If-Range` header value per RFC 9110: strong ETag if present, else Last-Modified.
    pub fn if_range_value(&self) -> Option<&str> {
        if let Some(etag) = &self.etag {
            if !etag.trim_start().starts_with("W/") {
                return Some(etag.as_str());
            }
        }
        self.last_modified.as_deref()
    }
}

pub type StreamChunk = ProtocolResult<Bytes>;
pub type StreamBody = Pin<Box<dyn Stream<Item = StreamChunk> + Send>>;

pub struct OpenStreamResult {
    /// Starting byte offset of the returned stream.
    /// If a range was requested and the server returned 200 OK (e.g. validator changed),
    /// `start_offset` will be `0` and `is_full_restart` will be `true`.
    pub start_offset: u64,
    pub is_full_restart: bool,
    pub content_range: Option<ContentRange>,
    pub content_length: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub body: StreamBody,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Protocol-agnostic source interface consumed by `gravix-core-engine`.
pub trait DownloadSource: Send + Sync {
    fn probe<'a>(
        &'a self,
        connector: &'a BoundConnector,
    ) -> BoxFuture<'a, ProtocolResult<ProbeMetadata>>;

    fn open_stream<'a>(
        &'a self,
        range: Option<ByteRange>,
        validators: &'a Validators,
        connector: &'a BoundConnector,
    ) -> BoxFuture<'a, ProtocolResult<OpenStreamResult>>;
}
