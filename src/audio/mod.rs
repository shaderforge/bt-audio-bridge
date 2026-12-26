pub mod monitor;
pub mod player;
pub mod pulse;

use async_trait::async_trait;
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio command failed: {0}")]
    CommandFailed(String),
    #[error("timed out waiting for Bluetooth audio sink after {0}s")]
    SinkTimeout(u64),
    #[error("playback failed: {0}")]
    PlaybackFailed(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct SinkInfo {
    pub name: String,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamInfo {
    pub id: String,
    pub app_name: String,
    pub corked: bool,
    pub volume_percent: Option<u8>,
}

#[async_trait]
pub trait AudioBackend: Send + Sync {
    /// Waits until the Bluetooth audio sink for the configured MAC appears in PipeWire/PulseAudio.
    async fn wait_for_sink(&self) -> Result<SinkInfo, AudioError>;
    /// Ensures the Bluetooth card is using an A2DP sink profile rather than HSP/HFP.
    async fn enforce_a2dp_profile(&self) -> Result<(), AudioError>;
    /// Sets the given sink as the default audio output.
    async fn set_default_sink(&self, sink_name: &str) -> Result<(), AudioError>;
    /// Sets the sink volume in percent (0..=100).
    async fn set_sink_volume(&self, sink_name: &str, percent: u8) -> Result<(), AudioError>;
    /// Moves all currently active playback streams (sink-inputs) to the given sink.
    async fn move_all_streams_to_sink(&self, sink_name: &str) -> Result<usize, AudioError>;
    /// Lists all current playback streams (`pactl list sink-inputs`).
    async fn list_active_streams(&self) -> Result<Vec<StreamInfo>, AudioError>;
    /// Sets the volume of a specific playback stream (used for audio ducking).
    async fn set_stream_volume(&self, stream_id: &str, percent: u8) -> Result<(), AudioError>;
    /// Checks whether the given sink name currently exists in PipeWire/PulseAudio.
    async fn sink_exists(&self, sink_name: &str) -> Result<bool, AudioError>;
    /// Returns the active Bluetooth A2DP codec/profile label for the configured card (e.g. "AAC", "SBC-XQ", "aptX HD").
    async fn get_active_codec(&self) -> Result<Option<String>, AudioError>;
    /// Lists all currently available audio sink names in PipeWire/PulseAudio.
    async fn list_sinks(&self) -> Result<Vec<String>, AudioError>;
    /// Updates the target Bluetooth MAC at runtime when selected via Web-UI.
    async fn set_target_mac(&self, mac: &str);
}
