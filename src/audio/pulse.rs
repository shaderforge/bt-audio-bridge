use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::sync::RwLock;
use tokio::time::Instant;
use tracing::{debug, info};

use super::{AudioBackend, AudioError, SinkInfo, StreamInfo};
use crate::config::{bluez_card_name_for, mac_to_underscored, Config};

/// Audio backend using `pactl` over PipeWire's `pipewire-pulse` socket.
/// Works identically on Bare-Metal hosts and inside Docker containers with
/// `PULSE_SERVER=unix:/run/audio/pulse/native`.
pub struct PactlAudioBackend {
    target_mac: RwLock<Option<String>>,
    sink_prefix: String,
    sink_wait_timeout: Duration,
}

impl PactlAudioBackend {
    pub fn new(config: &Config) -> Self {
        Self {
            target_mac: RwLock::new(config.bluetooth.device_mac.clone()),
            sink_prefix: config.audio.sink_prefix.clone(),
            sink_wait_timeout: Duration::from_secs(config.audio.sink_wait_timeout_secs),
        }
    }

    async fn current_mac_and_card(&self) -> Result<(String, String), AudioError> {
        let guard = self.target_mac.read().await;
        match guard.as_deref() {
            Some(mac) => Ok((mac_to_underscored(mac), bluez_card_name_for(mac))),
            None => Err(AudioError::CommandFailed(
                "no target Bluetooth speaker selected yet".to_string(),
            )),
        }
    }

    async fn run_pactl(&self, args: &[&str]) -> Result<String, AudioError> {
        let output = Command::new("pactl")
            .args(args)
            .output()
            .await
            .map_err(|e| AudioError::CommandFailed(format!("failed to spawn pactl: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AudioError::CommandFailed(format!(
                "pactl {} exited with {}: {}",
                args.join(" "),
                output.status,
                stderr.trim()
            )));
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

#[async_trait]
impl AudioBackend for PactlAudioBackend {
    async fn wait_for_sink(&self) -> Result<SinkInfo, AudioError> {
        let (mac_underscored, _) = self.current_mac_and_card().await?;
        let deadline = Instant::now() + self.sink_wait_timeout;

        loop {
            if let Ok(stdout) = self.run_pactl(&["list", "short", "sinks"]).await {
                if let Some(sink_name) =
                    find_matching_sink(&stdout, &self.sink_prefix, &mac_underscored)
                {
                    info!(sink = %sink_name, "Detected Bluetooth audio sink");
                    return Ok(SinkInfo {
                        name: sink_name,
                        profile: Some("a2dp-sink".to_string()),
                    });
                }
            }

            if Instant::now() >= deadline {
                return Err(AudioError::SinkTimeout(self.sink_wait_timeout.as_secs()));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn enforce_a2dp_profile(&self) -> Result<(), AudioError> {
        let (_, card_name) = self.current_mac_and_card().await?;
        debug!(card = %card_name, "Setting Bluetooth card profile to a2dp-sink");
        self.run_pactl(&["set-card-profile", &card_name, "a2dp-sink"])
            .await?;
        Ok(())
    }

    async fn set_default_sink(&self, sink_name: &str) -> Result<(), AudioError> {
        debug!(sink = %sink_name, "Setting default audio sink");
        self.run_pactl(&["set-default-sink", sink_name]).await?;
        Ok(())
    }

    async fn set_sink_volume(&self, sink_name: &str, percent: u8) -> Result<(), AudioError> {
        let vol_arg = format!("{}%", percent.min(100));
        debug!(sink = %sink_name, volume = %vol_arg, "Setting sink volume");
        self.run_pactl(&["set-sink-volume", sink_name, &vol_arg])
            .await?;
        Ok(())
    }

    async fn move_all_streams_to_sink(&self, sink_name: &str) -> Result<usize, AudioError> {
        let stdout = self.run_pactl(&["list", "short", "sink-inputs"]).await?;
        let ids = parse_sink_input_ids(&stdout);
        let mut moved = 0;

        for id in ids {
            if self
                .run_pactl(&["move-sink-input", &id, sink_name])
                .await
                .is_ok()
            {
                moved += 1;
            }
        }
        Ok(moved)
    }

    async fn list_active_streams(&self) -> Result<Vec<StreamInfo>, AudioError> {
        let stdout = self.run_pactl(&["list", "sink-inputs"]).await?;
        Ok(parse_sink_inputs_verbose(&stdout))
    }

    async fn set_stream_volume(&self, stream_id: &str, percent: u8) -> Result<(), AudioError> {
        let vol_arg = format!("{}%", percent.min(100));
        debug!(stream_id, volume = %vol_arg, "Setting stream volume");
        self.run_pactl(&["set-sink-input-volume", stream_id, &vol_arg])
            .await?;
        Ok(())
    }

    async fn sink_exists(&self, sink_name: &str) -> Result<bool, AudioError> {
        let stdout = self.run_pactl(&["list", "short", "sinks"]).await?;
        Ok(stdout.lines().any(|line| {
            line.split_whitespace()
                .nth(1)
                .map(|name| name == sink_name)
                .unwrap_or(false)
        }))
    }

    async fn get_active_codec(&self) -> Result<Option<String>, AudioError> {
        let Ok((_, card_name)) = self.current_mac_and_card().await else {
            return Ok(None);
        };
        let stdout = self.run_pactl(&["list", "cards"]).await?;
        Ok(parse_active_card_codec(&stdout, &card_name))
    }

    async fn list_sinks(&self) -> Result<Vec<String>, AudioError> {
        let stdout = self.run_pactl(&["list", "short", "sinks"]).await?;
        Ok(stdout
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1).map(|s| s.to_string()))
            .collect())
    }

    async fn set_target_mac(&self, mac: &str) {
        *self.target_mac.write().await = Some(mac.to_uppercase());
    }
}

fn find_matching_sink(stdout: &str, prefix: &str, mac_underscored: &str) -> Option<String> {
    let mac_upper = mac_underscored.to_uppercase();
    for line in stdout.lines() {
        let mut cols = line.split_whitespace();
        let _idx = cols.next()?;
        let name = cols.next()?;
        if name.starts_with(prefix) && name.to_uppercase().contains(&mac_upper) {
            return Some(name.to_string());
        }
    }
    None
}

fn parse_sink_input_ids(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| {
            let first = line.split_whitespace().next()?;
            if first.chars().all(|c| c.is_ascii_digit()) {
                Some(first.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn parse_sink_inputs_verbose(stdout: &str) -> Vec<StreamInfo> {
    let mut streams = Vec::new();
    let mut current_id: Option<String> = None;
    let mut current_app: Option<String> = None;
    let mut current_corked = false;
    let mut current_vol: Option<u8> = None;

    let flush = |streams: &mut Vec<StreamInfo>,
                 id: &mut Option<String>,
                 app: &mut Option<String>,
                 corked: &mut bool,
                 vol: &mut Option<u8>| {
        if let Some(stream_id) = id.take() {
            streams.push(StreamInfo {
                id: stream_id,
                app_name: app.take().unwrap_or_else(|| "unknown".to_string()),
                corked: *corked,
                volume_percent: vol.take(),
            });
            *corked = false;
        }
    };

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("Sink Input #") {
            flush(
                &mut streams,
                &mut current_id,
                &mut current_app,
                &mut current_corked,
                &mut current_vol,
            );
            current_id = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("Corked:") {
            current_corked = rest.trim().eq_ignore_ascii_case("yes");
        } else if line.starts_with("Volume:") {
            // Example: "Volume: front-left: 65536 / 100% / 0.00 dB, front-right: ..."
            if let Some(pct) = extract_first_percent(line) {
                current_vol = Some(pct);
            }
        } else if let Some(rest) = line.strip_prefix("application.name =") {
            let cleaned = rest.trim().trim_matches('"').to_string();
            if !cleaned.is_empty() {
                current_app = Some(cleaned);
            }
        }
    }

    flush(
        &mut streams,
        &mut current_id,
        &mut current_app,
        &mut current_corked,
        &mut current_vol,
    );

    streams
}

fn extract_first_percent(line: &str) -> Option<u8> {
    for token in line.split_whitespace() {
        if let Some(num_str) = token.strip_suffix('%') {
            if let Ok(val) = num_str.parse::<u16>() {
                return Some(val.min(100) as u8);
            }
        }
    }
    None
}

fn parse_active_card_codec(stdout: &str, card_name: &str) -> Option<String> {
    let mut in_target_card = false;
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.starts_with("Card #") {
            in_target_card = false;
        } else if let Some(rest) = line.strip_prefix("Name:") {
            in_target_card = rest.trim().eq_ignore_ascii_case(card_name);
        } else if in_target_card {
            if let Some(rest) = line.strip_prefix("Active Profile:") {
                let profile = rest.trim();
                return Some(format_codec_label(profile));
            }
        }
    }
    None
}

fn format_codec_label(profile: &str) -> String {
    let lower = profile.to_lowercase();
    if lower.contains("ldac") {
        "LDAC".to_string()
    } else if lower.contains("aptx_hd") || lower.contains("aptx-hd") {
        "aptX HD".to_string()
    } else if lower.contains("aptx") {
        "aptX".to_string()
    } else if lower.contains("aac") {
        "AAC".to_string()
    } else if lower.contains("sbc_xq") || lower.contains("sbc-xq") {
        "SBC-XQ".to_string()
    } else if lower.contains("sbc") {
        "SBC".to_string()
    } else if lower.contains("a2dp") {
        "A2DP".to_string()
    } else {
        profile.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_pipewire_bluez_sink() {
        let sample = "\
42\talsa_output.pci-0000_00_1f.3.analog-stereo\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED
58\tbluez_output.AA_BB_CC_DD_EE_FF.1\tPipeWire\ts16le 2ch 48000Hz\tRUNNING
";
        let found = find_matching_sink(sample, "bluez_output.", "AA_BB_CC_DD_EE_FF");
        assert_eq!(found.as_deref(), Some("bluez_output.AA_BB_CC_DD_EE_FF.1"));
    }

    #[test]
    fn parses_sink_input_ids() {
        let sample = "\
101\t58\t99\tPipeWire\tfloat32le 2ch 44100Hz
104\t42\t102\tPipeWire\ts16le 2ch 48000Hz
";
        assert_eq!(parse_sink_input_ids(sample), vec!["101", "104"]);
    }

    #[test]
    fn parses_verbose_sink_inputs() {
        let sample = r#"
Sink Input #101
	Driver: PipeWire
	Corked: no
	Volume: front-left: 49152 /  75% / -7.50 dB,   front-right: 49152 /  75% / -7.50 dB
	Properties:
		application.name = "librespot"
Sink Input #105
	Driver: PipeWire
	Corked: yes
	Volume: front-left: 65536 / 100% / 0.00 dB
	Properties:
		application.name = "Snapclient"
"#;
        let parsed = parse_sink_inputs_verbose(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "101");
        assert_eq!(parsed[0].app_name, "librespot");
        assert!(!parsed[0].corked);
        assert_eq!(parsed[0].volume_percent, Some(75));

        assert_eq!(parsed[1].id, "105");
        assert_eq!(parsed[1].app_name, "Snapclient");
        assert!(parsed[1].corked);
        assert_eq!(parsed[1].volume_percent, Some(100));
    }

    #[test]
    fn parses_active_codec_from_card_list() {
        let sample = r#"
Card #49
	Name: bluez_card.AA_BB_CC_DD_EE_FF
	Driver: module-bluez5-device.c
	Active Profile: a2dp-sink-sbc_xq
"#;
        assert_eq!(
            parse_active_card_codec(sample, "bluez_card.AA_BB_CC_DD_EE_FF").as_deref(),
            Some("SBC-XQ")
        );
        assert_eq!(format_codec_label("a2dp-sink-aptx_hd"), "aptX HD");
        assert_eq!(format_codec_label("a2dp-sink-aac"), "AAC");
    }
}
