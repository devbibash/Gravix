use gravix_core_engine::file_io::compute_sha256_hex;
use gravix_core_engine::{AddDownloadRequest, DownloadEngine, DownloadStatus};
use gravix_storage::Database;
use gravix_test_harness::{FaultServer, FaultServerConfig};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[tokio::test]
async fn normal_download_and_sha256_verification() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    let expected_hash = sha256_hex(server.payload());
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(expected_hash.clone()),
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(done.filename, "sample-artifact.bin");
    assert_eq!(done.downloaded_bytes, server.payload().len() as u64);
    assert!(
        !done.sidecar_path().exists(),
        "sidecar should be cleaned up on completion"
    );

    let actual_bytes = std::fs::read(done.target_path()).unwrap();
    assert_eq!(actual_bytes, server.payload());
    assert_eq!(
        compute_sha256_hex(&done.target_path()).unwrap(),
        expected_hash
    );

    let stats = engine.network_contributions(rec.id).unwrap();
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].bytes_downloaded, server.payload().len() as u64);
}

#[tokio::test]
async fn no_range_server_downloads_cleanly_in_single_stream() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/no-range"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert!(!done.accepts_ranges);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());
}

#[tokio::test]
async fn redirect_chain_resolves_and_downloads() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/redirect"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert!(done.final_url.as_deref().unwrap().ends_with("/normal"));
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());
}

#[tokio::test]
async fn mid_stream_drop_resumes_from_sidecar_without_restarting() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/drop-once"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let first = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(first.status, DownloadStatus::Failed);
    assert!(first.downloaded_bytes >= 128 * 1024);
    assert!(first.sidecar_path().exists());

    // Resume and verify completion with identical payload
    engine.start_or_resume(rec.id).unwrap();
    let second = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(second.status, DownloadStatus::Completed);
    assert_eq!(
        std::fs::read(second.target_path()).unwrap(),
        server.payload()
    );
}

#[tokio::test]
async fn content_range_mismatch_aborts_cleanly() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/bad-range"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Failed);
    let err = done.error_message.unwrap_or_default();
    assert!(
        err.contains("Content-Range") || err.contains("206"),
        "expected Content-Range error, got: {err}"
    );
}

#[tokio::test]
async fn expired_link_replace_url_preserves_progress_and_finishes() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    // First attempt drops mid-stream via /drop-once
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/drop-once"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();
    let partial = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(partial.status, DownloadStatus::Failed);
    assert!(partial.downloaded_bytes >= 128 * 1024);

    // Point to an expired URL -> should transition to Expired
    server.set_expired(true);
    engine.replace_url(rec.id, server.url("/expired")).unwrap();
    engine.start_or_resume(rec.id).unwrap();
    let expired = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(expired.status, DownloadStatus::Expired);
    assert_eq!(expired.downloaded_bytes, partial.downloaded_bytes);

    // Replace with fresh working URL -> resumes from existing progress and completes!
    engine.replace_url(rec.id, server.url("/normal")).unwrap();
    engine.start_or_resume(rec.id).unwrap();
    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());
}

#[tokio::test]
async fn etag_change_triggers_clean_restart() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/drop-once"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();
    let partial = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(partial.status, DownloadStatus::Failed);

    // Swap ETag on server so revalidation detects change and restarts cleanly
    server.set_etag_swapped(true);
    engine.start_or_resume(rec.id).unwrap();
    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(done.etag.as_deref(), Some("\"gravix-v2-changed\""));
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());
}

#[tokio::test]
async fn link_that_refuses_head_still_downloads_via_get_probe() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let engine = DownloadEngine::new(Database::open_in_memory().unwrap());

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/head-forbidden"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "{:?}",
        done.error_message
    );
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());
}

#[tokio::test]
async fn random_mirror_redirector_serves_every_chunk_from_the_probed_mirror() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let engine = DownloadEngine::new(Database::open_in_memory().unwrap());

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/random-mirror"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: Some(4),
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(
        done.status,
        DownloadStatus::Completed,
        "{:?}",
        done.error_message
    );
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());
}
