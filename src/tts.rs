use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use thiserror::Error;
use tracing::info;

use crate::config::TtsConfig;

#[derive(Debug, Error)]
pub enum TtsError {
    #[error("TTS is not enabled in configuration ([tts] enabled = true)")]
    Disabled,
    #[error("TTS text must not be empty")]
    EmptyText,
    #[error("HTTP request to TTS server failed: {0}")]
    Http(String),
    #[error("unsupported TTS provider '{0}' (supported: piper, openai)")]
    UnsupportedProvider(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct TtsResult {
    pub bytes: Vec<u8>,
    pub is_wav: bool,
}

/// Synthesizes speech audio from text using either a local Piper HTTP server
/// (`provider = "piper"`) or an OpenAI-compatible `/v1/audio/speech` endpoint
/// (`provider = "openai"`).
pub async fn synthesize_speech(
    cfg: &TtsConfig,
    text: &str,
    voice_override: Option<&str>,
) -> Result<TtsResult, TtsError> {
    if !cfg.enabled {
        return Err(TtsError::Disabled);
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(TtsError::EmptyText);
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| TtsError::Http(e.to_string()))?;

    let voice = voice_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(cfg.voice.as_deref());

    match cfg.provider.to_lowercase().as_str() {
        "piper" => {
            info!(url = %cfg.endpoint, chars = trimmed.len(), "Synthesizing speech via Piper HTTP");
            let mut body = json!({ "text": trimmed });
            if let Some(v) = voice {
                body["voice"] = json!(v);
            }
            let resp = client
                .post(&cfg.endpoint)
                .json(&body)
                .send()
                .await
                .map_err(|e| TtsError::Http(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(TtsError::Http(format!(
                    "Piper server returned HTTP {}",
                    resp.status()
                )));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| TtsError::Http(e.to_string()))?
                .to_vec();
            Ok(TtsResult {
                bytes,
                is_wav: false, // Run through ffmpeg to apply tts_wake_padding_ms cleanly
            })
        }
        "openai" => {
            info!(url = %cfg.endpoint, chars = trimmed.len(), "Synthesizing speech via OpenAI-compatible TTS");
            let mut req = client.post(&cfg.endpoint).json(&json!({
                "model": cfg.model.as_deref().unwrap_or("tts-1"),
                "voice": voice.unwrap_or("alloy"),
                "input": trimmed,
                "response_format": "wav",
            }));
            if let Some(key) = &cfg.api_key {
                if !key.is_empty() {
                    req = req.bearer_auth(key);
                }
            }
            let resp = req
                .send()
                .await
                .map_err(|e| TtsError::Http(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(TtsError::Http(format!(
                    "TTS endpoint returned HTTP {}",
                    resp.status()
                )));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| TtsError::Http(e.to_string()))?
                .to_vec();
            Ok(TtsResult {
                bytes,
                is_wav: false,
            })
        }
        other => Err(TtsError::UnsupportedProvider(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_when_disabled() {
        let cfg = TtsConfig::default();
        let err = synthesize_speech(&cfg, "Hello", None).await.unwrap_err();
        assert!(matches!(err, TtsError::Disabled));
    }

    #[tokio::test]
    async fn rejects_empty_text() {
        let mut cfg = TtsConfig::default();
        cfg.enabled = true;
        let err = synthesize_speech(&cfg, "   ", None).await.unwrap_err();
        assert!(matches!(err, TtsError::EmptyText));
    }
}
