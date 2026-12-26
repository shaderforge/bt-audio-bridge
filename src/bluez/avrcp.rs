use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use zbus::MatchRule;
use zbus::MessageStream;
use zbus::Connection;

use crate::config::AvrcpConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvrcpAction {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
}

impl AvrcpAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            AvrcpAction::Play => "play",
            AvrcpAction::Pause => "pause",
            AvrcpAction::Stop => "stop",
            AvrcpAction::Next => "next",
            AvrcpAction::Previous => "previous",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AvrcpEvent {
    pub action: AvrcpAction,
    pub source_path: String,
    pub timestamp: DateTime<Utc>,
}

/// Spawns a D-Bus listener watching BlueZ `org.bluez.MediaPlayer1` status changes
/// (triggered by AVRCP remote-control keys on supported soundbars) and forwards them
/// to the broadcast channel (consumed by MQTT) and an optional HTTP webhook.
pub fn spawn_avrcp_watcher(
    config: AvrcpConfig,
    tx: broadcast::Sender<AvrcpEvent>,
) {
    if !config.enabled {
        info!("AVRCP remote media-key forwarding disabled in config");
        return;
    }

    tokio::spawn(async move {
        let conn = match Connection::system().await {
            Ok(c) => c,
            Err(err) => {
                warn!("AVRCP watcher could not connect to system D-Bus: {err}");
                return;
            }
        };

        let rule = match MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.bluez")
            .and_then(|b| b.interface("org.freedesktop.DBus.Properties"))
            .and_then(|b| b.member("PropertiesChanged"))
            .map(|b| b.build())
        {
            Ok(r) => r,
            Err(err) => {
                warn!("AVRCP watcher failed to build D-Bus match rule: {err}");
                return;
            }
        };

        let mut stream = match MessageStream::for_match_rule(rule, &conn, Some(32)).await {
            Ok(s) => s,
            Err(err) => {
                warn!("AVRCP watcher failed to subscribe to BlueZ signals: {err}");
                return;
            }
        };

        info!("Started BlueZ AVRCP media-key watcher");

        while let Some(msg) = stream.next().await {
            let Ok(msg) = msg else { continue };
            let path = msg
                .header()
                .path()
                .map(|p| p.to_string())
                .unwrap_or_default();

            let Ok((iface, changed, _invalidated)): Result<
                (
                    String,
                    std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
                    Vec<String>,
                ),
                _,
            > = msg.body().deserialize()
            else {
                continue;
            };

            if iface != "org.bluez.MediaPlayer1" {
                continue;
            }

            if let Some(status_val) = changed.get("Status") {
                if let Ok(status_str) = String::try_from(status_val.clone()) {
                    if let Some(action) = parse_avrcp_status(&status_str) {
                        let ev = AvrcpEvent {
                            action,
                            source_path: path.clone(),
                            timestamp: Utc::now(),
                        };
                        info!(action = action.as_str(), path = %path, "AVRCP remote media event detected");
                        let _ = tx.send(ev.clone());
                        if let Some(url) = &config.webhook_url {
                            let url = url.clone();
                            let token = config.bearer_token.clone();
                            tokio::spawn(async move {
                                forward_avrcp_webhook(&url, token.as_deref(), &ev).await;
                            });
                        }
                    }
                }
            }
        }
    });
}

pub fn parse_avrcp_status(status: &str) -> Option<AvrcpAction> {
    match status.to_lowercase().as_str() {
        "playing" => Some(AvrcpAction::Play),
        "paused" => Some(AvrcpAction::Pause),
        "stopped" => Some(AvrcpAction::Stop),
        "forward-seek" => Some(AvrcpAction::Next),
        "reverse-seek" => Some(AvrcpAction::Previous),
        _ => None,
    }
}

async fn forward_avrcp_webhook(url: &str, token: Option<&str>, ev: &AvrcpEvent) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return;
    };

    let mut req = client.post(url).json(&json!({
        "event": "avrcp",
        "action": ev.action.as_str(),
        "source_path": ev.source_path,
        "timestamp": ev.timestamp,
    }));
    if let Some(tok) = token {
        if !tok.is_empty() {
            req = req.bearer_auth(tok);
        }
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            debug!(url, action = ev.action.as_str(), "Forwarded AVRCP webhook");
        }
        Ok(resp) => {
            warn!(url, status = %resp.status(), "AVRCP webhook returned non-success status");
        }
        Err(err) => {
            warn!(url, "AVRCP webhook request failed: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_avrcp_status_strings() {
        assert_eq!(parse_avrcp_status("playing"), Some(AvrcpAction::Play));
        assert_eq!(parse_avrcp_status("paused"), Some(AvrcpAction::Pause));
        assert_eq!(parse_avrcp_status("stopped"), Some(AvrcpAction::Stop));
        assert_eq!(parse_avrcp_status("forward-seek"), Some(AvrcpAction::Next));
        assert_eq!(parse_avrcp_status("unknown"), None);
    }
}
