//! Snapshot bounded context — pure in-memory domain core.
//!
//! Zero I/O, zero dependencies on other Suzu contexts. Sources write into
//! `SnapshotStore`, which publishes immutable `Arc<Snapshot>` values via a
//! `tokio::sync::watch` channel for rate-quantized consumers.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

pub const MAX_KEYS: usize = 512;
/// A disappearing device must be able to publish again even after producer churn.
const RESERVED_SLOTS: [&str; 6] = [
    "host.name",
    "sys.cpu",
    "sys.mem",
    "sys.disk",
    "sys.hot",
    "sys.gpu",
];

pub fn validate_seeds(keys: &BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in keys {
        if is_reserved_badge_key(key) {
            return Err(format!("{key} is computed and cannot be seeded"));
        }
        validate_key(key)
            .and_then(|_| normalized_value(key, value))
            .map_err(|e| format!("invalid setting {key}: {e}"))?;
    }
    let needed = keys.len()
        + RESERVED_SLOTS
            .iter()
            .filter(|k| !keys.contains_key(**k))
            .count();
    if needed > MAX_KEYS {
        return Err(format!(
            "configured keys need {needed} slots including host and telemetry, maximum {MAX_KEYS}"
        ));
    }
    Ok(())
}
pub const MAX_KEY_BYTES: usize = 64;
pub const MAX_VALUE_BYTES: usize = 256;
pub const MAX_EVENT_RING: usize = 50;
pub const MAX_ACTIVITIES: usize = 32;
pub const DEFAULT_ACTIVITY_TTL_SECS: u64 = 30;
pub const MAX_BADGES: usize = 8;
pub const DEFAULT_BADGE_TTL_SECS: u64 = 600;

/// Canonical curated badge vocabulary.
pub const BADGE_NAMES: &[&str] = &[
    "lock", "alert", "bell", "sync", "eye", "bolt", "heart", "wrench",
];

/// Resolve a badge name or friendly alias to its canonical wire name.
pub fn canonical_badge_name(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lock" | "padlock" => Some("lock"),
        "alert" | "exclamation" | "warn" | "warning" => Some("alert"),
        "bell" => Some("bell"),
        "sync" | "reload" | "refresh" => Some("sync"),
        "eye" | "watch" => Some("eye"),
        "bolt" | "zap" | "lightning" => Some("bolt"),
        "heart" | "health" => Some("heart"),
        "wrench" | "tool" | "tools" => Some("wrench"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeEntry {
    pub name: &'static str,
    pub updated_at: Instant,
    pub updated_unix_ms: u64,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadgeView {
    pub name: String,
    pub updated_unix_ms: u64,
    pub remaining_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityState {
    /// Routine background work in progress (build, backup, sync).
    Running = 0,
    /// Work paused awaiting human input or approval (outranks `Running`).
    Waiting = 1,
}

impl ActivityState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    pub id: String,
    pub state: ActivityState,
    pub label: String,
    pub pct: Option<u8>,
    pub updated_at: Instant,
    pub updated_unix_ms: u64,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityView {
    pub id: String,
    pub state: ActivityState,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pct: Option<u8>,
    pub updated_unix_ms: u64,
    pub remaining_ms: u64,
    /// Total number of currently live activities (including this winner).
    #[serde(default)]
    pub active_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventLevel {
    Info = 0,
    Ok = 1,
    Warn = 2,
    Error = 3,
}

impl EventLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "info" => Some(Self::Info),
            "ok" => Some(Self::Ok),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayEvent {
    pub seq: u64,
    pub level: EventLevel,
    pub key: String,
    pub text: String,
    pub at_unix_ms: u64,
    pub expires_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub seq: u64,
    pub level: EventLevel,
    pub key: String,
    pub text: String,
    pub at_unix_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayView {
    pub seq: u64,
    pub level: EventLevel,
    pub key: String,
    pub text: String,
    pub at_unix_ms: u64,
    pub remaining_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotView {
    pub host_name: String,
    pub quiet: bool,
    pub metrics: BTreeMap<String, String>,
    pub overlay: Option<OverlayView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<ActivityView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub badges: Vec<BadgeView>,
}

/// Immutable domain snapshot shared across all consumers via `watch`.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub host_name: String,
    pub metrics: BTreeMap<String, String>,
    pub overlay: Option<OverlayEvent>,
    pub activity: Option<(Activity, usize)>,
    pub badges: Vec<BadgeEntry>,
    pub recent_events: Arc<VecDeque<LogEntry>>,
}

impl Snapshot {
    pub fn view_at(&self, now: Instant) -> SnapshotView {
        let overlay = self.overlay.as_ref().and_then(|evt| {
            evt.expires_at
                .checked_duration_since(now)
                .map(|rem| OverlayView {
                    seq: evt.seq,
                    level: evt.level,
                    key: evt.key.clone(),
                    text: evt.text.clone(),
                    at_unix_ms: evt.at_unix_ms,
                    remaining_ms: rem.as_millis() as u64,
                })
        });
        let activity = self.activity.as_ref().and_then(|(act, count)| {
            act.expires_at
                .checked_duration_since(now)
                .map(|rem| ActivityView {
                    id: act.id.clone(),
                    state: act.state,
                    label: act.label.clone(),
                    pct: act.pct,
                    updated_unix_ms: act.updated_unix_ms,
                    remaining_ms: rem.as_millis() as u64,
                    active_count: *count,
                })
        });
        let badges = self
            .badges
            .iter()
            .filter_map(|b| {
                b.expires_at
                    .checked_duration_since(now)
                    .map(|rem| BadgeView {
                        name: b.name.to_string(),
                        updated_unix_ms: b.updated_unix_ms,
                        remaining_ms: rem.as_millis() as u64,
                    })
            })
            .collect();
        let quiet = self.metrics.get("cfg.quiet").is_some_and(|v| v == "1");
        SnapshotView {
            host_name: self.host_name.clone(),
            quiet,
            metrics: self.metrics.clone(),
            overlay,
            activity,
            badges,
        }
    }

    /// Resolve keys visible to a specific device chip-id:
    /// `@<chip-id>/<key>` overrides unscoped `<key>`; other devices' scopes are hidden.
    pub fn resolved_for_device(&self, chip_id: &str) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        // First pass: unscoped keys.
        for (k, v) in &self.metrics {
            if split_scope(k).0.is_none() {
                out.insert(k.clone(), v.clone());
            }
        }
        // Second pass: keys scoped specifically to this chip-id win.
        for (k, v) in &self.metrics {
            if let (Some(scope), bare) = split_scope(k)
                && scope == chip_id
            {
                out.insert(bare.to_string(), v.clone());
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
struct Entry {
    value: String,
    expires_at: Option<Instant>,
}

struct Inner {
    host_name: String,
    entries: BTreeMap<String, Entry>,
    // Keep producer cancellations separate from routine wrapper completions.
    cleared_runs: BTreeMap<String, Instant>,
    completed_runs: VecDeque<String>,
    activities: BTreeMap<String, Activity>,
    badges: Vec<BadgeEntry>,
    overlay: Option<OverlayEvent>,
    recent_events: Arc<VecDeque<LogEntry>>,
    next_seq: u64,
    ttl_rules: BTreeMap<String, u64>,
    overlay_duration: Duration,
}

impl Inner {
    fn remember_completion(&mut self, key: String) {
        if self.completed_runs.len() >= MAX_ACTIVITIES * 2 {
            self.completed_runs.pop_front();
        }
        self.completed_runs.push_back(key);
    }

    fn clear_id(&mut self, id: &str) -> bool {
        let removed: Vec<_> = self
            .activities
            .iter()
            .filter(|(_, a)| a.id == id)
            .map(|(k, _)| k.clone())
            .collect();
        let changed = !removed.is_empty();
        for k in removed {
            self.activities.remove(&k);
            if k != id {
                // At most 10 s between heartbeats. Allow two missed reports.
                self.cleared_runs
                    .insert(k, Instant::now() + Duration::from_secs(30));
            }
        }
        changed
    }

    fn push_event(
        &mut self,
        level: EventLevel,
        key: &str,
        clean: String,
        now: Instant,
        at_unix_ms: u64,
    ) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;

        let ring = Arc::make_mut(&mut self.recent_events);
        if ring.len() >= MAX_EVENT_RING {
            ring.pop_front();
        }
        ring.push_back(LogEntry {
            seq,
            level,
            key: key.to_string(),
            text: clean.clone(),
            at_unix_ms,
        });

        let should_preempt = match &self.overlay {
            None => true,
            Some(active) => active.expires_at <= now || level >= active.level,
        };
        if should_preempt {
            self.overlay = Some(OverlayEvent {
                seq,
                level,
                key: key.to_string(),
                text: clean,
                at_unix_ms,
                expires_at: now + self.overlay_duration,
            });
        }

        seq
    }

    fn activity_ttl(&self) -> Duration {
        let secs = self
            .ttl_rules
            .get("progress.")
            .copied()
            .unwrap_or(DEFAULT_ACTIVITY_TTL_SECS);
        Duration::from_secs(secs.clamp(1, 86_400))
    }

    fn badge_ttl(&self) -> Duration {
        let secs = self
            .ttl_rules
            .get("badge.")
            .copied()
            .unwrap_or(DEFAULT_BADGE_TTL_SECS);
        Duration::from_secs(secs.clamp(1, 86_400))
    }

    fn winning_activity(&self, now: Instant) -> Option<(Activity, usize)> {
        let live: Vec<&Activity> = self
            .activities
            .values()
            .filter(|a| a.expires_at > now)
            .collect();
        let count = live.len();
        let winner = live.into_iter().max_by(|a, b| {
            a.state
                .cmp(&b.state)
                .then_with(|| a.updated_at.cmp(&b.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        })?;
        Some((winner.clone(), count))
    }

    fn build_snapshot(&self, now: Instant) -> Arc<Snapshot> {
        let mut metrics = BTreeMap::new();
        for (k, entry) in &self.entries {
            if entry.expires_at.is_none_or(|exp| exp > now) {
                metrics.insert(k.clone(), entry.value.clone());
            }
        }
        let host_name = metrics
            .entry("host.name".into())
            .or_insert_with(|| self.host_name.clone())
            .clone();
        let activity = self.winning_activity(now);
        // Project the winning activity onto standard `progress.*` keys so existing
        // serial firmwares and simple consumers render it without protocol breakage.
        if let Some((ref act, count)) = activity {
            metrics.retain(|key, _| {
                !matches!(
                    split_scope(key).1,
                    "progress.id"
                        | "progress.state"
                        | "progress.label"
                        | "progress.pct"
                        | "progress.count"
                )
            });
            metrics.insert("progress.id".into(), act.id.clone());
            metrics.insert("progress.state".into(), act.state.as_str().into());
            metrics.insert("progress.label".into(), act.label.clone());
            if let Some(pct) = act.pct {
                metrics.insert("progress.pct".into(), pct.to_string());
            }
            if count > 1 {
                metrics.insert("progress.count".into(), count.to_string());
            }
        }
        let badges: Vec<BadgeEntry> = self
            .badges
            .iter()
            .filter(|b| b.expires_at > now)
            .cloned()
            .collect();
        if !badges.is_empty() {
            let csv = badges.iter().map(|b| b.name).collect::<Vec<_>>().join(",");
            metrics.insert("badge.active".into(), csv);
        } else {
            metrics.remove("badge.active");
        }
        let overlay = self
            .overlay
            .as_ref()
            .filter(|e| e.expires_at > now)
            .cloned();
        Arc::new(Snapshot {
            host_name,
            metrics,
            overlay,
            activity,
            badges,
            recent_events: self.recent_events.clone(),
        })
    }
}

#[derive(Clone)]
pub struct SnapshotStore {
    inner: Arc<Mutex<Inner>>,
    tx: watch::Sender<Arc<Snapshot>>,
    last_sample: Arc<Mutex<Option<Instant>>>,
}

impl SnapshotStore {
    pub fn new(
        host_name: String,
        ttl_rules: BTreeMap<String, u64>,
        overlay_duration: Duration,
        initial_keys: &BTreeMap<String, String>,
    ) -> Self {
        Self::try_new(host_name, ttl_rules, overlay_duration, initial_keys)
            .expect("invalid initial snapshot")
    }

    pub fn try_new(
        host_name: String,
        ttl_rules: BTreeMap<String, u64>,
        overlay_duration: Duration,
        initial_keys: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        validate_seeds(initial_keys)?;
        let mut entries = BTreeMap::new();
        entries.insert(
            "host.name".into(),
            Entry {
                value: sanitize_value(&host_name),
                expires_at: None,
            },
        );
        for (k, v) in initial_keys {
            entries.insert(
                k.clone(),
                Entry {
                    value: sanitize_value(normalized_value(k, v)?),
                    expires_at: None,
                },
            );
        }
        let inner = Inner {
            host_name: sanitize_value(&host_name),
            entries,
            cleared_runs: BTreeMap::new(),
            completed_runs: VecDeque::new(),
            activities: BTreeMap::new(),
            badges: Vec::new(),
            overlay: None,
            recent_events: Arc::new(VecDeque::with_capacity(MAX_EVENT_RING)),
            next_seq: 1,
            ttl_rules,
            overlay_duration,
        };
        let initial = inner.build_snapshot(Instant::now());
        let (tx, _rx) = watch::channel(initial);
        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
            last_sample: Default::default(),
            tx,
        })
    }

    pub fn publish_sample_at(
        &self,
        updates: &[(&str, Option<&str>)],
        now: Instant,
    ) -> Result<bool, &'static str> {
        let changed = self.apply_at(updates, now)?;
        *self.last_sample.lock().expect("sample timestamp") = Some(now);
        Ok(changed)
    }

    pub fn sample_age(&self, now: Instant) -> Option<Duration> {
        self.last_sample
            .lock()
            .expect("sample timestamp")
            .map(|at| now.saturating_duration_since(at))
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.tx.subscribe()
    }

    pub fn current(&self) -> Arc<Snapshot> {
        self.tx.borrow().clone()
    }

    pub fn set(&self, key: &str, value: &str) -> Result<bool, &'static str> {
        self.set_at(key, value, Instant::now())
    }

    pub fn set_at(&self, key: &str, value: &str, now: Instant) -> Result<bool, &'static str> {
        self.apply_at(&[(key, Some(value))], now)
    }

    pub fn del(&self, key: &str) -> Result<bool, &'static str> {
        self.del_at(key, Instant::now())
    }

    pub fn del_at(&self, key: &str, now: Instant) -> Result<bool, &'static str> {
        self.apply_at(&[(key, None)], now)
    }

    /// Validate the entire patch before mutation. A missing value withdraws a key.
    /// Identical samples renew their TTL without waking consumers.
    pub fn apply_at(
        &self,
        updates: &[(&str, Option<&str>)],
        now: Instant,
    ) -> Result<bool, &'static str> {
        for (idx, &(key, value)) in updates.iter().enumerate() {
            validate_key(key)?;
            if is_reserved_badge_key(key) {
                return Err("badge.active is reserved; use the badge command");
            }
            if let Some(v) = value {
                normalized_value(key, v)?;
            }
            if updates[..idx].iter().any(|(other, _)| *other == key) {
                return Err("duplicate key");
            }
        }
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let mut size = guard.entries.len()
            + RESERVED_SLOTS
                .iter()
                .filter(|k| !guard.entries.contains_key(**k))
                .count();
        for &(key, value) in updates {
            if RESERVED_SLOTS.contains(&key) {
                continue;
            }
            match (guard.entries.contains_key(key), value) {
                (true, None) => size -= 1,
                (false, Some(_)) => size += 1,
                _ => {}
            }
        }
        if size > MAX_KEYS {
            return Err("board full");
        }
        let mut changed = false;
        for &(key, value) in updates {
            let Some(value) = value else {
                changed |= guard.entries.remove(key).is_some();
                continue;
            };
            let clean = sanitize_value(normalized_value(key, value)?);
            let expires_at = ttl_for(&guard.ttl_rules, key).map(|ttl| now + ttl);
            match guard.entries.get_mut(key) {
                Some(entry) => {
                    changed |=
                        entry.value != clean || entry.expires_at.is_some_and(|exp| exp <= now);
                    entry.value = clean;
                    entry.expires_at = expires_at;
                }
                None => {
                    guard.entries.insert(
                        key.to_owned(),
                        Entry {
                            value: clean,
                            expires_at,
                        },
                    );
                    changed = true;
                }
            }
        }
        if changed {
            self.tx.send_replace(guard.build_snapshot(now));
        }
        Ok(changed)
    }

    pub fn emit(&self, level: EventLevel, key: &str, text: &str) -> Result<u64, &'static str> {
        self.emit_at(level, key, text, Instant::now(), unix_now_ms())
    }

    pub fn emit_at(
        &self,
        level: EventLevel,
        key: &str,
        text: &str,
        now: Instant,
        at_unix_ms: u64,
    ) -> Result<u64, &'static str> {
        validate_key(key)?;
        if text.len() > MAX_VALUE_BYTES {
            return Err("text too long");
        }
        let clean = sanitize_value(text);
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let seq = guard.push_event(level, key, clean, now, at_unix_ms);
        let snap = guard.build_snapshot(now);
        let _ = self.tx.send_replace(snap);
        Ok(seq)
    }

    pub fn set_activity(
        &self,
        id: &str,
        state: ActivityState,
        label: &str,
        pct: Option<u8>,
    ) -> Result<(), &'static str> {
        self.set_activity_at(id, state, label, pct, Instant::now(), unix_now_ms())
    }

    pub fn set_activity_at(
        &self,
        id: &str,
        state: ActivityState,
        label: &str,
        pct: Option<u8>,
        now: Instant,
        updated_unix_ms: u64,
    ) -> Result<(), &'static str> {
        validate_key(id)?;
        if split_scope(id).0.is_some() {
            return Err("activity id cannot be device-scoped");
        }
        if label.len() > MAX_VALUE_BYTES {
            return Err("label too long");
        }
        if let Some(p) = pct
            && p > 100
        {
            return Err("percentage must be 0..=100");
        }
        let clean_label = activity_label(id, label);

        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        // Drop already-expired activities before checking capacity.
        guard.activities.retain(|_, a| a.expires_at > now);
        if !guard.activities.contains_key(id) && guard.activities.len() >= MAX_ACTIVITIES {
            return Err("too many concurrent activities");
        }
        let expires_at = now + guard.activity_ttl();
        guard.activities.insert(
            id.to_string(),
            Activity {
                id: id.to_string(),
                state,
                label: clean_label,
                pct,
                updated_at: now,
                updated_unix_ms,
                expires_at,
            },
        );
        let snap = guard.build_snapshot(now);
        let _ = self.tx.send_replace(snap);
        Ok(())
    }

    /// A wrapper supplies its label on each heartbeat so daemon restarts
    /// need no persistent queue. Never promote a renewal over another job.
    pub fn report_run(
        &self,
        id: &str,
        owner: &str,
        action: &str,
        text: &str,
    ) -> Result<u64, &'static str> {
        validate_key(id)?;
        if id.starts_with('@')
            || owner.is_empty()
            || owner.len() > 64
            || !owner.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            || text.len() > MAX_VALUE_BYTES
        {
            return Err("invalid run report");
        }
        // '/' cannot occur in an unscoped producer key.
        let key = format!("{id}/{owner}");
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let now = Instant::now();
        guard.cleared_runs.retain(|_, until| *until > now);
        if guard.cleared_runs.contains_key(&key) || guard.completed_runs.contains(&key) {
            return Err("run cleared");
        }
        let ttl = guard.activity_ttl();
        match action {
            "running" => {
                guard.activities.retain(|_, a| a.expires_at > now);
                if let Some(existing) = guard.activities.get_mut(&key) {
                    existing.expires_at = now + ttl;
                } else {
                    // Reserve space for a future explicit clear without ever
                    // evicting another cancellation during its heartbeat window.
                    if guard.activities.len() >= MAX_ACTIVITIES
                        || guard.activities.len() + guard.cleared_runs.len() >= MAX_ACTIVITIES * 4
                    {
                        return Err("too many concurrent activities");
                    }
                    guard.activities.insert(
                        key,
                        Activity {
                            id: id.into(),
                            label: activity_label(id, text),
                            pct: None,
                            state: ActivityState::Running,
                            updated_at: now,
                            updated_unix_ms: unix_now_ms(),
                            expires_at: now + ttl,
                        },
                    );
                }
            }
            "clear" | "done" | "fail" => {
                guard.activities.remove(&key);
                guard.remember_completion(key);
                if action != "clear" {
                    let level = if action == "done" {
                        EventLevel::Ok
                    } else {
                        EventLevel::Error
                    };
                    guard.push_event(level, id, sanitize_value(text), now, unix_now_ms());
                }
            }
            _ => return Err("invalid run action"),
        }
        self.tx.send_replace(guard.build_snapshot(now));
        Ok((ttl.as_millis() as u64 / 3).clamp(250, 10000))
    }

    /// Extend only the lifetime. A heartbeat is neither a state change nor
    /// a reason to steal the display from a more recently updated activity.
    pub fn renew_activity(&self, id: &str) -> Result<(), &'static str> {
        self.renew_activity_at(id, Instant::now())
    }

    fn renew_activity_at(&self, id: &str, now: Instant) -> Result<(), &'static str> {
        validate_key(id)?;
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let ttl = guard.activity_ttl();
        let activity = guard
            .activities
            .get_mut(id)
            .filter(|a| a.expires_at > now)
            .ok_or("activity missing or expired")?;
        activity.expires_at = now + ttl;
        let _ = self.tx.send_replace(guard.build_snapshot(now));
        Ok(())
    }

    pub fn clear_activity(&self, id: &str) -> Result<bool, &'static str> {
        self.clear_activity_at(id, Instant::now())
    }

    pub fn clear_activity_at(&self, id: &str, now: Instant) -> Result<bool, &'static str> {
        validate_key(id)?;
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let removed = guard.clear_id(id);
        if removed {
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        Ok(removed)
    }

    /// Atomically clear an activity and emit its completion/failure overlay event.
    pub fn finish_activity(
        &self,
        id: &str,
        level: EventLevel,
        text: &str,
    ) -> Result<u64, &'static str> {
        self.finish_activity_at(id, level, text, Instant::now(), unix_now_ms())
    }

    pub fn finish_activity_at(
        &self,
        id: &str,
        level: EventLevel,
        text: &str,
        now: Instant,
        at_unix_ms: u64,
    ) -> Result<u64, &'static str> {
        validate_key(id)?;
        if text.len() > MAX_VALUE_BYTES {
            return Err("text too long");
        }
        let clean = sanitize_value(text);
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        guard.clear_id(id);

        let seq = guard.push_event(level, id, clean, now, at_unix_ms);
        let snap = guard.build_snapshot(now);
        let _ = self.tx.send_replace(snap);
        Ok(seq)
    }

    /// Set or silently refresh a curated status badge in stable insertion order.
    pub fn set_badge(&self, raw_name: &str) -> Result<&'static str, &'static str> {
        self.set_badge_at(raw_name, Instant::now(), unix_now_ms())
    }

    pub fn set_badge_at(
        &self,
        raw_name: &str,
        now: Instant,
        updated_unix_ms: u64,
    ) -> Result<&'static str, &'static str> {
        let name = canonical_badge_name(raw_name)
            .ok_or("unknown badge (expected: lock, alert, bell, sync, eye, bolt, heart, wrench)")?;
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        guard.badges.retain(|b| b.expires_at > now);
        let expires_at = now + guard.badge_ttl();
        if let Some(existing) = guard.badges.iter_mut().find(|b| b.name == name) {
            existing.updated_at = now;
            existing.updated_unix_ms = updated_unix_ms;
            existing.expires_at = expires_at;
        } else {
            if guard.badges.len() >= MAX_BADGES {
                return Err("too many active badges");
            }
            guard.badges.push(BadgeEntry {
                name,
                updated_at: now,
                updated_unix_ms,
                expires_at,
            });
        }
        let snap = guard.build_snapshot(now);
        let _ = self.tx.send_replace(snap);
        Ok(name)
    }

    /// Remove a single badge immediately.
    pub fn remove_badge(&self, raw_name: &str) -> Result<bool, &'static str> {
        self.remove_badge_at(raw_name, Instant::now())
    }

    pub fn remove_badge_at(&self, raw_name: &str, now: Instant) -> Result<bool, &'static str> {
        let name = canonical_badge_name(raw_name)
            .ok_or("unknown badge (expected: lock, alert, bell, sync, eye, bolt, heart, wrench)")?;
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let before = guard.badges.len();
        guard
            .badges
            .retain(|b| b.name != name && b.expires_at > now);
        let removed = guard.badges.len() != before;
        if removed {
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        Ok(removed)
    }

    /// Remove all active badges immediately.
    pub fn clear_badges(&self) -> usize {
        self.clear_badges_at(Instant::now())
    }

    pub fn clear_badges_at(&self, now: Instant) -> usize {
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let count = guard.badges.len();
        if count > 0 {
            guard.badges.clear();
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        count
    }

    pub fn sweep(&self) -> usize {
        self.sweep_at(Instant::now())
    }

    pub fn sweep_at(&self, now: Instant) -> usize {
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let before_keys = guard.entries.len();
        guard
            .entries
            .retain(|_, entry| entry.expires_at.is_none_or(|exp| exp > now));
        let expired_keys = before_keys - guard.entries.len();

        let before_acts = guard.activities.len();
        guard.activities.retain(|_, act| act.expires_at > now);
        let expired_acts = before_acts - guard.activities.len();

        let before_badges = guard.badges.len();
        guard.badges.retain(|b| b.expires_at > now);
        let expired_badges = before_badges - guard.badges.len();

        let expired_overlay = guard
            .overlay
            .as_ref()
            .is_some_and(|evt| evt.expires_at <= now);
        if expired_overlay {
            guard.overlay = None;
        }
        if expired_keys > 0 || expired_acts > 0 || expired_badges > 0 || expired_overlay {
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        expired_keys + expired_acts + expired_badges + usize::from(expired_overlay)
    }
}

pub fn ttl_for(rules: &BTreeMap<String, u64>, key: &str) -> Option<Duration> {
    let (_, bare) = split_scope(key);
    if bare == "host.name" || bare.starts_with("cfg.") {
        return None;
    }
    let secs = rules
        .iter()
        .filter(|(p, _)| *p != "*" && bare.starts_with(p.as_str()))
        .max_by_key(|(p, _)| p.len())
        .map(|(_, s)| *s)
        .or_else(|| rules.get("*").copied())
        .unwrap_or(3600);
    Some(Duration::from_secs(secs.clamp(1, 86_400)))
}

pub fn split_scope(key: &str) -> (Option<&str>, &str) {
    if let Some(rest) = key.strip_prefix('@')
        && let Some((scope, bare)) = rest.split_once('/')
    {
        return (Some(scope), bare);
    }
    (None, key)
}

pub fn validate_key(key: &str) -> Result<(), &'static str> {
    let (scope, bare) = split_scope(key);
    if let Some(s) = scope
        && (s.is_empty()
            || s.len() > 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    {
        return Err("invalid device scope");
    }
    if bare.is_empty() || bare.len() > MAX_KEY_BYTES {
        return Err("invalid key length");
    }
    let bytes = bare.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err("key must start with a-z or 0-9");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err("invalid key characters");
    }
    Ok(())
}

pub fn normalized_value<'a>(key: &str, value: &'a str) -> Result<&'a str, &'static str> {
    if value.is_empty() || value.contains('\0') {
        return Err("empty or NUL value; use del to remove a key");
    }
    if value.len() > MAX_VALUE_BYTES {
        return Err("value too long");
    }
    match split_scope(key).1 {
        "cfg.quiet" => match value {
            "true" | "on" | "1" => Ok("1"),
            "false" | "off" | "0" => Ok("0"),
            _ => Err("invalid quiet setting"),
        },
        "cfg.rotation" if !matches!(value, "0" | "90" | "180" | "270") => Err("invalid rotation"),
        "cfg.brightness"
            if !value.bytes().all(|b| b.is_ascii_digit()) || value.parse::<u8>().is_err() =>
        {
            Err("invalid brightness")
        }
        "cfg.face"
            if value.len() > 32
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) =>
        {
            Err("invalid face")
        }
        _ => Ok(value),
    }
}

fn activity_label(id: &str, text: &str) -> String {
    match sanitize_value(text).trim() {
        "" => id.to_owned(),
        label => label.to_owned(),
    }
}

fn sanitize_value(s: &str) -> String {
    s.chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\0') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_reserved_badge_key(key: &str) -> bool {
    split_scope(key).1 == "badge.active"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> SnapshotStore {
        let mut ttls = BTreeMap::new();
        ttls.insert("sys.".into(), 10);
        ttls.insert("*".into(), 60);
        SnapshotStore::new(
            "nas-01".into(),
            ttls,
            Duration::from_secs(6),
            &BTreeMap::new(),
        )
    }

    #[test]
    fn scope_quiet_and_empty_values_are_consistent() {
        let store = test_store();
        store.set("@Unit.1/cfg.quiet", "on").unwrap();
        assert_eq!(
            store.current().resolved_for_device("Unit.1")["cfg.quiet"],
            "1"
        );
        assert!(
            !store
                .current()
                .resolved_for_device("unit.1")
                .contains_key("cfg.quiet")
        );
        for value in ["true", "on", "1"] {
            store.set("cfg.quiet", value).unwrap();
            assert!(store.current().view_at(Instant::now()).quiet);
        }
        for value in ["", "\0", "no\0way"] {
            assert!(store.set("sys.cpu", value).is_err());
        }
        assert!(store.set("cfg.rotation", "45").is_err());
        assert!(store.set("cfg.brightness", "256").is_err());
    }

    #[test]
    fn run_labels_are_trimmed_and_fall_back_to_the_id() {
        for (text, expected) in [
            ("", "build"),
            (" \t\n\r\0 ", "build"),
            ("  step\none  ", "step one"),
        ] {
            let store = test_store();
            store.report_run("build", "aa", "running", text).unwrap();
            assert_eq!(store.current().activity.as_ref().unwrap().0.label, expected);
        }
    }

    #[test]
    fn explicit_clear_survives_unrelated_completions() {
        let store = test_store();
        store.report_run("build", "aa", "running", "one").unwrap();
        store.clear_activity("build").unwrap();
        for i in 0..MAX_ACTIVITIES * 3 {
            store
                .report_run("other", &format!("{i:x}"), "done", "")
                .unwrap();
        }
        assert_eq!(
            store.report_run("build", "aa", "running", "one"),
            Err("run cleared")
        );
        assert!(store.current().activity.is_none());
    }

    #[test]
    fn wrapper_heartbeats_recover_and_never_finish_a_different_owner() {
        let store = test_store();
        let report = |owner, action, label| store.report_run("build", owner, action, label);
        report("aa", "running", "one").unwrap();
        report("bb", "running", "two").unwrap();
        report("aa", "running", "one").unwrap();
        assert_eq!(store.current().activity.as_ref().unwrap().0.label, "two");
        report("aa", "done", "done").unwrap();
        assert_eq!(store.current().activity.as_ref().unwrap().0.label, "two");
        store.sweep_at(Instant::now() + Duration::from_secs(60));
        assert!(store.current().activity.is_none());
        report("bb", "running", "two").unwrap();
        assert_eq!(store.current().activity.as_ref().unwrap().0.label, "two");
        store.clear_activity("build").unwrap();
        assert!(report("bb", "running", "two").is_err());
        assert!(store.current().activity.is_none());
        let restarted = test_store();
        restarted
            .report_run("build", "cc", "running", "job")
            .unwrap();
        assert_eq!(
            restarted.current().activity.as_ref().unwrap().0.label,
            "job"
        );
    }

    #[test]
    fn set_deduplicates_unchanged_values_while_refreshing_ttl() {
        let store = test_store();
        let t0 = Instant::now();
        assert_eq!(store.set_at("sys.cpu", "41", t0), Ok(true));
        // Same value at t+6s does not re-publish, but extends TTL to t+16s.
        assert_eq!(
            store.set_at("sys.cpu", "41", t0 + Duration::from_secs(6)),
            Ok(false)
        );
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(12)), 0);
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(17)), 1);
        assert!(!store.current().metrics.contains_key("sys.cpu"));
    }

    #[test]
    fn severity_preemption_and_ring_buffer() {
        let store = test_store();
        let t0 = Instant::now();
        store
            .emit_at(EventLevel::Warn, "cpu.load", "96", t0, 1000)
            .unwrap();
        // Lower severity Info does not clobber active Warn overlay, but still logs.
        store
            .emit_at(
                EventLevel::Info,
                "backup",
                "started",
                t0 + Duration::from_secs(1),
                2000,
            )
            .unwrap();
        let snap = store.current();
        assert_eq!(snap.overlay.as_ref().unwrap().level, EventLevel::Warn);
        assert_eq!(snap.recent_events.len(), 2);

        // Higher severity Error preempts Warn immediately.
        store
            .emit_at(
                EventLevel::Error,
                "disk",
                "full",
                t0 + Duration::from_secs(2),
                3000,
            )
            .unwrap();
        assert_eq!(
            store.current().overlay.as_ref().unwrap().level,
            EventLevel::Error
        );

        // Sweeps cleanly after duration expires.
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(9)), 1);
        assert!(store.current().overlay.is_none());
    }

    #[test]
    fn scoped_device_keys_override_global_and_hide_foreign_scopes() {
        let store = test_store();
        let t0 = Instant::now();
        store.set_at("cfg.brightness", "80", t0).unwrap();
        store
            .set_at("@esp8266-a1/cfg.brightness", "40", t0)
            .unwrap();
        store.set_at("@esp32-b2/cfg.rotation", "180", t0).unwrap();

        let for_a1 = store.current().resolved_for_device("esp8266-a1");
        assert_eq!(for_a1.get("cfg.brightness").map(String::as_str), Some("40"));
        assert!(!for_a1.contains_key("cfg.rotation"));

        let for_other = store.current().resolved_for_device("rp2040-c3");
        assert_eq!(
            for_other.get("cfg.brightness").map(String::as_str),
            Some("80")
        );
    }

    #[test]
    fn event_ring_caps_at_fifty() {
        let store = test_store();
        let t0 = Instant::now();
        for i in 0..65 {
            store
                .emit_at(EventLevel::Info, "tick", &i.to_string(), t0, i as u64)
                .unwrap();
        }
        let snap = store.current();
        assert_eq!(snap.recent_events.len(), MAX_EVENT_RING);
        assert_eq!(snap.recent_events.front().unwrap().text, "15");
        assert_eq!(snap.recent_events.back().unwrap().text, "64");
    }

    #[test]
    fn heartbeat_preserves_wait_priority_and_never_revives_stale_activities() {
        let s = test_store();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        s.set_activity_at("job", ActivityState::Waiting, "Approve?", None, start, 123)
            .unwrap();
        for tick in 1..=9 {
            s.renew_activity_at("job", at(tick * 10)).unwrap();
            let snap = s.current();
            assert_eq!(snap.metrics["progress.state"], "waiting");
            assert_eq!(snap.metrics["progress.label"], "Approve?");
            assert_eq!(snap.activity.as_ref().unwrap().0.updated_unix_ms, 123);
        }
        s.set_activity_at(
            "job",
            ActivityState::Running,
            "Resumed",
            Some(73),
            at(91),
            456,
        )
        .unwrap();
        s.set_activity_at("other", ActivityState::Running, "Newer", None, at(92), 457)
            .unwrap();
        s.renew_activity_at("job", at(100)).unwrap();
        assert_eq!(s.current().metrics["progress.id"], "other");
        s.clear_activity_at("other", at(101)).unwrap();
        assert!(s.renew_activity_at("other", at(102)).is_err());
        assert_eq!(s.current().metrics["progress.pct"], "73");
        assert!(s.renew_activity_at("job", at(130)).is_err());
        s.sweep_at(at(131));
        assert!(s.current().activity.is_none());
    }

    #[test]
    fn activity_temporarily_owns_all_standard_progress_fields() {
        let store = test_store();
        store.set("progress.label", "old").unwrap();
        store.set("@test/progress.pct", "30").unwrap();
        store.set("progress.count", "9").unwrap();
        store
            .set_activity("job", ActivityState::Running, "current", None)
            .unwrap();
        let view = store.current().resolved_for_device("test");
        assert_eq!(view["progress.label"], "current");
        assert!(!view.contains_key("progress.pct") && !view.contains_key("progress.count"));
        store.clear_activity("job").unwrap();
        assert_eq!(
            store.current().resolved_for_device("test")["progress.pct"],
            "30"
        );
        assert_eq!(store.current().metrics["progress.label"], "old");
    }

    #[test]
    fn batch_is_atomic_even_at_capacity() {
        let store = test_store();
        for i in 0..MAX_KEYS - RESERVED_SLOTS.len() {
            store.set(&format!("k{i}"), "v").unwrap();
        }
        let before = store.current();
        let now = Instant::now();
        assert_eq!(
            store.apply_at(&[("k0", Some("changed")), ("new", Some("1"))], now),
            Err("board full")
        );
        assert!(
            store
                .apply_at(&[("k0", None), ("k0", Some("v"))], now)
                .is_err()
        );
        assert!(Arc::ptr_eq(&before, &store.current()));
        store
            .apply_at(&[("new", Some("1")), ("k1", None)], now)
            .unwrap();
        assert_eq!(store.current().metrics["k0"], "v");
        assert_eq!(store.current().metrics["new"], "1");
    }

    #[test]
    fn activity_priority_refresh_completion_and_auto_expiry() {
        let store = test_store();
        let t0 = Instant::now();

        // Start a routine running activity with percentage.
        store
            .set_activity_at(
                "backup",
                ActivityState::Running,
                "restic /data",
                Some(35),
                t0,
                1000,
            )
            .unwrap();
        let snap = store.current();
        let (act, count) = snap.activity.as_ref().unwrap();
        assert_eq!(act.id, "backup");
        assert_eq!(act.state, ActivityState::Running);
        assert_eq!(act.pct, Some(35));
        assert_eq!(*count, 1);
        assert_eq!(
            snap.metrics.get("progress.label").map(String::as_str),
            Some("restic /data")
        );
        assert_eq!(
            snap.metrics.get("progress.pct").map(String::as_str),
            Some("35")
        );

        // A competing `waiting` activity (e.g. agent awaiting input) wins the display slot!
        store
            .set_activity_at(
                "agent",
                ActivityState::Waiting,
                "Approve deploy?",
                None,
                t0 + Duration::from_secs(2),
                3000,
            )
            .unwrap();
        let snap2 = store.current();
        let (act2, count2) = snap2.activity.as_ref().unwrap();
        assert_eq!(act2.id, "agent");
        assert_eq!(act2.state, ActivityState::Waiting);
        assert_eq!(*count2, 2);
        assert_eq!(
            snap2.metrics.get("progress.state").map(String::as_str),
            Some("waiting")
        );
        assert_eq!(
            snap2.metrics.get("progress.count").map(String::as_str),
            Some("2")
        );

        // Refreshing `backup` extends its TTL without displacing `Waiting` agent.
        store
            .set_activity_at(
                "backup",
                ActivityState::Running,
                "restic /data",
                Some(70),
                t0 + Duration::from_secs(10),
                11000,
            )
            .unwrap();
        assert_eq!(store.current().activity.as_ref().unwrap().0.id, "agent");

        // Completing `agent` emits an `ok` overlay and promotes `backup` back to the slot!
        store
            .finish_activity_at(
                "agent",
                EventLevel::Ok,
                "approved",
                t0 + Duration::from_secs(12),
                13000,
            )
            .unwrap();
        let snap3 = store.current();
        assert_eq!(snap3.overlay.as_ref().unwrap().key, "agent");
        assert_eq!(snap3.activity.as_ref().unwrap().0.id, "backup");
        assert_eq!(snap3.activity.as_ref().unwrap().0.pct, Some(70));

        // If `backup` disappears midway without finishing, sweep expires it cleanly after 30s!
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(35)), 1); // overlay expired, backup alive until t+40s
        assert!(store.current().activity.is_some());
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(41)), 1); // backup expired
        let final_snap = store.current();
        assert!(final_snap.activity.is_none());
        assert!(!final_snap.metrics.contains_key("progress.label"));
        assert!(!final_snap.metrics.contains_key("progress.pct"));
    }

    #[test]
    fn badges_preserve_order_refresh_and_expire_cleanly() {
        let store = SnapshotStore::new(
            "rack-01".into(),
            BTreeMap::from([("badge.".into(), 60)]),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        let t0 = Instant::now();
        assert_eq!(store.set_badge_at("padlock", t0, 1000), Ok("lock"));
        assert_eq!(
            store.set_badge_at("heart", t0 + Duration::from_secs(1), 2000),
            Ok("heart")
        );
        assert_eq!(
            store
                .current()
                .metrics
                .get("badge.active")
                .map(String::as_str),
            Some("lock,heart")
        );

        // Silent refresh extends TTL without shuffling insertion order.
        assert_eq!(
            store.set_badge_at("lock", t0 + Duration::from_secs(10), 11000),
            Ok("lock")
        );
        assert_eq!(
            store
                .current()
                .metrics
                .get("badge.active")
                .map(String::as_str),
            Some("lock,heart")
        );

        // Both use 60 seconds. The renewal moves only the lock's deadline to t0+70s.
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(60)), 0);
        assert_eq!(store.sweep_at(t0 + Duration::from_secs(61)), 1);
        assert_eq!(
            store
                .current()
                .metrics
                .get("badge.active")
                .map(String::as_str),
            Some("lock")
        );

        assert_eq!(store.sweep_at(t0 + Duration::from_secs(70)), 1);
        assert!(!store.current().metrics.contains_key("badge.active"));
        assert!(store.current().badges.is_empty());
    }

    #[test]
    fn badge_active_key_is_reserved_against_manual_set_del_and_config() {
        let initial = BTreeMap::from([
            ("badge.active".into(), "lock".into()),
            ("@esp8266-1/badge.active".into(), "heart".into()),
            ("cfg.quiet".into(), "0".into()),
        ]);
        assert!(validate_seeds(&initial).is_err());
        let store = test_store();
        assert!(!store.current().metrics.contains_key("badge.active"));
        assert!(
            !store
                .current()
                .metrics
                .contains_key("@esp8266-1/badge.active")
        );

        assert!(store.set("badge.active", "lock").is_err());
        assert!(store.set("@esp8266-1/badge.active", "lock").is_err());
        assert!(store.del("badge.active").is_err());
        assert!(store.del("@esp8266-1/badge.active").is_err());

        assert_eq!(store.set_badge("lock"), Ok("lock"));
        assert!(store.clear_badges() > 0);
        assert!(!store.current().metrics.contains_key("badge.active"));
    }
    #[test]
    fn seeds_and_updates_preserve_headroom_and_identity() {
        let mut seeds: BTreeMap<_, _> = (0..MAX_KEYS - RESERVED_SLOTS.len())
            .map(|i| (format!("k{i}"), "1".to_owned()))
            .collect();
        seeds.insert("host.name".into(), "alias".into());
        assert!(validate_seeds(&seeds).is_ok());
        let store = SnapshotStore::new(
            "base".into(),
            BTreeMap::new(),
            Duration::from_secs(5),
            &seeds,
        );
        assert_eq!(store.current().host_name, "alias");
        store.set("host.name", "updated").unwrap();
        assert_eq!(store.current().host_name, "updated");
        store.del("host.name").unwrap();
        assert_eq!(store.current().host_name, "base");
        assert_eq!(store.current().metrics["host.name"], "base");
        store.set("k0", "2").unwrap();
        for key in &RESERVED_SLOTS[1..] {
            store.set(key, "1").unwrap();
        }
        store.del("sys.gpu").unwrap();
        assert!(store.set("extra", "1").is_err());
        store.set("sys.gpu", "2").unwrap();
        assert_eq!(store.current().metrics.len(), MAX_KEYS);
        seeds.insert("extra".into(), "1".into());
        assert!(validate_seeds(&seeds).is_err());
        for n in [511, 512, 513] {
            let too_many = (0..n).map(|i| (format!("k{i}"), "1".to_owned())).collect();
            assert!(validate_seeds(&too_many).is_err());
        }
        assert!(validate_seeds(&BTreeMap::from([("badge.active".into(), "lock".into())])).is_err());
    }
    #[test]
    fn telemetry_heartbeat_survives_unchanged_samples() {
        let store = test_store();
        let now = Instant::now();
        assert_eq!(store.sample_age(now), None);
        store
            .publish_sample_at(&[("sys.cpu", Some("10"))], now)
            .unwrap();
        let next = now + Duration::from_secs(3);
        assert!(
            !store
                .publish_sample_at(&[("sys.cpu", Some("10"))], next)
                .unwrap()
        );
        assert!(
            store
                .publish_sample_at(&[("sys.cpu", Some(""))], next + Duration::from_secs(1))
                .is_err()
        );
        assert_eq!(
            store.sample_age(next + Duration::from_secs(2)),
            Some(Duration::from_secs(2))
        );
    }
}
