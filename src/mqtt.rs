use std::sync::Arc;
use std::time::Duration;

use rumqttc::{AsyncClient, Event, Incoming, LastWill, MqttOptions, QoS};
use serde_json::json;
use tracing::{debug, info, warn};

use crate::audio::player::{generate_chime_wav, play_alert_audio, AudioSource};
use crate::audio::AudioBackend;
use crate::bluez::avrcp::AvrcpEvent;
use crate::config::Config;
use crate::state::{BridgeHandle, StatusSnapshot};

/// Spawns the optional Home Assistant MQTT Auto-Discovery client.
pub fn spawn_mqtt_client(
    config: Config,
    bridge: BridgeHandle,
    audio: Arc<dyn AudioBackend>,
    avrcp_tx: tokio::sync::broadcast::Sender<AvrcpEvent>,
) {
    if !config.mqtt.enabled {
        info!("MQTT / Home Assistant integration disabled in config");
        return;
    }

    let mqtt_cfg = config.mqtt.clone();
    let mut options = MqttOptions::new(&mqtt_cfg.client_id, &mqtt_cfg.host, mqtt_cfg.port);
    options.set_keep_alive(Duration::from_secs(30));

    if let (Some(user), Some(pass)) = (&mqtt_cfg.username, &mqtt_cfg.password) {
        if !user.is_empty() {
            options.set_credentials(user, pass);
        }
    }

    let avail_topic = format!("{}/availability", mqtt_cfg.topic_prefix);
    options.set_last_will(LastWill::new(
        avail_topic.clone(),
        "offline",
        QoS::AtLeastOnce,
        true,
    ));

    let (client, mut eventloop) = AsyncClient::new(options, 64);
    let prefix = mqtt_cfg.topic_prefix.clone();

    // Task 1: Forward StatusSnapshot broadcasts to MQTT state topic
    let pub_client = client.clone();
    let pub_bridge = bridge.clone();
    let pub_prefix = prefix.clone();
    tokio::spawn(async move {
        let mut rx = pub_bridge.subscribe_status();
        while let Ok(snapshot) = rx.recv().await {
            publish_state(&pub_client, &pub_prefix, &snapshot).await;
        }
    });

    // Task 1b: Forward AVRCP remote media-key events to `{prefix}/event/avrcp`
    let avrcp_client = client.clone();
    let avrcp_prefix = prefix.clone();
    let mut avrcp_rx = avrcp_tx.subscribe();
    tokio::spawn(async move {
        while let Ok(ev) = avrcp_rx.recv().await {
            if let Ok(payload) = serde_json::to_string(&ev) {
                let topic = format!("{avrcp_prefix}/event/avrcp");
                let _ = avrcp_client
                    .publish(&topic, QoS::AtLeastOnce, false, payload)
                    .await;
            }
        }
    });

    // Task 2: MQTT EventLoop (handles reconnects, discovery publish, and incoming HA commands)
    tokio::spawn(async move {
        info!(
            host = %config.mqtt.host,
            port = config.mqtt.port,
            topic_prefix = %prefix,
            "Starting Home Assistant MQTT Auto-Discovery client"
        );

        loop {
            match eventloop.poll().await {
                Ok(Event::Incoming(Incoming::ConnAck(_))) => {
                    info!("Connected to MQTT broker; publishing Home Assistant discovery configs");
                    let _ = client
                        .publish(&avail_topic, QoS::AtLeastOnce, true, "online")
                        .await;
                    publish_discovery(&client, &config).await;

                    for sub in [
                        format!("{prefix}/cmd/lock"),
                        format!("{prefix}/cmd/quiet_hours"),
                        format!("{prefix}/cmd/action"),
                        format!("{prefix}/cmd/speaker"),
                    ] {
                        if let Err(err) = client.subscribe(&sub, QoS::AtLeastOnce).await {
                            warn!(topic = %sub, "Failed to subscribe to MQTT topic: {err}");
                        }
                    }

                    if let Some(snap) = bridge.status().await {
                        publish_state(&client, &prefix, &snap).await;
                    }
                }
                Ok(Event::Incoming(Incoming::Publish(p))) => {
                    let payload = String::from_utf8_lossy(&p.payload).trim().to_string();
                    handle_mqtt_command(&p.topic, &payload, &prefix, &config, &bridge, &audio)
                        .await;
                }
                Ok(_) => {}
                Err(err) => {
                    warn!("MQTT connection error (retrying in 5s): {err}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    });
}

async fn handle_mqtt_command(
    topic: &str,
    payload: &str,
    prefix: &str,
    config: &Config,
    bridge: &BridgeHandle,
    audio: &Arc<dyn AudioBackend>,
) {
    debug!(topic, payload, "Received MQTT command");

    if topic == format!("{prefix}/cmd/lock") {
        let locked = payload.eq_ignore_ascii_case("ON") || payload.eq_ignore_ascii_case("true");
        bridge.set_lock(locked).await;
    } else if topic == format!("{prefix}/cmd/quiet_hours") {
        if payload.eq_ignore_ascii_case("AUTO") {
            bridge.set_quiet_hours_override(None).await;
        } else {
            let forced =
                payload.eq_ignore_ascii_case("ON") || payload.eq_ignore_ascii_case("true");
            bridge.set_quiet_hours_override(Some(forced)).await;
        }
    } else if topic == format!("{prefix}/cmd/speaker") {
        let id = payload.trim().to_string();
        if !id.is_empty() {
            let bridge = bridge.clone();
            tokio::spawn(async move {
                if let Err(err) = bridge.switch_speaker(id, true).await {
                    warn!("MQTT speaker switch failed: {err}");
                }
            });
        }
    } else if topic == format!("{prefix}/cmd/action") {
        match payload.to_lowercase().as_str() {
            "connect" => bridge.manual_connect().await,
            "disconnect" => bridge.manual_disconnect().await,
            "chime" => {
                let bridge = bridge.clone();
                let audio = Arc::clone(audio);
                let cfg = config.clone();
                tokio::spawn(async move {
                    if let Ok(sink) = bridge.ensure_connected_sink().await {
                        let wav = generate_chime_wav(cfg.behavior.tts_wake_padding_ms);
                        let _ =
                            play_alert_audio(&cfg, &audio, &sink.name, AudioSource::Wav(wav), true)
                                .await;
                    }
                });
            }
            _ => warn!(payload, "Unknown MQTT action payload"),
        }
    }
}

async fn publish_state(client: &AsyncClient, prefix: &str, snap: &StatusSnapshot) {
    let payload = json!({
        "state": snap.state,
        "locked": if snap.locked { "ON" } else { "OFF" },
        "quiet_hours": if snap.quiet_hours_active { "ON" } else { "OFF" },
        "effective_max_volume": snap.effective_max_volume,
        "volume_percent": snap.volume_percent,
        "active_sources": if snap.active_sources.is_empty() {
            "none".to_string()
        } else {
            snap.active_sources.join(", ")
        },
        "codec": snap.active_codec.clone().unwrap_or_else(|| "none".to_string()),
        "rssi": snap.device.rssi,
        "track": snap.last_track.as_ref().map(|t| {
            let parts: Vec<&str> = [t.artist.as_deref(), t.title.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            if parts.is_empty() { "unknown".to_string() } else { parts.join(" - ") }
        }).unwrap_or_else(|| "none".to_string()),
    });

    if let Ok(text) = serde_json::to_string(&payload) {
        let state_topic = format!("{prefix}/state");
        if let Err(err) = client
            .publish(&state_topic, QoS::AtLeastOnce, true, text)
            .await
        {
            debug!("Failed to publish MQTT state: {err}");
        }
    }
}

async fn publish_discovery(client: &AsyncClient, config: &Config) {
    let disc = &config.mqtt.discovery_prefix;
    let prefix = &config.mqtt.topic_prefix;
    let dev_id = format!(
        "bt_audio_bridge_{}",
        config.mac_underscored_or_default().to_lowercase()
    );
    let state_topic = format!("{prefix}/state");
    let avail_topic = format!("{prefix}/availability");

    let device = json!({
        "identifiers": [dev_id],
        "name": config.mqtt.device_name,
        "manufacturer": "bt-audio-bridge",
        "model": format!(
            "Bluetooth Bridge ({})",
            config.bluetooth.device_mac.as_deref().unwrap_or("unconfigured")
        ),
        "sw_version": env!("CARGO_PKG_VERSION"),
    });

    let entities: Vec<(String, serde_json::Value)> = vec![
        (
            format!("{disc}/sensor/{dev_id}/state/config"),
            json!({
                "name": "Status",
                "unique_id": format!("{dev_id}_state"),
                "state_topic": state_topic,
                "availability_topic": avail_topic,
                "value_template": "{{ value_json.state }}",
                "icon": "mdi:bluetooth-audio",
                "device": device,
            }),
        ),
        (
            format!("{disc}/sensor/{dev_id}/sources/config"),
            json!({
                "name": "Active Sources",
                "unique_id": format!("{dev_id}_sources"),
                "state_topic": state_topic,
                "availability_topic": avail_topic,
                "value_template": "{{ value_json.active_sources }}",
                "icon": "mdi:cast-audio",
                "device": device,
            }),
        ),
        (
            format!("{disc}/sensor/{dev_id}/codec/config"),
            json!({
                "name": "Bluetooth Codec",
                "unique_id": format!("{dev_id}_codec"),
                "state_topic": state_topic,
                "availability_topic": avail_topic,
                "value_template": "{{ value_json.codec }}",
                "icon": "mdi:waveform",
                "device": device,
            }),
        ),
        (
            format!("{disc}/sensor/{dev_id}/rssi/config"),
            json!({
                "name": "Signal Strength",
                "unique_id": format!("{dev_id}_rssi"),
                "state_topic": state_topic,
                "availability_topic": avail_topic,
                "value_template": "{{ value_json.rssi }}",
                "unit_of_measurement": "dBm",
                "device_class": "signal_strength",
                "device": device,
            }),
        ),
        (
            format!("{disc}/switch/{dev_id}/tv_lock/config"),
            json!({
                "name": "TV Priority Lock",
                "unique_id": format!("{dev_id}_tv_lock"),
                "state_topic": state_topic,
                "command_topic": format!("{prefix}/cmd/lock"),
                "availability_topic": avail_topic,
                "value_template": "{{ value_json.locked }}",
                "payload_on": "ON",
                "payload_off": "OFF",
                "icon": "mdi:television-classic",
                "device": device,
            }),
        ),
        (
            format!("{disc}/switch/{dev_id}/quiet_hours/config"),
            json!({
                "name": "Quiet Hours Night Mode",
                "unique_id": format!("{dev_id}_quiet_hours"),
                "state_topic": state_topic,
                "command_topic": format!("{prefix}/cmd/quiet_hours"),
                "availability_topic": avail_topic,
                "value_template": "{{ value_json.quiet_hours }}",
                "payload_on": "ON",
                "payload_off": "OFF",
                "icon": "mdi:weather-night",
                "device": device,
            }),
        ),
        (
            format!("{disc}/button/{dev_id}/connect/config"),
            json!({
                "name": "Connect Soundbar",
                "unique_id": format!("{dev_id}_connect"),
                "command_topic": format!("{prefix}/cmd/action"),
                "payload_press": "connect",
                "availability_topic": avail_topic,
                "icon": "mdi:bluetooth-connect",
                "device": device,
            }),
        ),
        (
            format!("{disc}/button/{dev_id}/disconnect/config"),
            json!({
                "name": "Disconnect Soundbar",
                "unique_id": format!("{dev_id}_disconnect"),
                "command_topic": format!("{prefix}/cmd/action"),
                "payload_press": "disconnect",
                "availability_topic": avail_topic,
                "icon": "mdi:bluetooth-off",
                "device": device,
            }),
        ),
        (
            format!("{disc}/button/{dev_id}/chime/config"),
            json!({
                "name": "Play Test Chime",
                "unique_id": format!("{dev_id}_chime"),
                "command_topic": format!("{prefix}/cmd/action"),
                "payload_press": "chime",
                "availability_topic": avail_topic,
                "icon": "mdi:bell-ring",
                "device": device,
            }),
        ),
    ];

    for (topic, body) in entities {
        if let Ok(json_str) = serde_json::to_string(&body) {
            if let Err(err) = client
                .publish(&topic, QoS::AtLeastOnce, true, json_str)
                .await
            {
                warn!(topic, "Failed to publish HA discovery config: {err}");
            }
        }
    }
}
