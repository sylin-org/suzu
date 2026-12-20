//! Standalone loopback HTTP API (`/api/v1/*`), cleanly separated from static UI.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;

use crate::config::{AlertsConfig, Config};
use crate::device::manifest::{BoardManifest, Capabilities};
use crate::device::{DeviceKind, DeviceManager};
use crate::ingest::execute_batch;
use crate::snapshot::SnapshotStore;

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct ApiState {
    pub store: SnapshotStore,
    pub devices: DeviceManager,
    pub config: Arc<Mutex<(Config, Option<PathBuf>)>>,
    pub firmware_dir: Option<PathBuf>,
    pub shutdown: watch::Receiver<bool>,
    pub started_at_unix_ms: u64,
}

pub fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn router(state: ApiState) -> Router {
    Router::new()
        .route("/api/v1/info", get(handle_info))
        .route("/api/v1/cmd", post(handle_cmd))
        .route("/api/v1/state", get(handle_state))
        .route("/api/v1/log", get(handle_log))
        .route("/api/v1/devices", get(handle_devices))
        .route("/api/v1/events", get(handle_events))
        .route("/api/v1/devices/{id}/identify", post(handle_identify))
        .route("/api/v1/devices/{id}/config", post(handle_device_config))
        .route("/api/v1/devices/{target}/flash", post(handle_flash))
        .with_state(state)
}

#[derive(Debug, Serialize)]
struct BoardInfo {
    id: String,
    name: String,
    vid_pid: Vec<String>,
    flash_method: String,
    firmware_version: String,
    default_hz: u16,
    default_max: usize,
    default_want: Vec<String>,
    faces: Vec<String>,
    source: String,
}

#[derive(Debug, Serialize)]
struct ServiceInfo {
    version: &'static str,
    host_name: String,
    listen: String,
    started_at_unix_ms: u64,
    sample_ms: u64,
    overlay_secs: u64,
    auto_update: bool,
    config_path: Option<String>,
    config_exists: bool,
    alerts: AlertsConfig,
    boards: Vec<BoardInfo>,
    overlay_dirs: Vec<String>,
}

async fn handle_info(State(state): State<ApiState>) -> impl IntoResponse {
    let snap = state.store.current();
    let (listen, sample_ms, overlay_secs, auto_update, alerts, config_path, config_exists) =
        if let Ok(guard) = state.config.lock() {
            let (cfg, path) = &*guard;
            let exists = path.as_deref().is_some_and(|p| p.is_file());
            (
                cfg.listen.clone(),
                cfg.sample_interval().as_millis() as u64,
                cfg.overlay_secs,
                cfg.auto_update,
                cfg.alerts.clone(),
                path.as_deref().map(|p| p.display().to_string()),
                exists,
            )
        } else {
            let def = Config::default();
            (
                def.listen.clone(),
                def.sample_interval().as_millis() as u64,
                def.overlay_secs,
                def.auto_update,
                def.alerts,
                None,
                false,
            )
        };

    let boards = state
        .devices
        .manifest()
        .boards()
        .iter()
        .map(|b| BoardInfo {
            id: b.id.clone(),
            name: b.name.clone(),
            vid_pid: b.vid_pid.clone(),
            flash_method: b.flash_method.clone(),
            firmware_version: b.firmware_version.clone(),
            default_hz: b.default_hz,
            default_max: b.default_max,
            default_want: b.default_want.clone(),
            faces: b.faces.clone(),
            source: match b.source_dir.as_deref() {
                Some(dir) => format!("overlay ({})", dir.display()),
                None => "embedded".into(),
            },
        })
        .collect();

    let overlay_dirs = BoardManifest::default_overlay_dirs()
        .into_iter()
        .filter(|d| d.is_dir())
        .map(|d| d.display().to_string())
        .collect();

    Json(ServiceInfo {
        version: env!("CARGO_PKG_VERSION"),
        host_name: snap.host_name.clone(),
        listen,
        started_at_unix_ms: state.started_at_unix_ms,
        sample_ms,
        overlay_secs,
        auto_update,
        config_path,
        config_exists,
        alerts,
        boards,
        overlay_dirs,
    })
}

fn check_origin(headers: &HeaderMap) -> Result<(), Response> {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let ok = origin.starts_with("http://127.0.0.1")
        || origin.starts_with("http://localhost")
        || origin.starts_with("http://[::1]");
    if ok {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "cross-origin request rejected").into_response())
    }
}

async fn handle_cmd(State(state): State<ApiState>, headers: HeaderMap, body: String) -> Response {
    if let Err(resp) = check_origin(&headers) {
        return resp;
    }
    let (all_ok, replies) = execute_batch(&state.store, &body);
    let status = if all_ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    let mut text = replies.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    (
        status,
        [("content-type", "text/plain; charset=utf-8")],
        text,
    )
        .into_response()
}

async fn handle_state(State(state): State<ApiState>) -> impl IntoResponse {
    let snap = state.store.current();
    Json(snap.view_at(Instant::now()))
}

async fn handle_log(State(state): State<ApiState>) -> impl IntoResponse {
    let snap = state.store.current();
    let entries: Vec<_> = snap.recent_events.iter().cloned().collect();
    Json(entries)
}

async fn handle_devices(State(state): State<ApiState>) -> impl IntoResponse {
    Json(state.devices.inventory())
}

async fn handle_identify(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(resp) = check_origin(&headers) {
        return resp;
    }
    match state.devices.identify(&id).await {
        Ok(()) => (StatusCode::OK, "ok\n").into_response(),
        Err(reason) => (StatusCode::NOT_FOUND, format!("err {reason}\n")).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct DeviceConfigUpdate {
    brightness: Option<u8>,
    rotation: Option<u16>,
    quiet: Option<bool>,
    face: Option<String>,
}

async fn handle_device_config(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(patch): Json<DeviceConfigUpdate>,
) -> Response {
    if let Err(resp) = check_origin(&headers) {
        return resp;
    }
    let mut updates = Vec::new();
    if let Some(b) = patch.brightness {
        updates.push((format!("@{id}/cfg.brightness"), b.min(100).to_string()));
    }
    if let Some(r) = patch.rotation {
        if !matches!(r, 0 | 90 | 180 | 270) {
            return (
                StatusCode::BAD_REQUEST,
                "err rotation must be 0, 90, 180, or 270\n",
            )
                .into_response();
        }
        updates.push((format!("@{id}/cfg.rotation"), r.to_string()));
    }
    if let Some(q) = patch.quiet {
        updates.push((format!("@{id}/cfg.quiet"), if q { "1" } else { "0" }.into()));
    }
    if let Some(face) = patch.face {
        updates.push((format!("@{id}/cfg.face"), face));
    }

    for (k, v) in &updates {
        if let Err(err) = state.store.set(k, v) {
            return (StatusCode::BAD_REQUEST, format!("err {err}\n")).into_response();
        }
    }

    // Persist user intent to suzu.toml if a config path is configured.
    if let Ok(mut guard) = state.config.lock() {
        for (k, v) in updates {
            guard.0.keys.insert(k, v);
        }
        if let Some(path) = guard.1.clone() {
            let _ = guard.0.save_atomic(&path);
        }
    }

    (StatusCode::OK, "ok\n").into_response()
}

#[derive(Debug, Default, Deserialize)]
struct FlashRequest {
    board: Option<String>,
}

async fn handle_flash(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(target): Path<String>,
    body: String,
) -> Response {
    if let Err(resp) = check_origin(&headers) {
        return resp;
    }
    let board = if body.trim().is_empty() {
        None
    } else {
        match serde_json::from_str::<FlashRequest>(&body) {
            Ok(req) => req
                .board
                .map(|b| b.trim().to_string())
                .filter(|b| !b.is_empty()),
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    [("content-type", "text/plain; charset=utf-8")],
                    format!("err invalid flash request: {err}\n"),
                )
                    .into_response();
            }
        }
    };

    match state
        .devices
        .flash_target(&target, board.as_deref(), state.firmware_dir.as_deref())
        .await
    {
        Ok(summary) => (
            StatusCode::OK,
            [("content-type", "text/plain; charset=utf-8")],
            format!("{summary}\n"),
        )
            .into_response(),
        Err(reason) => (
            StatusCode::BAD_REQUEST,
            [("content-type", "text/plain; charset=utf-8")],
            format!("err {reason}\n"),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct EventQuery {
    client: Option<String>,
}

struct DetachOnDrop {
    devices: DeviceManager,
    id: String,
}

impl Drop for DetachOnDrop {
    fn drop(&mut self) {
        self.devices.detach(&self.id);
    }
}

async fn handle_events(
    State(state): State<ApiState>,
    Query(query): Query<EventQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(32);
    let client_kind = match query.client.as_deref() {
        Some("pulse") => DeviceKind::Pulse,
        _ => DeviceKind::Web,
    };
    let seq = NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
    let client_id = match client_kind {
        DeviceKind::Pulse => format!("pulse-{seq}"),
        _ => format!("web-{seq}"),
    };

    tokio::spawn(async move {
        // Register virtual display consumer in `device` so `suzu list` reflects it;
        // detaches automatically when the SSE stream closes.
        let _device_rx = state.devices.attach(
            client_id.clone(),
            match client_kind {
                DeviceKind::Pulse => "console-pulse".into(),
                _ => "web-app".into(),
            },
            env!("CARGO_PKG_VERSION").into(),
            client_kind,
            "loopback-sse".into(),
            Capabilities {
                want: vec!["".into()],
                hz: 10,
                max_line: 512,
                faces: vec!["default".into()],
            },
        );
        let _guard = DetachOnDrop {
            devices: state.devices.clone(),
            id: client_id,
        };

        let mut snap_rx = state.store.subscribe();
        let mut inv_rx = state.devices.subscribe_inventory();
        let mut shutdown = state.shutdown.clone();

        // Send initial state, log, and device inventory.
        let initial = snap_rx.borrow_and_update().clone();
        if !send_snapshot_events(&tx, &initial).await {
            return;
        }
        if !send_json_event(&tx, "devices", &state.devices.inventory()).await {
            return;
        }

        loop {
            tokio::select! {
                changed = snap_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let snap = snap_rx.borrow_and_update().clone();
                    if !send_snapshot_events(&tx, &snap).await {
                        return;
                    }
                }
                inv = inv_rx.recv() => {
                    match inv {
                        Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            if !send_json_event(&tx, "devices", &state.devices.inventory()).await {
                                return;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        let _ = tx.send(Ok(Event::default().event("bye").data("{}"))).await;
                        return;
                    }
                }
            }
        }
    });

    Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(10))
            .text("ping"),
    )
}

async fn send_snapshot_events(
    tx: &mpsc::Sender<Result<Event, Infallible>>,
    snap: &crate::snapshot::Snapshot,
) -> bool {
    let view = snap.view_at(Instant::now());
    if !send_json_event(tx, "state", &view).await {
        return false;
    }
    let log: Vec<_> = snap.recent_events.iter().cloned().collect();
    send_json_event(tx, "log", &log).await
}

async fn send_json_event<T: serde::Serialize>(
    tx: &mpsc::Sender<Result<Event, Infallible>>,
    name: &str,
    payload: &T,
) -> bool {
    let Ok(data) = serde_json::to_string(payload) else {
        return true;
    };
    tx.send(Ok(Event::default().event(name).data(data)))
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::manifest::BoardManifest;
    use axum::body::Body;
    use axum::http::Request;
    use std::collections::BTreeMap;
    use tower::ServiceExt;

    fn test_app() -> Router {
        let store = SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        let devices = DeviceManager::new(BoardManifest::embedded());
        let (_tx, rx) = watch::channel(false);
        router(ApiState {
            store,
            devices,
            config: Arc::new(Mutex::new((Config::default(), None))),
            firmware_dir: None,
            shutdown: rx,
            started_at_unix_ms: 1_700_000_000_000,
        })
    }

    #[tokio::test]
    async fn info_endpoint_returns_service_and_board_metadata() {
        let app = test_app();
        let req = Request::builder()
            .method("GET")
            .uri("/api/v1/info")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 32768).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(json["host_name"], "nas-01");
        assert_eq!(json["sample_ms"], 1000);
        assert!(json["boards"].as_array().unwrap().len() >= 3);
    }

    #[tokio::test]
    async fn blocks_cross_origin_post_and_accepts_loopback_cmd() {
        let app = test_app();
        let bad = Request::builder()
            .method("POST")
            .uri("/api/v1/cmd")
            .header("origin", "https://evil.example")
            .body(Body::from("warn cpu 99"))
            .unwrap();
        let resp = app.clone().oneshot(bad).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let good = Request::builder()
            .method("POST")
            .uri("/api/v1/cmd")
            .header("origin", "http://127.0.0.1:7899")
            .body(Body::from("warn cpu.load 96\n"))
            .unwrap();
        let resp = app.oneshot(good).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn flash_route_blocks_cross_origin_and_rejects_unknown_target() {
        let app = test_app();
        let bad = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/COM99/flash")
            .header("origin", "https://evil.example")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(bad).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let unknown = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/no-such-device/flash")
            .header("origin", "http://127.0.0.1:7899")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(unknown).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.starts_with("err "), "expected 'err ...', got {text:?}");

        let with_board = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/no-such-device/flash")
            .header("origin", "http://127.0.0.1:7899")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"board":"esp8266-oled"}"#))
            .unwrap();
        let resp = app.oneshot(with_board).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.starts_with("err "), "expected 'err ...', got {text:?}");
    }
}
