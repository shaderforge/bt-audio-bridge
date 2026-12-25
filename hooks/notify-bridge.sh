#!/bin/sh
# Lightweight event hook for librespot (--onevent) and other audio sources.
# Never fails (|| true) and enforces a short timeout so audio players never block.

BRIDGE_URL="${BT_BRIDGE_URL:-http://127.0.0.1:8080/internal/event}"
SOURCE="${BT_EVENT_SOURCE:-librespot}"
EVENT="${PLAYER_EVENT:-${1:-unknown}}"

# Escape double quotes in optional metadata fields
esc() {
  printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'
}

TRACK_ID="$(esc "${TRACK_ID:-}")"
ARTIST="$(esc "${ARTISTS:-${ARTIST:-}}")"
TITLE="$(esc "${NAME:-${TITLE:-}}")"

PAYLOAD="{\"source\":\"$(esc "$SOURCE")\",\"event\":\"$(esc "$EVENT")\""
[ -n "$TRACK_ID" ] && PAYLOAD="${PAYLOAD},\"track_id\":\"${TRACK_ID}\""
[ -n "$ARTIST" ] && PAYLOAD="${PAYLOAD},\"artist\":\"${ARTIST}\""
[ -n "$TITLE" ] && PAYLOAD="${PAYLOAD},\"title\":\"${TITLE}\""
PAYLOAD="${PAYLOAD}}"

if command -v curl >/dev/null 2>&1; then
  curl -sS -m 1 -X POST \
    -H "Content-Type: application/json" \
    -d "$PAYLOAD" \
    "$BRIDGE_URL" >/dev/null 2>&1 || true
elif command -v wget >/dev/null 2>&1; then
  wget -q -T 1 -O /dev/null \
    --header="Content-Type: application/json" \
    --post-data="$PAYLOAD" \
    "$BRIDGE_URL" >/dev/null 2>&1 || true
fi

exit 0
