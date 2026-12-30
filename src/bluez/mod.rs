pub mod avrcp;
pub mod dbus;

use async_trait::async_trait;
use serde::Serialize;
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum BluezError {
    #[error("D-Bus error: {0}")]
    Dbus(String),
    #[error("connect timed out after {0}s")]
    Timeout(u64),
    #[error("device not found at path {0}")]
    DeviceNotFound(String),
    #[error("invalid MAC address: {0}")]
    InvalidMac(String),
    #[error("no Bluetooth speaker selected yet (configure via Web-UI Scan & Select)")]
    NotConfigured,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DeviceInfo {
    pub name: Option<String>,
    pub mac: String,
    pub connected: bool,
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredDevice {
    pub mac: String,
    pub name: Option<String>,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub rssi: Option<i16>,
}

/// Event emitted when BlueZ reports a connection or AVRCP hardware volume change on the target device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluezConnectionEvent {
    Connected,
    Disconnected,
    /// Speaker reported a new AVRCP Absolute Volume (0..=100%).
    HardwareVolumeChanged(u8),
}

/// Converts a BlueZ AVRCP `MediaTransport1.Volume` value (`0..=127`) to a percentage (`0..=100`).
pub fn avrcp_to_percent(raw: u16) -> u8 {
    let clamped = raw.min(127) as f32;
    ((clamped / 127.0) * 100.0).round().clamp(0.0, 100.0) as u8
}

/// Converts a percentage (`0..=100`) to a BlueZ AVRCP `MediaTransport1.Volume` value (`0..=127`).
pub fn percent_to_avrcp(percent: u8) -> u16 {
    let clamped = percent.min(100) as f32;
    ((clamped / 100.0) * 127.0).round().clamp(0.0, 127.0) as u16
}

#[async_trait]
pub trait BluezController: Send + Sync {
    async fn connect(&self) -> Result<(), BluezError>;
    async fn disconnect(&self) -> Result<(), BluezError>;
    async fn is_connected(&self) -> Result<bool, BluezError>;
    async fn device_info(&self) -> Result<DeviceInfo, BluezError>;
    /// Starts watching BlueZ `PropertiesChanged` signals and forwards connection & volume changes.
    async fn start_event_watcher(
        &self,
        tx: mpsc::Sender<BluezConnectionEvent>,
    ) -> Result<(), BluezError>;

    /// Reads the speaker's current AVRCP hardware volume (`0..=100%`) via `org.bluez.MediaTransport1`,
    /// returning `Ok(None)` if the speaker or transport does not expose AVRCP Absolute Volume.
    async fn get_avrcp_volume(&self) -> Result<Option<u8>, BluezError> {
        Ok(None)
    }

    /// Sets the speaker's AVRCP hardware volume (`0..=100%`) via `org.bluez.MediaTransport1`.
    /// Returns `Ok(true)` if applied in hardware, or `Ok(false)` if unsupported (caller should fall back to software/sink volume).
    async fn set_avrcp_volume(&self, _percent: u8) -> Result<bool, BluezError> {
        Ok(false)
    }

    /// Sends a tiny, imperceptible AVRCP `MediaTransport1.Volume` nudge (`±1/127` for 150ms, then restored)
    /// when `behavior.keepalive_interval_secs > 0`.
    async fn send_avrcp_keepalive(&self) -> Result<bool, BluezError> {
        Ok(false)
    }

    /// Updates the AVRCP `PlaybackStatus` (`"Playing"` / `"Stopped"`) reported to the connected
    /// Bluetooth speaker via BlueZ `org.bluez.Media1.RegisterPlayer` (`org.mpris.MediaPlayer2.Player`).
    /// Reporting `"Playing"` during active audio prevents EU-ErP soundbars from triggering their
    /// 15-minute idle auto-disconnect timer while music is streaming.
    async fn set_avrcp_playback_status(&self, _playing: bool) -> Result<(), BluezError> {
        Ok(())
    }

    /// Enables or disables Bluetooth discovery on the configured adapter.
    async fn set_discovery(&self, enabled: bool) -> Result<(), BluezError>;
    /// Lists all Bluetooth devices currently known to BlueZ on the configured adapter.
    async fn list_devices(&self) -> Result<Vec<DiscoveredDevice>, BluezError>;
    /// Pairs and trusts a device by MAC address (used by the Web-UI pairing wizard).
    async fn pair_and_trust(&self, mac: &str) -> Result<(), BluezError>;
    /// Power-cycles the local Bluetooth adapter (`Powered=false -> true`) for watchdog recovery.
    async fn reset_adapter(&self) -> Result<(), BluezError>;
    /// Updates the target speaker MAC address at runtime (used by Web-UI Scan & Select).
    async fn set_target_mac(&self, mac: &str) -> Result<(), BluezError>;
    /// Returns the currently configured target speaker MAC, if any.
    #[allow(dead_code)]
    async fn target_mac(&self) -> Option<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_avrcp_volume_both_ways() {
        assert_eq!(avrcp_to_percent(0), 0);
        assert_eq!(avrcp_to_percent(64), 50);
        assert_eq!(avrcp_to_percent(127), 100);
        assert_eq!(avrcp_to_percent(200), 100);

        assert_eq!(percent_to_avrcp(0), 0);
        assert_eq!(percent_to_avrcp(50), 64);
        assert_eq!(percent_to_avrcp(100), 127);
        assert_eq!(percent_to_avrcp(120), 127);
    }
}
