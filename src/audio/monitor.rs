use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, info};

use crate::audio::AudioBackend;
use crate::config::Config;
use crate::state::{BridgeHandle, SourceEvent};

/// Polls PipeWire/PulseAudio `sink-inputs` so clients without lifecycle hooks
/// (e.g., `snapclient` or local players) automatically trigger on-demand Bluetooth connect.
pub fn spawn_stream_monitor(
    config: Config,
    audio: Arc<dyn AudioBackend>,
    bridge: BridgeHandle,
) {
    if !config.audio.stream_monitor_enabled {
        info!("PipeWire/Pulse stream monitor disabled in config");
        return;
    }

    let interval = Duration::from_millis(config.audio.stream_monitor_interval_ms.max(250));
    let watched: Vec<String> = config
        .audio
        .watched_stream_clients
        .iter()
        .map(|s| s.to_lowercase())
        .collect();

    tokio::spawn(async move {
        info!(
            interval_ms = interval.as_millis(),
            clients = ?watched,
            "Started PipeWire/Pulse audio stream monitor"
        );
        let mut active_monitored: HashSet<String> = HashSet::new();

        loop {
            tokio::time::sleep(interval).await;

            let streams = match audio.list_active_streams().await {
                Ok(s) => s,
                Err(err) => {
                    debug!("Stream monitor poll skipped: {err}");
                    continue;
                }
            };

            let mut current_active: HashSet<String> = HashSet::new();
            for s in streams {
                if s.corked {
                    continue;
                }
                let app_lower = s.app_name.to_lowercase();
                if app_lower.contains("bt-audio-bridge-alert") {
                    continue;
                }
                if let Some(matched) = watched.iter().find(|w| app_lower.contains(w.as_str())) {
                    current_active.insert(format!("monitor:{matched}"));
                }
            }

            for started in current_active.difference(&active_monitored) {
                info!(source = %started, "Stream monitor detected active playback");
                bridge
                    .send_event(SourceEvent {
                        source: started.clone(),
                        event: "playing".to_string(),
                        track_id: None,
                        artist: None,
                        title: None,
                    })
                    .await;
            }

            for stopped in active_monitored.difference(&current_active) {
                info!(source = %stopped, "Stream monitor detected playback stopped");
                bridge
                    .send_event(SourceEvent {
                        source: stopped.clone(),
                        event: "stopped".to_string(),
                        track_id: None,
                        artist: None,
                        title: None,
                    })
                    .await;
            }

            if active_monitored != current_active {
                active_monitored = current_active;
            }
        }
    });
}
