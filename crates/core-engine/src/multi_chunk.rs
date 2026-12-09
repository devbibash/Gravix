use crate::adaptive::{AdaptiveConfig, AdaptiveController};
use crate::error::{EngineError, EngineResult};
use crate::file_io::write_all_at;
use crate::limits::{LimitsController, ALLOWANCE_REACHED_NOTE};
use crate::scheduler::{choose_chunk_size, ChunkLease, ChunkScheduler, SchedulerStats};
use futures_util::StreamExt;
use gravix_net_bind::BoundConnector;
use gravix_protocols::{DownloadSource, ProtocolError, Validators};
use gravix_storage::SidecarState;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

pub const HOST_REJECTED_NOTE: &str = "not accepted by this host";

#[derive(Debug, Clone)]
pub struct MultiChunkConfig {
    pub chunk_size_override: Option<u64>,
    pub adaptive: AdaptiveConfig,
    pub enable_tail_racing: bool,
    pub max_consecutive_errors: u32,
}

impl Default for MultiChunkConfig {
    fn default() -> Self {
        Self {
            chunk_size_override: None,
            adaptive: AdaptiveConfig::default(),
            enable_tail_racing: true,
            max_consecutive_errors: 12,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PoolSummary {
    pub adapter_id: String,
    pub bytes_downloaded: u64,
    pub avg_speed_bps: u64,
    pub error_count: u64,
    pub server_cap: Option<usize>,
    pub status_note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MultiChunkReport {
    pub paused: bool,
    pub scheduler_stats: SchedulerStats,
    pub pools: Vec<PoolSummary>,
}

#[derive(Debug, Clone)]
pub enum PoolControlCmd {
    SetAdapterEnabled {
        adapter_id: String,
        enabled: bool,
    },
    /// A network that came online after the download started; ignored if already in use.
    AddConnector(BoundConnector),
}

#[derive(Debug, Clone)]
pub enum MultiChunkNotice {
    Progress {
        downloaded_bytes: u64,
        speed_bps: u64,
        /// Measured speed of each network's pool this session: (adapter_id, bytes/s).
        adapter_speeds: Vec<(String, u64)>,
        /// Errors each network's pool has hit in this run: (adapter_id, count).
        adapter_errors: Vec<(String, u64)>,
    },
    AdapterHostRejected {
        adapter_id: String,
        reason: String,
    },
    AdapterToggled {
        adapter_id: String,
        enabled: bool,
    },
}

struct AdapterPool {
    connector: BoundConnector,
    enabled: AtomicBool,
    host_rejected: AtomicBool,
    status_note: Mutex<Option<String>>,
    adaptive: Mutex<AdaptiveController>,
    active_workers: AtomicUsize,
    bytes_downloaded: AtomicU64,
    error_count: AtomicU64,
    window_bytes: AtomicU64,
    window_errors: AtomicU64,
    consecutive_resets: AtomicUsize,
}

impl AdapterPool {
    fn new(connector: BoundConnector, cfg: AdaptiveConfig) -> Self {
        Self {
            connector,
            enabled: AtomicBool::new(true),
            host_rejected: AtomicBool::new(false),
            status_note: Mutex::new(None),
            adaptive: Mutex::new(AdaptiveController::new(cfg)),
            active_workers: AtomicUsize::new(0),
            bytes_downloaded: AtomicU64::new(0),
            error_count: AtomicU64::new(0),
            window_bytes: AtomicU64::new(0),
            window_errors: AtomicU64::new(0),
            consecutive_resets: AtomicUsize::new(0),
        }
    }

    fn is_available(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) && !self.host_rejected.load(Ordering::Relaxed)
    }
}

pub struct MultiChunkContext {
    pub source: Arc<dyn DownloadSource>,
    pub validators: Validators,
    pub total_size: u64,
    pub file: Arc<File>,
    pub sidecar: Arc<Mutex<SidecarState>>,
    pub sidecar_path: PathBuf,
    pub connectors: Vec<BoundConnector>,
    pub config: MultiChunkConfig,
    pub limits: LimitsController,
}

enum WorkerMsg {
    Done {
        adapter_id: String,
    },
    Fatal(EngineError),
    AllowanceExhausted {
        adapter_id: String,
    },
    AdapterAuthOrReset {
        adapter_id: String,
        reason: String,
        original_err: ProtocolError,
    },
    TransientError {
        adapter_id: String,
        is_server_cap: bool,
    },
}

/// Execute a multi-chunk download using a shared `ChunkScheduler`, per-adapter
/// `AdaptiveController` worker pools, atomic CAS completion, live adapter toggling,
/// per-IP host rejection detection, and tail racing.
pub async fn run_multi_chunk<F>(
    ctx: MultiChunkContext,
    mut cancel_rx: watch::Receiver<bool>,
    mut ctrl_rx: mpsc::UnboundedReceiver<PoolControlCmd>,
    mut on_notice: F,
) -> EngineResult<MultiChunkReport>
where
    F: FnMut(MultiChunkNotice) + Send,
{
    let chunk_size = ctx
        .config
        .chunk_size_override
        .unwrap_or_else(|| choose_chunk_size(ctx.total_size));

    let scheduler = {
        let mut sc = ctx.sidecar.lock().expect("sidecar mutex poisoned");
        if sc.chunk_size == 0 {
            sc.chunk_size = chunk_size;
        }
        ChunkScheduler::new(ctx.total_size, sc.chunk_size, &sc)
    };
    scheduler.race_only_stragglers(true);

    if scheduler.is_finished() {
        return Ok(MultiChunkReport {
            paused: false,
            scheduler_stats: scheduler.stats(),
            pools: Vec::new(),
        });
    }

    let mut pools: Vec<Arc<AdapterPool>> = ctx
        .connectors
        .into_iter()
        .map(|c| Arc::new(AdapterPool::new(c, ctx.config.adaptive.clone())))
        .collect();

    if pools.is_empty() {
        return Err(EngineError::InvalidState(
            "no healthy network adapters available for download".into(),
        ));
    }

    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<WorkerMsg>();
    let started_at = Instant::now();
    let mut last_eval = Instant::now();
    let mut last_flush = Instant::now();
    let mut consecutive_errors = 0u32;
    let mut sidecar_dirty = false;
    let mut fatal_err: Option<EngineError> = None;
    let mut paused = false;

    let mut tick = tokio::time::interval(Duration::from_millis(50));

    loop {
        if *cancel_rx.borrow() {
            paused = true;
            scheduler.cancel_all();
            break;
        }

        if scheduler.is_finished() {
            break;
        }

        // Spawn workers up to each available pool's adaptive target_streams. New
        // streams are handed out in turns, one network at a time, so the first
        // network can't take every piece before the others get any.
        let mut wanting: Vec<&Arc<AdapterPool>> = Vec::new();
        for pool in &pools {
            if !pool.is_available() {
                continue;
            }
            if ctx
                .limits
                .is_allowance_exhausted(&pool.connector.adapter_id)
            {
                pool.enabled.store(false, Ordering::SeqCst);
                *pool.status_note.lock().unwrap() = Some(ALLOWANCE_REACHED_NOTE.to_string());
                continue;
            }
            wanting.push(pool);
        }
        while !wanting.is_empty() {
            wanting.retain(|pool| {
                let target = pool
                    .adaptive
                    .lock()
                    .expect("adaptive mutex poisoned")
                    .target_streams();
                if pool.active_workers.load(Ordering::Relaxed) >= target {
                    return false;
                }
                let Some(lease) = scheduler
                    .acquire_lease(&pool.connector.adapter_id, ctx.config.enable_tail_racing)
                else {
                    return false;
                };

                pool.active_workers.fetch_add(1, Ordering::SeqCst);
                let pool_c = (*pool).clone();
                let sched_c = scheduler.clone();
                let src_c = ctx.source.clone();
                let vals_c = ctx.validators.clone();
                let file_c = ctx.file.clone();
                let sidecar_c = ctx.sidecar.clone();
                let limits_c = ctx.limits.clone();
                let tx_c = msg_tx.clone();
                let global_cancel = cancel_rx.clone();

                tokio::spawn(async move {
                    run_chunk_worker(
                        lease,
                        pool_c,
                        sched_c,
                        src_c,
                        vals_c,
                        file_c,
                        sidecar_c,
                        limits_c,
                        global_cancel,
                        tx_c,
                    )
                    .await;
                });
                true
            });
        }

        if pools.iter().all(|p| !p.is_available())
            && pools
                .iter()
                .all(|p| p.active_workers.load(Ordering::SeqCst) == 0)
        {
            paused = true;
            scheduler.cancel_all();
            break;
        }

        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    paused = true;
                    scheduler.cancel_all();
                    break;
                }
            }
            Some(cmd) = ctrl_rx.recv() => {
                match cmd {
                    PoolControlCmd::SetAdapterEnabled { adapter_id, enabled } => {
                        if let Some(pool) = pools.iter().find(|p| p.connector.adapter_id == adapter_id) {
                            pool.enabled.store(enabled, Ordering::SeqCst);
                            if !enabled {
                                scheduler.revoke_adapter(&adapter_id);
                            }
                            on_notice(MultiChunkNotice::AdapterToggled { adapter_id, enabled });
                        }
                    }
                    PoolControlCmd::AddConnector(connector) => {
                        if !pools.iter().any(|p| p.connector.adapter_id == connector.adapter_id) {
                            let adapter_id = connector.adapter_id.clone();
                            pools.push(Arc::new(AdapterPool::new(connector, ctx.config.adaptive.clone())));
                            on_notice(MultiChunkNotice::AdapterToggled { adapter_id, enabled: true });
                        }
                    }
                }
            }
            maybe_msg = msg_rx.recv() => {
                if let Some(msg) = maybe_msg {
                    match msg {
                        WorkerMsg::Done { adapter_id } => {
                            consecutive_errors = 0;
                            sidecar_dirty = true;
                            if let Some(pool) = pools.iter().find(|p| p.connector.adapter_id == adapter_id) {
                                pool.consecutive_resets.store(0, Ordering::Relaxed);
                            }
                        }
                        WorkerMsg::Fatal(err) => {
                            fatal_err = Some(err);
                            scheduler.cancel_all();
                            break;
                        }
                        WorkerMsg::AllowanceExhausted { adapter_id } => {
                            if let Some(pool) = pools.iter().find(|p| p.connector.adapter_id == adapter_id) {
                                if pool.enabled.swap(false, Ordering::SeqCst) {
                                    *pool.status_note.lock().unwrap() = Some(ALLOWANCE_REACHED_NOTE.to_string());
                                    scheduler.revoke_adapter(&adapter_id);
                                    on_notice(MultiChunkNotice::AdapterToggled {
                                        adapter_id,
                                        enabled: false,
                                    });
                                }
                            }
                            if pools.iter().all(|p| !p.is_available()) {
                                paused = true;
                                scheduler.cancel_all();
                                break;
                            }
                        }
                        WorkerMsg::AdapterAuthOrReset { adapter_id, reason, original_err } => {
                            let other_available = pools
                                .iter()
                                .any(|p| p.connector.adapter_id != adapter_id && p.is_available());

                            if other_available {
                                // Multi-network per-IP rejection: isolate this adapter and keep going!
                                if let Some(pool) = pools.iter().find(|p| p.connector.adapter_id == adapter_id) {
                                    if !pool.host_rejected.swap(true, Ordering::SeqCst) {
                                        *pool.status_note.lock().unwrap() = Some(HOST_REJECTED_NOTE.to_string());
                                        scheduler.revoke_adapter(&adapter_id);
                                        on_notice(MultiChunkNotice::AdapterHostRejected {
                                            adapter_id,
                                            reason,
                                        });
                                    }
                                }
                            } else {
                                // No other adapter available -> treat as fatal (e.g. LinkExpired)
                                fatal_err = Some(EngineError::Protocol(original_err));
                                scheduler.cancel_all();
                                break;
                            }
                        }
                        WorkerMsg::TransientError { adapter_id, is_server_cap } => {
                            if is_server_cap {
                                if let Some(pool) = pools.iter().find(|p| p.connector.adapter_id == adapter_id) {
                                    let active = pool.active_workers.load(Ordering::Relaxed) + 1;
                                    pool.adaptive.lock().unwrap().on_server_cap_signal(active);
                                }
                                tokio::time::sleep(Duration::from_millis(80)).await;
                            } else {
                                consecutive_errors += 1;
                                if consecutive_errors >= ctx.config.max_consecutive_errors {
                                    fatal_err = Some(EngineError::InvalidState(format!(
                                        "aborted after {consecutive_errors} consecutive chunk failures"
                                    )));
                                    scheduler.cancel_all();
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
            _ = tick.tick() => {
                if last_eval.elapsed() >= Duration::from_millis(500) {
                    let dt = last_eval.elapsed();
                    for pool in &pools {
                        if !pool.is_available() {
                            continue;
                        }
                        let wb = pool.window_bytes.swap(0, Ordering::Relaxed);
                        let we = pool.window_errors.swap(0, Ordering::Relaxed);
                        pool.adaptive.lock().unwrap().evaluate(wb, dt, we);
                    }
                    last_eval = Instant::now();
                }

                let completed_bytes = {
                    let sc = ctx.sidecar.lock().unwrap();
                    if sidecar_dirty && last_flush.elapsed() >= Duration::from_millis(400) {
                        let _ = sc.save_atomic(&ctx.sidecar_path);
                        sidecar_dirty = false;
                        last_flush = Instant::now();
                    }
                    sc.completed_bytes()
                };

                let total_session_bytes: u64 = pools
                    .iter()
                    .map(|p| p.bytes_downloaded.load(Ordering::Relaxed))
                    .sum();
                let in_flight_by_adapter = scheduler.in_flight_bytes_by_adapter();
                let in_flight: u64 = in_flight_by_adapter.values().sum();
                let live_bytes = (completed_bytes + in_flight).min(ctx.total_size);
                let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
                let speed_bps = ((total_session_bytes + in_flight) as f64 / elapsed) as u64;
                // Same method as the total, so the network cards add up to the row's speed.
                let adapter_speeds = pools
                    .iter()
                    .map(|p| {
                        let id = &p.connector.adapter_id;
                        let bytes = p.bytes_downloaded.load(Ordering::Relaxed)
                            + in_flight_by_adapter.get(id).copied().unwrap_or(0);
                        (id.clone(), (bytes as f64 / elapsed) as u64)
                    })
                    .collect();
                let adapter_errors = pools
                    .iter()
                    .map(|p| {
                        (
                            p.connector.adapter_id.clone(),
                            p.error_count.load(Ordering::Relaxed),
                        )
                    })
                    .collect();

                on_notice(MultiChunkNotice::Progress {
                    downloaded_bytes: live_bytes,
                    speed_bps,
                    adapter_speeds,
                    adapter_errors,
                });
            }
        }
    }

    // Drain any still-active workers briefly after cancellation/completion
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    while pools
        .iter()
        .any(|p| p.active_workers.load(Ordering::SeqCst) > 0)
        && Instant::now() < drain_deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let _ = ctx.file.sync_data();
    {
        let sc = ctx.sidecar.lock().unwrap();
        let _ = sc.save_atomic(&ctx.sidecar_path);
    }

    if let Some(err) = fatal_err {
        return Err(err);
    }

    let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
    let summaries = pools
        .iter()
        .map(|p| {
            let bytes = p.bytes_downloaded.load(Ordering::Relaxed);
            PoolSummary {
                adapter_id: p.connector.adapter_id.clone(),
                bytes_downloaded: bytes,
                avg_speed_bps: (bytes as f64 / elapsed) as u64,
                error_count: p.error_count.load(Ordering::Relaxed),
                server_cap: p.adaptive.lock().unwrap().server_cap(),
                status_note: p.status_note.lock().unwrap().clone(),
            }
        })
        .collect();

    Ok(MultiChunkReport {
        paused,
        scheduler_stats: scheduler.stats(),
        pools: summaries,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_chunk_worker(
    mut lease: ChunkLease,
    pool: Arc<AdapterPool>,
    scheduler: ChunkScheduler,
    source: Arc<dyn DownloadSource>,
    validators: Validators,
    file: Arc<File>,
    sidecar: Arc<Mutex<SidecarState>>,
    limits: LimitsController,
    mut global_cancel: watch::Receiver<bool>,
    msg_tx: mpsc::UnboundedSender<WorkerMsg>,
) {
    let expected_len = match lease.range.end_inclusive {
        Some(end) => end - lease.range.start + 1,
        None => 0,
    };

    let t0 = Instant::now();
    let open_res = tokio::select! {
        _ = lease.cancel_rx.changed() => {
            scheduler.release_lease(lease.chunk_id, lease.generation);
            pool.active_workers.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        _ = global_cancel.changed() => {
            scheduler.release_lease(lease.chunk_id, lease.generation);
            pool.active_workers.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        res = source.open_stream(Some(lease.range), &validators, &pool.connector) => res,
    };

    let mut opened = match open_res {
        Ok(o) => {
            pool.adaptive.lock().unwrap().record_latency(t0.elapsed());
            o
        }
        Err(err) => {
            scheduler.release_lease(lease.chunk_id, lease.generation);
            pool.active_workers.fetch_sub(1, Ordering::SeqCst);
            classify_and_send_error(&pool, err, &msg_tx);
            return;
        }
    };

    if opened.is_full_restart {
        scheduler.release_lease(lease.chunk_id, lease.generation);
        pool.active_workers.fetch_sub(1, Ordering::SeqCst);
        let _ = msg_tx.send(WorkerMsg::Fatal(EngineError::Protocol(
            ProtocolError::ContentRangeMismatch(
                "server returned 200 OK instead of 206 Partial Content during ranged chunk fetch"
                    .into(),
            ),
        )));
        return;
    }

    let mut buf = Vec::with_capacity(expected_len as usize);

    loop {
        tokio::select! {
            _ = lease.cancel_rx.changed() => {
                if *lease.cancel_rx.borrow() {
                    scheduler.release_lease(lease.chunk_id, lease.generation);
                    pool.active_workers.fetch_sub(1, Ordering::SeqCst);
                    return;
                }
            }
            _ = global_cancel.changed() => {
                if *global_cancel.borrow() {
                    scheduler.release_lease(lease.chunk_id, lease.generation);
                    pool.active_workers.fetch_sub(1, Ordering::SeqCst);
                    return;
                }
            }
            next_item = opened.body.next() => {
                match next_item {
                    Some(Ok(bytes)) => {
                        let n = bytes.len() as u64;
                        let exhausted = limits.consume(&pool.connector.adapter_id, n).await;
                        buf.extend_from_slice(&bytes);
                        lease.bytes_received.fetch_add(n, Ordering::Relaxed);
                        pool.window_bytes.fetch_add(n, Ordering::Relaxed);
                        if exhausted {
                            let _ = msg_tx.send(WorkerMsg::AllowanceExhausted {
                                adapter_id: pool.connector.adapter_id.clone(),
                            });
                        }
                        if buf.len() as u64 > expected_len {
                            scheduler.release_lease(lease.chunk_id, lease.generation);
                            pool.active_workers.fetch_sub(1, Ordering::SeqCst);
                            let _ = msg_tx.send(WorkerMsg::Fatal(EngineError::Protocol(
                                ProtocolError::ContentRangeMismatch(format!(
                                    "chunk {} exceeded expected length {}",
                                    lease.chunk_id, expected_len
                                )),
                            )));
                            return;
                        }
                    }
                    Some(Err(err)) => {
                        scheduler.release_lease(lease.chunk_id, lease.generation);
                        pool.active_workers.fetch_sub(1, Ordering::SeqCst);
                        classify_and_send_error(&pool, err, &msg_tx);
                        return;
                    }
                    None => break,
                }
            }
        }
    }

    if buf.len() as u64 != expected_len {
        scheduler.release_lease(lease.chunk_id, lease.generation);
        pool.error_count.fetch_add(1, Ordering::Relaxed);
        pool.window_errors.fetch_add(1, Ordering::Relaxed);
        pool.active_workers.fetch_sub(1, Ordering::SeqCst);
        let _ = msg_tx.send(WorkerMsg::TransientError {
            adapter_id: pool.connector.adapter_id.clone(),
            is_server_cap: false,
        });
        return;
    }

    // Atomic CAS completion: only the first valid generation writes to disk & records sidecar.
    if scheduler.try_complete(lease.chunk_id, lease.generation, &lease.adapter_id) {
        if let Err(io_err) = write_all_at(&file, lease.range.start, &buf) {
            pool.active_workers.fetch_sub(1, Ordering::SeqCst);
            let _ = msg_tx.send(WorkerMsg::Fatal(EngineError::Io(io_err)));
            return;
        }
        let end = lease.range.start + expected_len - 1;
        {
            let mut sc = sidecar.lock().unwrap();
            sc.record_span(lease.range.start, end, &lease.adapter_id);
        }
        pool.bytes_downloaded
            .fetch_add(expected_len, Ordering::Relaxed);
        let _ = msg_tx.send(WorkerMsg::Done {
            adapter_id: pool.connector.adapter_id.clone(),
        });
    }

    pool.active_workers.fetch_sub(1, Ordering::SeqCst);
}

fn classify_and_send_error(
    pool: &AdapterPool,
    err: ProtocolError,
    msg_tx: &mpsc::UnboundedSender<WorkerMsg>,
) {
    match &err {
        ProtocolError::ContentRangeMismatch(_) => {
            let _ = msg_tx.send(WorkerMsg::Fatal(EngineError::Protocol(err)));
        }
        ProtocolError::LinkExpired { status, message } => {
            pool.error_count.fetch_add(1, Ordering::Relaxed);
            let reason = format!(
                "Host rejected requests from network '{}' with HTTP {} ({}).",
                pool.connector.adapter_id, status, message
            );
            let _ = msg_tx.send(WorkerMsg::AdapterAuthOrReset {
                adapter_id: pool.connector.adapter_id.clone(),
                reason,
                original_err: err,
            });
        }
        ProtocolError::HttpStatus { status, .. } if *status == 429 || *status == 503 => {
            pool.error_count.fetch_add(1, Ordering::Relaxed);
            pool.window_errors.fetch_add(1, Ordering::Relaxed);
            let _ = msg_tx.send(WorkerMsg::TransientError {
                adapter_id: pool.connector.adapter_id.clone(),
                is_server_cap: true,
            });
        }
        ProtocolError::StreamIo(_) | ProtocolError::Network(_) => {
            pool.error_count.fetch_add(1, Ordering::Relaxed);
            pool.window_errors.fetch_add(1, Ordering::Relaxed);
            let resets = pool.consecutive_resets.fetch_add(1, Ordering::SeqCst) + 1;
            if resets >= 3 {
                let reason = format!(
                    "Host repeatedly reset connections from network '{}' ({resets} consecutive failures).",
                    pool.connector.adapter_id
                );
                let _ = msg_tx.send(WorkerMsg::AdapterAuthOrReset {
                    adapter_id: pool.connector.adapter_id.clone(),
                    reason,
                    original_err: err,
                });
            } else {
                let _ = msg_tx.send(WorkerMsg::TransientError {
                    adapter_id: pool.connector.adapter_id.clone(),
                    is_server_cap: false,
                });
            }
        }
        _ => {
            pool.error_count.fetch_add(1, Ordering::Relaxed);
            pool.window_errors.fetch_add(1, Ordering::Relaxed);
            let _ = msg_tx.send(WorkerMsg::TransientError {
                adapter_id: pool.connector.adapter_id.clone(),
                is_server_cap: false,
            });
        }
    }
}
