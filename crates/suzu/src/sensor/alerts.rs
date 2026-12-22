//! Zero-config host threshold tracker (immediate hot-state with hysteresis).
//!
//! Pure state machine operating over `SystemSample` values that publishes
//! breached metrics as a compact comma-separated token list (`sys.hot`, e.g.
//! `"cpu"` or `"cpu,disk"`) so displays blink the offending number in-place
//! without covering the screen with a full-screen banner.

use crate::config::AlertsConfig;
use crate::sensor::system::SystemSample;

#[derive(Debug, Default)]
struct MetricHot {
    hot: bool,
}

pub struct ThresholdMonitor {
    cfg: AlertsConfig,
    cpu: MetricHot,
    mem: MetricHot,
    disk: MetricHot,
    gpu: MetricHot,
}

impl ThresholdMonitor {
    pub fn new(cfg: AlertsConfig) -> Self {
        Self {
            cfg,
            cpu: MetricHot::default(),
            mem: MetricHot::default(),
            disk: MetricHot::default(),
            gpu: MetricHot::default(),
        }
    }

    /// Evaluate the latest host sample and return the comma-separated list of
    /// currently hot metrics (`cpu`, `mem`, `disk`, `gpu`), or `None` if all
    /// monitored metrics are cool.
    pub fn evaluate(&mut self, sample: &SystemSample) -> Option<String> {
        if !self.cfg.enabled {
            self.cpu.hot = false;
            self.mem.hot = false;
            self.disk.hot = false;
            self.gpu.hot = false;
            return None;
        }
        let hyst = self.cfg.hysteresis;

        let mut tokens: Vec<&'static str> = Vec::with_capacity(4);
        if update_hot(&mut self.cpu, sample.cpu, self.cfg.cpu_warn, hyst) {
            tokens.push("cpu");
        }
        if update_hot(&mut self.mem, sample.mem, self.cfg.mem_warn, hyst) {
            tokens.push("mem");
        }
        if update_hot(&mut self.disk, sample.disk, self.cfg.disk_warn, hyst) {
            tokens.push("disk");
        }
        if update_hot(&mut self.gpu, sample.gpu, self.cfg.gpu_warn, hyst) {
            tokens.push("gpu");
        }

        if tokens.is_empty() {
            None
        } else {
            Some(tokens.join(","))
        }
    }
}

fn update_hot(
    state: &mut MetricHot,
    reading: Option<u8>,
    threshold: Option<u8>,
    hysteresis: u8,
) -> bool {
    let (Some(val), Some(limit)) = (reading, threshold) else {
        state.hot = false;
        return false;
    };
    let limit = limit.clamp(1, 100);
    let recover_below = limit.saturating_sub(hysteresis.max(1));

    if val >= limit {
        state.hot = true;
    } else if val <= recover_below {
        state.hot = false;
    }
    state.hot
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(cpu: u8, mem: u8, disk: u8, gpu: Option<u8>) -> SystemSample {
        SystemSample {
            cpu: Some(cpu),
            mem: Some(mem),
            disk: Some(disk),
            gpu,
        }
    }

    #[test]
    fn triggers_immediately_at_default_90_for_all_metrics() {
        let mut mon = ThresholdMonitor::new(AlertsConfig::default());

        assert_eq!(mon.evaluate(&sample(89, 89, 89, Some(89))), None);
        assert_eq!(
            mon.evaluate(&sample(90, 40, 50, Some(95))).as_deref(),
            Some("cpu,gpu")
        );
        assert_eq!(
            mon.evaluate(&sample(91, 90, 92, Some(90))).as_deref(),
            Some("cpu,mem,disk,gpu")
        );
    }

    #[test]
    fn hysteresis_prevents_flickering_near_threshold() {
        let mut mon = ThresholdMonitor::new(AlertsConfig::default());

        // Breaches at 90% immediately (default hysteresis 5 -> clears at <= 85%).
        assert_eq!(
            mon.evaluate(&sample(10, 20, 90, None)).as_deref(),
            Some("disk")
        );

        // Dipping to 88% or 86% stays hot.
        assert_eq!(
            mon.evaluate(&sample(10, 20, 88, None)).as_deref(),
            Some("disk")
        );
        assert_eq!(
            mon.evaluate(&sample(10, 20, 86, None)).as_deref(),
            Some("disk")
        );

        // Dropping to 85% clears immediately.
        assert_eq!(mon.evaluate(&sample(10, 20, 85, None)), None);

        // Rising to 88% does not re-trigger until >= 90%.
        assert_eq!(mon.evaluate(&sample(10, 20, 88, None)), None);
        assert_eq!(
            mon.evaluate(&sample(10, 20, 90, None)).as_deref(),
            Some("disk")
        );
    }

    #[test]
    fn disabled_alerts_and_missing_readings_never_mark_hot() {
        let mut disabled = ThresholdMonitor::new(AlertsConfig {
            enabled: false,
            ..Default::default()
        });
        assert_eq!(disabled.evaluate(&sample(100, 100, 100, Some(100))), None);

        let mut custom = ThresholdMonitor::new(AlertsConfig {
            gpu_warn: None,
            ..Default::default()
        });
        assert_eq!(custom.evaluate(&sample(20, 20, 20, Some(100))), None);
        assert_eq!(custom.evaluate(&sample(20, 20, 20, None)), None);
    }
}
