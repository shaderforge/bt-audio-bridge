use std::time::Duration;

use tracing::{info, warn};

use crate::config::WakeWebhookConfig;

/// Triggers an optional pre-connect webhook (e.g. Home Assistant IR blaster or smart plug)
/// for soundbars that enter deep standby with Bluetooth disabled.
pub async fn trigger_wake_webhook(cfg: &WakeWebhookConfig) {
    info!(url = %cfg.url, "Triggering deep-standby wake webhook");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build();

    let client = match client {
        Ok(c) => c,
        Err(err) => {
            warn!("Failed to create HTTP client for wake webhook: {err}");
            return;
        }
    };

    let mut req = client.post(&cfg.url);
    if let Some(token) = &cfg.bearer_token {
        if !token.is_empty() {
            req = req.bearer_auth(token);
        }
    }

    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            info!(status = %resp.status(), delay_ms = cfg.delay_after_ms, "Wake webhook succeeded");
            if cfg.delay_after_ms > 0 {
                tokio::time::sleep(Duration::from_millis(cfg.delay_after_ms)).await;
            }
        }
        Ok(resp) => {
            warn!(status = %resp.status(), "Wake webhook returned non-success status (continuing with BlueZ connect)");
        }
        Err(err) => {
            warn!("Wake webhook request failed (continuing with BlueZ connect): {err}");
        }
    }
}
