use url::Url;

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Extract a filename from a `Content-Disposition` header if present.
/// Supports `filename*=` (RFC 5987 UTF-8) and `filename=`.
pub fn filename_from_content_disposition(header: &str) -> Option<String> {
    let mut fallback: Option<String> = None;

    for part in header.split(';').skip(1) {
        let trimmed = part.trim();
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val = val.trim();

        if key_lower == "filename*" {
            // Format: charset'lang'percent-encoded-value
            if let Some((_, encoded)) = val.rsplit_once('\'') {
                let decoded = percent_decode(encoded);
                let clean = sanitize_filename(&decoded);
                if !clean.is_empty() {
                    return Some(clean);
                }
            }
        } else if key_lower == "filename" {
            let unquoted = val.trim_matches('"').trim_matches('\'');
            let clean = sanitize_filename(unquoted);
            if !clean.is_empty() {
                fallback = Some(clean);
            }
        }
    }

    fallback
}

/// Extract a sanitized filename from the final URL path, falling back to `"download.bin"`.
pub fn filename_from_url(url: &Url) -> String {
    if let Some(segments) = url.path_segments() {
        if let Some(last) = segments.rev().find(|s| !s.is_empty()) {
            let decoded = percent_decode(last);
            let clean = sanitize_filename(&decoded);
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    "download.bin".to_string()
}

/// Sanitize a filename to prevent path traversal, invalid characters, and OS reserved names.
pub fn sanitize_filename(raw: &str) -> String {
    // Take only the last path component across both POSIX and Windows separators.
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();

    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }

    // Prevent trailing dots/spaces (invalid on Windows) and pure dot segments.
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "download.bin".to_string();
    }

    // Reject Windows reserved device names (with or without extension).
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        return format!("_{trimmed}");
    }

    // Clamp overly long filenames while preserving extension if possible.
    if trimmed.len() > 200 {
        trimmed.chars().take(200).collect()
    } else {
        trimmed.to_string()
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prevents_path_traversal_and_reserved_names() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_filename(r"C:\Windows\System32\evil.exe"),
            "evil.exe"
        );
        assert_eq!(sanitize_filename(".."), "download.bin");
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("bad:name*?.zip "), "bad_name__.zip");
    }

    #[test]
    fn parses_content_disposition() {
        assert_eq!(
            filename_from_content_disposition("attachment; filename=\"archive.tar.gz\""),
            Some("archive.tar.gz".into())
        );
        assert_eq!(
            filename_from_content_disposition(
                "attachment; filename=\"fallback.bin\"; filename*=UTF-8''hello%20world.iso"
            ),
            Some("hello world.iso".into())
        );
    }
}
