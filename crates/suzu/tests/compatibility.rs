//! 1.0 interface stability & migration integration tests.
//!
//! Exercises older firmware interoperability, reconnect/restart/partial updates,
//! legacy `suzu.toml` migration, and full offline loopback HTTP operation using
//! purely in-memory streams (never enumerates, opens, or writes real serial ports).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;

use suzu::composer;
use suzu::config::Config;
use suzu::device::DeviceManager;
use suzu::device::manifest::BoardManifest;
use suzu::device::serial;
use suzu::ingest::http_api::{self, ApiState};
use suzu::snapshot::{ActivityState, SnapshotStore};

#[tokio::test]
async fn older_firmware_interoperates_through_partial_updates_bye_and_reconnect() {
    let manifest = BoardManifest::embedded();
    let devices = DeviceManager::new(manifest);
    let cfg = Config::default();
    let store = SnapshotStore::new(
        "compat-host".into(),
        cfg.ttl_secs.clone(),
        cfg.overlay_duration(),
        &cfg.keys,
    );
    let _ = store.set("sys.cpu", "34");
    let _ = store.set("sys.mem", "51");
    let _ = store.set_activity("backup", ActivityState::Running, "Syncing", Some(40));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let composer_task = tokio::spawn(composer::run(
        store.clone(),
        devices.clone(),
        shutdown_rx.clone(),
    ));

    // Session 1: simulate an older 0.1.0 esp8266-oled connecting over an in-memory duplex stream.
    let (host_io, device_io) = tokio::io::duplex(4096);
    let (host_read, host_write) = tokio::io::split(host_io);
    let (session1_cancel_tx, session1_cancel_rx) = watch::channel(false);
    let session1 = tokio::spawn(serial::run_stream(
        host_read,
        host_write,
        "MOCK-PORT-1".into(),
        devices.clone(),
        session1_cancel_rx,
    ));

    let (dev_read, mut dev_write) = tokio::io::split(device_io);
    let mut reader = BufReader::new(dev_read);

    // Emit legacy 0.1.0 terse `hi` (no hz/max/want overrides).
    dev_write
        .write_all(b"hi esp8266-old001 esp8266-oled 0.1.0\n")
        .await
        .unwrap();

    // Collect initial atomic snap..end from host composer.
    let mut snap_lines = Vec::new();
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap();
            assert!(n > 0, "unexpected EOF before initial snap");
            let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
            snap_lines.push(trimmed.clone());
            if trimmed == "end" {
                break;
            }
        }
    })
    .await
    .expect("timed out waiting for initial snap");

    assert_eq!(snap_lines.first().map(String::as_str), Some("snap"));
    assert!(snap_lines.iter().any(|l| l == "put host.name compat-host"));
    assert!(snap_lines.iter().any(|l| l == "put sys.cpu 34"));
    assert!(snap_lines.iter().any(|l| l == "put progress.label Syncing"));

    // Verify DeviceManager flags older 0.1.0 as having an available update without downgrading.
    let inv = devices.inventory();
    let dev = inv
        .devices
        .iter()
        .find(|d| d.id == "esp8266-old001")
        .expect("legacy device attached");
    assert_eq!(dev.fw_version, "0.1.0");
    assert!(dev.update_available.is_some());

    // Partial update: push CPU >= 90% and `sys.hot` delta; verify host streams only deltas cleanly.
    let _ = store.set("sys.cpu", "93");
    let _ = store.set("sys.hot", "cpu");
    let mut saw_hot = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !saw_hot {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap();
            assert!(n > 0);
            if line.trim() == "put sys.hot cpu" {
                saw_hot = true;
            }
        }
    })
    .await
    .expect("timed out waiting for partial sys.hot delta");

    // Simulate clean disconnect & reconnect (Session 2 on the same logical board).
    let _ = session1_cancel_tx.send(true);
    let _ = session1.await;
    assert!(
        devices.inventory().devices.is_empty(),
        "detached cleanly after session 1 ended"
    );

    let (host_io2, device_io2) = tokio::io::duplex(4096);
    let (host_read2, host_write2) = tokio::io::split(host_io2);
    let (session2_cancel_tx, session2_cancel_rx) = watch::channel(false);
    let session2 = tokio::spawn(serial::run_stream(
        host_read2,
        host_write2,
        "MOCK-PORT-1".into(),
        devices.clone(),
        session2_cancel_rx,
    ));

    let (dev_read2, mut dev_write2) = tokio::io::split(device_io2);
    let mut reader2 = BufReader::new(dev_read2);
    dev_write2
        .write_all(b"hi esp8266-old001 esp8266-oled 0.1.0\n")
        .await
        .unwrap();

    // Confirm reconnected session receives a fresh snap with latest hot state.
    let mut snap2 = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            line.clear();
            let n = reader2.read_line(&mut line).await.unwrap();
            assert!(n > 0);
            let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
            snap2.push(trimmed.clone());
            if trimmed == "end" {
                break;
            }
        }
    })
    .await
    .expect("timed out waiting for reconnect snap");
    assert!(snap2.iter().any(|l| l == "put sys.cpu 93"));
    assert!(snap2.iter().any(|l| l == "put sys.hot cpu"));

    // Trigger graceful host shutdown -> the serial session owns the final bye.
    let _ = session2_cancel_tx.send(true);
    let _ = shutdown_tx.send(true);
    let mut bye_count = 0;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            line.clear();
            let n = reader2.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            if line.trim() == "bye" {
                bye_count += 1;
            }
        }
    })
    .await
    .expect("timed out waiting for bye on graceful shutdown");
    assert_eq!(
        bye_count, 1,
        "graceful shutdown must send bye to live devices"
    );

    drop(reader2);
    drop(dev_write2);
    tokio::time::timeout(Duration::from_secs(3), async {
        let _ = tokio::join!(composer_task, session2);
    })
    .await
    .expect("composer and session2 must exit cleanly");
}

#[test]
fn legacy_suzu_toml_loads_and_migrates_without_overwriting_user_choices() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_path = tmp.path().join("suzu.toml");

    // 0.2.x-era config with legacy hold_secs/cooldown_secs and omitted newer fields.
    std::fs::write(
        &cfg_path,
        r#"
host_name = "legacy-box"
overlay_secs = 8

[alerts]
cpu_warn = 85
hold_secs = 15
cooldown_secs = 600

[keys]
"@esp8266-123456/cfg.rotation" = "180"
"#,
    )
    .unwrap();

    let (loaded, resolved) = Config::load(Some(&cfg_path)).unwrap();
    assert_eq!(resolved.as_deref(), Some(cfg_path.as_path()));
    assert_eq!(loaded.host_name.as_deref(), Some("legacy-box"));
    assert_eq!(loaded.overlay_secs, 8);
    assert!(loaded.auto_update, "auto_update defaults true on migration");
    assert_eq!(loaded.alerts.cpu_warn, Some(85), "user cpu_warn preserved");
    assert_eq!(
        loaded.alerts.mem_warn,
        Some(90),
        "unspecified alerts inherit current 90% default"
    );
    assert_eq!(
        loaded.alerts.gpu_warn,
        Some(90),
        "unspecified gpu_warn inherits current 90% default"
    );
    assert_eq!(loaded.alerts.hold_secs, 15);
    assert_eq!(loaded.alerts.cooldown_secs, 600);
    assert_eq!(
        loaded
            .keys
            .get("@esp8266-123456/cfg.rotation")
            .map(String::as_str),
        Some("180")
    );

    // Atomic round-trip save succeeds cleanly.
    loaded.save_atomic(&cfg_path).unwrap();
    let (reloaded, _) = Config::load(Some(&cfg_path)).unwrap();
    assert_eq!(reloaded.alerts.cpu_warn, Some(85));
    assert_eq!(reloaded.host_name.as_deref(), Some("legacy-box"));
}

#[tokio::test]
async fn offline_loopback_http_lifecycle_handles_progress_events_and_info() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let cfg = Config {
        listen: addr.to_string(),
        host_name: Some("offline-box".into()),
        ..Config::default()
    };
    let store = SnapshotStore::new(
        "offline-box".into(),
        cfg.ttl_secs.clone(),
        cfg.overlay_duration(),
        &cfg.keys,
    );
    let devices = DeviceManager::new(BoardManifest::embedded());
    let (shut_tx, shut_rx) = watch::channel(false);

    let app = http_api::router(ApiState {
        store: store.clone(),
        devices,
        config: Arc::new(Mutex::new((cfg, None))),
        serial_mode: http_api::SerialMode::Disabled,
        firmware_dir: None,
        shutdown: shut_rx.clone(),
        started_at_unix_ms: http_api::unix_now_ms(),
    });

    let mut http_shut = shut_rx.clone();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = http_shut.changed().await;
            })
            .await;
    });

    async fn req(addr: std::net::SocketAddr, raw: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(raw.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    // 1. /api/v1/info reports disk_mount and embedded boards offline.
    let info = req(
        addr,
        "GET /api/v1/info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(info.starts_with("HTTP/1.1 200 OK"));
    assert!(info.contains("\"host_name\":\"offline-box\""));
    assert!(info.contains("\"disk_mount\":"));
    assert!(info.contains("esp8266-oled"));

    // 2. POST /api/v1/cmd accepts multi-line progress + set commands without Origin header.
    let body = "set sys.cpu 92\nset sys.hot cpu\nprogress build 75% Linking\n";
    let post = req(
        addr,
        &format!(
            "POST /api/v1/cmd HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        ),
    )
    .await;
    assert!(post.starts_with("HTTP/1.1 200 OK"));

    // 3. GET /api/v1/state reflects metrics, sys.hot, and structured activity.
    let state = req(
        addr,
        "GET /api/v1/state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(state.starts_with("HTTP/1.1 200 OK"));
    assert!(state.contains("\"sys.hot\":\"cpu\""));
    assert!(state.contains("\"id\":\"build\""));
    assert!(state.contains("\"pct\":75"));

    let _ = shut_tx.send(true);
    let _ = srv.await;
}
