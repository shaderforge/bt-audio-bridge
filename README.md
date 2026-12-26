<div align="center">
  <img src="docs/hero-banner.svg" alt="bt-audio-bridge banner" width="100%" />

  <br /><br />

  [![CI](https://github.com/shaderforge/bt-audio-bridge/actions/workflows/ci.yml/badge.svg)](https://github.com/shaderforge/bt-audio-bridge/actions/workflows/ci.yml)
  [![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
  [![Rust](https://img.shields.io/badge/Rust-tokio%20%2B%20zbus%20%2B%20axum-orange.svg)](Cargo.toml)
  [![Home Assistant](https://img.shields.io/badge/Home%20Assistant-Add--on%20%2B%20MQTT-41BDF5.svg)](#home-assistant-integration)
  [![Monitoring](https://img.shields.io/badge/Monitoring-Prometheus%20%2B%20Grafana-E6522C.svg)](#monitoring-prometheus--grafana)

  <p>
    <strong>Turn any Bluetooth soundbar or speaker into a reliable, on-demand network speaker</strong><br />
    for <strong>AirPlay 2</strong>, <strong>Spotify Connect (Music Assistant)</strong>, <strong>Snapcast</strong>, and <strong>Home Assistant TTS</strong> — without permanently hijacking Bluetooth from your TV or phone.
  </p>

  <p>
    <a href="#why-bt-audio-bridge">Why?</a> ·
    <a href="#features">Features</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="#quickstart-60-seconds">Quickstart</a> ·
    <a href="#home-assistant-integration">Home Assistant</a> ·
    <a href="#monitoring-prometheus--grafana">Monitoring</a> ·
    <a href="#http-api">API</a> ·
    <a href="#tested-hardware">Hardware</a>
  </p>
</div>

---

## Web-UI Preview

Embedded directly into the single Rust binary (`http://<SERVER-IP>:8080` and native **Home Assistant Ingress**):

<div align="center">
  <img src="docs/webui-preview.svg" alt="bt-audio-bridge embedded Web-UI preview" width="92%" />
</div>

---

## Why `bt-audio-bridge`?

Streaming audio from a headless Linux server to a Bluetooth soundbar sounds simple — until you run it daily.

| Common Bluetooth Headache | Plain Linux (`bluetoothctl` + PulseAudio) | `bt-audio-bridge` |
| :--- | :--- | :--- |
| **TV / Phone blocked** | Server holds Bluetooth forever | ✅ Auto-disconnects after idle timeout (`IDLE_WAIT → DISCONNECTED`) |
| **Standby / silent streams** | Drops silently when soundbar sleeps | ✅ On-demand wake + auto-reconnect on unexpected drops during playback |
| **Pairing on headless server** | Manual `bluetoothctl` over SSH, legacy PIN issues | ✅ Browser **Scan & Select** wizard + built-in `NoInputNoOutput` & Legacy PIN `0000` agent |
| **Bad headset audio (HFP)** | WirePlumber occasionally switches to mono HSP/HFP | ✅ Enforces `a2dp-sink` + disables headless seat-monitoring & AVRCP volume hijacking |
| **USB dongle drops (~15 min)** | Realtek/Intel `btusb` autosuspend kills A2DP | ✅ Automated `btusb` autosuspend fix + live warning in Web-UI Diagnostics |
| **Smart-home announcements** | Clipped first words, clashes with music | ✅ Auto-ducks music, prepends wake-padding silence, restores volume cleanly |

---

## Features

<table>
  <tr>
    <td valign="top" width="50%">
      <h3>Bluetooth &amp; Audio Orchestration</h3>
      <ul>
        <li><strong>On-Demand State Machine:</strong> Wakes on playback, auto-reconnects on unexpected drops, releases after idle timeout.</li>
        <li><strong>Zero-Config Scan &amp; Select:</strong> Pair, trust, and persist speakers directly in the browser.</li>
        <li><strong>Multi-Speaker Profiles:</strong> Switch between multiple speakers with per-speaker wake delay &amp; volume.</li>
        <li><strong>Wired / USB-DAC Fallback:</strong> Automatic or one-click fallback to a local ALSA/USB-DAC sink.</li>
        <li><strong>Self-Healing Watchdog:</strong> Recovers stuck PipeWire sinks and power-cycles wedged adapters.</li>
      </ul>
    </td>
    <td valign="top" width="50%">
      <h3>Multi-Source, Smart Home &amp; Safety</h3>
      <ul>
        <li><strong>Multi-Source Ready:</strong> AirPlay 2 (<code>shairport-sync</code>), Music Assistant (official Spotify Connect <code>soloist</code>), Snapcast, and HTTP audio.</li>
        <li><strong>Built-in TTS &amp; Audio Ducking:</strong> <code>POST /api/v1/say</code> (Piper / OpenAI-compatible) &amp; <code>/api/v1/chime</code> with wake-padding silence.</li>
        <li><strong>TV Priority Lock &amp; Quiet Hours:</strong> Block connects while watching TV; cap volume &amp; enable optional PipeWire Night DRC compressor at night.</li>
        <li><strong>AVRCP Remote Forwarding:</strong> Forward soundbar remote keys (Play/Pause/Next/Prev) to MQTT &amp; webhooks.</li>
        <li><strong>Home Assistant &amp; Grafana:</strong> HA Add-on with Ingress, MQTT Auto-Discovery, Prometheus <code>/metrics</code> &amp; Grafana JSON.</li>
      </ul>
    </td>
  </tr>
</table>

---

## Architecture

Hybrid design: the **Linux host** runs only the hardware services (`bluetoothd` + headless PipeWire/WirePlumber), while all application services run cleanly in **Docker without `--privileged`**.

```mermaid
flowchart LR
    subgraph Clients["Network Clients"]
        SP["Spotify App / AirPlay 2"]
        HA["Home Assistant / Webhooks"]
        BR["Browser / HA Ingress"]
    end

    subgraph Docker["Docker Compose Stack (network_mode: host)"]
        MA["Music Assistant\n(Spotify Connect / UI)"]
        SS["shairport-sync\n(AirPlay 2)"]
        SN["snapclient\n(optional Multi-Room)"]
        subgraph Bridge["bt-audio-bridge (Rust)"]
            API["axum HTTP/WS/Metrics\n+ Embedded Web-UI"]
            SM["State Machine &\nAuto-Reconnect"]
            TTS["TTS / Chime Player\n+ Audio Ducking"]
            MQTT["MQTT Auto-Discovery\n+ AVRCP Forwarder"]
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
    SM -- "zbus (Connect / Pairing / AVRCP)" --> DBUS --> BZ
    SM -- "Sink Routing / Ducking / Monitor" --> PW
    PW -- "A2DP Audio" --> BZ <== "Bluetooth" ==> SB
```

<details>
<summary><strong>State Machine Lifecycle (click to expand)</strong></summary>

```mermaid
stateDiagram-v2
    [*] --> UNCONFIGURED : No speaker selected
    [*] --> DISCONNECTED : Speaker loaded

    UNCONFIGURED --> CONNECTING : Web-UI Scan & Select
    DISCONNECTED --> CONNECTING : Stream / Hook active
    DISCONNECTED --> LOCKED : TV Priority Lock ON

    LOCKED --> DISCONNECTED : Lock released
    CONNECTING --> CONNECTED : BlueZ + A2DP sink ready
    CONNECTING --> ERROR_BACKOFF : Connect error (retry backoff)
    ERROR_BACKOFF --> CONNECTING : Backoff timer expired
    ERROR_BACKOFF --> DISCONNECTED : Max retries (or Wired Fallback)

    CONNECTED --> IDLE_WAIT : All sources stopped/paused
    CONNECTED --> ERROR_BACKOFF : Unexpected BT drop during playback
    CONNECTED --> LOCKED : TV Lock ON (disconnects immediately)

    IDLE_WAIT --> CONNECTED : Playback resumed
    IDLE_WAIT --> DISCONNECTED : Idle timeout -> BlueZ Disconnect()
```

</details>

---

## Quickstart (60 Seconds)

### 1. One-time Host Setup (Debian / Ubuntu / Proxmox VM)
```bash
git clone https://github.com/shaderforge/bt-audio-bridge.git
cd bt-audio-bridge
chmod +x host-setup/setup-host.sh hooks/notify-bridge.sh
sudo ./host-setup/setup-host.sh
```

> **Proxmox / Cloud VM Tip:** Minimal cloud kernels (`linux-image-cloud-amd64`) omit USB & Bluetooth drivers (`xhci_hcd`, `btusb`). Install `linux-image-amd64` + `firmware-realtek` (or `firmware-iwlwifi`) and pass your USB Bluetooth dongle to the VM.

### 2. Start the Docker Stack
```bash
cp config.example.toml config.toml
mkdir -p data/bridge-state data/librespot-cache data/music-assistant
sudo chown -R 1050:1050 data/bridge-state data/librespot-cache
echo "BLUETOOTH_GID=$(getent group bluetooth | cut -d: -f3)" > .env

docker compose up -d --build
```

Optional Compose profiles:
- Multi-room Snapcast: `docker compose --profile multiroom up -d`
- Local Piper TTS container: `docker compose --profile tts up -d`
- Standalone `librespot`: `docker compose --profile librespot up -d`

### 3. Pair in Browser
1. Open **`http://<SERVER-IP>:8080`**.
2. Put your soundbar into Bluetooth pairing mode.
3. Click **Scan for Speakers** → **Select & Pair** → **Test Chime**.
4. *(Optional)* Open **Music Assistant** at `http://<SERVER-IP>:8095` to connect Spotify and enable the **Spotify Connect** plugin (set *Volume Mode* to **Sync with Spotify** for native volume control).

<details>
<summary><strong>Bare-Metal Deployment (systemd, without Docker)</strong></summary>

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

</details>

---

## Home Assistant Integration

### Option A — Home Assistant Add-on (with Ingress Sidebar)
This repository is a ready-to-use **Home Assistant Add-on Repository** ([repository.yaml](repository.yaml) + [bt-audio-bridge/](bt-audio-bridge/)):
1. In Home Assistant: **Settings → Add-ons → Add-on Store → ⋮ → Repositories**.
2. Add `https://github.com/shaderforge/bt-audio-bridge`.
3. Install **bt-audio-bridge**, start it, and open **BT Audio Bridge** right in your Home Assistant sidebar.

### Option B — MQTT Auto-Discovery (Standalone / Docker)
Enable `[mqtt]` in `config.toml`. **bt-audio-bridge** automatically registers:
- **Sensors:** Status, Active Sources, Bluetooth Codec, Signal Strength (`dBm`)
- **Switches:** TV Priority Lock, Quiet Hours Night Mode
- **Buttons:** Connect Soundbar, Disconnect Soundbar, Play Test Chime
- **Topics:** `bt_audio_bridge/event/avrcp` (remote keys), `bt_audio_bridge/cmd/speaker` (multi-speaker switching)

---

## Monitoring (Prometheus & Grafana)

- **Metrics endpoint:** `GET http://<SERVER-IP>:8080/metrics` (Prometheus `0.0.4`)
- **Grafana dashboard:** Import [dashboards/grafana-bt-audio-bridge.json](dashboards/grafana-bt-audio-bridge.json) for live panels covering bridge state, active sources, volume, RSSI, wired fallback, and connect/auto-reconnect counters.

---

## HTTP API

| Endpoint | Method | Description |
| :--- | :--- | :--- |
| `/` | `GET` | Embedded Web-UI (Dashboard, Settings, Diagnostics & Live Logs, Scan & Select) |
| `/health` | `GET` | Healthcheck (`ok`) |
| `/metrics` | `GET` | Prometheus metrics (`text/plain; version=0.0.4`) |
| `/api/v1/status` | `GET` | Live status snapshot (state, codec, RSSI, audio flow, quiet hours, fallback, speakers) |
| `/api/v1/ws` | `GET` | WebSocket real-time status stream |
| `/api/v1/connect` / `/disconnect` | `POST` | Manual connect / disconnect |
| `/api/v1/lock` | `POST` | TV Priority / DND lock (`{"locked": true}`) |
| `/api/v1/quiet-hours` | `POST` | Quiet Hours override (`{"forced": true \| false \| null}`) |
| `/api/v1/fallback` | `POST` | Toggle wired/USB-DAC fallback sink (`{"enabled": true}`) |
| `/api/v1/volume` | `POST` | Set digital output volume (`{"percent": 80}`) |
| `/api/v1/play` | `POST` | Play audio URL (`{"url":"...","duck_others":true}`) or raw WAV/MP3/OGG bytes |
| `/api/v1/say` | `POST` | Speak text via Piper / OpenAI-compatible TTS with ducking (`{"text":"Dinner is ready"}`) |
| `/api/v1/chime` | `POST` | Play built-in two-tone chime with ducking & wake-padding |
| `/api/v1/speakers` | `GET` / `POST` | List or upsert multi-speaker profiles (`speakers.json`) |
| `/api/v1/speakers/active` | `POST` | Switch active Bluetooth speaker profile live (`{"id":"patio"}`) |
| `/api/v1/speakers/{id}` | `DELETE` | Remove a saved speaker profile |
| `/api/v1/settings` | `GET` / `POST` | Read or update runtime settings live (`settings.json`) |
| `/api/v1/diagnostics` | `GET` | System health report (BlueZ, PipeWire, `btusb` autosuspend, recent logs) |
| `/api/v1/bluetooth/scan` | `POST` | Start/stop Bluetooth discovery (`{"enabled": true}`) |
| `/api/v1/bluetooth/devices` | `GET` | List discovered Bluetooth devices |
| `/api/v1/bluetooth/select` | `POST` | Pair, trust, persist, and activate a speaker (`{"mac":"...","auto_connect":true}`) |
| `/internal/event` | `POST` | Event hook endpoint for `shairport-sync` / `librespot` |

---

## Tested Hardware

Tested your soundbar or Bluetooth dongle? PRs to expand this table are very welcome!

| Soundbar / Speaker | Bluetooth Adapter | Host / Environment | Status |
| :--- | :--- | :--- | :--- |
| **Teufel CINEBAR 22** (Legacy PIN `0000`) | **ASUS USB-BT500** (`0b05:190e`, RTL8761B) | Proxmox VE + Debian 13 KVM VM (USB Passthrough) | ✅ Verified (AirPlay 2, Spotify Connect via Music Assistant, Ducking, Auto-Wake & Auto-Reconnect) |

---

## Night-Mode Dynamic Range Compressor (Optional)

Install [host-setup/52-night-compressor.conf](host-setup/52-night-compressor.conf) into `/etc/pipewire/pipewire.conf.d/` (`swh-plugins` required) and set `quiet_hours.compressor_sink = "night_drc_sink"` to automatically smooth out loud bass/peaks during Quiet Hours.

---

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

## License

Released under the [MIT License](LICENSE).
