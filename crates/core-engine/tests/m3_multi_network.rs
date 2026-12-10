use gravix_core_engine::{
    run_benchmark_suite, AdaptiveConfig, AddDownloadRequest, BenchmarkMode, BenchmarkOptions,
    DownloadEngine, DownloadStatus, EngineEvent, MultiChunkConfig, HOST_REJECTED_NOTE,
};
use gravix_net_bind::health::probe_connector_health;
use gravix_net_bind::{list_adapters, AdapterHealth, BoundConnector, ProbeConfig};
use gravix_storage::Database;
use gravix_test_harness::{FaultServer, FaultServerConfig};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;
use tempfile::tempdir;

fn make_payload(size: usize) -> Vec<u8> {
    let mut payload = vec![0u8; size];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 53 + 19) & 0xFF) as u8;
    }
    payload
}

/// Whether the secondary loopback address is usable on this host.
///
/// Linux and Windows route all of `127.0.0.0/8` to the loopback interface, so
/// `127.0.0.2` works out of the box. Stock macOS does not: the address needs
/// `sudo ifconfig lo0 alias 127.0.0.2 up` first. The two-network tests bind
/// that address, so they skip with an explanation where it is missing.
fn secondary_loopback_ready() -> bool {
    let listener = match std::net::TcpListener::bind((Ipv4Addr::new(127, 0, 0, 2), 0)) {
        Ok(listener) => listener,
        Err(_) => return false,
    };
    let addr = listener
        .local_addr()
        .expect("bound listener has an address");
    std::net::TcpStream::connect(addr).is_ok()
}

/// Skips the test when the host has no usable `127.0.0.2` loopback.
macro_rules! require_secondary_loopback {
    () => {
        if !secondary_loopback_ready() {
            eprintln!(
                "skipping: 127.0.0.2 is not a loopback address on this host \
                 (macOS needs: sudo ifconfig lo0 alias 127.0.0.2 up)"
            );
            return;
        }
    };
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[tokio::test]
async fn os_adapter_enumeration_and_egress_health_probe() {
    let adapters = list_adapters().expect("OS adapter enumeration should succeed");
    assert!(
        !adapters.is_empty(),
        "expected at least one OS network adapter"
    );

    // Verify health probe against a local test server (200 -> InternetAvailable, 302 -> Restricted)
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let url = server.url("/normal");
    let host_port = url
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    let (host, port_str) = host_port.split_once(':').unwrap();
    let port: u16 = port_str.parse().unwrap();

    let connector =
        BoundConnector::for_local_ip("loopback-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let ok_res = probe_connector_health(
        &connector,
        &ProbeConfig {
            host: host.to_string(),
            port,
            path: "/normal".into(),
            timeout: Duration::from_secs(2),
            unstable_rtt_threshold: Duration::from_secs(2),
        },
    )
    .await;
    assert_eq!(ok_res.health, AdapterHealth::InternetAvailable);

    // Redirect (302) simulates captive portal -> Restricted
    let restricted_res = probe_connector_health(
        &connector,
        &ProbeConfig {
            host: host.to_string(),
            port,
            path: "/redirect".into(),
            timeout: Duration::from_secs(2),
            unstable_rtt_threshold: Duration::from_secs(2),
        },
    )
    .await;
    assert_eq!(restricted_res.health, AdapterHealth::Restricted);
}

#[tokio::test]
async fn multi_network_benchmark_proves_speedup_across_two_bound_ips() {
    require_secondary_loopback!();
    // 2 MiB so the paced transfer (~1 s per IP) outweighs fixed per-run setup on slow CI runners.
    let payload = make_payload(2 * 1024 * 1024);
    let cfg = FaultServerConfig {
        payload: payload.clone(),
        ..Default::default()
    };
    let server = FaultServer::start(cfg).await;
    let tmp = tempdir().unwrap();

    let net_a = BoundConnector::for_local_ip("net-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let net_b = BoundConnector::for_local_ip("net-b", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));

    let report = run_benchmark_suite(BenchmarkOptions {
        url: server.url("/per-ip-cap"),
        connectors: vec![net_a, net_b],
        iterations: 1,
        chunk_size_override: Some(256 * 1024), // 8 chunks
        work_dir: tmp.path().to_path_buf(),
    })
    .await;

    let single_net = report
        .summaries
        .iter()
        .find(|s| s.mode == BenchmarkMode::MultiConnSingleNet)
        .unwrap();
    let multi_net = report
        .summaries
        .iter()
        .find(|s| s.mode == BenchmarkMode::MultiConnMultiNet)
        .unwrap();

    assert_eq!(single_net.failures, 0);
    assert_eq!(multi_net.failures, 0);
    assert!(
        multi_net.avg_speed_mib_s > single_net.avg_speed_mib_s * 1.4,
        "expected multi-network ({:.2} MiB/s) to beat single-network ({:.2} MiB/s) by >40%",
        multi_net.avg_speed_mib_s,
        single_net.avg_speed_mib_s
    );

    let multi_run = report
        .runs
        .iter()
        .find(|r| r.mode == BenchmarkMode::MultiConnMultiNet)
        .unwrap();
    assert_eq!(multi_run.per_network.len(), 2);
    assert!(
        multi_run.per_network.iter().all(|n| n.bytes_downloaded > 0),
        "both bound networks must contribute bytes: {:?}",
        multi_run.per_network
    );
}

#[tokio::test]
async fn progress_events_report_measured_speed_per_network() {
    require_secondary_loopback!();
    let payload = make_payload(1024 * 1024);
    let cfg = FaultServerConfig {
        payload: payload.clone(),
        throttle_delay: Duration::from_millis(5),
        max_concurrent_conns: 16,
        ..Default::default()
    };
    let server = FaultServer::start(cfg).await;
    let dir = tempdir().unwrap();
    let db = Database::open_in_memory().unwrap();

    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override: Some(64 * 1024),
            adaptive: AdaptiveConfig {
                initial_streams: 2,
                max_streams: 4,
                ..Default::default()
            },
            enable_tail_racing: false,
            ..Default::default()
        },
    );
    let net_a = BoundConnector::for_local_ip("net-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let net_b = BoundConnector::for_local_ip("net-b", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));
    engine.set_connectors(vec![net_a, net_b]);

    let mut rx = engine.subscribe();
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/throttle"),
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

    // Every progress event must break the speed down by network, so the UI can show
    // each network's own measured speed instead of splitting the total evenly.
    let mut saw_progress = false;
    let mut nonzero: std::collections::HashSet<String> = Default::default();
    while let Ok(ev) = rx.try_recv() {
        if let EngineEvent::Progress {
            id, adapter_speeds, ..
        } = ev
        {
            if id != rec.id {
                continue;
            }
            saw_progress = true;
            let ids: Vec<&str> = adapter_speeds.iter().map(|(a, _)| a.as_str()).collect();
            assert!(
                ids.contains(&"net-a") && ids.contains(&"net-b"),
                "progress event missing a network: {adapter_speeds:?}"
            );
            for (adapter, bps) in adapter_speeds {
                if bps > 0 {
                    nonzero.insert(adapter);
                }
            }
        }
    }
    assert!(saw_progress, "expected at least one Progress event");
    assert!(
        nonzero.contains("net-a") && nonzero.contains("net-b"),
        "expected both networks to report a measured speed, got: {nonzero:?}"
    );
}

#[tokio::test]
async fn per_ip_host_rejection_marks_adapter_and_finishes_on_remaining() {
    let payload = make_payload(512 * 1024);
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
            chunk_size_override: Some(64 * 1024),
            adaptive: AdaptiveConfig {
                initial_streams: 2,
                max_streams: 4,
                ..Default::default()
            },
            enable_tail_racing: false,
            ..Default::default()
        },
    );

    let net_a = BoundConnector::for_local_ip("net-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let net_b = BoundConnector::for_local_ip("net-b", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));
    engine.set_connectors(vec![net_a, net_b]);

    let mut rx = engine.subscribe();
    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/reject-ip"),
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

    // Verify per-network stats recorded the host rejection note
    let stats = engine.network_contributions(rec.id).unwrap();
    assert!(
        stats
            .iter()
            .any(|s| s.status_note.as_deref() == Some(HOST_REJECTED_NOTE)),
        "expected one adapter marked '{HOST_REJECTED_NOTE}', got: {stats:?}"
    );

    // Verify AdapterHostRejected event was emitted
    // ...and the rejection shows up in the per-network error counts that progress
    // events carry (what the network cards display).
    let mut saw_rejected_event = false;
    let mut max_reported_errors = 0u64;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            EngineEvent::AdapterHostRejected { .. } => saw_rejected_event = true,
            EngineEvent::Progress { adapter_errors, .. } => {
                for (_, n) in adapter_errors {
                    max_reported_errors = max_reported_errors.max(n);
                }
            }
            _ => {}
        }
    }
    assert!(
        saw_rejected_event,
        "expected EngineEvent::AdapterHostRejected"
    );
    assert!(
        max_reported_errors >= 1,
        "expected the rejected network's errors in progress events"
    );
}

fn two_network_engine() -> DownloadEngine {
    let engine = DownloadEngine::with_config(
        Database::open_in_memory().unwrap(),
        MultiChunkConfig {
            chunk_size_override: Some(64 * 1024),
            enable_tail_racing: false,
            ..Default::default()
        },
    );
    engine.set_connectors(vec![
        BoundConnector::for_local_ip("net-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))),
        BoundConnector::for_local_ip("net-b", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))),
    ]);
    engine
}

#[tokio::test]
async fn download_uses_only_the_networks_chosen_for_it() {
    require_secondary_loopback!();
    let payload = make_payload(512 * 1024);
    let server = FaultServer::start(FaultServerConfig {
        payload: payload.clone(),
        max_concurrent_conns: 16,
        ..Default::default()
    })
    .await;
    let dir = tempdir().unwrap();
    let engine = two_network_engine();

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(sha256_hex(&payload)),
            auto_start: true,
            streams: None,
            adapters: Some(vec!["net-b".to_string()]),
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    let stats = engine.network_contributions(rec.id).unwrap();
    assert!(
        stats
            .iter()
            .all(|s| s.adapter_id == "net-b" || s.bytes_downloaded == 0),
        "only net-b may carry bytes, got: {stats:?}"
    );
    assert!(stats
        .iter()
        .any(|s| s.adapter_id == "net-b" && s.bytes_downloaded > 0));
}

#[tokio::test]
async fn download_fails_clearly_when_its_chosen_network_is_unavailable() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let engine = two_network_engine();

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/normal"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: None,
            auto_start: true,
            streams: None,
            adapters: Some(vec!["net-gone".to_string()]),
        })
        .await
        .unwrap();

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Failed);
    assert!(done
        .error_message
        .unwrap_or_default()
        .contains("None of the networks chosen"));
}

#[tokio::test]
async fn no_download_starts_when_every_network_is_switched_off() {
    let server = FaultServer::start(FaultServerConfig::default()).await;
    let dir = tempdir().unwrap();
    let engine = two_network_engine();
    engine.disable_all_networks();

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
    assert_eq!(done.downloaded_bytes, 0);
    assert!(done
        .error_message
        .unwrap_or_default()
        .contains("All networks are switched off"));

    // Switching a network back on lets it run (no fallback was needed).
    engine.set_connectors(vec![BoundConnector::for_local_ip(
        "net-a",
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
    )]);
    engine.start_or_resume(rec.id).unwrap();
    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
}

#[tokio::test]
async fn mid_download_disable_adapter_reassigns_chunks_without_restarting() {
    let payload = make_payload(512 * 1024);
    let cfg = FaultServerConfig {
        payload: payload.clone(),
        throttle_delay: Duration::from_millis(20),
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

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/throttle"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(sha256_hex(&payload)),
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    // Let both adapters pull chunks, then disable net-b mid-download
    tokio::time::sleep(Duration::from_millis(60)).await;
    engine.set_adapter_enabled(rec.id, "net-b", false);

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    assert_eq!(std::fs::read(done.target_path()).unwrap(), payload);
}

#[tokio::test]
async fn network_that_comes_online_mid_download_joins_it() {
    require_secondary_loopback!();
    let payload = make_payload(8 * 1024 * 1024);
    let server = FaultServer::start(FaultServerConfig {
        payload: payload.clone(),
        throttle_delay: Duration::from_millis(5),
        max_concurrent_conns: 16,
        ..Default::default()
    })
    .await;
    let dir = tempdir().unwrap();
    let engine = DownloadEngine::with_config(
        Database::open_in_memory().unwrap(),
        MultiChunkConfig {
            chunk_size_override: Some(64 * 1024),
            enable_tail_racing: false,
            ..Default::default()
        },
    );
    let net_a = BoundConnector::for_local_ip("net-a", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)));
    let net_b = BoundConnector::for_local_ip("net-b", IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));
    engine.set_connectors(vec![net_a.clone()]);

    let rec = engine
        .add_download(AddDownloadRequest {
            url: server.url("/throttle"),
            save_dir: dir.path().to_path_buf(),
            filename: None,
            expected_sha256: Some(sha256_hex(&payload)),
            auto_start: true,
            streams: None,
            adapters: None,
        })
        .await
        .unwrap();

    // Ethernet plugged in after the download started.
    tokio::time::sleep(Duration::from_millis(300)).await;
    engine.set_connectors(vec![net_a, net_b]);

    let done = engine.wait_for_finish(rec.id).await.unwrap();
    assert_eq!(done.status, DownloadStatus::Completed);
    let stats = engine.network_contributions(rec.id).unwrap();
    assert!(
        stats
            .iter()
            .any(|s| s.adapter_id == "net-b" && s.bytes_downloaded > 0),
        "net-b joined mid-download but carried no bytes: {stats:?}"
    );
}
