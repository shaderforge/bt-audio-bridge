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

/// Event emitted when BlueZ reports a connection state change on the target device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BluezConnectionEvent {
    Connected,
    Disconnected,
}

#[async_trait]
pub trait BluezController: Send + Sync {
    async fn connect(&self) -> Result<(), BluezError>;
    async fn disconnect(&self) -> Result<(), BluezError>;
    async fn is_connected(&self) -> Result<bool, BluezError>;
    async fn device_info(&self) -> Result<DeviceInfo, BluezError>;
    /// Starts watching BlueZ `PropertiesChanged` signals and forwards connection changes.
    async fn start_event_watcher(
        &self,
        tx: mpsc::Sender<BluezConnectionEvent>,
    ) -> Result<(), BluezError>;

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
