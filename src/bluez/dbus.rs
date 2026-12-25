use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use tokio::sync::{mpsc, RwLock};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zbus::fdo::ObjectManagerProxy;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};
use zbus::Connection;

use super::{BluezConnectionEvent, BluezController, BluezError, DeviceInfo, DiscoveredDevice};
use crate::config::{bluez_device_path_for, is_valid_mac, Config};

const AGENT_PATH: &str = "/org/btbridge/agent";

/// Headless BlueZ Agent1 supporting both SSP "Just Works" and Legacy PIN ("0000") pairing
/// (required by many soundbars such as Teufel CINEBAR models).
struct PairingAgent;

#[zbus::interface(name = "org.bluez.Agent1")]
impl PairingAgent {
    fn release(&self) {
        debug!("BlueZ pairing agent released");
    }

    fn request_pin_code(&self, device: OwnedObjectPath) -> zbus::fdo::Result<String> {
        info!(device = %device, "BlueZ agent providing legacy PIN 0000");
        Ok("0000".to_string())
    }

    fn display_pin_code(&self, device: OwnedObjectPath, pincode: &str) {
        info!(device = %device, pincode, "BlueZ agent display PIN");
    }

    fn request_passkey(&self, device: OwnedObjectPath) -> zbus::fdo::Result<u32> {
        info!(device = %device, "BlueZ agent providing passkey 0");
        Ok(0)
    }

    fn display_passkey(&self, device: OwnedObjectPath, passkey: u32, _entered: u16) {
        info!(device = %device, passkey, "BlueZ agent display passkey");
    }

    fn request_confirmation(&self, device: OwnedObjectPath, passkey: u32) -> zbus::fdo::Result<()> {
        info!(device = %device, passkey, "BlueZ agent auto-confirming pairing");
        Ok(())
    }

    fn request_authorization(&self, device: OwnedObjectPath) -> zbus::fdo::Result<()> {
        info!(device = %device, "BlueZ agent auto-authorizing device");
        Ok(())
    }

    fn authorize_service(&self, device: OwnedObjectPath, uuid: &str) -> zbus::fdo::Result<()> {
        info!(device = %device, uuid, "BlueZ agent auto-authorizing service");
        Ok(())
    }

    fn cancel(&self) {
        debug!("BlueZ pairing agent cancelled");
    }
}

#[zbus::proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait AgentManager1 {
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn request_default_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

#[zbus::proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait Device1 {
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    fn pair(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn connected(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn paired(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn trusted(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn set_trusted(&self, value: bool) -> zbus::Result<()>;

    #[zbus(property)]
    fn name(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn rssi(&self) -> zbus::Result<i16>;
}

#[zbus::proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter1 {
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn discovering(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn set_powered(&self, value: bool) -> zbus::Result<()>;
}

struct TargetDevice {
    mac: String,
    path: OwnedObjectPath,
}

pub struct DbusBluezController {
    conn: Connection,
    adapter_name: String,
    adapter_path: OwnedObjectPath,
    target: RwLock<Option<TargetDevice>>,
    watcher_tx: RwLock<Option<mpsc::Sender<BluezConnectionEvent>>>,
    watcher_task: RwLock<Option<JoinHandle<()>>>,
    connect_timeout: Duration,
}

impl DbusBluezController {
    pub async fn new(config: &Config) -> Result<Self, BluezError> {
        let conn = Connection::system()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        // Register headless NoInputNoOutput pairing agent so Pair() works for SSP and LegacyPIN speakers
        if let Err(err) = register_pairing_agent(&conn).await {
            warn!("Could not register BlueZ pairing agent (pairing may require manual bluetoothctl): {err}");
        }

        let raw_adapter = config.bluez_adapter_path();
        let adapter_path = OwnedObjectPath::try_from(raw_adapter.clone())
            .map_err(|_| BluezError::DeviceNotFound(raw_adapter))?;

        let initial_target = if let Some(mac) = &config.bluetooth.device_mac {
            let raw_path = bluez_device_path_for(&config.bluetooth.adapter, mac);
            let path = OwnedObjectPath::try_from(raw_path.clone())
                .map_err(|_| BluezError::DeviceNotFound(raw_path))?;
            Some(TargetDevice {
                mac: mac.to_uppercase(),
                path,
            })
        } else {
            None
        };

        Ok(Self {
            conn,
            adapter_name: config.bluetooth.adapter.clone(),
            adapter_path,
            target: RwLock::new(initial_target),
            watcher_tx: RwLock::new(None),
            watcher_task: RwLock::new(None),
            connect_timeout: Duration::from_secs(config.bluetooth.connect_timeout_secs),
        })
    }

    async fn current_target_path(&self) -> Result<(String, OwnedObjectPath), BluezError> {
        let guard = self.target.read().await;
        match guard.as_ref() {
            Some(t) => Ok((t.mac.clone(), t.path.clone())),
            None => Err(BluezError::NotConfigured),
        }
    }

    async fn device_proxy_for<'a>(
        &self,
        path: &'a OwnedObjectPath,
    ) -> Result<Device1Proxy<'a>, BluezError> {
        Device1Proxy::builder(&self.conn)
            .path(path.as_ref())
            .map_err(|e| BluezError::Dbus(e.to_string()))?
            .build()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))
    }

    async fn adapter_proxy(&self) -> Result<Adapter1Proxy<'_>, BluezError> {
        Adapter1Proxy::builder(&self.conn)
            .path(self.adapter_path.as_ref())
            .map_err(|e| BluezError::Dbus(e.to_string()))?
            .build()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))
    }

    async fn restart_watcher_if_ready(&self) {
        let tx = self.watcher_tx.read().await.clone();
        let target_path = self.target.read().await.as_ref().map(|t| t.path.clone());

        let mut task_guard = self.watcher_task.write().await;
        if let Some(old) = task_guard.take() {
            old.abort();
        }

        let (Some(tx), Some(path)) = (tx, target_path) else {
            return;
        };

        let conn = self.conn.clone();
        let handle = tokio::spawn(async move {
            let proxy = match Device1Proxy::builder(&conn).path(path.clone()) {
                Ok(builder) => match builder.build().await {
                    Ok(p) => p,
                    Err(err) => {
                        warn!(path = %path, "Failed to build BlueZ watcher proxy: {err}");
                        return;
                    }
                },
                Err(err) => {
                    warn!(path = %path, "Invalid BlueZ device path for watcher: {err}");
                    return;
                }
            };

            info!(path = %path, "Subscribed to BlueZ Connected property changes");
            let mut stream = proxy.receive_connected_changed().await;
            while let Some(change) = stream.next().await {
                match change.get().await {
                    Ok(true) => {
                        let _ = tx.send(BluezConnectionEvent::Connected).await;
                    }
                    Ok(false) => {
                        let _ = tx.send(BluezConnectionEvent::Disconnected).await;
                    }
                    Err(err) => {
                        warn!("Failed to read Connected property change: {err}");
                    }
                }
            }
            warn!("BlueZ PropertiesChanged stream ended");
        });

        *task_guard = Some(handle);
    }
}

#[async_trait]
impl BluezController for DbusBluezController {
    async fn connect(&self) -> Result<(), BluezError> {
        let (_mac, path) = self.current_target_path().await?;
        let proxy = self.device_proxy_for(&path).await?;
        if proxy.connected().await.unwrap_or(false) {
            debug!(path = %path, "BlueZ device already connected");
            return Ok(());
        }

        info!(path = %path, "Calling BlueZ Device1.Connect()");
        let timeout_secs = self.connect_timeout.as_secs();
        tokio::time::timeout(self.connect_timeout, proxy.connect())
            .await
            .map_err(|_| BluezError::Timeout(timeout_secs))?
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        Ok(())
    }

    async fn disconnect(&self) -> Result<(), BluezError> {
        let (_mac, path) = match self.current_target_path().await {
            Ok(v) => v,
            Err(BluezError::NotConfigured) => return Ok(()),
            Err(e) => return Err(e),
        };
        let proxy = self.device_proxy_for(&path).await?;
        if !proxy.connected().await.unwrap_or(false) {
            debug!(path = %path, "BlueZ device already disconnected");
            return Ok(());
        }

        info!(path = %path, "Calling BlueZ Device1.Disconnect()");
        proxy
            .disconnect()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        Ok(())
    }

    async fn is_connected(&self) -> Result<bool, BluezError> {
        let (_mac, path) = match self.current_target_path().await {
            Ok(v) => v,
            Err(BluezError::NotConfigured) => return Ok(false),
            Err(e) => return Err(e),
        };
        let proxy = self.device_proxy_for(&path).await?;
        proxy
            .connected()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))
    }

    async fn device_info(&self) -> Result<DeviceInfo, BluezError> {
        let (mac, path) = match self.current_target_path().await {
            Ok(v) => v,
            Err(BluezError::NotConfigured) => {
                return Ok(DeviceInfo {
                    name: None,
                    mac: String::new(),
                    connected: false,
                    rssi: None,
                });
            }
            Err(e) => return Err(e),
        };
        let proxy = self.device_proxy_for(&path).await?;
        let connected = proxy.connected().await.unwrap_or(false);
        let name = proxy.name().await.ok();
        let rssi = proxy.rssi().await.ok();

        Ok(DeviceInfo {
            name,
            mac,
            connected,
            rssi,
        })
    }

    async fn start_event_watcher(
        &self,
        tx: mpsc::Sender<BluezConnectionEvent>,
    ) -> Result<(), BluezError> {
        *self.watcher_tx.write().await = Some(tx);
        self.restart_watcher_if_ready().await;
        Ok(())
    }

    async fn set_discovery(&self, enabled: bool) -> Result<(), BluezError> {
        let adapter = self.adapter_proxy().await?;
        let currently_discovering = adapter.discovering().await.unwrap_or(false);

        if enabled && !currently_discovering {
            info!(adapter = %self.adapter_name, "Starting Bluetooth discovery");
            adapter
                .start_discovery()
                .await
                .map_err(|e| BluezError::Dbus(e.to_string()))?;
        } else if !enabled && currently_discovering {
            info!(adapter = %self.adapter_name, "Stopping Bluetooth discovery");
            adapter
                .stop_discovery()
                .await
                .map_err(|e| BluezError::Dbus(e.to_string()))?;
        }
        Ok(())
    }

    async fn list_devices(&self) -> Result<Vec<DiscoveredDevice>, BluezError> {
        let om = ObjectManagerProxy::builder(&self.conn)
            .destination("org.bluez")
            .map_err(|e| BluezError::Dbus(e.to_string()))?
            .path("/")
            .map_err(|e| BluezError::Dbus(e.to_string()))?
            .build()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        let objects = om
            .get_managed_objects()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        let adapter_prefix = format!("{}/", self.adapter_path.as_str());
        let mut devices = Vec::new();

        for (path, interfaces) in objects {
            if !path.as_str().starts_with(&adapter_prefix) {
                continue;
            }
            let Some((_, props)) = interfaces
                .iter()
                .find(|(iface, _)| iface.as_str() == "org.bluez.Device1")
            else {
                continue;
            };

            let mac = props
                .get("Address")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            if mac.is_empty() {
                continue;
            }

            let name = props
                .get("Alias")
                .or_else(|| props.get("Name"))
                .and_then(|v| String::try_from(v.clone()).ok());
            let paired = props
                .get("Paired")
                .and_then(|v| bool::try_from(v.clone()).ok())
                .unwrap_or(false);
            let trusted = props
                .get("Trusted")
                .and_then(|v| bool::try_from(v.clone()).ok())
                .unwrap_or(false);
            let connected = props
                .get("Connected")
                .and_then(|v| bool::try_from(v.clone()).ok())
                .unwrap_or(false);
            let rssi = props
                .get("RSSI")
                .and_then(|v| i16::try_from(v.clone()).ok());

            devices.push(DiscoveredDevice {
                mac,
                name,
                paired,
                trusted,
                connected,
                rssi,
            });
        }

        devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.paired.cmp(&a.paired))
                .then_with(|| b.rssi.cmp(&a.rssi))
        });

        Ok(devices)
    }

    async fn pair_and_trust(&self, mac: &str) -> Result<(), BluezError> {
        if !is_valid_mac(mac) {
            return Err(BluezError::InvalidMac(mac.to_string()));
        }
        let raw_path = bluez_device_path_for(&self.adapter_name, mac);
        let path = OwnedObjectPath::try_from(raw_path.clone())
            .map_err(|_| BluezError::DeviceNotFound(raw_path))?;

        let proxy = self.device_proxy_for(&path).await?;
        if !proxy.paired().await.unwrap_or(false) {
            info!(mac, "Pairing Bluetooth device via BlueZ");
            tokio::time::timeout(Duration::from_secs(30), proxy.pair())
                .await
                .map_err(|_| BluezError::Timeout(30))?
                .map_err(|e| BluezError::Dbus(e.to_string()))?;

            if !proxy.paired().await.unwrap_or(false) {
                return Err(BluezError::Dbus(
                    "BlueZ Pair() returned without bonding (device still Paired=false)".to_string(),
                ));
            }
        }
        if !proxy.trusted().await.unwrap_or(false) {
            info!(mac, "Marking Bluetooth device as trusted");
            proxy
                .set_trusted(true)
                .await
                .map_err(|e| BluezError::Dbus(e.to_string()))?;
        }
        Ok(())
    }

    async fn reset_adapter(&self) -> Result<(), BluezError> {
        let adapter = self.adapter_proxy().await?;
        warn!(adapter = %self.adapter_name, "Power-cycling Bluetooth adapter via D-Bus");
        adapter
            .set_powered(false)
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        adapter
            .set_powered(true)
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        info!(adapter = %self.adapter_name, "Bluetooth adapter power-cycle completed");
        Ok(())
    }

    async fn set_target_mac(&self, mac: &str) -> Result<(), BluezError> {
        if !is_valid_mac(mac) {
            return Err(BluezError::InvalidMac(mac.to_string()));
        }
        let upper = mac.to_uppercase();
        let raw_path = bluez_device_path_for(&self.adapter_name, &upper);
        let path = OwnedObjectPath::try_from(raw_path.clone())
            .map_err(|_| BluezError::DeviceNotFound(raw_path))?;

        info!(mac = %upper, path = %path, "Updated active target Bluetooth device");
        *self.target.write().await = Some(TargetDevice { mac: upper, path });
        self.restart_watcher_if_ready().await;
        Ok(())
    }

    async fn target_mac(&self) -> Option<String> {
        self.target.read().await.as_ref().map(|t| t.mac.clone())
    }
}

async fn register_pairing_agent(conn: &Connection) -> Result<(), BluezError> {
    let agent_path = ObjectPath::try_from(AGENT_PATH)
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    conn.object_server()
        .at(agent_path.clone(), PairingAgent)
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    let mgr = AgentManager1Proxy::new(conn)
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    mgr.register_agent(&agent_path, "NoInputNoOutput")
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    mgr.request_default_agent(&agent_path)
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    info!(path = AGENT_PATH, "Registered headless BlueZ NoInputNoOutput pairing agent");
    Ok(())
}
