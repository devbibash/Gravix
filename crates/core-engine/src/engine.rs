use crate::adaptive::{AdaptiveConfig, MAX_STREAMS_PER_NETWORK};
use crate::error::{EngineError, EngineResult};
use crate::events::{EngineEvent, LogLevel};
use crate::file_io::{compute_sha256_hex, open_target_file, write_all_at};
use crate::limits::LimitsController;
use crate::multi_chunk::{
    run_multi_chunk, MultiChunkConfig, MultiChunkContext, MultiChunkNotice, MultiChunkReport,
    PoolControlCmd,
};
use crate::queue::{QueueEvaluator, ShutdownHook};
use crate::scheduler::choose_chunk_size;
use crate::torrent::{is_torrent_link, torrent_display_name, TorrentClient};
use chrono::{DateTime, Local, Utc};
use futures_util::StreamExt;
use gravix_net_bind::{AdapterInfo, BoundConnector, DEFAULT_ADAPTER_ID};
use gravix_protocols::{
    filename_from_url, sanitize_filename, ByteRange, Cookie, DownloadSource, HttpClientConfig,
    HttpSource, ProbeMetadata, ProtocolError, Validators,
};
use gravix_storage::{
    decrypt_file_hybrid, encrypt_file_hybrid, AllowancePeriod, DataAllowanceRecord, Database,
    DownloadId, DownloadRecord, DownloadStatus, HybridKeyPair, NetworkContributionRecord,
    QueueRuleRecord, SidecarState,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use url::Url;

const SIDECAR_FLUSH_BYTES: u64 = 256 * 1024;
const SIDECAR_FLUSH_INTERVAL: Duration = Duration::from_millis(500);
const WAKE_TICK: Duration = Duration::from_secs(5);
type Headers = Vec<(String, String)>;

/// A 5 s timer that wakes 30 s or more late on the wall clock means the computer
/// was suspended (timers don't run during sleep).
fn slept_between(last: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    now.duration_since(last)
        .is_ok_and(|gap| gap >= WAKE_TICK + Duration::from_secs(25))
}

#[derive(Debug, Clone)]
pub struct SecurityPolicy {
    /// Enable Post-Quantum Hybrid TLS 1.3 (`X25519 + ML-KEM-768`).
    pub enable_pq_hybrid_tls: bool,
    /// Block plain `http://` downloads.
    pub https_only: bool,
    /// Block `https://` -> `http://` redirect downgrade attacks.
    pub block_https_downgrade: bool,
    /// Encrypt completed downloads at rest with local `X25519 + ML-KEM-768 + ChaCha20-Poly1305` key.
    pub encrypt_completed_files: bool,
}

impl Default for SecurityPolicy {
    fn default() -> Self {
        Self {
            enable_pq_hybrid_tls: true,
            https_only: false,
            block_https_downgrade: true,
            encrypt_completed_files: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AddDownloadRequest {
    pub url: String,
    pub save_dir: PathBuf,
    pub filename: Option<String>,
    pub expected_sha256: Option<String>,
    pub auto_start: bool,
    /// `None` = Auto (adaptive multi-chunk when supported); `Some(1)` = single-stream.
    pub streams: Option<usize>,
    /// Networks (adapter ids) this download may use. `None` = every enabled network.
    pub adapters: Option<Vec<String>>,
}

struct ActiveTask {
    cancel_tx: watch::Sender<bool>,
    ctrl_tx: mpsc::UnboundedSender<PoolControlCmd>,
    handle: JoinHandle<()>,
}

#[derive(Clone)]
pub struct DownloadEngine {
    db: Database,
    events_tx: broadcast::Sender<EngineEvent>,
    active: Arc<Mutex<HashMap<DownloadId, ActiveTask>>>,
    stream_overrides: Arc<Mutex<HashMap<DownloadId, Option<usize>>>>,
    /// Per-download network choice from `AddDownloadRequest::adapters`.
    adapter_selections: Arc<Mutex<HashMap<DownloadId, Vec<String>>>>,
    /// Headers sent with every request of a download (browser cookies, referrer).
    // shortcut: kept in memory only, so a logged-in download resumed after an app restart needs the link sent again; persist sealed with the vault key if users hit it.
    request_headers: Arc<Mutex<HashMap<DownloadId, Headers>>>,
    /// Browser cookies of a download, with their scope, so login redirects keep working.
    request_cookies: Arc<Mutex<HashMap<DownloadId, Vec<Cookie>>>>,
    reports: Arc<Mutex<HashMap<DownloadId, MultiChunkReport>>>,
    default_config: Arc<Mutex<MultiChunkConfig>>,
    connectors: Arc<Mutex<Vec<BoundConnector>>>,
    limits: LimitsController,
    queue_had_work: Arc<Mutex<bool>>,
    security_policy: Arc<Mutex<SecurityPolicy>>,
    vault_key: Arc<HybridKeyPair>,
    pq_tls_negotiated: Arc<Mutex<HashMap<DownloadId, bool>>>,
    torrents: TorrentClient,
}

impl DownloadEngine {
    pub fn new(db: Database) -> Self {
        Self::with_config(db, MultiChunkConfig::default())
    }

    pub fn with_config(db: Database, config: MultiChunkConfig) -> Self {
        let vault_key =
            HybridKeyPair::generate().expect("OS CSPRNG must generate PQ-hybrid keypair");
        Self::with_config_and_vault(db, config, vault_key)
    }

    pub fn with_config_and_vault(
        db: Database,
        config: MultiChunkConfig,
        vault_key: HybridKeyPair,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(512);
        let limits = LimitsController::new();
        if let Ok(saved) = db.list_allowances() {
            limits.load_allowances(saved);
        }
        Self {
            db,
            events_tx,
            active: Arc::new(Mutex::new(HashMap::new())),
            stream_overrides: Arc::new(Mutex::new(HashMap::new())),
            adapter_selections: Arc::new(Mutex::new(HashMap::new())),
            request_headers: Arc::new(Mutex::new(HashMap::new())),
            request_cookies: Arc::new(Mutex::new(HashMap::new())),
            reports: Arc::new(Mutex::new(HashMap::new())),
            default_config: Arc::new(Mutex::new(config)),
            connectors: Arc::new(Mutex::new(vec![BoundConnector::default_system()])),
            limits,
            queue_had_work: Arc::new(Mutex::new(false)),
            security_policy: Arc::new(Mutex::new(SecurityPolicy::default())),
            vault_key: Arc::new(vault_key),
            pq_tls_negotiated: Arc::new(Mutex::new(HashMap::new())),
            torrents: TorrentClient::default(),
        }
    }

    pub fn security_policy(&self) -> SecurityPolicy {
        self.security_policy
            .lock()
            .expect("security mutex poisoned")
            .clone()
    }

    pub fn set_security_policy(&self, policy: SecurityPolicy) {
        *self
            .security_policy
            .lock()
            .expect("security mutex poisoned") = policy;
    }

    pub fn vault_fingerprint(&self) -> String {
        self.vault_key.public.fingerprint()
    }

    pub fn is_pq_tls_negotiated(&self, id: DownloadId) -> bool {
        self.pq_tls_negotiated
            .lock()
            .expect("pq_tls mutex poisoned")
            .get(&id)
            .copied()
            .unwrap_or(false)
    }

    pub fn decrypt_download_file(
        &self,
        encrypted_path: &std::path::Path,
        output_path: &std::path::Path,
    ) -> EngineResult<()> {
        Ok(decrypt_file_hybrid(
            &self.vault_key,
            encrypted_path,
            output_path,
        )?)
    }

    pub fn set_global_cap_bps(&self, cap_bps: Option<u64>) {
        self.limits.set_global_cap_bps(cap_bps);
    }

    pub fn set_slow_mode(&self, enabled: bool, slow_cap_bps: Option<u64>) {
        self.limits.set_slow_mode(enabled, slow_cap_bps);
    }

    pub fn is_slow_mode(&self) -> bool {
        self.limits.is_slow_mode()
    }

    pub fn set_network_cap_bps(&self, adapter_id: impl Into<String>, cap_bps: Option<u64>) {
        self.limits.set_network_cap_bps(adapter_id, cap_bps);
    }

    pub fn set_allowance(&self, record: DataAllowanceRecord) -> EngineResult<()> {
        self.db.upsert_allowance(&record)?;
        self.limits.set_allowance(record);
        Ok(())
    }

    /// Set a network's allowance limit (0 = unlimited), keeping the usage already
    /// counted in the current period, and persist it.
    pub fn set_allowance_limit(
        &self,
        adapter_id: &str,
        period: AllowancePeriod,
        limit_bytes: u64,
    ) -> EngineResult<()> {
        let rec = self
            .limits
            .set_allowance_limit(adapter_id, period, limit_bytes, Utc::now());
        self.db.upsert_allowance(&rec)?;
        Ok(())
    }

    /// The configured global speed cap, ignoring slow mode (`None` = unlimited).
    pub fn global_cap_bps(&self) -> Option<u64> {
        self.limits.global_cap_bps()
    }

    /// The speed cap slow mode applies when switched on.
    pub fn slow_mode_cap_bps(&self) -> u64 {
        self.limits.slow_mode_cap_bps()
    }

    pub fn list_allowances(&self) -> Vec<DataAllowanceRecord> {
        self.limits.snapshot_allowances()
    }

    pub fn remaining_allowance_today(&self) -> Option<u64> {
        self.limits.total_remaining_today()
    }

    pub fn save_queue_rule(&self, rule: &QueueRuleRecord) -> EngineResult<()> {
        Ok(self.db.upsert_queue_rule(rule)?)
    }

    pub fn list_queue_rules(&self) -> EngineResult<Vec<QueueRuleRecord>> {
        Ok(self.db.list_queue_rules()?)
    }

    /// Evaluate queue rules at `now`: starts queued downloads up to `max_concurrent`
    /// when inside the scheduled day/time window, and triggers `shutdown_hook` if
    /// `shutdown_when_done` is enabled and all queued/active work has finished.
    /// Returns the number of newly started downloads.
    pub fn tick_queues(
        &self,
        now: DateTime<Local>,
        shutdown_hook: Option<&dyn ShutdownHook>,
    ) -> EngineResult<usize> {
        let rules = self.db.list_queue_rules()?;
        let Some(rule) = rules.into_iter().next() else {
            return Ok(0);
        };

        let all = self.db.list_downloads()?;
        let running = all
            .iter()
            .filter(|d| {
                matches!(
                    d.status,
                    DownloadStatus::Downloading
                        | DownloadStatus::Probing
                        | DownloadStatus::Verifying
                )
            })
            .count();
        let queued: Vec<DownloadRecord> = all
            .into_iter()
            .filter(|d| d.status == DownloadStatus::Queued)
            .collect();

        if running > 0 || !queued.is_empty() {
            *self.queue_had_work.lock().unwrap() = true;
        }

        let slots = QueueEvaluator::slots_available(&rule, running, now);
        let mut started = 0usize;
        for d in queued.iter().take(slots) {
            if self.start_or_resume(d.id).is_ok() {
                started += 1;
            }
        }

        let remaining = running + queued.len();
        let had_work = *self.queue_had_work.lock().unwrap();
        if QueueEvaluator::should_trigger_shutdown(&rule, had_work, remaining) {
            *self.queue_had_work.lock().unwrap() = false;
            if let Some(hook) = shutdown_hook {
                let _ = hook.trigger_shutdown();
            }
        }

        Ok(started)
    }

    fn persist_allowances(&self) {
        for rec in self.limits.snapshot_allowances() {
            let _ = self.db.upsert_allowance(&rec);
        }
    }

    pub fn set_connectors(&self, connectors: Vec<BoundConnector>) {
        let detected = !connectors.is_empty();
        let list = if connectors.is_empty() {
            vec![BoundConnector::default_system()]
        } else {
            connectors
        };
        // Running downloads pick up networks that came online after they started.
        if detected {
            let selections = self
                .adapter_selections
                .lock()
                .expect("selections mutex poisoned");
            let active = self.active.lock().expect("active mutex poisoned");
            for (id, task) in active.iter() {
                for c in &list {
                    if selections.get(id).is_none_or(|s| s.contains(&c.adapter_id)) {
                        let _ = task.ctrl_tx.send(PoolControlCmd::AddConnector(c.clone()));
                    }
                }
            }
        }
        *self.connectors.lock().expect("connectors mutex poisoned") = list;
    }

    /// The user switched every network off: new downloads must not start, and
    /// must not silently fall back to the OS default route either.
    pub fn disable_all_networks(&self) {
        self.connectors
            .lock()
            .expect("connectors mutex poisoned")
            .clear();
    }

    /// Networks a download may use right now: the enabled networks, narrowed to
    /// the download's own choice when it has one.
    fn connectors_for(&self, id: DownloadId) -> EngineResult<Vec<BoundConnector>> {
        let enabled = self
            .connectors
            .lock()
            .expect("connectors mutex poisoned")
            .clone();
        if enabled.is_empty() {
            return Err(EngineError::NoNetworkAvailable(
                "All networks are switched off. Turn a network on, then resume.".into(),
            ));
        }
        let selection = self
            .adapter_selections
            .lock()
            .expect("selections mutex poisoned")
            .get(&id)
            .cloned();
        let Some(selection) = selection else {
            return Ok(enabled);
        };
        let chosen: Vec<BoundConnector> = enabled
            .into_iter()
            .filter(|c| selection.contains(&c.adapter_id))
            .collect();
        if chosen.is_empty() {
            return Err(EngineError::NoNetworkAvailable(
                "None of the networks chosen for this download is available right now.".into(),
            ));
        }
        Ok(chosen)
    }

    /// Configure the engine from probed OS adapters, automatically excluding
    /// any adapter whose egress health is not schedulable.
    pub fn set_healthy_adapters(&self, adapters: &[AdapterInfo]) {
        let healthy: Vec<BoundConnector> = adapters
            .iter()
            .filter(|a| a.health.is_schedulable())
            .map(BoundConnector::for_adapter)
            .collect();
        self.set_connectors(healthy);
    }

    /// Enable or disable a network adapter mid-download without restarting.
    pub fn set_adapter_enabled(
        &self,
        id: DownloadId,
        adapter_id: impl Into<String>,
        enabled: bool,
    ) {
        let active = self.active.lock().expect("active mutex poisoned");
        if let Some(task) = active.get(&id) {
            let _ = task.ctrl_tx.send(PoolControlCmd::SetAdapterEnabled {
                adapter_id: adapter_id.into(),
                enabled,
            });
        }
    }

    /// Enable or disable a network adapter across all currently active downloads.
    pub fn set_adapter_enabled_all(&self, adapter_id: &str, enabled: bool) {
        let active = self.active.lock().expect("active mutex poisoned");
        for task in active.values() {
            let _ = task.ctrl_tx.send(PoolControlCmd::SetAdapterEnabled {
                adapter_id: adapter_id.to_string(),
                enabled,
            });
        }
    }

    pub fn set_default_config(&self, config: MultiChunkConfig) {
        *self.default_config.lock().expect("config mutex poisoned") = config;
    }

    /// Most connections Gravix may open on each network for one download.
    pub fn max_streams_per_network(&self) -> usize {
        self.default_config
            .lock()
            .expect("config mutex poisoned")
            .adaptive
            .max_streams
    }

    /// Set the most connections per network (1 to 32). Downloads start with up to
    /// 8 and add more only while that makes them faster. Applies to downloads
    /// started or resumed afterwards.
    pub fn set_max_streams_per_network(&self, max: usize) {
        let max = max.clamp(1, MAX_STREAMS_PER_NETWORK);
        let mut cfg = self.default_config.lock().expect("config mutex poisoned");
        cfg.adaptive.max_streams = max;
        cfg.adaptive.initial_streams = AdaptiveConfig::default().initial_streams.min(max);
        cfg.adaptive.min_streams = cfg.adaptive.min_streams.min(max);
    }

    pub fn last_report(&self, id: DownloadId) -> Option<MultiChunkReport> {
        self.reports
            .lock()
            .expect("reports mutex poisoned")
            .get(&id)
            .cloned()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events_tx.subscribe()
    }

    pub fn list_downloads(&self) -> EngineResult<Vec<DownloadRecord>> {
        Ok(self.db.list_downloads()?)
    }

    pub fn get_download(&self, id: DownloadId) -> EngineResult<DownloadRecord> {
        self.db
            .get_download(id)?
            .ok_or_else(|| EngineError::NotFound(id.to_string()))
    }

    pub fn network_contributions(
        &self,
        id: DownloadId,
    ) -> EngineResult<Vec<NetworkContributionRecord>> {
        Ok(self.db.list_network_contributions(id)?)
    }

    pub async fn add_download(&self, req: AddDownloadRequest) -> EngineResult<DownloadRecord> {
        self.add_download_with_headers(req, Vec::new(), Vec::new())
            .await
    }

    /// Add a download whose requests carry `headers` (referrer, user agent) and the
    /// browser's `cookies` for a logged-in link. Each cookie only goes to the hosts it
    /// belongs to, also across redirects.
    pub async fn add_download_with_headers(
        &self,
        req: AddDownloadRequest,
        headers: Vec<(String, String)>,
        cookies: Vec<Cookie>,
    ) -> EngineResult<DownloadRecord> {
        let initial_name = match req.filename.as_deref() {
            Some(name) => sanitize_filename(name),
            // Local .torrent paths aren't URLs, so torrents skip URL parsing here.
            None if is_torrent_link(&req.url) => sanitize_filename(&torrent_display_name(&req.url)),
            None => filename_from_url(
                &Url::parse(&req.url).map_err(|e| ProtocolError::InvalidUrl(e.to_string()))?,
            ),
        };

        let now = Utc::now();
        let rec = DownloadRecord {
            id: DownloadId::new(),
            url: req.url,
            final_url: None,
            save_dir: req.save_dir,
            filename: initial_name.clone(),
            total_size: None,
            downloaded_bytes: 0,
            status: DownloadStatus::Queued,
            etag: None,
            last_modified: None,
            accepts_ranges: false,
            expected_sha256: req.expected_sha256.map(|s| s.trim().to_ascii_lowercase()),
            error_message: None,
            created_at: now,
            updated_at: now,
        };

        self.db.insert_download(&rec)?;
        self.stream_overrides
            .lock()
            .expect("overrides mutex poisoned")
            .insert(rec.id, req.streams);
        if let Some(adapters) = req.adapters {
            self.adapter_selections
                .lock()
                .expect("selections mutex poisoned")
                .insert(rec.id, adapters);
        }
        if !headers.is_empty() {
            self.request_headers
                .lock()
                .expect("headers mutex poisoned")
                .insert(rec.id, headers);
        }
        if !cookies.is_empty() {
            self.request_cookies
                .lock()
                .expect("cookies mutex poisoned")
                .insert(rec.id, cookies);
        }

        self.emit(EngineEvent::Added {
            id: rec.id,
            filename: initial_name,
        });

        if req.auto_start {
            self.start_or_resume(rec.id)?;
        }

        Ok(rec)
    }

    pub fn start_or_resume(&self, id: DownloadId) -> EngineResult<()> {
        let rec = self.get_download(id)?;
        if rec.status == DownloadStatus::Completed {
            return Ok(());
        }

        let mut active = self.active.lock().expect("active mutex poisoned");
        if let Some(existing) = active.get(&id) {
            if !existing.handle.is_finished() {
                return Ok(());
            }
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let engine = self.clone();
        let handle = tokio::spawn(async move {
            engine.run_download(id, cancel_rx, ctrl_rx).await;
            let mut map = engine.active.lock().expect("active mutex poisoned");
            map.remove(&id);
        });

        active.insert(
            id,
            ActiveTask {
                cancel_tx,
                ctrl_tx,
                handle,
            },
        );
        Ok(())
    }

    /// Watch for the computer waking from sleep and reconnect the downloads that were
    /// running: their sockets are dead after wake and would otherwise hang or fail.
    pub fn spawn_wake_watcher(&self) -> JoinHandle<()> {
        let engine = self.clone();
        tokio::spawn(async move {
            let mut last = std::time::SystemTime::now();
            let mut running: Vec<DownloadId> = Vec::new();
            loop {
                tokio::time::sleep(WAKE_TICK).await;
                let now = std::time::SystemTime::now();
                if slept_between(last, now) && !running.is_empty() {
                    engine.reconnect(std::mem::take(&mut running)).await;
                }
                last = now;
                running = engine
                    .active
                    .lock()
                    .expect("active mutex poisoned")
                    .keys()
                    .copied()
                    .collect();
            }
        })
    }

    async fn reconnect(&self, ids: Vec<DownloadId>) {
        for id in ids {
            let Ok(rec) = self.get_download(id) else {
                continue;
            };
            match rec.status {
                DownloadStatus::Downloading => {
                    let _ = self.pause(id).await;
                    let _ = self.start_or_resume(id);
                }
                DownloadStatus::Failed => {
                    let _ = self.start_or_resume(id);
                }
                _ => continue,
            }
            self.log(
                id,
                LogLevel::Info,
                "Reconnected after the computer woke from sleep.",
            );
        }
    }

    pub async fn pause(&self, id: DownloadId) -> EngineResult<()> {
        let task = {
            let mut active = self.active.lock().expect("active mutex poisoned");
            active.remove(&id)
        };

        if let Some(t) = task {
            let _ = t.cancel_tx.send(true);
            let _ = t.handle.await;
        }

        if let Some(mut rec) = self.db.get_download(id)? {
            if !matches!(
                rec.status,
                DownloadStatus::Completed | DownloadStatus::Paused
            ) {
                rec.status = DownloadStatus::Paused;
                rec.updated_at = Utc::now();
                self.db.update_download(&rec)?;
                self.emit(EngineEvent::StateChanged {
                    id,
                    status: DownloadStatus::Paused,
                    error: None,
                });
            }
        }

        Ok(())
    }

    pub async fn remove(&self, id: DownloadId, delete_files: bool) -> EngineResult<()> {
        let task = {
            let mut active = self.active.lock().expect("active mutex poisoned");
            active.remove(&id)
        };
        if let Some(t) = task {
            let _ = t.cancel_tx.send(true);
            let _ = t.handle.await;
        }

        if let Some(rec) = self.db.get_download(id)? {
            if delete_files {
                let _ = std::fs::remove_file(rec.target_path());
                let _ = std::fs::remove_file(rec.sidecar_path());
            }
            self.db.delete_download(id)?;
            self.stream_overrides.lock().unwrap().remove(&id);
            self.adapter_selections.lock().unwrap().remove(&id);
            self.request_headers.lock().unwrap().remove(&id);
            self.request_cookies.lock().unwrap().remove(&id);
            self.reports.lock().unwrap().remove(&id);
            self.emit(EngineEvent::Removed { id });
            Ok(())
        } else {
            Err(EngineError::NotFound(id.to_string()))
        }
    }

    /// Replace an expired or moved download's URL while keeping its existing progress.
    pub fn replace_url(&self, id: DownloadId, new_url: String) -> EngineResult<DownloadRecord> {
        let _ = Url::parse(&new_url).map_err(|e| ProtocolError::InvalidUrl(e.to_string()))?;
        let mut rec = self.get_download(id)?;
        rec.url = new_url;
        rec.final_url = None;
        rec.error_message = None;
        if matches!(rec.status, DownloadStatus::Expired | DownloadStatus::Failed) {
            rec.status = DownloadStatus::Paused;
        }
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;
        self.log(
            id,
            LogLevel::Info,
            "Updated download URL; existing progress preserved.",
        );
        Ok(rec)
    }

    /// Wait until a running download finishes (Completed, Paused, Expired, or Failed).
    pub async fn wait_for_finish(&self, id: DownloadId) -> EngineResult<DownloadRecord> {
        loop {
            let rec = self.get_download(id)?;
            let is_running = {
                let active = self.active.lock().expect("active mutex poisoned");
                active.get(&id).is_some_and(|t| !t.handle.is_finished())
            };
            if !is_running
                && matches!(
                    rec.status,
                    DownloadStatus::Completed
                        | DownloadStatus::Paused
                        | DownloadStatus::Failed
                        | DownloadStatus::Expired
                )
            {
                return Ok(rec);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn run_download(
        &self,
        id: DownloadId,
        mut cancel_rx: watch::Receiver<bool>,
        ctrl_rx: mpsc::UnboundedReceiver<PoolControlCmd>,
    ) {
        let result = self.execute_download(id, &mut cancel_rx, ctrl_rx).await;

        match result {
            Ok(DownloadOutcome::Completed) => {
                if let Ok(mut rec) = self.get_download(id) {
                    rec.status = DownloadStatus::Completed;
                    rec.error_message = None;
                    rec.updated_at = Utc::now();
                    let _ = self.db.update_download(&rec);
                    let _ = std::fs::remove_file(rec.sidecar_path());
                    self.emit(EngineEvent::StateChanged {
                        id,
                        status: DownloadStatus::Completed,
                        error: None,
                    });
                }
            }
            Ok(DownloadOutcome::Paused) => {
                if let Ok(mut rec) = self.get_download(id) {
                    rec.status = DownloadStatus::Paused;
                    rec.updated_at = Utc::now();
                    let _ = self.db.update_download(&rec);
                    self.emit(EngineEvent::StateChanged {
                        id,
                        status: DownloadStatus::Paused,
                        error: None,
                    });
                }
            }
            Err(EngineError::Protocol(ProtocolError::LinkExpired { status, message })) => {
                let msg = format!(
                    "Link expired or unauthorized (HTTP {status}: {message}). Supply a fresh URL to resume."
                );
                self.log(id, LogLevel::Warn, &msg);
                if let Ok(mut rec) = self.get_download(id) {
                    rec.status = DownloadStatus::Expired;
                    rec.error_message = Some(msg.clone());
                    rec.updated_at = Utc::now();
                    let _ = self.db.update_download(&rec);
                    self.emit(EngineEvent::StateChanged {
                        id,
                        status: DownloadStatus::Expired,
                        error: Some(msg),
                    });
                }
            }
            Err(err) => {
                let msg = err.to_string();
                self.log(id, LogLevel::Error, &msg);
                if let Ok(mut rec) = self.get_download(id) {
                    rec.status = DownloadStatus::Failed;
                    rec.error_message = Some(msg.clone());
                    rec.updated_at = Utc::now();
                    let _ = self.db.update_download(&rec);
                    self.emit(EngineEvent::StateChanged {
                        id,
                        status: DownloadStatus::Failed,
                        error: Some(msg),
                    });
                }
            }
        }
    }

    async fn execute_torrent(
        &self,
        mut rec: DownloadRecord,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> EngineResult<DownloadOutcome> {
        let id = rec.id;
        if self.security_policy().https_only && rec.url.to_ascii_lowercase().starts_with("http://")
        {
            return Err(ProtocolError::InsecureSchemeBlocked(rec.url.clone()).into());
        }
        rec.status = DownloadStatus::Downloading;
        rec.error_message = None;
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;
        self.emit(EngineEvent::StateChanged {
            id,
            status: DownloadStatus::Downloading,
            error: None,
        });

        let mut last_saved = Instant::now();
        let source = rec.url.clone();
        let save_dir = rec.save_dir.clone();
        let finished = self
            .torrents
            .run(
                &source,
                &save_dir,
                self.limits.effective_global_cap_bps(),
                cancel_rx,
                |p| {
                    if let Some(name) = p.name.as_deref() {
                        rec.filename = sanitize_filename(name);
                    }
                    rec.downloaded_bytes = p.downloaded;
                    rec.total_size = p.total;
                    if last_saved.elapsed() >= Duration::from_secs(2) {
                        rec.updated_at = Utc::now();
                        let _ = self.db.update_download(&rec);
                        last_saved = Instant::now();
                    }
                    self.emit(EngineEvent::Progress {
                        id,
                        downloaded_bytes: p.downloaded,
                        total_size: p.total,
                        speed_bps: p.speed_bps,
                        adapter_speeds: vec![(DEFAULT_ADAPTER_ID.to_string(), p.speed_bps)],
                        adapter_errors: Vec::new(),
                    });
                },
            )
            .await?;
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;
        Ok(if finished {
            DownloadOutcome::Completed
        } else {
            DownloadOutcome::Paused
        })
    }

    async fn execute_download(
        &self,
        id: DownloadId,
        cancel_rx: &mut watch::Receiver<bool>,
        ctrl_rx: mpsc::UnboundedReceiver<PoolControlCmd>,
    ) -> EngineResult<DownloadOutcome> {
        let mut rec = self.get_download(id)?;
        let connectors = self.connectors_for(id)?;
        if is_torrent_link(&rec.url) {
            return self.execute_torrent(rec, cancel_rx).await;
        }
        let primary_connector = connectors
            .first()
            .cloned()
            .unwrap_or_else(BoundConnector::default_system);
        let sec = self.security_policy();
        let http_cfg = HttpClientConfig {
            extra_headers: self
                .request_headers
                .lock()
                .expect("headers mutex poisoned")
                .get(&id)
                .cloned()
                .unwrap_or_default(),
            cookies: self
                .request_cookies
                .lock()
                .expect("cookies mutex poisoned")
                .get(&id)
                .cloned()
                .unwrap_or_default(),
            enable_pq_hybrid_tls: sec.enable_pq_hybrid_tls,
            https_only: sec.https_only,
            block_https_downgrade: sec.block_https_downgrade,
        };
        let source = Arc::new(HttpSource::new(&rec.url, http_cfg)?);

        // 1. Probe
        rec.status = DownloadStatus::Probing;
        rec.error_message = None;
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;
        self.emit(EngineEvent::StateChanged {
            id,
            status: DownloadStatus::Probing,
            error: None,
        });

        let probe = source.probe(&primary_connector).await?;
        self.pq_tls_negotiated
            .lock()
            .unwrap()
            .insert(id, probe.tls_pq_hybrid);
        if probe.tls_pq_hybrid {
            self.log(
                id,
                LogLevel::Info,
                "Negotiated Post-Quantum Hybrid TLS 1.3 (X25519MLKEM768).",
            );
        }

        // Load and revalidate existing sidecar if present
        let existing_sidecar_path = rec.sidecar_path();
        let mut sidecar = if existing_sidecar_path.exists() {
            match SidecarState::load(&existing_sidecar_path) {
                Ok(sc) if sc.download_id == id => Some(sc),
                Ok(_) => {
                    self.log(
                        id,
                        LogLevel::Warn,
                        "Sidecar download ID mismatch; restarting from 0.",
                    );
                    None
                }
                Err(e) => {
                    self.log(
                        id,
                        LogLevel::Warn,
                        &format!("Sidecar unreadable ({e}); restarting from 0."),
                    );
                    None
                }
            }
        } else {
            None
        };

        if sidecar.is_none() && rec.downloaded_bytes == 0 {
            rec.filename = sanitize_filename(&probe.suggested_filename);
        }

        // Defense-in-depth path confinement check: target file must stay strictly inside save_dir.
        if rec.target_path().parent() != Some(rec.save_dir.as_path()) {
            return Err(EngineError::InvalidState(
                "blocked filename attempting to escape save directory".into(),
            ));
        }

        if let Some(sc) = &sidecar {
            let etag_changed = match (&sc.etag, &probe.etag) {
                (Some(old), Some(new)) => old != new,
                _ => false,
            };
            let lm_changed = match (&sc.last_modified, &probe.last_modified) {
                (Some(old), Some(new)) => old != new,
                _ => false,
            };
            let size_changed = match (sc.total_size, probe.total_size) {
                (Some(old), Some(new)) => old != new,
                _ => false,
            };

            if etag_changed || lm_changed || size_changed {
                self.log(
                    id,
                    LogLevel::Warn,
                    "Remote file changed since last attempt (validator/size mismatch); restarting from byte 0.",
                );
                sidecar = None;
            }
        }

        rec.final_url = Some(probe.final_url.clone());
        rec.total_size = probe.total_size;
        rec.accepts_ranges = probe.accepts_ranges;
        rec.etag = probe.etag.clone();
        rec.last_modified = probe.last_modified.clone();
        rec.status = DownloadStatus::Downloading;
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;
        self.emit(EngineEvent::StateChanged {
            id,
            status: DownloadStatus::Downloading,
            error: None,
        });

        let mut cfg = self
            .default_config
            .lock()
            .expect("config mutex poisoned")
            .clone();
        let stream_override = self
            .stream_overrides
            .lock()
            .expect("overrides mutex poisoned")
            .get(&id)
            .copied()
            .flatten();
        if let Some(fixed) = stream_override {
            cfg.adaptive.fixed_streams = Some(fixed);
        }

        let default_chunk_sz = cfg
            .chunk_size_override
            .unwrap_or_else(|| choose_chunk_size(probe.total_size.unwrap_or(1024 * 1024)));

        let sidecar = sidecar.unwrap_or_else(|| {
            SidecarState::new(
                id,
                probe.total_size,
                probe.etag.clone(),
                probe.last_modified.clone(),
                default_chunk_sz,
            )
        });

        let use_multi_chunk = probe.accepts_ranges
            && probe.total_size.is_some_and(|s| s > 0)
            && stream_override != Some(1);

        if use_multi_chunk {
            self.execute_multi_chunk(
                rec,
                source,
                probe,
                sidecar,
                cfg,
                connectors,
                cancel_rx.clone(),
                ctrl_rx,
            )
            .await
        } else {
            self.execute_single_stream(rec, source, probe, sidecar, primary_connector, cancel_rx)
                .await
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_multi_chunk(
        &self,
        mut rec: DownloadRecord,
        source: Arc<HttpSource>,
        probe: ProbeMetadata,
        mut sidecar: SidecarState,
        cfg: MultiChunkConfig,
        connectors: Vec<BoundConnector>,
        cancel_rx: watch::Receiver<bool>,
        ctrl_rx: mpsc::UnboundedReceiver<PoolControlCmd>,
    ) -> EngineResult<DownloadOutcome> {
        let total_size = probe.total_size.expect("multi-chunk requires total_size");
        let target_path = rec.target_path();
        let sidecar_path = rec.sidecar_path();

        if !target_path.exists() {
            sidecar.completed_spans.clear();
        }
        if sidecar.completed_bytes() >= total_size {
            rec.downloaded_bytes = total_size;
            return self.verify_and_finish(&mut rec).await;
        }

        let file = Arc::new(open_target_file(&target_path, Some(total_size))?);
        let sidecar_arc = Arc::new(Mutex::new(sidecar));
        let validators = Validators {
            etag: probe.etag.clone(),
            last_modified: probe.last_modified.clone(),
            expected_total_size: Some(total_size),
        };

        let ctx = MultiChunkContext {
            source,
            validators,
            total_size,
            file,
            sidecar: sidecar_arc.clone(),
            sidecar_path,
            connectors,
            config: cfg,
            limits: self.limits.clone(),
        };

        let id = rec.id;
        let engine_ref = self.clone();
        // The list reads bytes from the database, so save progress while running.
        let mut live_rec = rec.clone();
        let mut last_saved = Instant::now();
        let report = run_multi_chunk(ctx, cancel_rx, ctrl_rx, move |notice| match notice {
            MultiChunkNotice::Progress {
                downloaded_bytes,
                speed_bps,
                adapter_speeds,
                adapter_errors,
            } => {
                if last_saved.elapsed() >= Duration::from_secs(1) {
                    live_rec.downloaded_bytes = downloaded_bytes;
                    live_rec.updated_at = Utc::now();
                    let _ = engine_ref.db.update_download(&live_rec);
                    last_saved = Instant::now();
                }
                engine_ref.emit(EngineEvent::Progress {
                    id,
                    downloaded_bytes,
                    total_size: Some(total_size),
                    speed_bps,
                    adapter_speeds,
                    adapter_errors,
                });
            }
            MultiChunkNotice::AdapterHostRejected { adapter_id, reason } => {
                let explanation = format!(
                    "{reason} Marked '{adapter_id}' as not accepted by this host, reassigned its chunks, and continuing on remaining networks."
                );
                engine_ref.log(id, LogLevel::Warn, &explanation);
                engine_ref.emit(EngineEvent::AdapterHostRejected {
                    id,
                    adapter_id,
                    reason,
                });
            }
            MultiChunkNotice::AdapterToggled {
                adapter_id,
                enabled,
            } => {
                let state_str = if enabled { "enabled" } else { "disabled" };
                engine_ref.log(
                    id,
                    LogLevel::Info,
                    &format!("Network '{adapter_id}' {state_str} mid-download."),
                );
                engine_ref.emit(EngineEvent::AdapterToggled {
                    id,
                    adapter_id,
                    enabled,
                });
            }
        })
        .await?;

        let final_bytes = sidecar_arc.lock().unwrap().completed_bytes();
        // Final snapshot so per-network error counts include anything that
        // happened after the last progress tick.
        self.emit(EngineEvent::Progress {
            id,
            downloaded_bytes: final_bytes,
            total_size: Some(total_size),
            speed_bps: report.pools.iter().map(|p| p.avg_speed_bps).sum(),
            adapter_speeds: report
                .pools
                .iter()
                .map(|p| (p.adapter_id.clone(), p.avg_speed_bps))
                .collect(),
            adapter_errors: report
                .pools
                .iter()
                .map(|p| (p.adapter_id.clone(), p.error_count))
                .collect(),
        });
        rec.downloaded_bytes = final_bytes;
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;

        for pool in &report.pools {
            self.merge_network_stat(
                id,
                &pool.adapter_id,
                pool.bytes_downloaded,
                pool.avg_speed_bps,
                pool.error_count,
                pool.status_note.clone(),
            );
        }

        let paused = report.paused;
        self.reports.lock().unwrap().insert(id, report);
        self.persist_allowances();

        if paused {
            return Ok(DownloadOutcome::Paused);
        }

        if final_bytes < total_size {
            return Err(EngineError::PrematureEof {
                received: final_bytes,
                expected: total_size,
            });
        }

        self.verify_and_finish(&mut rec).await
    }

    async fn execute_single_stream(
        &self,
        mut rec: DownloadRecord,
        source: Arc<HttpSource>,
        probe: ProbeMetadata,
        mut sidecar: SidecarState,
        connector: BoundConnector,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> EngineResult<DownloadOutcome> {
        let id = rec.id;
        let target_path = rec.target_path();
        let sidecar_path = rec.sidecar_path();

        let mut offset = if probe.accepts_ranges && target_path.exists() {
            sidecar.contiguous_prefix_len()
        } else {
            sidecar.completed_spans.clear();
            0
        };

        if let Some(total) = probe.total_size {
            if offset >= total {
                return self.verify_and_finish(&mut rec).await;
            }
        }

        let file = open_target_file(&target_path, probe.total_size)?;
        let requested_range = if offset > 0 && probe.accepts_ranges {
            Some(ByteRange::from_offset(offset))
        } else {
            None
        };

        let validators = Validators {
            etag: probe.etag.clone(),
            last_modified: probe.last_modified.clone(),
            expected_total_size: probe.total_size,
        };

        let mut opened = source
            .open_stream(requested_range, &validators, &connector)
            .await?;

        if opened.is_full_restart {
            self.log(
                id,
                LogLevel::Warn,
                "Server returned full file (200 OK) instead of partial content; restarting from byte 0.",
            );
            offset = 0;
            sidecar.completed_spans.clear();
            if probe.total_size.is_none() {
                file.set_len(0)?;
            }
        } else {
            offset = opened.start_offset;
        }

        let started_at = Instant::now();
        let mut session_bytes = 0u64;
        let mut bytes_since_flush = 0u64;
        let mut last_flush = Instant::now();

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        file.sync_data()?;
                        sidecar.save_atomic(&sidecar_path)?;
                        rec.downloaded_bytes = sidecar.completed_bytes();
                        rec.updated_at = Utc::now();
                        self.db.update_download(&rec)?;
                        let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
                        self.merge_network_stat(id, DEFAULT_ADAPTER_ID, session_bytes, (session_bytes as f64 / elapsed) as u64, 0, None);
                        return Ok(DownloadOutcome::Paused);
                    }
                }
                next_item = opened.body.next() => {
                    match next_item {
                        Some(Ok(chunk)) => {
                            let len = chunk.len() as u64;
                            if len == 0 {
                                continue;
                            }
                            let _ = self.limits.consume(DEFAULT_ADAPTER_ID, len).await;
                            write_all_at(&file, offset, &chunk)?;
                            let end = offset + len - 1;
                            sidecar.record_span(offset, end, DEFAULT_ADAPTER_ID);
                            offset += len;
                            session_bytes += len;
                            bytes_since_flush += len;

                            if bytes_since_flush >= SIDECAR_FLUSH_BYTES
                                || last_flush.elapsed() >= SIDECAR_FLUSH_INTERVAL
                            {
                                sidecar.save_atomic(&sidecar_path)?;
                                rec.downloaded_bytes = sidecar.completed_bytes();
                                rec.updated_at = Utc::now();
                                self.db.update_download(&rec)?;

                                let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
                                let speed_bps = (session_bytes as f64 / elapsed) as u64;
                                self.emit(EngineEvent::Progress {
                                    id,
                                    downloaded_bytes: rec.downloaded_bytes,
                                    total_size: rec.total_size,
                                    speed_bps,
                                    adapter_speeds: vec![(
                                        DEFAULT_ADAPTER_ID.to_string(),
                                        speed_bps,
                                    )],
                                    adapter_errors: Vec::new(),
                                });

                                bytes_since_flush = 0;
                                last_flush = Instant::now();
                            }
                        }
                        Some(Err(err)) => {
                            let _ = file.sync_data();
                            let _ = sidecar.save_atomic(&sidecar_path);
                            rec.downloaded_bytes = sidecar.completed_bytes();
                            rec.updated_at = Utc::now();
                            let _ = self.db.update_download(&rec);
                            let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
                            self.merge_network_stat(id, DEFAULT_ADAPTER_ID, session_bytes, (session_bytes as f64 / elapsed) as u64, 1, None);
                            return Err(EngineError::Protocol(err));
                        }
                        None => break,
                    }
                }
            }
        }

        file.sync_all()?;
        sidecar.save_atomic(&sidecar_path)?;
        rec.downloaded_bytes = sidecar.completed_bytes();
        rec.updated_at = Utc::now();
        self.db.update_download(&rec)?;
        let elapsed = started_at.elapsed().as_secs_f64().max(0.001);
        self.merge_network_stat(
            id,
            DEFAULT_ADAPTER_ID,
            session_bytes,
            (session_bytes as f64 / elapsed) as u64,
            0,
            None,
        );

        if let Some(expected) = rec.total_size {
            if rec.downloaded_bytes < expected {
                return Err(EngineError::PrematureEof {
                    received: rec.downloaded_bytes,
                    expected,
                });
            }
        }

        self.verify_and_finish(&mut rec).await
    }

    async fn verify_and_finish(&self, rec: &mut DownloadRecord) -> EngineResult<DownloadOutcome> {
        if let Some(expected) = &rec.expected_sha256 {
            rec.status = DownloadStatus::Verifying;
            rec.updated_at = Utc::now();
            self.db.update_download(rec)?;
            self.emit(EngineEvent::StateChanged {
                id: rec.id,
                status: DownloadStatus::Verifying,
                error: None,
            });

            let target = rec.target_path();
            let actual = tokio::task::spawn_blocking(move || compute_sha256_hex(&target))
                .await
                .map_err(|e| EngineError::Io(std::io::Error::other(e.to_string())))??;

            if &actual != expected {
                return Err(EngineError::ChecksumMismatch {
                    expected: expected.clone(),
                    actual,
                });
            }
        }

        // Optional Post-Quantum Hybrid at-rest file encryption (X25519 + ML-KEM-768 + ChaCha20-Poly1305)
        if self.security_policy().encrypt_completed_files && !rec.filename.ends_with(".gxenc") {
            let plain_path = rec.target_path();
            let enc_filename = format!("{}.gxenc", rec.filename);
            let enc_path = rec.save_dir.join(&enc_filename);
            let pub_key = self.vault_key.public.clone();
            let plain_c = plain_path.clone();
            let enc_c = enc_path.clone();

            tokio::task::spawn_blocking(move || encrypt_file_hybrid(&pub_key, &plain_c, &enc_c))
                .await
                .map_err(|e| EngineError::Io(std::io::Error::other(e.to_string())))??;

            let _ = std::fs::remove_file(&plain_path);
            rec.filename = enc_filename;
            rec.updated_at = Utc::now();
            self.db.update_download(rec)?;
            self.log(
                rec.id,
                LogLevel::Info,
                "Encrypted completed file at rest with Post-Quantum Hybrid vault (X25519 + ML-KEM-768 + ChaCha20-Poly1305).",
            );
        }

        Ok(DownloadOutcome::Completed)
    }

    fn merge_network_stat(
        &self,
        id: DownloadId,
        adapter_id: &str,
        session_bytes: u64,
        avg_speed_bps: u64,
        error_delta: u64,
        status_note: Option<String>,
    ) {
        let existing = self
            .db
            .list_network_contributions(id)
            .ok()
            .and_then(|v| v.into_iter().find(|r| r.adapter_id == adapter_id));

        let prev_bytes = existing.as_ref().map_or(0, |r| r.bytes_downloaded);
        let prev_errors = existing.as_ref().map_or(0, |r| r.error_count);

        let _ = self
            .db
            .upsert_network_contribution(&NetworkContributionRecord {
                download_id: id,
                adapter_id: adapter_id.to_string(),
                bytes_downloaded: prev_bytes + session_bytes,
                avg_speed_bps,
                error_count: prev_errors + error_delta,
                status_note,
            });
    }

    fn emit(&self, event: EngineEvent) {
        let _ = self.events_tx.send(event);
    }

    fn log(&self, id: DownloadId, level: LogLevel, message: &str) {
        self.emit(EngineEvent::Log {
            id,
            level,
            message: message.to_string(),
        });
    }
}

enum DownloadOutcome {
    Completed,
    Paused,
}

#[cfg(test)]
mod wake_tests {
    use super::slept_between;
    use std::time::{Duration, SystemTime};

    #[test]
    fn detects_sleep_only_on_a_large_forward_jump() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(!slept_between(t, t + Duration::from_secs(5)));
        assert!(!slept_between(t, t + Duration::from_secs(29)));
        assert!(slept_between(t, t + Duration::from_secs(30)));
        assert!(slept_between(t, t + Duration::from_secs(3600)));
        // Clock set backwards is not sleep
        assert!(!slept_between(t, t - Duration::from_secs(60)));
    }
}
