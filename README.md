# bt-audio-bridge (v0.3 – Alle Phasen komplett)

Headless Multi-Source Bluetooth Soundbar Bridge in **Rust (`tokio` + `zbus` + `axum` + `rumqttc`)**.
Steuert BlueZ und PipeWire/PulseAudio on-demand, sodass eine Bluetooth-Soundbar (z. B. Teufel) wie ein nativer Netzwerk-Lautsprecher für **Spotify Connect**, **AirPlay 2**, **HTTP/TTS-Durchsagen** und **Snapcast** funktioniert – inkl. Web-UI, Nachtmodus, Watchdog und Home-Assistant MQTT Auto-Discovery.

## Features

- **Multi-Source Support:** Spotify Connect (`librespot`), AirPlay 2 (`shairport-sync`), Snapcast (`snapclient`, optional via Compose-Profil `multiroom`) und HTTP/Webhook-Audio.
- **Dual-Trigger-Erkennung:** Kombiniert Push-Hooks (`librespot`/`shairport-sync`) mit einem automatischen PipeWire/PulseAudio-Stream-Monitor (erkennt auch `snapclient` ohne eigene Hooks).
- **Audio-Ducking & Wake-Padding:** `POST /api/v1/play` und `POST /api/v1/chime` ducken laufende Musik automatisch herunter, senden konfigurierbare Vorlauf-Stille für das Teufel-Aufwachen und stellen danach die Original-Lautstärke wieder her.
- **Embedded Web-UI (`http://<SERVER-IP>:8080`):** Live-Dashboard via WebSocket, Quick-Controls (Connect, Disconnect, TV-Lock, Nachtmodus, Lautstärke, Test-Chime, Audio-URL-Test), Codec/RSSI-Telemetrie und integrierter **Bluetooth Pairing-Assistent**.
- **Nachtmodus / Quiet Hours Volume Cap:** Begrenzt die maximale Lautstärke automatisch im konfigurierten Zeitfenster (z. B. `22:00–07:00` auf max. `35%`) und lässt sich per Web-UI, REST-API oder Home Assistant manuell übersteuern.
- **Home Assistant MQTT Auto-Discovery:** Erscheint automatisch als Gerät mit Sensoren (Status, aktive Quellen, Codec, RSSI), Schaltern (TV-Lock, Nachtmodus) und Buttons (Connect, Disconnect, Test-Chime).
- **Härtung & Watchdog:** Stuck-Sink-Erkennung (automatischer Soft-Reconnect wenn der PipeWire-Sink verschwindet), automatischer Bluetooth-Adapter-Reset bei Serienfehlern sowie optionaler Deep-Standby-Wake-Webhook.
- **Hybrid Docker & Bare-Metal fähig:** Einmaliges Host-Setup für BlueZ + Headless-PipeWire, danach wahlweise via `docker compose` oder nativ per `systemd`.

---

## Schnellstart (VM / Docker – empfohlen)

### 1. Host vorbereiten (einmalig)
```bash
chmod +x host-setup/setup-host.sh hooks/notify-bridge.sh
sudo ./host-setup/setup-host.sh
```

### 2. Stack starten & Soundbar im Browser auswählen (ohne MAC abtippen!)
```bash
cp config.example.toml config.toml
echo "BLUETOOTH_GID=$(getent group bluetooth | cut -d: -f3)" > .env

# Standard (Spotify Connect + AirPlay 2 + Web-UI):
docker compose up -d --build

# Optional inkl. Snapcast Multi-Room:
docker compose --profile multiroom up -d --build
```

Danach einfach im Browser `http://<SERVER-IP>:8080` öffnen:
1. Teufel Soundbar in den Pairing-Modus versetzen.
2. Im Web-UI auf **„Jetzt nach Soundbar scannen“** klicken (Liste aktualisiert sich alle 2 Sekunden live).
3. Bei deiner Soundbar auf **„Auswählen & Koppeln“** klicken – fertig! Die MAC wird automatisch in `/var/lib/bt-audio-bridge/device.json` gespeichert und überlebt jeden Neustart.

---

## Schnellstart (Bare Metal ohne Docker)

```bash
# Benötigt pulseaudio-utils und ffmpeg auf dem Host
cargo build --release
sudo install -m 0755 target/release/bt-audio-bridge /usr/local/bin/bt-audio-bridge
sudo install -d /etc/bt-audio-bridge
sudo install -m 0644 config.example.toml /etc/bt-audio-bridge/config.toml
sudo install -m 0644 host-setup/bt-audio-bridge.service /etc/systemd/system/bt-audio-bridge.service
sudo systemctl daemon-reload
sudo systemctl enable --now bt-audio-bridge
```

---

## HTTP-API

| Endpoint | Methode | Beschreibung |
| :--- | :--- | :--- |
| `/` | `GET` | Eingebettetes Web-UI (Live-Dashboard + Pairing-Assistent) |
| `/health` | `GET` | Healthcheck (`ok`) |
| `/api/v1/status` | `GET` | Live-Status inkl. Codec, RSSI, Quiet Hours & Idle-Restzeit |
| `/api/v1/ws` | `GET` | WebSocket für Echtzeit-Status-Updates |
| `/api/v1/connect` | `POST` | Manuell verbinden |
| `/api/v1/disconnect` | `POST` | Manuell trennen |
| `/api/v1/lock` | `POST` | TV-Vorrang / DND setzen (`{"locked": true}`) |
| `/api/v1/quiet-hours` | `POST` | Nachtmodus-Override (`{"forced": true \| false \| null}`) |
| `/api/v1/volume` | `POST` | Sink-Lautstärke setzen (`{"percent": 40}` – wird im Nachtmodus begrenzt) |
| `/api/v1/play` | `POST` | Audio-URL (`{"url":"...","duck_others":true}`) oder rohe Audio-Bytes abspielen |
| `/api/v1/chime` | `POST` | Eingebauten Zwei-Ton-Chime mit Audio-Ducking abspielen |
| `/api/v1/bluetooth/scan` | `POST` | Bluetooth-Discovery starten/stoppen (`{"enabled": true}`) |
| `/api/v1/bluetooth/devices` | `GET` | Gefundene Bluetooth-Geräte auflisten |
| `/api/v1/bluetooth/pair` | `POST` | Gerät koppeln & vertrauen (`{"mac": "AA:BB:CC:DD:EE:FF"}`) |
| `/api/v1/bluetooth/select` | `POST` | One-Click Scan & Select: koppelt, speichert & aktiviert Soundbar live (`{"mac": "...", "auto_connect": true}`) |
| `/internal/event` | `POST` | Interner Hook-Endpoint für `librespot` / `shairport-sync` |

---

## Home Assistant Integration (MQTT Auto-Discovery)

In `config.toml` einfach `[mqtt]` aktivieren (`enabled = true`, Broker-Host & Zugangsdaten eintragen). Nach dem Neustart erscheint **„Teufel Soundbar Bridge“** automatisch unter *Einstellungen → Geräte & Dienste → MQTT* mit allen Sensoren, Schaltern (`TV Priority Lock`, `Quiet Hours Night Mode`) und Buttons (`Connect`, `Disconnect`, `Play Test Chime`).

---

## Tests ausführen

```bash
cargo test
```
