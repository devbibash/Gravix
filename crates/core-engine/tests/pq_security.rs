use gravix_core_engine::{AddDownloadRequest, DownloadEngine, DownloadStatus, SecurityPolicy};
use gravix_storage::Database;
use gravix_test_harness::{FaultServer, FaultServerConfig};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[tokio::test]
async fn pq_hybrid_at_rest_download_encrypts_and_decrypts_cleanly() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    engine.set_security_policy(SecurityPolicy {
        encrypt_completed_files: true,
        ..Default::default()
    });

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(sha256_hex(server.payload())),
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert!(
        done.filename.ends_with(".gxenc"),
        "expected .gxenc filename, got {}",
        done.filename
    );

    let enc_path = done.target_path();
    assert!(enc_path.exists());
    assert!(
        !dir.path().join("sample-artifact.bin").exists(),
        "plaintext file must be removed after quantum-hybrid at-rest encryption"
    );
    assert_ne!(std::fs::read(&enc_path).unwrap(), server.payload());

    // Decrypt using the engine's local X25519 + ML-KEM-768 vault key
    let dec_path = dir.path().join("decrypted.bin");
    engine.decrypt_download_file(&enc_path, &dec_path).unwrap();
    assert_eq!(std::fs::read(&dec_path).unwrap(), server.payload());
}

#[tokio::test]
async fn https_only_policy_blocks_plain_http_downloads() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    engine.set_security_policy(SecurityPolicy {
        https_only: true,
        ..Default::default()
    });

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Failed);
    let err = done.error_message.unwrap_or_default();
    assert!(
        err.contains("HTTPS-only"),
        "expected HTTPS-only error message, got: {err}"
    );
}
