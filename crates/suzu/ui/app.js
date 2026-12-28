(() => {
  const $ = (id) => document.getElementById(id);

  const state = {
    view: "glance",
    settingsSection: "screen",
    previewFace: "slate",
    connected: false,
    rememberedHost: null,
    snapshot: null,
    inventory: { devices: [], ports: [] },
    log: [],
    info: null,
    history: new Map(),
    selectedDisplayKey: null,
    boardsExpanded: false,
    displayFilter: "",
    feedback: new Map(),
    pendingFlash: null,
  };

  function esc(val) {
    return String(val ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  let toastTimer = null;
  function showToast(text) {
    const el = $("toast");
    el.textContent = text;
    el.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { el.hidden = true; }, 2800);
  }

  async function copyText(text, label) {
    try {
      await navigator.clipboard.writeText(text);
      showToast(label || "Copied to clipboard");
    } catch {
      showToast("Could not access clipboard");
    }
  }

  function relAge(unixMs) {
    if (!unixMs) return "";
    const diff = Math.max(0, Math.floor((Date.now() - unixMs) / 1000));
    if (diff < 60) return `${diff}s`;
    if (diff < 3600) return `${Math.floor(diff / 60)}m`;
    if (diff < 86400) return `${Math.floor(diff / 3600)}h`;
    return `${Math.floor(diff / 86400)}d`;
  }

  function deviceCfg(id, key, fallback) {
    const val = state.snapshot?.metrics?.[`@${id}/cfg.${key}`];
    return val ?? state.snapshot?.metrics?.[`cfg.${key}`] ?? fallback;
  }

  function defaultBrightness(board) {
    return { "esp8266-oled": 178, "esp32-tdisplay": 191, "rp2040-matrix": 76 }[board] ?? 255;
  }

  function quietPreference(id) {
    return state.snapshot?.metrics?.[`@${id}/cfg.quiet`] ?? "inherit";
  }

  // ----------------------- screen preferences -----------------------
  const PREFS_KEY = "suzu.ui.prefs.v1";
  const prefs = (() => {
    try {
      return Object.assign(
        { density: "comfortable", text: "standard", motion: "system" },
        JSON.parse(localStorage.getItem(PREFS_KEY) || "{}")
      );
    } catch {
      return { density: "comfortable", text: "standard", motion: "system" };
    }
  })();

  function applyPrefs() {
    document.body.classList.toggle("density-compact", prefs.density === "compact");
    document.body.classList.toggle("text-large", prefs.text === "large");
    document.body.classList.toggle("motion-reduced", prefs.motion === "reduced");
    document.querySelectorAll("[data-pref]").forEach((btn) => {
      const chosen = prefs[btn.dataset.pref] === btn.dataset.value;
      btn.classList.toggle("chosen", chosen);
      btn.setAttribute("aria-pressed", chosen ? "true" : "false");
    });
    const dWord = prefs.density === "compact" ? "Compact" : "Comfortable";
    const tWord = prefs.text === "large" ? "large text" : "standard text";
    const mWord = prefs.motion === "reduced" ? "reduced motion" : "motion follows the system";
    $("rail-screen-state").textContent = `${dWord}, ${tWord}, ${mWord}`;
  }

  document.querySelectorAll("[data-pref]").forEach((btn) => {
    btn.addEventListener("click", () => {
      prefs[btn.dataset.pref] = btn.dataset.value;
      try { localStorage.setItem(PREFS_KEY, JSON.stringify(prefs)); } catch {}
      applyPrefs();
    });
  });
  applyPrefs();

  // --------------------------- navigation ---------------------------
  function navigate(view) {
    state.view = view;
    document.querySelectorAll(".tab[data-view]").forEach((t) => {
      const active = t.dataset.view === view;
      t.classList.toggle("active", active);
      if (active) t.setAttribute("aria-current", "page");
      else t.removeAttribute("aria-current");
    });
    document.querySelectorAll("section.view[data-page]").forEach((s) => {
      s.classList.toggle("active", s.dataset.page === view);
    });
    if (view === "displays") renderDisplays();
    if (view === "status") renderStatus();
    if (view === "settings") renderSettings();
    if (view === "about") renderAbout();
  }

  document.querySelectorAll(".tab[data-view]").forEach((tab) => {
    tab.addEventListener("click", () => navigate(tab.dataset.view));
  });

  document.querySelectorAll("[data-settings-section]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.settingsSection = btn.dataset.settingsSection;
      document.querySelectorAll("[data-settings-section]").forEach((b) => {
        const active = b.dataset.settingsSection === state.settingsSection;
        b.classList.toggle("active", active);
        if (active) b.setAttribute("aria-current", "true");
        else b.removeAttribute("aria-current");
      });
      document.querySelectorAll(".settings-section[data-section]").forEach((sec) => {
        sec.hidden = sec.dataset.section !== state.settingsSection;
      });
    });
  });

  // ------------------------- holographic card -----------------------
  function armHoloCard() {
    const card = $("about-card");
    if (!card) return;
    card.addEventListener("pointermove", (ev) => {
      const box = card.getBoundingClientRect();
      const x = ((ev.clientX - box.left) / box.width) * 100;
      const y = ((ev.clientY - box.top) / box.height) * 100;
      card.style.setProperty("--mx", `${x.toFixed(1)}%`);
      card.style.setProperty("--my", `${y.toFixed(1)}%`);
      card.style.setProperty("--gx", `${((50 - x) / 6).toFixed(1)}px`);
      card.style.setProperty("--gy", `${((50 - y) / 6).toFixed(1)}px`);
      card.style.setProperty("--holo", "1");
    });
    card.addEventListener("pointerleave", () => {
      card.style.setProperty("--holo", "0");
    });
  }
  armHoloCard();

  // ------------------- native dialog light-dismiss ------------------
  if (!("closedBy" in HTMLDialogElement.prototype)) {
    const outside = (e, dlg) => {
      const r = dlg.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    document.querySelectorAll('dialog[closedby="any"]').forEach((dlg) => {
      let downOut = false;
      dlg.addEventListener("pointerdown", (e) => { downOut = outside(e, dlg); });
      dlg.addEventListener("pointerup", (e) => { if (downOut && outside(e, dlg)) dlg.close(); });
    });
  }

  // -------------------------- top ribbon ----------------------------
  function noDisplaysMessage() {
    if (!state.connected) return "Waiting for fresh device inventory";
    return state.info?.serial_enabled === false
      ? "Serial disabled · browser and Pulse available"
      : "No USB displays detected";
  }

  function serialDevices() {
    return (state.inventory.devices || []).filter((d) => d.kind === "serial");
  }

  function renderTopRibbon() {
    const snap = state.snapshot;
    const hw = serialDevices();
    const ports = state.inventory.ports || [];
    const updating = ports.some((p) => p.status === "updating");
    const hasOverlay = Boolean(snap && snap.overlay);
    const quiet = Boolean(snap && snap.quiet);

    document.body.classList.remove("runtime-ready", "runtime-active", "runtime-quiet", "runtime-attention", "runtime-offline");
    let word = "Connecting";
    if (!state.connected) {
      document.body.classList.add("runtime-offline");
      word = state.rememberedHost ? "Reconnecting" : "Connecting";
    } else if (snap?.overlay?.level === "error") {
      document.body.classList.add("runtime-attention");
      word = "Alert";
    } else if (updating) {
      document.body.classList.add("runtime-active");
      word = "Updating";
    } else if (hasOverlay) {
      document.body.classList.add("runtime-active");
      word = "Ringing";
    } else if (quiet) {
      document.body.classList.add("runtime-quiet");
      word = "Quiet";
    } else {
      document.body.classList.add("runtime-ready");
      word = "Ready";
    }
    $("state-word").textContent = word;

    const metricCount = snap
      ? Object.keys(snap.metrics || {}).filter((k) => !k.startsWith("cfg.") && k !== "host.name" && k !== "sys.hot" && !k.startsWith("@")).length
      : 0;
    const host = snap?.host_name || state.rememberedHost || "—";
    const facts = [
      `<b>${hw.length}</b> ${hw.length === 1 ? "display" : "displays"}`,
      `<b>${metricCount}</b> ${metricCount === 1 ? "metric" : "metrics"}`,
      `<b>${state.log.length}</b> recorded`,
      esc(host),
    ];
    $("state-facts").innerHTML = facts
      .map((f, i) => `<span class="fact">${i > 0 ? " · " : ""}${f}</span>`)
      .join("");

    const qBtn = $("quiet-toggle");
    qBtn.disabled = !state.connected;
    qBtn.setAttribute("aria-pressed", quiet ? "true" : "false");
    $("quiet-label").textContent = quiet ? "Resume bright" : "Quiet mode";
  }

  // ------------------------- at a glance ----------------------------
  function pushSample(key, val) {
    const n = Number(val);
    if (!Number.isFinite(n)) return;
    let arr = state.history.get(key);
    if (!arr) { arr = []; state.history.set(key, arr); }
    arr.push(Math.max(0, Math.min(100, n)));
    if (arr.length > 60) arr.shift();
  }

  function sparkSvg(values, stroke) {
    if (!values || values.length < 2) return "";
    const pts = values.map((v, i) => {
      const x = (i / (values.length - 1)) * 100;
      const y = 20 - (v / 100) * 18;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    }).join(" ");
    return `<svg class="spark" viewBox="0 0 100 22" preserveAspectRatio="none"><polyline fill="none" stroke="${stroke}" stroke-width="1.5" points="${pts}"/></svg>`;
  }

  function pctClass(n) {
    if (n >= 90) return "crit";
    if (n >= 75) return "warn";
    return "";
  }

  function renderGlanceShelf() {
    const snap = state.snapshot;
    const hw = serialDevices();
    const ports = (state.inventory.ports || []).filter((p) => p.status !== "live");
    $("glance-host-dot").className = `dot ${state.connected ? "on" : ""}`;
    $("glance-host-label").textContent = snap?.host_name || state.rememberedHost || "connecting";
    $("glance-dev-dot").className = `dot ${hw.length ? "live" : ""}`;
    $("glance-dev-label").textContent = `${hw.length} ${hw.length === 1 ? "display" : "displays"}`;

    const chips = [];
    for (const d of hw) {
      chips.push(`<button class="chip" type="button" data-jump-display="dev:${esc(d.id)}"><span class="dot on"></span>${esc(d.id)} <small>${esc(d.board)} ${esc(d.fw_version)}</small></button>`);
    }
    for (const p of ports) {
      chips.push(`<button class="chip" type="button" data-jump-display="port:${esc(p.port)}"><span class="dot warn"></span>${esc(p.port)} <small>${esc(p.status)}</small></button>`);
    }
    if (!chips.length) {
      chips.push(`<span class="chip"><span class="dot"></span>${noDisplaysMessage()}</span>`);
    }
    $("glance-shelves").innerHTML = chips.join("");
    $("glance-shelves").querySelectorAll("[data-jump-display]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.selectedDisplayKey = btn.dataset.jumpDisplay;
        navigate("displays");
      });
    });
  }

  const BADGE_CATALOG = [
    {
      name: "lock",
      color: "#38d4e8",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M8 1a3.5 3.5 0 0 0-3.5 3.5V7A1.5 1.5 0 0 0 3 8.5v5A1.5 1.5 0 0 0 4.5 15h7a1.5 1.5 0 0 0 1.5-1.5v-5A1.5 1.5 0 0 0 11.5 7V4.5A3.5 3.5 0 0 0 8 1Zm2 6V4.5a2 2 0 1 0-4 0V7h4Z" clip-rule="evenodd"/></svg>`,
    },
    {
      name: "alert",
      color: "#ffa830",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M6.701 2.25c.577-1 2.02-1 2.598 0l5.196 9a1.5 1.5 0 0 1-1.299 2.25H2.804a1.5 1.5 0 0 1-1.3-2.25l5.197-9ZM8 4a.75.75 0 0 1 .75.75v3a.75.75 0 1 1-1.5 0v-3A.75.75 0 0 1 8 4Zm0 8a1 1 0 1 0 0-2 1 1 0 0 0 0 2Z" clip-rule="evenodd"/></svg>`,
    },
    {
      name: "bell",
      color: "#f8d458",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M12 5a4 4 0 0 0-8 0v2.379a1.5 1.5 0 0 1-.44 1.06L2.294 9.707a1 1 0 0 0-.293.707V11a1 1 0 0 0 1 1h2a3 3 0 1 0 6 0h2a1 1 0 0 0 1-1v-.586a1 1 0 0 0-.293-.707L12.44 8.44A1.5 1.5 0 0 1 12 7.38V5Zm-5.5 7a1.5 1.5 0 0 0 3 0h-3Z" clip-rule="evenodd"/></svg>`,
    },
    {
      name: "sync",
      color: "#58a8ff",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M13.836 2.477a.75.75 0 0 1 .75.75v3.182a.75.75 0 0 1-.75.75h-3.182a.75.75 0 0 1 0-1.5h1.37l-.84-.841a4.5 4.5 0 0 0-7.08.932.75.75 0 0 1-1.3-.75 6 6 0 0 1 9.44-1.242l.842.84V3.227a.75.75 0 0 1 .75-.75Zm-.911 7.5A.75.75 0 0 1 13.199 11a6 6 0 0 1-9.44 1.241l-.84-.84v1.371a.75.75 0 0 1-1.5 0V9.591a.75.75 0 0 1 .75-.75H5.35a.75.75 0 0 1 0 1.5H3.98l.841.841a4.5 4.5 0 0 0 7.08-.932.75.75 0 0 1 1.025-.273Z" clip-rule="evenodd"/></svg>`,
    },
    {
      name: "eye",
      color: "#b888ff",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M8 9.5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3Z"/><path fill-rule="evenodd" d="M1.38 8.28a.87.87 0 0 1 0-.566 7.003 7.003 0 0 1 13.238.006.87.87 0 0 1 0 .566A7.003 7.003 0 0 1 1.379 8.28ZM11 8a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z" clip-rule="evenodd"/></svg>`,
    },
    {
      name: "bolt",
      color: "#ffe048",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M9.58 1.077a.75.75 0 0 1 .405.82L9.165 6h4.085a.75.75 0 0 1 .567 1.241l-6.5 7.5a.75.75 0 0 1-1.302-.638L6.835 10H2.75a.75.75 0 0 1-.567-1.241l6.5-7.5a.75.75 0 0 1 .897-.182Z" clip-rule="evenodd"/></svg>`,
    },
    {
      name: "heart",
      color: "#ff5878",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M2 6.342a3.375 3.375 0 0 1 6-2.088 3.375 3.375 0 0 1 5.997 2.26c-.063 2.134-1.618 3.76-2.955 4.784a14.437 14.437 0 0 1-2.676 1.61c-.02.01-.038.017-.05.022l-.014.006-.004.002h-.002a.75.75 0 0 1-.592.001h-.002l-.004-.003-.015-.006a5.528 5.528 0 0 1-.232-.107 14.395 14.395 0 0 1-2.535-1.557C3.564 10.22 1.999 8.558 1.999 6.38L2 6.342Z"/></svg>`,
    },
    {
      name: "wrench",
      color: "#b8c8d8",
      svg: `<svg viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path fill-rule="evenodd" d="M11.5 8a3.5 3.5 0 0 0 3.362-4.476c-.094-.325-.497-.39-.736-.15L12.099 5.4a.48.48 0 0 1-.653.033 8.554 8.554 0 0 1-.879-.879.48.48 0 0 1 .033-.653l2.027-2.028c.24-.239.175-.642-.15-.736a3.502 3.502 0 0 0-4.476 3.427c.018.99-.133 2.093-.914 2.7l-5.31 4.13a2.015 2.015 0 1 0 2.828 2.827l4.13-5.309c.607-.78 1.71-.932 2.7-.914L11.5 8ZM3 13.75a.75.75 0 1 0 0-1.5.75.75 0 0 0 0 1.5Z" clip-rule="evenodd"/></svg>`,
    },
  ];
  const BADGE_BY_NAME = new Map(BADGE_CATALOG.map((b) => [b.name, b]));

  function activeBadges(snap) {
    if (!snap) return [];
    if (Array.isArray(snap.badges) && snap.badges.length) {
      return snap.badges
        .filter((b) => BADGE_BY_NAME.has(b.name))
        .map((b) => ({ name: b.name, remaining_ms: b.remaining_ms || 0 }));
    }
    const raw = snap.metrics?.["badge.active"];
    if (!raw) return [];
    return String(raw)
      .split(",")
      .map((s) => s.trim().toLowerCase())
      .filter((n) => BADGE_BY_NAME.has(n))
      .map((name) => ({ name, remaining_ms: 0 }));
  }

  function formatBadgeRemaining(ms) {
    const secs = Math.max(1, Math.ceil((ms || 0) / 1000));
    return secs >= 60 ? `${Math.floor(secs / 60)}m${String(secs % 60).padStart(2, "0")}s` : `${secs}s`;
  }

  function hotMetricsSet(snap) {
    const raw = snap?.metrics?.["sys.hot"];
    const out = new Set();
    if (!raw) return out;
    for (const tok of String(raw).split(",")) {
      const clean = tok.trim().toLowerCase();
      if (clean) out.add(clean);
    }
    return out;
  }

  function activeProgress(snap) {
    if (!snap) return null;
    if (snap.activity) return snap.activity;
    const m = snap.metrics || {};
    const structured = m["progress.label"] || m["progress.id"] || m["progress.state"] || m["progress.pct"];
    const legacy = structured ? null : Object.keys(m).sort().find(k => k.startsWith("progress.") && k !== "progress.count" && m[k]);
    if (!structured && !legacy) return null;
    const raw = String(legacy ? m[legacy] : (m["progress.pct"] ?? "")).replace(/^ +| +$/g, "");
    const number = /^(\d+)(?:\.(\d+))?%?$/.exec(raw);
    const pct = number ? Math.min(100, Number(number[1]) + (Number(number[2]?.[0]) >= 5 ? 1 : 0)) : null;
    const name = legacy?.slice("progress.".length);
    const label = legacy
      ? (pct === null ? m[legacy] : (!name || name === "value" ? "PROGRESS" : name))
      : (m["progress.label"] || m["progress.id"] || "TASK");
    return {
      id: m["progress.id"] || "progress",
      state: ["waiting", "WAIT"].includes(m["progress.state"]) ? "waiting" : "running",
      label,
      pct,
      active_count: Number(m["progress.count"]) || 1,
    };
  }

  function renderVirtualBadgesHtml(badges, isSlate) {
    if (!badges.length) return "";
    const maxVis = isSlate ? 3 : 4;
    const step = badges.length > maxVis ? Math.floor(Date.now() / 3200) % badges.length : 0;
    const visCount = Math.min(badges.length, maxVis);
    const icons = [];
    for (let i = 0; i < visCount; i++) {
      const b = badges[(step + i) % badges.length];
      const def = BADGE_BY_NAME.get(b.name);
      if (!def) continue;
      const col = isSlate ? "#fbbf24" : def.color;
      icons.push(`<span class="vbar-icon" title="${esc(b.name)}" style="color:${col}">${def.svg}</span>`);
    }
    return `<span class="vbar-badges" aria-label="Active badges">${icons.join("")}</span>`;
  }

  function renderVirtualHeader(vbar, snap, prog) {
    vbar.className = "vscreen-bar";
    vbar.style.removeProperty("--prog-pct");
    const badges = snap.overlay ? [] : activeBadges(snap);
    const isSlate = state.previewFace === "slate";
    const badgesHtml = renderVirtualBadgesHtml(badges, isSlate);

    if (!prog || snap.overlay) {
      const host = (snap.host_name || "SUZU") + (snap.quiet ? "  · QUIET" : "");
      if (badgesHtml) {
        vbar.innerHTML = `<span class="vbar-main"><span class="vbar-label">${esc(host)}</span></span>${badgesHtml}`;
      } else {
        vbar.textContent = host;
      }
      return;
    }

    const waiting = String(prog.state).toLowerCase() === "waiting";
    const pct = prog.pct !== null && prog.pct !== undefined
      ? Math.min(100, Math.max(0, Number(prog.pct)))
      : null;
    const host = snap.host_name || "SUZU";
    const showProgText = (Math.floor(Date.now() / 3500) % 2) === 1;
    const rightBadge = pct !== null ? `${pct}%` : (waiting ? "WAIT" : (snap.quiet ? "QUIET" : ""));
    const leftText = showProgText
      ? (waiting && isSlate ? `WAIT ${prog.label}` : prog.label)
      : host;
    const slateText = showProgText && pct !== null ? `${leftText} ${pct}%` : leftText;

    vbar.classList.add("has-prog", waiting ? "is-waiting" : "is-running");
    if (pct !== null) {
      vbar.classList.add("is-det");
      vbar.style.setProperty("--prog-pct", `${pct}%`);
    } else {
      vbar.classList.add("is-indet");
    }

    if (isSlate) {
      vbar.innerHTML = `<span class="vbar-main"><span class="vbar-fill" aria-hidden="true"></span><span class="vbar-text">${esc(slateText)}</span></span>${badgesHtml}`;
    } else {
      vbar.innerHTML = `<span class="vbar-fill" aria-hidden="true"></span><span class="vbar-label">${esc(leftText)}</span>${badgesHtml}${rightBadge ? `<span class="vbar-badge">${esc(rightBadge)}</span>` : ""}`;
    }
  }

  // Advance virtual header alternation (hostname/progress) and badge carousel cleanly.
  setInterval(() => {
    if (state.connected && state.snapshot && !state.snapshot.overlay) {
      const prog = activeProgress(state.snapshot);
      const badges = activeBadges(state.snapshot);
      if (prog || badges.length > 3) {
        renderVirtualHeader($("v-bar"), state.snapshot, prog);
      }
    }
  }, 1600);

  function renderVirtualScreen() {
    const vscreen = $("vscreen");
    const vbar = $("v-bar");
    const vbody = $("v-body");
    vscreen.className = `vscreen mode-${state.previewFace}`;

    if (!state.connected || !state.snapshot) {
      vbar.className = "vscreen-bar";
      vbar.style.removeProperty("--prog-pct");
      vbar.textContent = state.rememberedHost ? `${state.rememberedHost} · IDLE` : "SUZU";
      vbody.innerHTML = `<div class="v-idle">· ✦ • ✧ ·</div>`;
      return;
    }

    const snap = state.snapshot;
    const prog = activeProgress(snap);
    vscreen.classList.toggle("is-quiet", Boolean(snap.quiet));
    renderVirtualHeader(vbar, snap, prog);

    if (snap.overlay) {
      const ov = snap.overlay;
      vbody.innerHTML = `
        <div class="v-ov-badge row-lvl lvl-${esc(ov.level)}">${esc(ov.level)} · ${esc(ov.key)}</div>
        <div class="v-ov-text">${esc(ov.text || ov.key)}</div>
      `;
      return;
    }

    const hotSet = hotMetricsSet(snap);
    const items = [
      ["sys.cpu", "CPU"],
      ["sys.mem", "MEM"],
      ["sys.disk", "DISK"],
      ["sys.gpu", "GPU"],
    ]
      .filter(([k]) => snap.metrics[k] !== undefined)
      .map(([k, label]) => ({
        key: k,
        label,
        raw: snap.metrics[k],
        num: Number(snap.metrics[k]),
        hot: hotSet.has(k.slice(4)),
      }));

    if (!items.length) {
      vbody.innerHTML = `<div class="v-idle">· ✦ ·</div>`;
      return;
    }

    if (state.previewFace === "slate") {
      vbody.innerHTML = items.map((m) =>
        `<div class="v-row${m.hot ? " is-hot" : ""}"><span>${m.label}</span><strong class="v-num">${esc(m.raw)}%</strong></div>`
      ).join("");
    } else if (state.previewFace === "aurora") {
      vbody.innerHTML = `<div class="v-grid">${items.map((m) =>
        `<div class="v-card${m.hot ? " is-hot" : ""}"><div class="v-card-head"><span>${m.label}</span></div><div class="v-card-val v-num ${m.hot ? "" : pctClass(m.num)}">${esc(m.raw)}%</div></div>`
      ).join("")}</div>`;
    } else if (state.previewFace === "spark") {
      vbody.innerHTML = `<div class="v-grid">${items.map((m) => {
        const stroke = m.hot ? "#ff9426" : m.num >= 90 ? "#f87171" : m.num >= 75 ? "#fbbf24" : "#5eead4";
        return `<div class="v-card${m.hot ? " is-hot" : ""}"><div class="v-card-head"><span>${m.label}</span><span class="v-num ${m.hot ? "" : pctClass(m.num)}">${esc(m.raw)}%</span></div>${sparkSvg(state.history.get(m.key) || [m.num, m.num], stroke)}</div>`;
      }).join("")}</div>`;
    } else {
      const hero = items.reduce((best, cur) => (cur.num > best.num ? cur : best), items[0]);
      const rest = items.filter((m) => m !== hero);
      vbody.innerHTML = `
        <div class="v-focus-hero${hero.hot ? " is-hot" : ""}"><span>${hero.label}</span><strong class="v-num ${hero.hot ? "" : pctClass(hero.num)}">${esc(hero.raw)}%</strong></div>
        <div class="v-focus-pills">${rest.map((m) => `<div class="v-pill${m.hot ? " is-hot" : ""}"><span>${m.label}</span><span class="v-num ${m.hot ? "" : pctClass(m.num)}">${esc(m.raw)}%</span></div>`).join("")}</div>
      `;
    }
  }

  function renderHeroAndMetrics() {
    const hero = $("hero");
    const snap = state.snapshot;
    hero.classList.remove("has-overlay", "lvl-info", "lvl-ok", "lvl-warn", "lvl-error");

    if (!state.connected || !snap) {
      $("hero-kicker").textContent = "Disconnected";
      $("hero-title").textContent = "Waiting for Suzu service";
      $("hero-stat").textContent = "—";
      $("hero-outcome").textContent = "OFFLINE";
      $("overlay-strip").hidden = true;
      $("badge-strip").hidden = true;
      $("metrics-grid").innerHTML = "";
      $("hero-meta").innerHTML = "";
      renderVirtualScreen();
      return;
    }

    const prog = activeProgress(snap);
    if (snap.overlay) {
      const ov = snap.overlay;
      hero.classList.add("has-overlay", `lvl-${ov.level}`);
      $("hero-kicker").textContent = "Active overlay";
      $("hero-title").textContent = ov.key;
      $("hero-stat").textContent = `${Math.max(1, Math.ceil((ov.remaining_ms || 0) / 1000))}s`;
      $("hero-outcome").textContent = ov.level.toUpperCase();
      const strip = $("overlay-strip");
      strip.hidden = false;
      strip.className = `overlay-strip lvl-${ov.level}`;
      strip.innerHTML = `<span><b class="row-lvl lvl-${esc(ov.level)}">${esc(ov.level)}</b> · <code>${esc(ov.key)}</code> ${esc(ov.text)}</span><span class="row-age">timed overlay</span>`;
    } else if (prog) {
      const waiting = String(prog.state).toLowerCase() === "waiting";
      const pct = prog.pct !== null && prog.pct !== undefined ? Math.min(100, Math.max(0, Number(prog.pct))) : null;
      const extra = prog.active_count > 1 ? ` (+${prog.active_count - 1} more)` : "";
      $("hero-kicker").textContent = waiting ? "Waiting for input" : "Work in progress";
      $("hero-title").textContent = snap.host_name || "suzuhome";
      const cpu = snap.metrics["sys.cpu"];
      $("hero-stat").textContent = pct !== null ? `${pct}%` : (cpu !== undefined ? `${cpu}%` : "BUSY");
      $("hero-outcome").textContent = waiting ? "WAITING" : "WORKING";
      const strip = $("overlay-strip");
      strip.hidden = false;
      strip.className = `overlay-strip ${waiting ? "lvl-warn" : "lvl-info"} has-prog`;
      strip.innerHTML = `<div class="prog-strip-inner">
        <div class="prog-strip-row">
          <span><b class="row-lvl ${waiting ? "lvl-warn" : "lvl-info"}">${waiting ? "waiting" : "running"}</b> · <code>${esc(prog.id)}</code> ${esc(prog.label)}${esc(extra)}</span>
          <span class="row-age">${pct !== null ? `${pct}%` : "active"}</span>
        </div>
        ${pct !== null ? `<div class="metric-bar"><div class="${waiting ? "warn" : ""}" style="width:${pct}%"></div></div>` : ""}
      </div>`;
    } else {
      $("hero-kicker").textContent = "Live snapshot";
      $("hero-title").textContent = snap.host_name || "suzuhome";
      const cpu = snap.metrics["sys.cpu"];
      $("hero-stat").textContent = cpu !== undefined ? `${cpu}%` : "OK";
      $("hero-outcome").textContent = snap.quiet ? "QUIET" : "MONITORING";
      $("overlay-strip").hidden = true;
    }

    const badges = activeBadges(snap);
    const activeBadgeSet = new Set(badges.map((b) => b.name));
    const badgeStrip = $("badge-strip");
    if (badges.length) {
      badgeStrip.hidden = false;
      badgeStrip.innerHTML = badges.map((b) => {
        const def = BADGE_BY_NAME.get(b.name);
        const rem = b.remaining_ms > 0 ? ` <span class="badge-ttl">${esc(formatBadgeRemaining(b.remaining_ms))}</span>` : "";
        return `<button class="badge-chip" type="button" data-badge-off="${esc(b.name)}" title="Click to remove ${esc(b.name)}" style="--bcol:${def.color}">${def.svg}<span>${esc(b.name)}</span>${rem}</button>`;
      }).join("");
      badgeStrip.querySelectorAll("[data-badge-off]").forEach((btn) => {
        btn.addEventListener("click", () => sendCmd(`badge ${btn.dataset.badgeOff} off`));
      });
    } else {
      badgeStrip.hidden = true;
      badgeStrip.innerHTML = "";
    }

    const picker = $("badge-picker");
    if (picker) {
      picker.innerHTML = `<span class="badge-picker-label">Badges</span>` + BADGE_CATALOG.map((b) => {
        const on = activeBadgeSet.has(b.name);
        return `<button class="badge-toggle${on ? " is-on" : ""}" type="button" data-badge-toggle="${esc(b.name)}" style="--bcol:${b.color}" aria-pressed="${on}">${b.svg}<span>${esc(b.name)}</span></button>`;
      }).join("") + (badges.length ? `<button class="badge-clear" type="button" id="badge-clear-btn">Clear</button>` : "");
      picker.querySelectorAll("[data-badge-toggle]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const name = btn.dataset.badgeToggle;
          sendCmd(activeBadgeSet.has(name) ? `badge ${name} off` : `badge ${name}`);
        });
      });
      const clearBtn = $("badge-clear-btn");
      if (clearBtn) clearBtn.addEventListener("click", () => sendCmd("badge clear"));
    }

    const hotSet = hotMetricsSet(snap);
    const entries = Object.entries(snap.metrics || {})
      .filter(([k]) => !k.startsWith("cfg.") && k !== "host.name" && k !== "sys.hot" && !k.startsWith("badge.") && !k.startsWith("@") && !(prog && k.startsWith("progress.")));

    if (!entries.length) {
      $("metrics-grid").innerHTML = `<div class="empty">Waiting for host metrics…</div>`;
    } else {
      $("metrics-grid").innerHTML = entries.map(([k, v]) => {
        const num = Number(v);
        const isPct = k.startsWith("sys.") && Number.isFinite(num);
        const isHot = k.startsWith("sys.") && hotSet.has(k.slice(4).toLowerCase());
        const cls = isHot ? "" : (isPct ? pctClass(num) : "");
        const stroke = isHot ? "#ff9426" : num >= 90 ? "#f87171" : num >= 75 ? "#fbbf24" : "#a1a1aa";
        return `<div class="metric-cell${isHot ? " is-hot" : ""}">
          <div class="metric-head"><span class="metric-key">${esc(k.replace(/^sys\./, ""))}</span></div>
          <div class="metric-val ${cls}">${esc(isPct ? `${v}%` : v)}</div>
          ${isPct ? `<div class="metric-bar"><div class="${cls}" style="width:${Math.min(100, Math.max(0, num))}%"></div></div>${sparkSvg(state.history.get(k), stroke)}` : ""}
        </div>`;
      }).join("");
    }

    const hz = state.info ? `${(1000 / Math.max(250, state.info.sample_ms)).toFixed(state.info.sample_ms < 1000 ? 1 : 0)} Hz` : "1 Hz";
    const hw = serialDevices().length;
    $("hero-meta").innerHTML = [
      `<span>${esc(state.info?.listen || "127.0.0.1:7899")}</span>`,
      `<span><i></i>${hz} telemetry</span>`,
      `<span><i></i>${hw} hardware ${hw === 1 ? "display" : "displays"}</span>`,
      `<span><i></i>RAM-only state</span>`,
    ].join("");

    renderVirtualScreen();
  }

  function renderLog() {
    const el = $("event-log");
    const entries = state.log || [];
    $("queue-count").textContent = `${entries.length} ${entries.length === 1 ? "event" : "events"}`;
    if (!entries.length) {
      el.innerHTML = `<div class="empty">No events in this session yet. Ring the bell above or run <code>suzu ok test "hello"</code>.</div>`;
      return;
    }
    el.innerHTML = [...entries].reverse().map((e) => `
      <div class="row lvl-${esc(e.level)}">
        <span class="row-lvl lvl-${esc(e.level)}">${esc(e.level)}</span>
        <span class="row-key" title="${esc(e.key)}">${esc(e.key)}</span>
        <span class="row-text" title="${esc(e.text)}">${esc(e.text || "—")}</span>
        <span class="row-age">${esc(relAge(e.at_unix_ms))}</span>
      </div>
    `).join("");
  }

  document.querySelectorAll("[data-preview]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.previewFace = btn.dataset.preview;
      document.querySelectorAll("[data-preview]").forEach((b) => {
        b.classList.toggle("chosen", b.dataset.preview === state.previewFace);
      });
      renderVirtualScreen();
    });
  });

  // ----------------------- commands & actions -----------------------
  async function sendCmd(lines) {
    const replyEl = $("cmd-reply");
    try {
      const res = await fetch("/api/v1/cmd", {
        method: "POST",
        headers: { "Content-Type": "text/plain" },
        body: lines,
      });
      const text = (await res.text()).trim();
      replyEl.className = `cmd-reply ${res.ok ? "ok" : "err"}`;
      replyEl.textContent = text || (res.ok ? "ok" : "error");
      if (res.ok) showToast(text || "Command accepted");
    } catch (err) {
      replyEl.className = "cmd-reply err";
      replyEl.textContent = `err ${err.message}`;
    }
  }

  $("quiet-toggle").addEventListener("click", () => {
    const next = state.snapshot?.quiet ? "off" : "on";
    sendCmd(`quiet ${next}`);
  });

  $("evt-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const level = $("evt-level").value;
    const key = $("evt-key").value.trim();
    const text = $("evt-text").value.trim();
    if (!key) return;
    sendCmd(text ? `${level} ${key} ${text}` : `${level} ${key}`);
  });

  $("raw-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const input = $("raw-cmd");
    if (!input.value.trim()) return;
    sendCmd(input.value.trim());
    input.value = "";
  });

  // ---------------------------- displays ----------------------------
  function hwIconSvg(board) {
    if (String(board).includes("matrix")) {
      return `<svg viewBox="0 0 24 24"><rect x="4" y="4" width="4" height="4" rx="1"/><rect x="10" y="4" width="4" height="4" rx="1"/><rect x="16" y="4" width="4" height="4" rx="1"/><rect x="4" y="10" width="4" height="4" rx="1"/><rect x="10" y="10" width="4" height="4" rx="1"/><rect x="16" y="10" width="4" height="4" rx="1"/><rect x="4" y="16" width="4" height="4" rx="1"/><rect x="10" y="16" width="4" height="4" rx="1"/><rect x="16" y="16" width="4" height="4" rx="1"/></svg>`;
    }
    return `<svg viewBox="0 0 24 24"><rect x="3" y="5" width="18" height="12" rx="2"/><path d="M8 21h8m-4-4v4"/></svg>`;
  }

  function allDisplayItems() {
    const live = serialDevices().map((d) => ({
      key: `dev:${d.id}`,
      group: "live",
      name: d.id,
      sub: `${d.board} · ${d.fw_version}`,
      dot: d.update_available ? "updating" : "live",
      data: d,
    }));
    const ports = (state.inventory.ports || [])
      .filter((p) => p.status !== "live")
      .map((p) => ({
        key: `port:${p.port}`,
        group: "ports",
        name: p.port,
        sub: `${p.status}${p.vid_pid ? ` · ${p.vid_pid}` : ""}`,
        dot: p.status === "updating" ? "updating" : p.status === "busy" ? "busy" : "candidate",
        data: p,
      }));
    const boards = (state.info?.boards || []).map((b) => ({
      key: `board:${b.id}`,
      group: "boards",
      name: b.name,
      sub: `${b.id} · ${b.firmware_version}`,
      dot: "board",
      data: b,
    }));
    return { live, ports, boards };
  }

  let lastPane = "";
  function renderDisplays() {
    const rail = $("displays-rail");
    const pane = $("displays-pane");
    const latest = state.inventory.updates?.at(-1);
    const update = $("update-outcome");
    update.hidden = !latest;
    update.textContent = latest ? [latest.port, latest.state, latest.boot?.replaceAll("_"," "), latest.message].filter(Boolean).join(" · ") : "";
    if (!state.connected) {
      lastPane = "";
      rail.replaceChildren();
      pane.innerHTML = '<div class="pane-in"><div class="empty">Offline · Waiting for fresh device inventory</div></div>';
      return;
    }
    const { live, ports, boards } = allDisplayItems();
    const q = state.displayFilter.trim().toLowerCase();
    const match = (it) => !q || it.name.toLowerCase().includes(q) || it.sub.toLowerCase().includes(q);

    const fLive = live.filter(match);
    const fPorts = ports.filter(match);
    const fBoards = boards.filter(match);
    const all = [...fLive, ...fPorts, ...fBoards];

    if (!state.selectedDisplayKey || !all.some((it) => it.key === state.selectedDisplayKey)) {
      state.selectedDisplayKey = (all[0] && all[0].key) || null;
    }

    const parts = [];
    if (fLive.length) {
      parts.push(`<div class="rail-group">
        <div class="rail-group-head"><span>Connected</span><span>${fLive.length}</span></div>
        ${fLive.map((it) => railButtonHtml(it)).join("")}
      </div>`);
    }
    if (fPorts.length) {
      parts.push(`<div class="rail-group">
        <div class="rail-group-head"><span>Ports</span><span>${fPorts.length}</span></div>
        ${fPorts.map((it) => railButtonHtml(it)).join("")}
      </div>`);
    }
    if (!fLive.length && !fPorts.length) {
      parts.push(`<div class="empty">${noDisplaysMessage()}</div>`);
    }
    if (fBoards.length) {
      const open = state.boardsExpanded || Boolean(q);
      parts.push(`
        <button class="rail-fold" type="button" id="toggle-boards" aria-expanded="${open ? "true" : "false"}">
          <span class="status-dot board"></span>
          <span><b>${fBoards.length}</b> supported boards in catalog</span>
          <svg viewBox="0 0 24 24"><path d="m6 9 6 6 6-6"/></svg>
        </button>
        <div ${open ? "" : "hidden"}>${fBoards.map((it) => railButtonHtml(it)).join("")}</div>
      `);
    }

    rail.innerHTML = parts.join("");
    rail.querySelectorAll("[data-select-key]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.selectedDisplayKey = btn.dataset.selectKey;
        renderDisplays();
      });
    });
    const fold = $("toggle-boards");
    if (fold) {
      fold.addEventListener("click", () => {
        state.boardsExpanded = !state.boardsExpanded;
        renderDisplays();
      });
    }

    const picked = all.find((it) => it.key === state.selectedDisplayKey);
    const signature = JSON.stringify([picked, state.feedback.get(picked?.data.id ?? picked?.data.port)]);
    if (signature === lastPane) {
      syncDisplaysControlsInPlace();
      return;
    }
    lastPane = signature;
    if (!picked) {
      pane.innerHTML = `<div class="pane-in"><div class="empty">Plug in a supported USB display or pick a board from the catalog to inspect it.</div></div>`;
      return;
    }
    if (picked.group === "live") renderLiveDevicePane(pane, picked.data);
    else if (picked.group === "ports") renderPortPane(pane, picked.data);
    else renderBoardPane(pane, picked.data);
  }

  function railButtonHtml(it) {
    const active = it.key === state.selectedDisplayKey;
    return `<button class="rail-item" type="button" data-select-key="${esc(it.key)}"${active ? ' aria-current="true"' : ""}>
      <span class="status-dot ${esc(it.dot)}"></span>
      <span class="hw-tile">${hwIconSvg(it.sub)}</span>
      <span class="rail-item-text">
        <span class="rail-item-name">${esc(it.name)}</span>
        <span class="rail-item-sub ${it.dot === "updating" ? "upd" : ""}">${esc(it.sub)}</span>
      </span>
    </button>`;
  }

  function brightnessRawToPct(rawVal, fallbackPct = 100) {
    const n = Number(rawVal);
    if (!Number.isFinite(n)) return fallbackPct;
    return Math.min(100, Math.max(0, Math.round((n * 100) / 255)));
  }

  function renderLiveDevicePane(pane, d) {
    const rot = String(deviceCfg(d.id, "rotation", "0"));
    const bright = brightnessRawToPct(deviceCfg(d.id, "brightness", defaultBrightness(d.board)), 100);
    const quiet = quietPreference(d.id);
    const faces = (d.capabilities?.faces && d.capabilities.faces.length) ? d.capabilities.faces : ["default"];
    const activeFace = String(deviceCfg(d.id, "face", faces[0]));
    const fb = state.feedback.get(d.id);
    const busy = Boolean(fb && fb.busy);

    pane.innerHTML = `<div class="pane-in">
      <div class="pane-hero">
        <div class="pane-hero-left">
          <div class="hw-tile lg">${hwIconSvg(d.board)}</div>
          <div>
            <h2>${esc(d.id)}</h2>
            <div class="pane-state-line">
              <span class="status-dot live"></span>
              <span class="pane-state-word live">Connected</span>
              ${d.update_available ? `<span class="chip">Update ${esc(d.update_available)} available</span>` : ""}
            </div>
            <p class="pane-sub">${esc(d.board)} · firmware ${esc(d.fw_version)} · ${esc(d.endpoint)}</p>
          </div>
        </div>
        <div class="pane-actions">
          <button class="ghost-button" type="button" id="act-identify">Identify (3s)</button>
          <button class="${d.update_available ? "primary-button" : "ghost-button"}" type="button" id="act-flash" ${busy ? "disabled" : ""}>${d.update_available ? `Update to ${esc(d.update_available)}` : "Re-flash"}</button>
        </div>
      </div>

      ${fb && fb.text ? `<div class="pane-feedback ${esc(fb.kind || "")}">${esc(fb.text)}</div>` : ""}

      <div class="pane-controls">
        <div class="pane-row">
          <div class="pane-label">Rotation<small>Persisted in suzu.toml</small></div>
          <div class="settings-choices" role="group" aria-label="Rotation">
            ${["0", "90", "180", "270"].map((r) => `<button class="choice${rot === r ? " chosen" : ""}" type="button" data-dev-rot="${r}">${r}°</button>`).join("")}
          </div>
          <span></span>
        </div>

        ${faces.length > 1 ? `<div class="pane-row">
          <div class="pane-label">Face<small>Also cycles via physical button</small></div>
          <div class="settings-choices" role="group" aria-label="Face">
            ${faces.map((f) => `<button class="choice${activeFace === f ? " chosen" : ""}" type="button" data-dev-face="${esc(f)}">${esc(f)}</button>`).join("")}
          </div>
          <span></span>
        </div>` : ""}

        <div class="pane-row">
          <div class="pane-label">Brightness<small>0% turns OLED panels off</small></div>
          <div class="range-wrap">
            <input id="act-bright" type="range" min="0" max="100" step="1" value="${bright}" aria-label="Brightness">
            <span class="range-readout" id="act-bright-val">${bright}%</span>
          </div>
          <span></span>
        </div>

        <div class="pane-row">
          <div class="pane-label">Quiet mode<small>Dims panel and pauses idle motion</small></div>
          <select class="ghost-button" id="act-quiet" aria-label="Quiet mode">
            <option value="inherit">Follow host</option>
            <option value="1">Always quiet</option>
            <option value="0">Always bright</option>
          </select>
          <span></span>
        </div>

        <div class="pane-row">
          <div class="pane-label">Capabilities<small>Negotiated from hi + board.toml</small></div>
          <div class="pane-val">hz=${esc(d.capabilities?.hz)} · max=${esc(d.capabilities?.max_line)}B · want=${esc((d.capabilities?.want || []).join(", "))}</div>
          <span></span>
        </div>
      </div>
    </div>`;

    $("act-identify").addEventListener("click", async () => {
      try {
        const res = await fetch(`/api/v1/devices/${encodeURIComponent(d.id)}/id`, { method: "POST" });
        const text = (await res.text()).trim();
        setDeviceFeedback(d.id, res.ok ? "Identify pulse sent (3s)" : (text || "Identify failed"), res.ok ? "ok" : "err", false);
      } catch (err) {
        setDeviceFeedback(d.id, `err ${err.message}`, "err", false);
      }
    });

    $("act-flash").addEventListener("click", () => requestFlashConfirm(d.id, d.endpoint, true));

    pane.querySelectorAll("[data-dev-rot]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const r = Number(btn.dataset.devRot);
        postDeviceConfig(d.id, { rotation: r }, `Rotation set to ${r}°`);
      });
    });

    pane.querySelectorAll("[data-dev-face]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const face = btn.dataset.devFace;
        postDeviceConfig(d.id, { face }, `Face set to ${face}`);
      });
    });

    const brightInput = $("act-bright");
    const brightOut = $("act-bright-val");
    brightInput.addEventListener("input", () => { brightOut.textContent = `${brightInput.value}%`; });
    brightInput.addEventListener("change", () => {
      const b = Number(brightInput.value);
      postDeviceConfig(d.id, { brightness: b }, `Brightness set to ${b}%`);
    });

    $("act-quiet").value = quiet;
    $("act-quiet").options[0].textContent = "Follow host (" + (state.snapshot?.quiet ? "quiet" : "bright") + ")";
    $("act-quiet").addEventListener("change", (e) => {
      const choice = e.target.value;
      postDeviceConfig(d.id, { quiet: choice === "inherit" ? null : choice === "1" }, "Quiet preference updated");
    });
  }

  function renderPortPane(pane, p) {
    const fb = state.feedback.get(p.port);
    const busy = Boolean(fb && fb.busy);
    const boards = (p.matching_boards || []).join(", ");
    const dotCls = p.status === "updating" ? "updating" : p.status === "busy" ? "busy" : "candidate";

    pane.innerHTML = `<div class="pane-in">
      <div class="pane-hero">
        <div class="pane-hero-left">
          <div class="hw-tile lg">${hwIconSvg("usb")}</div>
          <div>
            <h2>${esc(p.port)}</h2>
            <div class="pane-state-line">
              <span class="status-dot ${dotCls}"></span>
              <span class="pane-state-word ${dotCls}">${esc(p.status)}</span>
            </div>
            <p class="pane-sub">${esc([p.vid_pid, p.detail].filter(Boolean).join(" · ") || "USB serial port")}</p>
          </div>
        </div>
        ${p.status === "candidate" ? `<div class="pane-actions"><button class="primary-button" type="button" id="act-flash-port" ${busy ? "disabled" : ""}>Flash firmware</button></div>` : ""}
      </div>

      <p class="pane-lead">${
        p.status === "candidate"
          ? "This USB bridge matches a supported Suzu board but has not spoken Suzu yet. Suzu will fingerprint the silicon before writing a single byte."
          : p.status === "updating"
            ? "Firmware update is currently in progress. Do not unplug until the board reboots."
            : "This port is currently busy or held by another process. Run suzu doctor to inspect port locks."
      }</p>

      ${fb && fb.text ? `<div class="pane-feedback ${esc(fb.kind || "")}">${esc(fb.text)}</div>` : ""}

      <div class="pane-controls">
        <div class="pane-row">
          <div class="pane-label">USB VID:PID</div>
          <div class="pane-val">${esc(p.vid_pid || "—")}</div>
          <span></span>
        </div>
        <div class="pane-row">
          <div class="pane-label">Matching boards</div>
          <div class="pane-val">${esc(boards || "None")}</div>
          <span></span>
        </div>
        <div class="pane-row">
          <div class="pane-label">CLI onboarding</div>
          <pre class="code-block">suzu setup --port ${esc(p.port)}</pre>
          <button class="ghost-button" type="button" id="copy-port-cmd">Copy</button>
        </div>
      </div>
    </div>`;

    const flashBtn = $("act-flash-port");
    if (flashBtn) {
      flashBtn.addEventListener("click", () => requestFlashConfirm(p.port, p.port, false));
    }
    const copyBtn = $("copy-port-cmd");
    if (copyBtn) {
      copyBtn.addEventListener("click", () => copyText(`suzu setup --port ${p.port}`, "Copied setup command"));
    }
  }

  function renderBoardPane(pane, b) {
    pane.innerHTML = `<div class="pane-in">
      <div class="pane-hero">
        <div class="pane-hero-left">
          <div class="hw-tile lg">${hwIconSvg(b.id)}</div>
          <div>
            <h2>${esc(b.name)}</h2>
            <div class="pane-state-line">
              <span class="status-dot board"></span>
              <span class="pane-state-word">Supported board</span>
            </div>
            <p class="pane-sub">${esc(b.id)} · firmware ${esc(b.firmware_version)} · ${esc(b.source)}</p>
          </div>
        </div>
      </div>

      <div class="pane-controls">
        <div class="pane-row">
          <div class="pane-label">USB VID:PID</div>
          <div class="pane-val">${esc((b.vid_pid || []).join(", "))}</div>
          <span></span>
        </div>
        <div class="pane-row">
          <div class="pane-label">Flash method</div>
          <div class="pane-val">${esc(b.flash_method)}</div>
          <span></span>
        </div>
        <div class="pane-row">
          <div class="pane-label">Faces</div>
          <div class="pane-val">${esc((b.faces || []).join(", "))}</div>
          <span></span>
        </div>
        <div class="pane-row">
          <div class="pane-label">Defaults</div>
          <div class="pane-val">hz=${esc(b.default_hz)} · max=${esc(b.default_max)}B · want=${esc((b.default_want || []).join(", "))}</div>
          <span></span>
        </div>
      </div>
    </div>`;
  }

  function setDeviceFeedback(target, text, kind, busy) {
    state.feedback.set(target, { text, kind, busy: Boolean(busy) });
    if (state.view === "displays") renderDisplays();
    if (kind === "ok" || kind === "err") showToast(text);
  }

  function preferenceFeedback(result, okMsg) {
    let message = okMsg;
    if (result?.face_support === "unknown") {
      message = "Face preference staged. Display support is unknown.";
    } else if (result?.face_support === "incompatible") {
      message = "Face preference staged. The connected display does not support it.";
    }
    return result?.saved === false ? message + " (RAM only)" : message;
  }

  async function postDeviceConfig(id, patch, okMsg) {
    try {
      const res = await fetch(`/api/v1/devices/${encodeURIComponent(id)}/config`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(patch),
      });
      const text = (await res.text()).trim();
      let parsed = null;
      try { parsed = text ? JSON.parse(text) : null; } catch {}
      if (res.ok) {
        const msg = preferenceFeedback(parsed, okMsg);
        setDeviceFeedback(id, msg, "ok", false);
      } else {
        const errMsg = (parsed && parsed.error) ? parsed.error : (text || "Config update failed");
        setDeviceFeedback(id, errMsg, "err", false);
      }
    } catch (err) {
      setDeviceFeedback(id, `err ${err.message}`, "err", false);
    }
  }

  function currentFlash(req) {
    if (!state.connected || !req.token || state.inventory.targets?.[req.port] !== req.token) return false;
    if (req.live) {
      return serialDevices().some(d => d.id === req.target && d.endpoint === req.port);
    }
    return state.inventory.ports.some(p => p.port === req.port && p.status === "candidate");
  }

  async function requestFlashConfirm(target, port, live) {
    const req = { target, port, live, token: state.inventory.targets?.[port] };
    if (!currentFlash(req)) {
      setDeviceFeedback(target, "Cannot verify this attachment. Refresh inventory or update the daemon.", "err", false);
      return;
    }
    state.pendingFlash = req;
    try {
      const res = await fetch('/api/v1/devices/' + encodeURIComponent(target) + '/flash', { cache: "no-store" });
      if (!res.ok) throw new Error(await res.text());
      req.plan = await res.json();
      if (state.pendingFlash !== req || !currentFlash(req)) return;
      if (req.plan.token !== req.token || !Object.keys(req.plan.images).length) {
        throw new Error("Target changed. Select the device again.");
      }
    } catch (err) {
      if (state.pendingFlash === req) {
        state.pendingFlash = null;
        setDeviceFeedback(target, err.message, "err", false);
      }
      return;
    }
    const dlg = $("confirm-dialog");
    $("confirm-title").textContent = "Flash Suzu onto " + target + "?";
    const images = Object.entries(req.plan.images).map(([id, a]) => id + " (SHA-256 " + a.sha256.slice(0,12) + "…)").join(", ");
    $("confirm-detail").textContent = "Use the matching image from " + images + ". Confirm the target and disconnect other bootloader drives before continuing.";
    dlg.returnValue = "";
    dlg.showModal();
  }

  $("confirm-dialog").addEventListener("close", () => {
    const dlg = $("confirm-dialog");
    const choice = dlg.returnValue;
    dlg.returnValue = "";
    const req = state.pendingFlash;
    state.pendingFlash = null;
    if (choice === "flash" && req?.plan && currentFlash(req)) {
      flashTarget(req.target, req.plan);
    }
  });

  async function flashTarget(target, plan) {
    if (!state.connected) return;
    setDeviceFeedback(target, "Fingerprinting and flashing firmware…", "", true);
    try {
      const res = await fetch(`/api/v1/devices/${encodeURIComponent(target)}/flash/verified`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ plan }),
      });
      const text = (await res.text()).trim();
      setDeviceFeedback(target, text || (res.ok ? "Transfer requested" : "Flash failed"), res.ok ? "ok" : "err", false);
    } catch (err) {
      setDeviceFeedback(target, `err ${err.message}`, "err", false);
    }
  }

  $("displays-find").addEventListener("input", (e) => {
    state.displayFilter = e.target.value;
    renderDisplays();
  });
  $("refresh-displays").addEventListener("click", async () => {
    await fetchInfo();
    renderDisplays();
    showToast("Refreshed device inventory");
  });
  $("copy-setup-cmd").addEventListener("click", () => copyText("suzu setup", "Copied `suzu setup`"));

  // ----------------------------- status -----------------------------
  function renderStatus() {
    const info = state.info;
    const hw = serialDevices();
    const ports = state.inventory.ports || [];
    const busy = ports.filter((p) => p.status === "busy").length;
    const candidates = ports.filter((p) => p.status === "candidate").length;
    const hasMetrics = Boolean(state.snapshot && Object.keys(state.snapshot.metrics || {}).some((k) => k.startsWith("sys.")));
    const diskMissing = hasMetrics && state.snapshot.metrics["sys.disk"] === undefined;
    const hasGpu = Boolean(state.snapshot?.metrics?.["sys.gpu"] !== undefined);

    $("status-summary").textContent = state.connected
      ? `Suzu is running on ${info?.listen || "127.0.0.1:7899"}; ${hw.length} hardware ${hw.length === 1 ? "display" : "displays"} connected.`
      : "Unable to reach the Suzu loopback service.";

    const cards = [
      {
        sev: state.connected ? "passing" : "failing",
        word: state.connected ? "Passing" : "Offline",
        title: "Service",
        body: state.connected
          ? `Listening on ${info?.listen || "127.0.0.1:7899"} for ${state.snapshot?.host_name || "host"}.`
          : "Start `suzu serve` to resume live updates.",
      },
      {
        sev: busy > 0 ? "warning" : "passing",
        word: busy > 0 ? "Attention" : "Passing",
        title: "Displays",
        body: busy > 0
          ? `${hw.length} live, ${busy} busy port(s). Run suzu doctor to inspect locks.`
          : hw.length
            ? `${hw.length} live display(s)${candidates ? `, ${candidates} candidate port(s) ready for setup` : ""}.`
            : candidates
              ? `${candidates} candidate USB port(s) detected. Open Displays to flash.`
              : noDisplaysMessage(),
      },
      {
        sev: hasMetrics && !diskMissing ? "passing" : "warning",
        word: diskMissing ? "Disk unavailable" : hasMetrics ? "Passing" : "Waiting",
        title: "Telemetry",
        body: diskMissing
          ? `No disk reading for ${info?.disk_mount || "the selected mount"}. Sampling continues.`
          : hasMetrics
            ? `Sampling every ${info?.sample_ms || 1000} ms (CPU, RAM, disk${hasGpu ? ", GPU" : ""}).`
            : "Waiting for first host sample.",
      },
      {
        sev: "passing",
        word: "Passing",
        title: "Config & Boards",
        body: info
          ? `${info.boards.length} board(s) loaded. ${info.config_exists ? "suzu.toml active." : "Zero-config defaults (suzu.toml created on first change)."}`
          : "Loading manifest metadata…",
      },
    ];

    $("status-grid").innerHTML = cards.map((c) => `
      <article class="diag-card">
        <span class="severity ${c.sev}"><span class="dot"></span>${c.word}</span>
        <h2>${c.title}</h2>
        <p>${esc(c.body)}</p>
      </article>
    `).join("");

    const since = info?.started_at_unix_ms ? new Date(info.started_at_unix_ms).toLocaleString() : "startup";
    $("status-colophon").textContent = `Suzu ${info?.version || "—"} — running since ${since} — loopback only, everything on this page stays on this device.`;
  }

  $("refresh-status").addEventListener("click", async () => {
    await fetchInfo();
    renderStatus();
    showToast("Status refreshed");
  });

  // ---------------------------- settings ----------------------------
  function renderSettings() {
    const info = state.info;
    const alerts = info?.alerts;
    $("rail-service-state").textContent = info
      ? `${info.sample_ms} ms sampling · alerts ${alerts?.enabled ? "on" : "off"}`
      : "Loading…";

    if (info) {
      const thresh = [
        alerts.cpu_warn != null ? `CPU ≥ ${alerts.cpu_warn}%` : null,
        alerts.mem_warn != null ? `RAM ≥ ${alerts.mem_warn}%` : null,
        alerts.disk_warn != null ? `Disk ≥ ${alerts.disk_warn}%` : null,
        alerts.gpu_warn != null ? `GPU ≥ ${alerts.gpu_warn}%` : "GPU off",
      ].filter(Boolean).join(" · ");

      $("settings-service-rows").innerHTML = `
        <div class="settings-row">
          <span class="settings-label">Telemetry cadence</span>
          <span class="settings-state"><b>Every ${esc(info.sample_ms)} ms</b><small>Configured via sample_ms in suzu.toml (250–60000 ms)</small></span>
          <span></span>
        </div>
        <div class="settings-row">
          <span class="settings-label">Threshold nudges</span>
          <span class="settings-state"><b>${alerts.enabled ? "Enabled (zero-config)" : "Disabled"}</b><small>${esc(thresh)} · hysteresis ${esc(alerts.hysteresis)} points</small></span>
          <span></span>
        </div>
        <div class="settings-row">
          <span class="settings-label">Auto-update firmware</span>
          <span class="settings-state"><b>${info.auto_update ? "Enabled" : "Disabled"}</b><small>${info.serial_enabled === false
            ? "Serial discovery and firmware writes disabled for this session"
            : !info.auto_update && info.configured_auto_update
              ? "Disabled for this session by --no-auto-update"
              : info.auto_update ? "Confirmed ESP displays only · Matrix updates are manual" : "Manual updates only"}</small></span>
          <span></span>
        </div>
        <div class="settings-row">
          <span class="settings-label">Config file</span>
          <span class="settings-state"><b>${info.config_exists ? "Saved locally" : "Defaults (not yet written)"}</b><small>${esc(info.config_path || "in-memory defaults")}</small></span>
          ${info.config_path ? `<button class="ghost-button" type="button" id="copy-cfg-path">Copy path</button>` : "<span></span>"}
        </div>
      `;
      const copyCfg = $("copy-cfg-path");
      if (copyCfg) copyCfg.addEventListener("click", () => copyText(info.config_path, "Copied config path"));
    }

    const mcpSnippet = JSON.stringify({
      mcpServers: {
        suzu: { command: "suzu", args: ["mcp"] },
      },
    }, null, 2);

    $("settings-connect-rows").innerHTML = `
      <div class="settings-row">
        <span class="settings-label">MCP client config</span>
        <pre class="code-block">${esc(mcpSnippet)}</pre>
        <button class="ghost-button" type="button" id="copy-mcp-json">Copy setup</button>
      </div>
      <div class="settings-row">
        <span class="settings-label">Terminal display</span>
        <span class="settings-state"><b>suzu pulse</b><small>Local console monitor, or suzu pulse &lt;ssh-host&gt; over loopback SSH</small></span>
        <button class="ghost-button" type="button" id="copy-pulse-cmd">Copy</button>
      </div>
      <div class="settings-row">
        <span class="settings-label">Diagnostics</span>
        <span class="settings-state"><b>suzu doctor</b><small>Verifies PATH, daemon health, board overlays, and serial permissions</small></span>
        <button class="ghost-button" type="button" id="copy-doc-cmd">Copy</button>
      </div>
    `;
    $("copy-mcp-json").addEventListener("click", () => copyText(mcpSnippet, "Copied MCP JSON"));
    $("copy-pulse-cmd").addEventListener("click", () => copyText("suzu pulse", "Copied `suzu pulse`"));
    $("copy-doc-cmd").addEventListener("click", () => copyText("suzu doctor", "Copied `suzu doctor`"));
  }

  // ----------------------------- about ------------------------------
  function renderAbout() {
    const info = state.info;
    const ver = info?.version || "—";
    $("about-disc-ver").textContent = ver.split(".").slice(0, 2).join(".");
    const hw = serialDevices().length;
    const facts = [
      ["Version", ver],
      ["Host", state.snapshot?.host_name || info?.host_name || "—"],
      ["Displays", `${hw} connected`],
      ["Boards", `${info?.boards?.length || 3} in catalog`],
      ["License", "MIT"],
    ];
    $("about-facts").innerHTML = facts.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join("");
  }

  // ------------------------ command palette -------------------------
  function openPalette() {
    const dlg = $("palette-dialog");
    const input = $("palette-query");
    input.value = "";
    renderPaletteResults("");
    dlg.showModal();
    input.focus();
  }

  function renderPaletteResults(query) {
    const q = query.trim().toLowerCase();
    const hits = [];
    const pages = [
      { kind: "Page", title: "At a glance", sub: "Virtual display, telemetry, bell, and recent events", act: () => navigate("glance") },
      { kind: "Page", title: "Displays", sub: "Connected USB boards, controls, and flashing", act: () => navigate("displays") },
      { kind: "Page", title: "Status", sub: "Live diagnostics and board inventory", act: () => navigate("status") },
      { kind: "Page", title: "Settings", sub: "Display density, alerts, and MCP setup", act: () => navigate("settings") },
      { kind: "Page", title: "About", sub: "Suzu · the bell, version, and docs", act: () => navigate("about") },
    ];
    for (const p of pages) {
      if (!q || p.title.toLowerCase().includes(q) || p.sub.toLowerCase().includes(q)) hits.push(p);
    }
    for (const d of serialDevices()) {
      const sub = `${d.board} · ${d.fw_version} · ${d.endpoint}`;
      if (!q || d.id.toLowerCase().includes(q) || sub.toLowerCase().includes(q)) {
        hits.push({
          kind: "Display",
          title: d.id,
          sub,
          meta: d.endpoint,
          act: () => { state.selectedDisplayKey = `dev:${d.id}`; navigate("displays"); },
        });
      }
    }
    for (const e of [...(state.log || [])].reverse().slice(0, 20)) {
      if (!q || e.key.toLowerCase().includes(q) || (e.text || "").toLowerCase().includes(q) || e.level.includes(q)) {
        hits.push({
          kind: e.level,
          title: e.key,
          sub: e.text || "—",
          meta: relAge(e.at_unix_ms),
          act: () => navigate("glance"),
        });
      }
    }

    const box = $("palette-results");
    if (!hits.length) {
      box.innerHTML = `<div class="empty">No matches for "${esc(query)}".</div>`;
      return;
    }
    box.innerHTML = hits.slice(0, 14).map((h, i) => `
      <button class="hit" type="button" data-hit="${i}">
        <span class="hit-kind">${esc(h.kind)}</span>
        <span><strong>${esc(h.title)}</strong><small>${esc(h.sub)}</small></span>
        <span class="hit-meta">${esc(h.meta || "")}</span>
      </button>
    `).join("");
    box.querySelectorAll("[data-hit]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const hit = hits[Number(btn.dataset.hit)];
        $("palette-dialog").close();
        if (hit) hit.act();
      });
    });
  }

  $("open-palette").addEventListener("click", openPalette);
  $("palette-query").addEventListener("input", (e) => renderPaletteResults(e.target.value));

  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      openPalette();
    } else if (e.key === "/" && state.view === "displays" && document.activeElement?.tagName !== "INPUT") {
      e.preventDefault();
      $("displays-find").focus();
    }
  });

  // ------------------------- data & SSE -----------------------------
  async function fetchInfo() {
    try {
      const res = await fetch("/api/v1/info");
      if (res.ok) state.info = await res.json();
    } catch {}
  }

  function syncDisplaysControlsInPlace() {
    if (state.view !== "displays" || !state.selectedDisplayKey?.startsWith("dev:")) return;
    const id = state.selectedDisplayKey.slice(4);
    const pane = $("displays-pane");
    const rot = String(deviceCfg(id, "rotation", "0"));
    pane.querySelectorAll("[data-dev-rot]").forEach((b) => {
      b.classList.toggle("chosen", b.dataset.devRot === rot);
    });
    const face = deviceCfg(id, "face", pane.querySelector("[data-dev-face]")?.dataset.devFace ?? null);
    if (face !== null) {
      pane.querySelectorAll("[data-dev-face]").forEach((b) => {
        b.classList.toggle("chosen", b.dataset.devFace === String(face));
      });
    }
    const brightEl = $("act-bright");
    const brightOut = $("act-bright-val");
    if (brightEl && document.activeElement !== brightEl) {
      const b = brightnessRawToPct(deviceCfg(id, "brightness", defaultBrightness(serialDevices().find(d => d.id === id)?.board)), 100);
      brightEl.value = String(b);
      if (brightOut) brightOut.textContent = `${b}%`;
    }
    const quietEl = $("act-quiet");
    if (quietEl && document.activeElement !== quietEl) {
      quietEl.value = quietPreference(id);
      quietEl.options[0].textContent = "Follow host (" + (state.snapshot?.quiet ? "quiet" : "bright") + ")";
    }
  }

  function renderActiveView() {
    renderTopRibbon();
    renderGlanceShelf();
    renderHeroAndMetrics();
    renderLog();
    if (state.view === "displays") renderDisplays();
    if (state.view === "status") renderStatus();
    if (state.view === "settings") renderSettings();
    if (state.view === "about") renderAbout();
  }

  function connect() {
    let lastEvent = Date.now();
    const es = new EventSource("/api/v1/events?client=web");
    es.onopen = () => fetchInfo().then(renderActiveView);

    es.addEventListener("state", (ev) => {
      lastEvent = Date.now();
      state.snapshot = JSON.parse(ev.data);
      if (state.snapshot.host_name) state.rememberedHost = state.snapshot.host_name;
      for (const k of ["sys.cpu", "sys.mem", "sys.disk", "sys.gpu"]) {
        if (state.snapshot.metrics[k] !== undefined) pushSample(k, state.snapshot.metrics[k]);
      }
      renderTopRibbon();
      renderGlanceShelf();
      renderHeroAndMetrics();
      syncDisplaysControlsInPlace();
      if (state.view === "status") renderStatus();
      if (state.view === "about") renderAbout();
    });

    es.addEventListener("log", (ev) => {
      state.log = JSON.parse(ev.data);
      renderTopRibbon();
      renderLog();
    });

    es.addEventListener("devices", (ev) => {
      lastEvent = Date.now();
      const inventory = JSON.parse(ev.data);
      if (state.connected && JSON.stringify(state.inventory) === JSON.stringify(inventory)) return;
      state.connected = true;
      state.inventory = inventory;
      if (state.pendingFlash && !currentFlash(state.pendingFlash)) {
        state.pendingFlash = null;
        $("confirm-dialog").close();
      }
      renderHeroAndMetrics();
      renderTopRibbon();
      renderGlanceShelf();
      if (state.view === "displays") renderDisplays();
      if (state.view === "status") renderStatus();
      if (state.view === "about") renderAbout();
    });

    const markOffline = () => {
      state.connected = false;
      state.pendingFlash = null;
      $("confirm-dialog").close();
      state.inventory = { devices: [], ports: [] };
      state.feedback.clear();
      state.snapshot = null;
      renderGlanceShelf();
      if (state.view === "displays") renderDisplays();
      if (state.view === "about") renderAbout();
      renderTopRibbon();
      renderHeroAndMetrics();
      if (state.view === "status") renderStatus();
    };
    es.addEventListener("bye", markOffline);
    es.onerror = markOffline;
    es.addEventListener("heartbeat", () => { lastEvent = Date.now(); });
    const watchdog = setInterval(() => {
      if (Date.now() - lastEvent < 25000) return;
      clearInterval(watchdog);
      es.close();
      markOffline();
      connect();
    }, 5000);
  }

  connect();
})();
