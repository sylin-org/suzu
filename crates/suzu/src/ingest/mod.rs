//! Ingest bounded context — inbound commands, loopback HTTP (`/api/v1/*` and
//! optional static `/app/*`), and lightweight stdio MCP.
//!
//! Depends ONLY on `snapshot` and `device`.

pub mod http_api;
pub mod http_app;
pub mod mcp;

use crate::snapshot::{ActivityState, EventLevel, SnapshotStore};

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
        "progress" => execute_progress(store, rest),
        "renew" => store.renew_activity(rest).map_err(str::to_string),
        "badge" => execute_badge(store, rest),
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

fn execute_progress(store: &SnapshotStore, rest: &str) -> Result<(), String> {
    let (id, tail) = split_first_word(rest);
    if id.is_empty() {
        return Err("usage: progress <id> [<0..100>%|wait|done|fail|clear] [label/text]".into());
    }
    let (tok, after) = split_first_word(tail);
    match tok {
        "" => store
            .set_activity(id, ActivityState::Running, id, None)
            .map_err(str::to_string),
        "wait" | "waiting" => store
            .set_activity(id, ActivityState::Waiting, after, None)
            .map_err(str::to_string),
        "done" | "ok" => store
            .finish_activity(id, EventLevel::Ok, after)
            .map(|_| ())
            .map_err(str::to_string),
        "fail" | "error" => store
            .finish_activity(id, EventLevel::Error, after)
            .map(|_| ())
            .map_err(str::to_string),
        "clear" | "cancel" => store.clear_activity(id).map(|_| ()).map_err(str::to_string),
        maybe_pct if maybe_pct.ends_with('%') => {
            let num_str = &maybe_pct[..maybe_pct.len() - 1];
            let pct = num_str
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= 100)
                .ok_or_else(|| {
                    format!("invalid progress percentage '{maybe_pct}' (expected 0%..100%)")
                })?;
            store
                .set_activity(id, ActivityState::Running, after, Some(pct))
                .map_err(str::to_string)
        }
        _ => store
            .set_activity(id, ActivityState::Running, tail, None)
            .map_err(str::to_string),
    }
}

fn execute_badge(store: &SnapshotStore, rest: &str) -> Result<(), String> {
    let (name, tail) = split_first_word(rest);
    if name.is_empty() {
        return Err("usage: badge <name> [off] | badge clear".into());
    }
    if name.eq_ignore_ascii_case("clear") {
        if !tail.is_empty() {
            return Err("usage: badge clear".into());
        }
        store.clear_badges();
        return Ok(());
    }
    match tail {
        "" => {
            store.set_badge(name).map_err(str::to_string)?;
            Ok(())
        }
        "off" | "clear" | "del" => {
            store.remove_badge(name).map_err(str::to_string)?;
            Ok(())
        }
        _ => Err("usage: badge <name> [off]".into()),
    }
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
    fn wrapper_renewal_respects_hook_changes_and_completion() {
        let s = store();
        execute_line(&s, "progress build Compiling").unwrap();
        execute_line(&s, "progress build wait Approve?").unwrap();
        execute_line(&s, "renew build").unwrap();
        assert_eq!(s.current().metrics["progress.state"], "waiting");
        execute_line(&s, "progress build done Finished").unwrap();
        assert!(execute_line(&s, "renew build").is_err());
        assert!(s.current().activity.is_none());
        assert!(s.current().overlay.is_some());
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

    #[test]
    fn executes_progress_running_waiting_done_fail_and_clear() {
        let s = store();
        let (ok, replies) = execute_batch(
            &s,
            "progress backup 42% Uploading snapshots\nprogress agent wait Approve deploy?\n",
        );
        assert!(ok);
        assert_eq!(replies, vec!["ok", "ok"]);
        let snap = s.current();
        assert_eq!(snap.activity.as_ref().unwrap().0.id, "agent");
        assert_eq!(
            snap.activity.as_ref().unwrap().0.state,
            ActivityState::Waiting
        );
        assert_eq!(snap.activity.as_ref().unwrap().1, 2);

        assert!(execute_line(&s, "progress agent clear").is_ok());
        let snap2 = s.current();
        assert_eq!(snap2.activity.as_ref().unwrap().0.id, "backup");
        assert_eq!(snap2.activity.as_ref().unwrap().0.pct, Some(42));

        assert!(execute_line(&s, "progress backup done Finished in 12s").is_ok());
        let snap3 = s.current();
        assert!(snap3.activity.is_none());
        assert_eq!(snap3.overlay.as_ref().unwrap().level, EventLevel::Ok);
        assert_eq!(snap3.overlay.as_ref().unwrap().key, "backup");

        assert!(execute_line(&s, "progress build 150% bad").is_err());
    }

    #[test]
    fn executes_badges_with_aliases_off_and_clear() {
        let s = store();
        let (ok, replies) = execute_batch(&s, "badge padlock\nbadge exclamation\nbadge heart\n");
        assert!(ok);
        assert_eq!(replies, vec!["ok", "ok", "ok"]);
        let snap = s.current();
        assert_eq!(
            snap.metrics.get("badge.active").map(String::as_str),
            Some("lock,alert,heart")
        );
        assert_eq!(snap.badges.len(), 3);
        for badge in &snap.badges {
            assert_eq!(
                badge.expires_at - badge.updated_at,
                Duration::from_secs(600)
            );
        }

        // Renewing preserves insertion order (lock stays first).
        assert!(execute_line(&s, "badge lock").is_ok());
        assert_eq!(
            s.current().metrics.get("badge.active").map(String::as_str),
            Some("lock,alert,heart")
        );

        // Removing one badge updates badge.active cleanly.
        assert!(execute_line(&s, "badge alert off").is_ok());
        assert_eq!(
            s.current().metrics.get("badge.active").map(String::as_str),
            Some("lock,heart")
        );

        // Clearing removes badge.active completely.
        assert!(execute_line(&s, "badge clear").is_ok());
        assert!(!s.current().metrics.contains_key("badge.active"));
        assert!(s.current().badges.is_empty());

        assert!(execute_line(&s, "badge unicorn").is_err());
        for arg in ["--ttl 60", "ttl=60", "60", "60s"] {
            assert!(execute_line(&s, &format!("badge lock {arg}")).is_err());
        }
        assert!(execute_line(&s, "set badge.active lock").is_err());
        assert!(execute_line(&s, "del badge.active").is_err());
        assert!(!s.current().metrics.contains_key("badge.active"));
        assert!(s.current().badges.is_empty());
    }
}
