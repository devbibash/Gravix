use std::time::Duration;

/// Highest number of connections per network a user can choose (as in IDM).
pub const MAX_STREAMS_PER_NETWORK: usize = 32;

#[derive(Debug, Clone)]
pub struct AdaptiveConfig {
    pub min_streams: usize,
    pub initial_streams: usize,
    pub max_streams: usize,
    /// When `Some(n)`, disables automatic scaling and pins concurrency to `n`.
    pub fixed_streams: Option<usize>,
    pub min_growth_gain: f64,
    /// Ramp up quickly (about +50% a step) until throughput stops improving, the
    /// way download managers open many connections at once, then fine-tune by one.
    pub fast_ramp: bool,
    /// After this many clean measurement windows at a server-imposed limit, try one
    /// more connection, in case the limit was temporary. 0 never re-tests it.
    pub cap_reprobe_windows: u32,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            min_streams: 1,
            // Like IDM: 8 connections to start, up to 32 when the server and network allow.
            initial_streams: 8,
            max_streams: MAX_STREAMS_PER_NETWORK,
            fixed_streams: None,
            min_growth_gain: 0.08,
            fast_ramp: true,
            // 20 windows of 500 ms: re-test a server limit every 10 s.
            cap_reprobe_windows: 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleDecision {
    Hold,
    Grow,
    Shrink,
}

/// Per-network adaptive concurrency controller.
/// Grows stream count while throughput scales, holds or steps back when
/// network/server/disk saturates, and respects server connection caps (429/503).
#[derive(Debug, Clone)]
pub struct AdaptiveController {
    cfg: AdaptiveConfig,
    target_streams: usize,
    server_cap: Option<usize>,
    last_throughput_bps: f64,
    last_decision: ScaleDecision,
    ewma_latency_ms: f64,
    baseline_latency_ms: Option<f64>,
    saturated_holds: u32,
    /// Still in the fast ramp-up phase.
    ramping: bool,
    /// Clean windows spent at the server-imposed limit.
    windows_at_cap: u32,
    /// Streams added by the last Grow, taken back if they didn't help.
    last_step: usize,
}

impl AdaptiveController {
    pub fn new(cfg: AdaptiveConfig) -> Self {
        let initial = cfg
            .fixed_streams
            .unwrap_or(cfg.initial_streams)
            .clamp(cfg.min_streams.max(1), cfg.max_streams.max(1));
        Self {
            cfg,
            target_streams: initial,
            server_cap: None,
            last_throughput_bps: 0.0,
            last_decision: ScaleDecision::Hold,
            ewma_latency_ms: 0.0,
            baseline_latency_ms: None,
            saturated_holds: 0,
            ramping: true,
            windows_at_cap: 0,
            last_step: 0,
        }
    }

    /// How many streams to add when growing: about half again while ramping up.
    fn growth_step(&self) -> usize {
        if self.cfg.fast_ramp && self.ramping {
            (self.target_streams / 2).max(1)
        } else {
            1
        }
    }

    pub fn target_streams(&self) -> usize {
        self.target_streams
    }

    pub fn server_cap(&self) -> Option<usize> {
        self.server_cap
    }

    pub fn effective_max(&self) -> usize {
        let base_max = self.cfg.max_streams.max(self.cfg.min_streams.max(1));
        match self.server_cap {
            Some(cap) => base_max.min(cap.max(self.cfg.min_streams.max(1))),
            None => base_max,
        }
    }

    /// Record a server-enforced connection limit (HTTP 429, 503, or connection refused).
    /// Immediately lowers the cap and shrinks active target concurrency.
    pub fn on_server_cap_signal(&mut self, active_streams: usize) -> usize {
        let floor = self.cfg.min_streams.max(1);
        let reduced = active_streams.saturating_sub(1).max(floor);
        let new_cap = match self.server_cap {
            Some(prev) => prev.min(reduced),
            None => reduced,
        };
        self.server_cap = Some(new_cap);
        self.target_streams = self.target_streams.min(new_cap).max(floor);
        self.saturated_holds = 0;
        self.ramping = false;
        self.windows_at_cap = 0;
        self.target_streams
    }

    pub fn record_latency(&mut self, latency: Duration) {
        let ms = latency.as_secs_f64() * 1000.0;
        if self.ewma_latency_ms == 0.0 {
            self.ewma_latency_ms = ms;
            self.baseline_latency_ms = Some(ms.max(5.0));
        } else {
            self.ewma_latency_ms = 0.7 * self.ewma_latency_ms + 0.3 * ms;
            if let Some(base) = self.baseline_latency_ms {
                if ms < base {
                    self.baseline_latency_ms = Some(ms.max(5.0));
                }
            }
        }
    }

    /// Evaluate the latest measurement window and adjust `target_streams`.
    pub fn evaluate(
        &mut self,
        window_bytes: u64,
        window_duration: Duration,
        window_errors: u64,
    ) -> ScaleDecision {
        if let Some(fixed) = self.cfg.fixed_streams {
            self.target_streams = fixed.max(1);
            return ScaleDecision::Hold;
        }

        let secs = window_duration.as_secs_f64().max(0.05);
        let throughput_bps = window_bytes as f64 / secs;
        let floor = self.cfg.min_streams.max(1);
        let ceiling = self.effective_max();

        // 1. Back off on errors
        if window_errors > 0 {
            self.ramping = false;
            self.windows_at_cap = 0;
            let next = (self.target_streams / 2).max(floor);
            let decision = if next < self.target_streams {
                self.target_streams = next;
                ScaleDecision::Shrink
            } else {
                ScaleDecision::Hold
            };
            return self.finish(throughput_bps, decision, 0);
        }

        // 2. Back off if latency spiked severely (> 3x baseline and > 250ms)
        if let Some(base) = self.baseline_latency_ms {
            if self.ewma_latency_ms > base * 3.0
                && self.ewma_latency_ms > 250.0
                && self.target_streams > floor
            {
                self.ramping = false;
                self.target_streams -= 1;
                return self.finish(throughput_bps, ScaleDecision::Shrink, 0);
            }
        }

        // 3. A server limit that has held without errors for a while may have been
        //    temporary (a busy moment): push one more connection to find out.
        if let Some(cap) = self.server_cap {
            if self.cfg.cap_reprobe_windows > 0
                && self.target_streams >= cap
                && cap < self.cfg.max_streams
                && window_bytes > 0
            {
                self.windows_at_cap += 1;
                if self.windows_at_cap >= self.cfg.cap_reprobe_windows {
                    self.windows_at_cap = 0;
                    self.server_cap = Some(cap + 1);
                    self.target_streams = cap + 1;
                    return self.finish(throughput_bps, ScaleDecision::Grow, 1);
                }
            } else {
                self.windows_at_cap = 0;
            }
        }

        // 4. First valid sample: open more streams if we transferred data
        if self.last_throughput_bps <= 0.0 {
            return if window_bytes > 0 && self.target_streams < ceiling {
                let step = self.grow_by(ceiling);
                self.finish(throughput_bps, ScaleDecision::Grow, step)
            } else {
                self.finish(throughput_bps, ScaleDecision::Hold, 0)
            };
        }

        let gain = (throughput_bps - self.last_throughput_bps) / self.last_throughput_bps.max(1.0);
        let grew_last_time = self.last_decision == ScaleDecision::Grow;

        if gain >= self.cfg.min_growth_gain {
            self.saturated_holds = 0;
            return if self.target_streams < ceiling {
                let step = self.grow_by(ceiling);
                self.finish(throughput_bps, ScaleDecision::Grow, step)
            } else {
                self.finish(throughput_bps, ScaleDecision::Hold, 0)
            };
        }

        if grew_last_time && gain < self.cfg.min_growth_gain * 0.5 {
            // The streams just added did not raise throughput: the network or
            // server is saturated. Take them back and fine-tune one at a time.
            self.ramping = false;
            self.saturated_holds += 1;
            let back = self.last_step.max(1).min(self.target_streams - floor);
            return if back > 0 {
                self.target_streams -= back;
                self.finish(throughput_bps, ScaleDecision::Shrink, 0)
            } else {
                self.finish(throughput_bps, ScaleDecision::Hold, 0)
            };
        }

        self.saturated_holds += 1;
        // Periodically re-probe after holding steady in case bandwidth freed up
        if self.saturated_holds >= 4 && self.target_streams < ceiling && window_bytes > 0 {
            self.saturated_holds = 0;
            self.target_streams += 1;
            self.finish(throughput_bps, ScaleDecision::Grow, 1)
        } else {
            self.finish(throughput_bps, ScaleDecision::Hold, 0)
        }
    }

    /// Grow by the current step without passing `ceiling`; returns streams added.
    fn grow_by(&mut self, ceiling: usize) -> usize {
        let next = (self.target_streams + self.growth_step()).min(ceiling);
        let step = next.saturating_sub(self.target_streams);
        self.target_streams = next;
        step
    }

    fn finish(
        &mut self,
        throughput_bps: f64,
        decision: ScaleDecision,
        step: usize,
    ) -> ScaleDecision {
        self.last_throughput_bps = throughput_bps;
        self.last_decision = decision;
        self.last_step = step;
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_when_throughput_scales_and_backs_off_on_saturation() {
        let mut ctrl = AdaptiveController::new(AdaptiveConfig {
            min_streams: 1,
            initial_streams: 2,
            max_streams: 8,
            ..Default::default()
        });

        // Initial sample -> probes +1 (2 -> 3)
        assert_eq!(
            ctrl.evaluate(1_000_000, Duration::from_secs(1), 0),
            ScaleDecision::Grow
        );
        assert_eq!(ctrl.target_streams(), 3);

        // Throughput scaled +40% -> grows (3 -> 4)
        assert_eq!(
            ctrl.evaluate(1_400_000, Duration::from_secs(1), 0),
            ScaleDecision::Grow
        );
        assert_eq!(ctrl.target_streams(), 4);

        // Throughput plateaued (+1%) -> saturated; steps back (4 -> 3)
        assert_eq!(
            ctrl.evaluate(1_414_000, Duration::from_secs(1), 0),
            ScaleDecision::Shrink
        );
        assert_eq!(ctrl.target_streams(), 3);
    }

    #[test]
    fn respects_server_connection_cap() {
        let mut ctrl = AdaptiveController::new(AdaptiveConfig {
            min_streams: 1,
            initial_streams: 6,
            max_streams: 16,
            ..Default::default()
        });

        // Server rejects at 4 active streams -> cap drops to 3
        let next = ctrl.on_server_cap_signal(4);
        assert_eq!(next, 3);
        assert_eq!(ctrl.server_cap(), Some(3));

        // Even with strong throughput gain, never exceeds server cap
        assert_eq!(
            ctrl.evaluate(5_000_000, Duration::from_secs(1), 0),
            ScaleDecision::Hold
        );
        assert_eq!(ctrl.target_streams(), 3);
    }

    #[test]
    fn ramps_up_fast_then_gives_back_streams_that_did_not_help() {
        let mut ctrl = AdaptiveController::new(AdaptiveConfig::default());
        assert_eq!(ctrl.target_streams(), 8);
        let second = Duration::from_secs(1);

        // Each window faster than the last: +50% streams a step, up to 32.
        let mut bytes = 1_000_000;
        let mut seen = vec![ctrl.target_streams()];
        while ctrl.target_streams() < 32 {
            assert_eq!(ctrl.evaluate(bytes, second, 0), ScaleDecision::Grow);
            seen.push(ctrl.target_streams());
            bytes = bytes * 3 / 2;
        }
        assert_eq!(seen, vec![8, 12, 18, 27, 32]);

        // Server and network saturate (no faster than the last window): the last
        // 5 streams added are taken back.
        let last_window = bytes * 2 / 3;
        assert_eq!(ctrl.evaluate(last_window, second, 0), ScaleDecision::Shrink);
        assert_eq!(ctrl.target_streams(), 27);
    }

    #[test]
    fn retests_a_server_limit_after_it_holds_steady() {
        let mut ctrl = AdaptiveController::new(AdaptiveConfig {
            cap_reprobe_windows: 3,
            ..Default::default()
        });
        ctrl.on_server_cap_signal(5);
        assert_eq!(ctrl.server_cap(), Some(4));
        let second = Duration::from_secs(1);
        ctrl.evaluate(1_000_000, second, 0);
        ctrl.evaluate(1_000_000, second, 0);
        assert_eq!(ctrl.target_streams(), 4);
        assert_eq!(ctrl.evaluate(1_000_000, second, 0), ScaleDecision::Grow);
        assert_eq!(ctrl.server_cap(), Some(5));
        assert_eq!(ctrl.target_streams(), 5);

        // The server refuses again: back under the limit.
        ctrl.on_server_cap_signal(5);
        assert_eq!(ctrl.server_cap(), Some(4));
    }

    #[test]
    fn fixed_streams_mode_never_scales() {
        let mut ctrl = AdaptiveController::new(AdaptiveConfig {
            fixed_streams: Some(5),
            ..Default::default()
        });
        assert_eq!(ctrl.target_streams(), 5);
        assert_eq!(
            ctrl.evaluate(10_000_000, Duration::from_secs(1), 0),
            ScaleDecision::Hold
        );
        assert_eq!(ctrl.target_streams(), 5);
    }
}
