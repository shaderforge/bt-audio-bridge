use std::sync::Arc;

use tracing::{debug, warn};

use crate::audio::AudioBackend;

/// Source priority levels for multi-source arbitration.
/// Lower numeric rank = higher priority.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudioPriority {
    /// P0: Alerts, doorbells, Home Assistant TTS announcements.
    Alert = 0,
    /// P1: Interactive playback (Spotify Connect, AirPlay 2).
    Interactive = 1,
    /// P2: Background / multi-room playback (Snapcast, web radio).
    Background = 2,
}

#[allow(dead_code)]
pub fn classify_source(source: &str) -> AudioPriority {
    let lower = source.to_lowercase();
    if lower.contains("tts") || lower.contains("alert") || lower.contains("chime") {
        AudioPriority::Alert
    } else if lower.contains("librespot")
        || lower.contains("spotify")
        || lower.contains("shairport")
        || lower.contains("airplay")
    {
        AudioPriority::Interactive
    } else {
        AudioPriority::Background
    }
}

/// Captures original stream volumes before ducking so they can be cleanly restored.
pub struct DuckedStreams {
    saved: Vec<(String, u8)>,
}

impl DuckedStreams {
    /// Lowers all currently active non-alert streams to `duck_percent` and records their previous volumes.
    pub async fn duck(audio: &Arc<dyn AudioBackend>, duck_percent: u8) -> Self {
        let mut saved = Vec::new();

        match audio.list_active_streams().await {
            Ok(streams) => {
                for stream in streams {
                    if stream.corked || stream.app_name.eq_ignore_ascii_case("bt-audio-bridge-alert")
                    {
                        continue;
                    }
                    let original = stream.volume_percent.unwrap_or(100);
                    if original > duck_percent {
                        debug!(
                            stream_id = %stream.id,
                            app = %stream.app_name,
                            from = original,
                            to = duck_percent,
                            "Ducking active audio stream"
                        );
                        if let Err(err) = audio.set_stream_volume(&stream.id, duck_percent).await {
                            warn!(stream_id = %stream.id, "Failed to duck stream: {err}");
                        } else {
                            saved.push((stream.id, original));
                        }
                    }
                }
            }
            Err(err) => {
                warn!("Could not list active streams for ducking: {err}");
            }
        }

        Self { saved }
    }

    /// Restores all previously ducked streams back to their saved volume levels.
    pub async fn restore(self, audio: &Arc<dyn AudioBackend>) {
        for (stream_id, original_vol) in self.saved {
            debug!(stream_id = %stream_id, to = original_vol, "Restoring ducked stream volume");
            if let Err(err) = audio.set_stream_volume(&stream_id, original_vol).await {
                warn!(stream_id = %stream_id, "Failed to restore stream volume: {err}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_priorities_correctly() {
        assert_eq!(classify_source("tts"), AudioPriority::Alert);
        assert_eq!(classify_source("librespot"), AudioPriority::Interactive);
        assert_eq!(classify_source("shairport-sync"), AudioPriority::Interactive);
        assert_eq!(classify_source("snapclient"), AudioPriority::Background);
        assert!(AudioPriority::Alert < AudioPriority::Interactive);
        assert!(AudioPriority::Interactive < AudioPriority::Background);
    }
}
