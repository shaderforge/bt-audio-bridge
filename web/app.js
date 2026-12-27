const $ = (id) => document.getElementById(id);

let currentLocked = false;
let currentQuietActive = false;
let currentFallbackActive = false;
let currentTargetMac = "";
let scanPollTimer = null;
let diagPollTimer = null;
let volDebounce = null;

function relUrl(path) {
  const clean = path.startsWith("/") ? path.slice(1) : path;
  return `./${clean}`;
}

async function api(path, options = {}) {
  const res = await fetch(relUrl(path), {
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

// Tab navigation
document.querySelectorAll(".tab").forEach((btn) => {
  btn.onclick = () => {
    const target = btn.dataset.tab;
    document.querySelectorAll(".tab").forEach((b) => b.classList.toggle("active", b === btn));
    document.querySelectorAll(".tab-panel").forEach((p) =>
      p.classList.toggle("active", p.id === `panel-${target}`)
    );
    if (target === "settings") loadSettings();
    if (target === "diagnostics") {
      refreshDiagnostics();
      startDiagPolling();
    } else {
      stopDiagPolling();
    }
  };
});

function renderStatus(st) {
  currentLocked = !!st.locked;
  currentQuietActive = !!st.quiet_hours_active;
  currentFallbackActive = !!st.fallback_active;
  currentTargetMac = (st.device?.mac || "").toUpperCase();

  $("setup-banner").hidden = st.state !== "UNCONFIGURED";

  const fbBtn = $("btn-fallback");
  if (st.fallback_sink) {
    fbBtn.hidden = false;
    fbBtn.textContent = currentFallbackActive ? "Return to Bluetooth" : "Use Wired Fallback";
  } else {
    fbBtn.hidden = true;
  }

  const badge = $("state-badge");
  badge.textContent = st.state;
  badge.className = `badge ${st.state}`;

  const sigPill = $("signal-pill");
  sigPill.classList.toggle("live", !!st.audio_flowing);
  $("signal-label").textContent = st.audio_flowing ? "Audio Live" : "Idle";

  $("tts-box").hidden = !st.tts_enabled;

  const switcher = $("speaker-switcher");
  const select = $("speaker-select");
  if (st.speakers && st.speakers.length > 1) {
    switcher.hidden = false;
    const optsHtml = st.speakers
      .map(
        (sp) =>
          `<option value="${escapeHtml(sp.id)}" ${sp.id === st.active_speaker_id ? "selected" : ""}>${escapeHtml(sp.name)} (${escapeHtml(sp.mac)})</option>`
      )
      .join("");
    if (select.innerHTML !== optsHtml) {
      select.innerHTML = optsHtml;
    }
  } else {
    switcher.hidden = true;
  }

  $("dev-name").textContent = st.device?.name || (currentTargetMac ? "Unknown" : "Not configured");
  $("dev-mac").textContent = currentTargetMac || "–";
  $("dev-rssi").textContent = st.device?.rssi != null ? `${st.device.rssi} dBm` : "–";
  $("dev-codec").textContent = st.active_codec || "–";
  $("sink-name").textContent = st.active_sink?.name || "Inactive";
  $("active-sources").textContent =
    st.active_sources && st.active_sources.length > 0 ? st.active_sources.join(", ") : "None";
  $("idle-countdown").textContent =
    st.idle_remaining_secs != null ? `${st.idle_remaining_secs}s` : "–";
  $("quiet-status").textContent = currentQuietActive
    ? `Active (Max ${st.effective_max_volume}%${st.night_compressor_active ? " + DRC" : ""})`
    : "Off";

  if (st.volume_percent != null) {
    $("volume-slider").value = st.volume_percent;
    $("volume-val").textContent = currentQuietActive
      ? `${st.volume_percent}% (Cap: ${st.effective_max_volume}%)`
      : `${st.volume_percent}%`;
  }

  $("btn-lock").textContent = currentLocked ? "Release TV Lock" : "Enable TV Lock";
  $("btn-quiet").textContent = currentQuietActive ? "Disable Quiet Hours" : "Enable Quiet Hours";

  if (st.last_track && (st.last_track.artist || st.last_track.title)) {
    $("track-box").hidden = false;
    const parts = [st.last_track.artist, st.last_track.title].filter(Boolean);
    $("track-text").textContent = `${parts.join(" – ")} (${st.last_track.source})`;
  } else {
    $("track-box").hidden = true;
  }

  if (st.last_error) {
    $("error-box").hidden = false;
    $("error-box").textContent = `Last error: ${st.last_error}`;
  } else {
    $("error-box").hidden = true;
  }
}

function connectWebSocket() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  const basePath = location.pathname.replace(/\/$/, "");
  const ws = new WebSocket(`${proto}//${location.host}${basePath}/api/v1/ws`);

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
      tbody.innerHTML = '<tr><td colspan="5" class="muted">No devices found.</td></tr>';
      return;
    }
    tbody.innerHTML = devices
      .map((d) => {
        const isSelected = currentTargetMac && d.mac.toUpperCase() === currentTargetMac;
        const flags =
          [
            isSelected ? "Active Speaker" : null,
            d.connected ? "Connected" : null,
            d.paired ? "Paired" : null,
            d.trusted ? "Trusted" : null,
          ]
            .filter(Boolean)
            .join(", ") || "New";
        const btnLabel = isSelected
          ? "Reconnect"
          : d.paired
            ? "Select Speaker"
            : "Select & Pair";
        return `
          <tr>
            <td>${escapeHtml(d.name || "Unknown")}</td>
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
    $("bt-msg").textContent = `Failed to load devices: ${err.message}`;
  }
}

window.selectDevice = async (mac) => {
  stopScanPolling();
  $("bt-msg").textContent = `Pairing & saving ${mac}...`;
  try {
    await api("/api/v1/bluetooth/select", {
      method: "POST",
      body: JSON.stringify({ mac, auto_connect: true }),
    });
    $("bt-msg").textContent = `${mac} paired, selected, and persisted!`;
    await refreshDevices();
  } catch (err) {
    $("bt-msg").textContent = `Selection failed: ${err.message}`;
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

// Settings tab
async function loadSettings() {
  try {
    const s = await api("/api/v1/settings");
    $("set-idle").value = s.idle_timeout_secs;
    $("set-wake").value = s.wake_settle_ms;
    $("set-max-vol").value = s.max_volume_percent ?? 100;
    $("set-def-vol").value = s.default_volume_percent ?? "";
    $("set-duck-vol").value = s.duck_volume_percent;
    $("set-tts-pad").value = s.tts_wake_padding_ms;
    $("set-fallback-sink").value = s.fallback_sink || "";
    $("set-prewarm").checked = !!s.prewarm_on_session_connect;
    $("set-a2dp").checked = !!s.enforce_a2dp_profile;
    $("set-hw-vol").checked = s.hardware_volume_sync !== false;
    $("set-qh-enabled").checked = !!s.quiet_hours.enabled;
    $("set-qh-start").value = s.quiet_hours.start;
    $("set-qh-end").value = s.quiet_hours.end;
    $("set-qh-max").value = s.quiet_hours.max_volume_percent;
    const ma = s.music_assistant || {};
    $("set-ma-enabled").checked = !!ma.enabled;
    $("set-ma-url").value = ma.url || "http://127.0.0.1:8095";
    $("set-ma-player").value = ma.player_id || "";
    $("set-ma-token").value = ma.token || "";
    $("settings-msg").textContent = "";
  } catch (err) {
    $("settings-msg").textContent = `Failed to load settings: ${err.message}`;
  }
}

$("settings-form").onsubmit = async (e) => {
  e.preventDefault();
  const defVolRaw = $("set-def-vol").value.trim();
  const payload = {
    idle_timeout_secs: Number($("set-idle").value),
    wake_settle_ms: Number($("set-wake").value),
    prewarm_on_session_connect: $("set-prewarm").checked,
    enforce_a2dp_profile: $("set-a2dp").checked,
    default_volume_percent: defVolRaw === "" ? null : Number(defVolRaw),
    max_volume_percent: Number($("set-max-vol").value) || 100,
    hardware_volume_sync: $("set-hw-vol").checked,
    duck_volume_percent: Number($("set-duck-vol").value),
    tts_wake_padding_ms: Number($("set-tts-pad").value),
    fallback_sink: $("set-fallback-sink").value.trim() || null,
    quiet_hours: {
      enabled: $("set-qh-enabled").checked,
      start: $("set-qh-start").value.trim(),
      end: $("set-qh-end").value.trim(),
      max_volume_percent: Number($("set-qh-max").value),
    },
    music_assistant: {
      enabled: $("set-ma-enabled").checked,
      url: $("set-ma-url").value.trim() || "http://127.0.0.1:8095",
      player_id: $("set-ma-player").value.trim(),
      token: $("set-ma-token").value.trim() || null,
    },
  };
  try {
    await api("/api/v1/settings", { method: "POST", body: JSON.stringify(payload) });
    $("settings-msg").textContent = "Settings saved and applied live.";
  } catch (err) {
    $("settings-msg").textContent = `Error: ${err.message}`;
  }
};

$("btn-reload-settings").onclick = loadSettings;

// Diagnostics & logs tab
async function refreshDiagnostics() {
  try {
    const d = await api("/api/v1/diagnostics");
    $("diag-version").textContent = `v${d.version} (${d.adapter})`;
    $("diag-bluez").innerHTML = d.bluez_ok
      ? `<span class="ok-text">OK (${d.known_bt_devices} devices)</span>`
      : `<span class="err-text">Error: ${escapeHtml(d.bluez_error || "unreachable")}</span>`;
    $("diag-pw").innerHTML = d.pipewire_ok
      ? `<span class="ok-text">OK (${d.available_sinks.length} sinks)</span>`
      : `<span class="err-text">Error: ${escapeHtml(d.pipewire_error || "unreachable")}</span>`;

    if (d.btusb_autosuspend_enabled === true) {
      $("diag-autosuspend").innerHTML = `<span class="warn-text">Enabled (not recommended)</span>`;
      $("diag-autosuspend-warn").hidden = false;
    } else if (d.btusb_autosuspend_enabled === false) {
      $("diag-autosuspend").innerHTML = `<span class="ok-text">Disabled (optimal)</span>`;
      $("diag-autosuspend-warn").hidden = true;
    } else {
      $("diag-autosuspend").textContent = "Not readable in container";
      $("diag-autosuspend-warn").hidden = true;
    }

    $("diag-statedir").innerHTML = d.state_dir_writable
      ? `<span class="ok-text">Writable (${escapeHtml(d.state_dir)})</span>`
      : `<span class="err-text">Read-only (${escapeHtml(d.state_dir)})</span>`;
    $("diag-sinks").textContent = d.available_sinks.length ? d.available_sinks.join(", ") : "None";

    const logBox = $("diag-logs");
    if (d.recent_logs && d.recent_logs.length) {
      logBox.textContent = d.recent_logs
        .map((l) => `[${l.timestamp}] ${l.level.padEnd(5)} ${l.target}: ${l.message}`)
        .join("\n");
      logBox.scrollTop = logBox.scrollHeight;
    } else {
      logBox.textContent = "No logs captured yet.";
    }
  } catch (err) {
    $("diag-logs").textContent = `Diagnostics failed: ${err.message}`;
  }
}

function startDiagPolling() {
  stopDiagPolling();
  if ($("diag-autorefresh").checked) {
    diagPollTimer = setInterval(refreshDiagnostics, 3000);
  }
}

function stopDiagPolling() {
  if (diagPollTimer) {
    clearInterval(diagPollTimer);
    diagPollTimer = null;
  }
}

$("diag-autorefresh").onchange = () => {
  if ($("diag-autorefresh").checked) startDiagPolling();
  else stopDiagPolling();
};
$("btn-refresh-diag").onclick = refreshDiagnostics;

function escapeHtml(str) {
  return String(str)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

// Dashboard actions
$("btn-connect").onclick = () => api("/api/v1/connect", { method: "POST" });
$("btn-disconnect").onclick = () => api("/api/v1/disconnect", { method: "POST" });
$("btn-lock").onclick = () =>
  api("/api/v1/lock", { method: "POST", body: JSON.stringify({ locked: !currentLocked }) });
$("btn-quiet").onclick = () =>
  api("/api/v1/quiet-hours", {
    method: "POST",
    body: JSON.stringify({ forced: !currentQuietActive }),
  });
$("btn-fallback").onclick = () =>
  api("/api/v1/fallback", {
    method: "POST",
    body: JSON.stringify({ enabled: !currentFallbackActive }),
  }).catch((err) => {
    $("play-msg").textContent = `Fallback error: ${err.message}`;
  });
$("btn-chime").onclick = async () => {
  $("play-msg").textContent = "Playing test chime...";
  try {
    await api("/api/v1/chime", { method: "POST" });
    $("play-msg").textContent = "Test chime played.";
  } catch (err) {
    $("play-msg").textContent = `Error: ${err.message}`;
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
  $("play-msg").textContent = "Connecting & playing audio...";
  try {
    await api("/api/v1/play", {
      method: "POST",
      body: JSON.stringify({ url, duck_others }),
    });
    $("play-msg").textContent = "Playback finished.";
  } catch (err) {
    $("play-msg").textContent = `Error: ${err.message}`;
  }
};

$("say-form").onsubmit = async (e) => {
  e.preventDefault();
  const text = $("say-text").value.trim();
  if (!text) return;
  $("say-msg").textContent = "Synthesizing & speaking...";
  try {
    await api("/api/v1/say", {
      method: "POST",
      body: JSON.stringify({ text, duck_others: true }),
    });
    $("say-msg").textContent = "Announcement spoken.";
    $("say-text").value = "";
  } catch (err) {
    $("say-msg").textContent = `TTS error: ${err.message}`;
  }
};

$("speaker-select").onchange = async (e) => {
  const id = e.target.value;
  if (!id) return;
  $("bt-msg").textContent = `Switching speaker to ${id}...`;
  try {
    await api("/api/v1/speakers/active", {
      method: "POST",
      body: JSON.stringify({ id, auto_connect: true }),
    });
  } catch (err) {
    $("bt-msg").textContent = `Switch failed: ${err.message}`;
  }
};

async function startScan() {
  $("bt-msg").textContent = "Scanning (updating every 2s)...";
  try {
    await api("/api/v1/bluetooth/scan", { method: "POST", body: JSON.stringify({ enabled: true }) });
    startScanPolling();
    setTimeout(refreshDevices, 1000);
  } catch (err) {
    $("bt-msg").textContent = `Scan error: ${err.message}`;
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
    $("bt-msg").textContent = "Scan stopped.";
  } catch (err) {
    $("bt-msg").textContent = `Error: ${err.message}`;
  }
};

$("btn-refresh-devs").onclick = refreshDevices;

// Initial boot
api("/api/v1/status").then(renderStatus).catch(() => {});
connectWebSocket();
refreshDevices();
