use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::state::{BridgeState, StatusSnapshot};

/// Lock-free runtime counters exported at `GET /metrics` in Prometheus text exposition format.
pub struct BridgeMetrics {
    started_at: Instant,
    connects_total: AtomicU64,
    connect_failures_total: AtomicU64,
    disconnects_total: AtomicU64,
    auto_reconnects_total: AtomicU64,
    fallback_activations_total: AtomicU64,
    alerts_played_total: AtomicU64,
}

impl BridgeMetrics {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            connects_total: AtomicU64::new(0),
            connect_failures_total: AtomicU64::new(0),
            disconnects_total: AtomicU64::new(0),
            auto_reconnects_total: AtomicU64::new(0),
            fallback_activations_total: AtomicU64::new(0),
            alerts_played_total: AtomicU64::new(0),
        }
    }

    pub fn inc_connect(&self) {
        self.connects_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_connect_failure(&self) {
        self.connect_failures_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_disconnect(&self) {
        self.disconnects_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_auto_reconnect(&self) {
        self.auto_reconnects_total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_fallback(&self) {
        self.fallback_activations_total
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_alert_played(&self) {
        self.alerts_played_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Renders Prometheus text exposition format (version 0.0.4).
    pub fn render_prometheus(&self, snap: &StatusSnapshot) -> String {
        let state_code = match snap.state {
            BridgeState::Unconfigured => 0,
            BridgeState::Disconnected => 1,
            BridgeState::Connecting => 2,
            BridgeState::Connected => 3,
            BridgeState::IdleWait => 4,
            BridgeState::ErrorBackoff => 5,
            BridgeState::Locked => 6,
        };
        let connected = if snap.device.connected { 1 } else { 0 };
        let locked = if snap.locked { 1 } else { 0 };
        let quiet = if snap.quiet_hours_active { 1 } else { 0 };
        let fallback = if snap.fallback_active { 1 } else { 0 };
        let uptime = self.started_at.elapsed().as_secs();

        let mut out = String::with_capacity(1400);
        out.push_str("# HELP bt_bridge_state Current state machine state (0=UNCONFIGURED,1=DISCONNECTED,2=CONNECTING,3=CONNECTED,4=IDLE_WAIT,5=ERROR_BACKOFF,6=LOCKED)\n");
        out.push_str("# TYPE bt_bridge_state gauge\n");
        out.push_str(&format!("bt_bridge_state {state_code}\n"));

        out.push_str("# HELP bt_bridge_connected Whether the Bluetooth speaker is connected (0/1)\n");
        out.push_str("# TYPE bt_bridge_connected gauge\n");
        out.push_str(&format!("bt_bridge_connected {connected}\n"));

        out.push_str("# HELP bt_bridge_locked Whether TV Priority / DND lock is active (0/1)\n");
        out.push_str("# TYPE bt_bridge_locked gauge\n");
        out.push_str(&format!("bt_bridge_locked {locked}\n"));

        out.push_str("# HELP bt_bridge_quiet_hours_active Whether Quiet Hours night mode is active (0/1)\n");
        out.push_str("# TYPE bt_bridge_quiet_hours_active gauge\n");
        out.push_str(&format!("bt_bridge_quiet_hours_active {quiet}\n"));

        out.push_str("# HELP bt_bridge_fallback_active Whether wired/USB-DAC fallback sink is active (0/1)\n");
        out.push_str("# TYPE bt_bridge_fallback_active gauge\n");
        out.push_str(&format!("bt_bridge_fallback_active {fallback}\n"));

        out.push_str("# HELP bt_bridge_active_sources Number of currently active audio sources\n");
        out.push_str("# TYPE bt_bridge_active_sources gauge\n");
        out.push_str(&format!(
            "bt_bridge_active_sources {}\n",
            snap.active_sources.len()
        ));

        if let Some(vol) = snap.volume_percent {
            out.push_str("# HELP bt_bridge_volume_percent Current digital output volume percentage\n");
            out.push_str("# TYPE bt_bridge_volume_percent gauge\n");
            out.push_str(&format!("bt_bridge_volume_percent {vol}\n"));
        }

        if let Some(rssi) = snap.device.rssi {
            out.push_str("# HELP bt_bridge_rssi_dbm Bluetooth signal strength in dBm\n");
            out.push_str("# TYPE bt_bridge_rssi_dbm gauge\n");
            out.push_str(&format!("bt_bridge_rssi_dbm {rssi}\n"));
        }

        out.push_str("# HELP bt_bridge_consecutive_failures Consecutive Bluetooth connect failures\n");
        out.push_str("# TYPE bt_bridge_consecutive_failures gauge\n");
        out.push_str(&format!(
            "bt_bridge_consecutive_failures {}\n",
            snap.consecutive_failures
        ));

        out.push_str("# HELP bt_bridge_connects_total Total successful Bluetooth connections\n");
        out.push_str("# TYPE bt_bridge_connects_total counter\n");
        out.push_str(&format!(
            "bt_bridge_connects_total {}\n",
            self.connects_total.load(Ordering::Relaxed)
        ));

        out.push_str("# HELP bt_bridge_connect_failures_total Total failed Bluetooth connection attempts\n");
        out.push_str("# TYPE bt_bridge_connect_failures_total counter\n");
        out.push_str(&format!(
            "bt_bridge_connect_failures_total {}\n",
            self.connect_failures_total.load(Ordering::Relaxed)
        ));

        out.push_str("# HELP bt_bridge_disconnects_total Total Bluetooth disconnections\n");
        out.push_str("# TYPE bt_bridge_disconnects_total counter\n");
        out.push_str(&format!(
            "bt_bridge_disconnects_total {}\n",
            self.disconnects_total.load(Ordering::Relaxed)
        ));

        out.push_str("# HELP bt_bridge_auto_reconnects_total Total automatic reconnects triggered after unexpected drops\n");
        out.push_str("# TYPE bt_bridge_auto_reconnects_total counter\n");
        out.push_str(&format!(
            "bt_bridge_auto_reconnects_total {}\n",
            self.auto_reconnects_total.load(Ordering::Relaxed)
        ));

        out.push_str("# HELP bt_bridge_fallback_activations_total Total wired/USB-DAC fallback activations\n");
        out.push_str("# TYPE bt_bridge_fallback_activations_total counter\n");
        out.push_str(&format!(
            "bt_bridge_fallback_activations_total {}\n",
            self.fallback_activations_total.load(Ordering::Relaxed)
        ));

        out.push_str("# HELP bt_bridge_alerts_played_total Total HTTP/TTS/Chime alerts played\n");
        out.push_str("# TYPE bt_bridge_alerts_played_total counter\n");
        out.push_str(&format!(
            "bt_bridge_alerts_played_total {}\n",
            self.alerts_played_total.load(Ordering::Relaxed)
        ));

        out.push_str("# HELP bt_bridge_uptime_seconds Process uptime in seconds\n");
        out.push_str("# TYPE bt_bridge_uptime_seconds gauge\n");
        out.push_str(&format!("bt_bridge_uptime_seconds {uptime}\n"));

        out
    }
}
