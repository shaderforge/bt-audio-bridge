use std::collections::VecDeque;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use serde::Serialize;
use tracing::field::{Field, Visit};
use tracing::Subscriber;
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

use crate::audio::AudioBackend;
use crate::bluez::BluezController;
use crate::config::Config;

const MAX_LOG_ENTRIES: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: String,
    pub target: String,
    pub message: String,
}

#[derive(Clone, Default)]
pub struct LogBuffer {
    inner: Arc<Mutex<VecDeque<LogEntry>>>,
}

impl LogBuffer {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOG_ENTRIES))),
        }
    }

    pub fn push(&self, entry: LogEntry) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.len() >= MAX_LOG_ENTRIES {
                guard.pop_front();
            }
            guard.push_back(entry);
        }
    }

    pub fn recent(&self) -> Vec<LogEntry> {
        self.inner
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }
}

pub struct LogBufferLayer {
    buffer: LogBuffer,
}

impl LogBufferLayer {
    pub fn new(buffer: LogBuffer) -> Self {
        Self { buffer }
    }
}

#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: Vec<String>,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }
}

impl<S: Subscriber> Layer<S> for LogBufferLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        if !meta.target().starts_with("bt_audio_bridge") {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);

        let full_msg = if visitor.fields.is_empty() {
            visitor.message
        } else if visitor.message.is_empty() {
            visitor.fields.join(" ")
        } else {
            format!("{} ({})", visitor.message, visitor.fields.join(", "))
        };

        self.buffer.push(LogEntry {
            timestamp: Utc::now().format("%H:%M:%S").to_string(),
            level: meta.level().as_str().to_string(),
            target: meta
                .target()
                .strip_prefix("bt_audio_bridge::")
                .unwrap_or(meta.target())
                .to_string(),
            message: full_msg,
        });
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticsReport {
    pub version: String,
    pub adapter: String,
    pub bluez_ok: bool,
    pub bluez_error: Option<String>,
    pub known_bt_devices: usize,
    pub pipewire_ok: bool,
    pub pipewire_error: Option<String>,
    pub available_sinks: Vec<String>,
    pub btusb_autosuspend_enabled: Option<bool>,
    pub state_dir: String,
    pub state_dir_writable: bool,
    pub recent_logs: Vec<LogEntry>,
}

pub async fn collect_diagnostics(
    config: &Config,
    bluez: &Arc<dyn BluezController>,
    audio: &Arc<dyn AudioBackend>,
    logs: &LogBuffer,
) -> DiagnosticsReport {
    let (bluez_ok, bluez_error, known_bt_devices) = match bluez.list_devices().await {
        Ok(devs) => (true, None, devs.len()),
        Err(err) => (false, Some(err.to_string()), 0),
    };

    let (pipewire_ok, pipewire_error, available_sinks) = match audio.list_sinks().await {
        Ok(sinks) => (true, None, sinks),
        Err(err) => (false, Some(err.to_string()), vec![]),
    };

    let btusb_autosuspend_enabled = read_btusb_autosuspend();
    let state_dir_writable = check_dir_writable(Path::new(&config.server.state_dir));

    DiagnosticsReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        adapter: config.bluetooth.adapter.clone(),
        bluez_ok,
        bluez_error,
        known_bt_devices,
        pipewire_ok,
        pipewire_error,
        available_sinks,
        btusb_autosuspend_enabled,
        state_dir: config.server.state_dir.clone(),
        state_dir_writable,
        recent_logs: logs.recent(),
    }
}

fn read_btusb_autosuspend() -> Option<bool> {
    let raw = std::fs::read_to_string("/sys/module/btusb/parameters/enable_autosuspend").ok()?;
    match raw.trim().to_ascii_uppercase().as_str() {
        "Y" | "1" | "TRUE" => Some(true),
        "N" | "0" | "FALSE" => Some(false),
        _ => None,
    }
}

fn check_dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write_probe");
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}
