use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use gravix_storage::{AllowancePeriod, DataAllowanceRecord};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_SLOW_MODE_BPS: u64 = 256 * 1024; // 256 KiB/s for calls & streaming
pub const ALLOWANCE_REACHED_NOTE: &str = "data allowance reached";

#[derive(Debug, Clone)]
struct TokenBucket {
    rate_bps: u64,
    tokens: f64,
    capacity: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(rate_bps: u64) -> Self {
        let cap = (rate_bps as f64 * 0.25).max(16_384.0);
        Self {
            rate_bps,
            tokens: cap,
            capacity: cap,
            last_refill: Instant::now(),
        }
    }

    fn set_rate(&mut self, rate_bps: u64) {
        self.rate_bps = rate_bps;
        self.capacity = (rate_bps as f64 * 0.25).max(16_384.0);
        if self.tokens > self.capacity {
            self.tokens = self.capacity;
        }
    }

    /// Reserve `bytes` tokens and return how long the caller must wait before proceeding.
    fn reserve(&mut self, bytes: u64) -> Duration {
        if self.rate_bps == 0 {
            return Duration::ZERO;
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + dt * self.rate_bps as f64).min(self.capacity);
        self.last_refill = now;

        self.tokens -= bytes as f64;
        if self.tokens >= 0.0 {
            Duration::ZERO
        } else {
            let deficit = -self.tokens;
            Duration::from_secs_f64(deficit / self.rate_bps as f64)
        }
    }
}

struct LimitsInner {
    global_cap_bps: Option<u64>,
    slow_mode: bool,
    slow_mode_cap_bps: u64,
    global_bucket: Option<TokenBucket>,
    per_network_caps: HashMap<String, u64>,
    per_network_buckets: HashMap<String, TokenBucket>,
    allowances: HashMap<String, DataAllowanceRecord>,
}

/// Shared rate-limiting and per-network data-allowance controller.
#[derive(Clone)]
pub struct LimitsController {
    inner: Arc<Mutex<LimitsInner>>,
}

impl Default for LimitsController {
    fn default() -> Self {
        Self::new()
    }
}

impl LimitsController {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(LimitsInner {
                global_cap_bps: None,
                slow_mode: false,
                slow_mode_cap_bps: DEFAULT_SLOW_MODE_BPS,
                global_bucket: None,
                per_network_caps: HashMap::new(),
                per_network_buckets: HashMap::new(),
                allowances: HashMap::new(),
            })),
        }
    }

    pub fn set_global_cap_bps(&self, cap_bps: Option<u64>) {
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        g.global_cap_bps = cap_bps.filter(|&v| v > 0);
        rebuild_global_bucket(&mut g);
    }

    pub fn set_slow_mode(&self, enabled: bool, slow_mode_cap_bps: Option<u64>) {
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        g.slow_mode = enabled;
        if let Some(cap) = slow_mode_cap_bps.filter(|&v| v > 0) {
            g.slow_mode_cap_bps = cap;
        }
        rebuild_global_bucket(&mut g);
    }

    pub fn is_slow_mode(&self) -> bool {
        self.inner.lock().expect("limits mutex poisoned").slow_mode
    }

    pub fn effective_global_cap_bps(&self) -> Option<u64> {
        let g = self.inner.lock().expect("limits mutex poisoned");
        effective_global_rate(&g)
    }

    pub fn set_network_cap_bps(&self, adapter_id: impl Into<String>, cap_bps: Option<u64>) {
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        let id = adapter_id.into();
        match cap_bps.filter(|&v| v > 0) {
            Some(rate) => {
                g.per_network_caps.insert(id.clone(), rate);
                g.per_network_buckets
                    .entry(id)
                    .and_modify(|b| b.set_rate(rate))
                    .or_insert_with(|| TokenBucket::new(rate));
            }
            None => {
                g.per_network_caps.remove(&id);
                g.per_network_buckets.remove(&id);
            }
        }
    }

    pub fn set_allowance(&self, mut record: DataAllowanceRecord) {
        let now = Utc::now();
        maybe_rollover(&mut record, now);
        self.inner
            .lock()
            .expect("limits mutex poisoned")
            .allowances
            .insert(record.adapter_id.clone(), record);
    }

    /// Change a network's allowance limit without touching what it has already used
    /// in the current period. Usage only resets when the period itself changes (or
    /// on the normal rollover), so editing a limit can never wipe today's count.
    pub fn set_allowance_limit(
        &self,
        adapter_id: &str,
        period: AllowancePeriod,
        limit_bytes: u64,
        now: DateTime<Utc>,
    ) -> DataAllowanceRecord {
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        let rec = match g.allowances.get_mut(adapter_id) {
            Some(existing) if existing.period == period => {
                maybe_rollover(existing, now);
                existing.limit_bytes = limit_bytes;
                existing.clone()
            }
            _ => {
                let fresh = DataAllowanceRecord {
                    adapter_id: adapter_id.to_string(),
                    period,
                    limit_bytes,
                    used_bytes: 0,
                    period_start_utc: period_start_for(period, now),
                };
                g.allowances.insert(adapter_id.to_string(), fresh.clone());
                fresh
            }
        };
        rec
    }

    /// The configured global speed cap, ignoring slow mode (`None` = unlimited).
    pub fn global_cap_bps(&self) -> Option<u64> {
        self.inner
            .lock()
            .expect("limits mutex poisoned")
            .global_cap_bps
    }

    /// The speed cap slow mode applies when it is switched on.
    pub fn slow_mode_cap_bps(&self) -> u64 {
        self.inner
            .lock()
            .expect("limits mutex poisoned")
            .slow_mode_cap_bps
    }

    pub fn load_allowances(&self, records: Vec<DataAllowanceRecord>) {
        let now = Utc::now();
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        for mut rec in records {
            maybe_rollover(&mut rec, now);
            g.allowances.insert(rec.adapter_id.clone(), rec);
        }
    }

    pub fn snapshot_allowances(&self) -> Vec<DataAllowanceRecord> {
        let now = Utc::now();
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        for rec in g.allowances.values_mut() {
            maybe_rollover(rec, now);
        }
        g.allowances.values().cloned().collect()
    }

    /// Check if `adapter_id` has exhausted its configured data allowance.
    pub fn is_allowance_exhausted(&self, adapter_id: &str) -> bool {
        let now = Utc::now();
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        if let Some(rec) = g.allowances.get_mut(adapter_id) {
            maybe_rollover(rec, now);
            rec.limit_bytes > 0 && rec.used_bytes >= rec.limit_bytes
        } else {
            false
        }
    }

    /// Remaining bytes across all configured daily allowances (returns `None` if unlimited).
    pub fn total_remaining_today(&self) -> Option<u64> {
        let now = Utc::now();
        let mut g = self.inner.lock().expect("limits mutex poisoned");
        let mut any = false;
        let mut sum = 0u64;
        for rec in g.allowances.values_mut() {
            maybe_rollover(rec, now);
            if rec.period == AllowancePeriod::Daily && rec.limit_bytes > 0 {
                any = true;
                sum = sum.saturating_add(rec.limit_bytes.saturating_sub(rec.used_bytes));
            }
        }
        if any {
            Some(sum)
        } else {
            None
        }
    }

    /// Consume `bytes` on `adapter_id`: sleeps to honor global/slow-mode/per-network speed caps,
    /// records allowance usage, and returns `true` if the adapter's allowance is now exhausted.
    pub async fn consume(&self, adapter_id: &str, bytes: u64) -> bool {
        if bytes == 0 {
            return self.is_allowance_exhausted(adapter_id);
        }

        let (wait_dur, exhausted) = {
            let now = Utc::now();
            let mut g = self.inner.lock().expect("limits mutex poisoned");

            let w_global = g
                .global_bucket
                .as_mut()
                .map_or(Duration::ZERO, |b| b.reserve(bytes));
            let w_net = g
                .per_network_buckets
                .get_mut(adapter_id)
                .map_or(Duration::ZERO, |b| b.reserve(bytes));

            let exhausted = if let Some(rec) = g.allowances.get_mut(adapter_id) {
                maybe_rollover(rec, now);
                rec.used_bytes = rec.used_bytes.saturating_add(bytes);
                rec.limit_bytes > 0 && rec.used_bytes >= rec.limit_bytes
            } else {
                false
            };

            (w_global.max(w_net), exhausted)
        };

        if !wait_dur.is_zero() {
            tokio::time::sleep(wait_dur).await;
        }

        exhausted
    }
}

fn effective_global_rate(g: &LimitsInner) -> Option<u64> {
    match (g.global_cap_bps, g.slow_mode) {
        (Some(cap), true) => Some(cap.min(g.slow_mode_cap_bps)),
        (None, true) => Some(g.slow_mode_cap_bps),
        (Some(cap), false) => Some(cap),
        (None, false) => None,
    }
}

fn rebuild_global_bucket(g: &mut LimitsInner) {
    match effective_global_rate(g) {
        Some(rate) => match &mut g.global_bucket {
            Some(b) => b.set_rate(rate),
            None => g.global_bucket = Some(TokenBucket::new(rate)),
        },
        None => g.global_bucket = None,
    }
}

/// Start of the current UTC calendar period for `Daily`, `Weekly` (Mon 00:00), or `Monthly` (1st 00:00).
pub fn period_start_for(period: AllowancePeriod, now: DateTime<Utc>) -> DateTime<Utc> {
    match period {
        AllowancePeriod::Daily => Utc
            .with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
            .single()
            .unwrap_or(now),
        AllowancePeriod::Weekly => {
            let days_from_mon = now.weekday().num_days_from_monday() as i64;
            let mon = now - ChronoDuration::days(days_from_mon);
            Utc.with_ymd_and_hms(mon.year(), mon.month(), mon.day(), 0, 0, 0)
                .single()
                .unwrap_or(now)
        }
        AllowancePeriod::Monthly => Utc
            .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
            .single()
            .unwrap_or(now),
    }
}

fn maybe_rollover(rec: &mut DataAllowanceRecord, now: DateTime<Utc>) {
    let cur_start = period_start_for(rec.period, now);
    if rec.period_start_utc < cur_start {
        rec.used_bytes = 0;
        rec.period_start_utc = cur_start;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn slow_mode_and_global_cap_combine_to_minimum() {
        let ctrl = LimitsController::new();
        ctrl.set_global_cap_bps(Some(1_000_000));
        assert_eq!(ctrl.effective_global_cap_bps(), Some(1_000_000));

        ctrl.set_slow_mode(true, Some(200_000));
        assert_eq!(ctrl.effective_global_cap_bps(), Some(200_000));

        ctrl.set_slow_mode(false, None);
        assert_eq!(ctrl.effective_global_cap_bps(), Some(1_000_000));
    }

    #[tokio::test]
    async fn allowance_tracks_usage_exhaustion_and_rollover() {
        let ctrl = LimitsController::new();
        let now = Utc::now();
        ctrl.set_allowance(DataAllowanceRecord {
            adapter_id: "wifi".into(),
            period: AllowancePeriod::Daily,
            limit_bytes: 1000,
            used_bytes: 0,
            period_start_utc: period_start_for(AllowancePeriod::Daily, now),
        });

        assert_eq!(ctrl.total_remaining_today(), Some(1000));
        assert!(!ctrl.consume("wifi", 600).await);
        assert_eq!(ctrl.total_remaining_today(), Some(400));
        assert!(ctrl.consume("wifi", 500).await);
        assert!(ctrl.is_allowance_exhausted("wifi"));
        assert_eq!(ctrl.total_remaining_today(), Some(0));

        // Verify rollover resets used_bytes for a stale period start
        let mut stale = DataAllowanceRecord {
            adapter_id: "wifi".into(),
            period: AllowancePeriod::Daily,
            limit_bytes: 1000,
            used_bytes: 999,
            period_start_utc: now - ChronoDuration::days(2),
        };
        maybe_rollover(&mut stale, now);
        assert_eq!(stale.used_bytes, 0);
    }

    #[tokio::test]
    async fn changing_allowance_limit_keeps_todays_usage() {
        let ctrl = LimitsController::new();
        let now = Utc::now();
        ctrl.set_allowance_limit("wifi", AllowancePeriod::Daily, 1000, now);
        assert!(!ctrl.consume("wifi", 700).await);

        // Raising the limit keeps the 700 bytes already used today.
        let rec = ctrl.set_allowance_limit("wifi", AllowancePeriod::Daily, 2000, now);
        assert_eq!(rec.used_bytes, 700);
        assert_eq!(rec.limit_bytes, 2000);
        assert_eq!(ctrl.total_remaining_today(), Some(1300));

        // Lowering it below today's usage leaves the network exhausted, not reset.
        ctrl.set_allowance_limit("wifi", AllowancePeriod::Daily, 500, now);
        assert!(ctrl.is_allowance_exhausted("wifi"));

        // A brand-new network starts at zero usage.
        let fresh = ctrl.set_allowance_limit("lan", AllowancePeriod::Daily, 100, now);
        assert_eq!(fresh.used_bytes, 0);
    }
}
