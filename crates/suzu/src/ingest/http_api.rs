//! Standalone loopback HTTP API (`/api/v1/*`), cleanly separated from static UI.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{FromRequest, Path, Query, State};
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
use crate::device::protocol::brightness_pct_to_u8;
use crate::device::{DeviceKind, DeviceManager};
use crate::ingest::execute_batch;
use crate::snapshot::SnapshotStore;

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

/// Effective policy after applying the command line to the saved preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SerialMode {
    Disabled,
    Manual,
    Automatic,
}

#[derive(Clone)]
pub struct ApiState {
    pub serial_mode: SerialMode,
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

async fn authorize_mutation(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    if req.method() == axum::http::Method::POST
        && let Err(resp) = check_origin(req.headers())
    {
        return resp;
    }
    next.run(req).await
}

#[derive(Clone, Copy)]
enum Admission {
    Fresh,
    Verified,
}
pub fn router(state: ApiState) -> Router {
    Router::new()
        .route("/api/v1/info", get(handle_info))
        .route("/api/v1/run", post(handle_run))
        .route("/api/v1/cmd", post(handle_cmd))
        .route("/api/v1/state", get(handle_state))
        .route("/api/v1/log", get(handle_log))
        .route("/api/v1/devices", get(handle_devices))
        .route("/api/v1/events", get(handle_events))
        .route("/api/v1/devices/{id}/id", post(handle_identify))
        .route("/api/v1/devices/{id}/identify", post(handle_identify))
        .route("/api/v1/devices/{id}/config", post(handle_device_config))
        .route(
            "/api/v1/devices/{target}/flash/verified",
            post(handle_flash).layer(axum::Extension(Admission::Verified)),
        )
        .route(
            "/api/v1/devices/{target}/flash",
            get(preview_flash)
                .post(handle_flash)
                .layer(axum::Extension(Admission::Fresh)),
        )
        .layer(axum::middleware::from_fn(authorize_mutation))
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
    last_sample_age_ms: Option<u64>,
    last_serial_scan_age_ms: Option<u64>,
    serial_error: Option<String>,
    overlay_secs: u64,
    disk_mount: String,
    serial_enabled: bool,
    auto_update: bool,
    configured_auto_update: bool,
    config_path: Option<String>,
    config_exists: bool,
    alerts: AlertsConfig,
    boards: Vec<BoardInfo>,
    overlay_dirs: Vec<String>,
}

async fn handle_info(State(state): State<ApiState>) -> Response {
    tokio::task::spawn_blocking(move || service_info(state).into_response())
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn service_info(state: ApiState) -> impl IntoResponse {
    let snap = state.store.current();
    let (
        listen,
        sample_ms,
        overlay_secs,
        disk_mount,
        auto_update,
        alerts,
        config_path,
        config_exists,
    ) = if let Ok(guard) = state.config.lock() {
        let (cfg, path) = &*guard;
        let exists = path.as_deref().is_some_and(|p| p.is_file());
        (
            cfg.listen.clone(),
            cfg.sample_interval().as_millis() as u64,
            cfg.overlay_duration().as_secs(),
            cfg.resolved_disk_mount(),
            cfg.auto_update,
            cfg.alerts.clone(),
            path.as_deref().map(|p| p.display().to_string()),
            exists,
        )
    } else {
        let def = Config::default();
        let dm = def.resolved_disk_mount();
        (
            def.listen.clone(),
            def.sample_interval().as_millis() as u64,
            def.overlay_secs,
            dm,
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

    let (last_serial_scan_age_ms, serial_error) = state.devices.serial_health();
    Json(ServiceInfo {
        last_serial_scan_age_ms,
        serial_error,
        last_sample_age_ms: state
            .store
            .sample_age(Instant::now())
            .map(|age| age.as_millis() as u64),
        version: env!("CARGO_PKG_VERSION"),
        host_name: snap.host_name.clone(),
        listen,
        started_at_unix_ms: state.started_at_unix_ms,
        sample_ms,
        overlay_secs,
        disk_mount,
        serial_enabled: state.serial_mode != SerialMode::Disabled,
        auto_update: state.serial_mode == SerialMode::Automatic,
        configured_auto_update: auto_update,
        config_path,
        config_exists,
        alerts,
        boards,
        overlay_dirs,
    })
}

/// Strict loopback Origin parser: accepts only `http://` with exact host
/// `127.0.0.1`, `localhost`, or `[::1]` and an optional valid port (`1..=65535`).
/// Rejects prefix-spoofed origins like `http://localhost.evil.com` or `http://127.0.0.1@evil.com`.
pub fn is_allowed_loopback_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let Some(rest) = trimmed.strip_prefix("http://").or_else(|| {
        (trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://")).then(|| &trimmed[7..])
    }) else {
        return false;
    };
    if rest.is_empty()
        || rest.contains(['/', '?', '#', '@'])
        || rest.chars().any(char::is_whitespace)
    {
        return false;
    }

    let (host, port_opt) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let Some((ipv6, tail)) = after_bracket.split_once(']') else {
            return false;
        };
        if ipv6 != "::1" {
            return false;
        }
        let port_opt = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(p)
        } else {
            return false;
        };
        ("[::1]", port_opt)
    } else if let Some((h, p)) = rest.split_once(':') {
        (h, Some(p))
    } else {
        (rest, None)
    };

    let host_ok = host == "127.0.0.1" || host == "[::1]" || host.eq_ignore_ascii_case("localhost");
    if !host_ok {
        return false;
    }

    match port_opt {
        None => true,
        Some(port_str) => {
            !port_str.is_empty()
                && port_str.bytes().all(|b| b.is_ascii_digit())
                && port_str.parse::<u16>().is_ok_and(|p| p >= 1)
        }
    }
}

fn check_origin(headers: &HeaderMap) -> Result<(), Response> {
    let Some(origin) = headers.get("origin") else {
        return Ok(());
    };
    let Ok(origin_str) = origin.to_str() else {
        return Err((StatusCode::FORBIDDEN, "cross-origin request rejected").into_response());
    };
    if is_allowed_loopback_origin(origin_str) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "cross-origin request rejected").into_response())
    }
}

async fn handle_cmd(State(state): State<ApiState>, body: String) -> Response {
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
    Json(&*snap.recent_events).into_response()
}

async fn handle_devices(State(state): State<ApiState>) -> impl IntoResponse {
    Json(state.devices.inventory())
}

async fn handle_identify(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match state.devices.identify(&id).await {
        Ok(()) => (StatusCode::OK, "ok\n").into_response(),
        Err(reason) => (StatusCode::NOT_FOUND, format!("err {reason}\n")).into_response(),
    }
}

/// Missing fields leave the setting untouched. Explicit JSON null removes it.
fn patch_field<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceConfigUpdate {
    /// UI brightness percentage (`0..=100`), converted to the `0..=255` firmware scale.
    #[serde(default, deserialize_with = "patch_field")]
    brightness: Option<Option<u8>>,
    /// Optional raw firmware brightness (`0..=255`). Mutually exclusive with `brightness`.
    #[serde(default, deserialize_with = "patch_field")]
    brightness_raw: Option<Option<u8>>,
    #[serde(default, deserialize_with = "patch_field")]
    rotation: Option<Option<u16>>,
    #[serde(default, deserialize_with = "patch_field")]
    quiet: Option<Option<bool>>,
    #[serde(default, deserialize_with = "patch_field")]
    face: Option<Option<String>>,
}

#[derive(Debug, Serialize)]
struct DeviceConfigResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    face_support: Option<&'static str>,
    applied: bool,
    saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

async fn handle_device_config(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    request: axum::extract::Request,
) -> Response {
    let Json(patch) = match Json::<DeviceConfigUpdate>::from_request(request, &state).await {
        Ok(patch) => patch,
        Err(rejection) => return rejection.into_response(),
    };
    let mut updates = Vec::new();
    if patch.brightness.is_some() && patch.brightness_raw.is_some() {
        return (
            StatusCode::BAD_REQUEST,
            "err specify either brightness (0..=100) or brightness_raw (0..=255), not both\n",
        )
            .into_response();
    }
    if let Some(pct) = patch.brightness {
        if pct.is_some_and(|n| n > 100) {
            return (
                StatusCode::BAD_REQUEST,
                "err brightness must be between 0 and 100\n",
            )
                .into_response();
        }
        updates.push((
            format!("@{id}/cfg.brightness"),
            pct.map(|n| brightness_pct_to_u8(n).to_string()),
        ));
    }
    if let Some(raw) = patch.brightness_raw {
        updates.push((format!("@{id}/cfg.brightness"), raw.map(|n| n.to_string())));
    }
    if let Some(r) = patch.rotation {
        updates.push((format!("@{id}/cfg.rotation"), r.map(|n| n.to_string())));
    }
    if let Some(q) = patch.quiet {
        updates.push((
            format!("@{id}/cfg.quiet"),
            q.map(|q| u8::from(q).to_string()),
        ));
    }
    let face_support = patch.face.as_ref().and_then(Option::as_ref).map(|face| {
        let inv = state.devices.inventory();
        match inv
            .devices
            .iter()
            .find(|dev| dev.id == id && dev.kind == DeviceKind::Serial)
        {
            Some(dev) if dev.capabilities.faces.contains(face) => "supported",
            Some(dev) if !dev.capabilities.faces.is_empty() => "incompatible",
            _ => "unknown",
        }
    });
    if let Some(face) = patch.face {
        updates.push((format!("@{id}/cfg.face"), face));
    }

    if updates.is_empty() {
        return (StatusCode::BAD_REQUEST, "err empty configuration patch\n").into_response();
    }
    tokio::task::spawn_blocking(move || apply_config(state, updates, face_support))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn apply_config(
    state: ApiState,
    updates: Vec<(String, Option<String>)>,
    face_support: Option<&'static str>,
) -> Response {
    // Persist user intent to suzu.toml if a config path is configured, reporting
    // write failures explicitly so callers know when a change is RAM-only.
    let (saved, config_path, save_err) = match state.config.lock() {
        Ok(mut guard) => {
            let patch = updates
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_deref()))
                .collect::<Vec<_>>();
            let (cfg, path) = &mut *guard;
            let path_text = path.as_ref().map(|p| p.display().to_string());
            match cfg.commit(&state.store, path.as_deref(), &patch) {
                Err(err) => {
                    return (StatusCode::BAD_REQUEST, format!("err {err}\n")).into_response();
                }
                Ok(crate::config::SaveOutcome::Saved) => (true, path_text, None),
                Ok(crate::config::SaveOutcome::MemoryOnly) => (false, path_text, None),
                Ok(crate::config::SaveOutcome::Failed(err)) => (
                    false,
                    path_text,
                    Some(format!(
                        "applied in RAM only; failed to save configuration: {err:#}"
                    )),
                ),
            }
        }
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    let status = if save_err.is_some() {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    };

    (
        status,
        Json(DeviceConfigResponse {
            face_support,
            applied: true,
            saved,
            config_path,
            error: save_err,
        }),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FlashRequest {
    plan: Option<crate::device::FlashPlan>,
    board: Option<String>,
}

#[derive(Deserialize)]
struct RunReport {
    id: String,
    owner: String,
    action: String,
    text: String,
}

async fn handle_run(State(state): State<ApiState>, request: axum::extract::Request) -> Response {
    let Json(report) = match Json::<RunReport>::from_request(request, &state).await {
        Ok(report) => report,
        Err(rejection) => return rejection.into_response(),
    };
    match state
        .store
        .report_run(&report.id, &report.owner, &report.action, &report.text)
    {
        Ok(interval) => interval.to_string().into_response(),
        Err("run cleared") => StatusCode::CONFLICT.into_response(),
        Err(reason) => (StatusCode::BAD_REQUEST, reason).into_response(),
    }
}

async fn preview_flash(State(state): State<ApiState>, Path(target): Path<String>) -> Response {
    if state.serial_mode == SerialMode::Disabled {
        return StatusCode::FORBIDDEN.into_response();
    }
    match tokio::task::spawn_blocking(move || {
        state
            .devices
            .preview_flash(&target, state.firmware_dir.as_deref())
    })
    .await
    {
        Ok(Ok(plan)) => ([("cache-control", "no-store")], Json(plan)).into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, e).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn handle_flash(
    State(state): State<ApiState>,
    axum::Extension(admission): axum::Extension<Admission>,
    Path(target): Path<String>,
    body: String,
) -> Response {
    if state.serial_mode == SerialMode::Disabled {
        return (
            StatusCode::FORBIDDEN,
            "err firmware writes disabled by --no-serial\n",
        )
            .into_response();
    }
    let request = if body.trim().is_empty() {
        FlashRequest::default()
    } else {
        match serde_json::from_str::<FlashRequest>(&body) {
            Ok(req) => req,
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

    if matches!(admission, Admission::Verified) && request.plan.is_none() {
        return (StatusCode::BAD_REQUEST, "err expected a current flash plan").into_response();
    }
    match state
        .devices
        .flash_checked(
            &target,
            request
                .board
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            state.firmware_dir.as_deref(),
            None,
            request.plan,
        )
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
        self.devices.detach_virtual(&self.id);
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
        state.devices.attach_virtual(crate::device::DeviceSummary {
            id: client_id.clone(),
            board: match client_kind {
                DeviceKind::Pulse => "console-pulse".into(),
                _ => "web-app".into(),
            },
            fw_version: env!("CARGO_PKG_VERSION").into(),
            kind: client_kind,
            endpoint: "loopback-sse".into(),
            update_available: None,
            capabilities: Capabilities {
                want: vec!["".into()],
                hz: 10,
                max_line: 512,
                max_entries: 64,
                max_key: 64,
                max_val: 256,
                counted: false,
                evtms: false,
                faces: vec!["default".into()],
            },
        });
        let _guard = DetachOnDrop {
            devices: state.devices.clone(),
            id: client_id,
        };

        let mut snap_rx = state.store.subscribe();
        let mut inv_rx = state.devices.subscribe_inventory();
        let mut shutdown = state.shutdown.clone();

        let stream = async {
            // Send initial state, log, and device inventory.
            let mut heartbeat = tokio::time::interval_at(
                tokio::time::Instant::now() + Duration::from_secs(10),
                Duration::from_secs(10),
            );
            let mut last_log = None;
            let initial = snap_rx.borrow_and_update().clone();
            if !send_snapshot_events(&tx, &initial, &mut last_log).await {
                return;
            }
            if !send_json_event(&tx, "devices", &state.devices.inventory()).await {
                return;
            }

            loop {
                tokio::select! {
                    _=heartbeat.tick()=>{
                        if !send_json_event(&tx,"heartbeat",&unix_now_ms()).await{return;}
                    }
                    changed = snap_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let snap = snap_rx.borrow_and_update().clone();
                        if !send_snapshot_events(&tx, &snap, &mut last_log).await {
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
                }
            }
        };
        // A full queue must never delay shutdown or keep a closed client registered.
        tokio::select! {
            _ = shutdown.wait_for(|stop| *stop) => {
                let _ = tx.try_send(Ok(Event::default().event("bye").data("{}")));
            }
            _ = tx.closed() => {}
            _ = stream => {}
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
    last_log: &mut Option<u64>,
) -> bool {
    let view = snap.view_at(Instant::now());
    if !send_json_event(tx, "state", &view).await {
        return false;
    }
    let revision = snap.recent_events.back().map_or(0, |entry| entry.seq);
    if *last_log == Some(revision) {
        return true;
    }
    *last_log = Some(revision);
    send_json_event(tx, "log", &*snap.recent_events).await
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
        app_with_mode(SerialMode::Automatic)
    }

    fn app_with_mode(serial_mode: SerialMode) -> Router {
        app_with_devices(serial_mode, DeviceManager::new(BoardManifest::embedded()))
    }

    fn app_with_devices(serial_mode: SerialMode, devices: DeviceManager) -> Router {
        let store = SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        let (_tx, rx) = watch::channel(false);
        router(ApiState {
            store,
            devices,
            config: Arc::new(Mutex::new((Config::default(), None))),
            serial_mode,
            firmware_dir: None,
            shutdown: rx,
            started_at_unix_ms: 1_700_000_000_000,
        })
    }

    #[tokio::test]
    async fn sse_log_tracks_sequence_even_when_the_ring_is_full() {
        let store = SnapshotStore::new(
            "test".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        let (tx, mut rx) = mpsc::channel(4);
        let mut revision = None;
        let old = store.current();
        assert!(send_snapshot_events(&tx, &old, &mut revision).await);
        assert_eq!(rx.len(), 2);
        let _ = rx.recv().await.unwrap().unwrap();
        let _ = rx.recv().await.unwrap().unwrap();
        store.set("sys.cpu", "20").unwrap();
        assert!(Arc::ptr_eq(
            &old.recent_events,
            &store.current().recent_events
        ));
        assert!(send_snapshot_events(&tx, &store.current(), &mut revision).await);
        assert_eq!(rx.len(), 1);
        let _ = rx.recv().await.unwrap().unwrap();
        for _ in 0..55 {
            store
                .emit(crate::snapshot::EventLevel::Info, "test", "text")
                .unwrap();
            assert!(send_snapshot_events(&tx, &store.current(), &mut revision).await);
            assert_eq!(rx.len(), 2);
            let _ = rx.recv().await.unwrap().unwrap();
            let _ = rx.recv().await.unwrap().unwrap();
        }
        assert!(old.recent_events.is_empty());
    }

    #[tokio::test]
    async fn stalled_sse_does_not_own_a_composer_or_block_detach() {
        for client in ["pulse", "web"] {
            let store = SnapshotStore::new(
                "test".into(),
                BTreeMap::new(),
                Duration::from_secs(6),
                &BTreeMap::new(),
            );
            let devices = DeviceManager::new(BoardManifest::embedded());
            let (stop, shutdown) = watch::channel(false);
            let app = router(ApiState {
                store: store.clone(),
                devices: devices.clone(),
                config: Arc::new(Mutex::new((Config::default(), None))),
                serial_mode: SerialMode::Disabled,
                firmware_dir: None,
                shutdown,
                started_at_unix_ms: 0,
            });
            let response = app
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/events?client={client}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            for i in 0..80 {
                store.set("sys.cpu", &i.to_string()).unwrap();
                tokio::task::yield_now().await;
            }
            assert!(devices.active_handles().is_empty());
            assert_eq!(devices.inventory().devices.len(), 1);
            let mut changes = devices.subscribe_inventory();
            if client == "web" {
                drop(response);
            } else {
                stop.send(true).unwrap();
            }
            tokio::time::timeout(Duration::from_secs(1), changes.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(devices.inventory().devices.is_empty());
        }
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
    async fn reports_effective_policy_and_blocks_flash_before_target_lookup() {
        for mode in [
            SerialMode::Disabled,
            SerialMode::Manual,
            SerialMode::Automatic,
        ] {
            let req = Request::get("/api/v1/info").body(Body::empty()).unwrap();
            let response = app_with_mode(mode).oneshot(req).await.unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), 32768)
                .await
                .unwrap();
            let info: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(info["serial_enabled"], mode != SerialMode::Disabled);
            assert_eq!(info["auto_update"], mode == SerialMode::Automatic);
            assert_eq!(info["configured_auto_update"], true);
        }
        let req = Request::post("/api/v1/devices/unknown/flash")
            .body(Body::from("invalid json"))
            .unwrap();
        let response = app_with_mode(SerialMode::Disabled)
            .oneshot(req)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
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

    #[tokio::test]
    async fn verified_flash_rejects_a_plan_from_a_previous_session() {
        let devices = DeviceManager::new(BoardManifest::embedded());
        let attach = || {
            devices.attach_serial(
                "esp32-aabbcc".into(),
                "esp32-tdisplay".into(),
                "0.1.0".into(),
                "in-memory".into(),
                Default::default(),
            )
        };
        let _first = attach();
        let app = app_with_devices(SerialMode::Automatic, devices.clone());
        let path = "/api/v1/devices/esp32-aabbcc/flash";
        let preview = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(preview.status(), StatusCode::OK);
        assert_eq!(preview.headers()["cache-control"], "no-store");
        let bytes = axum::body::to_bytes(preview.into_body(), 4096)
            .await
            .unwrap();
        let plan: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            plan["images"]["esp32-tdisplay"]["sha256"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        devices.detach("esp32-aabbcc");
        let _replacement = attach();
        let req = Request::post(format!("{path}/verified"))
            .header("content-type", "application/json")
            .body(Body::from(serde_json::json!({"plan":plan}).to_string()))
            .unwrap();
        let response = app.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert!(
            std::str::from_utf8(&bytes)
                .unwrap()
                .contains("target changed")
        );
        assert!(devices.inventory().updates.is_empty());
    }

    #[test]
    fn strict_loopback_origin_parser_rejects_prefix_spoofing() {
        for good in [
            "http://127.0.0.1",
            "http://127.0.0.1:7899",
            "http://localhost",
            "http://localhost:7899",
            "http://LOCALHOST:3000",
            "http://[::1]",
            "http://[::1]:7899",
        ] {
            assert!(is_allowed_loopback_origin(good), "should allow {good}");
        }
        for bad in [
            "http://localhost.evil.com",
            "http://localhost.evil.com:7899",
            "http://127.0.0.1.evil.com",
            "http://127.0.0.1@evil.com",
            "http://localhost@evil.com",
            "http://[::1]evil.com",
            "http://[::1]:7899/extra",
            "http://127.0.0.1:7899/path",
            "http://127.0.0.2:7899",
            "http://localhost:0",
            "http://localhost:99999",
            "http://localhost:",
            "https://127.0.0.1:7899",
            "https://localhost:7899",
            "null",
            "",
        ] {
            assert!(!is_allowed_loopback_origin(bad), "should reject {bad}");
        }
    }

    #[tokio::test]
    async fn config_checks_origin_before_decoding_json() {
        for body in ["{", r#"{"rotation":"bad"}"#] {
            let req = Request::post("/api/v1/devices/Unit.1/config")
                .header("origin", "https://evil.example")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            assert_eq!(
                test_app().oneshot(req).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
    }

    #[tokio::test]
    async fn run_checks_origin_before_decoding_json() {
        let app = test_app();
        for (body, local_status) in [
            ("{", StatusCode::BAD_REQUEST),
            ("{}", StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            for (origin, expected) in [
                ("https://evil.example", StatusCode::FORBIDDEN),
                ("http://localhost:7899", local_status),
            ] {
                let req = Request::post("/api/v1/run")
                    .header("origin", origin)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap();
                assert_eq!(app.clone().oneshot(req).await.unwrap().status(), expected);
            }
        }
    }

    #[tokio::test]
    async fn every_mutating_route_enforces_origin_and_allows_absent_origin() {
        let store = SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        let devices = DeviceManager::new(BoardManifest::embedded());
        let _rx = devices.attach_serial(
            "esp8266-test".into(),
            "esp8266-oled".into(),
            "0.1.2".into(),
            "COM1".into(),
            Capabilities::default(),
        );
        let (_tx, shut_rx) = watch::channel(false);
        let app = router(ApiState {
            store,
            devices,
            config: Arc::new(Mutex::new((Config::default(), None))),
            serial_mode: SerialMode::Automatic,
            firmware_dir: None,
            shutdown: shut_rx,
            started_at_unix_ms: 1_700_000_000_000,
        });

        let routes: [(&str, &str, &str); 7] = [
            (
                "/api/v1/run",
                "application/json",
                r#"{"id":"test","owner":"aa","action":"running","text":"build"}"#,
            ),
            (
                "/api/v1/devices/no-such-dev/flash/verified",
                "application/json",
                "{}",
            ),
            ("/api/v1/cmd", "text/plain", "info test ok\n"),
            ("/api/v1/devices/esp8266-test/id", "text/plain", ""),
            ("/api/v1/devices/esp8266-test/identify", "text/plain", ""),
            (
                "/api/v1/devices/esp8266-test/config",
                "application/json",
                r#"{"rotation":90}"#,
            ),
            (
                "/api/v1/devices/no-such-dev/flash",
                "application/json",
                "{}",
            ),
        ];

        for (uri, ct, body) in routes {
            for malformed in [vec![0xff], b"{".to_vec()] {
                let req = Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("origin", "https://unrelated.invalid")
                    .header("content-type", ct)
                    .body(Body::from(malformed))
                    .unwrap();
                assert_eq!(
                    app.clone().oneshot(req).await.unwrap().status(),
                    StatusCode::FORBIDDEN,
                    "{uri}"
                );
            }
            // Spoofed prefix origin must be rejected on every mutating route.
            let bad = Request::builder()
                .method("POST")
                .uri(uri)
                .header("origin", "http://localhost.evil.com:7899")
                .header("content-type", ct)
                .body(Body::from(body))
                .unwrap();
            let resp = app.clone().oneshot(bad).await.unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "spoofed origin must be forbidden on {uri}"
            );

            // Local CLI/script without an Origin header must NOT be rejected with 403.
            let no_origin = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", ct)
                .body(Body::from(body))
                .unwrap();
            let resp = app.clone().oneshot(no_origin).await.unwrap();
            assert_ne!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "missing Origin must be allowed on {uri}"
            );
            if !uri.contains("/flash") {
                assert_eq!(resp.status(), StatusCode::OK, "expected 200 on {uri}");
            }
        }
    }

    #[tokio::test]
    async fn device_config_converts_brightness_scale_and_reports_save_failures() {
        let dir = tempfile::tempdir().unwrap();
        let good_cfg_path = dir.path().join("suzu.toml");

        let store = SnapshotStore::new(
            "nas-01".into(),
            BTreeMap::new(),
            Duration::from_secs(6),
            &BTreeMap::new(),
        );
        let devices = DeviceManager::new(BoardManifest::embedded());
        let (_tx, shut_rx) = watch::channel(false);
        let app = router(ApiState {
            store: store.clone(),
            devices: devices.clone(),
            config: Arc::new(Mutex::new((Config::default(), Some(good_cfg_path.clone())))),
            serial_mode: SerialMode::Automatic,
            firmware_dir: None,
            shutdown: shut_rx.clone(),
            started_at_unix_ms: 1_700_000_000_000,
        });

        for invalid in [r#"{}"#, r#"{"brightness":80,"wrong":true}"#] {
            let req = Request::builder()
                .method("POST")
                .uri("/api/v1/devices/esp8266-a1/config")
                .header("content-type", "application/json")
                .body(Body::from(invalid))
                .unwrap();
            assert!(
                app.clone()
                    .oneshot(req)
                    .await
                    .unwrap()
                    .status()
                    .is_client_error()
            );
            assert!(!good_cfg_path.exists());
        }
        for face in [
            "",
            "bad/name",
            "two words",
            "123456789012345678901234567890123",
        ] {
            let before = store.current();
            let req = Request::builder()
                .method("POST")
                .uri("/api/v1/devices/esp8266-a1/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"brightness":42,"face":face}).to_string(),
                ))
                .unwrap();
            assert_eq!(
                app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::BAD_REQUEST
            );
            assert!(Arc::ptr_eq(&before, &store.current()));
            assert!(!good_cfg_path.exists());
        }
        store.set("cfg.quiet", "true").unwrap();
        for (patch, value) in [
            (r#"{"quiet":false}"#, "0"),
            (r#"{"rotation":90}"#, "0"),
            (r#"{"quiet":null}"#, "1"),
        ] {
            let req = Request::post("/api/v1/devices/esp8266-a1/config")
                .header("content-type", "application/json")
                .body(Body::from(patch))
                .unwrap();
            assert_eq!(
                app.clone().oneshot(req).await.unwrap().status(),
                StatusCode::OK
            );
            assert_eq!(
                store.current().resolved_for_device("esp8266-a1")["cfg.quiet"],
                value
            );
        }
        assert!(
            !Config::load(Some(&good_cfg_path))
                .unwrap()
                .0
                .keys
                .contains_key("@esp8266-a1/cfg.quiet")
        );
        // 100% -> 255 in snapshot and saved to suzu.toml
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/esp8266-a1/config")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"brightness":100}"#))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(body["applied"], true);
        assert_eq!(body["saved"], true);
        assert_eq!(
            store
                .current()
                .resolved_for_device("esp8266-a1")
                .get("cfg.brightness")
                .map(String::as_str),
            Some("255")
        );
        assert!(good_cfg_path.is_file());

        // 50% -> 128, 0% -> 0, 101% -> 400
        let req50 = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/esp8266-a1/config")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"brightness":50}"#))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(req50).await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            store
                .current()
                .resolved_for_device("esp8266-a1")
                .get("cfg.brightness")
                .map(String::as_str),
            Some("128")
        );

        let req_bad = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/esp8266-a1/config")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"brightness":101}"#))
            .unwrap();
        let response = app.clone().oneshot(req_bad).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(&body[..], b"err brightness must be between 0 and 100\n");

        // Save failure: point config_path at an existing directory so atomic rename fails.
        let unwritable_path = dir.path().join("is-a-directory");
        std::fs::create_dir(&unwritable_path).unwrap();
        let app_fail = router(ApiState {
            store: store.clone(),
            devices,
            config: Arc::new(Mutex::new((Config::default(), Some(unwritable_path)))),
            serial_mode: SerialMode::Automatic,
            firmware_dir: None,
            shutdown: shut_rx,
            started_at_unix_ms: 1_700_000_000_000,
        });
        let req_fail = Request::builder()
            .method("POST")
            .uri("/api/v1/devices/esp8266-a1/config")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"rotation":180}"#))
            .unwrap();
        let resp = app_fail.oneshot(req_fail).await.unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(body["applied"], true);
        assert_eq!(body["saved"], false);
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("applied in RAM only")
        );
        // Change WAS still applied in RAM even though disk save failed.
        assert_eq!(
            store
                .current()
                .resolved_for_device("esp8266-a1")
                .get("cfg.rotation")
                .map(String::as_str),
            Some("180")
        );
    }

    #[tokio::test]
    async fn face_support_tracks_the_current_peer_without_blocking_staging() {
        let devices = DeviceManager::new(BoardManifest::embedded());
        let app = app_with_devices(SerialMode::Manual, devices.clone());
        for (greeting, support) in [
            (None, "unknown"),
            (Some("hi peer custom 0.1.0"), "unknown"),
            (Some("hi peer custom 0.1.0 faces=spark,focus"), "supported"),
            (Some("hi peer custom 0.2.0 faces=focus"), "incompatible"),
        ] {
            let _channel = greeting.map(|line| {
                let hi = crate::device::protocol::parse_hi(line).unwrap();
                let caps = devices.manifest().resolve_peer(&hi);
                devices.attach_serial(
                    "peer".into(),
                    hi.board,
                    "0.1.0".into(),
                    "memory".into(),
                    caps,
                )
            });
            let req = Request::post("/api/v1/devices/peer/config")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"face":"spark"}"#))
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(resp.into_body(), 4096).await.unwrap(),
            )
            .unwrap();
            assert_eq!(body["face_support"], support);
            assert_eq!(body["applied"], true);
            assert_eq!(body["saved"], false);
            devices.detach("peer");
        }
    }
}
