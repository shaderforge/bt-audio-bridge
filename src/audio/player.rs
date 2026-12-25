use std::f32::consts::PI;
use std::process::Stdio;
use std::sync::Arc;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{debug, info};

use super::{AudioBackend, AudioError};
use crate::arbiter::DuckedStreams;
use crate::config::Config;

pub enum AudioSource {
    /// Raw uploaded audio bytes (WAV, MP3, OGG, FLAC, etc. decoded via ffmpeg).
    Bytes(Vec<u8>),
    /// Remote HTTP/HTTPS URL or local path decoded via ffmpeg.
    Url(String),
    /// Pre-synthesized 16-bit PCM WAV bytes (played directly via paplay).
    Wav(Vec<u8>),
}

/// Plays a short alert/TTS clip with optional audio ducking and wake-padding silence.
pub async fn play_alert_audio(
    config: &Config,
    audio: &Arc<dyn AudioBackend>,
    sink_name: &str,
    source: AudioSource,
    duck_others: bool,
) -> Result<(), AudioError> {
    let ducked = if duck_others {
        Some(DuckedStreams::duck(audio, config.behavior.duck_volume_percent).await)
    } else {
        None
    };

    let result = match source {
        AudioSource::Wav(wav_bytes) => play_wav_via_paplay(sink_name, &wav_bytes).await,
        AudioSource::Bytes(raw_bytes) => {
            let wav = transcode_bytes_to_wav(&raw_bytes, config.behavior.tts_wake_padding_ms).await?;
            play_wav_via_paplay(sink_name, &wav).await
        }
        AudioSource::Url(url) => {
            let wav = transcode_url_to_wav(&url, config.behavior.tts_wake_padding_ms).await?;
            play_wav_via_paplay(sink_name, &wav).await
        }
    };

    if let Some(guard) = ducked {
        guard.restore(audio).await;
    }

    result
}

async fn transcode_bytes_to_wav(input: &[u8], pad_ms: u64) -> Result<Vec<u8>, AudioError> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-i", "pipe:0"]);
    if pad_ms > 0 {
        cmd.args(["-af", &format!("adelay={pad_ms}|{pad_ms}")]);
    }
    cmd.args(["-ar", "44100", "-ac", "2", "-f", "wav", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| AudioError::PlaybackFailed(format!("failed to spawn ffmpeg: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input)
            .await
            .map_err(|e| AudioError::PlaybackFailed(format!("failed writing to ffmpeg: {e}")))?;
    }

    let output = child
        .wait_with_output()
        .await
        .map_err(|e| AudioError::PlaybackFailed(format!("ffmpeg wait error: {e}")))?;

    if !output.status.success() {
        return Err(AudioError::PlaybackFailed(format!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(output.stdout)
}

async fn transcode_url_to_wav(url: &str, pad_ms: u64) -> Result<Vec<u8>, AudioError> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-i", url]);
    if pad_ms > 0 {
        cmd.args(["-af", &format!("adelay={pad_ms}|{pad_ms}")]);
    }
    cmd.args(["-ar", "44100", "-ac", "2", "-f", "wav", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = cmd
        .output()
        .await
        .map_err(|e| AudioError::PlaybackFailed(format!("failed to run ffmpeg for url: {e}")))?;

    if !output.status.success() {
        return Err(AudioError::PlaybackFailed(format!(
            "ffmpeg url decode failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    Ok(output.stdout)
}

async fn play_wav_via_paplay(sink_name: &str, wav_bytes: &[u8]) -> Result<(), AudioError> {
    info!(sink = %sink_name, bytes = wav_bytes.len(), "Playing alert audio via paplay");
    let mut child = Command::new("paplay")
        .args([
            "--device",
            sink_name,
            "--client-name=bt-audio-bridge-alert",
            "--stream-name=alert",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| AudioError::PlaybackFailed(format!("failed to spawn paplay: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(wav_bytes)
            .await
            .map_err(|e| AudioError::PlaybackFailed(format!("failed writing to paplay: {e}")))?;
    }

    let output = child
        .wait_with_output()
        .await
        .map_err(|e| AudioError::PlaybackFailed(format!("paplay wait error: {e}")))?;

    if !output.status.success() {
        return Err(AudioError::PlaybackFailed(format!(
            "paplay failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    debug!("Alert audio playback completed");
    Ok(())
}

/// Synthesizes a clean two-tone chime (C5 -> E5) with leading wake-padding silence as 16-bit mono WAV.
pub fn generate_chime_wav(padding_ms: u64) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    let pad_samples = ((SAMPLE_RATE as u64 * padding_ms) / 1000) as usize;
    let tone1_samples = (SAMPLE_RATE as f32 * 0.18) as usize; // 180ms C5 (523.25 Hz)
    let gap_samples = (SAMPLE_RATE as f32 * 0.05) as usize; // 50ms gap
    let tone2_samples = (SAMPLE_RATE as f32 * 0.32) as usize; // 320ms E5 (659.25 Hz)

    let total_samples = pad_samples + tone1_samples + gap_samples + tone2_samples;
    let mut pcm: Vec<i16> = Vec::with_capacity(total_samples);

    // Leading silence so soundbar amplifier wakes cleanly
    pcm.resize(pad_samples, 0);

    let push_tone = |buf: &mut Vec<i16>, freq: f32, count: usize| {
        for i in 0..count {
            let t = i as f32 / SAMPLE_RATE as f32;
            let progress = i as f32 / count as f32;
            // Smooth attack & exponential decay envelope
            let env = (progress * 20.0).min(1.0) * (-3.5 * progress).exp();
            let sample = (2.0 * PI * freq * t).sin() * env * 0.45;
            buf.push((sample * i16::MAX as f32) as i16);
        }
    };

    push_tone(&mut pcm, 523.25, tone1_samples);
    pcm.resize(pcm.len() + gap_samples, 0);
    push_tone(&mut pcm, 659.25, tone2_samples);

    let data_bytes = (pcm.len() * 2) as u32;
    let riff_size = 36 + data_bytes;

    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // Byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // Block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in pcm {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_wav_header() {
        let wav = generate_chime_wav(100);
        assert!(wav.len() > 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
    }
}
