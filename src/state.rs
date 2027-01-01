use std::collections::HashSet;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant, Sleep};
use tracing::{debug, error, info, warn};

use crate::audio::{AudioBackend, SinkInfo};
use crate::bluez::{BluezConnectionEvent, BluezController, DeviceInfo};
use crate::config::{
    is_valid_mac, slugify_speaker_id, Config, RuntimeSettings, SpeakerProfile, WakeWebhookConfig,
};
use crate::metrics::BridgeMetrics;
use crate::quiet_hours;
use crate::wake::trigger_wake_webhook;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BridgeState {
    Unconfigured,
    Disconnected,
    Connecting,
    Connected,
    IdleWait,
    ErrorBackoff,
    Locked,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SourceEvent {
    pub source: String,
    pub event: String,
    #[serde(default)]
    pub track_id: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackMetadata {
    pub source: String,
    pub track_id: Option<String>,
    pub artist: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusSnapshot {
    pub state: BridgeState,
    pub locked: bool,
    pub fallback_active: bool,
    pub fallback_sink: Option<String>,
    pub quiet_hours_active: bool,
    pub quiet_hours_override: Option<bool>,
    pub night_compressor_active: bool,
    pub effective_max_volume: u8,
    pub audio_flowing: bool,
    pub tts_enabled: bool,
    pub speakers: Vec<SpeakerProfile>,
    pub active_speaker_id: Option<String>,
    pub active_sources: Vec<String>,
    pub active_sink: Option<SinkInfo>,
    pub active_codec: Option<String>,
    pub volume_percent: Option<u8>,
    pub device: DeviceInfo,
    pub last_track: Option<TrackMetadata>,
    pub last_error: Option<String>,
    pub retry_attempt: usize,
    pub consecutive_failures: usize,
    pub idle_remaining_secs: Option<u64>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug)]
enum BridgeCommand {
    SourceEvent(SourceEvent),
    BluezEvent(BluezConnectionEvent),
    ManualConnect,
    ManualDisconnect,
    SetLock(bool),
    SetFallback {
        enabled: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetQuietHoursOverride(Option<bool>),
    SelectDevice {
        mac: String,
        auto_connect: bool,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ListSpeakers(oneshot::Sender<Vec<SpeakerProfile>>),
    UpsertSpeaker {
        profile: SpeakerProfile,
        reply: oneshot::Sender<Result<Vec<SpeakerProfile>, String>>,
    },
    DeleteSpeaker {
        id: String,
        reply: oneshot::Sender<Result<Vec<SpeakerProfile>, String>>,
    },
    SwitchSpeaker {
        id: String,
        auto_connect: bool,
        reply: oneshot::Sender<Result<SpeakerProfile, String>>,
    },
    SetVolume {
        percent: u8,
        source: Option<String>,
        reply: oneshot::Sender<Result<u8, String>>,
    },
    EnsureConnectedSink {
        reply: oneshot::Sender<Result<SinkInfo, String>>,
    },
    ConnectAttemptFinished {
        attempt_id: u64,
        result: Result<(SinkInfo, Option<String>), String>,
    },
    GetStatus(oneshot::Sender<StatusSnapshot>),
    GetSettings(oneshot::Sender<RuntimeSettings>),
    UpdateSettings {
        settings: RuntimeSettings,
        reply: oneshot::Sender<Result<RuntimeSettings, String>>,
    },
}

#[derive(Clone)]
pub struct BridgeHandle {
    tx: mpsc::Sender<BridgeCommand>,
    status_tx: broadcast::Sender<StatusSnapshot>,
}

impl BridgeHandle {
    pub async fn send_event(&self, event: SourceEvent) {
        let _ = self.tx.send(BridgeCommand::SourceEvent(event)).await;
    }

    pub async fn notify_bluez_event(&self, event: BluezConnectionEvent) {
        let _ = self.tx.send(BridgeCommand::BluezEvent(event)).await;
    }

    pub async fn manual_connect(&self) {
        let _ = self.tx.send(BridgeCommand::ManualConnect).await;
    }

    pub async fn manual_disconnect(&self) {
        let _ = self.tx.send(BridgeCommand::ManualDisconnect).await;
    }

    pub async fn set_lock(&self, locked: bool) {
        let _ = self.tx.send(BridgeCommand::SetLock(locked)).await;
    }

    pub async fn set_fallback(&self, enabled: bool) -> Result<(), String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::SetFallback {
                enabled,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    pub async fn set_quiet_hours_override(&self, forced: Option<bool>) {
        let _ = self
            .tx
            .send(BridgeCommand::SetQuietHoursOverride(forced))
            .await;
    }

    /// Pairs, trusts, persists, and selects a Bluetooth speaker as the active target at runtime.
    pub async fn select_device(&self, mac: String, auto_connect: bool) -> Result<(), String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::SelectDevice {
                mac,
                auto_connect,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    pub async fn list_speakers(&self) -> Vec<SpeakerProfile> {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(BridgeCommand::ListSpeakers(tx)).await.is_err() {
            return vec![];
        }
        rx.await.unwrap_or_default()
    }

    pub async fn upsert_speaker(
        &self,
        profile: SpeakerProfile,
    ) -> Result<Vec<SpeakerProfile>, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::UpsertSpeaker {
                profile,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    pub async fn delete_speaker(&self, id: String) -> Result<Vec<SpeakerProfile>, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::DeleteSpeaker {
                id,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    pub async fn switch_speaker(
        &self,
        id: String,
        auto_connect: bool,
    ) -> Result<SpeakerProfile, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::SwitchSpeaker {
                id,
                auto_connect,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    /// Sets volume (clamped by Quiet Hours if active) and returns the applied percentage.
    #[allow(dead_code)]
    pub async fn set_volume(&self, percent: u8) -> Result<u8, String> {
        self.set_volume_from(percent, None).await
    }

    /// Sets volume with an optional origin tag (e.g. `"airplay"`) to prevent feedback echo loops.
    pub async fn set_volume_from(
        &self,
        percent: u8,
        source: Option<String>,
    ) -> Result<u8, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::SetVolume {
                percent: percent.min(100),
                source,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    /// Ensures the soundbar is connected and returns its active PipeWire/Pulse sink.
    pub async fn ensure_connected_sink(&self) -> Result<SinkInfo, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::EnsureConnectedSink { reply: reply_tx })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }

    pub async fn status(&self) -> Option<StatusSnapshot> {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(BridgeCommand::GetStatus(tx)).await.is_err() {
            return None;
        }
        rx.await.ok()
    }

    pub fn subscribe_status(&self) -> broadcast::Receiver<StatusSnapshot> {
        self.status_tx.subscribe()
    }

    pub async fn get_settings(&self) -> Option<RuntimeSettings> {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(BridgeCommand::GetSettings(tx)).await.is_err() {
            return None;
        }
        rx.await.ok()
    }

    pub async fn update_settings(&self, settings: RuntimeSettings) -> Result<RuntimeSettings, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(BridgeCommand::UpdateSettings {
                settings,
                reply: reply_tx,
            })
            .await
            .map_err(|_| "bridge actor unavailable".to_string())?;
        reply_rx
            .await
            .map_err(|_| "bridge actor dropped reply".to_string())?
    }
}

pub fn spawn_bridge_actor(
    config: Config,
    bluez: Arc<dyn BluezController>,
    audio: Arc<dyn AudioBackend>,
    metrics: Arc<BridgeMetrics>,
) -> BridgeHandle {
    let (tx, rx) = mpsc::channel(128);
    let (status_tx, _) = broadcast::channel(64);
    let handle = BridgeHandle {
        tx: tx.clone(),
        status_tx: status_tx.clone(),
    };

    let initial_vol = config.behavior.default_volume_percent;
    let initial_state = if config.bluetooth.device_mac.is_some() {
        BridgeState::Disconnected
    } else {
        BridgeState::Unconfigured
    };

    let actor = BridgeActor {
        config,
        bluez,
        audio,
        metrics,
        cmd_tx: tx,
        cmd_rx: rx,
        status_tx,
        state: initial_state,
        fallback_active: false,
        night_compressor_active: false,
        active_sources: HashSet::new(),
        active_sink: None,
        active_codec: None,
        volume_percent: initial_vol,
        quiet_hours_override: None,
        last_track: None,
        last_error: None,
        retry_attempt: 0,
        consecutive_failures: 0,
        attempt_seq: 0,
        connect_waiters: Vec::new(),
        idle_deadline: None,
        idle_target: None,
        backoff_deadline: None,
        keepalive_deadline: None,
        last_avrcp_write: None,
        last_ma_push: None,
        last_avrcp_playing: false,
        updated_at: Utc::now(),
    };

    tokio::spawn(actor.run());
    handle
}

struct BridgeActor {
    config: Config,
    bluez: Arc<dyn BluezController>,
    audio: Arc<dyn AudioBackend>,
    metrics: Arc<BridgeMetrics>,
    cmd_tx: mpsc::Sender<BridgeCommand>,
    cmd_rx: mpsc::Receiver<BridgeCommand>,
    status_tx: broadcast::Sender<StatusSnapshot>,

    state: BridgeState,
    fallback_active: bool,
    night_compressor_active: bool,
    active_sources: HashSet<String>,
    active_sink: Option<SinkInfo>,
    active_codec: Option<String>,
    volume_percent: Option<u8>,
    quiet_hours_override: Option<bool>,
    last_track: Option<TrackMetadata>,
    last_error: Option<String>,
    retry_attempt: usize,
    consecutive_failures: usize,
    attempt_seq: u64,
    connect_waiters: Vec<oneshot::Sender<Result<SinkInfo, String>>>,

    idle_deadline: Option<Pin<Box<Sleep>>>,
    idle_target: Option<Instant>,
    backoff_deadline: Option<Pin<Box<Sleep>>>,
    keepalive_deadline: Option<Pin<Box<Sleep>>>,
    last_avrcp_write: Option<(u8, Instant)>,
    last_ma_push: Option<(u8, Instant)>,
    last_avrcp_playing: bool,
    updated_at: DateTime<Utc>,
}

impl BridgeActor {
    async fn run(mut self) {
        if self.state == BridgeState::Unconfigured {
            info!("No Bluetooth speaker configured yet — open Web-UI to Scan & Select");
        } else {
            match self.bluez.is_connected().await {
                Ok(true) => {
                    info!("Target Bluetooth device is already connected on startup");
                    if let Ok(sink) = self.audio.wait_for_sink().await {
                        self.active_sink = Some(sink);
                    }
                    self.active_codec = self.audio.get_active_codec().await.ok().flatten();
                    self.sync_hardware_volume_from_speaker().await;
                    self.set_state(BridgeState::IdleWait);
                    self.start_idle_timer();
                    self.broadcast_status().await;
                }
                Ok(false) => {
                    debug!("Target Bluetooth device is disconnected on startup");
                }
                Err(err) => {
                    warn!("Could not query initial BlueZ connection state: {err}");
                }
            }
        }

        loop {
            tokio::select! {
                Some(cmd) = self.cmd_rx.recv() => {
                    self.handle_command(cmd).await;
                }
                () = async {
                    if let Some(sleep) = &mut self.idle_deadline {
                        sleep.as_mut().await;
                    }
                }, if self.idle_deadline.is_some() => {
                    self.idle_deadline = None;
                    self.idle_target = None;
                    self.handle_idle_timeout().await;
                }
                () = async {
                    if let Some(sleep) = &mut self.backoff_deadline {
                        sleep.as_mut().await;
                    }
                }, if self.backoff_deadline.is_some() => {
                    self.backoff_deadline = None;
                    self.handle_backoff_timeout().await;
                }
                () = async {
                    if let Some(sleep) = &mut self.keepalive_deadline {
                        sleep.as_mut().await;
                    }
                }, if self.keepalive_deadline.is_some() => {
                    self.keepalive_deadline = None;
                    self.handle_keepalive_tick().await;
                }
                else => break,
            }
        }

        info!("BridgeActor stopped");
    }

    fn set_state(&mut self, next: BridgeState) {
        if self.state != next {
            info!(from = ?self.state, to = ?next, "Bridge state transition");
            self.state = next;
            self.updated_at = Utc::now();
            if next == BridgeState::Connected {
                self.schedule_keepalive_timer();
            } else {
                self.keepalive_deadline = None;
            }
            self.sync_avrcp_playback_status();
        }
    }

    fn sync_avrcp_playback_status(&mut self) {
        let playing = !self.active_sources.is_empty()
            && matches!(self.state, BridgeState::Connecting | BridgeState::Connected)
            && !self.fallback_active;
        if playing == self.last_avrcp_playing {
            return;
        }
        self.last_avrcp_playing = playing;
        let bluez = Arc::clone(&self.bluez);
        tokio::spawn(async move {
            if let Err(err) = bluez.set_avrcp_playback_status(playing).await {
                debug!(playing, "Failed to update BlueZ AVRCP PlaybackStatus: {err}");
            }
        });
    }

    fn schedule_keepalive_timer(&mut self) {
        let secs = self.config.behavior.keepalive_interval_secs;
        if secs == 0 || !self.config.behavior.hardware_volume_sync || self.fallback_active {
            self.keepalive_deadline = None;
            return;
        }
        let target = Instant::now() + Duration::from_secs(secs);
        self.keepalive_deadline = Some(Box::pin(tokio::time::sleep_until(target)));
    }

    async fn handle_keepalive_tick(&mut self) {
        if self.state != BridgeState::Connected
            || self.active_sources.is_empty()
            || self.fallback_active
        {
            return;
        }
        if let Some(cur) = self.volume_percent {
            self.last_avrcp_write = Some((cur, Instant::now()));
        }
        let bluez = Arc::clone(&self.bluez);
        tokio::spawn(async move {
            match bluez.send_avrcp_keepalive().await {
                Ok(true) => info!("Sent AVRCP anti-standby keep-alive during active playback"),
                Ok(false) => debug!("AVRCP keep-alive skipped (no active MediaTransport1 volume)"),
                Err(err) => debug!("AVRCP keep-alive failed: {err}"),
            }
        });
        self.schedule_keepalive_timer();
    }

    async fn build_snapshot(&self) -> StatusSnapshot {
        let device = self
            .bluez
            .device_info()
            .await
            .unwrap_or_else(|_| DeviceInfo {
                name: None,
                mac: self
                    .config
                    .bluetooth
                    .device_mac
                    .clone()
                    .unwrap_or_default(),
                connected: matches!(self.state, BridgeState::Connected | BridgeState::IdleWait),
                rssi: None,
            });
        let idle_remaining_secs = self
            .idle_target
            .map(|t| t.saturating_duration_since(Instant::now()).as_secs());
        let mut active_sources: Vec<String> = self.active_sources.iter().cloned().collect();
        active_sources.sort();

        let qh_active =
            quiet_hours::is_quiet_hours_active(&self.config.quiet_hours, self.quiet_hours_override);
        let max_vol = self.effective_max_volume();
        let active_speaker_id = self.config.bluetooth.device_mac.as_deref().and_then(|mac| {
            self.config
                .speakers
                .iter()
                .find(|s| s.mac.eq_ignore_ascii_case(mac))
                .map(|s| s.id.clone())
        });
        let audio_flowing = !self.active_sources.is_empty()
            && (self.state == BridgeState::Connected || self.fallback_active);

        StatusSnapshot {
            state: self.state,
            locked: self.state == BridgeState::Locked,
            fallback_active: self.fallback_active,
            fallback_sink: self.config.audio.fallback_sink.clone(),
            quiet_hours_active: qh_active,
            quiet_hours_override: self.quiet_hours_override,
            night_compressor_active: self.night_compressor_active && qh_active,
            effective_max_volume: max_vol,
            audio_flowing,
            tts_enabled: self.config.tts.enabled,
            speakers: self.config.speakers.clone(),
            active_speaker_id,
            active_sources,
            active_sink: self.active_sink.clone(),
            active_codec: self.active_codec.clone(),
            volume_percent: self.volume_percent,
            device,
            last_track: self.last_track.clone(),
            last_error: self.last_error.clone(),
            retry_attempt: self.retry_attempt,
            consecutive_failures: self.consecutive_failures,
            idle_remaining_secs,
            updated_at: self.updated_at,
        }
    }

    async fn broadcast_status(&self) {
        if self.status_tx.receiver_count() > 0 {
            let snap = self.build_snapshot().await;
            let _ = self.status_tx.send(snap);
        }
    }

    fn notify_connect_waiters(&mut self, result: Result<SinkInfo, String>) {
        for waiter in self.connect_waiters.drain(..) {
            let _ = waiter.send(result.clone());
        }
    }

    fn start_idle_timer(&mut self) {
        let dur = Duration::from_secs(self.config.behavior.idle_timeout_secs);
        let target = Instant::now() + dur;
        self.idle_target = Some(target);
        self.idle_deadline = Some(Box::pin(tokio::time::sleep_until(target)));
        debug!(secs = self.config.behavior.idle_timeout_secs, "Started idle timer");
    }

    fn cancel_idle_timer(&mut self) {
        if self.idle_deadline.is_some() {
            debug!("Cancelled idle timer");
            self.idle_deadline = None;
            self.idle_target = None;
        }
    }

    fn cancel_backoff_timer(&mut self) {
        self.backoff_deadline = None;
    }

    async fn handle_command(&mut self, cmd: BridgeCommand) {
        match cmd {
            BridgeCommand::SourceEvent(ev) => {
                self.handle_source_event(ev).await;
                self.broadcast_status().await;
            }
            BridgeCommand::BluezEvent(ev) => {
                self.handle_bluez_event(ev).await;
                self.broadcast_status().await;
            }
            BridgeCommand::ManualConnect => {
                self.handle_manual_connect().await;
                self.broadcast_status().await;
            }
            BridgeCommand::ManualDisconnect => {
                self.handle_manual_disconnect().await;
                self.broadcast_status().await;
            }
            BridgeCommand::SetLock(locked) => {
                self.handle_set_lock(locked).await;
                self.broadcast_status().await;
            }
            BridgeCommand::SetFallback { enabled, reply } => {
                let res = self.handle_set_fallback(enabled).await;
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
            BridgeCommand::SetQuietHoursOverride(forced) => {
                info!(override_state = ?forced, "Updated Quiet Hours override");
                self.quiet_hours_override = forced;
                let qh_active = quiet_hours::is_quiet_hours_active(
                    &self.config.quiet_hours,
                    self.quiet_hours_override,
                );
                // Immediately clamp current volume if Quiet Hours is now active
                if let Some(current_vol) = self.volume_percent {
                    let clamped = current_vol.min(self.effective_max_volume());
                    if clamped != current_vol {
                        let _ = self.apply_volume(clamped, None).await;
                    }
                }
                // Route through optional PipeWire night-mode compressor sink when available
                self.apply_night_compressor_routing(qh_active).await;
                self.updated_at = Utc::now();
                self.broadcast_status().await;
            }
            BridgeCommand::SelectDevice {
                mac,
                auto_connect,
                reply,
            } => {
                let res = self.handle_select_device(mac, auto_connect).await;
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
            BridgeCommand::ListSpeakers(reply) => {
                let _ = reply.send(self.config.speakers.clone());
            }
            BridgeCommand::UpsertSpeaker { profile, reply } => {
                let res = self.handle_upsert_speaker(profile);
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
            BridgeCommand::DeleteSpeaker { id, reply } => {
                let res = self.handle_delete_speaker(&id);
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
            BridgeCommand::SwitchSpeaker {
                id,
                auto_connect,
                reply,
            } => {
                let res = self.handle_switch_speaker(&id, auto_connect).await;
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
            BridgeCommand::SetVolume {
                percent,
                source,
                reply,
            } => {
                // Echo suppression for AirPlay/Music Assistant must compare the raw 0..100% logical value
                if source.as_deref() == Some("airplay") {
                    if let Some((last_logical, ts)) = self.last_ma_push {
                        if ts.elapsed() < Duration::from_secs(3)
                            && last_logical.abs_diff(percent) <= 1
                        {
                            debug!(
                                percent,
                                last_logical,
                                "Ignoring AirPlay volume echo triggered by Music Assistant sync"
                            );
                            let _ = reply.send(Ok(self.volume_percent.unwrap_or(percent)));
                            return;
                        }
                    }
                }

                let target_hw = if source.as_deref() == Some("airplay") {
                    quiet_hours::scale_logical_to_hardware(
                        percent,
                        self.config.behavior.max_volume_percent,
                    )
                } else {
                    percent
                };
                let max_vol = self.effective_max_volume();
                let clamped = target_hw.min(max_vol);
                if clamped != percent {
                    debug!(
                        requested = percent,
                        scaled_hw = target_hw,
                        clamped,
                        max_vol,
                        source = ?source,
                        "Mapped/clamped volume to speaker hardware range"
                    );
                }
                let res = self.apply_volume(clamped, source.as_deref()).await;
                self.updated_at = Utc::now();
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
            BridgeCommand::EnsureConnectedSink { reply } => {
                self.handle_ensure_connected_sink(reply).await;
                self.broadcast_status().await;
            }
            BridgeCommand::ConnectAttemptFinished { attempt_id, result } => {
                self.handle_connect_finished(attempt_id, result).await;
                self.broadcast_status().await;
            }
            BridgeCommand::GetStatus(reply) => {
                let snapshot = self.build_snapshot().await;
                let _ = reply.send(snapshot);
            }
            BridgeCommand::GetSettings(reply) => {
                let _ = reply.send(self.config.runtime_settings());
            }
            BridgeCommand::UpdateSettings { settings, reply } => {
                let res = match settings.validate() {
                    Ok(()) => {
                        self.config.apply_runtime_settings(&settings);
                        if let Err(err) = self.config.save_persisted_settings(&settings) {
                            warn!("Could not persist settings.json (applied in memory): {err}");
                        }
                        info!(
                            idle_timeout_secs = settings.idle_timeout_secs,
                            wake_settle_ms = settings.wake_settle_ms,
                            max_volume_percent = settings.max_volume_percent,
                            quiet_enabled = settings.quiet_hours.enabled,
                            "Updated runtime settings via Web-UI"
                        );
                        if let Some(current_vol) = self.volume_percent {
                            let max_vol = self.effective_max_volume();
                            if current_vol > max_vol {
                                info!(
                                    current_vol,
                                    max_vol,
                                    "Clamping active speaker volume to new max_volume_percent limit"
                                );
                                let _ = self.apply_volume(max_vol, None).await;
                            } else {
                                // Rescale logical slider in Music Assistant / Spotify Connect
                                self.push_volume_to_ma(current_vol);
                            }
                        }
                        self.updated_at = Utc::now();
                        Ok(self.config.runtime_settings())
                    }
                    Err(err) => Err(err),
                };
                let _ = reply.send(res);
                self.broadcast_status().await;
            }
        }
    }

    async fn handle_select_device(&mut self, mac: String, auto_connect: bool) -> Result<(), String> {
        let upper = mac.trim().to_uppercase();
        info!(mac = %upper, "Selecting Bluetooth speaker via Scan & Select");

        // Disconnect any previous speaker cleanly
        if self.state != BridgeState::Unconfigured {
            let _ = self.bluez.disconnect().await;
        }
        self.cancel_idle_timer();
        self.cancel_backoff_timer();
        self.active_sink = None;
        self.active_codec = None;
        self.retry_attempt = 0;
        self.consecutive_failures = 0;

        // Pair & trust first, then stop discovery
        self.bluez
            .pair_and_trust(&upper)
            .await
            .map_err(|e| e.to_string())?;
        let _ = self.bluez.set_discovery(false).await;

        // Switch runtime target across BlueZ, Audio, and Config
        self.bluez
            .set_target_mac(&upper)
            .await
            .map_err(|e| e.to_string())?;
        self.audio.set_target_mac(&upper).await;
        self.config.bluetooth.device_mac = Some(upper.clone());

        if let Err(err) = self.config.save_persisted_mac(&upper) {
            warn!("Could not persist selected MAC to disk (continuing in memory): {err}");
        }

        // Also register in multi-speaker list if not already present
        if !self
            .config
            .speakers
            .iter()
            .any(|s| s.mac.eq_ignore_ascii_case(&upper))
        {
            let friendly_name = self
                .bluez
                .device_info()
                .await
                .ok()
                .and_then(|d| d.name)
                .unwrap_or_else(|| format!("Speaker ({upper})"));
            self.config.speakers.push(SpeakerProfile {
                id: slugify_speaker_id(&friendly_name),
                name: friendly_name,
                mac: upper.clone(),
                wake_settle_ms: None,
                default_volume_percent: None,
            });
            let _ = self.config.save_persisted_speakers(&self.config.speakers);
        }

        self.set_state(BridgeState::Disconnected);
        if auto_connect {
            self.begin_connect();
        }
        Ok(())
    }

    fn handle_upsert_speaker(
        &mut self,
        mut profile: SpeakerProfile,
    ) -> Result<Vec<SpeakerProfile>, String> {
        if !is_valid_mac(&profile.mac) {
            return Err(format!("invalid MAC address '{}'", profile.mac));
        }
        profile.mac = profile.mac.to_uppercase();
        if profile.id.trim().is_empty() {
            profile.id = slugify_speaker_id(&profile.name);
        }
        if let Some(existing) = self
            .config
            .speakers
            .iter_mut()
            .find(|s| s.id == profile.id || s.mac.eq_ignore_ascii_case(&profile.mac))
        {
            *existing = profile;
        } else {
            self.config.speakers.push(profile);
        }
        if let Err(err) = self.config.save_persisted_speakers(&self.config.speakers) {
            warn!("Failed to persist speakers.json: {err}");
        }
        Ok(self.config.speakers.clone())
    }

    fn handle_delete_speaker(&mut self, id: &str) -> Result<Vec<SpeakerProfile>, String> {
        let before = self.config.speakers.len();
        self.config.speakers.retain(|s| s.id != id);
        if self.config.speakers.len() == before {
            return Err(format!("speaker '{id}' not found"));
        }
        if let Err(err) = self.config.save_persisted_speakers(&self.config.speakers) {
            warn!("Failed to persist speakers.json: {err}");
        }
        Ok(self.config.speakers.clone())
    }

    async fn handle_switch_speaker(
        &mut self,
        id: &str,
        auto_connect: bool,
    ) -> Result<SpeakerProfile, String> {
        let profile = self
            .config
            .speakers
            .iter()
            .find(|s| s.id == id || s.mac.eq_ignore_ascii_case(id))
            .cloned()
            .ok_or_else(|| format!("speaker profile '{id}' not found"))?;

        if let Some(wake) = profile.wake_settle_ms {
            self.config.bluetooth.wake_settle_ms = wake;
        }
        if let Some(vol) = profile.default_volume_percent {
            self.volume_percent = Some(vol.min(100));
        }

        self.handle_select_device(profile.mac.clone(), auto_connect)
            .await?;
        Ok(profile)
    }

    async fn apply_night_compressor_routing(&mut self, qh_active: bool) {
        let Some(drc_sink) = self.config.quiet_hours.compressor_sink.clone() else {
            self.night_compressor_active = false;
            return;
        };
        if qh_active {
            if self.audio.sink_exists(&drc_sink).await.unwrap_or(false) {
                info!(sink = %drc_sink, "Routing playback through Night-Mode Dynamic Range Compressor");
                let _ = self.audio.set_default_sink(&drc_sink).await;
                let _ = self.audio.move_all_streams_to_sink(&drc_sink).await;
                self.night_compressor_active = true;
            } else {
                debug!(sink = %drc_sink, "Configured night compressor sink not found in PipeWire");
                self.night_compressor_active = false;
            }
        } else if self.night_compressor_active {
            self.night_compressor_active = false;
            if let Some(sink) = &self.active_sink {
                info!(sink = %sink.name, "Restoring direct Bluetooth sink after Quiet Hours");
                let _ = self.audio.set_default_sink(&sink.name).await;
                let _ = self.audio.move_all_streams_to_sink(&sink.name).await;
            }
        }
    }

    async fn handle_set_fallback(&mut self, enabled: bool) -> Result<(), String> {
        if enabled {
            let sink_name = self
                .config
                .audio
                .fallback_sink
                .clone()
                .ok_or_else(|| "no audio.fallback_sink configured".to_string())?;
            self.activate_fallback_sink(&sink_name).await
        } else {
            if self.fallback_active {
                info!("Disabling wired/USB-DAC fallback; returning to Bluetooth mode");
                self.fallback_active = false;
                self.active_sink = None;
                if !self.active_sources.is_empty()
                    && !matches!(self.state, BridgeState::Locked | BridgeState::Unconfigured)
                {
                    self.begin_connect();
                }
            }
            Ok(())
        }
    }

    async fn activate_fallback_sink(&mut self, sink_name: &str) -> Result<(), String> {
        info!(sink = %sink_name, "Activating wired/USB-DAC fallback audio sink");
        self.attempt_seq = self.attempt_seq.wrapping_add(1);
        self.cancel_idle_timer();
        self.cancel_backoff_timer();
        let _ = self.bluez.disconnect().await;

        self.audio
            .set_default_sink(sink_name)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(vol) = self.volume_percent {
            let clamped =
                quiet_hours::clamp_volume(vol, &self.config.quiet_hours, self.quiet_hours_override);
            let _ = self.audio.set_sink_volume(sink_name, clamped).await;
        }
        let _ = self.audio.move_all_streams_to_sink(sink_name).await;

        self.fallback_active = true;
        self.active_codec = Some("Wired Fallback".to_string());
        self.active_sink = Some(SinkInfo {
            name: sink_name.to_string(),
            profile: Some("wired-fallback".to_string()),
        });
        self.metrics.inc_fallback();
        if self.state != BridgeState::Locked && self.state != BridgeState::Unconfigured {
            self.set_state(BridgeState::Disconnected);
        }
        Ok(())
    }

    async fn handle_ensure_connected_sink(
        &mut self,
        reply: oneshot::Sender<Result<SinkInfo, String>>,
    ) {
        if self.fallback_active {
            if let Some(sink) = self.active_sink.clone() {
                let _ = reply.send(Ok(sink));
                return;
            }
        }
        if self.state == BridgeState::Unconfigured {
            let _ = reply.send(Err(
                "no Bluetooth speaker selected yet (open Web-UI to Scan & Select)".to_string(),
            ));
            return;
        }
        if self.state == BridgeState::Locked {
            let _ = reply.send(Err("bridge is locked (DND/TV mode)".to_string()));
            return;
        }
        if let Some(sink) = self.active_sink.clone() {
            if matches!(self.state, BridgeState::Connected | BridgeState::IdleWait) {
                if self.state == BridgeState::IdleWait {
                    self.start_idle_timer();
                }
                let _ = reply.send(Ok(sink));
                return;
            }
        }

        self.connect_waiters.push(reply);
        if self.state != BridgeState::Connecting {
            self.cancel_idle_timer();
            self.cancel_backoff_timer();
            self.retry_attempt = 0;
            self.begin_connect();
        }
    }

    async fn handle_source_event(&mut self, ev: SourceEvent) {
        info!(source = %ev.source, event = %ev.event, "Received source event");

        if ev.track_id.is_some() || ev.artist.is_some() || ev.title.is_some() {
            self.last_track = Some(TrackMetadata {
                source: ev.source.clone(),
                track_id: ev.track_id.clone(),
                artist: ev.artist.clone(),
                title: ev.title.clone(),
            });
            self.updated_at = Utc::now();
        }

        let event_name = ev.event.as_str();
        let is_active_event = matches!(event_name, "playing" | "started" | "active");
        let is_prewarm_event =
            event_name == "session_connected" && self.config.behavior.prewarm_on_session_connect;
        let is_inactive_event = matches!(
            event_name,
            "paused" | "stopped" | "session_disconnected" | "inactive"
        );

        if is_active_event {
            self.active_sources.insert(ev.source.clone());
        } else if is_inactive_event {
            self.active_sources.remove(&ev.source);
        }

        if matches!(self.state, BridgeState::Locked | BridgeState::Unconfigured) {
            debug!(source = %ev.source, event = %ev.event, state = ?self.state, "Ignoring source event");
            return;
        }

        if is_active_event || is_prewarm_event {
            self.cancel_idle_timer();
            self.cancel_backoff_timer();

            match self.state {
                BridgeState::Disconnected | BridgeState::ErrorBackoff => {
                    self.retry_attempt = 0;
                    self.begin_connect();
                }
                BridgeState::IdleWait => {
                    self.set_state(BridgeState::Connected);
                    if let Some(sink) = &self.active_sink {
                        let _ = self.audio.move_all_streams_to_sink(&sink.name).await;
                    }
                }
                BridgeState::Connected => {
                    if let Some(sink) = &self.active_sink {
                        let _ = self.audio.move_all_streams_to_sink(&sink.name).await;
                    }
                }
                BridgeState::Connecting | BridgeState::Locked | BridgeState::Unconfigured => {}
            }
        } else if is_inactive_event && self.active_sources.is_empty() {
            match self.state {
                BridgeState::Connected => {
                    self.set_state(BridgeState::IdleWait);
                    self.start_idle_timer();
                }
                BridgeState::ErrorBackoff => {
                    self.cancel_backoff_timer();
                    self.retry_attempt = 0;
                    self.set_state(BridgeState::Disconnected);
                }
                _ => {}
            }
        }
        self.sync_avrcp_playback_status();
    }

    async fn handle_bluez_event(&mut self, ev: BluezConnectionEvent) {
        match ev {
            BluezConnectionEvent::Disconnected => match self.state {
                BridgeState::Connected
                    if !self.active_sources.is_empty()
                        && self.config.behavior.auto_reconnect_on_disconnect =>
                {
                    warn!(
                        sources = ?self.active_sources,
                        "Unexpected Bluetooth disconnect during active playback; scheduling auto-reconnect"
                    );
                    self.cancel_idle_timer();
                    self.cancel_backoff_timer();
                    self.active_sink = None;
                    self.active_codec = None;
                    let wait_secs = self
                        .config
                        .bluetooth
                        .retry_backoffs_secs
                        .first()
                        .copied()
                        .unwrap_or(2);
                    self.retry_attempt = 1;
                    self.metrics.inc_auto_reconnect();
                    self.set_state(BridgeState::ErrorBackoff);
                    let target = Instant::now() + Duration::from_secs(wait_secs);
                    self.backoff_deadline = Some(Box::pin(tokio::time::sleep_until(target)));
                }
                BridgeState::Connected if !self.active_sources.is_empty() => {
                    info!(
                        sources = ?self.active_sources,
                        "Bluetooth speaker disconnected (e.g. TV/HDMI input switch or power off); respecting disconnect"
                    );
                    self.cancel_idle_timer();
                    self.cancel_backoff_timer();
                    self.active_sink = None;
                    self.active_codec = None;
                    self.active_sources.clear();
                    self.metrics.inc_disconnect();
                    crate::music_assistant::spawn_pause_player(&self.config.music_assistant);
                    self.set_state(BridgeState::Disconnected);
                }
                BridgeState::Connected | BridgeState::IdleWait => {
                    warn!("External Bluetooth disconnect detected");
                    self.cancel_idle_timer();
                    self.cancel_backoff_timer();
                    self.active_sink = None;
                    self.active_codec = None;
                    self.active_sources.clear();
                    self.metrics.inc_disconnect();
                    self.set_state(BridgeState::Disconnected);
                }
                _ => {}
            },
            BluezConnectionEvent::Connected => {
                if self.state == BridgeState::Disconnected {
                    info!("External Bluetooth connect detected");
                    self.last_error = None;
                    if let Ok(sink) = self.audio.wait_for_sink().await {
                        self.active_sink = Some(sink);
                    }
                    self.active_codec = self.audio.get_active_codec().await.ok().flatten();
                    self.sync_hardware_volume_from_speaker().await;
                    self.set_state(BridgeState::IdleWait);
                    self.start_idle_timer();
                }
            }
            BluezConnectionEvent::HardwareVolumeChanged(pct) => {
                if !self.config.behavior.hardware_volume_sync || self.fallback_active {
                    return;
                }
                if let Some((last_pct, ts)) = self.last_avrcp_write {
                    if ts.elapsed() < Duration::from_millis(1500) && last_pct.abs_diff(pct) <= 1 {
                        debug!(pct, last_pct, "Ignoring AVRCP hardware volume echo");
                        return;
                    }
                }
                let clamped = pct.min(self.effective_max_volume());
                info!(
                    hardware_percent = pct,
                    applied_percent = clamped,
                    "Adopted speaker AVRCP hardware volume"
                );
                self.volume_percent = Some(clamped);
                if clamped != pct {
                    if let Ok(true) = self.bluez.set_avrcp_volume(clamped).await {
                        self.last_avrcp_write = Some((clamped, Instant::now()));
                    }
                }
                self.push_volume_to_ma(clamped);
                self.updated_at = Utc::now();
            }
        }
    }

    fn effective_max_volume(&self) -> u8 {
        let qh_max =
            quiet_hours::effective_max_volume(&self.config.quiet_hours, self.quiet_hours_override);
        self.config
            .behavior
            .max_volume_percent
            .clamp(1, 100)
            .min(qh_max)
    }

    fn push_volume_to_ma(&mut self, hw_percent: u8) {
        if self.config.music_assistant.enabled {
            let logical_pct = quiet_hours::scale_hardware_to_logical(
                hw_percent,
                self.config.behavior.max_volume_percent,
            );
            self.last_ma_push = Some((logical_pct, Instant::now()));
            crate::music_assistant::spawn_push_volume(&self.config.music_assistant, logical_pct);
        }
    }

    async fn sync_hardware_volume_from_speaker(&mut self) {
        if !self.config.behavior.hardware_volume_sync || self.fallback_active {
            return;
        }
        // Keep PipeWire digital output at 100% unity gain when AVRCP controls hardware volume
        if let Some(sink) = &self.active_sink {
            let _ = self.audio.set_sink_volume(&sink.name, 100).await;
        }
        match self.bluez.get_avrcp_volume().await {
            Ok(Some(hw_pct)) => {
                let clamped = hw_pct.min(self.effective_max_volume());
                info!(
                    hardware_percent = hw_pct,
                    applied_percent = clamped,
                    "Adopted current speaker hardware volume on connect"
                );
                self.volume_percent = Some(clamped);
                if clamped != hw_pct {
                    if let Ok(true) = self.bluez.set_avrcp_volume(clamped).await {
                        self.last_avrcp_write = Some((clamped, Instant::now()));
                    }
                }
                self.push_volume_to_ma(clamped);
            }
            Ok(None) => {
                debug!("Speaker did not report AVRCP hardware volume yet");
            }
            Err(err) => {
                debug!("Could not read AVRCP hardware volume: {err}");
            }
        }
    }

    async fn apply_volume(&mut self, clamped: u8, source: Option<&str>) -> Result<u8, String> {
        self.volume_percent = Some(clamped);

        if self.config.behavior.hardware_volume_sync && !self.fallback_active {
            match self.bluez.set_avrcp_volume(clamped).await {
                Ok(true) => {
                    self.last_avrcp_write = Some((clamped, Instant::now()));
                    if let Some(sink) = &self.active_sink {
                        let _ = self.audio.set_sink_volume(&sink.name, 100).await;
                    }
                    if source != Some("airplay") {
                        self.push_volume_to_ma(clamped);
                    }
                    return Ok(clamped);
                }
                Ok(false) => {
                    debug!("AVRCP hardware volume unavailable; falling back to PipeWire sink volume");
                }
                Err(err) => {
                    warn!("AVRCP hardware volume write failed ({err}); falling back to PipeWire sink volume");
                }
            }
        }

        if let Some(sink) = &self.active_sink {
            self.audio
                .set_sink_volume(&sink.name, clamped)
                .await
                .map_err(|e| e.to_string())?;
        }
        if source != Some("airplay") {
            self.push_volume_to_ma(clamped);
        }
        Ok(clamped)
    }

    async fn handle_manual_connect(&mut self) {
        if matches!(self.state, BridgeState::Locked | BridgeState::Unconfigured) {
            warn!(state = ?self.state, "Manual connect ignored");
            return;
        }
        self.cancel_idle_timer();
        self.cancel_backoff_timer();
        if matches!(
            self.state,
            BridgeState::Disconnected | BridgeState::ErrorBackoff
        ) {
            self.retry_attempt = 0;
            self.begin_connect();
        }
    }

    async fn handle_manual_disconnect(&mut self) {
        self.attempt_seq = self.attempt_seq.wrapping_add(1);
        self.notify_connect_waiters(Err("disconnected manually".to_string()));
        self.cancel_idle_timer();
        self.cancel_backoff_timer();
        self.active_sources.clear();
        self.active_sink = None;
        self.active_codec = None;
        self.retry_attempt = 0;

        if let Err(err) = self.bluez.disconnect().await {
            warn!("BlueZ disconnect returned error: {err}");
        }
        self.metrics.inc_disconnect();
        if self.state != BridgeState::Locked {
            self.set_state(BridgeState::Disconnected);
        }
    }

    async fn handle_set_lock(&mut self, locked: bool) {
        if locked {
            info!("Activating DND / TV-priority lock");
            self.attempt_seq = self.attempt_seq.wrapping_add(1);
            self.notify_connect_waiters(Err("bridge locked (DND/TV mode)".to_string()));
            self.cancel_idle_timer();
            self.cancel_backoff_timer();
            self.active_sink = None;
            self.active_codec = None;
            self.retry_attempt = 0;
            if let Err(err) = self.bluez.disconnect().await {
                warn!("BlueZ disconnect during lock returned error: {err}");
            }
            self.set_state(BridgeState::Locked);
        } else if self.state == BridgeState::Locked {
            info!("Releasing DND / TV-priority lock");
            self.set_state(BridgeState::Disconnected);
            if !self.active_sources.is_empty() {
                self.begin_connect();
            }
        }
    }

    fn begin_connect(&mut self) {
        self.attempt_seq = self.attempt_seq.wrapping_add(1);
        let attempt_id = self.attempt_seq;
        self.last_error = None;
        self.set_state(BridgeState::Connecting);

        let bluez = Arc::clone(&self.bluez);
        let audio = Arc::clone(&self.audio);
        let cmd_tx = self.cmd_tx.clone();
        let enforce_a2dp = self.config.behavior.enforce_a2dp_profile;
        let hardware_volume_sync = self.config.behavior.hardware_volume_sync;
        let clamped_vol = if hardware_volume_sync {
            None
        } else {
            self.volume_percent.map(|v| {
                quiet_hours::clamp_volume(v, &self.config.quiet_hours, self.quiet_hours_override)
            })
        };
        let wake_settle_ms = self.config.bluetooth.wake_settle_ms;
        let wake_webhook = self.config.bluetooth.wake_webhook.clone();

        tokio::spawn(async move {
            let result = execute_connect_pipeline(
                bluez,
                audio,
                enforce_a2dp,
                hardware_volume_sync,
                clamped_vol,
                wake_settle_ms,
                wake_webhook,
            )
            .await;

            let _ = cmd_tx
                .send(BridgeCommand::ConnectAttemptFinished { attempt_id, result })
                .await;
        });
    }

    async fn handle_connect_finished(
        &mut self,
        attempt_id: u64,
        result: Result<(SinkInfo, Option<String>), String>,
    ) {
        if attempt_id != self.attempt_seq || self.state != BridgeState::Connecting {
            debug!(attempt_id, current_seq = self.attempt_seq, state = ?self.state, "Ignoring stale connect result");
            return;
        }

        match result {
            Ok((sink, codec)) => {
                info!(sink = %sink.name, codec = ?codec, "Bluetooth audio pipeline ready");
                self.fallback_active = false;
                self.active_sink = Some(sink.clone());
                self.active_codec = codec;
                self.last_error = None;
                self.retry_attempt = 0;
                self.consecutive_failures = 0;
                self.metrics.inc_connect();
                self.sync_hardware_volume_from_speaker().await;
                self.notify_connect_waiters(Ok(sink));
                if self.active_sources.is_empty() {
                    self.set_state(BridgeState::IdleWait);
                    self.start_idle_timer();
                } else {
                    self.set_state(BridgeState::Connected);
                }
            }
            Err(err_msg) => {
                self.consecutive_failures += 1;
                self.metrics.inc_connect_failure();
                error!(
                    error = %err_msg,
                    attempt = self.retry_attempt + 1,
                    consecutive_failures = self.consecutive_failures,
                    "Bluetooth connect pipeline failed"
                );
                self.last_error = Some(err_msg.clone());
                self.notify_connect_waiters(Err(err_msg));

                // Adapter recovery when consecutive failures reach watchdog threshold
                if self.config.watchdog.enabled
                    && self.config.watchdog.adapter_reset_after_failures > 0
                    && self.consecutive_failures >= self.config.watchdog.adapter_reset_after_failures
                {
                    warn!(
                        failures = self.consecutive_failures,
                        "Consecutive connect failure threshold reached; resetting Bluetooth adapter"
                    );
                    self.consecutive_failures = 0;
                    let bluez = Arc::clone(&self.bluez);
                    tokio::spawn(async move {
                        if let Err(err) = bluez.reset_adapter().await {
                            warn!("Bluetooth adapter reset failed: {err}");
                        }
                    });
                }

                let backoffs = &self.config.bluetooth.retry_backoffs_secs;
                if self.retry_attempt < backoffs.len() && !self.active_sources.is_empty() {
                    let wait_secs = backoffs[self.retry_attempt];
                    self.retry_attempt += 1;
                    self.set_state(BridgeState::ErrorBackoff);
                    let target = Instant::now() + Duration::from_secs(wait_secs);
                    self.backoff_deadline = Some(Box::pin(tokio::time::sleep_until(target)));
                    info!(wait_secs, next_attempt = self.retry_attempt, "Scheduled reconnect backoff");
                } else {
                    self.retry_attempt = 0;
                    self.set_state(BridgeState::Disconnected);
                    if let Some(fb) = self.config.audio.fallback_sink.clone() {
                        if !self.active_sources.is_empty() {
                            if let Err(err) = self.activate_fallback_sink(&fb).await {
                                warn!(sink = %fb, "Automatic fallback sink activation failed: {err}");
                            }
                        }
                    }
                }
            }
        }
    }

    async fn handle_idle_timeout(&mut self) {
        if self.state != BridgeState::IdleWait {
            return;
        }
        info!("Idle timeout reached; disconnecting Bluetooth soundbar");
        self.active_sink = None;
        self.active_codec = None;
        if let Err(err) = self.bluez.disconnect().await {
            warn!("BlueZ disconnect on idle timeout returned error: {err}");
        }
        self.metrics.inc_disconnect();
        self.set_state(BridgeState::Disconnected);
        self.broadcast_status().await;
    }

    async fn handle_backoff_timeout(&mut self) {
        if self.state != BridgeState::ErrorBackoff {
            return;
        }
        if self.active_sources.is_empty() {
            self.retry_attempt = 0;
            self.set_state(BridgeState::Disconnected);
            self.broadcast_status().await;
            return;
        }
        info!(attempt = self.retry_attempt, "Retrying Bluetooth connect after backoff");
        self.begin_connect();
        self.broadcast_status().await;
    }
}

async fn execute_connect_pipeline(
    bluez: Arc<dyn BluezController>,
    audio: Arc<dyn AudioBackend>,
    enforce_a2dp: bool,
    hardware_volume_sync: bool,
    default_volume: Option<u8>,
    wake_settle_ms: u64,
    wake_webhook: Option<WakeWebhookConfig>,
) -> Result<(SinkInfo, Option<String>), String> {
    if let Some(hook) = &wake_webhook {
        trigger_wake_webhook(hook).await;
    }

    bluez.connect().await.map_err(|e| e.to_string())?;

    if enforce_a2dp {
        if let Err(err) = audio.enforce_a2dp_profile().await {
            warn!("Could not enforce a2dp-sink profile (continuing): {err}");
        }
    }

    let sink = audio.wait_for_sink().await.map_err(|e| e.to_string())?;
    let codec = audio.get_active_codec().await.ok().flatten();

    if let Err(err) = audio.set_default_sink(&sink.name).await {
        warn!("Failed to set default sink '{}': {err}", sink.name);
    }

    if hardware_volume_sync {
        if let Err(err) = audio.set_sink_volume(&sink.name, 100).await {
            warn!("Failed to set unity PipeWire sink volume 100%: {err}");
        }
    } else if let Some(vol) = default_volume {
        if let Err(err) = audio.set_sink_volume(&sink.name, vol).await {
            warn!("Failed to set default volume {vol}%: {err}");
        }
    }

    match audio.move_all_streams_to_sink(&sink.name).await {
        Ok(moved) => debug!(moved, sink = %sink.name, "Moved active streams to Bluetooth sink"),
        Err(err) => warn!("Failed to move active streams: {err}"),
    }

    if wake_settle_ms > 0 {
        debug!(wake_settle_ms, "Waiting for soundbar amplifier wake-settle window");
        tokio::time::sleep(Duration::from_millis(wake_settle_ms)).await;
    }

    Ok((sink, codec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioError, StreamInfo};
    use crate::bluez::{BluezError, DiscoveredDevice};
    use crate::config::{
        AudioConfig, BehaviorConfig, BluetoothConfig, MqttConfig, QuietHoursConfig, ServerConfig,
        WatchdogConfig,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct MockBluez {
        connected: AtomicBool,
        fail_connects: AtomicUsize,
        connect_calls: AtomicUsize,
        disconnect_calls: AtomicUsize,
        reset_calls: AtomicUsize,
    }

    impl MockBluez {
        fn new(fail_connects: usize) -> Self {
            Self {
                connected: AtomicBool::new(false),
                fail_connects: AtomicUsize::new(fail_connects),
                connect_calls: AtomicUsize::new(0),
                disconnect_calls: AtomicUsize::new(0),
                reset_calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl BluezController for MockBluez {
        async fn connect(&self) -> Result<(), BluezError> {
            self.connect_calls.fetch_add(1, Ordering::SeqCst);
            let remaining = self.fail_connects.load(Ordering::SeqCst);
            if remaining > 0 {
                self.fail_connects.fetch_sub(1, Ordering::SeqCst);
                return Err(BluezError::Dbus("simulated connect failure".into()));
            }
            self.connected.store(true, Ordering::SeqCst);
            Ok(())
        }

        async fn disconnect(&self) -> Result<(), BluezError> {
            self.disconnect_calls.fetch_add(1, Ordering::SeqCst);
            self.connected.store(false, Ordering::SeqCst);
            Ok(())
        }

        async fn is_connected(&self) -> Result<bool, BluezError> {
            Ok(self.connected.load(Ordering::SeqCst))
        }

        async fn device_info(&self) -> Result<DeviceInfo, BluezError> {
            Ok(DeviceInfo {
                name: Some("Teufel Soundbar".into()),
                mac: "AA:BB:CC:DD:EE:FF".into(),
                connected: self.connected.load(Ordering::SeqCst),
                rssi: Some(-52),
            })
        }

        async fn start_event_watcher(
            &self,
            _tx: mpsc::Sender<BluezConnectionEvent>,
        ) -> Result<(), BluezError> {
            Ok(())
        }

        async fn set_discovery(&self, _enabled: bool) -> Result<(), BluezError> {
            Ok(())
        }

        async fn list_devices(&self) -> Result<Vec<DiscoveredDevice>, BluezError> {
            Ok(vec![])
        }

        async fn pair_and_trust(&self, _mac: &str) -> Result<(), BluezError> {
            Ok(())
        }

        async fn reset_adapter(&self) -> Result<(), BluezError> {
            self.reset_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn set_target_mac(&self, _mac: &str) -> Result<(), BluezError> {
            Ok(())
        }

        async fn target_mac(&self) -> Option<String> {
            Some("AA:BB:CC:DD:EE:FF".into())
        }
    }

    struct MockAudio {
        a2dp_calls: AtomicUsize,
        move_calls: AtomicUsize,
    }

    impl MockAudio {
        fn new() -> Self {
            Self {
                a2dp_calls: AtomicUsize::new(0),
                move_calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl AudioBackend for MockAudio {
        async fn wait_for_sink(&self) -> Result<SinkInfo, AudioError> {
            Ok(SinkInfo {
                name: "bluez_output.AA_BB_CC_DD_EE_FF.1".into(),
                profile: Some("a2dp-sink".into()),
            })
        }

        async fn enforce_a2dp_profile(&self) -> Result<(), AudioError> {
            self.a2dp_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn set_default_sink(&self, _sink_name: &str) -> Result<(), AudioError> {
            Ok(())
        }

        async fn set_sink_volume(&self, _sink_name: &str, _percent: u8) -> Result<(), AudioError> {
            Ok(())
        }

        async fn move_all_streams_to_sink(&self, _sink_name: &str) -> Result<usize, AudioError> {
            self.move_calls.fetch_add(1, Ordering::SeqCst);
            Ok(1)
        }

        async fn list_active_streams(&self) -> Result<Vec<StreamInfo>, AudioError> {
            Ok(vec![])
        }

        async fn set_stream_volume(&self, _stream_id: &str, _percent: u8) -> Result<(), AudioError> {
            Ok(())
        }

        async fn sink_exists(&self, _sink_name: &str) -> Result<bool, AudioError> {
            Ok(true)
        }

        async fn get_active_codec(&self) -> Result<Option<String>, AudioError> {
            Ok(Some("SBC-XQ".into()))
        }

        async fn list_sinks(&self) -> Result<Vec<String>, AudioError> {
            Ok(vec!["bluez_output.AA_BB_CC_DD_EE_FF.1".into()])
        }

        async fn set_target_mac(&self, _mac: &str) {}
    }

    fn test_config(idle_secs: u64, backoffs: Vec<u64>) -> Config {
        Config {
            server: ServerConfig::default(),
            bluetooth: BluetoothConfig {
                adapter: "hci0".into(),
                device_mac: Some("AA:BB:CC:DD:EE:FF".into()),
                connect_timeout_secs: 5,
                retry_backoffs_secs: backoffs,
                wake_settle_ms: 0,
                wake_webhook: None,
            },
            behavior: BehaviorConfig {
                idle_timeout_secs: idle_secs,
                prewarm_on_session_connect: true,
                enforce_a2dp_profile: true,
                default_volume_percent: Some(35),
                max_volume_percent: 100,
                hardware_volume_sync: true,
                keepalive_interval_secs: 0,
                auto_reconnect_on_disconnect: false,
                duck_volume_percent: 20,
                tts_wake_padding_ms: 0,
            },
            quiet_hours: QuietHoursConfig {
                enabled: false,
                start: "22:00".into(),
                end: "07:00".into(),
                max_volume_percent: 30,
                compressor_sink: None,
            },
            speakers: vec![],
            audio: AudioConfig::default(),
            tts: crate::config::TtsConfig::default(),
            avrcp: crate::config::AvrcpConfig::default(),
            watchdog: WatchdogConfig::default(),
            mqtt: MqttConfig::default(),
            music_assistant: crate::config::MusicAssistantConfig::default(),
        }
    }

    fn ev(source: &str, event: &str) -> SourceEvent {
        SourceEvent {
            source: source.into(),
            event: event.into(),
            track_id: None,
            artist: None,
            title: None,
        }
    }

    #[tokio::test]
    async fn playing_connects_and_idle_disconnects() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(1, vec![1]),
            bluez.clone(),
            audio.clone(),
            Arc::new(BridgeMetrics::new()),
        );

        handle.send_event(ev("librespot", "playing")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let st = handle.status().await.unwrap();
        assert_eq!(st.state, BridgeState::Connected);
        assert_eq!(st.active_codec.as_deref(), Some("SBC-XQ"));
        assert_eq!(bluez.connect_calls.load(Ordering::SeqCst), 1);
        assert_eq!(audio.a2dp_calls.load(Ordering::SeqCst), 1);

        handle.send_event(ev("librespot", "paused")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::IdleWait);

        tokio::time::sleep(Duration::from_millis(1150)).await;
        assert_eq!(
            handle.status().await.unwrap().state,
            BridgeState::Disconnected
        );
        assert_eq!(bluez.disconnect_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn quiet_hours_clamps_volume() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(60, vec![1]),
            bluez,
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        handle.set_quiet_hours_override(Some(true)).await;
        let applied = handle.set_volume(85).await.unwrap();
        assert_eq!(applied, 30);

        handle.set_quiet_hours_override(Some(false)).await;
        let applied = handle.set_volume(85).await.unwrap();
        assert_eq!(applied, 85);
    }

    #[tokio::test]
    async fn ensure_connected_sink_wakes_and_returns_sink() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(60, vec![1]),
            bluez,
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        let sink = handle
            .ensure_connected_sink()
            .await
            .expect("should connect and return sink");
        assert_eq!(sink.name, "bluez_output.AA_BB_CC_DD_EE_FF.1");
    }

    #[tokio::test]
    async fn lock_disconnects_and_blocks_events() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(60, vec![1]),
            bluez.clone(),
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        handle.send_event(ev("librespot", "playing")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::Connected);

        handle.set_lock(true).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::Locked);
        assert_eq!(bluez.disconnect_calls.load(Ordering::SeqCst), 1);
        assert!(handle.ensure_connected_sink().await.is_err());
    }

    #[tokio::test]
    async fn connect_failure_retries_with_backoff() {
        let bluez = Arc::new(MockBluez::new(1));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(60, vec![1]),
            bluez.clone(),
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        handle.send_event(ev("librespot", "playing")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            handle.status().await.unwrap().state,
            BridgeState::ErrorBackoff
        );

        tokio::time::sleep(Duration::from_millis(1150)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::Connected);
        assert_eq!(bluez.connect_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn unexpected_disconnect_during_playback_auto_reconnects() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let mut cfg = test_config(60, vec![1]);
        cfg.behavior.auto_reconnect_on_disconnect = true;
        let handle = spawn_bridge_actor(
            cfg,
            bluez.clone(),
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        handle.send_event(ev("shairport-sync", "active")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::Connected);
        assert_eq!(bluez.connect_calls.load(Ordering::SeqCst), 1);

        // Simulate unexpected Bluetooth drop while music is still playing
        handle
            .notify_bluez_event(BluezConnectionEvent::Disconnected)
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            handle.status().await.unwrap().state,
            BridgeState::ErrorBackoff
        );

        // Should automatically reconnect after backoff
        tokio::time::sleep(Duration::from_millis(1150)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::Connected);
        assert_eq!(bluez.connect_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn external_disconnect_respects_tv_switch_by_default() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(60, vec![1]),
            bluez.clone(),
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        handle.send_event(ev("shairport-sync", "active")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(handle.status().await.unwrap().state, BridgeState::Connected);
        assert_eq!(bluez.connect_calls.load(Ordering::SeqCst), 1);

        // Speaker disconnects (e.g. switched to TV/HDMI-ARC) — must stay Disconnected
        handle
            .notify_bluez_event(BluezConnectionEvent::Disconnected)
            .await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert_eq!(
            handle.status().await.unwrap().state,
            BridgeState::Disconnected
        );
        assert_eq!(bluez.connect_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn fallback_activates_when_bluetooth_exhausts_retries() {
        let bluez = Arc::new(MockBluez::new(5));
        let audio = Arc::new(MockAudio::new());
        let mut cfg = test_config(60, vec![]);
        cfg.audio.fallback_sink = Some("alsa_output.usb-DAC.analog-stereo".into());
        let handle = spawn_bridge_actor(cfg, bluez, audio, Arc::new(BridgeMetrics::new()));

        handle.send_event(ev("shairport-sync", "active")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let st = handle.status().await.unwrap();
        assert!(st.fallback_active);
        assert_eq!(
            st.active_sink.as_ref().map(|s| s.name.as_str()),
            Some("alsa_output.usb-DAC.analog-stereo")
        );
    }

    #[tokio::test]
    async fn multi_speaker_switch_updates_active_profile() {
        let bluez = Arc::new(MockBluez::new(0));
        let audio = Arc::new(MockAudio::new());
        let handle = spawn_bridge_actor(
            test_config(60, vec![1]),
            bluez,
            audio,
            Arc::new(BridgeMetrics::new()),
        );

        let list = handle
            .upsert_speaker(SpeakerProfile {
                id: "patio".into(),
                name: "Patio JBL".into(),
                mac: "11:22:33:44:55:66".into(),
                wake_settle_ms: Some(1000),
                default_volume_percent: Some(60),
            })
            .await
            .unwrap();
        assert_eq!(list.len(), 1);

        let switched = handle.switch_speaker("patio".into(), false).await.unwrap();
        assert_eq!(switched.mac, "11:22:33:44:55:66");
        let st = handle.status().await.unwrap();
        assert_eq!(st.active_speaker_id.as_deref(), Some("patio"));
    }
}
