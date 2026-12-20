//! Zero-config host threshold nudges (sustained hold + hysteresis + cooldown).
//!
//! Pure state machine operating over `SystemSample` values with injected
//! timestamps so it stays 100% deterministic in unit tests and emits calm,
//! non-spammy timed overlays (`warn` on sustained breach, `ok` on recovery).

use std::time::{Duration, Instant};

use crate::config::AlertsConfig;
use crate::sensor::system::SystemSample;
use crate::snapshot::EventLevel;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nudge {
    pub level: EventLevel,
    pub key: &'static str,
    pub text: String,
}

#[derive(Debug, Default)]
struct MetricWatch {
    high_since: Option<Instant>,
    alerted: bool,
    last_warn_at: Option<Instant>,
}

pub struct ThresholdMonitor {
    cfg: AlertsConfig,
    cpu: MetricWatch,
    mem: MetricWatch,
    disk: MetricWatch,
    gpu: MetricWatch,
}

impl ThresholdMonitor {
    pub fn new(cfg: AlertsConfig) -> Self {
        Self {
            cfg,
            cpu: MetricWatch::default(),
            mem: MetricWatch::default(),
            disk: MetricWatch::default(),
            gpu: MetricWatch::default(),
        }
    }

    pub fn evaluate(&mut self, sample: &SystemSample, now: Instant) -> Vec<Nudge> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        let hold = Duration::from_secs(self.cfg.hold_secs);
        let cooldown = Duration::from_secs(self.cfg.cooldown_secs.max(10));
        let hyst = self.cfg.hysteresis;

        let mut out = Vec::new();
        check_metric(
            &mut self.cpu,
            "sys.cpu",
            "CPU",
            sample.cpu,
            self.cfg.cpu_warn,
            hold,
            cooldown,
            hyst,
            now,
            &mut out,
        );
        check_metric(
            &mut self.mem,
            "sys.mem",
            "RAM",
            sample.mem,
            self.cfg.mem_warn,
            hold,
            cooldown,
            hyst,
            now,
            &mut out,
        );
        check_metric(
            &mut self.disk,
            "sys.disk",
            "Disk",
            sample.disk,
            self.cfg.disk_warn,
            hold,
            cooldown,
            hyst,
            now,
            &mut out,
        );
        check_metric(
            &mut self.gpu,
            "sys.gpu",
            "GPU",
            sample.gpu,
            self.cfg.gpu_warn,
            hold,
            cooldown,
            hyst,
            now,
            &mut out,
        );
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn check_metric(
    state: &mut MetricWatch,
    key: &'static str,
    label: &str,
    reading: Option<u8>,
    threshold: Option<u8>,
    hold: Duration,
    cooldown: Duration,
    hysteresis: u8,
    now: Instant,
    out: &mut Vec<Nudge>,
) {
    let (Some(val), Some(limit)) = (reading, threshold) else {
        state.high_since = None;
        return;
    };
    let limit = limit.clamp(1, 100);
    let recover_below = limit.saturating_sub(hysteresis.max(1));

    if val >= limit {
        let since = *state.high_since.get_or_insert(now);
        if now.saturating_duration_since(since) < hold {
            return;
        }
        let due = match state.last_warn_at {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= cooldown,
        };
        if due {
            state.alerted = true;
            state.last_warn_at = Some(now);
            out.push(Nudge {
                level: EventLevel::Warn,
                key,
                text: format!("{label} at {val}%"),
            });
        }
    } else {
        state.high_since = None;
        if state.alerted && val <= recover_below {
            state.alerted = false;
            state.last_warn_at = None;
            out.push(Nudge {
                level: EventLevel::Ok,
                key,
                text: format!("{label} back to {val}%"),
            });
        }
    }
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
    fn ignores_brief_spikes_and_nudges_on_sustained_breach() {
        let mut mon = ThresholdMonitor::new(AlertsConfig::default());
        let t0 = Instant::now();

        // Brief spike for 6s (< 10s hold) followed by drop -> no nudge.
        assert!(mon.evaluate(&sample(98, 40, 50, Some(100)), t0).is_empty());
        assert!(
            mon.evaluate(&sample(97, 40, 50, Some(100)), t0 + Duration::from_secs(6))
                .is_empty()
        );
        assert!(
            mon.evaluate(&sample(40, 40, 50, Some(100)), t0 + Duration::from_secs(8))
                .is_empty()
        );

        // Sustained CPU >= 95% for 10s -> emits single warn; GPU=100% stays silent by default.
        let t1 = t0 + Duration::from_secs(20);
        assert!(mon.evaluate(&sample(96, 40, 50, Some(100)), t1).is_empty());
        let nudges = mon.evaluate(&sample(97, 40, 50, Some(100)), t1 + Duration::from_secs(10));
        assert_eq!(
            nudges,
            vec![Nudge {
                level: EventLevel::Warn,
                key: "sys.cpu",
                text: "CPU at 97%".into(),
            }]
        );

        // Inside cooldown -> stays quiet.
        assert!(
            mon.evaluate(&sample(99, 40, 50, None), t1 + Duration::from_secs(60))
                .is_empty()
        );

        // After 300s cooldown -> nudges again.
        let repeat = mon.evaluate(&sample(96, 40, 50, None), t1 + Duration::from_secs(310));
        assert_eq!(repeat.len(), 1);
        assert_eq!(repeat[0].level, EventLevel::Warn);
        assert_eq!(repeat[0].key, "sys.cpu");
    }

    #[test]
    fn hysteresis_prevents_flapping_and_emits_recovery() {
        let mut mon = ThresholdMonitor::new(AlertsConfig::default());
        let t0 = Instant::now();

        // Trigger disk warn (default 90%, hysteresis 5 -> recovers at <= 85%).
        assert!(mon.evaluate(&sample(10, 20, 91, None), t0).is_empty());
        let warn = mon.evaluate(&sample(10, 20, 92, None), t0 + Duration::from_secs(10));
        assert_eq!(warn.len(), 1);
        assert_eq!(warn[0].level, EventLevel::Warn);
        assert_eq!(warn[0].key, "sys.disk");

        // Dipping to 88% (above 85%) does not clear yet.
        assert!(
            mon.evaluate(&sample(10, 20, 88, None), t0 + Duration::from_secs(20))
                .is_empty()
        );

        // Dropping to 84% emits ok recovery and re-arms.
        let ok = mon.evaluate(&sample(10, 20, 84, None), t0 + Duration::from_secs(30));
        assert_eq!(
            ok,
            vec![Nudge {
                level: EventLevel::Ok,
                key: "sys.disk",
                text: "Disk back to 84%".into(),
            }]
        );
    }

    #[test]
    fn disabled_alerts_never_emit() {
        let mut mon = ThresholdMonitor::new(AlertsConfig {
            enabled: false,
            ..Default::default()
        });
        let t0 = Instant::now();
        assert!(
            mon.evaluate(&sample(100, 100, 100, Some(100)), t0)
                .is_empty()
        );
        assert!(
            mon.evaluate(
                &sample(100, 100, 100, Some(100)),
                t0 + Duration::from_secs(600)
            )
            .is_empty()
        );
    }
}
