//! Ingest bounded context — inbound commands, loopback HTTP (`/api/v1/*` and
//! optional static `/app/*`), and lightweight stdio MCP.
//!
//! Depends ONLY on `snapshot` and `device`.

pub mod http_api;
pub mod http_app;
pub mod mcp;

use crate::snapshot::{EventLevel, SnapshotStore};

/// Execute a single plain-text Suzu command line against `SnapshotStore`.
/// Returns `Ok(())` (wire reply `ok`) or `Err(reason)` (wire reply `err <reason>`).
pub fn execute_line(store: &SnapshotStore, line: &str) -> Result<(), String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let (verb, rest) = split_first_word(trimmed);
    match verb {
        "info" | "ok" | "warn" | "error" => {
            let level = EventLevel::parse(verb).expect("matched level");
            let (key, text) = split_first_word(rest);
            if key.is_empty() {
                return Err("usage: <info|ok|warn|error> <key> [text]".into());
            }
            store.emit(level, key, text).map_err(str::to_string)?;
            Ok(())
        }
        "set" => {
            let (key, value) = split_first_word(rest);
            if key.is_empty() {
                return Err("usage: set <key> <value>".into());
            }
            store.set(key, value).map_err(str::to_string)?;
            Ok(())
        }
        "del" => {
            let (key, extra) = split_first_word(rest);
            if key.is_empty() || !extra.is_empty() {
                return Err("usage: del <key>".into());
            }
            store.del(key).map_err(str::to_string)?;
            Ok(())
        }
        "quiet" => match rest.trim() {
            "on" | "1" | "true" => {
                store.set("cfg.quiet", "1").map_err(str::to_string)?;
                Ok(())
            }
            "off" | "0" | "false" => {
                store.set("cfg.quiet", "0").map_err(str::to_string)?;
                Ok(())
            }
            _ => Err("usage: quiet on|off".into()),
        },
        _ => Err(format!("unknown verb '{verb}'")),
    }
}

/// Execute a multi-line command batch. Returns `(all_ok, reply_lines)`.
pub fn execute_batch(store: &SnapshotStore, body: &str) -> (bool, Vec<String>) {
    let mut all_ok = true;
    let mut replies = Vec::new();
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match execute_line(store, line) {
            Ok(()) => replies.push("ok".into()),
            Err(reason) => {
                all_ok = false;
                replies.push(format!("err {reason}"));
            }
        }
    }
    (all_ok, replies)
}

fn split_first_word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    match s.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&s[..idx], s[idx..].trim_start()),
        None => (s, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn store() -> SnapshotStore {
        SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        )
    }

    #[test]
    fn executes_events_metrics_and_quiet() {
        let s = store();
        let (ok, replies) = execute_batch(
            &s,
            "set docker.up 12\nwarn cpu.load 96\nquiet on\ndel docker.up\n",
        );
        assert!(ok);
        assert_eq!(replies, vec!["ok", "ok", "ok", "ok"]);
        let snap = s.current();
        assert!(!snap.metrics.contains_key("docker.up"));
        assert_eq!(snap.metrics.get("cfg.quiet").map(String::as_str), Some("1"));
        assert_eq!(snap.overlay.as_ref().unwrap().key, "cpu.load");
        assert_eq!(snap.overlay.as_ref().unwrap().text, "96");
    }

    #[test]
    fn reports_per_line_errors_without_aborting_batch() {
        let s = store();
        let (ok, replies) = execute_batch(&s, "bogus foo\nset ok.key 1\n");
        assert!(!ok);
        assert!(replies[0].starts_with("err "));
        assert_eq!(replies[1], "ok");
    }
}
