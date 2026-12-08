use crate::fonts::{semibold_font, semibold_text};
use crate::format::{
    classify_filename, extract_host, format_bytes, format_eta, format_speed, redact_url,
    FileCategory,
};
use crate::i18n::Catalog;
use crate::icons::{icon_label_button, paint_icon, IconKind};
use crate::state::{ProgressTab, SidebarFilter, SortOrder, StatusFilter, UiState};
use crate::theme::{
    apply_theme, LayoutDir, ThemeMode, ACCENT_PRIMARY, LIGHT_MUTED, LIGHT_PILL_BG, LIGHT_ROW_SEL,
    WARN_BG, WARN_TEXT,
};
use crate::widgets::{
    category_icon_box, chunks_map_grid, gravix_logo_mark, health_advisory, network_card,
    pill_tick_progress_bar, pill_toggle, ProgressSegment,
};
use egui::{
    pos2, vec2, Align, Color32, Context, CornerRadius, Key, Layout, Margin, Modifiers, RichText,
    ScrollArea, Sense, Stroke, Ui,
};
use gravix_core_engine::{
    AddDownloadRequest, AllowancePeriod, DataAllowanceRecord, DownloadEngine, DownloadId,
    DownloadRecord, DownloadStatus, EngineEvent, LogLevel, NetworkContributionRecord,
    OsShutdownHook, QueueRuleRecord, HOST_REJECTED_NOTE, MAX_STREAMS_PER_NETWORK, PQ_SUITE_LABEL,
};
use gravix_net_bind::{
    list_adapters, probe_adapter_health, AdapterEvent, AdapterInfo, AdapterMonitor, BoundConnector,
    ProbeConfig,
};
use gravix_storage::SidecarState;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

pub struct GravixApp {
    rt: tokio::runtime::Handle,
    engine: DownloadEngine,
    _monitor: AdapterMonitor,
    engine_rx: broadcast::Receiver<EngineEvent>,
    adapter_rx: broadcast::Receiver<AdapterEvent>,
    recheck_tx: mpsc::UnboundedSender<(AdapterInfo, Option<u64>)>,
    recheck_rx: mpsc::UnboundedReceiver<(AdapterInfo, Option<u64>)>,
    /// Results of "Add link" submissions, which run off the UI thread.
    add_result_tx: mpsc::UnboundedSender<Result<(), String>>,
    add_result_rx: mpsc::UnboundedReceiver<Result<(), String>>,
    catalog: Catalog,
    state: UiState,
    last_spark_tick: Instant,
    /// Database data shown on screen, so it isn't re-read on every redraw.
    snapshot: DbSnapshot,
}

/// What the screen shows from the database. It is re-read when the engine reports
/// a change (at most 4 times a second) and otherwise every 2 seconds.
#[derive(Default)]
struct DbSnapshot {
    downloads: Vec<DownloadRecord>,
    contributions: HashMap<DownloadId, Vec<NetworkContributionRecord>>,
    /// Chunk progress file of the download open in the details window.
    sidecar: Option<(DownloadId, Option<SidecarState>)>,
    refreshed_at: Option<Instant>,
    dirty: bool,
}

impl GravixApp {
    pub fn new(
        rt: tokio::runtime::Handle,
        engine: DownloadEngine,
        monitor: AdapterMonitor,
        default_dir: PathBuf,
    ) -> Self {
        let engine_rx = engine.subscribe();
        let adapter_rx = monitor.subscribe();
        let (recheck_tx, recheck_rx) = mpsc::unbounded_channel();
        let (add_result_tx, add_result_rx) = mpsc::unbounded_channel();
        let catalog = Catalog::default_en();
        let mut state = UiState::new(default_dir);
        if catalog.is_rtl() {
            state.layout_dir = LayoutDir::Rtl;
        }
        for adapter in monitor.current_adapters() {
            state.upsert_adapter(adapter);
        }

        let app = Self {
            rt,
            engine,
            _monitor: monitor,
            engine_rx,
            adapter_rx,
            recheck_tx,
            recheck_rx,
            add_result_tx,
            add_result_rx,
            catalog,
            state,
            last_spark_tick: Instant::now(),
            snapshot: DbSnapshot::default(),
        };
        app.trigger_recheck_connections();
        {
            let _rt = app.rt.enter();
            app.engine.spawn_wake_watcher();
        }
        app
    }

    fn trigger_recheck_connections(&self) {
        let tx = self.recheck_tx.clone();
        self.rt.spawn(async move {
            let Ok(mut adapters) = list_adapters() else {
                return;
            };
            adapters.retain(|a| !a.is_loopback);
            let cfg = ProbeConfig::default();
            for mut a in adapters {
                let res = probe_adapter_health(&a, &cfg).await;
                a.health = res.health;
                let rtt_ms = res.rtt.map(|d| d.as_millis() as u64);
                let _ = tx.send((a, rtt_ms));
            }
        });
    }

    fn sync_engine_connectors(&self) {
        let usable: Vec<_> = self
            .state
            .adapters
            .iter()
            .filter(|a| a.info.health.is_schedulable())
            .collect();
        let selected: Vec<BoundConnector> = usable
            .iter()
            .filter(|a| a.enabled)
            .map(|a| BoundConnector::for_adapter(&a.info))
            .collect();

        if usable.is_empty() {
            // No usable network detected at all: let the OS pick its default route.
            self.engine.set_connectors(Vec::new());
        } else if selected.is_empty() {
            // The user switched every usable network off: nothing may download.
            self.engine.disable_all_networks();
        } else {
            self.engine.set_connectors(selected);
        }
    }

    /// True when usable networks exist but the user has switched all of them off.
    fn all_networks_switched_off(&self) -> bool {
        let usable = self
            .state
            .adapters
            .iter()
            .filter(|a| a.info.health.is_schedulable());
        let mut any = false;
        for a in usable {
            any = true;
            if a.enabled {
                return false;
            }
        }
        any
    }

    fn drain_events(&mut self) {
        while let Ok(result) = self.add_result_rx.try_recv() {
            let dlg = &mut self.state.add_dialog;
            dlg.submitting = false;
            match result {
                Ok(()) => {
                    dlg.url.clear();
                    dlg.expected_sha256.clear();
                    dlg.error = None;
                    dlg.open = false;
                }
                Err(e) => dlg.error = Some(e),
            }
        }

        while let Ok((info, rtt_ms)) = self.recheck_rx.try_recv() {
            let id = info.id.clone();
            self.state.upsert_adapter(info);
            if let Some(card) = self.state.adapters.iter_mut().find(|a| a.info.id == id) {
                card.rtt_ms = rtt_ms;
            }
            self.sync_engine_connectors();
        }

        while let Ok(ev) = self.adapter_rx.try_recv() {
            match ev {
                AdapterEvent::Added(info) | AdapterEvent::Updated(info) => {
                    self.state.upsert_adapter(info);
                    self.sync_engine_connectors();
                }
                AdapterEvent::HealthChanged { id, new, .. } => {
                    self.state.update_adapter_health(&id, new);
                    self.sync_engine_connectors();
                }
                AdapterEvent::Removed(id) => {
                    self.state.remove_adapter(&id);
                    self.sync_engine_connectors();
                }
            }
        }

        loop {
            let ev = match self.engine_rx.try_recv() {
                Ok(ev) => ev,
                // Missed some events: the next database read catches up.
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    self.snapshot.dirty = true;
                    continue;
                }
                Err(_) => break,
            };
            self.snapshot.dirty = true;
            match ev {
                EngineEvent::Progress {
                    id,
                    speed_bps,
                    adapter_speeds,
                    adapter_errors,
                    ..
                } => {
                    self.state.live_speeds.insert(id, speed_bps);
                    self.state
                        .adapter_speeds
                        .insert(id, adapter_speeds.into_iter().collect());
                    self.state
                        .adapter_run_errors
                        .insert(id, adapter_errors.into_iter().collect());
                }
                EngineEvent::StateChanged { id, status, error } => {
                    if !matches!(status, DownloadStatus::Downloading) {
                        self.state.live_speeds.insert(id, 0);
                        self.state.adapter_speeds.remove(&id);
                        self.state.finish_run_errors(id);
                    }
                    if let Some(err) = error {
                        self.state.push_log(id, LogLevel::Error, err);
                    }
                }
                EngineEvent::Log { id, level, message } => {
                    self.state.push_log(id, level, message);
                }
                EngineEvent::AdapterHostRejected {
                    id,
                    adapter_id,
                    reason,
                } => {
                    // The rejection is already in the engine's per-network error
                    // count (reported with progress), so it isn't added again here.
                    self.state.push_log(
                        id,
                        LogLevel::Warn,
                        format!("Adapter '{adapter_id}' rejected by host: {reason}"),
                    );
                }
                EngineEvent::Added { id, filename } => {
                    self.state.push_log(
                        id,
                        LogLevel::Info,
                        format!("Added download '{filename}'."),
                    );
                }
                EngineEvent::Removed { id } => {
                    self.state.live_speeds.remove(&id);
                    self.state.adapter_speeds.remove(&id);
                    self.state.finish_run_errors(id);
                    self.state.checked.remove(&id);
                    if self.state.selected_download == Some(id) {
                        self.state.selected_download = None;
                    }
                    if self.state.progress_window_id == Some(id) {
                        self.state.progress_window_id = None;
                    }
                }
                EngineEvent::AdapterToggled { .. } => {}
            }
        }

        // Update sparklines once per second from each network's own measured speed
        // (reported by the engine per adapter pool), never an even split of the total.
        if self.last_spark_tick.elapsed() >= Duration::from_secs(1) {
            let samples: Vec<u64> = self
                .state
                .adapters
                .iter()
                .map(|card| self.state.measured_adapter_speed(&card.info.id))
                .collect();
            for (card, sample) in self.state.adapters.iter_mut().zip(samples) {
                card.push_speed_sample(sample);
            }
            self.last_spark_tick = Instant::now();
        }
    }

    /// Re-read what the screen shows from the database, but only when something
    /// changed (at most 4 times a second), every 2 seconds otherwise, or when a
    /// different download's details window has just been opened.
    fn refresh_snapshot(&mut self) {
        let age = self.snapshot.refreshed_at.map(|t| t.elapsed());
        let due = match age {
            None => true,
            Some(age) => {
                age >= Duration::from_secs(2)
                    || (self.snapshot.dirty && age >= Duration::from_millis(250))
            }
        };
        let details_changed =
            self.snapshot.sidecar.as_ref().map(|(id, _)| *id) != self.state.progress_window_id;
        if !due && !details_changed {
            return;
        }

        if due {
            self.snapshot.downloads = self.engine.list_downloads().unwrap_or_default();
            self.snapshot.contributions = self
                .snapshot
                .downloads
                .iter()
                .map(|d| {
                    (
                        d.id,
                        self.engine.network_contributions(d.id).unwrap_or_default(),
                    )
                })
                .collect();
            self.snapshot.refreshed_at = Some(Instant::now());
            self.snapshot.dirty = false;
        }
        self.snapshot.sidecar = self.state.progress_window_id.map(|id| {
            let sidecar = self
                .snapshot
                .downloads
                .iter()
                .find(|d| d.id == id)
                .and_then(|d| SidecarState::load(d.sidecar_path()).ok());
            (id, sidecar)
        });
    }

    fn contributions_for(&self, id: DownloadId) -> &[NetworkContributionRecord] {
        self.snapshot
            .contributions
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &Context, visible_ids: &[DownloadId]) {
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.close_top_dialog();
            return;
        }
        // Typing in a field, or a removal waiting for confirmation: no shortcuts.
        if ctx.wants_keyboard_input() || self.state.confirm_remove.is_some() {
            return;
        }

        ctx.input(|i| {
            if i.modifiers.matches_exact(Modifiers::COMMAND) && i.key_pressed(Key::N) {
                self.open_add_dialog();
            }
            if i.modifiers.matches_exact(Modifiers::COMMAND) && i.key_pressed(Key::A) {
                self.state.checked = visible_ids.iter().copied().collect();
            }
            if !visible_ids.is_empty() {
                if i.key_pressed(Key::ArrowDown) {
                    let next_idx = self
                        .state
                        .selected_download
                        .and_then(|sel| visible_ids.iter().position(|x| *x == sel))
                        .map(|idx| (idx + 1).min(visible_ids.len() - 1))
                        .unwrap_or(0);
                    self.state.selected_download = Some(visible_ids[next_idx]);
                } else if i.key_pressed(Key::ArrowUp) {
                    let prev_idx = self
                        .state
                        .selected_download
                        .and_then(|sel| visible_ids.iter().position(|x| *x == sel))
                        .map(|idx| idx.saturating_sub(1))
                        .unwrap_or(0);
                    self.state.selected_download = Some(visible_ids[prev_idx]);
                } else if i.key_pressed(Key::Enter) {
                    if let Some(sel) = self.state.selected_download {
                        self.state.progress_window_id = Some(sel);
                    }
                }
            }
        });

        if let Some(sel) = self.state.selected_download {
            if ctx.input(|i| i.key_pressed(Key::Space)) {
                if let Ok(rec) = self.engine.get_download(sel) {
                    if rec.status == DownloadStatus::Downloading {
                        let eng = self.engine.clone();
                        self.rt.spawn(async move {
                            let _ = eng.pause(sel).await;
                        });
                    } else {
                        let _ = self.engine.start_or_resume(sel);
                    }
                }
            } else if ctx.input(|i| i.key_pressed(Key::Delete)) {
                self.state.confirm_remove = Some((self.state.selected_ids(), false));
            }
        }
    }

    /// Escape closes one window at a time, the one most likely on top first,
    /// whether or not a text field has focus.
    fn close_top_dialog(&mut self) {
        let s = &mut self.state;
        if s.confirm_remove.is_some() {
            s.confirm_remove = None;
        } else if s.report_dialog_open {
            s.report_dialog_open = false;
        } else if s.security_open {
            s.security_open = false;
        } else if s.replace_dialog.open {
            s.replace_dialog.open = false;
        } else if s.add_dialog.open {
            s.add_dialog.open = false;
        } else if s.schedule_open {
            s.schedule_open = false;
        } else if s.settings_open {
            s.settings_open = false;
        } else {
            s.progress_window_id = None;
        }
    }

    fn open_add_dialog(&mut self) {
        self.state.add_dialog.open = true;
        self.state.add_dialog.error = None;
        // Start from the networks that are switched on right now.
        self.state.add_dialog.selected_adapters = self
            .state
            .adapters
            .iter()
            .map(|a| {
                (
                    a.info.id.clone(),
                    a.enabled && a.info.health.is_schedulable(),
                )
            })
            .collect();
    }

    /// Open Schedule with the settings currently in effect, so Apply never
    /// overwrites saved limits or queue rules with the dialog's defaults.
    fn open_schedule_dialog(&mut self) {
        let s = &mut self.state;

        s.global_cap_kbps = self.engine.global_cap_bps().map_or(0, |bps| bps / 1024);
        s.slow_mode_cap_kbps = (self.engine.slow_mode_cap_bps() / 1024).max(16);

        s.allowance_limit_mib = self
            .engine
            .list_allowances()
            .into_iter()
            .filter(|a| a.period == AllowancePeriod::Daily)
            .map(|a| (a.adapter_id, a.limit_bytes / (1024 * 1024)))
            .collect();

        if let Some(rule) = self
            .engine
            .list_queue_rules()
            .ok()
            .and_then(|rules| rules.into_iter().next())
        {
            s.queue_rule_name = rule.name;
            s.queue_enabled = rule.enabled;
            s.queue_max_concurrent = rule.max_concurrent.max(1);
            s.queue_days_mask = rule.days_mask;
            s.queue_start_hour = (rule.start_minute / 60).min(23);
            s.queue_end_hour = rule.end_minute.div_ceil(60).clamp(1, 24);
            s.queue_shutdown_when_done = rule.shutdown_when_done;
        }

        s.schedule_open = true;
    }

    fn render_toolbar(&mut self, ui: &mut Ui) {
        let dir_layout = match self.state.layout_dir {
            LayoutDir::Ltr => Layout::left_to_right(Align::Center),
            LayoutDir::Rtl => Layout::right_to_left(Align::Center),
        };

        ui.with_layout(dir_layout, |ui| {
            // Brand mark + wordmark
            gravix_logo_mark(ui);
            ui.label(semibold_text("Gravix", 17.0));
            ui.add_space(14.0);

            // Primary solid indigo "+ Add link" button with vector icon
            if icon_label_button(
                ui,
                IconKind::Plus,
                self.catalog.t("toolbar.add_link"),
                Some(ACCENT_PRIMARY),
            )
            .clicked()
            {
                self.open_add_dialog();
            }

            ui.add_space(4.0);

            // Resume also retries failed and expired downloads.
            let sel = self.state.selected_ids();
            ui.add_enabled_ui(!sel.is_empty(), |ui| {
                if icon_label_button(ui, IconKind::Play, self.catalog.t("toolbar.resume"), None)
                    .clicked()
                {
                    for &id in &sel {
                        let _ = self.engine.start_or_resume(id);
                    }
                }
                if icon_label_button(ui, IconKind::Pause, self.catalog.t("toolbar.pause"), None)
                    .clicked()
                {
                    let eng = self.engine.clone();
                    let ids = sel.clone();
                    self.rt.spawn(async move {
                        for id in ids {
                            let _ = eng.pause(id).await;
                        }
                    });
                }
                if icon_label_button(ui, IconKind::Trash, self.catalog.t("toolbar.remove"), None)
                    .clicked()
                {
                    self.state.confirm_remove = Some((sel.clone(), false));
                }
            });

            if icon_label_button(
                ui,
                IconKind::Clock,
                self.catalog.t("toolbar.schedule"),
                None,
            )
            .clicked()
            {
                self.open_schedule_dialog();
            }

            // Right-aligned Security & Settings buttons
            let opp_layout = match self.state.layout_dir {
                LayoutDir::Ltr => Layout::right_to_left(Align::Center),
                LayoutDir::Rtl => Layout::left_to_right(Align::Center),
            };
            ui.with_layout(opp_layout, |ui| {
                if icon_label_button(
                    ui,
                    IconKind::Sliders,
                    self.catalog.t("toolbar.settings"),
                    None,
                )
                .clicked()
                {
                    self.state.settings_open = true;
                }
            });
        });
    }

    fn render_sidebar(&mut self, ui: &mut Ui, all: &[DownloadRecord]) {
        let count_all = all.len();
        let count_active = all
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
        let count_queued = all
            .iter()
            .filter(|d| {
                matches!(
                    d.status,
                    DownloadStatus::Queued | DownloadStatus::Paused | DownloadStatus::Expired
                )
            })
            .count();
        let count_finished = all
            .iter()
            .filter(|d| d.status == DownloadStatus::Completed)
            .count();

        let count_cat = |cat: FileCategory| {
            all.iter()
                .filter(|d| classify_filename(&d.filename) == cat)
                .count()
        };

        ui.add_space(10.0);
        ui.label(
            RichText::new(self.catalog.t("sidebar.status"))
                .small()
                .color(LIGHT_MUTED),
        );
        ui.add_space(4.0);

        for (filter, icon, key, count) in [
            (
                StatusFilter::All,
                IconKind::GridAll,
                "sidebar.status.all",
                count_all,
            ),
            (
                StatusFilter::Active,
                IconKind::BoltActive,
                "sidebar.status.active",
                count_active,
            ),
            (
                StatusFilter::Queued,
                IconKind::QueueBars,
                "sidebar.status.queued",
                count_queued,
            ),
            (
                StatusFilter::Finished,
                IconKind::Check,
                "sidebar.status.finished",
                count_finished,
            ),
        ] {
            let selected = self.state.filter == SidebarFilter::Status(filter);
            if sidebar_nav_row(ui, icon, self.catalog.t(key), count, selected) {
                self.state.filter = SidebarFilter::Status(filter);
            }
        }

        ui.add_space(16.0);
        ui.label(
            RichText::new(self.catalog.t("sidebar.types"))
                .small()
                .color(LIGHT_MUTED),
        );
        ui.add_space(4.0);

        for (cat, icon, key) in [
            (
                FileCategory::Video,
                IconKind::VideoCam,
                "sidebar.types.video",
            ),
            (
                FileCategory::Torrents,
                IconKind::Magnet,
                "sidebar.types.torrents",
            ),
            (
                FileCategory::Archives,
                IconKind::ArchiveBox,
                "sidebar.types.archives",
            ),
            (
                FileCategory::Documents,
                IconKind::DocPage,
                "sidebar.types.documents",
            ),
        ] {
            let selected = self.state.filter == SidebarFilter::Type(cat);
            if sidebar_nav_row(ui, icon, self.catalog.t(key), count_cat(cat), selected) {
                self.state.filter = SidebarFilter::Type(cat);
            }
        }

        // Bottom-pinned "Data allowance today" card matching the mockup.
        // The card gets an explicit rect and a top-down child layout: drawing it
        // straight into a bottom-up layout would stack its rows upside down.
        let allowances: Vec<DataAllowanceRecord> = self
            .engine
            .list_allowances()
            .into_iter()
            .filter(|a| a.limit_bytes > 0)
            .collect();
        let shown = allowances.len().min(3);
        let card_h = 14.0 * 2.0
            + 24.0
            + if shown == 0 {
                18.0
            } else {
                shown as f32 * 40.0
            };
        let bottom_margin = 6.0;
        let avail = ui.available_rect_before_wrap();
        if avail.height() >= card_h + bottom_margin {
            let card_rect = egui::Rect::from_min_max(
                pos2(avail.left(), avail.bottom() - bottom_margin - card_h),
                pos2(avail.right(), avail.bottom() - bottom_margin),
            );
            ui.painter()
                .rect_filled(card_rect, CornerRadius::same(12), ui.visuals().window_fill);
            ui.painter().rect_stroke(
                card_rect,
                CornerRadius::same(12),
                ui.visuals().widgets.noninteractive.bg_stroke,
                egui::StrokeKind::Inside,
            );
            let mut card_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(card_rect.shrink(14.0))
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            {
                ui.label(semibold_text("Data allowance today", 13.5));
                ui.add_space(6.0);

                if allowances.is_empty() {
                    ui.label(
                        RichText::new("No daily limits set")
                            .small()
                            .color(LIGHT_MUTED),
                    );
                } else {
                    for a in allowances.iter().take(3) {
                        let name = self.state.adapter_name(&a.adapter_id);
                        let color = self.state.adapter_color(&a.adapter_id);
                        let frac = (a.used_bytes as f32 / a.limit_bytes as f32).clamp(0.0, 1.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name).size(12.5));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} of {}",
                                        format_bytes(a.used_bytes),
                                        format_bytes(a.limit_bytes)
                                    ))
                                    .size(12.5)
                                    .color(LIGHT_MUTED),
                                );
                            });
                        });
                        ui.add_space(4.0);
                        let (r, _) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
                        ui.painter().rect_filled(
                            r,
                            CornerRadius::same(2),
                            ui.visuals().faint_bg_color,
                        );
                        if frac > 0.0 {
                            let fill = egui::Rect::from_min_max(
                                r.min,
                                pos2(r.left() + r.width() * frac, r.bottom()),
                            );
                            ui.painter().rect_filled(fill, CornerRadius::same(2), color);
                        }
                        ui.add_space(10.0);
                    }
                }
            }
        }
    }

    fn render_network_cards(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(semibold_text(self.catalog.t("networks.heading"), 17.5));
                ui.label(
                    RichText::new(
                        "Every connection gets its own streams. Speeds shown are measured, not estimated.",
                    )
                    .small()
                    .color(LIGHT_MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_label_button(ui, IconKind::Refresh, "Re-check connections", None).clicked()
                {
                    self.trigger_recheck_connections();
                }
            });
        });

        if self.all_networks_switched_off() {
            ui.add_space(6.0);
            egui::Frame::NONE
                .fill(WARN_BG)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "All networks are switched off, so downloads won't start. Turn one on to continue.",
                        )
                        .small()
                        .color(WARN_TEXT),
                    );
                });
        }

        ui.add_space(10.0);

        let visible = self.state.displayable_adapter_indices();
        if visible.is_empty() {
            let empty_frame = egui::Frame::NONE
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(16));
            empty_frame.show(ui, |ui| {
                ui.label(self.catalog.t("networks.empty"));
            });
            return;
        }

        let mut toggle_events = Vec::new();
        // Cards share the row width equally (like the mockup); below the minimum
        // width they keep their size and the row scrolls horizontally.
        let gap = 14.0;
        let n = visible.len() as f32;
        // Capped so one or two networks don't stretch into banner-wide cards.
        let card_w = ((ui.available_width() - gap * (n - 1.0)) / n).clamp(232.0, 380.0);
        let any_advice = visible
            .iter()
            .any(|&i| health_advisory(self.state.adapters[i].info.health).is_some());
        let card_h = if any_advice { 222.0 } else { 186.0 };

        ScrollArea::horizontal()
            .id_salt("network_cards_scroll")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &idx in &visible {
                        let errors = self
                            .state
                            .session_errors_for(&self.state.adapters[idx].info.id);
                        let card = &mut self.state.adapters[idx];
                        let hist: Vec<u64> = card.speed_history.iter().copied().collect();
                        let act = network_card(
                            ui,
                            vec2(card_w, card_h),
                            &card.info.id,
                            &card.custom_name,
                            card.info.kind,
                            card.color,
                            card.info.health,
                            card.live_speed_bps,
                            card.peak_speed_bps,
                            &hist,
                            card.rtt_ms,
                            errors,
                            card.enabled,
                            &mut card.rename_buf,
                        );
                        if let Some(enabled) = act.toggled {
                            card.enabled = enabled;
                            toggle_events.push((card.info.id.clone(), enabled));
                        }
                        if let Some(new_name) = act.renamed {
                            card.custom_name = new_name;
                        }
                        if let Some(new_color) = act.recolored {
                            card.color = new_color;
                        }
                    }
                });
            });

        if !toggle_events.is_empty() {
            self.sync_engine_connectors();
            for (adapter_id, enabled) in toggle_events {
                self.engine.set_adapter_enabled_all(&adapter_id, enabled);
            }
        }
    }

    fn render_download_list(&mut self, ui: &mut Ui, downloads: &[DownloadRecord]) {
        let section_title = match self.state.filter {
            SidebarFilter::Status(StatusFilter::All) => "All downloads",
            SidebarFilter::Status(StatusFilter::Active) => "Active downloads",
            SidebarFilter::Status(StatusFilter::Queued) => "Queued downloads",
            SidebarFilter::Status(StatusFilter::Finished) => "Finished downloads",
            SidebarFilter::Type(FileCategory::Video) => "Video downloads",
            SidebarFilter::Type(FileCategory::Torrents) => "Torrent downloads",
            SidebarFilter::Type(FileCategory::Archives) => "Archive downloads",
            SidebarFilter::Type(FileCategory::Documents) => "Document downloads",
            SidebarFilter::Type(FileCategory::Other) => "Downloads",
        };

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(semibold_text(section_title, 17.5));
                let noun = if downloads.len() == 1 {
                    "download"
                } else {
                    "downloads"
                };
                ui.label(
                    RichText::new(format!("{} {noun}", downloads.len()))
                        .small()
                        .color(LIGHT_MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_label_button(
                    ui,
                    IconKind::SortArrows,
                    self.state.sort_order.label(),
                    None,
                )
                .clicked()
                {
                    self.state.sort_order = self.state.sort_order.next();
                }
            });
        });

        ui.add_space(10.0);

        if downloads.is_empty() {
            let empty_frame = egui::Frame::NONE
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(32));
            empty_frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(self.catalog.t("downloads.empty.title"))
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(self.catalog.t("downloads.empty.subtitle"))
                            .color(LIGHT_MUTED),
                    );
                });
            });
            return;
        }

        let outer_frame = egui::Frame::NONE
            .fill(ui.visuals().window_fill)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(0));

        outer_frame.show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("downloads_list_scroll")
                .show(ui, |ui| {
                    for (idx, d) in downloads.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        self.render_download_row(ui, d);
                    }
                });
        });
    }

    fn render_download_row(&mut self, ui: &mut Ui, d: &DownloadRecord) {
        let is_selected =
            self.state.selected_download == Some(d.id) || self.state.checked.contains(&d.id);
        let is_active = d.status == DownloadStatus::Downloading;
        let speed = self.state.live_speeds.get(&d.id).copied().unwrap_or(0);
        let pct = match d.total_size {
            Some(t) if t > 0 => (d.downloaded_bytes as f32 / t as f32).clamp(0.0, 1.0),
            _ if d.status == DownloadStatus::Completed => 1.0,
            _ => 0.0,
        };

        let contribs = self.contributions_for(d.id).to_vec();
        let denom = d.total_size.unwrap_or(d.downloaded_bytes).max(1) as f32;
        let segments: Vec<ProgressSegment> = contribs
            .iter()
            .filter(|c| c.bytes_downloaded > 0)
            .map(|c| ProgressSegment {
                adapter_name: self.state.adapter_name(&c.adapter_id),
                color: self.state.adapter_color(&c.adapter_id),
                fraction: (c.bytes_downloaded as f32 / denom).clamp(0.0, 1.0),
            })
            .collect();

        let rejected_adapters: Vec<String> = contribs
            .iter()
            .filter(|c| c.status_note.as_deref() == Some(HOST_REJECTED_NOTE))
            .map(|c| self.state.adapter_name(&c.adapter_id))
            .collect();

        let row_bg = if is_selected {
            if ui.visuals().dark_mode {
                ui.visuals().selection.bg_fill
            } else {
                LIGHT_ROW_SEL
            }
        } else {
            Color32::TRANSPARENT
        };

        let row_frame = egui::Frame::NONE
            .fill(row_bg)
            .inner_margin(Margin::symmetric(16, 12));

        // Register the row's click area *before* its contents so the buttons inside
        // (the "more" menu) sit on top and receive their own clicks. The row height
        // isn't known yet, so reuse last frame's measurement.
        let row_id = ui.id().with(("download_row", d.id));
        let row_h = ui.ctx().data(|m| m.get_temp::<f32>(row_id)).unwrap_or(70.0);
        let row_rect =
            egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), row_h));
        let resp = ui.interact(row_rect, row_id, Sense::click());
        // Attach the right-click menu now: `context_menu` re-registers the row's
        // interaction, and doing that after the contents would cover their buttons.
        resp.context_menu(|ui| {
            self.render_row_context_menu(ui, d);
        });

        let row_resp = row_frame
            .show(ui, |ui| {
                let total_w = ui.available_width();
                let left_w = (total_w * 0.30).clamp(190.0, 310.0);
                let right_w = 136.0;
                let mid_w = (total_w - left_w - right_w - 28.0).max(160.0);

                ui.horizontal(|ui| {
                    // Left column: file category icon + filename + host & adapter dots
                    ui.allocate_ui_with_layout(
                        vec2(left_w, 46.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            // Fixed column width so every row's columns line up.
                            ui.set_min_width(left_w);
                            ui.set_max_width(left_w);
                            category_icon_box(ui, classify_filename(&d.filename));
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.add(
                                    egui::Label::new(semibold_text(&d.filename, 13.8)).truncate(),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.label(
                                        RichText::new(extract_host(&d.url))
                                            .small()
                                            .color(LIGHT_MUTED),
                                    );
                                    for seg in segments.iter().take(3) {
                                        let (r, _) =
                                            ui.allocate_exact_size(vec2(6.0, 12.0), Sense::hover());
                                        ui.painter()
                                            .circle_filled(r.center(), 2.8_f32, seg.color);
                                        ui.label(
                                            RichText::new(&seg.adapter_name)
                                                .small()
                                                .color(LIGHT_MUTED),
                                        );
                                    }
                                    if self.engine.is_pq_tls_negotiated(d.id) {
                                        ui.label(
                                            RichText::new("PQ-TLS")
                                                .size(10.0)
                                                .color(Color32::from_rgb(15, 157, 138)),
                                        )
                                        .on_hover_text(
                                            "Protected by Post-Quantum Hybrid TLS 1.3 (X25519MLKEM768)",
                                        );
                                    } else if d.filename.ends_with(".gxenc") {
                                        ui.label(
                                            RichText::new("PQ-Encrypted")
                                                .size(10.0)
                                                .color(ACCENT_PRIMARY),
                                        )
                                        .on_hover_text(
                                            "Encrypted at rest with X25519 + ML-KEM-768 + ChaCha20-Poly1305",
                                        );
                                    }
                                });
                            });
                        },
                    );

                    ui.add_space(8.0);

                    // Middle column: percent + size + pill-tick progress bar + host-rejection pill
                    ui.allocate_ui_with_layout(
                        vec2(mid_w, 46.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_width(mid_w);
                            ui.set_max_width(mid_w);
                            ui.horizontal(|ui| {
                                ui.label(semibold_text(format!("{:.0}%", pct * 100.0), 13.5));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let total_str = d
                                        .total_size
                                        .map(format_bytes)
                                        .unwrap_or_else(|| "?".to_string());
                                    ui.label(
                                        RichText::new(format!(
                                            "{} of {}",
                                            format_bytes(d.downloaded_bytes),
                                            total_str
                                        ))
                                        .small()
                                        .color(LIGHT_MUTED),
                                    );
                                });
                            });

                            ui.add_space(3.0);
                            pill_tick_progress_bar(ui, pct, &segments, is_active, &d.filename);

                            if !rejected_adapters.is_empty() {
                                ui.add_space(5.0);
                                let badge = egui::Frame::NONE
                                    .fill(WARN_BG)
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(8, 3));
                                badge.show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.horizontal(|ui| {
                                    let (ir, _) =
                                        ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                                    let st = Stroke::new(1.3_f32, WARN_TEXT);
                                    ui.painter().circle_stroke(ir.center(), 5.5_f32, st);
                                    ui.painter().line_segment(
                                        [
                                            pos2(ir.center().x, ir.center().y - 0.5),
                                            pos2(ir.center().x, ir.center().y + 3.0),
                                        ],
                                        st,
                                    );
                                    ui.painter().circle_filled(
                                        pos2(ir.center().x, ir.center().y - 2.8),
                                        0.9_f32,
                                        WARN_TEXT,
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "{} is not accepted by this host",
                                            rejected_adapters.join(", ")
                                        ))
                                        .small()
                                        .color(WARN_TEXT),
                                    );
                                    });
                                });
                            } else if let Some(err) = &d.error_message {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(err)
                                            .small()
                                            .color(Color32::from_rgb(220, 38, 38)),
                                    )
                                    .truncate(),
                                );
                            }
                        },
                    );

                    ui.add_space(8.0);

                    // Right column: speed + ETA + context menu button
                    ui.allocate_ui_with_layout(
                        vec2(right_w, 46.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            // Frameless "more" button; the dots are painted because the
                            // UI fonts don't include the U+22EF glyph.
                            // Unique id scope: egui gives sibling child layouts the
                            // same id, which made this button's id collide with a
                            // widget in the middle column and swallowed its clicks.
                            let more = ui
                                .push_id(("row_more", d.id), |ui| {
                                    let v = &mut ui.style_mut().visuals.widgets;
                                    v.inactive.bg_stroke = Stroke::NONE;
                                    v.inactive.weak_bg_fill = Color32::TRANSPARENT;
                                    v.inactive.bg_fill = Color32::TRANSPARENT;
                                    v.hovered.bg_stroke = Stroke::NONE;
                                    v.open.bg_stroke = Stroke::NONE;
                                    ui.menu_button("     ", |ui| {
                                        self.render_row_context_menu(ui, d);
                                    })
                                })
                                .inner;
                            let c = more.response.rect.center();
                            for dx in [-5.0_f32, 0.0, 5.0] {
                                ui.painter().circle_filled(
                                    pos2(c.x + dx, c.y),
                                    1.6_f32,
                                    ui.visuals().text_color(),
                                );
                            }
                            more.response.on_hover_text("More actions");

                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.with_layout(Layout::top_down(Align::Max), |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.label(semibold_text(format_speed(speed), 15.0));
                                    ui.label(
                                        RichText::new(format_eta(
                                            d.downloaded_bytes,
                                            d.total_size,
                                            speed,
                                        ))
                                        .small()
                                        .color(LIGHT_MUTED),
                                    );
                                });
                            });
                        },
                    );
                });
            })
            .response;
        let measured_h = row_resp.rect.height();
        ui.ctx().data_mut(|m| m.insert_temp(row_id, measured_h));

        if resp.clicked() {
            if ui.input(|i| i.modifiers.command) {
                // Ctrl/Cmd+click toggles a row in the bulk selection.
                if !self.state.checked.remove(&d.id) {
                    self.state.checked.insert(d.id);
                }
            } else {
                self.state.checked.clear();
                self.state.selected_download = Some(d.id);
            }
        }
        if resp.double_clicked() {
            self.state.selected_download = Some(d.id);
            self.state.progress_window_id = Some(d.id);
        }
    }

    fn render_row_context_menu(&mut self, ui: &mut Ui, d: &DownloadRecord) {
        if ui.button(self.catalog.t("context.resume")).clicked() {
            let _ = self.engine.start_or_resume(d.id);
            ui.close_menu();
        }
        if ui.button(self.catalog.t("context.pause")).clicked() {
            let eng = self.engine.clone();
            let id = d.id;
            self.rt.spawn(async move {
                let _ = eng.pause(id).await;
            });
            ui.close_menu();
        }
        if ui.button(self.catalog.t("context.details")).clicked() {
            self.state.progress_window_id = Some(d.id);
            ui.close_menu();
        }
        if ui.button(self.catalog.t("context.replace_url")).clicked() {
            self.state.replace_dialog.open = true;
            self.state.replace_dialog.target_id = Some(d.id);
            self.state.replace_dialog.new_url = d.url.clone();
            self.state.replace_dialog.error = None;
            ui.close_menu();
        }
        ui.separator();
        if ui.button(self.catalog.t("context.remove")).clicked() {
            self.state.confirm_remove = Some((vec![d.id], false));
            ui.close_menu();
        }
        if ui.button(self.catalog.t("context.remove_files")).clicked() {
            self.state.confirm_remove = Some((vec![d.id], true));
            ui.close_menu();
        }
    }

    fn render_status_bar(&mut self, ui: &mut Ui) {
        let total_speed: u64 = self.state.live_speeds.values().copied().sum();
        let active_nets = self
            .state
            .adapters
            .iter()
            .filter(|a| a.enabled && a.info.health.is_schedulable())
            .count();
        let total_nets = self.state.displayable_adapter_indices().len();

        ui.horizontal(|ui| {
            ui.label(RichText::new("Total speed").small().color(LIGHT_MUTED));
            ui.label(RichText::new(format_speed(total_speed)).small().strong());
            ui.label(RichText::new("measured").small().color(LIGHT_MUTED));

            ui.add_space(12.0);
            ui.label(RichText::new("Active networks").small().color(LIGHT_MUTED));
            ui.label(
                RichText::new(format!("{active_nets} of {total_nets}"))
                    .small()
                    .strong(),
            );

            ui.add_space(12.0);
            let mode_label = if self.state.slow_mode {
                self.catalog.t("statusbar.mode.slow")
            } else {
                self.catalog.t("statusbar.mode.normal")
            };
            let mode_btn =
                egui::Button::new(RichText::new(format!("Speed mode  {mode_label}")).small())
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(CornerRadius::same(12));
            if ui.add(mode_btn).clicked() {
                self.state.slow_mode = !self.state.slow_mode;
                self.engine.set_slow_mode(
                    self.state.slow_mode,
                    Some(self.state.slow_mode_cap_kbps * 1024),
                );
            }

            ui.add_space(12.0);
            let remaining_str = match self.engine.remaining_allowance_today() {
                Some(bytes) => format_bytes(bytes),
                None => "Unlimited".to_string(),
            };
            ui.label(RichText::new("Data left today").small().color(LIGHT_MUTED));
            ui.label(RichText::new(remaining_str).small().strong());

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("Gravix {}", env!("CARGO_PKG_VERSION")))
                        .small()
                        .color(LIGHT_MUTED),
                );
                ui.add_space(10.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(self.catalog.t("settings.report_problem"))
                                .small()
                                .color(LIGHT_MUTED),
                        )
                        .frame(false),
                    )
                    .clicked()
                {
                    self.state.report_text = self.state.build_diagnostic_report();
                    self.state.report_dialog_open = true;
                }
                let (flag_r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                paint_icon(ui.painter(), flag_r, IconKind::Flag, LIGHT_MUTED);
            });
        });
    }

    fn render_progress_window(&mut self, ctx: &Context) {
        let Some(id) = self.state.progress_window_id else {
            return;
        };
        let Some(d) = self.snapshot.downloads.iter().find(|d| d.id == id).cloned() else {
            self.state.progress_window_id = None;
            return;
        };

        let mut open = true;
        egui::Window::new(format!("Progress — {}", d.filename))
            .open(&mut open)
            .default_width(640.0)
            .default_height(420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for (tab, key) in [
                        (ProgressTab::Overview, "progress.tab.overview"),
                        (ProgressTab::PerNetwork, "progress.tab.per_network"),
                        (ProgressTab::ChunksMap, "progress.tab.chunks"),
                        (ProgressTab::Files, "progress.tab.files"),
                        (ProgressTab::Log, "progress.tab.log"),
                    ] {
                        if ui
                            .selectable_label(self.state.progress_tab == tab, self.catalog.t(key))
                            .clicked()
                        {
                            self.state.progress_tab = tab;
                        }
                    }
                });
                ui.separator();

                match self.state.progress_tab {
                    ProgressTab::Overview => {
                        let speed = self.state.live_speeds.get(&id).copied().unwrap_or(0);
                        let pct = match d.total_size {
                            Some(t) if t > 0 => {
                                (d.downloaded_bytes as f32 / t as f32).clamp(0.0, 1.0)
                            }
                            _ => 0.0,
                        };
                        let contribs = self.contributions_for(id).to_vec();
                        let denom = d.total_size.unwrap_or(d.downloaded_bytes).max(1) as f32;
                        let segments: Vec<ProgressSegment> = contribs
                            .iter()
                            .filter(|c| c.bytes_downloaded > 0)
                            .map(|c| ProgressSegment {
                                adapter_name: self.state.adapter_name(&c.adapter_id),
                                color: self.state.adapter_color(&c.adapter_id),
                                fraction: (c.bytes_downloaded as f32 / denom).clamp(0.0, 1.0),
                            })
                            .collect();

                        pill_tick_progress_bar(
                            ui,
                            pct,
                            &segments,
                            d.status == DownloadStatus::Downloading,
                            &d.filename,
                        );
                        ui.add_space(10.0);
                        egui::Grid::new("overview_grid")
                            .num_columns(2)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                ui.label("Status:");
                                ui.strong(d.status.as_str());
                                ui.end_row();
                                ui.label("URL:");
                                ui.label(redact_url(&d.url));
                                ui.end_row();
                                ui.label("Save path:");
                                ui.label(d.target_path().display().to_string());
                                ui.end_row();
                                ui.label("Downloaded:");
                                ui.label(format!(
                                    "{} of {}",
                                    format_bytes(d.downloaded_bytes),
                                    d.total_size.map(format_bytes).unwrap_or_else(|| "?".into())
                                ));
                                ui.end_row();
                                ui.label("Speed / ETA:");
                                ui.label(format!(
                                    "{} — {}",
                                    format_speed(speed),
                                    format_eta(d.downloaded_bytes, d.total_size, speed)
                                ));
                                ui.end_row();
                                ui.label("ETag:");
                                ui.label(d.etag.as_deref().unwrap_or("—"));
                                ui.end_row();
                            });
                    }
                    ProgressTab::PerNetwork => {
                        let contribs = self.contributions_for(id).to_vec();
                        if contribs.is_empty() {
                            ui.label("No per-network statistics recorded yet.");
                        } else {
                            let total_bytes: u64 =
                                contribs.iter().map(|c| c.bytes_downloaded).sum();
                            egui::Grid::new("per_net_grid")
                                .striped(true)
                                .num_columns(6)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong("Network");
                                    ui.strong("Bytes");
                                    ui.strong("Share");
                                    ui.strong("Avg speed");
                                    ui.strong("Errors");
                                    ui.strong("Note");
                                    ui.end_row();
                                    for c in contribs {
                                        let share = if total_bytes > 0 {
                                            (c.bytes_downloaded as f64 / total_bytes as f64) * 100.0
                                        } else {
                                            0.0
                                        };
                                        ui.horizontal(|ui| {
                                            let (r, _) = ui.allocate_exact_size(
                                                vec2(10.0, 10.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                r.center(),
                                                4.0_f32,
                                                self.state.adapter_color(&c.adapter_id),
                                            );
                                            ui.label(self.state.adapter_name(&c.adapter_id));
                                        });
                                        ui.label(format_bytes(c.bytes_downloaded));
                                        ui.label(format!("{share:.1}%"));
                                        ui.label(format_speed(c.avg_speed_bps));
                                        ui.label(c.error_count.to_string());
                                        ui.label(c.status_note.as_deref().unwrap_or("—"));
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    ProgressTab::ChunksMap => {
                        let cells = self.build_chunks_map(&d);
                        ScrollArea::vertical().show(ui, |ui| {
                            chunks_map_grid(ui, &cells);
                        });
                    }
                    ProgressTab::Files => {
                        ui.label(format!(
                            "1 file: {} ({})",
                            d.filename,
                            d.total_size
                                .map(format_bytes)
                                .unwrap_or_else(|| "size unknown".into())
                        ));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Multi-file selection is enabled for BitTorrent downloads (M7).",
                            )
                            .color(LIGHT_MUTED),
                        );
                    }
                    ProgressTab::Log => {
                        ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                            if let Some(items) = self.state.logs.get(&id) {
                                for item in items {
                                    ui.label(format!(
                                        "[{}] {:?}: {}",
                                        item.timestamp.format("%H:%M:%S"),
                                        item.level,
                                        item.message
                                    ));
                                }
                            } else {
                                ui.label("No log entries for this download yet.");
                            }
                        });
                    }
                }
            });

        if !open {
            self.state.progress_window_id = None;
        }
    }

    fn build_chunks_map(&self, d: &DownloadRecord) -> Vec<(usize, Option<Color32>)> {
        let Some(total) = d.total_size else {
            return Vec::new();
        };
        if total == 0 {
            return Vec::new();
        }
        let sidecar = match &self.snapshot.sidecar {
            Some((id, sc)) if *id == d.id => sc.as_ref(),
            _ => None,
        };
        if let Some(sc) = sidecar {
            let chunk_sz = sc.chunk_size.max(1);
            let count = total.div_ceil(chunk_sz) as usize;
            let mut cells = Vec::with_capacity(count);
            for i in 0..count {
                let start = i as u64 * chunk_sz;
                let end = (start + chunk_sz - 1).min(total - 1);
                let color = sc
                    .completed_spans
                    .iter()
                    .find(|s| s.start <= start && s.end_inclusive >= end)
                    .map(|s| self.state.adapter_color(&s.adapter_id));
                cells.push((i, color));
            }
            cells
        } else if d.status == DownloadStatus::Completed {
            let col = self.state.adapter_color("default");
            (0..32).map(|i| (i, Some(col))).collect()
        } else {
            Vec::new()
        }
    }

    fn render_dialogs(&mut self, ctx: &Context) {
        if self.state.add_dialog.open {
            let has_queue_rule = self
                .engine
                .list_queue_rules()
                .map(|rules| rules.iter().any(|r| r.enabled))
                .unwrap_or(false);
            let mut open = true;
            egui::Window::new(self.catalog.t("dialog.add.title"))
                .open(&mut open)
                .collapsible(false)
                .default_width(480.0)
                .show(ctx, |ui| {
                    egui::Grid::new("add_dl_grid")
                        .num_columns(2)
                        .spacing([10.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(self.catalog.t("dialog.add.url"));
                            ui.text_edit_singleline(&mut self.state.add_dialog.url);
                            ui.end_row();

                            ui.label(self.catalog.t("dialog.add.save_folder"));
                            ui.text_edit_singleline(&mut self.state.add_dialog.save_folder);
                            ui.end_row();

                            // There is one download queue (driven by Schedule), so this
                            // chooses between starting now and waiting in that queue.
                            ui.label(self.catalog.t("dialog.add.queue"));
                            ui.horizontal(|ui| {
                                ui.radio_value(
                                    &mut self.state.add_dialog.start_now,
                                    true,
                                    "Start now",
                                );
                                ui.radio_value(
                                    &mut self.state.add_dialog.start_now,
                                    false,
                                    "Add to queue",
                                );
                            });
                            ui.end_row();

                            ui.label(self.catalog.t("dialog.add.streams"));
                            ui.horizontal(|ui| {
                                ui.checkbox(
                                    &mut self.state.add_dialog.streams_auto,
                                    self.catalog.t("dialog.add.streams_auto"),
                                );
                                if !self.state.add_dialog.streams_auto {
                                    ui.add(
                                        egui::DragValue::new(
                                            &mut self.state.add_dialog.streams_fixed,
                                        )
                                        .range(1..=MAX_STREAMS_PER_NETWORK),
                                    );
                                }
                            });
                            ui.end_row();

                            ui.label(self.catalog.t("dialog.add.sha256"));
                            ui.text_edit_singleline(&mut self.state.add_dialog.expected_sha256);
                            ui.end_row();
                        });

                    if !self.state.add_dialog.start_now && !has_queue_rule {
                        ui.label(
                            RichText::new(
                                "No queue schedule is set, so this download waits until you press Resume or set one in Schedule.",
                            )
                            .small()
                            .color(LIGHT_MUTED),
                        );
                    }

                    // Networks: only usable ones can be chosen; the choice is sent with
                    // the download so it only ever uses these networks.
                    let usable_ids: Vec<String> = self
                        .state
                        .adapters
                        .iter()
                        .filter(|a| a.info.health.is_schedulable())
                        .map(|a| a.info.id.clone())
                        .collect();
                    ui.add_space(6.0);
                    ui.label(RichText::new(self.catalog.t("dialog.add.networks")).strong());
                    if usable_ids.is_empty() {
                        ui.label(
                            RichText::new(
                                "No usable network detected; Windows will choose the connection.",
                            )
                            .small()
                            .color(LIGHT_MUTED),
                        );
                    }
                    for idx in self.state.displayable_adapter_indices() {
                        let a = &self.state.adapters[idx];
                        let usable = a.info.health.is_schedulable();
                        let label = format!("{} ({})", a.custom_name, a.info.health.label());
                        let default_on = a.enabled && usable;
                        let entry = self
                            .state
                            .add_dialog
                            .selected_adapters
                            .entry(a.info.id.clone())
                            .or_insert(default_on);
                        if !usable {
                            *entry = false;
                        }
                        ui.add_enabled(usable, egui::Checkbox::new(entry, label))
                            .on_disabled_hover_text("This network can't be used right now.");
                    }

                    if let Some(err) = &self.state.add_dialog.error {
                        ui.colored_label(Color32::from_rgb(220, 38, 38), err);
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let submitting = self.state.add_dialog.submitting;
                        let start_label = if submitting {
                            "Adding…"
                        } else if self.state.add_dialog.start_now {
                            self.catalog.t("dialog.add.start")
                        } else {
                            "Add to queue"
                        };
                        let start_btn = egui::Button::new(
                            RichText::new(start_label).color(Color32::WHITE).strong(),
                        )
                        .fill(ACCENT_PRIMARY)
                        .stroke(Stroke::NONE);
                        if ui.add_enabled(!submitting, start_btn).clicked() {
                            let dlg = &self.state.add_dialog;
                            let chosen: Vec<String> = usable_ids
                                .iter()
                                .filter(|id| dlg.selected_adapters.get(*id).copied().unwrap_or(false))
                                .cloned()
                                .collect();
                            if !usable_ids.is_empty() && chosen.is_empty() {
                                self.state.add_dialog.error =
                                    Some("Choose at least one network.".to_string());
                            } else {
                                let req = AddDownloadRequest {
                                    url: dlg.url.trim().to_string(),
                                    save_dir: PathBuf::from(dlg.save_folder.trim()),
                                    filename: None,
                                    expected_sha256: Some(dlg.expected_sha256.trim().to_string())
                                        .filter(|s| !s.is_empty()),
                                    auto_start: dlg.start_now,
                                    streams: if dlg.streams_auto {
                                        None
                                    } else {
                                        Some(dlg.streams_fixed.max(1))
                                    },
                                    // No usable network detected: no restriction, the OS
                                    // default route is used.
                                    adapters: if usable_ids.is_empty() {
                                        None
                                    } else {
                                        Some(chosen)
                                    },
                                };
                                // Run off the UI thread; the result comes back through
                                // `add_result_rx` and is handled in `drain_events`.
                                self.state.add_dialog.submitting = true;
                                self.state.add_dialog.error = None;
                                let eng = self.engine.clone();
                                let tx = self.add_result_tx.clone();
                                let repaint = ctx.clone();
                                self.rt.spawn(async move {
                                    let res = eng
                                        .add_download(req)
                                        .await
                                        .map(|_| ())
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(res);
                                    repaint.request_repaint();
                                });
                            }
                        }
                        if ui.button(self.catalog.t("dialog.add.cancel")).clicked() {
                            self.state.add_dialog.open = false;
                        }
                    });
                });
            if !open {
                self.state.add_dialog.open = false;
            }
        }

        if let Some((ids, delete_files)) = self.state.confirm_remove.clone() {
            let names: Vec<String> = self
                .snapshot
                .downloads
                .iter()
                .filter(|d| ids.contains(&d.id))
                .map(|d| d.filename.clone())
                .collect();
            let name = match names.len() {
                0 => None,
                1 => Some(format!("\u{201c}{}\u{201d}", names[0])),
                n => Some(format!("{n} downloads")),
            };
            match name {
                // Already gone (removed elsewhere): nothing to confirm.
                None => self.state.confirm_remove = None,
                Some(name) => {
                    let mut open = true;
                    let mut decided: Option<bool> = None;
                    egui::Window::new("Remove download?")
                        .open(&mut open)
                        .collapsible(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                        .show(ctx, |ui| {
                            ui.label(format!("Remove {name} from the list?"));
                            if delete_files {
                                ui.colored_label(
                                    Color32::from_rgb(220, 38, 38),
                                    "The downloaded file will be deleted from disk. This can't be undone.",
                                );
                            } else {
                                ui.label(
                                    RichText::new("The downloaded file stays on disk.")
                                        .small()
                                        .color(LIGHT_MUTED),
                                );
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                let label = if delete_files {
                                    "Remove and delete file"
                                } else {
                                    "Remove"
                                };
                                if ui.button(label).clicked()
                                    || ui.input(|i| i.key_pressed(Key::Enter))
                                {
                                    decided = Some(true);
                                }
                                if ui.button("Cancel").clicked() {
                                    decided = Some(false);
                                }
                            });
                        });
                    if !open {
                        decided = Some(false);
                    }
                    if let Some(confirmed) = decided {
                        self.state.confirm_remove = None;
                        if confirmed {
                            let eng = self.engine.clone();
                            self.rt.spawn(async move {
                                for id in ids {
                                    let _ = eng.remove(id, delete_files).await;
                                }
                            });
                        }
                    }
                }
            }
        }

        if self.state.replace_dialog.open {
            let mut open = true;
            egui::Window::new("Replace expired URL")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label("Paste a fresh URL to resume without losing downloaded chunks:");
                    ui.text_edit_singleline(&mut self.state.replace_dialog.new_url);
                    if let Some(err) = &self.state.replace_dialog.error {
                        ui.colored_label(Color32::from_rgb(220, 38, 38), err);
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Update and resume").clicked() {
                            if let Some(id) = self.state.replace_dialog.target_id {
                                let new_url = self.state.replace_dialog.new_url.trim().to_string();
                                match self.engine.replace_url(id, new_url) {
                                    Ok(_) => {
                                        self.snapshot.dirty = true;
                                        let _ = self.engine.start_or_resume(id);
                                        self.state.replace_dialog.open = false;
                                    }
                                    Err(e) => {
                                        self.state.replace_dialog.error = Some(e.to_string());
                                    }
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.state.replace_dialog.open = false;
                        }
                    });
                });
            if !open {
                self.state.replace_dialog.open = false;
            }
        }

        if self.state.settings_open {
            let mut open = true;
            egui::Window::new(self.catalog.t("settings.title"))
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(RichText::new(self.catalog.t("settings.theme")).strong());
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.state.theme,
                            ThemeMode::Light,
                            self.catalog.t("settings.theme.light"),
                        );
                        ui.selectable_value(
                            &mut self.state.theme,
                            ThemeMode::Dark,
                            self.catalog.t("settings.theme.dark"),
                        );
                        ui.selectable_value(
                            &mut self.state.theme,
                            ThemeMode::HighContrast,
                            self.catalog.t("settings.theme.high_contrast"),
                        );
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new(self.catalog.t("settings.layout_dir")).strong());
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.state.layout_dir,
                            LayoutDir::Ltr,
                            "Left-to-right (LTR)",
                        );
                        ui.selectable_value(
                            &mut self.state.layout_dir,
                            LayoutDir::Rtl,
                            "Right-to-left (RTL)",
                        );
                    });
                    ui.add_space(12.0);
                    ui.label(RichText::new("Download speed").strong());
                    ui.label("Most connections per network");
                    ui.scope(|ui| {
                        ui.spacing_mut().slider_width = 240.0;
                        // The theme's inactive fill is transparent, which hides the rail.
                        let rail = ui.visuals().widgets.noninteractive.bg_stroke.color;
                        ui.visuals_mut().widgets.inactive.bg_fill = rail;
                        let mut max = self.engine.max_streams_per_network();
                        if ui
                            .add(
                                egui::Slider::new(&mut max, 1..=MAX_STREAMS_PER_NETWORK)
                                    .trailing_fill(true),
                            )
                            .changed()
                        {
                            self.engine.set_max_streams_per_network(max);
                        }
                    });
                    ui.label(
                        RichText::new(
                            "Each download starts with up to 8 connections per network and \
                             adds more while that makes it faster. If a server refuses extra \
                             connections, Gravix uses fewer and tries again every 10 seconds. \
                             Applies to downloads started or resumed after a change.",
                        )
                        .small()
                        .color(LIGHT_MUTED),
                    );
                    let cap_note = match self.engine.global_cap_bps() {
                        None => "No speed limit is set: downloads run at full speed. You can \
                                 set one in Schedule."
                            .to_string(),
                        Some(bps) => {
                            format!("Speed limit: {}. Change it in Schedule.", format_speed(bps))
                        }
                    };
                    ui.label(RichText::new(cap_note).small().color(LIGHT_MUTED));
                    ui.add_space(12.0);
                    ui.label(RichText::new("Security").strong());
                    if ui
                        .button("Security & encryption…")
                        .on_hover_text(PQ_SUITE_LABEL)
                        .clicked()
                    {
                        self.state.security_open = true;
                    }
                    ui.add_space(12.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .button(self.catalog.t("settings.report_problem"))
                            .clicked()
                        {
                            self.state.report_text = self.state.build_diagnostic_report();
                            self.state.report_dialog_open = true;
                        }
                        if ui.button(self.catalog.t("settings.close")).clicked() {
                            self.state.settings_open = false;
                        }
                    });
                });
            if !open {
                self.state.settings_open = false;
            }
        }

        // Security & Quantum-Hybrid Encryption dialog
        if self.state.security_open {
            let mut open = true;
            egui::Window::new("Security & Quantum-Hybrid Encryption")
                .open(&mut open)
                .collapsible(false)
                .default_width(530.0)
                .show(ctx, |ui| {
                    ui.label(semibold_text("Post-quantum hybrid cryptographic suite", 14.0));
                    ui.label(RichText::new(PQ_SUITE_LABEL).small().color(LIGHT_MUTED));
                    ui.add_space(6.0);

                    let fp = self.engine.vault_fingerprint();
                    ui.horizontal(|ui| {
                        ui.label("Local vault key fingerprint:");
                        ui.monospace(&fp);
                        if ui.small_button("Copy").clicked() {
                            ctx.copy_text(fp);
                        }
                    });

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);

                    let mut policy = self.engine.security_policy();
                    let mut changed = false;

                    ui.horizontal(|ui| {
                        if pill_toggle(ui, &mut policy.enable_pq_hybrid_tls, "Toggle PQ-Hybrid TLS")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.label(semibold_text(
                                "Post-Quantum Hybrid TLS 1.3 (X25519MLKEM768)",
                                13.0,
                            ));
                            ui.label(
                                RichText::new(
                                    "Protects HTTPS downloads against harvest-now-decrypt-later quantum attacks, with automatic classical ECDHE fallback.",
                                )
                                .small()
                                .color(LIGHT_MUTED),
                            );
                        });
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if pill_toggle(
                            ui,
                            &mut policy.block_https_downgrade,
                            "Toggle HTTPS downgrade protection",
                        )
                        .changed()
                        {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.label(semibold_text(
                                "Block HTTPS-to-HTTP redirect downgrades",
                                13.0,
                            ));
                            ui.label(
                                RichText::new(
                                    "Aborts insecure scheme downgrades and strips Authorization/Cookie headers on cross-origin redirects.",
                                )
                                .small()
                                .color(LIGHT_MUTED),
                            );
                        });
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if pill_toggle(ui, &mut policy.https_only, "Toggle HTTPS-only mode")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.label(semibold_text("Strict HTTPS-only mode", 13.0));
                            ui.label(
                                RichText::new("Reject unencrypted plain-HTTP download links.")
                                    .small()
                                    .color(LIGHT_MUTED),
                            );
                        });
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if pill_toggle(
                            ui,
                            &mut policy.encrypt_completed_files,
                            "Toggle at-rest quantum-hybrid file encryption",
                        )
                        .changed()
                        {
                            changed = true;
                        }
                        ui.vertical(|ui| {
                            ui.label(semibold_text(
                                "Encrypt completed downloads at rest (.gxenc)",
                                13.0,
                            ));
                            ui.label(
                                RichText::new(
                                    "Wraps a 256-bit file key with X25519 + ML-KEM-768 and encrypts saved files in authenticated 64 KB ChaCha20-Poly1305 frames.",
                                )
                                .small()
                                .color(LIGHT_MUTED),
                            );
                        });
                    });

                    if changed {
                        self.engine.set_security_policy(policy);
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(semibold_text("Decrypt a .gxenc file", 13.5));
                    egui::Grid::new("decrypt_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Encrypted file (.gxenc):");
                            ui.text_edit_singleline(&mut self.state.decrypt_src_path);
                            ui.end_row();
                            ui.label("Output file path:");
                            ui.text_edit_singleline(&mut self.state.decrypt_dst_path);
                            ui.end_row();
                        });

                    if let Some((ok, msg)) = &self.state.decrypt_feedback {
                        let col = if *ok {
                            Color32::from_rgb(15, 157, 138)
                        } else {
                            Color32::from_rgb(220, 38, 38)
                        };
                        ui.colored_label(col, msg);
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Decrypt file").clicked() {
                            let src = PathBuf::from(self.state.decrypt_src_path.trim());
                            let dst = PathBuf::from(self.state.decrypt_dst_path.trim());
                            match self.engine.decrypt_download_file(&src, &dst) {
                                Ok(()) => {
                                    self.state.decrypt_feedback = Some((
                                        true,
                                        format!("Decrypted cleanly to {}", dst.display()),
                                    ));
                                }
                                Err(e) => {
                                    self.state.decrypt_feedback =
                                        Some((false, format!("Decryption failed: {e}")));
                                }
                            }
                        }
                        if ui.button("Close").clicked() {
                            self.state.security_open = false;
                        }
                    });
                });
            if !open {
                self.state.security_open = false;
            }
        }

        if self.state.report_dialog_open {
            let mut open = true;
            egui::Window::new(self.catalog.t("settings.report_problem"))
                .open(&mut open)
                .default_width(520.0)
                .show(ctx, |ui| {
                    ui.label("Diagnostic information (copy and attach to a bug report):");
                    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.state.report_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                    if ui.button("Copy to clipboard").clicked() {
                        ctx.copy_text(self.state.report_text.clone());
                    }
                });
            if !open {
                self.state.report_dialog_open = false;
            }
        }

        if self.state.schedule_open {
            let mut open = true;
            egui::Window::new("Schedule, Speed Limits & Data Allowances")
                .open(&mut open)
                .collapsible(false)
                .default_width(480.0)
                .show(ctx, |ui| {
                    ui.label(RichText::new("Speed limits").strong());
                    egui::Grid::new("limits_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Global cap (KB/s, 0 = unlimited):");
                            ui.add(
                                egui::DragValue::new(&mut self.state.global_cap_kbps)
                                    .range(0..=1_000_000),
                            );
                            ui.end_row();
                            ui.label("Slow mode cap (KB/s):");
                            ui.add(
                                egui::DragValue::new(&mut self.state.slow_mode_cap_kbps)
                                    .range(16..=100_000),
                            );
                            ui.end_row();
                        });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(
                        RichText::new("Daily data allowance per network (MB, 0 = unlimited)")
                            .strong(),
                    );
                    for a in &self.state.adapters {
                        let entry = self
                            .state
                            .allowance_limit_mib
                            .entry(a.info.id.clone())
                            .or_insert(0);
                        ui.horizontal(|ui| {
                            ui.label(&a.custom_name);
                            ui.add(egui::DragValue::new(entry).range(0..=1_000_000));
                            ui.label("MB / day");
                        });
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(RichText::new("Queue & time-and-day schedule").strong());
                    ui.horizontal(|ui| {
                        ui.label("Max concurrent:");
                        ui.add(
                            egui::DragValue::new(&mut self.state.queue_max_concurrent)
                                .range(1..=16),
                        );
                    });
                    ui.horizontal(|ui| {
                        for (idx, day) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                            .iter()
                            .enumerate()
                        {
                            let bit = 1u8 << idx;
                            let mut checked = (self.state.queue_days_mask & bit) != 0;
                            if ui.checkbox(&mut checked, *day).changed() {
                                if checked {
                                    self.state.queue_days_mask |= bit;
                                } else {
                                    self.state.queue_days_mask &= !bit;
                                }
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Active hours:");
                        ui.add(
                            egui::DragValue::new(&mut self.state.queue_start_hour).range(0..=23),
                        );
                        ui.label(":00 to");
                        ui.add(egui::DragValue::new(&mut self.state.queue_end_hour).range(1..=24));
                        ui.label(":00");
                    });
                    ui.checkbox(
                        &mut self.state.queue_shutdown_when_done,
                        "Shut down computer when queue finishes",
                    );

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Apply").clicked() {
                            let global_bps = if self.state.global_cap_kbps == 0 {
                                None
                            } else {
                                Some(self.state.global_cap_kbps * 1024)
                            };
                            self.engine.set_global_cap_bps(global_bps);
                            self.engine.set_slow_mode(
                                self.state.slow_mode,
                                Some(self.state.slow_mode_cap_kbps * 1024),
                            );
                            // Only the limit changes; today's usage is kept by the engine.
                            let existing: std::collections::HashSet<String> = self
                                .engine
                                .list_allowances()
                                .into_iter()
                                .map(|a| a.adapter_id)
                                .collect();
                            for (adapter_id, &mib) in &self.state.allowance_limit_mib {
                                // Skip "unlimited" for networks that never had a limit.
                                if mib == 0 && !existing.contains(adapter_id) {
                                    continue;
                                }
                                let _ = self.engine.set_allowance_limit(
                                    adapter_id,
                                    AllowancePeriod::Daily,
                                    mib * 1024 * 1024,
                                );
                            }
                            let _ = self.engine.save_queue_rule(&QueueRuleRecord {
                                name: self.state.queue_rule_name.clone(),
                                max_concurrent: self.state.queue_max_concurrent,
                                enabled: self.state.queue_enabled,
                                days_mask: self.state.queue_days_mask,
                                start_minute: self.state.queue_start_hour * 60,
                                end_minute: self.state.queue_end_hour * 60,
                                shutdown_when_done: self.state.queue_shutdown_when_done,
                            });
                            self.state.schedule_open = false;
                        }
                        if ui.button("Cancel").clicked() {
                            self.state.schedule_open = false;
                        }
                    });
                });
            if !open {
                self.state.schedule_open = false;
            }
        }
    }
}

fn sidebar_nav_row(ui: &mut Ui, icon: IconKind, label: &str, count: usize, selected: bool) -> bool {
    let desired = vec2(ui.available_width(), 32.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        if selected {
            let bg = if ui.visuals().dark_mode {
                ui.visuals().selection.bg_fill
            } else {
                LIGHT_PILL_BG
            };
            ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), ui.visuals().faint_bg_color);
        }

        let text_col = if selected {
            ACCENT_PRIMARY
        } else {
            ui.visuals().text_color()
        };
        let count_col = if selected {
            ACCENT_PRIMARY
        } else {
            LIGHT_MUTED
        };

        let icon_rect = egui::Rect::from_center_size(
            pos2(rect.left() + 17.0, rect.center().y),
            vec2(14.0, 14.0),
        );
        paint_icon(ui.painter(), icon_rect, icon, text_col);

        let label_font = if selected {
            semibold_font(13.5)
        } else {
            egui::FontId::proportional(13.5)
        };
        ui.painter().text(
            pos2(rect.left() + 34.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            label_font,
            text_col,
        );
        ui.painter().text(
            pos2(rect.right() - 12.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            count.to_string(),
            semibold_font(12.0),
            count_col,
        );
    }
    resp.clicked()
}

impl eframe::App for GravixApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        apply_theme(ctx, self.state.theme);
        self.drain_events();
        let _ = self
            .engine
            .tick_queues(chrono::Local::now(), Some(&OsShutdownHook));

        self.refresh_snapshot();
        let all_downloads = self.snapshot.downloads.clone();
        let mut filtered: Vec<DownloadRecord> = all_downloads
            .iter()
            .filter(|d| self.state.matches_filter(d))
            .cloned()
            .collect();

        match self.state.sort_order {
            SortOrder::DateAdded => filtered.sort_by_key(|a| std::cmp::Reverse(a.created_at)),
            SortOrder::Name => filtered.sort_by(|a, b| {
                a.filename
                    .to_ascii_lowercase()
                    .cmp(&b.filename.to_ascii_lowercase())
            }),
            SortOrder::Progress => filtered.sort_by(|a, b| {
                let pa = a
                    .total_size
                    .map(|t| a.downloaded_bytes as f64 / t.max(1) as f64)
                    .unwrap_or(0.0);
                let pb = b
                    .total_size
                    .map(|t| b.downloaded_bytes as f64 / t.max(1) as f64)
                    .unwrap_or(0.0);
                pb.partial_cmp(&pa).unwrap_or(std::cmp::Ordering::Equal)
            }),
        }

        let visible_ids: Vec<DownloadId> = filtered.iter().map(|d| d.id).collect();
        self.handle_keyboard_shortcuts(ctx, &visible_ids);

        let bar_frame = egui::Frame::NONE
            .fill(ctx.style().visuals.window_fill)
            .inner_margin(Margin::symmetric(16, 10));

        egui::TopBottomPanel::top("top_toolbar")
            .frame(bar_frame)
            .exact_height(54.0)
            .show(ctx, |ui| {
                self.render_toolbar(ui);
            });

        let status_frame = egui::Frame::NONE
            .fill(ctx.style().visuals.window_fill)
            .inner_margin(Margin::symmetric(16, 6));

        egui::TopBottomPanel::bottom("bottom_status_bar")
            .frame(status_frame)
            .exact_height(36.0)
            .show(ctx, |ui| {
                self.render_status_bar(ui);
            });

        let side_frame = egui::Frame::NONE
            .fill(ctx.style().visuals.panel_fill)
            .inner_margin(Margin::symmetric(12, 8));

        match self.state.layout_dir {
            LayoutDir::Ltr => {
                egui::SidePanel::left("sidebar_panel")
                    .frame(side_frame)
                    .default_width(205.0)
                    .show(ctx, |ui| self.render_sidebar(ui, &all_downloads));
            }
            LayoutDir::Rtl => {
                egui::SidePanel::right("sidebar_panel")
                    .frame(side_frame)
                    .default_width(205.0)
                    .show(ctx, |ui| self.render_sidebar(ui, &all_downloads));
            }
        }

        let center_frame = egui::Frame::NONE
            .fill(ctx.style().visuals.panel_fill)
            .inner_margin(Margin::symmetric(22, 16));

        egui::CentralPanel::default()
            .frame(center_frame)
            .show(ctx, |ui| {
                self.render_network_cards(ui);
                ui.add_space(18.0);
                self.render_download_list(ui, &filtered);
            });

        self.render_progress_window(ctx);
        self.render_dialogs(ctx);

        ctx.request_repaint_after(Duration::from_millis(200));
    }
}
