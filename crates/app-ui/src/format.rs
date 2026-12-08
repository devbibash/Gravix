#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCategory {
    Video,
    Torrents,
    Archives,
    Documents,
    Other,
}

pub fn classify_filename(filename: &str) -> FileCategory {
    let ext = filename
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" => FileCategory::Video,
        "torrent" => FileCategory::Torrents,
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" | "bz2" | "zst" | "iso" => {
            FileCategory::Archives
        }
        "pdf" | "doc" | "docx" | "txt" | "md" | "csv" | "xlsx" | "pptx" | "epub" => {
            FileCategory::Documents
        }
        _ => FileCategory::Other,
    }
}

pub fn extract_host(url: &str) -> String {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(url)
        .to_string()
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format speed value + unit separately for the large network card readout.
pub fn format_speed_parts(bps: u64) -> (String, &'static str) {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bps as f64;
    if b >= MIB {
        (format!("{:.1}", b / MIB), "MB/s")
    } else if b >= KIB {
        (format!("{:.1}", b / KIB), "KB/s")
    } else {
        (format!("{:.1}", b / MIB), "MB/s")
    }
}

pub fn format_speed(bps: u64) -> String {
    if bps == 0 {
        "0.0 MB/s".to_string()
    } else {
        let (val, unit) = format_speed_parts(bps);
        format!("{val} {unit}")
    }
}

pub fn format_eta(downloaded: u64, total: Option<u64>, speed_bps: u64) -> String {
    let Some(total) = total else {
        return "—".to_string();
    };
    if downloaded >= total {
        return "Done".to_string();
    }
    if speed_bps == 0 {
        return "—".to_string();
    }
    let remaining = total - downloaded;
    let secs = remaining / speed_bps;
    if secs >= 3600 {
        format!("{}h {:02}m left", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {:02}s left", secs / 60, secs % 60)
    } else {
        format!("{secs}s left")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_speed_and_eta() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_speed(0), "0.0 MB/s");
        assert_eq!(format_eta(500, Some(1000), 100), "5s left");
        assert_eq!(format_eta(0, Some(3700), 1), "1h 01m left");
        assert_eq!(
            extract_host("https://mirror.example.org/file.iso"),
            "mirror.example.org"
        );
    }

    #[test]
    fn classifies_file_categories() {
        assert_eq!(classify_filename("clip.mp4"), FileCategory::Video);
        assert_eq!(classify_filename("ubuntu.iso"), FileCategory::Archives);
        assert_eq!(classify_filename("linux.torrent"), FileCategory::Torrents);
        assert_eq!(classify_filename("report.pdf"), FileCategory::Documents);
        assert_eq!(classify_filename("binary.bin"), FileCategory::Other);
    }
}
