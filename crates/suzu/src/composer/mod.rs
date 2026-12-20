//! Composer bounded context — watches `Snapshot` and dispatches rate-quantized,
//! capability-filtered deltas to every active `device` handler.
//!
//! Depends ONLY on `snapshot` and `device`. Zero serial/HTTP/OS I/O.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::device::protocol::DeviceFrame;
use crate::device::{ActiveDevice, DeviceManager};
use crate::snapshot::{Snapshot, SnapshotStore};

pub const SNAPSHOT_REPAIR_INTERVAL: Duration = Duration::from_secs(10);

/// Run the composer supervisor: attaches a rate-quantized projection task for
/// every current and future active device, and sends `bye` on graceful shutdown.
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

    devices.broadcast_bye().await;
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

/// Filter and project a `Snapshot` for one specific device's `want` prefixes
/// and `@<chip-id>/` scope overrides.
pub fn project_snapshot(
    snapshot: &Snapshot,
    chip_id: &str,
    want: &[String],
) -> BTreeMap<String, String> {
    snapshot
        .resolved_for_device(chip_id)
        .into_iter()
        .filter(|(k, _)| matches_want(k, want))
        .collect()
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
    let mut snap_rx = store.subscribe();
    let min_interval =
        Duration::from_millis((1000 / u64::from(handle.capabilities.hz.max(1))).max(16));

    // Initial full snapshot on attach.
    let initial = snap_rx.borrow_and_update().clone();
    let mut last_sent = project_snapshot(&initial, &handle.id, &handle.capabilities.want);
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
                    let projected = project_snapshot(&snap, &handle.id, &handle.capabilities.want);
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
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    let _ = handle.tx.send(DeviceFrame::Bye).await;
                    return;
                }
            }
        }
    }
}

async fn flush_diff(
    handle: &ActiveDevice,
    snap: &Snapshot,
    last_sent: &mut BTreeMap<String, String>,
) -> bool {
    let projected = project_snapshot(snap, &handle.id, &handle.capabilities.want);

    for key in last_sent.keys() {
        if !projected.contains_key(key)
            && handle
                .tx
                .send(DeviceFrame::Del { key: key.clone() })
                .await
                .is_err()
        {
            return false;
        }
    }

    for (key, value) in &projected {
        if last_sent.get(key) != Some(value)
            && handle
                .tx
                .send(DeviceFrame::Put {
                    key: key.clone(),
                    value: value.clone(),
                })
                .await
                .is_err()
        {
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
                faces: vec!["lake".into()],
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

        // 4. Graceful shutdown sends Bye.
        let _ = shut_tx.send(true);
        let bye = tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bye, DeviceFrame::Bye);
        task.await.unwrap();
    }
}
