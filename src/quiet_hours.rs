use chrono::{Local, NaiveTime};

use crate::config::QuietHoursConfig;

/// Evaluates whether quiet hours are currently active and clamps requested volumes accordingly.
pub fn is_quiet_hours_active(cfg: &QuietHoursConfig, manual_override: Option<bool>) -> bool {
    if let Some(forced) = manual_override {
        return forced;
    }
    if !cfg.enabled {
        return false;
    }
    is_time_in_window(Local::now().time(), &cfg.start, &cfg.end)
}

pub fn is_time_in_window(now: NaiveTime, start_str: &str, end_str: &str) -> bool {
    let Ok(start) = NaiveTime::parse_from_str(start_str, "%H:%M") else {
        return false;
    };
    let Ok(end) = NaiveTime::parse_from_str(end_str, "%H:%M") else {
        return false;
    };

    if start <= end {
        now >= start && now < end
    } else {
        // Overnight window, e.g. 22:00 -> 07:00
        now >= start || now < end
    }
}

pub fn effective_max_volume(cfg: &QuietHoursConfig, manual_override: Option<bool>) -> u8 {
    if is_quiet_hours_active(cfg, manual_override) {
        cfg.max_volume_percent.min(100)
    } else {
        100
    }
}

pub fn clamp_volume(requested: u8, cfg: &QuietHoursConfig, manual_override: Option<bool>) -> u8 {
    requested.min(effective_max_volume(cfg, manual_override))
}

/// Scales a logical client slider value (`0..=100%`, e.g. from Spotify Connect or AirPlay)
/// linearly into the speaker's allowed hardware range (`0..=max_volume_percent`).
pub fn scale_logical_to_hardware(logical_pct: u8, max_volume_percent: u8) -> u8 {
    let max_vol = max_volume_percent.clamp(1, 100);
    let logical = logical_pct.min(100);
    if max_vol == 100 {
        return logical;
    }
    ((logical as f32 * max_vol as f32) / 100.0)
        .round()
        .clamp(0.0, max_vol as f32) as u8
}

/// Maps the speaker's actual hardware volume (`0..=max_volume_percent`) back onto a full
/// `0..=100%` logical slider scale for Spotify Connect / Music Assistant.
pub fn scale_hardware_to_logical(hw_pct: u8, max_volume_percent: u8) -> u8 {
    let max_vol = max_volume_percent.clamp(1, 100);
    if max_vol == 100 {
        return hw_pct.min(100);
    }
    ((hw_pct.min(max_vol) as f32 * 100.0) / max_vol as f32)
        .round()
        .clamp(0.0, 100.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overnight_quiet_window_works() {
        let late = NaiveTime::from_hms_opt(23, 30, 0).unwrap();
        let early = NaiveTime::from_hms_opt(6, 15, 0).unwrap();
        let noon = NaiveTime::from_hms_opt(12, 0, 0).unwrap();

        assert!(is_time_in_window(late, "22:00", "07:00"));
        assert!(is_time_in_window(early, "22:00", "07:00"));
        assert!(!is_time_in_window(noon, "22:00", "07:00"));
    }

    #[test]
    fn daytime_quiet_window_works() {
        let nap = NaiveTime::from_hms_opt(14, 0, 0).unwrap();
        let evening = NaiveTime::from_hms_opt(19, 0, 0).unwrap();

        assert!(is_time_in_window(nap, "13:00", "15:00"));
        assert!(!is_time_in_window(evening, "13:00", "15:00"));
    }

    #[test]
    fn clamps_volume_when_override_active() {
        let cfg = QuietHoursConfig {
            enabled: false,
            start: "22:00".into(),
            end: "07:00".into(),
            max_volume_percent: 30,
            compressor_sink: None,
        };
        assert_eq!(clamp_volume(80, &cfg, None), 80);
        assert_eq!(clamp_volume(80, &cfg, Some(true)), 30);
        assert_eq!(clamp_volume(20, &cfg, Some(true)), 20);
    }

    #[test]
    fn scales_logical_and_hardware_volume_with_cap() {
        // Default 100% cap is identity
        assert_eq!(scale_logical_to_hardware(73, 100), 73);
        assert_eq!(scale_hardware_to_logical(73, 100), 73);

        // 50% cap: Spotify 0..100% maps cleanly to 0..50% hardware
        assert_eq!(scale_logical_to_hardware(0, 50), 0);
        assert_eq!(scale_logical_to_hardware(50, 50), 25);
        assert_eq!(scale_logical_to_hardware(100, 50), 50);

        // Reverse: 25% hardware -> 50% in Spotify; 50% or higher -> 100% in Spotify
        assert_eq!(scale_hardware_to_logical(0, 50), 0);
        assert_eq!(scale_hardware_to_logical(25, 50), 50);
        assert_eq!(scale_hardware_to_logical(50, 50), 100);
        assert_eq!(scale_hardware_to_logical(80, 50), 100);
    }
}
