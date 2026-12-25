use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, info, warn};

use crate::audio::AudioBackend;
use crate::bluez::{BluezConnectionEvent, BluezController};
use crate::config::Config;
use crate::state::{BridgeHandle, BridgeState};

/// Periodically verifies consistency between BlueZ and PipeWire/PulseAudio:
/// - Detects "Stuck Sinks" (BlueZ reports connected, but PipeWire sink vanished)
/// - Reconciles missed D-Bus disconnect signals
pub fn spawn_watchdog(
    config: Config,
    bridge: BridgeHandle,
    bluez: Arc<dyn BluezController>,
    audio: Arc<dyn AudioBackend>,
) {
    if !config.watchdog.enabled {
        info!("Bluetooth/PipeWire watchdog disabled in config");
        return;
    }

    let interval = Duration::from_secs(config.watchdog.interval_secs.max(10));

    tokio::spawn(async move {
        info!(interval_secs = interval.as_secs(), "Started Stuck-Sink & Bluetooth watchdog");

        loop {
            tokio::time::sleep(interval).await;

            let Some(status) = bridge.status().await else {
                break;
            };

            if !matches!(status.state, BridgeState::Connected | BridgeState::IdleWait) {
                continue;
            }

            let bt_connected = match bluez.is_connected().await {
                Ok(c) => c,
                Err(err) => {
                    debug!("Watchdog BlueZ check skipped: {err}");
                    continue;
                }
            };

            if !bt_connected {
                warn!("Watchdog detected stale connected state (BlueZ reports disconnected); reconciling");
                bridge
                    .notify_bluez_event(BluezConnectionEvent::Disconnected)
                    .await;
                continue;
            }

            if let Some(sink) = &status.active_sink {
                match audio.sink_exists(&sink.name).await {
                    Ok(true) => {
                        debug!(sink = %sink.name, "Watchdog health check passed");
                    }
                    Ok(false) => {
                        warn!(
                            sink = %sink.name,
                            "Watchdog detected Stuck Sink (BlueZ connected, PipeWire sink missing); triggering soft reconnect"
                        );
                        let had_sources = !status.active_sources.is_empty();
                        bridge.manual_disconnect().await;
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        if had_sources {
                            bridge.manual_connect().await;
                        }
                    }
                    Err(err) => {
                        debug!("Watchdog sink_exists check failed: {err}");
                    }
                }
            }
        }
    });
}
