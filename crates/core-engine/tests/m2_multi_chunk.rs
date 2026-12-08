use gravix_core_engine::file_io::{open_target_file, write_all_at};
use gravix_core_engine::{
    AdaptiveConfig, AddDownloadRequest, DownloadEngine, DownloadStatus, MultiChunkConfig,
};
use gravix_storage::{Database, SidecarState};
use gravix_test_harness::{FaultServer, FaultServerConfig};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn make_payload(size: usize) -> Vec<u8> {
    let mut payload = vec![0u8; size];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 73 + 41) & 0xFF) as u8;
    }
    payload
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[tokio::test]
async fn multi_chunk_download_and_sha256_verification() {
    let cfg = FaultServerConfig {
        payload: make_payload(1024 * 1024), // 1 MiB
        ..Default::default()
    };
    let server = FaultServer::start(cfg).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(128 * 1024), // 8 chunks
            adaptive: AdaptiveConfig {
                initial_streams: 4,
                max_streams: 8,
                ..Default::default()
            },
            enable_tail_racing: true,
            ..Default::default()
        },
    );

    let expected_hash = sha256_hex(server.payload());
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(expected_hash),
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), server.payload());

    let report = engine.last_report(rec.id).expect("multi-chunk report");
    assert_eq!(report.scheduler_stats.total_chunks, 8);
    assert_eq!(report.scheduler_stats.completed_chunks, 8);
    assert!(server.request_count() >= 9, "1 HEAD + 8 chunk GETs");
}

#[tokio::test]
async fn multi_chunk_resumes_skipping_already_completed_chunks() {
    let payload = make_payload(1024 * 1024); // 1 MiB
    let cfg = FaultServerConfig {
        payload: payload.clone(),
        ..Default::default()
    };
    let server = FaultServer::start(cfg).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(128 * 1024), // 8 chunks
            enable_tail_racing: false,
            ..Default::default()
        },
    );

    // Queue without starting so we can seed a partial file + sidecar for 4 of 8 chunks
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: Some("sample-artifact.bin".into()),
            expected_sha256: Some(sha256_hex(&payload)),
            auto_start: false,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    let file = open_target_file(&rec.target_path(), Some(payload.len() as u64)).unwrap();
    // Write chunks 0, 2, 4, 6 (non-contiguous!)
    let mut sc = SidecarState::new(
        rec.id,
        Some(payload.len() as u64),
        Some("\"gravix-v1\"".into()),
        None,
        128 * 1024,
    );
    for chunk_idx in [0u64, 2, 4, 6] {
        let start = chunk_idx * 128 * 1024;
        let end = start + 128 * 1024 - 1;
        write_all_at(&file, start, &payload[start as usize..=end as usize]).unwrap();
        sc.record_span(start, end, "default");
    }
    file.sync_all().unwrap();
    sc.save_atomic(rec.sidecar_path()).unwrap();

    engine.start_or_resume(rec.id).unwrap();
    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), payload);

    // 1 HEAD + only 4 missing chunk GETs = 5 requests total!
    assert_eq!(server.request_count(), 5);
}

#[tokio::test]
async fn tail_racing_wins_against_slow_tail_chunk() {
    let payload = make_payload(512 * 1024); // 512 KiB
    let cfg = FaultServerConfig {
        payload: payload.clone(),
        ..Default::default()
    };
    let server = FaultServer::start(cfg).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(128 * 1024), // 4 chunks; chunk 3 triggers /slow-tail
            adaptive: AdaptiveConfig {
                initial_streams: 4,
                max_streams: 4,
                ..Default::default()
            },
            enable_tail_racing: true,
            ..Default::default()
        },
    );

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/slow-tail"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(sha256_hex(&payload)),
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), payload);

    let report = engine.last_report(rec.id).expect("multi-chunk report");
    assert!(
        report.scheduler_stats.tail_races_started >= 1,
        "expected tail racing to trigger on slow final chunk"
    );
}

#[tokio::test]
async fn adaptive_controller_respects_server_connection_cap() {
    let payload = make_payload(512 * 1024);
    let cfg = FaultServerConfig {
        payload: payload.clone(),
        max_concurrent_conns: 2,
        ..Default::default()
    };
    let server = FaultServer::start(cfg).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(64 * 1024), // 8 chunks
            adaptive: AdaptiveConfig {
                min_streams: 1,
                initial_streams: 6, // deliberately starts above server cap of 2
                max_streams: 8,
                fixed_streams: None,
                min_growth_gain: 0.08,
            },
            enable_tail_racing: false,
            ..Default::default()
        },
    );

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/cap-conns"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(sha256_hex(&payload)),
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), payload);

    assert!(
        server.cap_rejections() > 0,
        "server should have enforced cap"
    );
    let report = engine.last_report(rec.id).expect("multi-chunk report");
    assert!(
        report.pools[0].server_cap.is_some(),
        "adaptive controller should have recorded a server cap"
    );
}
