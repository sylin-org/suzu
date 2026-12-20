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
pub const MAX_KEY_BYTES: usize = 64;
pub const MAX_VALUE_BYTES: usize = 256;
pub const MAX_EVENT_RING: usize = 50;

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
}

/// Immutable domain snapshot shared across all consumers via `watch`.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub host_name: String,
    pub metrics: BTreeMap<String, String>,
    pub overlay: Option<OverlayEvent>,
    pub recent_events: VecDeque<LogEntry>,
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
        let quiet = self.metrics.get("cfg.quiet").is_some_and(|v| v == "1");
        SnapshotView {
            host_name: self.host_name.clone(),
            quiet,
            metrics: self.metrics.clone(),
            overlay,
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
    overlay: Option<OverlayEvent>,
    recent_events: VecDeque<LogEntry>,
    next_seq: u64,
    ttl_rules: BTreeMap<String, u64>,
    overlay_duration: Duration,
}

impl Inner {
    fn ttl_for(&self, key: &str) -> Option<Duration> {
        let (_, bare) = split_scope(key);
        if bare == "host.name" || bare.starts_with("cfg.") {
            return None;
        }
        let secs = self
            .ttl_rules
            .iter()
            .filter(|(p, _)| *p != "*" && bare.starts_with(p.as_str()))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, s)| *s)
            .or_else(|| self.ttl_rules.get("*").copied())
            .unwrap_or(3600);
        Some(Duration::from_secs(secs.clamp(1, 86_400)))
    }

    fn build_snapshot(&self, now: Instant) -> Arc<Snapshot> {
        let mut metrics = BTreeMap::new();
        for (k, entry) in &self.entries {
            if entry.expires_at.is_none_or(|exp| exp > now) {
                metrics.insert(k.clone(), entry.value.clone());
            }
        }
        let overlay = self
            .overlay
            .as_ref()
            .filter(|e| e.expires_at > now)
            .cloned();
        Arc::new(Snapshot {
            host_name: self.host_name.clone(),
            metrics,
            overlay,
            recent_events: self.recent_events.clone(),
        })
    }
}

#[derive(Clone)]
pub struct SnapshotStore {
    inner: Arc<Mutex<Inner>>,
    tx: watch::Sender<Arc<Snapshot>>,
}

impl SnapshotStore {
    pub fn new(
        host_name: String,
        ttl_rules: BTreeMap<String, u64>,
        overlay_duration: Duration,
        initial_keys: &BTreeMap<String, String>,
    ) -> Self {
        let mut entries = BTreeMap::new();
        entries.insert(
            "host.name".into(),
            Entry {
                value: sanitize_value(&host_name),
                expires_at: None,
            },
        );
        for (k, v) in initial_keys {
            if validate_key(k).is_ok() && v.len() <= MAX_VALUE_BYTES {
                entries.insert(
                    k.clone(),
                    Entry {
                        value: sanitize_value(v),
                        expires_at: None,
                    },
                );
            }
        }
        let inner = Inner {
            host_name,
            entries,
            overlay: None,
            recent_events: VecDeque::with_capacity(MAX_EVENT_RING),
            next_seq: 1,
            ttl_rules,
            overlay_duration,
        };
        let initial = inner.build_snapshot(Instant::now());
        let (tx, _rx) = watch::channel(initial);
        Self {
            inner: Arc::new(Mutex::new(inner)),
            tx,
        }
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
        validate_key(key)?;
        if value.len() > MAX_VALUE_BYTES {
            return Err("value too long");
        }
        let clean = sanitize_value(value);
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let is_new = !guard.entries.contains_key(key);
        if is_new && guard.entries.len() >= MAX_KEYS {
            return Err("board full");
        }
        let expires_at = guard.ttl_for(key).map(|ttl| now + ttl);
        let changed = match guard.entries.get_mut(key) {
            Some(existing) => {
                let diff = existing.value != clean;
                existing.value = clean;
                existing.expires_at = expires_at;
                diff
            }
            None => {
                guard.entries.insert(
                    key.to_string(),
                    Entry {
                        value: clean,
                        expires_at,
                    },
                );
                true
            }
        };
        if changed {
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        Ok(changed)
    }

    pub fn del(&self, key: &str) -> Result<bool, &'static str> {
        self.del_at(key, Instant::now())
    }

    pub fn del_at(&self, key: &str, now: Instant) -> Result<bool, &'static str> {
        validate_key(key)?;
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let removed = guard.entries.remove(key).is_some();
        if removed {
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        Ok(removed)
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
        let seq = guard.next_seq;
        guard.next_seq += 1;

        if guard.recent_events.len() >= MAX_EVENT_RING {
            guard.recent_events.pop_front();
        }
        guard.recent_events.push_back(LogEntry {
            seq,
            level,
            key: key.to_string(),
            text: clean.clone(),
            at_unix_ms,
        });

        let should_preempt = match &guard.overlay {
            None => true,
            Some(active) => active.expires_at <= now || level >= active.level,
        };
        if should_preempt {
            guard.overlay = Some(OverlayEvent {
                seq,
                level,
                key: key.to_string(),
                text: clean,
                at_unix_ms,
                expires_at: now + guard.overlay_duration,
            });
        }

        let snap = guard.build_snapshot(now);
        let _ = self.tx.send_replace(snap);
        Ok(seq)
    }

    pub fn sweep(&self) -> usize {
        self.sweep_at(Instant::now())
    }

    pub fn sweep_at(&self, now: Instant) -> usize {
        let mut guard = self.inner.lock().expect("snapshot lock poisoned");
        let before = guard.entries.len();
        guard
            .entries
            .retain(|_, entry| entry.expires_at.is_none_or(|exp| exp > now));
        let expired_keys = before - guard.entries.len();
        let expired_overlay = guard
            .overlay
            .as_ref()
            .is_some_and(|evt| evt.expires_at <= now);
        if expired_overlay {
            guard.overlay = None;
        }
        if expired_keys > 0 || expired_overlay {
            let snap = guard.build_snapshot(now);
            let _ = self.tx.send_replace(snap);
        }
        expired_keys + usize::from(expired_overlay)
    }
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
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'))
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

fn sanitize_value(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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
}
