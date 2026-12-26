#!/usr/bin/env bash
# Idempotent host setup for Debian/Ubuntu (VM or Bare Metal).
# Configures BlueZ + headless PipeWire/WirePlumber under a dedicated `btbridge` user (UID 1050).
set -euo pipefail

AUDIO_USER="${AUDIO_USER:-btbridge}"
AUDIO_UID="${AUDIO_UID:-1050}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [ "$(id -u)" -ne 0 ]; then
  echo "Please run as root (sudo $0)" >&2
  exit 1
fi

echo "==> Installing BlueZ, PipeWire, WirePlumber, and Avahi..."
apt-get update
apt-get install -y --no-install-recommends \
  bluez \
  pipewire \
  pipewire-pulse \
  wireplumber \
  libspa-0.2-bluetooth \
  pulseaudio-utils \
  avahi-daemon \
  dbus

echo "==> Ensuring service user '${AUDIO_USER}' (UID ${AUDIO_UID})..."
if ! id -u "${AUDIO_USER}" >/dev/null 2>&1; then
  groupadd -g "${AUDIO_UID}" "${AUDIO_USER}" || true
  useradd -m -u "${AUDIO_UID}" -g "${AUDIO_UID}" -s /usr/sbin/nologin "${AUDIO_USER}"
fi
usermod -aG bluetooth,audio "${AUDIO_USER}"

echo "==> Installing WirePlumber A2DP config & D-Bus policy..."
install -d /etc/wireplumber/wireplumber.conf.d
install -m 0644 "${SCRIPT_DIR}/51-bt-bridge.conf" /etc/wireplumber/wireplumber.conf.d/51-bt-bridge.conf
install -m 0644 "${SCRIPT_DIR}/dbus-bt-bridge.conf" /etc/dbus-1/system.d/bt-bridge.conf

echo "==> Disabling btusb autosuspend (prevents periodic A2DP drops on Realtek/Intel dongles)..."
cat <<'EOF' > /etc/modprobe.d/btusb-no-autosuspend.conf
options btusb enable_autosuspend=0
EOF
cat <<'EOF' > /etc/udev/rules.d/99-bt-no-autosuspend.rules
ACTION=="add", SUBSYSTEM=="usb", ATTR{bDeviceClass}=="e0", ATTR{power/control}="on"
EOF
udevadm control --reload-rules 2>/dev/null || true

echo "==> Reloading D-Bus & enabling Bluetooth + Avahi..."
systemctl reload dbus || true
systemctl enable --now bluetooth avahi-daemon

echo "==> Disabling global PipeWire autostart for other login users (only '${AUDIO_USER}' should own Bluetooth audio)..."
systemctl --global disable pipewire.socket pipewire.service pipewire-pulse.socket pipewire-pulse.service wireplumber.service 2>/dev/null || true

echo "==> Enabling lingering & headless PipeWire for '${AUDIO_USER}'..."
loginctl enable-linger "${AUDIO_USER}"
systemctl start "user@${AUDIO_UID}.service"

# Enable pipewire user units for the headless service user
su -s /bin/sh "${AUDIO_USER}" -c "
  export XDG_RUNTIME_DIR=/run/user/${AUDIO_UID}
  export DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/${AUDIO_UID}/bus
  systemctl --user enable --now pipewire.service pipewire-pulse.service wireplumber.service
"

BT_GID="$(getent group bluetooth | cut -d: -f3)"
echo ""
echo "Setup complete!"
echo "  AUDIO_UID=${AUDIO_UID}"
echo "  AUDIO_GID=${AUDIO_UID}"
echo "  BLUETOOTH_GID=${BT_GID}"
echo ""
echo "Next steps:"
echo "  1. Pair & trust your Teufel soundbar once via: bluetoothctl"
echo "     (power on -> scan on -> pair <MAC> -> trust <MAC> -> disconnect <MAC>)"
echo "  2. Copy config.example.toml -> config.toml and set your soundbar MAC."
echo "  3. For Docker: set BLUETOOTH_GID=${BT_GID} in .env and run: docker compose up -d --build"
echo "  4. For Bare Metal: cargo build --release, copy binary + host-setup/bt-audio-bridge.service."
