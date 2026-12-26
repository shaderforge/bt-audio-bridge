# bt-audio-bridge

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-tokio%20%2B%20zbus%20%2B%20axum-orange.svg)](Cargo.toml)

Turn any **Bluetooth soundbar or speaker** into a reliable, always-ready **AirPlay 2, Spotify Connect, Snapcast, and Home Assistant** network speaker from a headless Linux server.

Instead of keeping Bluetooth permanently occupied (blocking your TV or phone) or leaving streams silently broken after standby, **`bt-audio-bridge`** orchestrates **BlueZ** and **PipeWire** on-demand: it wakes your Bluetooth speaker when playback starts, enforces A2DP audio quality, ducks music during smart-home announcements, and cleanly disconnects after inactivity.

---

## Key Features

- **On-Demand Bluetooth State Machine:** Automatically wakes your speaker on playback (`DISCONNECTED → CONNECTING → CONNECTED`), auto-reconnects on unexpected drops during active playback, and releases the speaker after a configurable idle timeout (`IDLE_WAIT → DISCONNECTED`) so your TV or phone can use it again.
- **Zero-Config Web-UI Scan & Select:** No SSH or `bluetoothctl` needed — open the embedded Web-UI (`:8080`), click **Scan**, and click **Select & Pair** (includes a headless BlueZ `NoInputNoOutput` + Legacy PIN `0000` pairing agent).
- **Multi-Source Ready:** Works with **AirPlay 2** (`shairport-sync`), **Music Assistant** (official Spotify Connect `soloist` engine), **Spotify Connect** (`librespot`), **Snapcast** multi-room (`--profile multiroom`), and **HTTP/Webhook Audio** (`POST /api/v1/play` & `/api/v1/chime`).
- **Audio Ducking & Wake-Padding:** Announcements and doorbells automatically duck active music, prepend configurable silence so soundbar amplifiers don't clip the first syllable, and smoothly restore volume afterward.
- **TV Priority Lock & Quiet Hours Night Mode:** Lock the bridge when watching TV (`POST /api/v1/lock` or Home Assistant switch), and cap maximum volume during quiet hours (e.g. `22:00–07:00`).
- **Self-Healing Watchdog & Diagnostics:** Detects PipeWire "stuck sinks", power-cycles wedged Bluetooth adapters after repeated failures, monitors `btusb` autosuspend, and streams live logs in the Web-UI.
- **Home Assistant MQTT Auto-Discovery:** Zero-YAML integration with sensors (state, active sources, codec, RSSI), switches (TV Priority Lock, Quiet Hours), and buttons (Connect, Disconnect, Test Chime).
- **Hybrid Host + Docker (or Bare Metal):** Host runs only BlueZ + headless PipeWire; all services run cleanly in Docker without `--privileged`.

---

## Architecture

```mermaid
flowchart LR
    subgraph Clients["Network Clients"]
        SP["Spotify App / AirPlay 2"]
        HA["Home Assistant / Webhooks"]
        BR["Browser (Web-UI)"]
    end

    subgraph Docker["Docker Compose Stack (network_mode: host)"]
        MA["Music Assistant\n(Spotify Connect / UI)"]
        SS["shairport-sync\n(AirPlay 2)"]
        SN["snapclient\n(optional Multi-Room)"]
        subgraph Bridge["bt-audio-bridge (Rust)"]
            API["axum HTTP/WS API\n+ Embedded Web-UI"]
            SM["State Machine &\nAuto-Reconnect"]
            TTS["TTS / Chime Player\n+ Audio Ducking"]
            MQTT["MQTT Auto-Discovery"]
        end
    end

    subgraph Host["Linux Host (Systemd)"]
        DBUS["System D-Bus"]
        BZ["BlueZ (bluetoothd)"]
        PW["Headless PipeWire +\nWirePlumber (A2DP)"]
    end

    SB["Bluetooth Soundbar / Speaker"]

    SP --> MA & SS
    MA -- "AirPlay / RAOP" --> SS
    HA --> API & MQTT
    BR --> API

    SS -- "Hook Events" --> API
    SS & SN & TTS -- "Audio Stream" --> PW
    SM -- "zbus (Connect / Pairing / Watch)" --> DBUS --> BZ
    SM -- "Sink Routing / Ducking / Monitor" --> PW
    PW -- "A2DP Audio" --> BZ <== "Bluetooth" ==> SB
```

---

## Quickstart (Linux VM / Server + Docker)

### 1. One-time host setup (BlueZ + Headless PipeWire)
Run on any Debian/Ubuntu host or VM with a Bluetooth adapter (USB passthrough supported on Proxmox):

```bash
git clone https://github.com/shaderforge/bt-audio-bridge.git
cd bt-audio-bridge
chmod +x host-setup/setup-host.sh hooks/notify-bridge.sh
sudo ./host-setup/setup-host.sh
```

> **Tip for Proxmox / Cloud VMs:** Cloud kernels (`linux-image-cloud-amd64`) omit USB & Bluetooth modules (`xhci_hcd`, `btusb`). Install the standard `linux-image-amd64` + `firmware-realtek` (or `firmware-iwlwifi`) kernel in your VM.

### 2. Start the stack
```bash
cp config.example.toml config.toml
mkdir -p data/bridge-state data/librespot-cache data/music-assistant
sudo chown -R 1050:1050 data/bridge-state data/librespot-cache
echo "BLUETOOTH_GID=$(getent group bluetooth | cut -d: -f3)" > .env

docker compose up -d --build
```

Optional Compose profiles:
- Multi-room Snapcast: `docker compose --profile multiroom up -d --build`
- Standalone `librespot`: `docker compose --profile librespot up -d --build`

### 3. Pair & select your speaker in the browser
1. Open **`http://<SERVER-IP>:8080`**.
2. Put your soundbar/speaker into Bluetooth pairing mode.
3. Click **Scan** and then **Select & Pair** on your speaker — the MAC address is persisted automatically in `data/bridge-state/device.json`.
4. Click **Test Chime** to verify end-to-end audio!
5. *(Optional)* Open **Music Assistant** at `http://<SERVER-IP>:8095` to connect Spotify and enable the **Spotify Connect** plugin (set *Volume Mode* to **Sync with Spotify** for native volume control from the Spotify app).

---

## Bare-Metal Deployment (without Docker)

```bash
# Requires pulseaudio-utils and ffmpeg on the host
cargo build --release
sudo install -m 0755 target/release/bt-audio-bridge /usr/local/bin/bt-audio-bridge
sudo install -d /etc/bt-audio-bridge
sudo install -m 0644 config.example.toml /etc/bt-audio-bridge/config.toml
sudo install -m 0644 host-setup/bt-audio-bridge.service /etc/systemd/system/bt-audio-bridge.service
sudo systemctl daemon-reload
sudo systemctl enable --now bt-audio-bridge
```

---

## Tested Hardware

Contributions welcome via PR!

| Soundbar / Speaker | Bluetooth Adapter | Host / Environment | Status |
| :--- | :--- | :--- | :--- |
| **Teufel CINEBAR 22** (Legacy PIN `0000`) | **ASUS USB-BT500** (`0b05:190e`, RTL8761B) | Proxmox VE + Debian 13 KVM VM (USB Passthrough) | ✅ Working (AirPlay 2, Spotify Connect via Music Assistant, Ducking, Auto-Wake & Auto-Disconnect) |

---

## HTTP API

| Endpoint | Method | Description |
| :--- | :--- | :--- |
| `/` | `GET` | Embedded Web-UI (Dashboard, Settings, Diagnostics & Logs, Bluetooth Scan & Select) |
| `/health` | `GET` | Healthcheck (`ok`) |
| `/metrics` | `GET` | Prometheus text exposition metrics (`0.0.4`) |
| `/api/v1/status` | `GET` | Live status snapshot (state, codec, RSSI, quiet hours, fallback, idle timer) |
| `/api/v1/ws` | `GET` | WebSocket real-time status stream |
| `/api/v1/connect` / `/disconnect` | `POST` | Manual connect / disconnect |
| `/api/v1/lock` | `POST` | TV Priority / DND lock (`{"locked": true}`) |
| `/api/v1/fallback` | `POST` | Toggle wired/USB-DAC fallback sink (`{"enabled": true}`) |
| `/api/v1/quiet-hours` | `POST` | Night mode override (`{"forced": true \| false \| null}`) |
| `/api/v1/volume` | `POST` | Set digital output volume (`{"percent": 80}`) |
| `/api/v1/play` | `POST` | Play audio URL (`{"url":"...","duck_others":true}`) or raw WAV/MP3/OGG bytes |
| `/api/v1/say` | `POST` | Speak text via Piper / OpenAI-compatible TTS with ducking (`{"text":"Dinner is ready"}`) |
| `/api/v1/chime` | `POST` | Play built-in two-tone chime with ducking & wake-padding |
| `/api/v1/speakers` | `GET` / `POST` | List or upsert multi-speaker profiles (`speakers.json`) |
| `/api/v1/speakers/active` | `POST` | Switch active Bluetooth speaker profile live (`{"id":"patio"}`) |
| `/api/v1/speakers/{id}` | `DELETE` | Remove a saved speaker profile |
| `/api/v1/settings` | `GET` / `POST` | Read or update runtime settings live (persisted to `settings.json`) |
| `/api/v1/diagnostics` | `GET` | System health report (BlueZ, PipeWire, `btusb` autosuspend, recent logs) |
| `/api/v1/bluetooth/scan` | `POST` | Start/stop Bluetooth discovery (`{"enabled": true}`) |
| `/api/v1/bluetooth/devices` | `GET` | List discovered Bluetooth devices |
| `/api/v1/bluetooth/select` | `POST` | Pair, trust, persist, and activate a speaker (`{"mac":"...","auto_connect":true}`) |
| `/internal/event` | `POST` | Event hook endpoint for `shairport-sync` / `librespot` |

---

## Home Assistant Integration

### Option A: Home Assistant Add-on (Ingress Web-UI)
This repository is a ready-to-use **Home Assistant Add-on Repository** (`repository.yaml` + `bt-audio-bridge/`):
1. In Home Assistant go to **Settings → Add-ons → Add-on Store → ⋮ → Repositories**.
2. Add `https://github.com/shaderforge/bt-audio-bridge`.
3. Install **bt-audio-bridge**, start it, and open the **BT Audio Bridge** sidebar panel (Ingress).

### Option B: MQTT Auto-Discovery (Standalone / Docker)
Enable `[mqtt]` in `config.toml` and point it at your MQTT broker. **bt-audio-bridge** automatically registers itself via **Home Assistant MQTT Discovery** with:
- **Sensors:** Bridge State, Active Sources, Bluetooth Codec, Signal Strength (RSSI)
- **Switches:** TV Priority Lock, Quiet Hours Night Mode
- **Buttons:** Connect Soundbar, Disconnect Soundbar, Play Test Chime

---

## Monitoring (Prometheus & Grafana)

Scrape `http://<SERVER-IP>:8080/metrics` with Prometheus and import [dashboards/grafana-bt-audio-bridge.json](dashboards/grafana-bt-audio-bridge.json) into Grafana for live panels covering bridge state, active sources, volume, RSSI signal strength, wired fallback state, and connect/auto-reconnect counters.

---

## Wired / USB-DAC Fallback

Set `audio.fallback_sink` in `config.toml` (or in the Web-UI **Settings** tab) to any local PipeWire/ALSA sink (e.g. `alsa_output.usb-DAC.analog-stereo`). If Bluetooth fails all retry attempts during active playback — or when toggled manually via the Web-UI / `POST /api/v1/fallback` — streams automatically route to the wired sink so playback never stays silent.

---

## Multi-Speaker Profiles, Built-in TTS, AVRCP & Night DRC

- **Multi-Speaker Profiles:** Pair multiple Bluetooth speakers via Scan & Select (or define `[[speakers]]` in `config.toml`), each with its own `wake_settle_ms` and `default_volume_percent`, and switch live from the Web-UI dropdown, `POST /api/v1/speakers/active`, or MQTT (`bt_audio_bridge/cmd/speaker`).
- **Built-in TTS (`POST /api/v1/say`):** Point `[tts]` at a local Piper HTTP server (`docker compose --profile tts up -d`) or any OpenAI-compatible `/v1/audio/speech` endpoint for one-call spoken announcements with automatic music ducking.
- **AVRCP Remote Media Keys:** Remote play/pause/next/previous events from your soundbar are watched on BlueZ `org.bluez.MediaPlayer1` and forwarded to MQTT (`bt_audio_bridge/event/avrcp`) and an optional `[avrcp]` webhook.
- **Night-Mode Dynamic Range Compressor:** Install [host-setup/52-night-compressor.conf](host-setup/52-night-compressor.conf) into `/etc/pipewire/pipewire.conf.d/` and set `quiet_hours.compressor_sink = "night_drc_sink"` to automatically tame loud bass/peaks during Quiet Hours.

---

## Development & Tests

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

## License

[MIT](LICENSE)
