use std::time::Duration;

use serde_json::json;
use tracing::{debug, warn};

use crate::config::MusicAssistantConfig;

/// Pushes the speaker's real hardware volume (`0..=100%`) to a linked Music Assistant player
/// (`players/cmd/volume_set`), which in turn syncs the Spotify Connect app's volume slider
/// when Music Assistant's Spotify Connect plugin is set to `volume_mode = "sync_spotify"`.
pub fn spawn_push_volume(cfg: &MusicAssistantConfig, percent: u8) {
    if !cfg.enabled || cfg.url.trim().is_empty() || cfg.player_id.trim().is_empty() {
        return;
    }

    let endpoint = format!("{}/api", cfg.url.trim_end_matches('/'));
    let player_id = cfg.player_id.clone();
    let token = cfg.token.clone();
    let volume_level = percent.min(100);

    tokio::spawn(async move {
        if let Err(err) = push_volume(&endpoint, token.as_deref(), &player_id, volume_level).await {
            warn!(
                player_id = %player_id,
                volume_level,
                "Failed to sync volume to Music Assistant: {err}"
            );
        }
    });
}

/// Pauses the linked Music Assistant player (`players/cmd/pause`) when the Bluetooth speaker
/// disconnects on its own (e.g., automatic switch to TV/HDMI-ARC or remote power-off) so
/// Spotify Connect doesn't keep streaming silently into an unattached sink.
pub fn spawn_pause_player(cfg: &MusicAssistantConfig) {
    if !cfg.enabled || cfg.url.trim().is_empty() || cfg.player_id.trim().is_empty() {
        return;
    }

    let endpoint = format!("{}/api", cfg.url.trim_end_matches('/'));
    let player_id = cfg.player_id.clone();
    let token = cfg.token.clone();

    tokio::spawn(async move {
        if let Err(err) = send_command(
            &endpoint,
            token.as_deref(),
            &build_pause_command_payload(&player_id),
        )
        .await
        {
            warn!(
                player_id = %player_id,
                "Failed to pause Music Assistant player after speaker disconnect: {err}"
            );
        } else {
            debug!(
                player_id = %player_id,
                "Paused Music Assistant player after speaker disconnect"
            );
        }
    });
}

async fn push_volume(
    endpoint: &str,
    token: Option<&str>,
    player_id: &str,
    volume_level: u8,
) -> Result<(), String> {
    let payload = build_volume_command_payload(player_id, volume_level);
    send_command(endpoint, token, &payload).await?;
    debug!(
        player_id,
        volume_level,
        "Synced speaker hardware volume to Music Assistant"
    );
    Ok(())
}

async fn send_command(
    endpoint: &str,
    token: Option<&str>,
    payload: &serde_json::Value,
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| format!("http client error: {e}"))?;

    let mut req = client.post(endpoint).json(payload);
    if let Some(tok) = token {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            req = req.bearer_auth(trimmed);
        }
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("request to {endpoint} failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {body}"));
    }

    let body = resp.text().await.unwrap_or_default();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
        if let Some(code) = v.get("error_code").and_then(|c| c.as_i64()) {
            let details = v
                .get("details")
                .and_then(|d| d.as_str())
                .unwrap_or("unknown error");
            return Err(format!("MA API error {code}: {details}"));
        }
    }

    Ok(())
}

pub fn build_volume_command_payload(player_id: &str, volume_level: u8) -> serde_json::Value {
    json!({
        "command": "players/cmd/volume_set",
        "args": {
            "player_id": player_id,
            "volume_level": volume_level.min(100),
        }
    })
}

pub fn build_pause_command_payload(player_id: &str) -> serde_json::Value {
    json!({
        "command": "players/cmd/pause",
        "args": {
            "player_id": player_id,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_ma_volume_command() {
        let payload = build_volume_command_payload("pl1b07c6e65d49", 42);
        assert_eq!(payload["command"], "players/cmd/volume_set");
        assert_eq!(payload["args"]["player_id"], "pl1b07c6e65d49");
        assert_eq!(payload["args"]["volume_level"], 42);
    }

    #[test]
    fn clamps_volume_above_100() {
        let payload = build_volume_command_payload("player1", 150);
        assert_eq!(payload["args"]["volume_level"], 100);
    }

    #[test]
    fn builds_valid_ma_pause_command() {
        let payload = build_pause_command_payload("player1");
        assert_eq!(payload["command"], "players/cmd/pause");
        assert_eq!(payload["args"]["player_id"], "player1");
    }
}
