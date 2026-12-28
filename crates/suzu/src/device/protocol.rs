//! Runtime-agnostic UTF-8 text line wire codec for Suzu devices.

use std::collections::BTreeMap;

/// Parsed `hi <chip-id> <board> <fw-ver> [key=val ...]` handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiMessage {
    pub counted: bool,
    pub evtms: bool,
    pub chip_id: String,
    pub board: String,
    pub fw_version: String,
    pub hz: Option<u16>,
    pub entries: Option<usize>,
    pub key: Option<usize>,
    pub val: Option<usize>,
    pub max_line: Option<usize>,
    pub want: Option<Vec<String>>,
    pub faces: Option<Vec<String>>,
}

/// Parsed `cfg <field> <value>` report emitted by a live device (e.g. physical button press).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceConfigReport {
    /// Normalized snapshot config key (`cfg.rotation`, `cfg.face`, or `cfg.brightness`).
    pub key: String,
    pub value: String,
}

/// Convert UI brightness percentage (`0..=100`) to the firmware `0..=255` scale.
/// Canonical single conversion: `0 -> 0`, `50 -> 128`, `100 -> 255`.
pub fn brightness_pct_to_u8(pct: u8) -> u8 {
    let clamped = u16::from(pct.min(100));
    ((clamped * 255 + 50) / 100) as u8
}

/// Convert firmware brightness (`0..=255`) back to UI percentage (`0..=100`).
pub fn brightness_u8_to_pct(raw: u8) -> u8 {
    ((u16::from(raw) * 100 + 127) / 255) as u8
}

/// Parse an upstream device-initiated config report (`cfg rotation 90`, `cfg face spark`,
/// `cfg brightness 178`). Rejects unknown fields or invalid values cleanly.
pub fn parse_device_cfg(line: &str) -> Option<DeviceConfigReport> {
    let mut parts = line.trim().split_ascii_whitespace();
    if parts.next()? != "cfg" {
        return None;
    }
    let field = parts.next()?;
    let val = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    match field {
        "rotation" => match val {
            "0" | "90" | "180" | "270" => Some(DeviceConfigReport {
                key: "cfg.rotation".into(),
                value: val.into(),
            }),
            _ => None,
        },
        "face" => valid_face(val).then(|| DeviceConfigReport {
            key: "cfg.face".into(),
            value: val.into(),
        }),
        "brightness" => val.parse::<u8>().ok().map(|b| DeviceConfigReport {
            key: "cfg.brightness".into(),
            value: b.to_string(),
        }),
        _ => None,
    }
}

/// Logical frame dispatched from `composer` to a `device` handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceFrame {
    CountedSnap(BTreeMap<String, String>),
    TimedEvt {
        level: String,
        key: String,
        text: String,
        expires_at: std::time::Instant,
    },
    Snap(BTreeMap<String, String>),
    Put {
        key: String,
        value: String,
    },
    Del {
        key: String,
    },
    Evt {
        level: String,
        key: String,
        text: String,
    },
    Id,
    Bye,
    Boot,
}

pub fn parse_hi(line: &str) -> Option<HiMessage> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    // A USB reset can splice boot output into an otherwise plausible hello.
    // Reject the whole line and wait for the next idle announcement.
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\t'))
    {
        return None;
    }
    let mut parts = trimmed.split_ascii_whitespace();
    if parts.next()? != "hi" {
        return None;
    }
    let chip_id = parts.next()?.to_string();
    let board = parts.next()?.to_string();
    let fw_version = parts.next()?.to_string();
    if !is_valid_token(&chip_id)
        || !is_valid_token(&board)
        || fw_version.len() > 32
        || !fw_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-' | b'_'))
    {
        return None;
    }
    let mut hz = None;
    let (mut entries, mut key, mut val) = (None, None, None);
    let mut max_line = None;
    let mut want = None;
    let mut faces = None;

    let (mut counted, mut evtms) = (false, false);
    for token in parts {
        // A partial greeting can run into the next one, e.g. "... 0hi chip
        // board 0.1.8 ...". The version alone looks legal. Bare words after
        // it invalidate the entire frame, including any plausible suffix.
        let (k, v) = token.split_once('=')?;
        if k.is_empty() {
            return None;
        }
        match k {
            "entries" => entries = v.parse().ok().filter(|n| (1..=64).contains(n)),
            "key" => key = v.parse().ok().filter(|n| (8..=64).contains(n)),
            "val" => val = v.parse().ok().filter(|n| (16..=256).contains(n)),
            "counted" => counted = v == "1",
            "evtms" => evtms = v == "1",
            "hz" => {
                if let Ok(n) = v.parse::<u16>()
                    && n > 0
                {
                    hz = Some(n);
                }
            }
            "max" => {
                if let Ok(n) = v.parse::<usize>()
                    && n >= 32
                {
                    max_line = Some(n);
                }
            }
            "want" => {
                let items: Vec<String> = v
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                want = Some(items);
            }
            "faces" => {
                let items: Vec<String> = v
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                if !items.is_empty() {
                    faces = Some(items);
                }
            }
            _ => {}
        }
    }

    Some(HiMessage {
        entries,
        key,
        val,
        counted,
        evtms,
        chip_id,
        board,
        fw_version,
        hz,
        max_line,
        want,
        faces,
    })
}

/// Encode a `DeviceFrame` into wire lines guaranteed to fit in `max_line` bytes
/// (including the trailing `\n`), truncating values cleanly on UTF-8 boundaries.
pub fn encode_frame(frame: &DeviceFrame, max_line: usize) -> Vec<String> {
    let max_line = max_line.max(16);
    match frame {
        DeviceFrame::TimedEvt {
            level,
            key,
            text,
            expires_at,
        } => {
            let remaining = expires_at.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return vec![];
            }
            let ms = remaining.as_millis().clamp(1, 60000);
            fit_evt(&format!("evtms {ms}"), level, key, text, max_line)
                .into_iter()
                .collect()
        }
        DeviceFrame::CountedSnap(entries) | DeviceFrame::Snap(entries) => {
            let mut rows: Vec<_> = entries
                .iter()
                .filter_map(|(k, v)| fit_put(k, v, max_line))
                .collect();
            let header = if matches!(frame, DeviceFrame::CountedSnap(_)) {
                for row in &mut rows {
                    row.replace_range(..3, "row");
                }
                format!("snap {}\n", rows.len())
            } else {
                "snap\n".into()
            };
            rows.insert(0, header);
            rows.push("end\n".into());
            rows
        }
        DeviceFrame::Put { key, value } => fit_put(key, value, max_line).into_iter().collect(),
        DeviceFrame::Del { key } => {
            let line = format!("del {key}\n");
            if line.len() <= max_line {
                vec![line]
            } else {
                Vec::new()
            }
        }
        DeviceFrame::Evt { level, key, text } => fit_evt("evt", level, key, text, max_line)
            .into_iter()
            .collect(),
        DeviceFrame::Id => vec!["id\n".into()],
        DeviceFrame::Bye => vec!["bye\n".into()],
        DeviceFrame::Boot => vec!["boot\n".into()],
    }
}

fn fit_put(key: &str, value: &str, max_line: usize) -> Option<String> {
    // "put " + key + " " + value + "\n"
    let prefix = format!("put {key} ");
    if prefix.len() + 1 > max_line {
        return None;
    }
    let budget = max_line - prefix.len() - 1;
    let fitted = truncate_utf8(value, budget);
    if fitted.is_empty() || fitted.contains('\0') {
        return None;
    }
    Some(format!("{prefix}{fitted}\n"))
}

fn fit_evt(verb: &str, level: &str, key: &str, text: &str, max_line: usize) -> Option<String> {
    if text.is_empty() {
        let line = format!("{verb} {level} {key}\n");
        return (line.len() <= max_line).then_some(line);
    }
    let prefix = format!("{verb} {level} {key} ");
    if prefix.len() + 1 > max_line {
        let bare = format!("{verb} {level} {key}\n");
        return (bare.len() <= max_line).then_some(bare);
    }
    let budget = max_line - prefix.len() - 1;
    let fitted = truncate_utf8(text, budget);
    Some(format!("{prefix}{fitted}\n"))
}

pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn valid_face(val: &str) -> bool {
    val.len() <= 32 && is_valid_token(val)
}

fn is_valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counted_snapshot_counts_only_representable_rows() {
        let mut entries = BTreeMap::from([
            ("key-too-long-for-the-line".into(), "1".into()),
            ("empty".into(), String::new()),
            ("nul".into(), "a\0b".into()),
        ]);
        assert_eq!(
            encode_frame(&DeviceFrame::CountedSnap(entries.clone()), 16),
            ["snap 0\n", "end\n"]
        );
        entries.insert("cpu".into(), "12".into());
        let lines = encode_frame(&DeviceFrame::CountedSnap(entries), 16);
        assert_eq!(lines, ["snap 1\n", "row cpu 12\n", "end\n"]);
    }

    #[test]
    fn rejects_boot_noise_inside_hello_and_accepts_dev_versions() {
        for version in [
            "0rl\0l\u{fffd}|",
            "0.1.7\u{fffd}",
            "0.1.7 hz=5\0",
            "0.1.7\u{1b}",
        ] {
            assert!(parse_hi(&format!("hi chip board {version}")).is_none());
        }
        for version in ["dev", "v1.2.3-rc.1+build", "0.1.7"] {
            assert!(parse_hi(&format!("hi chip board {version}")).is_some());
        }
    }

    #[test]
    fn rejects_a_partial_announcement_joined_to_the_next_greeting() {
        let hi = "hi esp8266-a1b2c3 esp8266-oled 0.1.8 counted=1 evtms=1 entries=16 key=32 val=64 max=128 faces=default";
        assert_eq!(&hi[..32], "hi esp8266-a1b2c3 esp8266-oled 0");
        // Exercise splits in the identity, version and every capability.
        for cut in (1..=hi.len()).rev() {
            let line = format!("{}{hi}\r\n", &hi[..cut]);
            assert!(parse_hi(&line).is_none(), "accepted splice at {cut}");
        }
        assert!(parse_hi("hi a custom dev other-chip other-board 1.2.3").is_none());
        assert!(parse_hi("hi a custom dev =orphan").is_none());
        let valid = parse_hi("hi a custom dev future=opaque hi=other want= counted=1").unwrap();
        assert!(valid.counted);
        assert_eq!(valid.want, Some(Vec::new()));
    }

    #[test]
    fn parses_terse_and_override_hi_lines() {
        let terse = parse_hi("hi esp8266-a1b2c3 esp8266-oled 0.1.0\r\n").unwrap();
        assert_eq!(terse.chip_id, "esp8266-a1b2c3");
        assert_eq!(terse.board, "esp8266-oled");
        assert_eq!(terse.fw_version, "0.1.0");
        assert_eq!(terse.hz, None);

        let full = parse_hi(
            "hi esp32-99 esp32-tdisplay 0.2.0 hz=15 max=256 want=host.,sys. faces=aurora,min unknown=foo",
        )
        .unwrap();
        assert_eq!(full.hz, Some(15));
        assert_eq!(full.max_line, Some(256));
        assert_eq!(full.want, Some(vec!["host.".into(), "sys.".into()]));
        assert_eq!(full.faces, Some(vec!["aurora".into(), "min".into()]));
    }

    #[test]
    fn truncates_values_on_utf8_boundaries_within_max_line() {
        let frame = DeviceFrame::Put {
            key: "host.name".into(),
            value: "café-日本語-server".into(),
        };
        let lines = encode_frame(&frame, 24);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].len() <= 24);
        assert!(lines[0].ends_with('\n'));
    }

    #[test]
    fn parses_device_config_reports_and_rejects_invalid_values() {
        assert_eq!(
            parse_device_cfg("cfg rotation 90\r\n"),
            Some(DeviceConfigReport {
                key: "cfg.rotation".into(),
                value: "90".into(),
            })
        );
        assert_eq!(
            parse_device_cfg("cfg face spark"),
            Some(DeviceConfigReport {
                key: "cfg.face".into(),
                value: "spark".into(),
            })
        );
        assert_eq!(
            parse_device_cfg("cfg brightness 255"),
            Some(DeviceConfigReport {
                key: "cfg.brightness".into(),
                value: "255".into(),
            })
        );
        assert_eq!(parse_device_cfg("cfg rotation 45"), None);
        assert_eq!(parse_device_cfg("cfg brightness 256"), None);
        assert_eq!(parse_device_cfg("cfg unknown foo"), None);
        assert_eq!(parse_device_cfg("cfg face bad/name"), None);
    }

    #[test]
    fn brightness_percentage_and_u8_conversion_is_consistent() {
        assert_eq!(brightness_pct_to_u8(0), 0);
        assert_eq!(brightness_pct_to_u8(50), 128);
        assert_eq!(brightness_pct_to_u8(100), 255);
        assert_eq!(brightness_pct_to_u8(150), 255);
        assert_eq!(brightness_u8_to_pct(0), 0);
        assert_eq!(brightness_u8_to_pct(128), 50);
        assert_eq!(brightness_u8_to_pct(255), 100);
        for pct in 0..=100 {
            assert_eq!(brightness_u8_to_pct(brightness_pct_to_u8(pct)), pct);
        }
    }

    #[test]
    fn encodes_atomic_snap_frame() {
        let mut map = BTreeMap::new();
        map.insert("host.name".into(), "nas-01".into());
        map.insert("sys.cpu".into(), "42".into());
        let lines = encode_frame(&DeviceFrame::Snap(map), 128);
        assert_eq!(
            lines,
            vec![
                "snap\n",
                "put host.name nas-01\n",
                "put sys.cpu 42\n",
                "end\n"
            ]
        );
    }
}
