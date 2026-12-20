---
trigger: glob
globs: "crates/suzu/src/{snapshot,composer}/**/*.rs"
description: "Domain invariants for the pure snapshot core and rate-quantized composer."
---

# Snapshot & Composer Rules

- **`snapshot` is pure synchronous domain logic:** Never import `sensor`, `ingest`, `device`, `composer`, or `config`. Never perform disk, network, or serial I/O.
- **Deterministic testing:** Expose `*_at(..., now: Instant)` methods so TTL expiry, severity preemption, and ring-buffer caps test without sleeps.
- **Deduplicate unchanged writes:** `SnapshotStore::set` refreshes TTL on identical values but only publishes a new `Arc<Snapshot>` when a key is inserted or its value changes.
- **Severity-aware timed overlays:** `EventLevel` orders `Info < Ok < Warn < Error`. Preempt active overlay only if expired or `new.level >= active.level`. Always append every event to the 50-entry ring buffer.
- **`composer` depends only on `snapshot` and `device`:**
  - Respect each device's `hz` rate limit (`min_interval = 1000 / hz` ms) for metric updates.
  - Bypass the metric throttle immediately when `overlay.seq` advances.
  - Send `DeviceFrame::Snap` on attach and every 10 s for keepalive/dropped-delete repair.
  - Send `DeviceFrame::Bye` to all active devices on graceful shutdown.
