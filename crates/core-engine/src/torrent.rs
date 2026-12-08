//! BitTorrent downloads (magnet links and `.torrent` files) through `librqbit`.

use crate::error::{EngineError, EngineResult};
use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, Session, SessionOptions};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, OnceCell};

/// True for `magnet:` links and links or paths to a `.torrent` file.
pub fn is_torrent_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("magnet:?")
        || lower
            .split(['?', '#'])
            .next()
            .is_some_and(|path| path.ends_with(".torrent"))
}

/// Name to show before the torrent's metadata arrives: a magnet's `dn=` parameter,
/// or the `.torrent` file's name without the extension.
pub fn torrent_display_name(url: &str) -> String {
    let magnet_dn = url::Url::parse(url).ok().and_then(|u| {
        u.query_pairs()
            .find(|(k, _)| k == "dn")
            .map(|(_, v)| v.into_owned())
    });
    let name = magnet_dn.unwrap_or_else(|| {
        let file = url
            .split(['?', '#'])
            .next()
            .unwrap_or(url)
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("");
        file.get(..file.len().saturating_sub(".torrent".len()))
            .unwrap_or(file)
            .to_string()
    });
    if name.trim().is_empty() || url.starts_with("magnet:") && name.starts_with("magnet:") {
        "Torrent".to_string()
    } else {
        name
    }
}

pub(crate) struct TorrentProgress {
    pub name: Option<String>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed_bps: u64,
}

/// One shared `librqbit` session, started on the first torrent.
// shortcut: peers use the OS default route, not every network — librqbit binds a whole
// session to one device (Linux/macOS only); spreading peers needs a per-peer connector upstream.
#[derive(Clone, Default)]
pub(crate) struct TorrentClient {
    session: Arc<OnceCell<Arc<Session>>>,
}

impl TorrentClient {
    async fn session(&self, default_dir: &Path) -> EngineResult<Arc<Session>> {
        self.session
            .get_or_try_init(|| async {
                Session::new_with_opts(default_dir.to_path_buf(), SessionOptions::default())
                    .await
                    .map_err(torrent_err)
            })
            .await
            .cloned()
    }

    /// Download until finished (`Ok(true)`) or cancelled (`Ok(false)`). The torrent is
    /// then dropped from the session with its files kept; resuming adds it again and
    /// librqbit re-checks the pieces already on disk.
    pub async fn run(
        &self,
        source: &str,
        out_dir: &Path,
        cap_bps: Option<u64>,
        cancel: &mut watch::Receiver<bool>,
        mut on_progress: impl FnMut(TorrentProgress),
    ) -> EngineResult<bool> {
        let session = self.session(out_dir).await?;
        let lower = source.to_ascii_lowercase();
        let add = if lower.starts_with("magnet:")
            || lower.starts_with("http://")
            || lower.starts_with("https://")
        {
            AddTorrent::from_url(source.to_string())
        } else {
            let path = source.strip_prefix("file://").unwrap_or(source);
            AddTorrent::from_bytes(tokio::fs::read(path).await?)
        };
        let opts = AddTorrentOptions {
            output_folder: Some(out_dir.to_string_lossy().into_owned()),
            overwrite: true, // reuse the pieces of an earlier, paused run
            ratelimits: LimitsConfig {
                download_bps: cap_bps.and_then(|b| NonZeroU32::new(b.min(u32::MAX as u64) as u32)),
                upload_bps: None,
            },
            ..Default::default()
        };
        let handle = match session
            .add_torrent(add, Some(opts))
            .await
            .map_err(torrent_err)?
        {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => h,
            AddTorrentResponse::ListOnly(_) => {
                return Err(EngineError::Torrent("torrent was only listed".into()))
            }
        };

        let result = loop {
            let stats = handle.stats();
            on_progress(TorrentProgress {
                name: handle.name(),
                downloaded: stats.progress_bytes,
                total: (stats.total_bytes > 0).then_some(stats.total_bytes),
                speed_bps: stats
                    .live
                    .as_ref()
                    .map_or(0, |l| (l.download_speed.mbps * 1024.0 * 1024.0) as u64),
            });
            if let Some(err) = stats.error {
                break Err(EngineError::Torrent(err));
            }
            if stats.finished {
                break Ok(true);
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                changed = cancel.changed() => {
                    if changed.is_err() || *cancel.borrow() {
                        break Ok(false);
                    }
                }
            }
        };
        let _ = session.delete(handle.id().into(), false).await;
        result
    }
}

fn torrent_err(e: impl std::fmt::Display) -> EngineError {
    EngineError::Torrent(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_torrent_links() {
        assert!(is_torrent_link("magnet:?xt=urn:btih:abc&dn=Ubuntu"));
        assert!(is_torrent_link("https://example.com/ubuntu.iso.torrent"));
        assert!(is_torrent_link("https://example.com/a.TORRENT?token=1"));
        assert!(is_torrent_link(r"C:\Users\me\Downloads\file.torrent"));
        assert!(!is_torrent_link("https://example.com/file.zip"));
        assert!(!is_torrent_link("https://example.com/torrent/page"));
        assert_eq!(
            torrent_display_name("magnet:?xt=urn:btih:abc&dn=Ubuntu%2024.04"),
            "Ubuntu 24.04"
        );
        assert_eq!(torrent_display_name("magnet:?xt=urn:btih:abc"), "Torrent");
        assert_eq!(
            torrent_display_name("https://x.org/ubuntu.iso.torrent?t=1"),
            "ubuntu.iso"
        );
        assert_eq!(torrent_display_name(r"C:\dl\Movie.torrent"), "Movie");
    }
}
