//! Composer bounded context — watches `Snapshot` and dispatches rate-quantized,
//! capability-filtered deltas to every active `device` handler.
//!
//! Depends ONLY on `snapshot` and `device`. Zero serial/HTTP/OS I/O.

pub mod simulate;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::device::manifest::Capabilities;
use crate::device::protocol::DeviceFrame;
use crate::device::{ActiveDevice, DeviceManager};
use crate::snapshot::{Snapshot, SnapshotStore};

pub const SNAPSHOT_REPAIR_INTERVAL: Duration = Duration::from_secs(10);

/// Run the composer supervisor: attaches a rate-quantized projection task for
/// every current and future active device.
pub async fn run(
    store: SnapshotStore,
    devices: DeviceManager,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut attached_rx = devices.subscribe_attached();

    for handle in devices.active_handles() {
        spawn_device_composer(handle, store.clone(), shutdown.clone());
    }

    loop {
        tokio::select! {
            res = attached_rx.recv() => {
                match res {
                    Ok(handle) => spawn_device_composer(handle, store.clone(), shutdown.clone()),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

fn spawn_device_composer(
    handle: ActiveDevice,
    store: SnapshotStore,
    shutdown: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        drive_device(handle, store, SNAPSHOT_REPAIR_INTERVAL, shutdown).await;
    });
}

/// Filter, budget, and project a `Snapshot` for one specific device's capabilities:
/// - resolves `@<chip-id>/` scope overrides and `want` prefixes;
/// - drops keys exceeding `max_key` or that cannot fit within `max_line`;
/// - truncates values on a UTF-8 boundary to `min(max_val, line value budget)`;
/// - reserves slots for essential config (`cfg.*`), `host.name`, core telemetry
///   (`sys.cpu`, `sys.mem`, `sys.disk`, `sys.gpu`), and `progress.*` before optional
///   keys so the device's `max_entries` table (e.g. 16 in `suzu_core`) is never
///   oversubscribed. Used identically for both full snapshots and deltas.
pub fn project_snapshot(
    snapshot: &Snapshot,
    chip_id: &str,
    caps: &Capabilities,
) -> BTreeMap<String, String> {
    let max_entries = caps.max_entries.max(1);
    let max_key = caps.max_key.max(1);
    let max_val = caps.max_val.max(1);
    let max_line = caps.max_line.max(32);

    let mut candidates: Vec<(u8, String, String)> = snapshot
        .resolved_for_device(chip_id)
        .into_iter()
        .filter(|(k, _)| matches_want(k, &caps.want))
        .filter_map(|(k, v)| {
            if k.len() > max_key {
                return None;
            }
            // Wire format: `put <key> <val>\n` -> prefix `put ` (4) + key + ` ` (1) + `\n` (1).
            let overhead = 4 + k.len() + 2;
            if overhead > max_line {
                return None;
            }
            let val_budget = max_val.min(max_line - overhead);
            let fitted_val = truncate_utf8_bytes(&v, val_budget).to_string();
            let tier = key_priority_tier(&k);
            Some((tier, k, fitted_val))
        })
        .collect();

    // Deterministic priority order: lowest tier first, then alphabetical by key.
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.truncate(max_entries);

    candidates.into_iter().map(|(_, k, v)| (k, v)).collect()
}

fn key_priority_tier(key: &str) -> u8 {
    if key.starts_with("cfg.") {
        0
    } else if key == "host.name" {
        1
    } else if matches!(
        key,
        "sys.cpu" | "sys.mem" | "sys.disk" | "sys.gpu" | "sys.hot"
    ) {
        2
    } else if key.starts_with("progress.") || key.starts_with("badge.") {
        3
    } else {
        4
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn matches_want(key: &str, want: &[String]) -> bool {
    want.iter().any(|prefix| key.starts_with(prefix.as_str()))
}

/// Core per-device quantization + diffing + urgent-overlay loop.
pub async fn drive_device(
    handle: ActiveDevice,
    store: SnapshotStore,
    repair_interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) {
    tokio::select! {
        _ = shutdown.wait_for(|stop| *stop) => {}
        _ = compose(handle,store,repair_interval) => {}
    }
}

async fn compose(handle: ActiveDevice, store: SnapshotStore, repair_interval: Duration) {
    let mut snap_rx = store.subscribe();
    let min_interval =
        Duration::from_millis((1000 / u64::from(handle.capabilities.hz.max(1))).max(16));

    // Initial full snapshot on attach.
    let initial = snap_rx.borrow_and_update().clone();
    let mut last_sent = project_snapshot(&initial, &handle.id, &handle.capabilities);
    if handle
        .tx
        .send(DeviceFrame::Snap(last_sent.clone()))
        .await
        .is_err()
    {
        return;
    }
    let mut last_metric_send = Instant::now();
    let mut last_repair = Instant::now();
    let mut last_overlay_seq = initial.overlay.as_ref().map_or(0, |e| e.seq);

    if let Some(evt) = &initial.overlay
        && evt.expires_at > Instant::now()
        && handle
            .tx
            .send(DeviceFrame::Evt {
                level: evt.level.as_str().into(),
                key: evt.key.clone(),
                text: evt.text.clone(),
            })
            .await
            .is_err()
    {
        return;
    }

    let mut dirty = false;

    loop {
        let next_metric_at = last_metric_send + min_interval;
        let next_repair_at = last_repair + repair_interval;
        let wake_at = if dirty {
            next_metric_at.min(next_repair_at)
        } else {
            next_repair_at
        };

        tokio::select! {
            changed = snap_rx.changed() => {
                if changed.is_err() {
                    return;
                }
                let snap = snap_rx.borrow_and_update().clone();
                // Urgent event overlays bypass the metric rate throttle.
                if let Some(evt) = &snap.overlay
                    && evt.seq > last_overlay_seq
                {
                    last_overlay_seq = evt.seq;
                    if handle.tx.send(DeviceFrame::Evt {
                        level: evt.level.as_str().into(),
                        key: evt.key.clone(),
                        text: evt.text.clone(),
                    }).await.is_err() {
                        return;
                    }
                }
                dirty = true;
                if Instant::now() >= last_metric_send + min_interval {
                    if !flush_diff(&handle, &snap, &mut last_sent).await {
                        return;
                    }
                    last_metric_send = Instant::now();
                    dirty = false;
                }
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake_at)) => {
                let now = Instant::now();
                let snap = snap_rx.borrow().clone();
                if now >= next_repair_at {
                    let projected = project_snapshot(&snap, &handle.id, &handle.capabilities);
                    if handle.tx.send(DeviceFrame::Snap(projected.clone())).await.is_err() {
                        return;
                    }
                    last_sent = projected;
                    last_repair = now;
                    last_metric_send = now;
                    dirty = false;
                } else if dirty {
                    if !flush_diff(&handle, &snap, &mut last_sent).await {
                        return;
                    }
                    last_metric_send = now;
                    dirty = false;
                }
            }
            _ = handle.tx.closed() => return,

        }
    }
}

/// Delete obsolete entries before inserting replacements, even at capacity.
fn delta_frames<'a>(
    previous: &'a BTreeMap<String, String>,
    next: &'a BTreeMap<String, String>,
) -> impl Iterator<Item = DeviceFrame> + 'a {
    let deletes = previous
        .keys()
        .filter(|key| !next.contains_key(*key))
        .map(|key| DeviceFrame::Del { key: key.clone() });
    let puts = next
        .iter()
        .filter(|(key, value)| previous.get(*key) != Some(*value))
        .map(|(key, value)| DeviceFrame::Put {
            key: key.clone(),
            value: value.clone(),
        });
    deletes.chain(puts)
}

async fn flush_diff(
    handle: &ActiveDevice,
    snap: &Snapshot,
    last_sent: &mut BTreeMap<String, String>,
) -> bool {
    let projected = project_snapshot(snap, &handle.id, &handle.capabilities);

    for frame in delta_frames(last_sent, &projected) {
        if handle.tx.send(frame).await.is_err() {
            return false;
        }
    }

    *last_sent = projected;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::manifest::Capabilities;
    use crate::snapshot::EventLevel;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn matrix_keeps_wait_on_renewal_and_drops_unavailable_disk() {
        let store = SnapshotStore::new(
            "test".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        store.set("sys.disk", "95").unwrap();
        store
            .set_activity(
                "job",
                crate::snapshot::ActivityState::Waiting,
                "Approve?",
                None,
            )
            .unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        let handle = ActiveDevice {
            id: "matrix-test".into(),
            capabilities: Capabilities {
                want: vec!["sys.".into(), "progress.".into()],
                hz: 10,
                max_line: 128,
                ..Capabilities::default()
            },
            tx,
        };
        let mut sent = project_snapshot(&store.current(), &handle.id, &handle.capabilities);
        assert_eq!(sent["progress.state"], "waiting");
        store.renew_activity("job").unwrap();
        store.del("sys.disk").unwrap();
        assert!(flush_diff(&handle, &store.current(), &mut sent).await);
        assert_eq!(
            rx.try_recv().unwrap(),
            DeviceFrame::Del {
                key: "sys.disk".into()
            }
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(sent["progress.label"], "Approve?");
        assert_eq!(sent["progress.state"], "waiting");
    }

    #[tokio::test]
    async fn quantizes_metrics_filters_want_and_wakes_immediately_for_overlays() {
        let store = SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        store.set("sys.cpu", "10").unwrap();
        store.set("docker.up", "5").unwrap();

        let (tx, mut rx) = mpsc::channel(32);
        let handle = ActiveDevice {
            id: "rp2040-1".into(),
            capabilities: Capabilities {
                // 5x5 matrix omits host.name and docker.* and runs at 2 Hz (500ms)
                want: vec!["sys.cpu".into(), "cfg.".into()],
                hz: 2,
                max_line: 128,
                ..Capabilities::default()
            },
            tx,
        };
        let (shut_tx, shut_rx) = watch::channel(false);

        let task = tokio::spawn(drive_device(
            handle,
            store.clone(),
            Duration::from_secs(60),
            shut_rx,
        ));

        // 1. Initial snapshot contains ONLY sys.cpu (no host.name, no docker.up).
        let first = rx.recv().await.unwrap();
        let mut expected = BTreeMap::new();
        expected.insert("sys.cpu".into(), "10".into());
        assert_eq!(first, DeviceFrame::Snap(expected));

        // 2. Burst of metric updates coalesces, while urgent warn arrives immediately.
        store.set("sys.cpu", "20").unwrap();
        store.set("sys.cpu", "30").unwrap();
        store.emit(EventLevel::Warn, "cpu.load", "96").unwrap();

        let evt = tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .expect("overlay should bypass metric throttle")
            .unwrap();
        assert_eq!(
            evt,
            DeviceFrame::Evt {
                level: "warn".into(),
                key: "cpu.load".into(),
                text: "96".into(),
            }
        );

        // 3. Coalesced metric diff arrives after quantization window with final value "30".
        let put = tokio::time::timeout(Duration::from_millis(800), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            put,
            DeviceFrame::Put {
                key: "sys.cpu".into(),
                value: "30".into(),
            }
        );

        // The serial transport owns the final bye, even when the queue is full.
        let _ = shut_tx.send(true);
        assert!(
            tokio::time::timeout(Duration::from_millis(200), rx.recv())
                .await
                .unwrap()
                .is_none()
        );
        task.await.unwrap();
    }

    #[test]
    fn oversubscribed_snapshot_preserves_essential_config_host_and_metrics() {
        let store = SnapshotStore::new(
            "stone-obsidian-summit".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        // Flood with 18 optional keys that sort alphabetically BEFORE host.name and sys.*
        for i in 0..18 {
            store
                .set(&format!("app.metric_{i:02}"), &format!("val-{i}"))
                .unwrap();
        }
        // Add an overlong key (>32B) and an overlong value (>64B)
        store
            .set(
                "app.this_key_is_way_longer_than_thirty_two_bytes",
                "dropped",
            )
            .unwrap();
        store.set("progress.label", &"x".repeat(90)).unwrap();
        // Essential settings + core host telemetry
        store.set("cfg.rotation", "90").unwrap();
        store.set("cfg.brightness", "255").unwrap();
        store.set("cfg.quiet", "0").unwrap();
        store.set("sys.cpu", "42").unwrap();
        store.set("sys.mem", "61").unwrap();
        store.set("sys.disk", "28").unwrap();
        store.set("sys.gpu", "15").unwrap();

        let caps = Capabilities {
            want: vec!["".into()],
            hz: 5,
            max_line: 128,
            max_entries: 16,
            max_key: 32,
            max_val: 64,
            faces: vec!["slate".into()],
        };

        let snap = store.current();
        let projected = project_snapshot(&snap, "esp8266-a1", &caps);
        assert_eq!(projected.len(), 16);

        // Every essential reading must survive oversubscription.
        assert_eq!(
            projected.get("cfg.rotation").map(String::as_str),
            Some("90")
        );
        assert_eq!(
            projected.get("cfg.brightness").map(String::as_str),
            Some("255")
        );
        assert_eq!(projected.get("cfg.quiet").map(String::as_str), Some("0"));
        assert_eq!(
            projected.get("host.name").map(String::as_str),
            Some("stone-obsidian-summit")
        );
        assert_eq!(projected.get("sys.cpu").map(String::as_str), Some("42"));
        assert_eq!(projected.get("sys.mem").map(String::as_str), Some("61"));
        assert_eq!(projected.get("sys.disk").map(String::as_str), Some("28"));
        assert_eq!(projected.get("sys.gpu").map(String::as_str), Some("15"));

        // Overlong key must be excluded; overlong value must be truncated to <= 64B.
        assert!(!projected.contains_key("app.this_key_is_way_longer_than_thirty_two_bytes"));
        assert_eq!(projected.get("progress.label").unwrap().len(), 64);

        // Encoded wire lines must all fit within max_line and preserve key/val budgets.
        let lines = crate::device::protocol::encode_frame(&DeviceFrame::Snap(projected), 128);
        assert_eq!(lines.first().map(String::as_str), Some("snap\n"));
        assert_eq!(lines.last().map(String::as_str), Some("end\n"));
        for line in &lines {
            assert!(line.len() <= 128, "line exceeded 128B: {line:?}");
        }
    }

    #[tokio::test]
    async fn deltas_evict_low_priority_key_before_inserting_essential_key() {
        let store = SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        store.set("app.a", "1").unwrap();
        store.set("app.b", "2").unwrap();
        store.set("sys.cpu", "10").unwrap();

        let (tx, mut rx) = mpsc::channel(32);
        let handle = ActiveDevice {
            id: "tiny-1".into(),
            capabilities: Capabilities {
                want: vec!["".into()],
                hz: 50,
                max_line: 128,
                max_entries: 4, // host.name + sys.cpu + app.a + app.b = 4 slots full
                max_key: 32,
                max_val: 64,
                faces: vec!["default".into()],
            },
            tx,
        };
        let (shut_tx, shut_rx) = watch::channel(false);
        let task = tokio::spawn(drive_device(
            handle,
            store.clone(),
            Duration::from_secs(60),
            shut_rx,
        ));

        let DeviceFrame::Snap(initial) = rx.recv().await.unwrap() else {
            panic!("expected initial Snap");
        };
        assert_eq!(initial.len(), 4);
        assert!(initial.contains_key("app.b"));

        // Adding cfg.quiet=1 (tier 0) must evict app.b (Del) BEFORE Put cfg.quiet.
        store.set("cfg.quiet", "1").unwrap();
        let first_delta = tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let second_delta = tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first_delta,
            DeviceFrame::Del {
                key: "app.b".into()
            }
        );
        assert_eq!(
            second_delta,
            DeviceFrame::Put {
                key: "cfg.quiet".into(),
                value: "1".into()
            }
        );

        let _ = shut_tx.send(true);
        let _ = task.await;
    }
}
