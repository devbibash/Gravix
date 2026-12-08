use chrono::{DateTime, Datelike, Local, Timelike};
use gravix_storage::QueueRuleRecord;

/// Bitmask for days of week: bit 0 = Mon .. bit 6 = Sun.
pub const ALL_DAYS_MASK: u8 = 0b0111_1111;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleWindow {
    pub days_mask: u8,
    /// Start minute of day `0..=1439`.
    pub start_minute: u16,
    /// End minute of day `0..=1440`. If `end_minute < start_minute`, the window wraps midnight.
    pub end_minute: u16,
}

impl ScheduleWindow {
    pub fn always() -> Self {
        Self {
            days_mask: ALL_DAYS_MASK,
            start_minute: 0,
            end_minute: 1440,
        }
    }

    pub fn from_rule(rule: &QueueRuleRecord) -> Self {
        Self {
            days_mask: rule.days_mask,
            start_minute: rule.start_minute,
            end_minute: rule.end_minute,
        }
    }

    /// Returns true if `dt` falls within the allowed day-of-week and time-of-day window.
    pub fn is_active_at(&self, dt: DateTime<Local>) -> bool {
        let day_bit = 1u8 << dt.weekday().num_days_from_monday();
        if (self.days_mask & day_bit) == 0 {
            return false;
        }
        let minute = (dt.hour() * 60 + dt.minute()) as u16;
        if self.start_minute <= self.end_minute {
            minute >= self.start_minute && minute < self.end_minute
        } else {
            // Overnight window, e.g. 23:00 (1380) -> 06:00 (360)
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

/// Abstraction for optional OS shutdown when a scheduled queue finishes.
pub trait ShutdownHook: Send + Sync {
    fn trigger_shutdown(&self) -> std::io::Result<()>;
}

/// Real OS shutdown command (only invoked when the user explicitly opts in on a queue).
pub struct OsShutdownHook;

impl ShutdownHook for OsShutdownHook {
    fn trigger_shutdown(&self) -> std::io::Result<()> {
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("shutdown")
                .args(["/s", "/t", "30", "/c", "Gravix Downloader queue finished"])
                .spawn()?;
            Ok(())
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            std::process::Command::new("shutdown")
                .args(["-h", "+1", "Gravix Downloader queue finished"])
                .spawn()?;
            Ok(())
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            Ok(())
        }
    }
}

/// Evaluates whether a queue can start more downloads and whether shutdown should fire.
pub struct QueueEvaluator;

impl QueueEvaluator {
    pub fn slots_available(
        rule: &QueueRuleRecord,
        currently_running: usize,
        now: DateTime<Local>,
    ) -> usize {
        if !rule.enabled {
            return 0;
        }
        let win = ScheduleWindow::from_rule(rule);
        if !win.is_active_at(now) {
            return 0;
        }
        rule.max_concurrent.saturating_sub(currently_running)
    }

    pub fn should_trigger_shutdown(
        rule: &QueueRuleRecord,
        had_active_work: bool,
        remaining_queued_or_active: usize,
    ) -> bool {
        rule.shutdown_when_done && had_active_work && remaining_queued_or_active == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn schedule_window_handles_daytime_and_overnight_windows() {
        // Monday 2026-12-07 14:30 local
        let mon_1430 = Local.with_ymd_and_hms(2026, 12, 7, 14, 30, 0).unwrap();
        let mon_2330 = Local.with_ymd_and_hms(2026, 12, 7, 23, 30, 0).unwrap();
        let mon_0200 = Local.with_ymd_and_hms(2026, 12, 7, 2, 0, 0).unwrap();

        let daytime = ScheduleWindow {
            days_mask: 0b0000_0001, // Monday only
            start_minute: 9 * 60,
            end_minute: 17 * 60,
        };
        assert!(daytime.is_active_at(mon_1430));
        assert!(!daytime.is_active_at(mon_2330));

        let overnight = ScheduleWindow {
            days_mask: ALL_DAYS_MASK,
            start_minute: 23 * 60,
            end_minute: 6 * 60,
        };
        assert!(overnight.is_active_at(mon_2330));
        assert!(overnight.is_active_at(mon_0200));
        assert!(!overnight.is_active_at(mon_1430));
    }

    #[test]
    fn queue_evaluator_respects_concurrency_and_shutdown_flag() {
        let rule = QueueRuleRecord {
            name: "Night".into(),
            max_concurrent: 2,
            enabled: true,
            days_mask: ALL_DAYS_MASK,
            start_minute: 0,
            end_minute: 1440,
            shutdown_when_done: true,
        };
        assert_eq!(QueueEvaluator::slots_available(&rule, 1, Local::now()), 1);
        assert_eq!(QueueEvaluator::slots_available(&rule, 2, Local::now()), 0);
        assert!(!QueueEvaluator::should_trigger_shutdown(&rule, true, 1));
        assert!(QueueEvaluator::should_trigger_shutdown(&rule, true, 0));
        assert!(!QueueEvaluator::should_trigger_shutdown(&rule, false, 0));
    }
}
