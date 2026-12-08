use crate::adaptive::AdaptiveConfig;
use crate::engine::{AddDownloadRequest, DownloadEngine};
use crate::multi_chunk::MultiChunkConfig;
use chrono::{DateTime, Utc};
use gravix_net_bind::BoundConnector;
use gravix_storage::{Database, DownloadStatus};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkMode {
    SingleConnection,
    MultiConnSingleNet,
    MultiConnMultiNet,
}

impl BenchmarkMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::SingleConnection => "single_connection",
            Self::MultiConnSingleNet => "multi_conn_single_net",
            Self::MultiConnMultiNet => "multi_conn_multi_net",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkNetworkResult {
    pub adapter_id: String,
    pub bytes_downloaded: u64,
    pub avg_speed_mib_s: f64,
    pub error_count: u64,
    pub server_cap: Option<usize>,
    pub status_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkRunResult {
    pub mode: BenchmarkMode,
    pub iteration: usize,
    pub status: String,
    pub bytes_downloaded: u64,
    pub duration_secs: f64,
    pub measured_speed_mib_s: f64,
    pub measured_speed_mbps: f64,
    pub tail_races_started: u64,
    pub per_network: Vec<BenchmarkNetworkResult>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeSummary {
    pub mode: BenchmarkMode,
    pub runs: usize,
    pub successes: usize,
    pub failures: usize,
    pub avg_speed_mib_s: f64,
    pub avg_speed_mbps: f64,
    pub total_errors: u64,
    pub observed_server_caps: Vec<usize>,
    pub host_rejected_adapters: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkSuiteReport {
    pub url: String,
    pub timestamp_utc: DateTime<Utc>,
    pub adapters_selected: Vec<String>,
    pub runs: Vec<BenchmarkRunResult>,
    pub summaries: Vec<ModeSummary>,
}

pub struct BenchmarkOptions {
    pub url: String,
    pub connectors: Vec<BoundConnector>,
    pub iterations: usize,
    pub chunk_size_override: Option<u64>,
    pub work_dir: std::path::PathBuf,
}

/// Run the repeatable 3-mode benchmark harness:
/// 1. Single connection (1 stream on primary adapter)
/// 2. Multi-connection on 1 network (adaptive streams on primary adapter)
/// 3. Multi-connection across all selected networks
pub async fn run_benchmark_suite(opts: BenchmarkOptions) -> BenchmarkSuiteReport {
    let iterations = opts.iterations.max(1);
    let connectors = if opts.connectors.is_empty() {
        vec![BoundConnector::default_system()]
    } else {
        opts.connectors
    };
    let primary = vec![connectors[0].clone()];
    let adapters_selected: Vec<String> = connectors.iter().map(|c| c.adapter_id.clone()).collect();

    let modes = [
        (BenchmarkMode::SingleConnection, primary.clone(), Some(1)),
        (BenchmarkMode::MultiConnSingleNet, primary, None),
        (BenchmarkMode::MultiConnMultiNet, connectors, None),
    ];

    let mut runs = Vec::new();
    let mut summaries = Vec::new();

    for (mode, mode_connectors, fixed_streams) in modes {
        let mut mode_runs = Vec::new();
        for iter in 1..=iterations {
            let run = run_single_benchmark(
                mode,
                iter,
                &opts.url,
                mode_connectors.clone(),
                fixed_streams,
                opts.chunk_size_override,
                &opts.work_dir,
            )
            .await;
            mode_runs.push(run);
        }

        let successes = mode_runs.iter().filter(|r| r.status == "completed").count();
        let failures = mode_runs.len() - successes;
        let avg_mib = if successes > 0 {
            mode_runs
                .iter()
                .filter(|r| r.status == "completed")
                .map(|r| r.measured_speed_mib_s)
                .sum::<f64>()
                / successes as f64
        } else {
            0.0
        };
        let avg_mbps = if successes > 0 {
            mode_runs
                .iter()
                .filter(|r| r.status == "completed")
                .map(|r| r.measured_speed_mbps)
                .sum::<f64>()
                / successes as f64
        } else {
            0.0
        };

        let mut total_errors = 0u64;
        let mut caps = Vec::new();
        let mut rejected = Vec::new();
        for r in &mode_runs {
            for net in &r.per_network {
                total_errors += net.error_count;
                if let Some(cap) = net.server_cap {
                    if !caps.contains(&cap) {
                        caps.push(cap);
                    }
                }
                if net.status_note.is_some() && !rejected.contains(&net.adapter_id) {
                    rejected.push(net.adapter_id.clone());
                }
            }
        }

        summaries.push(ModeSummary {
            mode,
            runs: mode_runs.len(),
            successes,
            failures,
            avg_speed_mib_s: avg_mib,
            avg_speed_mbps: avg_mbps,
            total_errors,
            observed_server_caps: caps,
            host_rejected_adapters: rejected,
        });
        runs.extend(mode_runs);
    }

    BenchmarkSuiteReport {
        url: opts.url,
        timestamp_utc: Utc::now(),
        adapters_selected,
        runs,
        summaries,
    }
}

async fn run_single_benchmark(
    mode: BenchmarkMode,
    iteration: usize,
    url: &str,
    connectors: Vec<BoundConnector>,
    fixed_streams: Option<usize>,
    chunk_size_override: Option<u64>,
    work_dir: &Path,
) -> BenchmarkRunResult {
    let db = match Database::open_in_memory() {
        Ok(d) => d,
        Err(e) => {
            return BenchmarkRunResult {
                mode,
                iteration,
                status: "failed".into(),
                bytes_downloaded: 0,
                duration_secs: 0.0,
                measured_speed_mib_s: 0.0,
                measured_speed_mbps: 0.0,
                tail_races_started: 0,
                per_network: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };

    let engine = DownloadEngine::with_config(
        db,
        MultiChunkConfig {
            chunk_size_override,
            adaptive: AdaptiveConfig::default(),
            enable_tail_racing: fixed_streams != Some(1),
            ..Default::default()
        },
    );
    engine.set_connectors(connectors);

    let run_dir = work_dir.join(format!("bench-{}-{}", mode.label(), iteration));
    let _ = std::fs::create_dir_all(&run_dir);

    let t0 = Instant::now();
    let add_res = engine
        .add_download(AddDownloadRequest {
            url: url.to_string(),
            save_dir: run_dir.clone(),
            filename: Some("bench_payload.bin".into()),
            expected_sha256: None,
            auto_start: true,
            streams: fixed_streams,
            adapters: None,
        })
        .await;

    let result = match add_res {
        Ok(rec) => match engine.wait_for_finish(rec.id).await {
            Ok(done) => {
                let dur = t0.elapsed().as_secs_f64().max(0.0001);
                let bytes = done.downloaded_bytes;
                let mib_s = (bytes as f64 / (1024.0 * 1024.0)) / dur;
                let mbps = (bytes as f64 * 8.0 / 1_000_000.0) / dur;

                let (tail_races, per_network) = if let Some(rep) = engine.last_report(rec.id) {
                    let nets = rep
                        .pools
                        .into_iter()
                        .map(|p| BenchmarkNetworkResult {
                            adapter_id: p.adapter_id,
                            bytes_downloaded: p.bytes_downloaded,
                            avg_speed_mib_s: p.avg_speed_bps as f64 / (1024.0 * 1024.0),
                            error_count: p.error_count,
                            server_cap: p.server_cap,
                            status_note: p.status_note,
                        })
                        .collect();
                    (rep.scheduler_stats.tail_races_started, nets)
                } else {
                    let stats = engine.network_contributions(rec.id).unwrap_or_default();
                    let nets = stats
                        .into_iter()
                        .map(|s| BenchmarkNetworkResult {
                            adapter_id: s.adapter_id,
                            bytes_downloaded: s.bytes_downloaded,
                            avg_speed_mib_s: s.avg_speed_bps as f64 / (1024.0 * 1024.0),
                            error_count: s.error_count,
                            server_cap: None,
                            status_note: s.status_note,
                        })
                        .collect();
                    (0, nets)
                };

                BenchmarkRunResult {
                    mode,
                    iteration,
                    status: done.status.as_str().to_string(),
                    bytes_downloaded: bytes,
                    duration_secs: dur,
                    measured_speed_mib_s: if done.status == DownloadStatus::Completed {
                        mib_s
                    } else {
                        0.0
                    },
                    measured_speed_mbps: if done.status == DownloadStatus::Completed {
                        mbps
                    } else {
                        0.0
                    },
                    tail_races_started: tail_races,
                    per_network,
                    error: done.error_message,
                }
            }
            Err(e) => BenchmarkRunResult {
                mode,
                iteration,
                status: "failed".into(),
                bytes_downloaded: 0,
                duration_secs: t0.elapsed().as_secs_f64(),
                measured_speed_mib_s: 0.0,
                measured_speed_mbps: 0.0,
                tail_races_started: 0,
                per_network: Vec::new(),
                error: Some(e.to_string()),
            },
        },
        Err(e) => BenchmarkRunResult {
            mode,
            iteration,
            status: "failed".into(),
            bytes_downloaded: 0,
            duration_secs: t0.elapsed().as_secs_f64(),
            measured_speed_mib_s: 0.0,
            measured_speed_mbps: 0.0,
            tail_races_started: 0,
            per_network: Vec::new(),
            error: Some(e.to_string()),
        },
    };

    let _ = std::fs::remove_dir_all(&run_dir);
    result
}
