use std::path::{Path, PathBuf};

use chrono::NaiveTime;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{info, warn};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML config: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid configuration: {0}")]
    Validation(String),
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub bluetooth: BluetoothConfig,
    /// Optional multi-speaker profiles (can also be added/switched via Web-UI or API).
    #[serde(default)]
    pub speakers: Vec<SpeakerProfile>,
    #[serde(default)]
    pub behavior: BehaviorConfig,
    #[serde(default)]
    pub quiet_hours: QuietHoursConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub tts: TtsConfig,
    #[serde(default)]
    pub avrcp: AvrcpConfig,
    #[serde(default)]
    pub watchdog: WatchdogConfig,
    #[serde(default)]
    pub mqtt: MqttConfig,
    #[serde(default)]
    pub music_assistant: MusicAssistantConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SpeakerProfile {
    pub id: String,
    pub name: String,
    pub mac: String,
    #[serde(default)]
    pub wake_settle_ms: Option<u64>,
    #[serde(default)]
    pub default_volume_percent: Option<u8>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TtsConfig {
    #[serde(default)]
    pub enabled: bool,
    /// "piper" (local Piper HTTP server) or "openai" (OpenAI / Speaches / LocalAI `/v1/audio/speech`)
    #[serde(default = "default_tts_provider")]
    pub provider: String,
    #[serde(default = "default_tts_endpoint")]
    pub endpoint: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: default_tts_provider(),
            endpoint: default_tts_endpoint(),
            voice: None,
            model: None,
            api_key: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AvrcpConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional HTTP webhook URL invoked on AVRCP remote media-key presses (play/pause/next/previous).
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default)]
    pub bearer_token: Option<String>,
}

impl Default for AvrcpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            webhook_url: None,
            bearer_token: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_state_dir")]
    pub state_dir: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            state_dir: default_state_dir(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WakeWebhookConfig {
    pub url: String,
    #[serde(default)]
    pub bearer_token: Option<String>,
    #[serde(default = "default_wake_webhook_delay_ms")]
    pub delay_after_ms: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BluetoothConfig {
    #[serde(default = "default_adapter")]
    pub adapter: String,
    /// Optional on first launch — can be selected via Web-UI Bluetooth Scan & Select.
    #[serde(default)]
    pub device_mac: Option<String>,
    #[serde(default = "default_connect_timeout_secs")]
    pub connect_timeout_secs: u64,
    #[serde(default = "default_retry_backoffs_secs")]
    pub retry_backoffs_secs: Vec<u64>,
    #[serde(default = "default_wake_settle_ms")]
    pub wake_settle_ms: u64,
    #[serde(default)]
    pub wake_webhook: Option<WakeWebhookConfig>,
}

impl Default for BluetoothConfig {
    fn default() -> Self {
        Self {
            adapter: default_adapter(),
            device_mac: None,
            connect_timeout_secs: default_connect_timeout_secs(),
            retry_backoffs_secs: default_retry_backoffs_secs(),
            wake_settle_ms: default_wake_settle_ms(),
            wake_webhook: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BehaviorConfig {
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    #[serde(default = "default_true")]
    pub prewarm_on_session_connect: bool,
    #[serde(default = "default_true")]
    pub enforce_a2dp_profile: bool,
    pub default_volume_percent: Option<u8>,
    /// Global hardware volume ceiling (1..=100%). External clients like Spotify Connect / AirPlay
    /// still show a full 0..100% slider, which is scaled linearly into 0..=max_volume_percent.
    #[serde(default = "default_max_volume_percent")]
    pub max_volume_percent: u8,
    /// When true, reads & writes the speaker's real AVRCP hardware volume (`MediaTransport1.Volume`)
    /// directly via BlueZ D-Bus without overwriting it on connect, keeping PipeWire at 100% unity gain.
    #[serde(default = "default_true")]
    pub hardware_volume_sync: bool,
    /// Interval in seconds (0 = disabled) to send an imperceptible AVRCP keep-alive while audio
    /// is actively playing, preventing EU-ErP 15-minute auto-standby drops at low volume.
    #[serde(default = "default_keepalive_interval_secs")]
    pub keepalive_interval_secs: u64,
    /// When false (default), if the speaker itself disconnects Bluetooth during playback (e.g.
    /// automatic switch to TV/HDMI-ARC or remote power-off), the bridge respects the disconnect
    /// and pauses Music Assistant instead of hijacking the speaker back 2 seconds later.
    #[serde(default)]
    pub auto_reconnect_on_disconnect: bool,
    #[serde(default = "default_duck_volume_percent")]
    pub duck_volume_percent: u8,
    #[serde(default = "default_tts_wake_padding_ms")]
    pub tts_wake_padding_ms: u64,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            idle_timeout_secs: default_idle_timeout_secs(),
            prewarm_on_session_connect: true,
            enforce_a2dp_profile: true,
            default_volume_percent: None,
            max_volume_percent: default_max_volume_percent(),
            hardware_volume_sync: true,
            keepalive_interval_secs: default_keepalive_interval_secs(),
            auto_reconnect_on_disconnect: false,
            duck_volume_percent: default_duck_volume_percent(),
            tts_wake_padding_ms: default_tts_wake_padding_ms(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QuietHoursConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_quiet_start")]
    pub start: String,
    #[serde(default = "default_quiet_end")]
    pub end: String,
    #[serde(default = "default_quiet_max_vol")]
    pub max_volume_percent: u8,
    /// Optional PipeWire filter-chain sink name (e.g. "night_drc_sink") for Dynamic Range Compression during Quiet Hours.
    #[serde(default)]
    pub compressor_sink: Option<String>,
}

impl Default for QuietHoursConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            start: default_quiet_start(),
            end: default_quiet_end(),
            max_volume_percent: default_quiet_max_vol(),
            compressor_sink: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AudioConfig {
    #[serde(default = "default_sink_wait_timeout_secs")]
    pub sink_wait_timeout_secs: u64,
    #[serde(default = "default_sink_prefix")]
    pub sink_prefix: String,
    /// Optional wired / USB-DAC PipeWire sink name used as automatic or manual fallback
    /// when Bluetooth is unreachable (e.g. "alsa_output.usb-DAC.analog-stereo").
    #[serde(default)]
    pub fallback_sink: Option<String>,
    #[serde(default = "default_true")]
    pub stream_monitor_enabled: bool,
    #[serde(default = "default_stream_monitor_interval_ms")]
    pub stream_monitor_interval_ms: u64,
    #[serde(default = "default_watched_stream_clients")]
    pub watched_stream_clients: Vec<String>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sink_wait_timeout_secs: default_sink_wait_timeout_secs(),
            sink_prefix: default_sink_prefix(),
            fallback_sink: None,
            stream_monitor_enabled: true,
            stream_monitor_interval_ms: default_stream_monitor_interval_ms(),
            watched_stream_clients: default_watched_stream_clients(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WatchdogConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_watchdog_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_adapter_reset_after_failures")]
    pub adapter_reset_after_failures: usize,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: default_watchdog_interval_secs(),
            adapter_reset_after_failures: default_adapter_reset_after_failures(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MqttConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mqtt_host")]
    pub host: String,
    #[serde(default = "default_mqtt_port")]
    pub port: u16,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_mqtt_client_id")]
    pub client_id: String,
    #[serde(default = "default_mqtt_topic_prefix")]
    pub topic_prefix: String,
    #[serde(default = "default_mqtt_discovery_prefix")]
    pub discovery_prefix: String,
    #[serde(default = "default_mqtt_device_name")]
    pub device_name: String,
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: default_mqtt_host(),
            port: default_mqtt_port(),
            username: None,
            password: None,
            client_id: default_mqtt_client_id(),
            topic_prefix: default_mqtt_topic_prefix(),
            discovery_prefix: default_mqtt_discovery_prefix(),
            device_name: default_mqtt_device_name(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MusicAssistantConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_ma_url")]
    pub url: String,
    #[serde(default)]
    pub player_id: String,
    #[serde(default)]
    pub token: Option<String>,
}

impl Default for MusicAssistantConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: default_ma_url(),
            player_id: String::new(),
            token: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedDevice {
    device_mac: String,
}

/// Subset of configuration that can be edited live in the Web-UI and persisted to `settings.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeSettings {
    pub idle_timeout_secs: u64,
    pub wake_settle_ms: u64,
    pub prewarm_on_session_connect: bool,
    pub enforce_a2dp_profile: bool,
    pub default_volume_percent: Option<u8>,
    #[serde(default = "default_max_volume_percent")]
    pub max_volume_percent: u8,
    #[serde(default = "default_true")]
    pub hardware_volume_sync: bool,
    pub duck_volume_percent: u8,
    pub tts_wake_padding_ms: u64,
    #[serde(default)]
    pub fallback_sink: Option<String>,
    pub quiet_hours: QuietHoursConfig,
    #[serde(default)]
    pub music_assistant: MusicAssistantConfig,
}

impl RuntimeSettings {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(vol) = self.default_volume_percent {
            if vol > 100 {
                return Err(format!("default_volume_percent ({vol}) must be <= 100"));
            }
        }
        if self.max_volume_percent == 0 || self.max_volume_percent > 100 {
            return Err(format!(
                "max_volume_percent ({}) must be between 1 and 100",
                self.max_volume_percent
            ));
        }
        if self.duck_volume_percent > 100 {
            return Err(format!(
                "duck_volume_percent ({}) must be <= 100",
                self.duck_volume_percent
            ));
        }
        if self.quiet_hours.max_volume_percent > 100 {
            return Err(format!(
                "quiet_hours.max_volume_percent ({}) must be <= 100",
                self.quiet_hours.max_volume_percent
            ));
        }
        NaiveTime::parse_from_str(&self.quiet_hours.start, "%H:%M")
            .map_err(|_| format!("quiet_hours.start '{}' must be HH:MM", self.quiet_hours.start))?;
        NaiveTime::parse_from_str(&self.quiet_hours.end, "%H:%M")
            .map_err(|_| format!("quiet_hours.end '{}' must be HH:MM", self.quiet_hours.end))?;
        Ok(())
    }
}

fn default_bind() -> String {
    "0.0.0.0:8080".to_string()
}
fn default_state_dir() -> String {
    "/var/lib/bt-audio-bridge".to_string()
}
fn default_adapter() -> String {
    "hci0".to_string()
}
fn default_connect_timeout_secs() -> u64 {
    15
}
fn default_retry_backoffs_secs() -> Vec<u64> {
    vec![2, 5, 10]
}
fn default_wake_settle_ms() -> u64 {
    2500
}
fn default_wake_webhook_delay_ms() -> u64 {
    3000
}
fn default_idle_timeout_secs() -> u64 {
    10
}
fn default_keepalive_interval_secs() -> u64 {
    0
}
fn default_duck_volume_percent() -> u8 {
    20
}
fn default_tts_wake_padding_ms() -> u64 {
    700
}
fn default_quiet_start() -> String {
    "22:00".to_string()
}
fn default_quiet_end() -> String {
    "07:00".to_string()
}
fn default_quiet_max_vol() -> u8 {
    35
}
fn default_sink_wait_timeout_secs() -> u64 {
    10
}
fn default_sink_prefix() -> String {
    "bluez_output.".to_string()
}
fn default_stream_monitor_interval_ms() -> u64 {
    1000
}
fn default_watched_stream_clients() -> Vec<String> {
    vec![
        "librespot".to_string(),
        "shairport".to_string(),
        "snapclient".to_string(),
    ]
}
fn default_watchdog_interval_secs() -> u64 {
    30
}
fn default_adapter_reset_after_failures() -> usize {
    3
}
fn default_mqtt_host() -> String {
    "127.0.0.1".to_string()
}
fn default_mqtt_port() -> u16 {
    1883
}
fn default_mqtt_client_id() -> String {
    "bt-audio-bridge".to_string()
}
fn default_mqtt_topic_prefix() -> String {
    "bt_audio_bridge".to_string()
}
fn default_mqtt_discovery_prefix() -> String {
    "homeassistant".to_string()
}
fn default_mqtt_device_name() -> String {
    "Teufel Soundbar Bridge".to_string()
}
fn default_tts_provider() -> String {
    "piper".to_string()
}
fn default_tts_endpoint() -> String {
    "http://127.0.0.1:5000".to_string()
}
fn default_ma_url() -> String {
    "http://127.0.0.1:8095".to_string()
}
fn default_max_volume_percent() -> u8 {
    100
}
fn default_true() -> bool {
    true
}

impl Config {
    /// Loads config from `path` if it exists, otherwise falls back to defaults so the
    /// daemon can boot directly into Web-UI Scan & Select onboarding.
    pub fn load_or_default(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path_ref = path.as_ref();
        let mut cfg = if path_ref.exists() {
            let raw = std::fs::read_to_string(path_ref).map_err(|source| ConfigError::Read {
                path: path_ref.display().to_string(),
                source,
            })?;
            toml::from_str::<Config>(&raw)?
        } else {
            warn!(
                path = %path_ref.display(),
                "Config file not found; starting with defaults (configure speaker in Web-UI)"
            );
            Config::default()
        };

        // Treat empty/placeholder MAC as unconfigured
        if let Some(mac) = &cfg.bluetooth.device_mac {
            let trimmed = mac.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("AA:BB:CC:DD:EE:FF") {
                cfg.bluetooth.device_mac = None;
            }
        }

        // Load previously selected device MAC from state_dir if saved via Web-UI
        if let Some(saved_mac) = cfg.load_persisted_mac() {
            info!(mac = %saved_mac, "Loaded speaker MAC from persisted Web-UI selection");
            cfg.bluetooth.device_mac = Some(saved_mac);
        }

        // Load runtime settings overrides saved via Web-UI (settings.json)
        if let Some(saved_settings) = cfg.load_persisted_settings() {
            info!("Loaded runtime settings overrides from settings.json");
            cfg.apply_runtime_settings(&saved_settings);
        }

        // Load saved multi-speaker profiles (speakers.json) and merge with config.toml
        for sp in cfg.load_persisted_speakers() {
            if !cfg
                .speakers
                .iter()
                .any(|existing| existing.mac.eq_ignore_ascii_case(&sp.mac))
            {
                cfg.speakers.push(sp);
            }
        }

        // Ensure configured device_mac is represented in the speaker profile list
        if let Some(mac) = cfg.bluetooth.device_mac.clone() {
            if !cfg
                .speakers
                .iter()
                .any(|s| s.mac.eq_ignore_ascii_case(&mac))
            {
                cfg.speakers.push(SpeakerProfile {
                    id: slugify_speaker_id(&mac),
                    name: format!("Speaker ({mac})"),
                    mac: mac.to_uppercase(),
                    wake_settle_ms: None,
                    default_volume_percent: None,
                });
            }
        }

        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if let Some(mac) = &self.bluetooth.device_mac {
            if !is_valid_mac(mac) {
                return Err(ConfigError::Validation(format!(
                    "bluetooth.device_mac '{mac}' must be in format AA:BB:CC:DD:EE:FF"
                )));
            }
        }
        if let Some(vol) = self.behavior.default_volume_percent {
            if vol > 100 {
                return Err(ConfigError::Validation(format!(
                    "behavior.default_volume_percent ({vol}) must be <= 100"
                )));
            }
        }
        if self.behavior.max_volume_percent == 0 || self.behavior.max_volume_percent > 100 {
            return Err(ConfigError::Validation(format!(
                "behavior.max_volume_percent ({}) must be between 1 and 100",
                self.behavior.max_volume_percent
            )));
        }
        if self.behavior.duck_volume_percent > 100 {
            return Err(ConfigError::Validation(format!(
                "behavior.duck_volume_percent ({}) must be <= 100",
                self.behavior.duck_volume_percent
            )));
        }
        if self.quiet_hours.max_volume_percent > 100 {
            return Err(ConfigError::Validation(format!(
                "quiet_hours.max_volume_percent ({}) must be <= 100",
                self.quiet_hours.max_volume_percent
            )));
        }
        NaiveTime::parse_from_str(&self.quiet_hours.start, "%H:%M").map_err(|_| {
            ConfigError::Validation(format!(
                "quiet_hours.start '{}' must be HH:MM",
                self.quiet_hours.start
            ))
        })?;
        NaiveTime::parse_from_str(&self.quiet_hours.end, "%H:%M").map_err(|_| {
            ConfigError::Validation(format!(
                "quiet_hours.end '{}' must be HH:MM",
                self.quiet_hours.end
            ))
        })?;
        Ok(())
    }

    pub fn persisted_device_path(&self) -> PathBuf {
        Path::new(&self.server.state_dir).join("device.json")
    }

    pub fn persisted_settings_path(&self) -> PathBuf {
        Path::new(&self.server.state_dir).join("settings.json")
    }

    pub fn persisted_speakers_path(&self) -> PathBuf {
        Path::new(&self.server.state_dir).join("speakers.json")
    }

    pub fn load_persisted_speakers(&self) -> Vec<SpeakerProfile> {
        let Ok(raw) = std::fs::read_to_string(self.persisted_speakers_path()) else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<SpeakerProfile>>(&raw)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| is_valid_mac(&s.mac))
            .collect()
    }

    pub fn save_persisted_speakers(&self, speakers: &[SpeakerProfile]) -> Result<(), String> {
        let path = self.persisted_speakers_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create state dir {}: {e}", parent.display()))?;
        }
        let payload = serde_json::to_string_pretty(speakers).map_err(|e| e.to_string())?;
        std::fs::write(&path, payload)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn runtime_settings(&self) -> RuntimeSettings {
        RuntimeSettings {
            idle_timeout_secs: self.behavior.idle_timeout_secs,
            wake_settle_ms: self.bluetooth.wake_settle_ms,
            prewarm_on_session_connect: self.behavior.prewarm_on_session_connect,
            enforce_a2dp_profile: self.behavior.enforce_a2dp_profile,
            default_volume_percent: self.behavior.default_volume_percent,
            max_volume_percent: self.behavior.max_volume_percent,
            hardware_volume_sync: self.behavior.hardware_volume_sync,
            duck_volume_percent: self.behavior.duck_volume_percent,
            tts_wake_padding_ms: self.behavior.tts_wake_padding_ms,
            fallback_sink: self.audio.fallback_sink.clone(),
            quiet_hours: self.quiet_hours.clone(),
            music_assistant: self.music_assistant.clone(),
        }
    }

    pub fn apply_runtime_settings(&mut self, settings: &RuntimeSettings) {
        self.behavior.idle_timeout_secs = settings.idle_timeout_secs;
        self.bluetooth.wake_settle_ms = settings.wake_settle_ms;
        self.behavior.prewarm_on_session_connect = settings.prewarm_on_session_connect;
        self.behavior.enforce_a2dp_profile = settings.enforce_a2dp_profile;
        self.behavior.default_volume_percent = settings.default_volume_percent;
        self.behavior.max_volume_percent = settings.max_volume_percent.clamp(1, 100);
        self.behavior.hardware_volume_sync = settings.hardware_volume_sync;
        self.behavior.duck_volume_percent = settings.duck_volume_percent;
        self.behavior.tts_wake_padding_ms = settings.tts_wake_padding_ms;
        self.audio.fallback_sink = settings
            .fallback_sink
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.quiet_hours = settings.quiet_hours.clone();
        self.music_assistant = MusicAssistantConfig {
            enabled: settings.music_assistant.enabled,
            url: settings.music_assistant.url.trim().to_string(),
            player_id: settings.music_assistant.player_id.trim().to_string(),
            token: settings
                .music_assistant
                .token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        };
    }

    pub fn load_persisted_settings(&self) -> Option<RuntimeSettings> {
        let raw = std::fs::read_to_string(self.persisted_settings_path()).ok()?;
        let parsed: RuntimeSettings = serde_json::from_str(&raw).ok()?;
        parsed.validate().ok()?;
        Some(parsed)
    }

    pub fn save_persisted_settings(&self, settings: &RuntimeSettings) -> Result<(), String> {
        settings.validate()?;
        let path = self.persisted_settings_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create state dir {}: {e}", parent.display()))?;
        }
        let payload = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
        std::fs::write(&path, payload)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn load_persisted_mac(&self) -> Option<String> {
        let path = self.persisted_device_path();
        let raw = std::fs::read_to_string(&path).ok()?;
        let data: PersistedDevice = serde_json::from_str(&raw).ok()?;
        if is_valid_mac(&data.device_mac) {
            Some(data.device_mac.to_uppercase())
        } else {
            None
        }
    }

    pub fn save_persisted_mac(&self, mac: &str) -> Result<(), String> {
        if !is_valid_mac(mac) {
            return Err(format!("invalid MAC address '{mac}'"));
        }
        let path = self.persisted_device_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create state dir {}: {e}", parent.display()))?;
        }
        let payload = serde_json::to_string_pretty(&PersistedDevice {
            device_mac: mac.to_uppercase(),
        })
        .map_err(|e| e.to_string())?;
        std::fs::write(&path, payload)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn bluez_adapter_path(&self) -> String {
        format!("/org/bluez/{}", self.bluetooth.adapter)
    }

    pub fn mac_underscored_or_default(&self) -> String {
        self.bluetooth
            .device_mac
            .as_deref()
            .map(mac_to_underscored)
            .unwrap_or_else(|| "unconfigured".to_string())
    }
}

pub fn is_valid_mac(mac: &str) -> bool {
    let parts: Vec<&str> = mac.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

pub fn mac_to_underscored(mac: &str) -> String {
    mac.to_uppercase().replace(':', "_")
}

pub fn bluez_device_path_for(adapter: &str, mac: &str) -> String {
    format!("/org/bluez/{adapter}/dev_{}", mac_to_underscored(mac))
}

pub fn bluez_card_name_for(mac: &str) -> String {
    format!("bluez_card.{}", mac_to_underscored(mac))
}

pub fn slugify_speaker_id(name_or_mac: &str) -> String {
    let slug: String = name_or_mac
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let collapsed = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if collapsed.is_empty() {
        "speaker".to_string()
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_missing_device_mac_for_onboarding() {
        let raw = r#"
[bluetooth]
adapter = "hci0"
"#;
        let cfg: Config = toml::from_str(raw).expect("valid toml");
        cfg.validate().expect("valid unconfigured config");
        assert!(cfg.bluetooth.device_mac.is_none());
    }

    #[test]
    fn rejects_invalid_mac_when_provided() {
        let raw = r#"
[bluetooth]
device_mac = "not-a-mac"
"#;
        let cfg: Config = toml::from_str(raw).expect("valid toml");
        assert!(cfg.validate().is_err());
    }
}
