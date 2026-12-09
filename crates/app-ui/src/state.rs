use crate::format::{classify_filename, FileCategory};
use crate::theme::{palette_color, LayoutDir, ThemeMode};
use chrono::{DateTime, Utc};
use egui::Color32;
use gravix_core_engine::{DownloadId, DownloadRecord, DownloadStatus, LogLevel};
use gravix_net_bind::{AdapterHealth, AdapterInfo, AdapterKind};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    All,
    Active,
    Queued,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarFilter {
    Status(StatusFilter),
    Type(FileCategory),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressTab {
    Overview,
    PerNetwork,
    ChunksMap,
    Files,
    Log,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    DateAdded,
    Name,
    Progress,
}

impl SortOrder {
    pub fn label(self) -> &'static str {
        match self {
            Self::DateAdded => "Date added",
            Self::Name => "Name",
            Self::Progress => "Progress",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::DateAdded => Self::Name,
            Self::Name => Self::Progress,
            Self::Progress => Self::DateAdded,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AdapterCardState {
    pub info: AdapterInfo,
    pub custom_name: String,
    pub rename_buf: String,
    pub color: Color32,
    pub enabled: bool,
    pub live_speed_bps: u64,
    pub peak_speed_bps: u64,
    pub speed_history: VecDeque<u64>,
    pub rtt_ms: Option<u64>,
    /// Errors from download runs that have finished this session (runs still in
    /// progress are added on top by `UiState::session_errors_for`).
    pub session_errors: u64,
}

impl AdapterCardState {
    pub fn from_info(info: AdapterInfo, idx: usize) -> Self {
        let name = info.display_name.clone();
        let enabled = info.health.is_schedulable();
        Self {
            info,
            custom_name: name.clone(),
            rename_buf: name,
            color: palette_color(idx),
            enabled,
            live_speed_bps: 0,
            peak_speed_bps: 1024 * 1024,
            speed_history: VecDeque::from([0u64; 16]),
            rtt_ms: None,
            session_errors: 0,
        }
    }

    pub fn push_speed_sample(&mut self, bps: u64) {
        self.live_speed_bps = bps;
        if bps > self.peak_speed_bps {
            self.peak_speed_bps = bps;
        }
        self.speed_history.push_back(bps);
        while self.speed_history.len() > 24 {
            self.speed_history.pop_front();
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogItem {
    pub timestamp: DateTime<Utc>,
    pub level: LogLevel,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct AddDialogState {
    pub open: bool,
    pub url: String,
    pub save_folder: String,
    /// Start right away, or add to the queue and let the Schedule start it.
    pub start_now: bool,
    /// An add request is in flight (it runs off the UI thread).
    pub submitting: bool,
    pub streams_auto: bool,
    pub streams_fixed: usize,
    pub expected_sha256: String,
    pub selected_adapters: HashMap<String, bool>,
    pub error: Option<String>,
}

impl AddDialogState {
    pub fn new(default_dir: PathBuf) -> Self {
        Self {
            open: false,
            url: String::new(),
            save_folder: default_dir.to_string_lossy().into_owned(),
            start_now: true,
            submitting: false,
            streams_auto: true,
            streams_fixed: 4,
            expected_sha256: String::new(),
            selected_adapters: HashMap::new(),
            error: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReplaceUrlDialogState {
    pub open: bool,
    pub target_id: Option<DownloadId>,
    pub new_url: String,
    pub error: Option<String>,
}

pub struct UiState {
    pub theme: ThemeMode,
    pub layout_dir: LayoutDir,
    pub filter: SidebarFilter,
    pub sort_order: SortOrder,
    pub selected_download: Option<DownloadId>,
    /// Extra rows picked with Ctrl+click or Ctrl+A for bulk actions.
    pub checked: HashSet<DownloadId>,
    pub progress_window_id: Option<DownloadId>,
    pub progress_tab: ProgressTab,
    pub adapters: Vec<AdapterCardState>,
    pub live_speeds: HashMap<DownloadId, u64>,
    /// Latest measured speed of each network, per running download.
    pub adapter_speeds: HashMap<DownloadId, HashMap<String, u64>>,
    /// Errors per network in each download's current run (counts restart each run).
    pub adapter_run_errors: HashMap<DownloadId, HashMap<String, u64>>,
    pub logs: HashMap<DownloadId, VecDeque<LogItem>>,
    pub add_dialog: AddDialogState,
    pub replace_dialog: ReplaceUrlDialogState,
    pub settings_open: bool,
    pub security_open: bool,
    pub decrypt_src_path: String,
    pub decrypt_dst_path: String,
    pub decrypt_feedback: Option<(bool, String)>,
    pub schedule_open: bool,
    pub global_cap_kbps: u64,
    pub slow_mode_cap_kbps: u64,
    /// Name and on/off state of the saved queue rule being edited (kept on Apply).
    pub queue_rule_name: String,
    pub queue_enabled: bool,
    pub queue_max_concurrent: usize,
    pub queue_days_mask: u8,
    pub queue_start_hour: u16,
    pub queue_end_hour: u16,
    pub queue_shutdown_when_done: bool,
    pub allowance_limit_mib: HashMap<String, u64>,
    pub report_dialog_open: bool,
    /// Download waiting for the user to confirm its removal, and whether its
    /// downloaded file should be deleted too.
    pub confirm_remove: Option<(Vec<DownloadId>, bool)>,
    pub report_text: String,
    pub slow_mode: bool,
    /// Text in the toolbar search box; filters the list by file name or host.
    pub search: String,
    /// Chunk cell picked in each download card (shown in its header).
    pub selected_chunk: HashMap<DownloadId, usize>,
}

impl UiState {
    pub fn new(default_dir: PathBuf) -> Self {
        Self {
            theme: ThemeMode::Light,
            layout_dir: LayoutDir::Ltr,
            filter: SidebarFilter::Status(StatusFilter::All),
            sort_order: SortOrder::DateAdded,
            selected_download: None,
            checked: HashSet::new(),
            progress_window_id: None,
            progress_tab: ProgressTab::Overview,
            adapters: Vec::new(),
            live_speeds: HashMap::new(),
            adapter_speeds: HashMap::new(),
            adapter_run_errors: HashMap::new(),
            logs: HashMap::new(),
            add_dialog: AddDialogState::new(default_dir),
            replace_dialog: ReplaceUrlDialogState::default(),
            settings_open: false,
            security_open: false,
            decrypt_src_path: String::new(),
            decrypt_dst_path: String::new(),
            decrypt_feedback: None,
            schedule_open: false,
            global_cap_kbps: 0,
            slow_mode_cap_kbps: 256,
            queue_rule_name: "Default".to_string(),
            queue_enabled: true,
            queue_max_concurrent: 2,
            queue_days_mask: 0b0111_1111,
            queue_start_hour: 0,
            queue_end_hour: 24,
            queue_shutdown_when_done: false,
            allowance_limit_mib: HashMap::new(),
            report_dialog_open: false,
            confirm_remove: None,
            report_text: String::new(),
            slow_mode: false,
            search: String::new(),
            selected_chunk: HashMap::new(),
        }
    }

    /// Downloads the toolbar acts on: every Ctrl-picked row plus the focused one.
    pub fn selected_ids(&self) -> Vec<DownloadId> {
        let mut ids: Vec<DownloadId> = self.checked.iter().copied().collect();
        if let Some(sel) = self.selected_download {
            if !self.checked.contains(&sel) {
                ids.push(sel);
            }
        }
        ids
    }

    pub fn upsert_adapter(&mut self, info: AdapterInfo) {
        if let Some(existing) = self.adapters.iter_mut().find(|a| a.info.id == info.id) {
            let was_sched = existing.info.health.is_schedulable();
            let now_sched = info.health.is_schedulable();
            existing.info = info;
            if !was_sched && now_sched {
                existing.enabled = true;
            } else if !now_sched {
                existing.enabled = false;
            }
        } else {
            // Hidden adapters don't use up colors, so the first shown network is crimson.
            let idx = self
                .adapters
                .iter()
                .filter(|a| is_displayable(&a.info))
                .count();
            self.adapters.push(AdapterCardState::from_info(info, idx));
        }
    }

    pub fn update_adapter_health(&mut self, id: &str, health: AdapterHealth) {
        if let Some(existing) = self.adapters.iter_mut().find(|a| a.info.id == id) {
            existing.info.health = health;
            if !health.is_schedulable() {
                existing.enabled = false;
            }
        }
    }

    /// Indices of adapters worth a card: hides loopback, disconnected adapters and
    /// virtual adapters without internet, then lists the healthiest networks first.
    pub fn displayable_adapter_indices(&self) -> Vec<usize> {
        let mut idx: Vec<usize> = self
            .adapters
            .iter()
            .enumerate()
            .filter(|(_, a)| is_displayable(&a.info))
            .map(|(i, _)| i)
            .collect();
        let rank = |h: AdapterHealth| match h {
            AdapterHealth::InternetAvailable => 0,
            AdapterHealth::Unstable => 1,
            AdapterHealth::Connected => 2,
            AdapterHealth::Restricted => 3,
            AdapterHealth::Disconnected => 4,
        };
        idx.sort_by_key(|&i| rank(self.adapters[i].info.health));
        idx
    }

    /// Measured speed of one network right now: the sum of what it is delivering
    /// across all running downloads.
    pub fn measured_adapter_speed(&self, adapter_id: &str) -> u64 {
        self.adapter_speeds
            .values()
            .filter_map(|per_dl| per_dl.get(adapter_id))
            .sum()
    }

    /// A download's run ended: add its per-network error counts to each card's
    /// running session total, then forget the run.
    pub fn finish_run_errors(&mut self, id: DownloadId) {
        if let Some(per_net) = self.adapter_run_errors.remove(&id) {
            for (adapter_id, n) in per_net {
                if let Some(card) = self.adapters.iter_mut().find(|a| a.info.id == adapter_id) {
                    card.session_errors += n;
                }
            }
        }
    }

    /// Every error a network has hit this session: finished runs plus the runs
    /// still in progress.
    pub fn session_errors_for(&self, adapter_id: &str) -> u64 {
        let finished = self
            .adapters
            .iter()
            .find(|a| a.info.id == adapter_id)
            .map_or(0, |a| a.session_errors);
        let running: u64 = self
            .adapter_run_errors
            .values()
            .filter_map(|m| m.get(adapter_id))
            .sum();
        finished + running
    }

    pub fn remove_adapter(&mut self, id: &str) {
        self.adapters.retain(|a| a.info.id != id);
    }

    pub fn adapter_color(&self, adapter_id: &str) -> Color32 {
        self.adapters
            .iter()
            .find(|a| a.info.id == adapter_id)
            .map(|a| a.color)
            .unwrap_or_else(|| palette_color(0))
    }

    pub fn adapter_name(&self, adapter_id: &str) -> String {
        self.adapters
            .iter()
            .find(|a| a.info.id == adapter_id)
            .map(|a| a.custom_name.clone())
            .unwrap_or_else(|| adapter_id.to_string())
    }

    pub fn push_log(&mut self, id: DownloadId, level: LogLevel, message: String) {
        let queue = self.logs.entry(id).or_default();
        queue.push_back(LogItem {
            timestamp: Utc::now(),
            level,
            message,
        });
        while queue.len() > 250 {
            queue.pop_front();
        }
    }

    pub fn matches_filter(&self, d: &DownloadRecord) -> bool {
        let q = self.search.trim().to_lowercase();
        if !q.is_empty()
            && !d.filename.to_lowercase().contains(&q)
            && !d.url.to_lowercase().contains(&q)
        {
            return false;
        }
        match self.filter {
            SidebarFilter::Status(StatusFilter::All) => true,
            SidebarFilter::Status(StatusFilter::Active) => matches!(
                d.status,
                DownloadStatus::Downloading | DownloadStatus::Probing | DownloadStatus::Verifying
            ),
            SidebarFilter::Status(StatusFilter::Queued) => matches!(
                d.status,
                DownloadStatus::Queued | DownloadStatus::Paused | DownloadStatus::Expired
            ),
            SidebarFilter::Status(StatusFilter::Finished) => {
                matches!(d.status, DownloadStatus::Completed)
            }
            SidebarFilter::Type(cat) => classify_filename(&d.filename) == cat,
        }
    }

    pub fn build_diagnostic_report(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Gravix Downloader v{}\n",
            env!("CARGO_PKG_VERSION")
        ));
        out.push_str(&format!(
            "OS: {} / Arch: {}\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        out.push_str(&format!(
            "Theme: {:?}, Layout: {:?}\n",
            self.theme, self.layout_dir
        ));
        out.push_str("\nDetected Network Adapters:\n");
        if self.adapters.is_empty() {
            out.push_str("  (none detected yet)\n");
        } else {
            for a in &self.adapters {
                out.push_str(&format!(
                    "  - {} ({:?}) | Health: {} | Enabled: {} | IPv4: {:?}\n",
                    a.custom_name,
                    a.info.kind,
                    a.info.health.label(),
                    a.enabled,
                    a.info.ipv4_addrs
                ));
            }
        }
        out.push_str("\nRecent Logs:\n");
        let mut any_log = false;
        for (id, items) in &self.logs {
            for item in items.iter().rev().take(10) {
                any_log = true;
                out.push_str(&format!(
                    "  [{}] ({}) {:?}: {}\n",
                    item.timestamp.format("%H:%M:%S"),
                    id,
                    item.level,
                    item.message
                ));
            }
        }
        if !any_log {
            out.push_str("  (no log entries)\n");
        }
        out
    }
}

/// Whether a network gets a card (real, connected, and not an idle virtual adapter).
fn is_displayable(info: &AdapterInfo) -> bool {
    !info.is_loopback
        && info.kind != AdapterKind::Loopback
        && info.health != AdapterHealth::Disconnected
        && (info.kind != AdapterKind::Virtual || info.health.is_schedulable())
}
