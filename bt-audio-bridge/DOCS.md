# Home Assistant Add-on: bt-audio-bridge

Turn any Bluetooth soundbar or speaker into an on-demand network speaker for **AirPlay 2**, **Music Assistant / Spotify Connect**, **Snapcast**, and **Home Assistant TTS announcements**.

## Quick Setup
1. Start the add-on and open the **BT Audio Bridge** sidebar panel (Ingress).
2. Put your Bluetooth soundbar into pairing mode.
3. Click **Scan for Speakers** and then **Select & Pair** on your speaker.
4. *(Optional)* Enable **MQTT** in the add-on configuration (`mqtt_host: core-mosquitto`) to expose Sensors (State, Codec, RSSI), Switches (TV Priority Lock, Quiet Hours), and Buttons (Connect, Disconnect, Test Chime) automatically via MQTT Discovery.

## Prometheus Metrics
Scrape `http://<HOME_ASSISTANT_IP>:8080/metrics` and import `dashboards/grafana-bt-audio-bridge.json` into Grafana.
