use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::audio::player::{generate_chime_wav, play_alert_audio, AudioSource};
use crate::audio::AudioBackend;
use crate::bluez::{BluezController, DiscoveredDevice};
use crate::config::{Config, RuntimeSettings, SpeakerProfile};
use crate::diagnostics::{collect_diagnostics, DiagnosticsReport, LogBuffer};
use crate::metrics::BridgeMetrics;
use crate::state::{BridgeHandle, SourceEvent, StatusSnapshot};
use crate::tts::synthesize_speech;

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLE_CSS: &str = include_str!("../web/style.css");
const APP_JS: &str = include_str!("../web/app.js");

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub bridge: BridgeHandle,
    pub bluez: Arc<dyn BluezController>,
    pub audio: Arc<dyn AudioBackend>,
    pub logs: LogBuffer,
    pub metrics: Arc<BridgeMetrics>,
}

#[derive(Debug, Deserialize)]
pub struct LockRequest {
    pub locked: bool,
}

#[derive(Debug, Deserialize)]
pub struct FallbackRequest {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct VolumeRequest {
    pub percent: u8,
    /// Optional origin tag (e.g. `"airplay"`, `"mqtt"`, `"ui"`) used to prevent echo loops.
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct VolumeResponse {
    pub ok: bool,
    pub applied_percent: u8,
}

#[derive(Debug, Deserialize)]
pub struct QuietHoursRequest {
    /// `Some(true)` forces Night Mode ON, `Some(false)` forces OFF, `None` follows schedule.
    pub forced: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ScanRequest {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct PairRequest {
    pub mac: String,
}

#[derive(Debug, Deserialize)]
pub struct SelectDeviceRequest {
    pub mac: String,
    #[serde(default = "default_true")]
    pub auto_connect: bool,
}

#[derive(Debug, Deserialize)]
pub struct PlayUrlRequest {
    pub url: String,
    #[serde(default = "default_true")]
    pub duck_others: bool,
}

#[derive(Debug, Deserialize)]
pub struct SayRequest {
    pub text: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default = "default_true")]
    pub duck_others: bool,
}

#[derive(Debug, Deserialize)]
pub struct SwitchSpeakerRequest {
    pub id: String,
    #[serde(default = "default_true")]
    pub auto_connect: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct AckResponse {
    pub ok: bool,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        // Embedded Web-UI
        .route("/", get(ui_index))
        .route("/style.css", get(ui_css))
        .route("/app.js", get(ui_js))
        // Core API, Metrics & WebSocket
        .route("/health", get(health))
        .route("/metrics", get(get_metrics))
        .route("/api/v1/status", get(get_status))
        .route("/api/v1/ws", get(ws_handler))
        .route("/api/v1/connect", post(post_connect))
        .route("/api/v1/disconnect", post(post_disconnect))
        .route("/api/v1/lock", post(post_lock))
        .route("/api/v1/fallback", post(post_fallback))
        .route("/api/v1/quiet-hours", post(post_quiet_hours))
        .route("/api/v1/volume", post(post_volume))
        // HTTP / TTS Audio & Chime
        .route("/api/v1/play", post(post_play))
        .route("/api/v1/say", post(post_say))
        .route("/api/v1/chime", post(post_chime))
        // Multi-Speaker Profiles
        .route("/api/v1/speakers", get(get_speakers).post(post_speaker))
        .route("/api/v1/speakers/active", post(post_switch_speaker))
        .route("/api/v1/speakers/{id}", delete(delete_speaker))
        // Live Settings & Diagnostics
        .route("/api/v1/settings", get(get_settings).post(post_settings))
        .route("/api/v1/diagnostics", get(get_diagnostics))
        // Bluetooth Pairing & Scan-and-Select Wizard
        .route("/api/v1/bluetooth/scan", post(post_bt_scan))
        .route("/api/v1/bluetooth/devices", get(get_bt_devices))
        .route("/api/v1/bluetooth/pair", post(post_bt_pair))
        .route("/api/v1/bluetooth/select", post(post_bt_select))
        // Internal hooks (librespot, shairport-sync)
        .route("/internal/event", post(post_internal_event))
        .with_state(state)
}

async fn ui_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn ui_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE_CSS)
}

async fn ui_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        APP_JS,
    )
}

async fn health() -> &'static str {
    "ok"
}

async fn get_metrics(State(state): State<AppState>) -> Result<impl IntoResponse, StatusCode> {
    let snap = state
        .bridge
        .status()
        .await
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let body = state.metrics.render_prometheus(&snap);
    Ok((
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        body,
    ))
}

async fn get_status(State(state): State<AppState>) -> Result<Json<StatusSnapshot>, StatusCode> {
    state
        .bridge
        .status()
        .await
        .map(Json)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, state.bridge))
}

async fn handle_ws(mut socket: WebSocket, bridge: BridgeHandle) {
    let mut rx = bridge.subscribe_status();

    if let Some(initial) = bridge.status().await {
        if let Ok(json) = serde_json::to_string(&initial) {
            if socket.send(Message::Text(json.into())).await.is_err() {
                return;
            }
        }
    }

    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(snapshot) => {
                        if let Ok(json) = serde_json::to_string(&snapshot) {
                            if socket.send(Message::Text(json.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
}

async fn post_connect(State(state): State<AppState>) -> (StatusCode, Json<AckResponse>) {
    state.bridge.manual_connect().await;
    (StatusCode::ACCEPTED, Json(AckResponse { ok: true }))
}

async fn post_disconnect(State(state): State<AppState>) -> (StatusCode, Json<AckResponse>) {
    state.bridge.manual_disconnect().await;
    (StatusCode::ACCEPTED, Json(AckResponse { ok: true }))
}

async fn post_lock(
    State(state): State<AppState>,
    Json(req): Json<LockRequest>,
) -> (StatusCode, Json<AckResponse>) {
    state.bridge.set_lock(req.locked).await;
    (StatusCode::OK, Json(AckResponse { ok: true }))
}

async fn post_fallback(
    State(state): State<AppState>,
    Json(req): Json<FallbackRequest>,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    state
        .bridge
        .set_fallback(req.enabled)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(AckResponse { ok: true }))
}

async fn post_quiet_hours(
    State(state): State<AppState>,
    Json(req): Json<QuietHoursRequest>,
) -> (StatusCode, Json<AckResponse>) {
    state.bridge.set_quiet_hours_override(req.forced).await;
    (StatusCode::OK, Json(AckResponse { ok: true }))
}

async fn post_volume(
    State(state): State<AppState>,
    Json(req): Json<VolumeRequest>,
) -> Result<Json<VolumeResponse>, (StatusCode, String)> {
    let applied_percent = state
        .bridge
        .set_volume_from(req.percent, req.source)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(VolumeResponse {
        ok: true,
        applied_percent,
    }))
}

async fn post_play(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    let (audio_source, duck_others) = if content_type.contains("application/json") {
        let req: PlayUrlRequest = serde_json::from_slice(&body)
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")))?;
        (AudioSource::Url(req.url), req.duck_others)
    } else {
        if body.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "empty audio body".to_string()));
        }
        (AudioSource::Bytes(body.to_vec()), true)
    };

    let sink = state
        .bridge
        .ensure_connected_sink()
        .await
        .map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e))?;

    play_alert_audio(
        &state.config,
        &state.audio,
        &sink.name,
        audio_source,
        duck_others,
    )
    .await
    .map_err(|e| {
        warn!("HTTP audio playback failed: {e}");
        (StatusCode::BAD_GATEWAY, e.to_string())
    })?;

    state.metrics.inc_alert_played();
    Ok(Json(AckResponse { ok: true }))
}

async fn post_say(
    State(state): State<AppState>,
    Json(req): Json<SayRequest>,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    let tts_audio = synthesize_speech(&state.config.tts, &req.text, req.voice.as_deref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let sink = state
        .bridge
        .ensure_connected_sink()
        .await
        .map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e))?;

    let source = if tts_audio.is_wav {
        AudioSource::Wav(tts_audio.bytes)
    } else {
        AudioSource::Bytes(tts_audio.bytes)
    };

    play_alert_audio(
        &state.config,
        &state.audio,
        &sink.name,
        source,
        req.duck_others,
    )
    .await
    .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;

    state.metrics.inc_alert_played();
    Ok(Json(AckResponse { ok: true }))
}

async fn get_speakers(State(state): State<AppState>) -> Json<Vec<SpeakerProfile>> {
    Json(state.bridge.list_speakers().await)
}

async fn post_speaker(
    State(state): State<AppState>,
    Json(profile): Json<SpeakerProfile>,
) -> Result<Json<Vec<SpeakerProfile>>, (StatusCode, String)> {
    let list = state
        .bridge
        .upsert_speaker(profile)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(list))
}

async fn delete_speaker(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<SpeakerProfile>>, (StatusCode, String)> {
    let list = state
        .bridge
        .delete_speaker(id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    Ok(Json(list))
}

async fn post_switch_speaker(
    State(state): State<AppState>,
    Json(req): Json<SwitchSpeakerRequest>,
) -> Result<Json<SpeakerProfile>, (StatusCode, String)> {
    let active = state
        .bridge
        .switch_speaker(req.id, req.auto_connect)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(active))
}

async fn post_chime(
    State(state): State<AppState>,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    let sink = state
        .bridge
        .ensure_connected_sink()
        .await
        .map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e))?;

    let wav = generate_chime_wav(state.config.behavior.tts_wake_padding_ms);
    play_alert_audio(
        &state.config,
        &state.audio,
        &sink.name,
        AudioSource::Wav(wav),
        true,
    )
    .await
    .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;

    state.metrics.inc_alert_played();
    Ok(Json(AckResponse { ok: true }))
}

async fn post_bt_scan(
    State(state): State<AppState>,
    Json(req): Json<ScanRequest>,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    state
        .bluez
        .set_discovery(req.enabled)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(AckResponse { ok: true }))
}

async fn get_bt_devices(
    State(state): State<AppState>,
) -> Result<Json<Vec<DiscoveredDevice>>, (StatusCode, String)> {
    let devices = state
        .bluez
        .list_devices()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(devices))
}

async fn post_bt_pair(
    State(state): State<AppState>,
    Json(req): Json<PairRequest>,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    state
        .bluez
        .pair_and_trust(&req.mac)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(AckResponse { ok: true }))
}

async fn post_bt_select(
    State(state): State<AppState>,
    Json(req): Json<SelectDeviceRequest>,
) -> Result<Json<AckResponse>, (StatusCode, String)> {
    state
        .bridge
        .select_device(req.mac, req.auto_connect)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(AckResponse { ok: true }))
}

async fn post_internal_event(
    State(state): State<AppState>,
    Json(event): Json<SourceEvent>,
) -> (StatusCode, Json<AckResponse>) {
    state.bridge.send_event(event).await;
    (StatusCode::ACCEPTED, Json(AckResponse { ok: true }))
}

async fn get_settings(State(state): State<AppState>) -> Result<Json<RuntimeSettings>, StatusCode> {
    state
        .bridge
        .get_settings()
        .await
        .map(Json)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

async fn post_settings(
    State(state): State<AppState>,
    Json(req): Json<RuntimeSettings>,
) -> Result<Json<RuntimeSettings>, (StatusCode, String)> {
    let updated = state
        .bridge
        .update_settings(req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(updated))
}

async fn get_diagnostics(State(state): State<AppState>) -> Json<DiagnosticsReport> {
    let report = collect_diagnostics(&state.config, &state.bluez, &state.audio, &state.logs).await;
    Json(report)
}
