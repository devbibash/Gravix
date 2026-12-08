//! Google Drive share links -> direct, range-capable download URLs.

use url::Url;

/// Rewrite a Google Drive file link (`/file/d/<id>/view`, `open?id=`, `uc?id=`) to the
/// direct download endpoint. `confirm=t` skips the "can't scan for viruses" page on large files.
/// Returns `None` for anything that is not a Drive file link.
// shortcut: Google Docs/Sheets/Slides editor links need an export format, add when asked.
pub fn drive_direct_url(url: &Url) -> Option<Url> {
    let host = url.host_str()?;
    if host != "drive.google.com" && host != "docs.google.com" {
        return None;
    }
    let query = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    let mut segments = url.path_segments()?;
    let id = match (segments.next(), segments.next(), segments.next()) {
        (Some("file"), Some("d"), Some(id)) => Some(id.to_string()),
        (Some("open" | "uc"), _, _) => query("id"),
        _ => None,
    }
    .filter(|id| {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })?;

    let mut direct = Url::parse("https://drive.usercontent.google.com/download").ok()?;
    direct
        .query_pairs_mut()
        .append_pair("id", &id)
        .append_pair("export", "download")
        .append_pair("confirm", "t");
    if let Some(key) = query("resourcekey") {
        direct.query_pairs_mut().append_pair("resourcekey", &key);
    }
    Some(direct)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(s: &str) -> Option<String> {
        drive_direct_url(&Url::parse(s).unwrap()).map(|u| u.to_string())
    }

    #[test]
    fn rewrites_drive_share_links() {
        let want =
            "https://drive.usercontent.google.com/download?id=1AbC-d_9&export=download&confirm=t";
        assert_eq!(
            direct("https://drive.google.com/file/d/1AbC-d_9/view?usp=sharing").as_deref(),
            Some(want)
        );
        assert_eq!(
            direct("https://drive.google.com/open?id=1AbC-d_9").as_deref(),
            Some(want)
        );
        assert_eq!(
            direct("https://docs.google.com/uc?export=download&id=1AbC-d_9").as_deref(),
            Some(want)
        );
        assert_eq!(
            direct("https://drive.google.com/file/d/1AbC-d_9/view?resourcekey=0-xyz").as_deref(),
            Some(format!("{want}&resourcekey=0-xyz").as_str())
        );
        assert_eq!(direct("https://drive.google.com/drive/folders/1AbC"), None);
        assert_eq!(direct("https://docs.google.com/document/d/1AbC/edit"), None);
        assert_eq!(direct("https://example.com/file/d/1AbC/view"), None);
        assert_eq!(direct("https://drive.google.com/open?id=bad/../id"), None);
    }
}
