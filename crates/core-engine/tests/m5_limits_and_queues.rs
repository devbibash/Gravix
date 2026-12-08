use chrono::{Local, TimeZone, Utc};
use gravix_core_engine::{
    period_start_for, AdaptiveConfig, AddDownloadRequest, AllowancePeriod, DataAllowanceRecord,
    DownloadEngine, DownloadStatus, MultiChunkConfig, QueueRuleRecord, ShutdownHook,
    ALLOWANCE_REACHED_NOTE, ALL_DAYS_MASK,
};
use gravix_net_bind::BoundConnector;
use gravix_storage::Database;
use gravix_test_harness::{FaultServer, FaultServerConfig};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn make_payload(size: usize) -> Vec<u8> {
    let mut payload = vec![0u8; size];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 29 + 11) & 0xFF) as u8;
    }
    payload
}

struct MockShutdownHook {
    triggered: Arc<AtomicBool>,
}

impl ShutdownHook for MockShutdownHook {
    fn trigger_shutdown(&self) -> std::io::Result<()> {
        self.triggered.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn global_speed_cap_throttles_download_cleanly() {
    let payload = make_payload(256 * 1024); // 256 KiB
    let server = FaultServer::start(FaultServerConfig {
        payload: payload.clone(),
        ..Default::default()
    })
    .await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(64 * 1024),
            enable_tail_racing: false,
            ..Default::default()
        },
    );

    // Cap at 256 KiB/s -> 256 KiB payload with 64 KiB burst should take >= ~600ms
    engine.set_global_cap_bps(Some(256 * 1024));

    let t0 = Instant::now();
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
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
    let elapsed = t0.elapsed();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), payload);
    assert!(
        elapsed >= Duration::from_millis(450),
        "expected rate-limited download to take >= 450ms, took {:?}",
        elapsed
    );
}

#[tokio::test]
async fn adapter_data_allowance_exhaustion_fails_over_to_remaining_network() {
    let payload = make_payload(512 * 1024); // 512 KiB
    let server = FaultServer::start(FaultServerConfig {
        payload: payload.clone(),
        throttle_delay: Duration::from_millis(5),
        ..Default::default()
    })
    .await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(64 * 1024),
            adaptive: AdaptiveConfig {
                initial_streams: 2,
                max_streams: 2,
                ..Default::default()
            },
            enable_tail_racing: false,
            ..Default::default()
        },
    );

    let net_a = BoundConnector::for_local_ip("net-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let net_b = BoundConnector::for_local_ip("net-b", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));
    engine.set_connectors(vec![net_a, net_b]);

    // Give net-a a strict 128 KiB daily allowance; net-b is unlimited
    let now = Utc::now();
    engine
        .set_allowance(DataAllowanceRecord {
            adapter_id: "net-a".into(),
            period: AllowancePeriod::Daily,
            limit_bytes: 128 * 1024,
            used_bytes: 0,
            period_start_utc: period_start_for(AllowancePeriod::Daily, now),
        })
        .unwrap();

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/throttle"),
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
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), payload);

    let stats = engine.network_contributions(rec.id).unwrap();
    let net_a_stat = stats.iter().find(|s| s.adapter_id == "net-a").unwrap();
    let net_b_stat = stats.iter().find(|s| s.adapter_id == "net-b").unwrap();
    assert_eq!(
        net_a_stat.status_note.as_deref(),
        Some(ALLOWANCE_REACHED_NOTE)
    );
    assert!(
        net_b_stat.bytes_downloaded > 0,
        "net-b must finish the remaining chunks"
    );
    assert_eq!(engine.remaining_allowance_today(), Some(0));
}

#[tokio::test]
async fn queue_scheduler_respects_window_concurrency_and_shutdown_hook() {
    let payload = make_payload(128 * 1024);
    let server = FaultServer::start(FaultServerConfig {
        payload: payload.clone(),
        ..Default::default()
    })
    .await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();
    let engine = DownloadEngine::new(db);

    engine
        .save_queue_rule(&QueueRuleRecord {
            name: "Default".into(),
            max_concurrent: 1,
            enabled: true,
            days_mask: ALL_DAYS_MASK,
            start_minute: 9 * 60,
            end_minute: 17 * 60,
            shutdown_when_done: true,
        })
        .unwrap();

    let d1 = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: Some("first.bin".into()),
            expected_sha256: None,
            auto_start: false,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let d2 = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: Some("second.bin".into()),
            expected_sha256: None,
            auto_start: false,
            streams: Some(1),
            adapters: None,
        })
        .await
        .unwrap();

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let hook = MockShutdownHook {
        triggered: shutdown_flag.clone(),
    };

    // Outside schedule window (02:00) -> starts nothing, no shutdown
    let night = Local.with_ymd_and_hms(2026, 12, 7, 2, 0, 0).unwrap();
    assert_eq!(engine.tick_queues(night, Some(&hook)).unwrap(), 0);
    assert!(!shutdown_flag.load(Ordering::SeqCst));

    // Inside schedule window (10:00) -> max_concurrent=1 starts only 1 download
    let morning = Local.with_ymd_and_hms(2026, 12, 7, 10, 0, 0).unwrap();
    assert_eq!(engine.tick_queues(morning, Some(&hook)).unwrap(), 1);
    assert!(!shutdown_flag.load(Ordering::SeqCst));

    // Wait for whichever started first to complete, then tick again to start the second
    let first_started = if engine.get_download(d1.id).unwrap().status != DownloadStatus::Queued {
        d1.id
    } else {
        d2.id
    };
    let other = if first_started == d1.id { d2.id } else { d1.id };

    let done1 = engine.wait_for_finish(first_started).await.unwrap();
    assert_eq!(done1.status, DownloadStatus::Completed);

    assert_eq!(engine.tick_queues(morning, Some(&hook)).unwrap(), 1);
    let done2 = engine.wait_for_finish(other).await.unwrap();
    assert_eq!(done2.status, DownloadStatus::Completed);

    // Final tick sees 0 remaining work after active work -> triggers shutdown hook!
    assert_eq!(engine.tick_queues(morning, Some(&hook)).unwrap(), 0);
    assert!(shutdown_flag.load(Ordering::SeqCst));
}
