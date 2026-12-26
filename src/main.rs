mod api;
mod arbiter;
mod audio;
mod bluez;
mod config;
mod diagnostics;
mod metrics;
mod mqtt;
mod music_assistant;
mod quiet_hours;
mod state;
mod tts;
mod wake;
mod watchdog;

use std::sync::Arc;

use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::api::AppState;
use crate::audio::monitor::spawn_stream_monitor;
use crate::audio::pulse::PactlAudioBackend;
use crate::bluez::avrcp::spawn_avrcp_watcher;
use crate::bluez::dbus::DbusBluezController;
use crate::bluez::BluezController;
use crate::config::Config;
use crate::diagnostics::{LogBuffer, LogBufferLayer};
use crate::metrics::BridgeMetrics;
use crate::mqtt::spawn_mqtt_client;
use crate::state::spawn_bridge_actor;
use crate::watchdog::spawn_watchdog;

#[tokio::main]
async fn main() {
    let log_buffer = LogBuffer::new();
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("bt_audio_bridge=info"));

    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .with(LogBufferLayer::new(log_buffer.clone()))
        .init();

    let config_path = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("BT_BRIDGE_CONFIG").ok())
        .unwrap_or_else(|| "/etc/bt-audio-bridge/config.toml".to_string());

    let cfg = match Config::load_or_default(&config_path) {
        Ok(c) => c,
        Err(err) => {
            error!(path = %config_path, "Failed to load configuration: {err}");
            std::process::exit(1);
        }
    };

    info!(
        mac = %cfg.bluetooth.device_mac.as_deref().unwrap_or("UNCONFIGURED (select in Web-UI)"),
        adapter = %cfg.bluetooth.adapter,
        bind = %cfg.server.bind,
        "Starting bt-audio-bridge v{}",
        env!("CARGO_PKG_VERSION")
    );

    let bluez: Arc<dyn BluezController> = match DbusBluezController::new(&cfg).await {
        Ok(ctrl) => Arc::new(ctrl),
        Err(err) => {
            error!("Failed to initialize BlueZ D-Bus controller: {err}");
            std::process::exit(1);
        }
    };

    let audio: Arc<dyn audio::AudioBackend> = Arc::new(PactlAudioBackend::new(&cfg));
    let metrics = Arc::new(BridgeMetrics::new());
    let bridge = spawn_bridge_actor(
        cfg.clone(),
        Arc::clone(&bluez),
        Arc::clone(&audio),
        Arc::clone(&metrics),
    );

    // Watch PipeWire/PulseAudio streams (enables Snapcast & hookless sources automatically).
    spawn_stream_monitor(cfg.clone(), Arc::clone(&audio), bridge.clone());

    // Stuck-Sink & Bluetooth health watchdog.
    spawn_watchdog(
        cfg.clone(),
        bridge.clone(),
        Arc::clone(&bluez),
        Arc::clone(&audio),
    );

    // Watch BlueZ AVRCP remote media-key events (forwards to MQTT & optional webhook).
    let (avrcp_tx, _) = tokio::sync::broadcast::channel(32);
    spawn_avrcp_watcher(cfg.avrcp.clone(), avrcp_tx.clone());

    // Optional Home Assistant MQTT Auto-Discovery client.
    spawn_mqtt_client(cfg.clone(), bridge.clone(), Arc::clone(&audio), avrcp_tx);

    // Subscribe to BlueZ PropertiesChanged signals so external disconnects are handled immediately.
    let (bz_tx, mut bz_rx) = mpsc::channel(32);
    if let Err(err) = bluez.start_event_watcher(bz_tx).await {
        warn!("Could not start BlueZ event watcher: {err}");
    } else {
        let bridge_for_watcher = bridge.clone();
        tokio::spawn(async move {
            while let Some(ev) = bz_rx.recv().await {
                bridge_for_watcher.notify_bluez_event(ev).await;
            }
        });
    }

    let app_state = AppState {
        config: cfg.clone(),
        bridge,
        bluez,
        audio,
        logs: log_buffer,
        metrics,
    };

    let app = api::build_router(app_state);
    let listener = match TcpListener::bind(&cfg.server.bind).await {
        Ok(l) => l,
        Err(err) => {
            error!(bind = %cfg.server.bind, "Failed to bind HTTP server: {err}");
            std::process::exit(1);
        }
    };

    info!(bind = %cfg.server.bind, "HTTP API & Web-UI listening");
    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        error!("HTTP server exited with error: {err}");
        std::process::exit(1);
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Shutdown signal received");
}
