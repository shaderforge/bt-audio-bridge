const $ = (id) => document.getElementById(id);

let currentLocked = false;
let currentQuietActive = false;
let currentTargetMac = "";
let scanPollTimer = null;
let volDebounce = null;

async function api(path, options = {}) {
  const res = await fetch(path, {
    headers: { "Content-Type": "application/json", ...(options.headers || {}) },
    ...options,
  });
  if (!res.ok) {
    const txt = await res.text();
    throw new Error(txt || `HTTP ${res.status}`);
  }
  const ct = res.headers.get("content-type") || "";
  return ct.includes("application/json") ? res.json() : res.text();
}

function renderStatus(st) {
  currentLocked = !!st.locked;
  currentQuietActive = !!st.quiet_hours_active;
  currentTargetMac = (st.device?.mac || "").toUpperCase();

  $("setup-banner").hidden = st.state !== "UNCONFIGURED";

  const badge = $("state-badge");
  badge.textContent = st.state;
  badge.className = `badge ${st.state}`;

  $("dev-name").textContent = st.device?.name || (currentTargetMac ? "Unbekannt" : "Nicht eingerichtet");
  $("dev-mac").textContent = currentTargetMac || "–";
  $("dev-rssi").textContent = st.device?.rssi != null ? `${st.device.rssi} dBm` : "–";
  $("dev-codec").textContent = st.active_codec || "–";
  $("sink-name").textContent = st.active_sink?.name || "Nicht aktiv";
  $("active-sources").textContent =
    st.active_sources && st.active_sources.length > 0 ? st.active_sources.join(", ") : "Keine";
  $("idle-countdown").textContent =
    st.idle_remaining_secs != null ? `${st.idle_remaining_secs}s` : "–";
  $("quiet-status").textContent = currentQuietActive
    ? `Aktiv (Max ${st.effective_max_volume}%)`
    : "Aus";

  if (st.volume_percent != null) {
    $("volume-slider").value = st.volume_percent;
    $("volume-val").textContent = currentQuietActive
      ? `${st.volume_percent}% (Cap: ${st.effective_max_volume}%)`
      : `${st.volume_percent}%`;
  }

  $("btn-lock").textContent = currentLocked ? "TV-Lock aufheben" : "TV-Lock aktivieren";
  $("btn-quiet").textContent = currentQuietActive ? "Nachtmodus aus" : "Nachtmodus an";

  if (st.last_track && (st.last_track.artist || st.last_track.title)) {
    $("track-box").hidden = false;
    const parts = [st.last_track.artist, st.last_track.title].filter(Boolean);
    $("track-text").textContent = `${parts.join(" – ")} (${st.last_track.source})`;
  } else {
    $("track-box").hidden = true;
  }

  if (st.last_error) {
    $("error-box").hidden = false;
    $("error-box").textContent = `Letzter Fehler: ${st.last_error}`;
  } else {
    $("error-box").hidden = true;
  }
}

function connectWebSocket() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = new WebSocket(`${proto}//${location.host}/api/v1/ws`);

  ws.onopen = () => $("ws-dot").classList.add("online");
  ws.onmessage = (ev) => {
    try {
      renderStatus(JSON.parse(ev.data));
    } catch (_) {}
  };
  ws.onclose = () => {
    $("ws-dot").classList.remove("online");
    setTimeout(connectWebSocket, 2000);
  };
}

async function refreshDevices() {
  try {
    const devices = await api("/api/v1/bluetooth/devices");
    const tbody = $("bt-devices-body");
    if (!devices.length) {
      tbody.innerHTML = '<tr><td colspan="5" class="muted">Keine Geräte gefunden.</td></tr>';
      return;
    }
    tbody.innerHTML = devices
      .map((d) => {
        const isSelected = currentTargetMac && d.mac.toUpperCase() === currentTargetMac;
        const flags = [
          isSelected ? "Aktive Soundbar" : null,
          d.connected ? "Verbunden" : null,
          d.paired ? "Gepairt" : null,
          d.trusted ? "Vertraut" : null,
        ]
          .filter(Boolean)
          .join(", ") || "Neu";
        const btnLabel = isSelected
          ? "Erneut verbinden"
          : d.paired
            ? "Als Soundbar wählen"
            : "Auswählen & Koppeln";
        return `
          <tr>
            <td>${escapeHtml(d.name || "Unbekannt")}</td>
            <td><code>${escapeHtml(d.mac)}</code></td>
            <td>${d.rssi != null ? `${d.rssi} dBm` : "–"}</td>
            <td>${flags}</td>
            <td>
              <button class="btn small primary" onclick="selectDevice('${escapeHtml(d.mac)}')">
                ${btnLabel}
              </button>
            </td>
          </tr>`;
      })
      .join("");
  } catch (err) {
    $("bt-msg").textContent = `Fehler beim Laden: ${err.message}`;
  }
}

window.selectDevice = async (mac) => {
  stopScanPolling();
  $("bt-msg").textContent = `Kopple & speichere ${mac}...`;
  try {
    await api("/api/v1/bluetooth/select", {
      method: "POST",
      body: JSON.stringify({ mac, auto_connect: true }),
    });
    $("bt-msg").textContent = `${mac} ausgewählt, gekoppelt und dauerhaft gespeichert!`;
    await refreshDevices();
  } catch (err) {
    $("bt-msg").textContent = `Auswahl fehlgeschlagen: ${err.message}`;
  }
};

function startScanPolling() {
  stopScanPolling();
  scanPollTimer = setInterval(refreshDevices, 2000);
}

function stopScanPolling() {
  if (scanPollTimer) {
    clearInterval(scanPollTimer);
    scanPollTimer = null;
  }
}

function escapeHtml(str) {
  return String(str)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

// Button handlers
$("btn-connect").onclick = () => api("/api/v1/connect", { method: "POST" });
$("btn-disconnect").onclick = () => api("/api/v1/disconnect", { method: "POST" });
$("btn-lock").onclick = () =>
  api("/api/v1/lock", { method: "POST", body: JSON.stringify({ locked: !currentLocked }) });
$("btn-quiet").onclick = () =>
  api("/api/v1/quiet-hours", {
    method: "POST",
    body: JSON.stringify({ forced: !currentQuietActive }),
  });
$("btn-chime").onclick = async () => {
  $("play-msg").textContent = "Spiele Test-Chime...";
  try {
    await api("/api/v1/chime", { method: "POST" });
    $("play-msg").textContent = "Test-Chime abgespielt.";
  } catch (err) {
    $("play-msg").textContent = `Fehler: ${err.message}`;
  }
};

$("volume-slider").oninput = (e) => {
  const pct = Number(e.target.value);
  $("volume-val").textContent = `${pct}%`;
  clearTimeout(volDebounce);
  volDebounce = setTimeout(() => {
    api("/api/v1/volume", { method: "POST", body: JSON.stringify({ percent: pct }) }).catch(() => {});
  }, 150);
};

$("play-form").onsubmit = async (e) => {
  e.preventDefault();
  const url = $("play-url").value.trim();
  const duck_others = $("play-duck").checked;
  $("play-msg").textContent = "Verbinde & spiele Audio...";
  try {
    await api("/api/v1/play", {
      method: "POST",
      body: JSON.stringify({ url, duck_others }),
    });
    $("play-msg").textContent = "Wiedergabe abgeschlossen.";
  } catch (err) {
    $("play-msg").textContent = `Fehler: ${err.message}`;
  }
};

async function startScan() {
  $("bt-msg").textContent = "Scan läuft (Geräteliste aktualisiert sich alle 2s)...";
  try {
    await api("/api/v1/bluetooth/scan", { method: "POST", body: JSON.stringify({ enabled: true }) });
    startScanPolling();
    setTimeout(refreshDevices, 1000);
  } catch (err) {
    $("bt-msg").textContent = `Scan-Fehler: ${err.message}`;
  }
}

$("btn-scan-start").onclick = startScan;
$("btn-setup-scan").onclick = () => {
  $("bt-wizard").scrollIntoView({ behavior: "smooth" });
  startScan();
};

$("btn-scan-stop").onclick = async () => {
  stopScanPolling();
  try {
    await api("/api/v1/bluetooth/scan", { method: "POST", body: JSON.stringify({ enabled: false }) });
    $("bt-msg").textContent = "Scan gestoppt.";
  } catch (err) {
    $("bt-msg").textContent = `Fehler: ${err.message}`;
  }
};

$("btn-refresh-devs").onclick = refreshDevices;

// Initial boot
api("/api/v1/status").then(renderStatus).catch(() => {});
connectWebSocket();
refreshDevices();
