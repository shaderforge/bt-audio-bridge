#!/bin/sh
# Volume hook for shairport-sync (`run_this_when_volume_is_set`).
# Receives AirPlay volume in dB (0.0 .. -30.0, or -144.0 for mute) as $1,
# maps it linearly to 0..100% (matching Music Assistant's 0.3 dB/point scale),
# and forwards it to bt-audio-bridge's /api/v1/volume endpoint.

DB="${1:-}"
[ -z "$DB" ] && exit 0

BRIDGE_VOL_URL="${BT_BRIDGE_VOLUME_URL:-http://127.0.0.1:8080/api/v1/volume}"

PCT="$(awk -v db="$DB" 'BEGIN {
  if (db <= -30.0) {
    print 0
  } else if (db >= 0.0) {
    print 100
  } else {
    v = int(((db + 30.0) / 30.0) * 100.0 + 0.5)
    if (v < 0) v = 0
    if (v > 100) v = 100
    print v
  }
}')"

[ -z "$PCT" ] && exit 0

PAYLOAD="{\"percent\":${PCT},\"source\":\"airplay\"}"

if command -v curl >/dev/null 2>&1; then
  curl -sS -m 1 -X POST \
    -H "Content-Type: application/json" \
    -d "$PAYLOAD" \
    "$BRIDGE_VOL_URL" >/dev/null 2>&1 || true
elif command -v wget >/dev/null 2>&1; then
  wget -q -T 1 -O /dev/null \
    --header="Content-Type: application/json" \
    --post-data="$PAYLOAD" \
    "$BRIDGE_VOL_URL" >/dev/null 2>&1 || true
fi

exit 0
