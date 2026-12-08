use crate::error::{StorageError, StorageResult};
use crate::model::DownloadId;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

const MAGIC: &[u8; 4] = b"GXST";
const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedSpan {
    pub start: u64,
    pub end_inclusive: u64,
    pub adapter_id: String,
}

impl CompletedSpan {
    pub fn len(&self) -> u64 {
        self.end_inclusive
            .saturating_sub(self.start)
            .saturating_add(1)
    }

    pub fn is_empty(&self) -> bool {
        self.end_inclusive < self.start
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarState {
    pub download_id: DownloadId,
    pub total_size: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub chunk_size: u64,
    pub completed_spans: Vec<CompletedSpan>,
}

impl SidecarState {
    pub fn new(
        download_id: DownloadId,
        total_size: Option<u64>,
        etag: Option<String>,
        last_modified: Option<String>,
        chunk_size: u64,
    ) -> Self {
        Self {
            download_id,
            total_size,
            etag,
            last_modified,
            chunk_size,
            completed_spans: Vec::new(),
        }
    }

    /// Record a completed inclusive byte range `[start, end_inclusive]` and coalesce
    /// adjacent/overlapping spans belonging to the same adapter.
    pub fn record_span(&mut self, start: u64, end_inclusive: u64, adapter_id: impl Into<String>) {
        if end_inclusive < start {
            return;
        }
        let adapter_id = adapter_id.into();
        self.completed_spans.push(CompletedSpan {
            start,
            end_inclusive,
            adapter_id,
        });
        self.completed_spans
            .sort_by_key(|s| (s.start, s.end_inclusive));

        let mut merged: Vec<CompletedSpan> = Vec::with_capacity(self.completed_spans.len());
        for span in self.completed_spans.drain(..) {
            if let Some(last) = merged.last_mut() {
                if last.adapter_id == span.adapter_id
                    && span.start <= last.end_inclusive.saturating_add(1)
                {
                    last.end_inclusive = last.end_inclusive.max(span.end_inclusive);
                    continue;
                }
            }
            merged.push(span);
        }
        self.completed_spans = merged;
    }

    /// Total unique bytes downloaded across all recorded spans.
    pub fn completed_bytes(&self) -> u64 {
        if self.completed_spans.is_empty() {
            return 0;
        }
        let mut ranges: Vec<(u64, u64)> = self
            .completed_spans
            .iter()
            .map(|s| (s.start, s.end_inclusive))
            .collect();
        ranges.sort_by_key(|r| r.0);

        let mut total = 0u64;
        let mut cur = ranges[0];
        for (s, e) in ranges.into_iter().skip(1) {
            if s <= cur.1.saturating_add(1) {
                cur.1 = cur.1.max(e);
            } else {
                total += cur.1 - cur.0 + 1;
                cur = (s, e);
            }
        }
        total += cur.1 - cur.0 + 1;
        total
    }

    /// Highest contiguous byte offset starting from 0 (used by single-stream resume).
    pub fn contiguous_prefix_len(&self) -> u64 {
        let mut ranges: Vec<(u64, u64)> = self
            .completed_spans
            .iter()
            .map(|s| (s.start, s.end_inclusive))
            .collect();
        ranges.sort_by_key(|r| r.0);

        let mut offset = 0u64;
        for (s, e) in ranges {
            if s <= offset {
                offset = offset.max(e.saturating_add(1));
            } else {
                break;
            }
        }
        offset
    }

    /// Atomically write sidecar state with a CRC32 integrity header.
    pub fn save_atomic(&self, path: impl AsRef<Path>) -> StorageResult<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let payload = serde_json::to_vec(self)?;
        let crc = crc32fast::hash(&payload);
        let len = payload.len() as u32;

        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = std::path::PathBuf::from(tmp_os);

        {
            let mut f = File::create(&tmp_path)?;
            f.write_all(MAGIC)?;
            f.write_all(&FORMAT_VERSION.to_le_bytes())?;
            f.write_all(&crc.to_le_bytes())?;
            f.write_all(&len.to_le_bytes())?;
            f.write_all(&payload)?;
            f.sync_all()?;
        }

        // On Windows, fs::rename fails if destination exists on some older APIs;
        // std::fs::rename uses MoveFileExW(MOVEFILE_REPLACE_EXISTING) in modern Rust std.
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    /// Load and verify a sidecar file.
    pub fn load(path: impl AsRef<Path>) -> StorageResult<Self> {
        let bytes = fs::read(path)?;
        if bytes.len() < 16 {
            return Err(StorageError::CorruptSidecar(
                "file shorter than 16-byte header".into(),
            ));
        }
        if &bytes[0..4] != MAGIC {
            return Err(StorageError::CorruptSidecar("invalid magic header".into()));
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != FORMAT_VERSION {
            return Err(StorageError::CorruptSidecar(format!(
                "unsupported version {version}"
            )));
        }
        let expected_crc = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let payload_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if bytes.len() != 16 + payload_len {
            return Err(StorageError::CorruptSidecar(format!(
                "payload length mismatch: expected {payload_len}, got {}",
                bytes.len() - 16
            )));
        }
        let payload = &bytes[16..];
        let actual_crc = crc32fast::hash(payload);
        if actual_crc != expected_crc {
            return Err(StorageError::CorruptSidecar(format!(
                "CRC32 mismatch: expected {expected_crc:#x}, got {actual_crc:#x}"
            )));
        }
        let state: Self = serde_json::from_slice(payload)?;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sidecar_roundtrip_and_coalescing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sample.bin.gxstate");

        let mut sc = SidecarState::new(
            DownloadId::new(),
            Some(1000),
            Some("\"abc\"".into()),
            None,
            256,
        );
        sc.record_span(0, 99, "wifi");
        sc.record_span(100, 199, "wifi");
        sc.record_span(200, 299, "eth");
        sc.record_span(500, 599, "wifi");

        assert_eq!(sc.completed_spans.len(), 3);
        assert_eq!(sc.contiguous_prefix_len(), 300);
        assert_eq!(sc.completed_bytes(), 400);

        sc.save_atomic(&path).unwrap();
        let loaded = SidecarState::load(&path).unwrap();
        assert_eq!(loaded.contiguous_prefix_len(), 300);
        assert_eq!(loaded.completed_bytes(), 400);
        assert_eq!(loaded.etag.as_deref(), Some("\"abc\""));
    }

    #[test]
    fn sidecar_detects_bitflip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("corrupt.gxstate");
        let sc = SidecarState::new(DownloadId::new(), Some(100), None, None, 64);
        sc.save_atomic(&path).unwrap();

        let mut raw = fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        fs::write(&path, raw).unwrap();

        let err = SidecarState::load(&path).unwrap_err();
        assert!(matches!(err, StorageError::CorruptSidecar(_)));
    }
}
