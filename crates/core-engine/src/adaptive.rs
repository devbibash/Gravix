use std::time::Duration;

#[derive(Debug, Clone)]
pub struct AdaptiveConfig {
    pub min_streams: usize,
    pub initial_streams: usize,
    pub max_streams: usize,
    /// When `Some(n)`, disables automatic scaling and pins concurrency to `n`.
    pub fixed_streams: Option<usize>,
    pub min_growth_gain: f64,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            min_streams: 1,
            initial_streams: 4,
            max_streams: 16,
            fixed_streams: None,
            min_growth_gain: 0.08,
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
            let next = (self.target_streams / 2).max(floor);
            let decision = if next < self.target_streams {
                self.target_streams = next;
                ScaleDecision::Shrink
            } else {
                ScaleDecision::Hold
            };
            self.last_throughput_bps = throughput_bps;
            self.last_decision = decision;
            return decision;
        }

        // 2. Back off if latency spiked severely (> 3x baseline and > 250ms)
        if let Some(base) = self.baseline_latency_ms {
            if self.ewma_latency_ms > base * 3.0
                && self.ewma_latency_ms > 250.0
                && self.target_streams > floor
            {
                self.target_streams -= 1;
                self.last_throughput_bps = throughput_bps;
                self.last_decision = ScaleDecision::Shrink;
                return ScaleDecision::Shrink;
            }
        }

        // 3. First valid sample: probe +1 if below ceiling and we transferred data
        if self.last_throughput_bps <= 0.0 {
            self.last_throughput_bps = throughput_bps;
            let decision = if window_bytes > 0 && self.target_streams < ceiling {
                self.target_streams += 1;
                ScaleDecision::Grow
            } else {
                ScaleDecision::Hold
            };
            self.last_decision = decision;
            return decision;
        }

        let gain = (throughput_bps - self.last_throughput_bps) / self.last_throughput_bps.max(1.0);
        let grew_last_time = self.last_decision == ScaleDecision::Grow;

        let decision = if gain >= self.cfg.min_growth_gain {
            self.saturated_holds = 0;
            if self.target_streams < ceiling {
                self.target_streams += 1;
                ScaleDecision::Grow
            } else {
                ScaleDecision::Hold
            }
        } else if grew_last_time && gain < self.cfg.min_growth_gain * 0.5 {
            // Adding a stream did not meaningfully increase throughput -> saturated; step back.
            self.saturated_holds += 1;
            if self.target_streams > floor {
                self.target_streams -= 1;
                ScaleDecision::Shrink
            } else {
                ScaleDecision::Hold
            }
        } else {
            self.saturated_holds += 1;
            // Periodically re-probe after holding steady in case bandwidth freed up
            if self.saturated_holds >= 4 && self.target_streams < ceiling && window_bytes > 0 {
                self.saturated_holds = 0;
                self.target_streams += 1;
                ScaleDecision::Grow
            } else {
                ScaleDecision::Hold
            }
        };

        self.last_throughput_bps = throughput_bps;
        self.last_decision = decision;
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
            fixed_streams: None,
            min_growth_gain: 0.08,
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
            fixed_streams: None,
            min_growth_gain: 0.08,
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
