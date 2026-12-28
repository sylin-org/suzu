//! Offline board-pack transcript using the live projection, diff and wire encoder.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{delta_frames, project_snapshot};
use crate::device::manifest::{BoardSpec, Capabilities};
use crate::device::protocol::{self, DeviceFrame};
use crate::snapshot::{ActivityState, Snapshot, SnapshotStore};

#[derive(Debug)]
pub struct BoardSimulation {
    pub lines: Vec<String>,
    pub entry_count: usize,
    pub updated_entry_count: usize,
    pub max_entries: usize,
    pub max_line: usize,
    pub longest_line_bytes: usize,
    pub dropped_keys_count: usize,
    pub errors: Vec<String>,
}

impl BoardSimulation {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

// Optional hi fields are redundant with the board defaults. Omit whole fields
// that would overflow a small line, just as a terse device greeting can.
fn greeting(spec: &BoardSpec, id: &str, caps: &Capabilities, modern: bool) -> String {
    let mut line = format!("hi {id} {} {}", spec.id, spec.firmware_version);
    if modern {
        line.push_str(" counted=1 evtms=1");
        for field in [
            format!(" entries={}", caps.max_entries),
            format!(" key={}", caps.max_key),
            format!(" val={}", caps.max_val),
        ] {
            if line.len() + field.len() < caps.max_line {
                line.push_str(&field);
            }
        }
    }
    for field in [
        format!(" hz={}", caps.hz),
        format!(" max={}", caps.max_line),
        format!(" want={}", caps.want.join(",")),
        format!(" faces={}", caps.faces.join(",")),
    ] {
        if line.len() + field.len() < caps.max_line {
            line.push_str(&field);
        }
    }
    line.push('\n');
    line
}

// The maximum board budgets can equal the producer limits. Inject oversized
// test values only in the private copy passed to the composer.
fn stress_snapshot(store: &SnapshotStore, caps: &Capabilities) -> Snapshot {
    let mut snapshot = (*store.current()).clone();
    let long_key = format!("sys.{}", "x".repeat(caps.max_key - 3));
    snapshot
        .metrics
        .insert(long_key, "should be filtered".into());
    snapshot
        .metrics
        .insert("sys.note".into(), format!("x{}", "é".repeat(caps.max_val)));
    snapshot
}

pub fn simulate_board(spec: &BoardSpec) -> BoardSimulation {
    simulate_profile(spec, false)
}
pub fn simulate_profile(spec: &BoardSpec, modern: bool) -> BoardSimulation {
    let caps = spec.default_capabilities();
    let id = "sim".to_owned();
    let mut lines = vec![greeting(spec, &id, &caps, modern)];
    let mut errors = Vec::new();
    let caps = if let Some(hi) = protocol::parse_hi(&lines[0]) {
        crate::device::manifest::BoardManifest::simulated(spec).resolve_peer(&hi)
    } else {
        errors.push("synthetic greeting cannot be parsed".into());
        caps
    };
    let mut initial = BTreeMap::new();
    for (key, value) in [
        ("cfg.brightness", "191"),
        ("cfg.rotation", "0"),
        ("cfg.quiet", "0"),
        ("sys.cpu", "42"),
        ("sys.mem", "61"),
        ("sys.disk", "55"),
        ("sys.gpu", "18"),
    ] {
        initial.insert(key.to_owned(), value.to_owned());
    }
    if let Some(face) = spec.faces.first() {
        initial.insert("cfg.face".into(), face.clone());
    }
    for i in 0..20 {
        initial.insert(format!("app.extra_{i:02}"), i.to_string());
    }
    // The official packs exclude app.*. Exercise entry pressure there too.
    for i in 0..4 {
        initial.insert(format!("sys.zz_{i}"), i.to_string());
    }
    let store = SnapshotStore::new(
        "suzu-sim-host".into(),
        BTreeMap::new(),
        Duration::from_secs(6),
        &initial,
    );
    let now = Instant::now();
    store
        .set_activity_at(
            "backup",
            ActivityState::Running,
            "Copying café archive",
            Some(68),
            now,
            0,
        )
        .expect("static activity");
    for name in ["lock", "sync"] {
        store.set_badge_at(name, now, 0).expect("static badge");
    }
    let snapshot = stress_snapshot(&store, &caps);
    let first = project_snapshot(&snapshot, &id, &caps);
    // Count only otherwise eligible keys lost to capacity, not unwanted keys.
    let uncapped = Capabilities {
        max_entries: usize::MAX,
        ..caps.clone()
    };
    let dropped_keys_count = project_snapshot(&snapshot, &id, &uncapped).len() - first.len();
    lines.extend(protocol::encode_frame(
        &super::full_snapshot(first.clone(), &caps),
        caps.max_line,
    ));

    store
        .apply_at(&[("sys.cpu", Some("94")), ("sys.hot", Some("cpu"))], now)
        .expect("static metrics");
    store
        .set_activity_at(
            "backup",
            ActivityState::Waiting,
            "Approve deploy?",
            None,
            now,
            1,
        )
        .expect("static activity");
    let next = project_snapshot(&stress_snapshot(&store, &caps), &id, &caps);
    for frame in delta_frames(&first, &next).chain([
        super::project_event(
            &crate::snapshot::OverlayEvent {
                seq: 1,
                level: crate::snapshot::EventLevel::Warn,
                key: "backup".into(),
                text: "Archive drive full".into(),
                at_unix_ms: 0,
                expires_at: now + Duration::from_secs(6),
            },
            &caps,
        )
        .expect("fixture event fits"),
        DeviceFrame::Id,
        DeviceFrame::Bye,
    ]) {
        lines.extend(protocol::encode_frame(&frame, caps.max_line));
    }

    for projection in [&first, &next] {
        if projection.len() > caps.max_entries {
            errors.push("entry budget exceeded".into());
        }
        if projection.iter().any(|(k, v)| {
            k.len() > caps.max_key || v.len() > caps.max_val || !super::matches_want(k, &caps.want)
        }) {
            errors.push("projected key or value violates board capabilities".into());
        }
    }
    // String guarantees UTF-8. Reject missing and embedded frame delimiters.
    let longest_line_bytes = lines.iter().map(String::len).max().unwrap_or_default();
    if longest_line_bytes > caps.max_line {
        errors.push(format!(
            "longest line is {longest_line_bytes} bytes, maximum is {}",
            caps.max_line
        ));
    }
    if lines.iter().any(|line| {
        line.strip_suffix('\n')
            .is_none_or(|s| s.contains(['\r', '\n']))
    }) {
        errors.push("invalid wire line ending".into());
    }
    BoardSimulation {
        lines,
        entry_count: first.len(),
        updated_entry_count: next.len(),
        max_entries: caps.max_entries,
        max_line: caps.max_line,
        longest_line_bytes,
        dropped_keys_count,
        errors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::manifest::BoardManifest;

    fn check(spec: &BoardSpec) -> BoardSimulation {
        let sim = simulate_board(spec);
        assert!(sim.is_ok(), "{:?}", sim.errors);
        let caps = spec.default_capabilities();
        assert!(sim.entry_count <= caps.max_entries && sim.updated_entry_count <= caps.max_entries);
        assert!(
            sim.lines
                .iter()
                .all(|l| l.ends_with('\n') && l.len() <= spec.default_max)
        );
        assert_eq!(sim.lines[1], "snap\n");
        assert_eq!(sim.lines[sim.entry_count + 2], "end\n");
        assert!(sim.lines.ends_with(&[
            "evt warn backup Archive drive full\n".into(),
            "id\n".into(),
            "bye\n".into()
        ]));
        sim
    }

    #[test]
    fn minimum_line_fits_both_profiles() {
        let mut spec = BoardManifest::embedded()
            .by_id("esp8266-oled")
            .unwrap()
            .clone();
        spec.default_max = 64;
        for modern in [false, true] {
            let sim = simulate_profile(&spec, modern);
            assert!(sim.is_ok(), "{:?}", sim.errors);
            assert_eq!(sim.lines[1].starts_with("snap "), modern);
            assert!(sim.lines.iter().any(|l| l.starts_with(if modern {
                "evtms "
            } else {
                "evt "
            })));
        }
    }

    #[test]
    fn embedded_transcripts_fit_and_replay_the_real_deltas() {
        let manifest = BoardManifest::embedded();
        for id in ["esp8266-oled", "esp32-tdisplay", "rp2040-matrix"] {
            let spec = manifest.by_id(id).unwrap();
            let sim = check(spec);
            let hi = protocol::parse_hi(&sim.lines[0]).unwrap();
            assert_eq!(hi.board, id);
            assert_eq!(hi.want.as_ref(), Some(&spec.default_want));
            assert_eq!(hi.faces.as_ref(), Some(&spec.faces));
            assert!(sim.dropped_keys_count > 0);
            let initial = &sim.lines[2..2 + sim.entry_count];
            for key in [
                "cfg.brightness",
                "cfg.quiet",
                "cfg.rotation",
                "cfg.face",
                "sys.cpu",
                "sys.mem",
                "sys.gpu",
                "sys.disk",
                "progress.label",
                "badge.active",
            ] {
                assert!(
                    initial
                        .iter()
                        .any(|l| l.starts_with(&format!("put {key} "))),
                    "{id}: {key}"
                );
            }
            assert_eq!(
                initial.iter().any(|l| l.starts_with("put host.name ")),
                id != "rp2040-matrix"
            );
            assert!(
                !sim.lines
                    .iter()
                    .any(|l| l.starts_with("put app.") || l.starts_with("put sys.xxxxx"))
            );
            assert!(
                initial
                    .iter()
                    .any(|l| l == "put progress.label Copying café archive\n")
            );
            assert!(initial.iter().any(|l| l == "put badge.active lock,sync\n"));
            let delta = &sim.lines[sim.entry_count + 3..];
            for line in [
                "del progress.pct\n",
                "put progress.label Approve deploy?\n",
                "put progress.state waiting\n",
                "put sys.cpu 94\n",
                "put sys.hot cpu\n",
            ] {
                assert!(delta.iter().any(|l| l == line), "{id}: {line}");
            }
        }
    }

    #[test]
    fn tiny_pack_evicts_optional_keys_and_truncates_at_a_utf8_boundary() {
        let mut tiny = BoardManifest::embedded().boards()[0].clone();
        tiny.id = "tiny".into();
        tiny.default_max = 64;
        tiny.default_max_entries = Some(6);
        tiny.default_max_val = Some(24);
        tiny.default_max_key = Some(12);
        tiny.default_want = vec!["cfg.".into(), "sys.".into(), "app.".into()];
        let sim = check(&tiny);
        assert_eq!(sim.entry_count, 6);
        assert!(sim.dropped_keys_count >= 20);
        assert!(sim.lines.iter().any(|l| l == "put sys.cpu 94\n"));
        assert!(!sim.lines.iter().any(|l| l.starts_with("put app.")));
        // Leave a slot for sys.note and align byte 24 inside the next é.
        tiny.default_want = vec![
            "cfg.".into(),
            "sys.note".into(),
            "sys.cpu".into(),
            "sys.zz".into(),
        ];
        let sim = check(&tiny);
        assert!(
            sim.lines
                .contains(&format!("put sys.note x{}\n", "é".repeat(11)))
        );
    }

    #[test]
    fn oversized_mandatory_greeting_is_a_simulation_failure() {
        let mut spec = BoardManifest::embedded().boards()[0].clone();
        spec.id = "a".repeat(64);
        spec.default_max = 64;
        assert!(!simulate_board(&spec).is_ok());
    }
}
