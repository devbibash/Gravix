use crate::error::{ProtocolError, ProtocolResult};
use serde::{Deserialize, Serialize};

/// Inclusive byte range `[start, end_inclusive]`.
/// When `end_inclusive` is `None`, it represents an open-ended range `bytes=start-`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteRange {
    pub start: u64,
    pub end_inclusive: Option<u64>,
}

impl ByteRange {
    pub fn closed(start: u64, end_inclusive: u64) -> Self {
        Self {
            start,
            end_inclusive: Some(end_inclusive),
        }
    }

    pub fn from_offset(start: u64) -> Self {
        Self {
            start,
            end_inclusive: None,
        }
    }

    pub fn to_http_header(&self) -> String {
        match self.end_inclusive {
            Some(end) => format!("bytes={}-{}", self.start, end),
            None => format!("bytes={}-", self.start),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end_inclusive: u64,
    pub total_size: Option<u64>,
}

impl ContentRange {
    pub fn len(&self) -> u64 {
        self.end_inclusive - self.start + 1
    }

    pub fn is_empty(&self) -> bool {
        false
    }
}

/// Parse an HTTP `Content-Range` header of the form `bytes START-END/TOTAL` or `bytes START-END/*`.
pub fn parse_content_range(header: &str) -> ProtocolResult<ContentRange> {
    let trimmed = header.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))
        .ok_or_else(|| {
            ProtocolError::ContentRangeMismatch(format!(
                "unsupported Content-Range unit: {trimmed}"
            ))
        })?;

    let (range_part, total_part) = rest.split_once('/').ok_or_else(|| {
        ProtocolError::ContentRangeMismatch(format!("missing '/' in Content-Range: {trimmed}"))
    })?;

    let (start_str, end_str) = range_part.split_once('-').ok_or_else(|| {
        ProtocolError::ContentRangeMismatch(format!("missing '-' in Content-Range: {trimmed}"))
    })?;

    let start: u64 = start_str.trim().parse().map_err(|_| {
        ProtocolError::ContentRangeMismatch(format!("invalid start in Content-Range: {trimmed}"))
    })?;
    let end_inclusive: u64 = end_str.trim().parse().map_err(|_| {
        ProtocolError::ContentRangeMismatch(format!("invalid end in Content-Range: {trimmed}"))
    })?;

    if end_inclusive < start {
        return Err(ProtocolError::ContentRangeMismatch(format!(
            "end < start in Content-Range: {trimmed}"
        )));
    }

    let total_size = if total_part.trim() == "*" {
        None
    } else {
        let total: u64 = total_part.trim().parse().map_err(|_| {
            ProtocolError::ContentRangeMismatch(format!(
                "invalid total in Content-Range: {trimmed}"
            ))
        })?;
        if end_inclusive >= total {
            return Err(ProtocolError::ContentRangeMismatch(format!(
                "end >= total in Content-Range: {trimmed}"
            )));
        }
        Some(total)
    };

    Ok(ContentRange {
        start,
        end_inclusive,
        total_size,
    })
}

/// Validate a parsed `Content-Range` against the requested `ByteRange` and expected total file size.
pub fn validate_content_range(
    requested: ByteRange,
    actual: ContentRange,
    expected_total: Option<u64>,
) -> ProtocolResult<()> {
    if actual.start != requested.start {
        return Err(ProtocolError::ContentRangeMismatch(format!(
            "start offset mismatch: requested {}, got {}",
            requested.start, actual.start
        )));
    }

    if let Some(req_end) = requested.end_inclusive {
        if actual.end_inclusive != req_end {
            // Allow clamping only if server total_size ends earlier than req_end
            let clamped_to_eof = actual
                .total_size
                .is_some_and(|t| t > 0 && actual.end_inclusive == t - 1 && req_end >= t);
            if !clamped_to_eof {
                return Err(ProtocolError::ContentRangeMismatch(format!(
                    "end offset mismatch: requested {req_end}, got {}",
                    actual.end_inclusive
                )));
            }
        }
    }

    if let (Some(exp_total), Some(act_total)) = (expected_total, actual.total_size) {
        if exp_total != act_total {
            return Err(ProtocolError::ContentRangeMismatch(format!(
                "total size mismatch: expected {exp_total}, got {act_total}"
            )));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_content_range() {
        let cr = parse_content_range("bytes 100-199/1000").unwrap();
        assert_eq!(cr.start, 100);
        assert_eq!(cr.end_inclusive, 199);
        assert_eq!(cr.total_size, Some(1000));
        assert_eq!(cr.len(), 100);

        let unknown = parse_content_range("bytes 0-99/*").unwrap();
        assert_eq!(unknown.total_size, None);
    }

    #[test]
    fn rejects_malformed_or_mismatched_content_range() {
        assert!(parse_content_range("items 0-10/100").is_err());
        assert!(parse_content_range("bytes 200-100/1000").is_err());
        assert!(parse_content_range("bytes 0-1000/1000").is_err());

        let actual = parse_content_range("bytes 50-199/1000").unwrap();
        assert!(validate_content_range(ByteRange::closed(100, 199), actual, Some(1000)).is_err());

        let ok = parse_content_range("bytes 100-199/1000").unwrap();
        assert!(validate_content_range(ByteRange::closed(100, 199), ok, Some(1000)).is_ok());
        assert!(validate_content_range(ByteRange::closed(100, 199), ok, Some(2000)).is_err());
    }
}
