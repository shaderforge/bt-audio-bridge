use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use tokio::sync::{mpsc, RwLock};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zbus::fdo::ObjectManagerProxy;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream};

use super::{
    avrcp_to_percent, percent_to_avrcp, BluezConnectionEvent, BluezController, BluezError,
    DeviceInfo, DiscoveredDevice,
};
use crate::config::{bluez_device_path_for, is_valid_mac, Config};

const AGENT_PATH: &str = "/org/btbridge/agent";
const PLAYER_PATH: &str = "/org/btbridge/player";
/// Standard Bluetooth A2DP Audio Sink UUID (connecting only this profile avoids
/// `a2dp-source` / `avctp` profile collisions on soundbars like Teufel CINEBAR).
const A2DP_SINK_UUID: &str = "0000110b-0000-1000-8000-00805f9b34fb";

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
    fn connect_profile(&self, uuid: &str) -> zbus::Result<()>;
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

#[zbus::proxy(interface = "org.bluez.MediaTransport1", default_service = "org.bluez")]
trait MediaTransport1 {
    #[zbus(property)]
    fn volume(&self) -> zbus::Result<u16>;

    #[zbus(property)]
    fn set_volume(&self, value: u16) -> zbus::Result<()>;
}

#[zbus::proxy(interface = "org.bluez.Media1", default_service = "org.bluez")]
trait Media1 {
    fn register_player(
        &self,
        player: &ObjectPath<'_>,
        properties: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<()>;
}

/// Virtual MPRIS2 player registered with BlueZ `org.bluez.Media1.RegisterPlayer`.
///
/// BlueZ reads `PlaybackStatus` from this object to answer AVRCP
/// `RegisterNotification(EVENT_PLAYBACK_STATUS_CHANGED)` queries from Bluetooth
/// soundbars. Without a registered player, BlueZ always reports `PlayStatus: STOPPED`,
/// which causes EU-ErP soundbars (e.g. Teufel CINEBAR) to drop the Bluetooth link
/// after exactly 15 minutes even while A2DP audio is actively streaming.
struct MprisPlayer {
    playback_status: String,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl MprisPlayer {
    fn play(&self) {
        debug!("BlueZ AVRCP Play passthrough received");
    }

    fn pause(&self) {
        debug!("BlueZ AVRCP Pause passthrough received");
    }

    fn play_pause(&self) {
        debug!("BlueZ AVRCP PlayPause passthrough received");
    }

    fn stop(&self) {
        debug!("BlueZ AVRCP Stop passthrough received");
    }

    fn next(&self) {
        debug!("BlueZ AVRCP Next passthrough received");
    }

    fn previous(&self) {
        debug!("BlueZ AVRCP Previous passthrough received");
    }

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        &self.playback_status
    }

    #[zbus(property)]
    fn loop_status(&self) -> &str {
        "None"
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut map = HashMap::new();
        if let Ok(val) = OwnedValue::try_from(Value::from("BT Audio Bridge")) {
            map.insert("xesam:title".to_string(), val);
        }
        map
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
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

        // Register virtual MPRIS2 player with BlueZ Media1 so AVRCP reports PlayStatus=PLAYING
        // during active playback instead of always answering STOPPED.
        if let Err(err) = register_mpris_player(&conn, &adapter_path).await {
            warn!("Could not register BlueZ AVRCP MPRIS player (speakers may see PlayStatus=STOPPED): {err}");
        }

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
            let device_prefix = format!("{}/", path.as_str());
            let conn_for_vol = conn.clone();
            let tx_for_vol = tx.clone();

            // Sub-task: watch AVRCP MediaTransport1.Volume changes for this device
            let vol_task = tokio::spawn(async move {
                let rule = match MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .sender("org.bluez")
                    .and_then(|b| b.interface("org.freedesktop.DBus.Properties"))
                    .and_then(|b| b.member("PropertiesChanged"))
                    .map(|b| b.build())
                {
                    Ok(r) => r,
                    Err(err) => {
                        warn!("Failed to build MediaTransport1 match rule: {err}");
                        return;
                    }
                };

                let mut stream = match MessageStream::for_match_rule(rule, &conn_for_vol, Some(32)).await {
                    Ok(s) => s,
                    Err(err) => {
                        warn!("Failed to subscribe to MediaTransport1 volume signals: {err}");
                        return;
                    }
                };

                debug!(prefix = %device_prefix, "Subscribed to BlueZ MediaTransport1 AVRCP volume changes");
                while let Some(msg) = stream.next().await {
                    let Ok(msg) = msg else { continue };
                    let Some(msg_path) = msg.header().path().map(|p| p.to_string()) else {
                        continue;
                    };
                    if !msg_path.starts_with(&device_prefix) {
                        continue;
                    }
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
                    if iface != "org.bluez.MediaTransport1" {
                        continue;
                    }
                    if let Some(vol_val) = changed.get("Volume") {
                        if let Ok(raw_vol) = u16::try_from(vol_val.clone()) {
                            let pct = avrcp_to_percent(raw_vol);
                            debug!(raw_vol, pct, path = %msg_path, "BlueZ AVRCP hardware volume changed");
                            let _ = tx_for_vol
                                .send(BluezConnectionEvent::HardwareVolumeChanged(pct))
                                .await;
                        }
                    }
                }
            });

            let proxy = match Device1Proxy::builder(&conn).path(path.clone()) {
                Ok(builder) => match builder.build().await {
                    Ok(p) => p,
                    Err(err) => {
                        warn!(path = %path, "Failed to build BlueZ watcher proxy: {err}");
                        vol_task.abort();
                        return;
                    }
                },
                Err(err) => {
                    warn!(path = %path, "Invalid BlueZ device path for watcher: {err}");
                    vol_task.abort();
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
            vol_task.abort();
            warn!("BlueZ PropertiesChanged stream ended");
        });

        *task_guard = Some(handle);
    }

    async fn find_media_transport_path(
        &self,
        device_path: &str,
    ) -> Result<Option<(OwnedObjectPath, Option<u16>)>, BluezError> {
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

        let prefix = format!("{device_path}/");
        let mut fallback: Option<(OwnedObjectPath, Option<u16>)> = None;

        for (path, interfaces) in objects {
            if !path.as_str().starts_with(&prefix) {
                continue;
            }
            let Some((_, props)) = interfaces
                .iter()
                .find(|(iface, _)| iface.as_str() == "org.bluez.MediaTransport1")
            else {
                continue;
            };
            let state = props
                .get("State")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            let vol = props
                .get("Volume")
                .and_then(|v| u16::try_from(v.clone()).ok());
            if state == "active" && vol.is_some() {
                return Ok(Some((path, vol)));
            }
            if vol.is_some() && fallback.is_none() {
                fallback = Some((path, vol));
            }
        }
        Ok(fallback)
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

        info!(path = %path, uuid = A2DP_SINK_UUID, "Calling BlueZ Device1.ConnectProfile(A2DP_SINK)");
        let timeout_secs = self.connect_timeout.as_secs();
        match tokio::time::timeout(self.connect_timeout, proxy.connect_profile(A2DP_SINK_UUID))
            .await
            .map_err(|_| BluezError::Timeout(timeout_secs))?
        {
            Ok(()) => Ok(()),
            Err(err) => {
                debug!(
                    path = %path,
                    "ConnectProfile(A2DP_SINK) returned '{err}'; falling back to Device1.Connect()"
                );
                tokio::time::timeout(self.connect_timeout, proxy.connect())
                    .await
                    .map_err(|_| BluezError::Timeout(timeout_secs))?
                    .map_err(|e| BluezError::Dbus(e.to_string()))?;
                Ok(())
            }
        }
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

    async fn get_avrcp_volume(&self) -> Result<Option<u8>, BluezError> {
        let (_mac, path) = match self.current_target_path().await {
            Ok(v) => v,
            Err(BluezError::NotConfigured) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some((_transport_path, maybe_vol)) =
            self.find_media_transport_path(path.as_str()).await?
        else {
            return Ok(None);
        };
        Ok(maybe_vol.map(avrcp_to_percent))
    }

    async fn set_avrcp_volume(&self, percent: u8) -> Result<bool, BluezError> {
        let (_mac, path) = match self.current_target_path().await {
            Ok(v) => v,
            Err(BluezError::NotConfigured) => return Ok(false),
            Err(e) => return Err(e),
        };
        let Some((transport_path, _)) = self.find_media_transport_path(path.as_str()).await? else {
            return Ok(false);
        };
        let proxy = MediaTransport1Proxy::builder(&self.conn)
            .path(transport_path.as_ref())
            .map_err(|e| BluezError::Dbus(e.to_string()))?
            .build()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        let raw = percent_to_avrcp(percent);
        proxy
            .set_volume(raw)
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        debug!(percent, raw, path = %transport_path, "Updated BlueZ AVRCP hardware volume");
        Ok(true)
    }

    async fn send_avrcp_keepalive(&self) -> Result<bool, BluezError> {
        let (_mac, path) = match self.current_target_path().await {
            Ok(v) => v,
            Err(BluezError::NotConfigured) => return Ok(false),
            Err(e) => return Err(e),
        };
        let Some((transport_path, Some(cur_raw))) =
            self.find_media_transport_path(path.as_str()).await?
        else {
            return Ok(false);
        };
        let proxy = MediaTransport1Proxy::builder(&self.conn)
            .path(transport_path.as_ref())
            .map_err(|e| BluezError::Dbus(e.to_string()))?
            .build()
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        // BlueZ skips transmitting AVRCP SetAbsoluteVolume if new == old, so nudge by 1/127
        // (< 0.2 dB, imperceptible) for 150ms and immediately restore the exact original value.
        let nudged = if cur_raw < 127 {
            cur_raw + 1
        } else {
            cur_raw.saturating_sub(1)
        };
        proxy
            .set_volume(nudged)
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        proxy
            .set_volume(cur_raw)
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        debug!(cur_raw, path = %transport_path, "Sent AVRCP anti-standby keep-alive");
        Ok(true)
    }

    async fn set_avrcp_playback_status(&self, playing: bool) -> Result<(), BluezError> {
        let next_status = if playing { "Playing" } else { "Stopped" };
        let iface_ref = self
            .conn
            .object_server()
            .interface::<_, MprisPlayer>(PLAYER_PATH)
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;

        let mut player = iface_ref.get_mut().await;
        if player.playback_status == next_status {
            return Ok(());
        }
        player.playback_status = next_status.to_string();
        player
            .playback_status_changed(iface_ref.signal_emitter())
            .await
            .map_err(|e| BluezError::Dbus(e.to_string()))?;
        info!(status = next_status, "Updated BlueZ AVRCP PlaybackStatus");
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

async fn register_mpris_player(
    conn: &Connection,
    adapter_path: &OwnedObjectPath,
) -> Result<(), BluezError> {
    let player_path = ObjectPath::try_from(PLAYER_PATH)
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    conn.object_server()
        .at(
            player_path.clone(),
            MprisPlayer {
                playback_status: "Stopped".to_string(),
            },
        )
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    let media = Media1Proxy::builder(conn)
        .path(adapter_path.as_ref())
        .map_err(|e| BluezError::Dbus(e.to_string()))?
        .build()
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("PlaybackStatus", Value::from("Stopped"));
    props.insert("LoopStatus", Value::from("None"));
    props.insert("Shuffle", Value::from(false));
    props.insert("Position", Value::from(0i64));
    props.insert("CanPlay", Value::from(true));
    props.insert("CanPause", Value::from(true));
    props.insert("CanGoNext", Value::from(false));
    props.insert("CanGoPrevious", Value::from(false));
    props.insert("CanControl", Value::from(true));

    media
        .register_player(&player_path, props)
        .await
        .map_err(|e| BluezError::Dbus(e.to_string()))?;

    info!(
        path = PLAYER_PATH,
        adapter = %adapter_path,
        "Registered virtual MPRIS2 player with BlueZ Media1 for AVRCP PlaybackStatus"
    );
    Ok(())
}
