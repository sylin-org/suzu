(() => {
  const hostNameEl = document.getElementById("host-name");
  const connBadge = document.getElementById("conn-badge");
  const quietBtn = document.getElementById("quiet-btn");
  const previewMode = document.getElementById("preview-mode");
  const virtualScreen = document.getElementById("virtual-screen");
  const vSpine = document.getElementById("v-spine");
  const vBody = document.getElementById("v-body");
  const overlayBar = document.getElementById("overlay-bar");
  const metricsGrid = document.getElementById("metrics-grid");
  const devicesList = document.getElementById("devices-list");
  const eventLog = document.getElementById("event-log");
  const cmdReply = document.getElementById("cmd-reply");

  const history = new Map();
  const deviceFeedback = new Map();
  let lastState = null;
  let lastInventory = null;
  let rememberedHost = null;
  let connected = false;

  function esc(val) {
    return String(val ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  previewMode.addEventListener("change", () => {
    virtualScreen.className = `virtual-screen mode-${previewMode.value}`;
    renderVirtual();
  });

  async function sendCmd(lines) {
    try {
      const res = await fetch("/api/v1/cmd", {
        method: "POST",
        headers: { "Content-Type": "text/plain" },
        body: lines,
      });
      const text = (await res.text()).trim();
      cmdReply.textContent = text || (res.ok ? "ok" : "error");
    } catch (err) {
      cmdReply.textContent = `err ${err.message}`;
    }
  }

  quietBtn.addEventListener("click", () => {
    const next = lastState && lastState.quiet ? "off" : "on";
    sendCmd(`quiet ${next}`);
  });

  document.getElementById("evt-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const level = document.getElementById("evt-level").value;
    const key = document.getElementById("evt-key").value.trim();
    const text = document.getElementById("evt-text").value.trim();
    if (!key) return;
    sendCmd(text ? `${level} ${key} ${text}` : `${level} ${key}`);
  });

  document.getElementById("raw-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const input = document.getElementById("raw-cmd");
    if (!input.value.trim()) return;
    sendCmd(input.value.trim());
    input.value = "";
  });

  function pushSample(key, val) {
    const n = Number(val);
    if (!Number.isFinite(n)) return;
    let arr = history.get(key);
    if (!arr) { arr = []; history.set(key, arr); }
    arr.push(Math.max(0, Math.min(100, n)));
    if (arr.length > 60) arr.shift();
  }

  function sparkSvg(values) {
    if (!values || values.length < 2) return "";
    const pts = values.map((v, i) => {
      const x = (i / (values.length - 1)) * 100;
      const y = 22 - (v / 100) * 20;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    }).join(" ");
    return `<svg class="spark" viewBox="0 0 100 24" preserveAspectRatio="none"><polyline fill="none" stroke="#4ecdc4" stroke-width="1.6" points="${pts}"/></svg>`;
  }

  function renderVirtual() {
    if (!connected || !lastState) {
      vSpine.textContent = rememberedHost ? `${rememberedHost} · IDLE` : "SUZU";
      vBody.innerHTML = `<div class="idle-stars">· ✦ • ✧ ·</div>`;
      overlayBar.hidden = true;
      return;
    }
    vSpine.textContent = lastState.host_name || "SUZU";
    if (lastState.overlay) {
      const ov = lastState.overlay;
      vBody.innerHTML = `
        <div class="v-row"><span>${ov.level.toUpperCase()}</span><span>${ov.key}</span></div>
        <div class="v-row"><strong>${ov.text || ov.key}</strong></div>
      `;
      overlayBar.hidden = false;
      overlayBar.className = `overlay-bar ${ov.level}`;
      overlayBar.textContent = `[${ov.level.toUpperCase()}] ${ov.key} ${ov.text}`.trim();
      return;
    }
    overlayBar.hidden = true;
    const rows = ["sys.cpu", "sys.mem", "sys.disk", "sys.gpu"]
      .filter((k) => lastState.metrics[k] !== undefined)
      .slice(0, 3);
    if (!rows.length) {
      vBody.innerHTML = `<div class="idle-stars">· ✦ ·</div>`;
      return;
    }
    vBody.innerHTML = rows.map((k) => {
      const label = k.replace("sys.", "").toUpperCase();
      return `<div class="v-row"><span>${label}</span><strong>${lastState.metrics[k]}%</strong></div>`;
    }).join("");
  }

  function renderMetrics() {
    if (!lastState) return;
    const entries = Object.entries(lastState.metrics)
      .filter(([k]) => !k.startsWith("cfg.") && k !== "host.name" && !k.startsWith("@"));
    if (!entries.length) {
      metricsGrid.innerHTML = `<div class="muted">No metrics yet</div>`;
      return;
    }
    metricsGrid.innerHTML = entries.map(([k, v]) => {
      const num = Number(v);
      const isPct = k.startsWith("sys.") && Number.isFinite(num);
      return `<div class="metric-box">
        <div class="metric-label">${k}</div>
        <div class="metric-val">${isPct ? `${v}%` : v}</div>
        ${isPct ? `<div class="metric-bar"><div style="width:${Math.min(100, Math.max(0, num))}%"></div></div>${sparkSvg(history.get(k))}` : ""}
      </div>`;
    }).join("");
  }

  function deviceCfg(id, key, fallback) {
    const val = lastState?.metrics?.[`@${id}/cfg.${key}`];
    return val !== undefined ? val : fallback;
  }

  function renderFeedbackHtml(target) {
    const fb = deviceFeedback.get(target);
    if (!fb || !fb.text) return "";
    const cls = fb.kind === "ok" ? "ok" : fb.kind === "err" ? "err" : "";
    return `<div class="device-status ${cls}" data-status-for="${esc(target)}">${esc(fb.text)}</div>`;
  }

  function setDeviceFeedback(target, text, kind, busy) {
    deviceFeedback.set(target, { text, kind, busy: Boolean(busy) });
    if (lastInventory) {
      // Update feedback line and flash button disabled state in-place if present to avoid
      // interrupting an active slider drag or select menu.
      const item = Array.from(devicesList.querySelectorAll(".device-item"))
        .find((el) => el.dataset.target === target);
      if (item) {
        const flashBtn = item.querySelector('[data-action="flash-device"], [data-action="flash-port"]');
        if (flashBtn) flashBtn.disabled = Boolean(busy);
        let statusEl = item.querySelector(".device-status");
        if (!statusEl) {
          statusEl = document.createElement("div");
          item.appendChild(statusEl);
        }
        statusEl.className = `device-status ${kind === "ok" ? "ok" : kind === "err" ? "err" : ""}`;
        statusEl.textContent = text;
        return;
      }
      renderDevices(lastInventory);
    }
  }

  async function postDeviceConfig(id, patch, statusMsg) {
    try {
      const res = await fetch(`/api/v1/devices/${encodeURIComponent(id)}/config`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(patch),
      });
      const text = (await res.text()).trim();
      setDeviceFeedback(id, res.ok ? statusMsg : (text || "config failed"), res.ok ? "ok" : "err", false);
    } catch (err) {
      setDeviceFeedback(id, `err ${err.message}`, "err", false);
    }
  }

  async function flashTarget(target, needsConfirm, matchingBoards) {
    if (needsConfirm) {
      const hint = matchingBoards ? ` (${matchingBoards})` : "";
      const ok = window.confirm(
        `Flash Suzu firmware onto ${target}${hint}?\n\nOnly proceed if this is a supported Suzu USB display.`
      );
      if (!ok) return;
    }
    setDeviceFeedback(target, "Flashing…", "pending", true);
    try {
      const res = await fetch(`/api/v1/devices/${encodeURIComponent(target)}/flash`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: "{}",
      });
      const text = (await res.text()).trim();
      setDeviceFeedback(
        target,
        text || (res.ok ? "Flashed" : "Flash failed"),
        res.ok ? "ok" : "err",
        false
      );
    } catch (err) {
      setDeviceFeedback(target, `err ${err.message}`, "err", false);
    }
  }

  function syncDeviceControlsFromState() {
    if (!lastState) return;
    devicesList.querySelectorAll(".device-item[data-device-id]").forEach((item) => {
      const id = item.dataset.deviceId;
      const rotSel = item.querySelector('[data-action="rotation"]');
      if (rotSel && document.activeElement !== rotSel) {
        const rot = String(deviceCfg(id, "rotation", "0"));
        if (["0", "90", "180", "270"].includes(rot)) rotSel.value = rot;
      }
      const brightEl = item.querySelector('[data-action="brightness"]');
      const brightVal = item.querySelector(".brightness-val");
      if (brightEl && document.activeElement !== brightEl) {
        const b = Math.min(100, Math.max(0, Number(deviceCfg(id, "brightness", "100")) || 0));
        brightEl.value = String(b);
        if (brightVal) brightVal.textContent = `${b}%`;
      }
      const quietToggle = item.querySelector('[data-action="quiet"]');
      if (quietToggle) {
        const q = deviceCfg(id, "quiet", "0") === "1";
        quietToggle.dataset.quiet = q ? "1" : "0";
        quietToggle.textContent = `Quiet: ${q ? "On" : "Off"}`;
        quietToggle.classList.toggle("is-active", q);
        quietToggle.setAttribute("aria-pressed", q ? "true" : "false");
      }
    });
  }

  function renderDevices(inv) {
    lastInventory = inv;
    const parts = [];
    for (const d of inv.devices || []) {
      const fb = deviceFeedback.get(d.id);
      const isBusy = Boolean(fb && fb.busy);
      if (d.kind === "serial") {
        const rot = String(deviceCfg(d.id, "rotation", "0"));
        const brightRaw = Number(deviceCfg(d.id, "brightness", "100"));
        const bright = Number.isFinite(brightRaw) ? Math.min(100, Math.max(0, brightRaw)) : 100;
        const quietOn = deviceCfg(d.id, "quiet", "0") === "1";
        const updBadge = d.update_available
          ? `<span class="badge update">Update ${esc(d.update_available)}</span>`
          : "";
        const flashCls = d.update_available ? "update-btn btn-sm" : "ghost-btn btn-sm";
        const flashLabel = d.update_available ? "Update" : "Flash";
        parts.push(`<div class="item device-item" data-target="${esc(d.id)}" data-device-id="${esc(d.id)}">
          <div class="device-head">
            <div class="device-meta">
              <strong>${esc(d.id)}</strong>
              <span class="muted">${esc(d.board)} · ${esc(d.fw_version)} · ${esc(d.endpoint)}</span>
              ${updBadge}
            </div>
            <button class="ghost-btn btn-sm" type="button" data-action="identify" data-id="${esc(d.id)}">Identify</button>
          </div>
          <div class="device-controls">
            <label class="ctrl-group">
              <span>Rot</span>
              <select aria-label="Rotation for ${esc(d.id)}" data-action="rotation" data-id="${esc(d.id)}">
                <option value="0"${rot === "0" ? " selected" : ""}>0°</option>
                <option value="90"${rot === "90" ? " selected" : ""}>90°</option>
                <option value="180"${rot === "180" ? " selected" : ""}>180°</option>
                <option value="270"${rot === "270" ? " selected" : ""}>270°</option>
              </select>
            </label>
            <label class="ctrl-group">
              <span>Bright</span>
              <input type="range" min="0" max="100" step="1" value="${bright}" aria-label="Brightness for ${esc(d.id)}" data-action="brightness" data-id="${esc(d.id)}">
              <span class="brightness-val">${bright}%</span>
            </label>
            <button class="ghost-btn btn-sm${quietOn ? " is-active" : ""}" type="button" data-action="quiet" data-id="${esc(d.id)}" data-quiet="${quietOn ? "1" : "0"}" aria-pressed="${quietOn ? "true" : "false"}">Quiet: ${quietOn ? "On" : "Off"}</button>
            <button class="${flashCls}" type="button" data-action="flash-device" data-id="${esc(d.id)}"${isBusy ? " disabled" : ""}>${flashLabel}</button>
          </div>
          ${renderFeedbackHtml(d.id)}
        </div>`);
      } else {
        parts.push(`<div class="item">
          <div><strong>${esc(d.id)}</strong> <span class="muted">${esc(d.board)} · ${esc(d.kind)} · ${esc(d.fw_version)}</span></div>
          <span class="muted">${esc(d.endpoint)}</span>
        </div>`);
      }
    }
    for (const p of inv.ports || []) {
      const fb = deviceFeedback.get(p.port);
      const isBusy = Boolean(fb && fb.busy);
      const boards = (p.matching_boards || []).join(", ");
      const meta = [p.vid_pid, p.detail || boards].filter(Boolean).join(" · ");
      const statusCls = `status-${String(p.status || "ignored").toLowerCase()}`;
      const flashBtn = p.status === "candidate"
        ? `<button class="ghost-btn btn-sm" type="button" data-action="flash-port" data-port="${esc(p.port)}" data-boards="${esc(boards)}"${isBusy ? " disabled" : ""}>Flash</button>`
        : "";
      parts.push(`<div class="item device-item" data-target="${esc(p.port)}">
        <div class="device-head">
          <div class="device-meta">
            <strong>${esc(p.port)}</strong>
            <span class="badge ${esc(statusCls)}">${esc(p.status)}</span>
            ${meta ? `<span class="muted">${esc(meta)}</span>` : ""}
          </div>
          ${flashBtn}
        </div>
        ${renderFeedbackHtml(p.port)}
      </div>`);
    }
    devicesList.innerHTML = parts.length ? parts.join("") : `<div class="muted">No hardware devices connected</div>`;

    devicesList.querySelectorAll('[data-action="identify"]').forEach((btn) => {
      btn.addEventListener("click", async () => {
        const id = btn.dataset.id;
        try {
          const res = await fetch(`/api/v1/devices/${encodeURIComponent(id)}/identify`, { method: "POST" });
          const text = (await res.text()).trim();
          setDeviceFeedback(id, res.ok ? "Identify sent" : (text || "identify failed"), res.ok ? "ok" : "err", false);
        } catch (err) {
          setDeviceFeedback(id, `err ${err.message}`, "err", false);
        }
      });
    });

    devicesList.querySelectorAll('[data-action="rotation"]').forEach((sel) => {
      sel.addEventListener("change", () => {
        const id = sel.dataset.id;
        const rot = Number(sel.value);
        postDeviceConfig(id, { rotation: rot }, `Rotation -> ${rot}°`);
      });
    });

    devicesList.querySelectorAll('[data-action="brightness"]').forEach((range) => {
      const label = range.parentElement.querySelector(".brightness-val");
      range.addEventListener("input", () => {
        if (label) label.textContent = `${range.value}%`;
      });
      range.addEventListener("change", () => {
        const id = range.dataset.id;
        const b = Number(range.value);
        postDeviceConfig(id, { brightness: b }, `Brightness -> ${b}%`);
      });
    });

    devicesList.querySelectorAll('[data-action="quiet"]').forEach((btn) => {
      btn.addEventListener("click", () => {
        const id = btn.dataset.id;
        const nextQuiet = btn.dataset.quiet !== "1";
        postDeviceConfig(id, { quiet: nextQuiet }, `Quiet -> ${nextQuiet ? "On" : "Off"}`);
      });
    });

    devicesList.querySelectorAll('[data-action="flash-device"]').forEach((btn) => {
      btn.addEventListener("click", () => flashTarget(btn.dataset.id, false, ""));
    });

    devicesList.querySelectorAll('[data-action="flash-port"]').forEach((btn) => {
      btn.addEventListener("click", () => flashTarget(btn.dataset.port, true, btn.dataset.boards || ""));
    });
  }

  function renderLog(entries) {
    if (!entries || !entries.length) {
      eventLog.innerHTML = `<div class="muted">No recent events</div>`;
      return;
    }
    eventLog.innerHTML = [...entries].reverse().map((e) =>
      `<div class="log-row"><span class="lvl-${e.level}">${e.level.toUpperCase()}</span><span>${e.key}</span><span class="muted">${e.text}</span></div>`
    ).join("");
  }

  function connect() {
    const es = new EventSource("/api/v1/events?client=web");
    es.addEventListener("state", (ev) => {
      connected = true;
      lastState = JSON.parse(ev.data);
      if (lastState.host_name) rememberedHost = lastState.host_name;
      hostNameEl.textContent = lastState.host_name;
      connBadge.textContent = "Live";
      connBadge.className = "badge live";
      quietBtn.textContent = `Quiet: ${lastState.quiet ? "On" : "Off"}`;
      for (const k of ["sys.cpu", "sys.mem", "sys.disk", "sys.gpu"]) {
        if (lastState.metrics[k] !== undefined) pushSample(k, lastState.metrics[k]);
      }
      renderVirtual();
      renderMetrics();
      syncDeviceControlsFromState();
    });
    es.addEventListener("log", (ev) => renderLog(JSON.parse(ev.data)));
    es.addEventListener("devices", (ev) => renderDevices(JSON.parse(ev.data)));
    es.addEventListener("bye", () => {
      connected = false;
      connBadge.textContent = "Idle";
      connBadge.className = "badge idle";
      renderVirtual();
    });
    es.onerror = () => {
      connected = false;
      connBadge.textContent = "Idle";
      connBadge.className = "badge idle";
      renderVirtual();
    };
  }

  connect();
})();
