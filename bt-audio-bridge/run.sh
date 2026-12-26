#!/usr/bin/env bash
# Translates Home Assistant /data/options.json into /tmp/config.toml and launches bt-audio-bridge.
set -euo pipefail

OPTS="/data/options.json"
CFG="/tmp/config.toml"

opt() {
  jq -r ".$1 // empty" "$OPTS"
}

ADAPTER="$(opt adapter)"
DEVICE_MAC="$(opt device_mac)"
IDLE_TIMEOUT="$(jq -r '.idle_timeout_secs // 300' "$OPTS")"
WAKE_SETTLE="$(jq -r '.wake_settle_ms // 2500' "$OPTS")"
DEF_VOL="$(jq -r '.default_volume_percent // 100' "$OPTS")"
DUCK_VOL="$(jq -r '.duck_volume_percent // 20' "$OPTS")"
TTS_PAD="$(jq -r '.tts_wake_padding_ms // 700' "$OPTS")"
FALLBACK_SINK="$(opt fallback_sink)"

QH_ENABLED="$(jq -r '.quiet_hours_enabled // true' "$OPTS")"
QH_START="$(jq -r '.quiet_hours_start // "22:00"' "$OPTS")"
QH_END="$(jq -r '.quiet_hours_end // "07:00"' "$OPTS")"
QH_MAX="$(jq -r '.quiet_hours_max_volume // 35' "$OPTS")"

MQTT_ENABLED="$(jq -r '.mqtt_enabled // false' "$OPTS")"
MQTT_HOST="$(jq -r '.mqtt_host // "core-mosquitto"' "$OPTS")"
MQTT_PORT="$(jq -r '.mqtt_port // 1883' "$OPTS")"
MQTT_USER="$(opt mqtt_username)"
MQTT_PASS="$(opt mqtt_password)"
LOG_LEVEL="$(jq -r '.log_level // "info"' "$OPTS")"

cat > "$CFG" <<EOF
[server]
bind = "0.0.0.0:8080"
state_dir = "/data"

[bluetooth]
adapter = "${ADAPTER:-hci0}"
wake_settle_ms = ${WAKE_SETTLE}
EOF

if [ -n "$DEVICE_MAC" ]; then
  echo "device_mac = \"${DEVICE_MAC}\"" >> "$CFG"
fi

cat >> "$CFG" <<EOF

[behavior]
idle_timeout_secs = ${IDLE_TIMEOUT}
prewarm_on_session_connect = true
enforce_a2dp_profile = true
default_volume_percent = ${DEF_VOL}
duck_volume_percent = ${DUCK_VOL}
tts_wake_padding_ms = ${TTS_PAD}

[quiet_hours]
enabled = ${QH_ENABLED}
start = "${QH_START}"
end = "${QH_END}"
max_volume_percent = ${QH_MAX}

[audio]
stream_monitor_enabled = true
EOF

if [ -n "$FALLBACK_SINK" ]; then
  echo "fallback_sink = \"${FALLBACK_SINK}\"" >> "$CFG"
fi

cat >> "$CFG" <<EOF

[watchdog]
enabled = true
interval_secs = 30
adapter_reset_after_failures = 3

[mqtt]
enabled = ${MQTT_ENABLED}
host = "${MQTT_HOST}"
port = ${MQTT_PORT}
EOF

if [ -n "$MQTT_USER" ]; then
  echo "username = \"${MQTT_USER}\"" >> "$CFG"
fi
if [ -n "$MQTT_PASS" ]; then
  echo "password = \"${MQTT_PASS}\"" >> "$CFG"
fi

export RUST_LOG="bt_audio_bridge=${LOG_LEVEL}"
exec /usr/local/bin/bt-audio-bridge "$CFG"
