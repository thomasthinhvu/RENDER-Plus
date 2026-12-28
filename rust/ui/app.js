const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const state = {
  settings: {},
  session: {},
  jobs: [],
  selectedIds: new Set(),
  activeId: null,
  selectedFrame: null,
  playTimer: null,
  previewCache: new Map(),
  previewBusy: false,
  pendingPreviewFrame: null,
  nukeExes: [],
  manuals: [],
  batchRows: [],
  kitsuFilterShots: null,
  wpData: null,
  loadHist: [],
  rafPending: false,
  lastLogJobId: null,
  lastLogSig: "",
  lastFramesSig: "",
  abEnabled: false,
  abRatio: 0.5,
  abPathB: "",
  abBmpB: null,
  lastBmpA: null,
};

let settingsTimer = null;
let sessionTimer = null;

function collectSettingsFromDom() {
  Object.assign(state.settings, {
    auto_start: $("setAutoStart").checked, auto_next: $("setAutoNext").checked,
    clear_cache_auto: $("setClearAuto").checked, end_sound: $("setEndSound").checked,
    check_frames: $("setCheckFrames").checked, check_pixels: $("setCheckPixels").checked,
    check_on_open: $("setCheckOpen").checked, max_renders: Number($("setMaxRenders").value || 3),
    show_all_workers: $("setShowAllWorkers").checked, dim_others: $("setDimOthers").checked,
    show_hooks: $("setShowHooks").checked, log_cleanup: $("setLogCleanup").checked,
    log_days: Number($("setLogDays").value || 15),
    skip_on_fail: $("setSkipOnFail").checked,
    consecutive_fail_limit: Number($("setFailLimit").value || 3),
    staged_gpu_ramp: $("setStagedGpu").checked, vram_headroom: Number($("setVramHeadroom").value || 15),
    sticky_vram_cap: $("setStickyVram").checked, cpu_affinity: $("setCpuAffinity").value,
    worker_priority: $("setWorkerPrio").value, limit_plugin_threads: $("setLimitOmp").checked,
    soft_gpu_clear: $("setSoftGpu").checked, turbo_enabled: $("setTurbo").checked,
    turbo_gpu_power: Number($("setTurboW").value || 600), turbo_thermal_cutoff: Number($("setThermalCutoff").value || 83),
    turbo_power_plan: $("setTurboPlan").checked, turbo_gpu_lock_clock: $("setTurboClock").checked,
    use_gpu: $("setUseGpu").checked,
    adaptive_vram_guard: $("setAdaptiveVram") ? $("setAdaptiveVram").checked : true,
    vram_guard_pct: Number(($("setVramGuardPct") && $("setVramGuardPct").value) || 85),
    clean_output_on_rerender: $("setCleanOnRerender") ? $("setCleanOnRerender").checked : true,
    clean_output_mode: $("setCleanMode") ? $("setCleanMode").value : "pattern",
    nas_staging_enabled: $("setNasStaging") ? $("setNasStaging").checked : true,
    disk_space_guard: $("setDiskSpaceGuard") ? $("setDiskSpaceGuard").checked : true,
    auto_heal_bad_frames: $("setAutoHealFrames") ? $("setAutoHealFrames").checked : true,
    fresh_after_chunk: $("setFreshChunk").value,
    reload_after: $("setReloadAfter").value, reload_ram: Number($("setReloadRam").value || 95),
    reload_vram: Number($("setReloadVram").value || 95), reload_hold: Number($("setReloadHold").value || 10),
    kill_ram: Number($("setKillRam").value || 98), kill_vram: Number($("setKillVram").value || 98),
    nuke_executable: $("setNukeExe").value, nuke_executables: getConfiguredNukeExes(),
    auto_match_nuke_version: $("setAutoMatchNuke") ? $("setAutoMatchNuke").checked : true,
    always_on_top: $("setAlwaysTop").checked,
    show_popup: $("setShowPopup").checked, use_nukex: $("setUseNukex").checked,
    proxy_mode: $("setProxy").checked, use_local_file_cache: $("setLocalFileCache").checked,
    auto_update_localization: $("setAutoLocalize").checked,
    local_cache_win: $("setCacheWin").value, local_cache_mac: $("setCacheMac").value,
    local_cache_linux: $("setCacheLinux").value, network_mount_prefixes: $("setNetMounts").value,
    path_mappings: $("setPathMaps").value, auto_review_mp4: $("setAutoMp4").checked,
    kitsu_upload_preview: $("setKitsuUploadMp4").checked,
    telegram_bot_token: $("setTgToken").value, telegram_chat_id: $("setTgChat").value,
    discord_webhook_url: $("setDiscordUrl").value, web_monitor_enabled: $("setWebMon").checked,
    gpu_index: Number($("setGpuIdx").value || 0), openrv_executable: $("setOpenRv").value,
    kitsu_tools_dir: $("setKitsuDir").value, kitsu_auto_update: $("setKitsuAuto").checked,
    kitsu_prep_task: $("setPrepTask").value, kitsu_prep_status: $("setPrepStatus").value,
    kitsu_comp_task: $("setCompTask").value, kitsu_comp_status: $("setCompStatus").value,
    color_space: $("selColorSpace").value,
    exposure: Number($("rngExposure").value) / 10.0,
    lut_path: $("inpLutPath").value,
    lut_enabled: $("chkLutEnable").checked,
    lut_strength: Number($("rngLutStrength").value) / 100.0,
    color_bypass: $("chkColorBypass").checked,
    after_queue_action: $("selPowerAfter").value,
    default_workers: Number($("jWorkers").value || 4),
    default_threads: Number($("jThreads").value || 8),
    default_ram_gb: Number($("jRam").value || 21),
    default_chunk_size: Number($("jChunk").value || 10),
    default_slate: $("jSlate").checked,
  });
}

function saveSettingsDebounced() {
  clearTimeout(settingsTimer);
  settingsTimer = setTimeout(() => {
    collectSettingsFromDom();
    invoke("save_settings", { settings: state.settings }).catch(() => {});
  }, 220);
}

function saveSessionDebounced() {
  clearTimeout(sessionTimer);
  sessionTimer = setTimeout(() => {
    const lp = $("leftPane").style.width;
    const rt = $("rightTopPane").style.height;
    Object.assign(state.session, {
      selected_ids: [...state.selectedIds],
      active_id: state.activeId,
      left_tab: document.querySelector('#leftPane .tab.active')?.dataset.pane || "left-output",
      top_tab: document.querySelector('#rightTopPane .tab.active')?.dataset.pane || "rtop-workers",
      bot_tab: document.querySelector('#rightBottomPane .tab.active')?.dataset.pane || "rbot-system",
      frame_filter: $("selOutFilter").value || "all",
      left_pct: lp ? parseFloat(lp) : (state.session.left_pct || 37),
      right_top_pct: rt ? parseFloat(rt) : (state.session.right_top_pct || 52),
      always_on_top: $("chkAlwaysOnTop").checked,
      compact_mode: !!state.compactMode,
      start_at_enabled: $("chkSchedAt").checked,
      start_at_time: $("inpSchedTime").value || "23:00",
      batch_scan_roots: $("inpScanRoot").value.trim() ? [$("inpScanRoot").value.trim()] : (state.session.batch_scan_roots || []),
    });
    invoke("save_session_state", { session: state.session }).catch(() => {});
  }, 220);
}

function scheduleRender() {
  if (state.rafPending) return;
  state.rafPending = true;
  requestAnimationFrame(() => {
    state.rafPending = false;
    renderAll();
  });
}

function playDoneChime() {
  try {
    const ctx = new (window.AudioContext || window.webkitAudioContext)();
    [523.25, 659.25, 783.99].forEach((freq, i) => {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = "sine";
      osc.frequency.value = freq;
      gain.gain.setValueAtTime(0.08, ctx.currentTime + i * 0.11);
      gain.gain.exponentialRampToValueAtTime(0.001, ctx.currentTime + i * 0.11 + 0.3);
      osc.connect(gain); gain.connect(ctx.destination);
      osc.start(ctx.currentTime + i * 0.11);
      osc.stop(ctx.currentTime + i * 0.11 + 0.32);
    });
  } catch (_) {}
}

function fmtBytes(b) {
  if (!b) return "0 B";
  const u = ["B", "KB", "MB", "GB"];
  let i = 0, v = b;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return i === 0 ? `${v} B` : `${v.toFixed(1)} ${u[i]}`;
}

function applyTheme(theme) {
  if (!theme || !theme.tokens) return;
  const r = document.documentElement.style;
  const map = {
    bg_canvas: "--bg-canvas", bg_panel: "--bg-panel", bg_card: "--bg-card",
    bg_input: "--bg-input", bg_input_focus: "--bg-input-focus",
    bg_button: "--bg-button", bg_button_hover: "--bg-button-hover",
    border: "--border", border_strong: "--border-strong",
    accent_primary: "--accent-primary", accent_fg: "--accent-fg",
    accent_selection: "--accent-selection", accent_secondary: "--accent-secondary",
    text_primary: "--text-primary", text_secondary: "--text-secondary",
    text_muted: "--text-muted", success: "--success", warning: "--warning", danger: "--danger",
  };
  for (const [k, cssVar] of Object.entries(map)) {
    if (theme.tokens[k]) r.setProperty(cssVar, theme.tokens[k]);
  }
}

function activeJob() {
  return state.jobs.find((j) => j.id === state.activeId) || state.jobs[0] || null;
}

function activateTabPane(groupSel, paneId) {
  const btn = document.querySelector(`${groupSel} .tab[data-pane="${paneId}"]`);
  if (!btn) return;
  const bar = btn.closest(".tab-bar");
  bar.querySelectorAll(".tab").forEach((t) => t.classList.remove("active"));
  btn.classList.add("active");
  const parentBody = bar.nextElementSibling;
  parentBody.querySelectorAll(":scope > .pane").forEach((p) => p.classList.remove("active"));
  $(paneId)?.classList.add("active");
}

function bindTabsAndSplitters() {
  document.querySelectorAll(".tab-bar").forEach((bar) => {
    bar.querySelectorAll(".tab").forEach((btn) => {
      btn.addEventListener("click", () => {
        bar.querySelectorAll(".tab").forEach((t) => t.classList.remove("active"));
        btn.classList.add("active");
        const parentBody = bar.nextElementSibling;
        parentBody.querySelectorAll(":scope > .pane").forEach((p) => p.classList.remove("active"));
        $(btn.dataset.pane).classList.add("active");
        saveSessionDebounced();
        if (btn.dataset.pane === "rtop-workers") drawGantt(activeJob());
      });
    });
  });

  // Draggable splitters
  const hSpl = $("hSplitter"), leftP = $("leftPane"), three = $("mainThreePanes");
  hSpl.addEventListener("mousedown", (e) => {
    e.preventDefault();
    const move = (ev) => {
      const rect = three.getBoundingClientRect();
      const pct = Math.max(20, Math.min(75, ((ev.clientX - rect.left) / rect.width) * 100));
      leftP.style.width = `${pct}%`;
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      saveSessionDebounced();
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  });

  const vSpl = $("vSplitter"), rTop = $("rightTopPane"), rPane = $("rightPane");
  vSpl.addEventListener("mousedown", (e) => {
    e.preventDefault();
    const move = (ev) => {
      const rect = rPane.getBoundingClientRect();
      const pct = Math.max(20, Math.min(75, ((ev.clientY - rect.top) / rect.height) * 100));
      rTop.style.height = `${pct}%`;
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      saveSessionDebounced();
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  });

  document.querySelectorAll(".modal-close").forEach((b) => {
    b.onclick = () => b.closest(".modal").classList.add("hidden");
  });
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      $("bigPreviewModal").classList.add("hidden");
      $("ctxMenu").classList.add("hidden");
    }
  });
  window.addEventListener("click", () => $("ctxMenu").classList.add("hidden"));
  if (typeof ResizeObserver !== "undefined") {
    const ro = new ResizeObserver(() => scheduleRender());
    ["frameMapCanvas", "ganttCanvas", "rightBottomPane"].forEach((id) => {
      const el = $(id);
      if (el) ro.observe(el);
    });
  }
  window.addEventListener("resize", () => scheduleRender());
}

function showContextMenu(x, y, items) {
  const menu = $("ctxMenu");
  menu.innerHTML = "";
  for (const [label, fn] of items) {
    const b = document.createElement("button");
    b.className = "ctx-item";
    b.textContent = label;
    b.onclick = (ev) => { ev.stopPropagation(); menu.classList.add("hidden"); fn(); };
    menu.appendChild(b);
  }
  menu.style.left = `${Math.min(x, window.innerWidth - 190)}px`;
  menu.style.top = `${Math.min(y, window.innerHeight - items.length * 30 - 12)}px`;
  menu.classList.remove("hidden");
}

const HG_DEFAULT = { mode: "studio", frost: 52, tint: 50, refraction: 67, saturation: 62, surface: 50, flatMaximized: false, freezeBehind: false };

function hgLerpPiecewise(x, v0, v50, v100, mid = 50) {
  const c = Math.max(0, Math.min(100, Number(x) || 0));
  if (c <= mid) return v0 + ((v50 - v0) * c) / mid;
  return v50 + ((v100 - v50) * (c - mid)) / (100 - mid);
}

function loadHgTheme() {
  try {
    return { ...HG_DEFAULT, ...(JSON.parse(localStorage.getItem("rp_hg_theme") || "{}")) };
  } catch (_) {
    return { ...HG_DEFAULT };
  }
}

function applyHgTheme(cfg, persist = true) {
  const t = { ...HG_DEFAULT, ...(cfg || {}) };
  state.hgTheme = t;
  const active = t.mode === "hg_dark" || t.mode === "hg_light";
  const light = t.mode === "hg_light";
  document.body.classList.toggle("hg-active", active);
  document.body.classList.toggle("hg-light", active && light);
  const root = document.documentElement.style;
  if (active) {
    const blurPx = hgLerpPiecewise(t.frost, 0, 10.351, 20.0, 52);
    const sat = hgLerpPiecewise(t.saturation, 1.0, 2.252, 3.0, 62);
    const refract = t.flatMaximized ? 0 : hgLerpPiecewise(t.refraction, 0, 1.6, 2.4, 67);
    const wCard = light
      ? hgLerpPiecewise(t.surface, 0, 0.20, 0.30, 50)
      : hgLerpPiecewise(t.surface, 0, 0.18, 0.40, 50);
    const barAlpha = 0.40 + 0.30 * (t.surface / 100);
    const tintAlpha = light
      ? hgLerpPiecewise(t.tint, 0, 0.70, 0.92, 50)
      : hgLerpPiecewise(t.tint, 0, 0.10, 0.20, 50);
    root.setProperty("--hg-blur", `${blurPx.toFixed(3)}px`);
    root.setProperty("--hg-sat", sat.toFixed(3));
    root.setProperty("--hg-rim", (0.06 + refract * 0.08).toFixed(3));
    root.setProperty("--hg-card-bg", light ? `rgba(255,255,255,${Math.min(0.85, wCard + tintAlpha * 0.45).toFixed(3)})` : `rgba(32,34,42,${Math.min(0.82, wCard + tintAlpha).toFixed(3)})`);
    root.setProperty("--hg-bar-bg", light ? `rgba(255,255,255,${(barAlpha * 0.55).toFixed(3)})` : `rgba(38,41,48,${(barAlpha * 0.65).toFixed(3)})`);
    root.setProperty("--hg-border", light ? "rgba(0,0,0,0.12)" : "rgba(255,255,255,0.14)");
    root.setProperty("--hg-backdrop", light ? "#e8edf3" : "#111318");
  }
  const map = { hgFrost: t.frost, hgTint: t.tint, hgRefraction: t.refraction, hgSaturation: t.saturation, hgSurface: t.surface };
  for (const [id, val] of Object.entries(map)) {
    const el = $(id);
    if (el) el.value = val;
    const lbl = $(id + "Val");
    if (lbl) lbl.textContent = String(val);
  }
  if ($("hgFlatMax")) $("hgFlatMax").checked = !!t.flatMaximized;
  if ($("hgFreezeBehind")) $("hgFreezeBehind").checked = !!t.freezeBehind;
  if (persist) {
    try { localStorage.setItem("rp_hg_theme", JSON.stringify(t)); } catch (_) {}
  }
}

function applyCompactMode(compact, persist = true) {
  state.compactMode = !!compact;
  const shell = document.querySelector(".app-shell");
  if (shell) shell.classList.toggle("compact-mode", state.compactMode);
  const logPane = $("rtop-log");
  const slot = $("compactLogSlot");
  const rtopBody = document.querySelector("#rightTopPane .tab-body");
  if (logPane && slot && rtopBody) {
    if (state.compactMode) {
      slot.appendChild(logPane);
      logPane.classList.add("active");
      const savedH = Number(localStorage.getItem("rp_compact_log_h") || 0);
      if (savedH >= 80) slot.style.flex = `0 0 ${savedH}px`;
    } else {
      rtopBody.appendChild(logPane);
      const activeRtop = document.querySelector('#rightTopPane .tab.active')?.dataset?.pane;
      logPane.classList.toggle("active", activeRtop === "rtop-log");
    }
  }
  const setPane = $("rbot-settings");
  const setSlot = $("left-settings");
  const rbotBody = document.querySelector("#rightBottomPane .tab-body");
  if (setPane && setSlot && rbotBody) {
    if (state.compactMode) {
      setSlot.appendChild(setPane);
      const activeLeft = document.querySelector('#leftPane .tab.active')?.dataset?.pane;
      setPane.classList.toggle("active", activeLeft === "left-settings");
    } else {
      rbotBody.appendChild(setPane);
      const activeRbot = document.querySelector('#rightBottomPane .tab.active')?.dataset?.pane;
      setPane.classList.toggle("active", activeRbot === "rbot-settings");
      if (document.querySelector('#leftPane .tab.active')?.dataset?.pane === "left-settings") {
        document.querySelector('#leftPane .tab[data-pane="left-output"]')?.click();
      }
    }
  }
  const btn = $("btnToggleCompact");
  if (btn) btn.title = state.compactMode ? "Expand to Full Mode" : "Collapse to Compact Mode";
  invoke("set_compact_mode", { compact: state.compactMode }).catch(() => {});
  if (persist) saveSessionDebounced();
  scheduleRender();
}

function resolveShotOutputPath(job) {
  const raw = job?.outputs?.[0]?.[1] || "";
  if (!raw) return "";
  const isAbs = /^([A-Za-z]:[\\/]|\\\\|\/)/.test(raw);
  if (isAbs || !job?.script) return raw;
  const nk = job.script.replace(/\\/g, "/");
  const idx = nk.lastIndexOf("/");
  if (idx < 0) return raw;
  return nk.slice(0, idx + 1) + raw.replace(/^\.[\\/]/, "");
}

function renderCardsAndHeader() {
  const wrap = $("queueCardsWrap");
  const scroll = $("cardsScroll");
  wrap.classList.toggle("hidden", state.jobs.length === 0);
  scroll.innerHTML = "";

  for (const job of state.jobs) {
    const card = document.createElement("div");
    const isSel = state.selectedIds.has(job.id) || (activeJob()?.id === job.id);
    const pct = job.frames_total ? Math.round((job.frames_done * 100) / job.frames_total) : 0;
    card.className = `shot-card ${job.state === "done" ? "done" : ""} ${job.state === "failed" ? "failed" : ""} ${isSel ? "selected" : ""}`;
    if (job.error) card.title = job.error;
    card.innerHTML = `
      <div class="shot-head">
        <input type="checkbox" ${state.selectedIds.has(job.id) ? "checked" : ""} />
        <span class="shot-title">${job.number}. ${job.name}</span>
      </div>
      <div class="shot-sub"><span>${job.range_text}</span><span>${job.state} (${job.frames_done}/${job.frames_total})</span></div>
      <div class="shot-prog"><div class="shot-prog-fill" style="width:${pct}%"></div></div>
    `;
    card.querySelector("input").addEventListener("change", (ev) => {
      if (ev.target.checked) state.selectedIds.add(job.id); else state.selectedIds.delete(job.id);
      syncActionButtons();
    });
    card.addEventListener("click", (ev) => {
      if (ev.target.tagName === "INPUT") return;
      state.activeId = job.id;
      if (!ev.ctrlKey) state.selectedIds.clear();
      state.selectedIds.add(job.id);
      saveSessionDebounced();
      renderAll();
    });
    card.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      state.activeId = job.id;
      if (!state.selectedIds.has(job.id)) {
        state.selectedIds.clear();
        state.selectedIds.add(job.id);
      }
      saveSessionDebounced();
      renderCardsAndHeader();
      showContextMenu(ev.clientX, ev.clientY, [
        [job.state === "done" ? "Render Again" : "Render Shot", () => invoke("start_render_jobs", { ids: [job.id], allFramesAgain: job.state === "done" })],
        ["Open Output Folder", () => { const p = resolveShotOutputPath(job); p && invoke("open_path_in_os", { path: p }); }],
        ["Open in OpenRV", () => job.outputs[0] && invoke("open_in_openrv", { sources: [job.outputs[0][1]] })],
        ["Copy Output Path", () => job.outputs[0] && navigator.clipboard?.writeText(job.outputs[0][1])],
        ["Check Frames", () => invoke("check_job_frames", { id: job.id })],
        ["Check Pixels (EXR)", () => invoke("check_job_pixels_cmd", { id: job.id })],
        ["Remove from Queue", () => invoke("remove_jobs", { ids: [job.id] })],
      ]);
    });
    scroll.appendChild(card);
  }
  syncActionButtons();
}

function syncActionButtons() {
  const picks = state.jobs.filter((j) => state.selectedIds.has(j.id));
  const targets = picks.length ? picks : (activeJob() ? [activeJob()] : []);
  const startable = targets.some((j) => ["ready", "stopped", "failed", "done"].includes(j.state));
  const hasDone = targets.some((j) => j.state === "done");
  const anyRendering = state.jobs.some((j) => j.state === "rendering");
  $("renderControlFrame").classList.toggle("rendering", anyRendering);
  $("btnRender").textContent = hasDone ? "Render again" : "Render";
  $("btnRender").disabled = targets.length === 0 || !startable;
  $("btnRenderFarm").disabled = targets.length === 0 || !startable;
  $("btnPause").disabled = !targets.some((j) => j.state === "rendering" || j.state === "paused");
  $("btnStop").disabled = !targets.some((j) => ["rendering", "paused", "waiting", "starting"].includes(j.state));
  $("btnPublish").textContent = picks.length > 1 ? `Send To Data (${picks.length})` : "Send To Data";
}

function fmtDuration(secs) {
  if (!secs || secs < 0 || !Number.isFinite(secs)) return "—";
  const s = Math.round(secs);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}` : `${m}:${String(r).padStart(2, "0")}`;
}

function updateSummaryTiles(job) {
  if (!job) {
    $("tFrames").textContent = "0 / 0";
    $("tFramesSub").textContent = "0 % · 0 rendering";
    $("tElapsed").textContent = "—";
    $("tEta").textContent = "—";
    $("tSpeed").textContent = "—";
    $("tAvg").textContent = "—";
    $("tWorkers").textContent = "0 / 0";
    $("tWorkersSub").textContent = "0 rendering";
    $("tCheckFrames").textContent = "—";
    $("tCheckFramesSub").textContent = "0 checked";
    $("tCheckPixels").textContent = "—";
    $("tCheckPixelsSub").textContent = "0 checked";
    return;
  }
  const fVals = Object.values(job.frames || {});
  const pct = job.frames_total ? Math.round((job.frames_done * 100) / job.frames_total) : 0;
  const renderingFrames = fVals.filter((f) => f.state === "rendering").length;
  const activeW = (job.workers || []).filter((w) => w.state === "busy" || w.state === "loading").length;
  $("tFrames").textContent = `${job.frames_done} / ${job.frames_total}`;
  $("tFramesSub").textContent = `${pct} % · ${renderingFrames} rendering`;
  $("tWorkers").textContent = `${activeW} / ${job.workers_target}`;
  $("tWorkersSub").textContent = `${activeW} rendering`;

  const elapsed = job.started_at ? ((job.ended_at || (Date.now() / 1000)) - job.started_at) : 0;
  $("tElapsed").textContent = job.started_at ? fmtDuration(elapsed) : "—";

  const doneTimed = fVals.filter((f) => f.state === "done" && typeof f.secs === "number" && f.secs > 0);
  const avgSec = doneTimed.length ? (doneTimed.reduce((a, f) => a + f.secs, 0) / doneTimed.length) : 0;
  $("tAvg").textContent = avgSec > 0 ? `${avgSec.toFixed(1)} s` : "—";

  const remFrames = Math.max(0, job.frames_total - job.frames_done);
  const conc = Math.max(1, activeW || job.workers_target || 1);
  if (doneTimed.length > 0 && elapsed > 0.5) {
    const fpm = (doneTimed.length / elapsed) * 60.0;
    const fpsRate = doneTimed.length / elapsed;
    $("tSpeed").textContent = `${fpm.toFixed(1)} /m (${fpsRate.toFixed(2)} /s)`;
    $("tEta").textContent = remFrames === 0 ? "0:00" : fmtDuration(remFrames / fpsRate);
  } else if (avgSec > 0 && remFrames > 0) {
    $("tSpeed").textContent = `${((60.0 * conc) / avgSec).toFixed(1)} /m`;
    $("tEta").textContent = fmtDuration((remFrames * avgSec) / conc);
  } else {
    $("tSpeed").textContent = "—";
    $("tEta").textContent = "—";
  }

  const cfChecked = fVals.filter((f) => f.check_frames === "ok" || f.check_frames === "missing").length;
  const cfOk = fVals.filter((f) => f.check_frames === "ok").length;
  const cfMissing = fVals.filter((f) => f.check_frames === "missing").length;
  $("tCheckFrames").textContent = cfChecked ? `${cfOk} ok · ${cfMissing} miss` : "—";
  $("tCheckFramesSub").textContent = `${cfChecked} checked`;

  const cpChecked = fVals.filter((f) => f.check_pixels && f.check_pixels !== "not checked").length;
  const cpBad = fVals.filter((f) => f.check_pixels && f.check_pixels !== "not checked" && f.check_pixels !== "ok").length;
  $("tCheckPixels").textContent = cpChecked ? (cpBad ? `${cpBad} bad` : "ok") : "—";
  $("tCheckPixelsSub").textContent = `${cpChecked} checked`;
}

function renderActiveJobViews() {
  const job = activeJob();
  if (!job) {
    $("lblSlate").textContent = "off";
    $("lblFramerange").textContent = "-";
    updateSummaryTiles(null);
    $("framesBody").innerHTML = "";
    $("chunksBody").innerHTML = "";
    $("detailsHtml").textContent = "Drop .nk / folders anywhere to add renders.";
    drawFrameMap(null);
    drawGantt(null);
    return;
  }

  $("lblSlate").textContent = job.slate ? "on" : "off";
  $("lblFramerange").textContent = job.range_text;
  $("lblProcesses").textContent = job.workers_target;
  $("lblThreads").textContent = job.threads;
  $("lblCache").textContent = `${job.ram_gb} GB`;
  $("lblChunk").textContent = job.chunk_size;
  updateSummaryTiles(job);

  // Job tab sync
  $("jSlate").checked = !!job.slate;
  $("jFramerange").value = job.range_text;
  $("jWorkers").value = job.workers_target;
  $("jThreads").value = job.threads;
  $("jRam").value = job.ram_gb;
  $("jChunk").value = job.chunk_size;

  // Output Frames table
  const filter = $("selOutFilter").value;
  const fEntries = Object.values(job.frames || {}).filter((fr) => {
    if (filter === "rendered") return fr.state === "done" || fr.state === "skipped";
    if (filter === "problems") return fr.state === "failed" || fr.state === "small";
    return true;
  });
  const missing = Object.values(job.frames || {}).filter((f) => f.state === "queued").length;
  const small = Object.values(job.frames || {}).filter((f) => f.state === "small").length;
  const totalBytes = Object.values(job.frames || {}).reduce((a, f) => a + (f.size_bytes || 0), 0);
  $("outSummary").textContent = `${job.frames_total} frames · ${job.frames_done} on disk · ${missing} missing · ${small} suspiciously small · ${fmtBytes(totalBytes)} on disk`;

  const framesSig = `${job.id}|${filter}|${job.frames_done}|${fEntries.length}|${fEntries.map((f) => f.state + (f.secs || "") + f.check_pixels).join(",")}`;
  if (state.lastFramesSig !== framesSig) {
    state.lastFramesSig = framesSig;
    $("framesBody").innerHTML = fEntries
      .map((f) => `<tr data-frame="${f.frame}"><td>${f.frame}</td><td>${f.state}</td><td>${f.chunk}</td><td>${f.worker}</td><td>${f.secs ? f.secs.toFixed(2) + " s" : ""}</td><td>${f.size_bytes ? fmtBytes(f.size_bytes) : ""}</td><td>${f.check_frames}</td><td>${f.check_pixels}</td></tr>`)
      .join("");
    $("framesBody").querySelectorAll("tr").forEach((tr) => {
      tr.onclick = () => showFramePreview(Number(tr.dataset.frame));
    });
  }

  // Chunks table
  $("chunksBody").innerHTML = (job.chunks || [])
    .map((c) => {
      const spf = c.done_count > 0 ? (c.elapsed_secs / c.done_count).toFixed(2) + " s" : "-";
      return `<tr><td>${c.label}</td><td>${c.range_text}</td><td>${c.frames.length}</td><td>${c.state}</td><td>${c.worker}</td><td>${c.done_count} / ${c.frames.length}</td><td>${c.elapsed_secs.toFixed(1)} s</td><td>${spf}</td><td>${c.note}</td></tr>`;
    })
    .join("");

  // Details
  const outs = (job.outputs || []).map(([n, p]) => `<li><b>${n}:</b> ${p}</li>`).join("");
  $("detailsHtml").innerHTML = `<h3>${job.name}</h3><p><b>Script:</b> ${job.script}</p><p><b>Snapshot:</b> ${job.snapshot}</p><p><b>Nuke:</b> ${job.nuke_exe}</p><p><b>Range:</b> ${job.range_text} (${job.frames_total} frames) · <b>FPS:</b> ${job.fps}</p><ul>${outs}</ul>`;

  // Log (highlight cache HIT green except path, warnings yellow, errors red)
  const lf = $("selLogFilter").value;
  const lines = (job.logs || []).filter((l) => {
    if (lf === "err") return /error|fail|warn|!!/i.test(l);
    if (lf === "app") return !l.startsWith("[W");
    return true;
  });
  const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  $("workerLogBox").innerHTML = lines
    .map((l) => {
      if (/Local Cache HIT/i.test(l)) {
        const idx = l.indexOf("(");
        if (idx > 0) return `<span style="color:#4ade80">${esc(l.slice(0, idx))}</span>${esc(l.slice(idx))}`;
        return `<span style="color:#4ade80">${esc(l)}</span>`;
      }
      if (/warn|\[VRAM Guard\]/i.test(l)) return `<span style="color:#facc15">${esc(l)}</span>`;
      if (/\b(error|fail|traceback)\b|!!/i.test(l)) return `<span style="color:#f87171">${esc(l)}</span>`;
      return esc(l);
    })
    .join("\n");
  $("workerLogBox").scrollTop = $("workerLogBox").scrollHeight;

  // System Process Table
  $("sysProcBody").innerHTML = (job.workers || [])
    .map((w) => {
      const stStyle = w.state === "vram_wait" ? ' style="color:#f59e0b;font-weight:600"' : "";
      return `<tr><td>${w.wid}</td><td>${w.script_name}</td><td>${job.script.split("/").pop()}</td><td${stStyle}>${w.state}</td><td>${w.cpu_pct.toFixed(0)}%</td><td>${w.ram_gb.toFixed(1)} GB</td><td>${w.cache_str}</td><td>${w.gpu_pct.toFixed(0)}%</td><td>${w.vram_gb.toFixed(1)} GB</td><td>${w.frames_done}</td><td>${w.last_frame_secs ? w.last_frame_secs.toFixed(1) + "s" : ""}</td><td>${w.avg_frame_secs ? w.avg_frame_secs.toFixed(1) + "s" : ""}</td><td>${Math.round(Date.now() / 1000 - w.started_at)}s</td></tr>`;
    })
    .join("");

  // Slider
  const fkeys = Object.keys(job.frames || {}).map(Number);
  $("frameSlider").min = 0;
  $("frameSlider").max = Math.max(0, fkeys.length - 1);

  drawFrameMap(job);
  drawGantt(job);
}

function hiDpiCanvas(cv, fallbackW, fallbackH) {
  const dpr = window.devicePixelRatio || 1;
  const rect = cv.getBoundingClientRect();
  const w = Math.max(10, Math.round(rect.width || cv.clientWidth || fallbackW));
  const h = Math.max(10, Math.round(rect.height || cv.clientHeight || fallbackH));
  const bw = Math.round(w * dpr);
  const bh = Math.round(h * dpr);
  if (cv.width !== bw || cv.height !== bh) {
    cv.width = bw;
    cv.height = bh;
  }
  const ctx = cv.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  return { ctx, w, h };
}

function drawFrameMap(job) {
  const cv = $("frameMapCanvas");
  const { ctx, w, h } = hiDpiCanvas(cv, 800, 24);
  ctx.clearRect(0, 0, w, h);
  if (!job || !job.frames_total) return;

  const colors = { queued: "#3B404C", rendering: "#F3C669", done: "#4ADE80", skipped: "#3E7B7A", small: "#F59E0B", failed: "#FB7185" };
  const chunks = job.chunks || [];
  if (!chunks.length) return;

  const gap = 3;
  const totalGaps = Math.max(0, chunks.length - 1) * gap;
  const usableW = Math.max(10, w - totalGaps);
  let x = 0;

  const secsArr = Object.values(job.frames || {}).map((f) => f.secs).filter((s) => typeof s === "number" && s > 0).sort((a, b) => a - b);
  const medSec = secsArr.length ? secsArr[Math.floor(secsArr.length / 2)] : 0;

  for (const c of chunks) {
    const cw = Math.max(6, (c.frames.length / job.frames_total) * usableW);
    const fw = cw / Math.max(1, c.frames.length);
    c.frames.forEach((fnum, idx) => {
      const fr = job.frames[fnum];
      let fill = colors[fr?.state] || "#3B404C";
      if (fr?.state === "done" && medSec > 0 && fr.secs > medSec * 2.0) {
        fill = "#FB923C"; // Render-time heatmap highlight for slow outlier frames
      }
      ctx.fillStyle = fill;
      ctx.fillRect(x + idx * fw, 2, Math.max(1, fw - 0.5), h - 4);
    });
    ctx.strokeStyle = "#18191D";
    ctx.lineWidth = 1;
    ctx.strokeRect(x, 2, cw, h - 4);
    if (cw >= 24) {
      ctx.fillStyle = "#E5E7EB";
      ctx.font = "600 10px Segoe UI";
      ctx.fillText(c.label, x + 4, 15);
    }
    x += cw + gap;
  }
}

function drawGantt(job) {
  const cv = $("ganttCanvas");
  const { ctx, w, h } = hiDpiCanvas(cv, 600, 220);
  ctx.clearRect(0, 0, w, h);
  const workers = job?.workers || [];
  $("ganttPh").classList.toggle("hidden", workers.length > 0);
  if (!workers.length) return;

  const t0 = Math.min(...workers.map((wk) => wk.started_at));
  const t1 = Math.max(Date.now() / 1000, t0 + 10);
  const rowH = 24;
  workers.forEach((wk, idx) => {
    const y = 8 + idx * (rowH + 6);
    ctx.fillStyle = "#9BA1AE";
    ctx.font = "600 11px Segoe UI";
    ctx.fillText(wk.wid, 8, y + 16);
    for (const seg of wk.segments || []) {
      const x0 = 46 + ((seg.start - t0) / (t1 - t0)) * (w - 60);
      const x1 = 46 + (((seg.end || Date.now() / 1000) - t0) / (t1 - t0)) * (w - 60);
      const sw = Math.max(6, x1 - x0);
      ctx.fillStyle = seg.kind === "load" ? "#4B5563" : (seg.state === "rendering" ? "#F3C669" : "#4ADE80");
      ctx.fillRect(x0, y + 2, sw, rowH - 4);
      if (sw >= 26) {
        ctx.fillStyle = "#111827";
        ctx.font = "600 10.5px Segoe UI";
        ctx.fillText(seg.label, x0 + 4, y + 15);
      }
    }
  });
}

function drawWaveSparkline(canvasId, values, maxVal, color) {
  const cv = $(canvasId);
  if (!cv) return;
  const { ctx, w, h } = hiDpiCanvas(cv, 180, 42);
  ctx.clearRect(0, 0, w, h);
  if (values.length < 2) return;

  const pts = values.map((v, i) => ({
    x: (i / (values.length - 1)) * w,
    y: h - 3 - (Math.min(maxVal, Math.max(0, v)) / Math.max(1e-6, maxVal)) * (h - 8),
  }));

  ctx.beginPath();
  ctx.moveTo(pts[0].x, pts[0].y);
  for (let i = 0; i < pts.length - 1; i++) {
    const xc = (pts[i].x + pts[i + 1].x) / 2;
    const yc = (pts[i].y + pts[i + 1].y) / 2;
    ctx.quadraticCurveTo(pts[i].x, pts[i].y, xc, yc);
  }
  ctx.lineTo(pts[pts.length - 1].x, pts[pts.length - 1].y);

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.6;
  ctx.stroke();

  const grad = ctx.createLinearGradient(0, 0, 0, h);
  grad.addColorStop(0, color + "40");
  grad.addColorStop(1, color + "00");
  ctx.lineTo(w, h);
  ctx.lineTo(0, h);
  ctx.closePath();
  ctx.fillStyle = grad;
  ctx.fill();
}

function previewCacheKey(rec) {
  const bypass = $("chkColorBypass").checked;
  const ev = bypass ? 0 : Number($("rngExposure").value) / 10.0;
  const cs = bypass ? "srgb" : $("selColorSpace").value;
  const lut = (!bypass && $("chkLutEnable").checked) ? $("inpLutPath").value : "";
  const str = Number($("rngLutStrength").value) / 100.0;
  const ch = $("selChannel")?.value || "rgb";
  return { bypass, ev, cs, lut, str, ch, key: `${rec.output_path}|${ev}|${cs}|${lut}|${str}|${ch}` };
}

function drawPreviewBitmap(bmp) {
  state.lastBmpA = bmp;
  for (const [cid, ph] of [["previewCanvas", "previewPlaceholder"], ["colorPreviewCanvas", "colorPreviewPh"]]) {
    const cv = $(cid);
    if (cv.width !== bmp.width || cv.height !== bmp.height) {
      cv.width = bmp.width;
      cv.height = bmp.height;
    }
    const ctx = cv.getContext("2d");
    ctx.drawImage(bmp, 0, 0);
    if (cid === "previewCanvas" && state.abEnabled && state.abBmpB) {
      const splitX = Math.round(cv.width * state.abRatio);
      ctx.drawImage(state.abBmpB, splitX, 0, cv.width - splitX, cv.height, splitX, 0, cv.width - splitX, cv.height);
      const box = $("previewBox").getBoundingClientRect();
      const cvRect = cv.getBoundingClientRect();
      const lineX = (cvRect.left - box.left) + cvRect.width * state.abRatio;
      $("abWipeLine").style.left = `${Math.round(lineX)}px`;
      $("abWipeLine").classList.remove("hidden");
    } else if (cid === "previewCanvas") {
      $("abWipeLine").classList.add("hidden");
    }
    $(ph).classList.add("hidden");
  }
}

async function decodeFrameToCache(rec, opts) {
  if (state.previewCache.has(opts.key)) return state.previewCache.get(opts.key);
  const raw = await invoke("preview_exr_frame", {
    path: rec.output_path,
    exposureEv: opts.ev,
    colorSpace: opts.cs,
    lutPath: opts.lut,
    lutStrength: opts.str,
    channel: opts.ch || "rgb",
  });
  const buf = raw instanceof ArrayBuffer ? raw : new Uint8Array(raw).buffer;
  const view = new DataView(buf);
  const width = view.getUint32(0, true);
  const height = view.getUint32(4, true);
  const rgba = new Uint8ClampedArray(buf, 8, width * height * 4);
  const imgData = new ImageData(rgba, width, height);
  const bmp = await createImageBitmap(imgData);
  if (state.previewCache.size >= 120) {
    const oldest = state.previewCache.keys().next().value;
    state.previewCache.get(oldest)?.close?.();
    state.previewCache.delete(oldest);
  }
  state.previewCache.set(opts.key, bmp);
  return bmp;
}

async function showFramePreview(frameNum) {
  const job = activeJob();
  if (!job || !job.frames[frameNum]) return;
  state.selectedFrame = frameNum;
  $("lblFrameNum").textContent = frameNum;
  const fkeys = Object.keys(job.frames || {}).map(Number);
  const fidx = fkeys.indexOf(frameNum);
  if (fidx >= 0) $("frameSlider").value = fidx;

  const rec = job.frames[frameNum];
  if (!rec.output_path) return;
  const opts = previewCacheKey(rec);
  const cached = state.previewCache.get(opts.key);
  if (cached) {
    drawPreviewBitmap(cached);
    return;
  }
  if (state.previewBusy) {
    state.pendingPreviewFrame = frameNum;
    return;
  }
  state.previewBusy = true;
  try {
    const bmp = await decodeFrameToCache(rec, opts);
    if (state.selectedFrame === frameNum) drawPreviewBitmap(bmp);
  } catch (_) {
  } finally {
    state.previewBusy = false;
    if (state.pendingPreviewFrame !== null && state.pendingPreviewFrame !== frameNum) {
      const next = state.pendingPreviewFrame;
      state.pendingPreviewFrame = null;
      showFramePreview(next);
    } else {
      state.pendingPreviewFrame = null;
    }
  }
}

function extractNukeVersion(path) {
  const m = String(path || "").match(/Nuke(\d+(?:\.\d+)?)/i);
  return m ? m[1] : "";
}

function detectNukeLabel(path) {
  const v = extractNukeVersion(path);
  return v ? `Nuke ${v}` : "Nuke";
}

function getConfiguredNukeExes() {
  const out = [];
  const add = (p) => {
    const clean = String(p || "").trim().replace(/\\/g, "/");
    if (clean && !out.some((x) => x.toLowerCase() === clean.toLowerCase())) out.push(clean);
  };
  document.querySelectorAll("#nukeExeList .nuke-exe-input").forEach((inp) => add(inp.value));
  return out;
}

function renderNukeExeList(list) {
  const wrap = $("nukeExeList");
  if (!wrap) return;
  wrap.innerHTML = "";
  (list || []).forEach((p) => {
    const row = document.createElement("div");
    row.className = "nuke-exe-row";
    row.innerHTML = `<span class="nuke-ver-badge">${detectNukeLabel(p)}</span><input class="inp-txt grow nuke-exe-input" value="${String(p || "").replace(/"/g, "&quot;")}" placeholder="Path to Nuke executable (.exe / .app / binary)" /><button class="btn btn-sm nuke-exe-browse" type="button">Browse…</button><button class="btn btn-sm nuke-exe-del" type="button" title="Remove">✕</button>`;
    const inp = row.querySelector(".nuke-exe-input");
    const badge = row.querySelector(".nuke-ver-badge");
    inp.onchange = () => {
      badge.textContent = detectNukeLabel(inp.value);
      saveSettingsDebounced();
    };
    row.querySelector(".nuke-exe-browse").onclick = async () => {
      const picked = await invoke("browse_nuke_executable");
      if (picked) {
        inp.value = picked;
        badge.textContent = detectNukeLabel(picked);
        saveSettingsDebounced();
      }
    };
    row.querySelector(".nuke-exe-del").onclick = () => {
      row.remove();
      saveSettingsDebounced();
    };
    wrap.appendChild(row);
  });
}

function matchLiveNukeExe(liveExe) {
  const pool = [];
  const add = (p) => {
    const clean = String(p || "").trim().replace(/\\/g, "/");
    if (clean && !pool.some((x) => x.toLowerCase() === clean.toLowerCase())) pool.push(clean);
  };
  add($("setNukeExe")?.value);
  getConfiguredNukeExes().forEach(add);
  (state.nukeExes || []).forEach(add);
  if (liveExe) {
    const norm = String(liveExe).replace(/\\/g, "/");
    const exact = pool.find((x) => x.toLowerCase() === norm.toLowerCase());
    if (exact) return exact;
    const ver = extractNukeVersion(norm);
    if (ver) {
      const byVer = pool.find((x) => extractNukeVersion(x) === ver);
      if (byVer) return byVer;
      const major = ver.split(".")[0];
      const byMajor = pool.find((x) => extractNukeVersion(x).split(".")[0] === major);
      if (byMajor) return byMajor;
    }
    add(norm);
    return norm;
  }
  return pool[0] || "";
}

async function openWritePicker(scriptPath, liveExe = "") {
  const info = await invoke("inspect_nk_script", { path: scriptPath, includeDisabled: false });
  const pf = await invoke("run_preflight", { path: scriptPath, first: info.first_frame, last: info.last_frame });
  state.wpData = { scriptPath, info, pf, liveExe };
  $("writeScriptLbl").textContent = scriptPath;
  const wpSel = $("wpNukeExe");
  if (wpSel) {
    const options = [];
    const addOpt = (p) => {
      const clean = String(p || "").trim().replace(/\\/g, "/");
      if (clean && !options.some((x) => x.toLowerCase() === clean.toLowerCase())) options.push(clean);
    };
    addOpt($("setNukeExe")?.value);
    getConfiguredNukeExes().forEach(addOpt);
    (state.nukeExes || []).forEach(addOpt);
    if (liveExe) addOpt(liveExe);
    const chosen = matchLiveNukeExe(liveExe);
    wpSel.innerHTML = options.map((p) => `<option value="${p.replace(/"/g, "&quot;")}">${detectNukeLabel(p)} — ${p}</option>`).join("");
    if (chosen) wpSel.value = chosen;
  }
  $("wpRange").value = `${info.first_frame}-${info.last_frame}`;
  $("wpNukex").checked = !!state.settings.use_nukex;
  $("wpGpu").checked = !!state.settings.use_gpu;
  $("wpProxy").checked = !!state.settings.proxy_mode;
  $("wpSlate").checked = false;

  const banner = $("writeMismatchBanner");
  const fixBtn = $("wpAutoFix");
  if (pf.write_mismatches?.length) {
    banner.textContent = "Write mismatch: " + pf.write_mismatches.map((m) => `${m.write_name} (${m.reason})`).join("; ");
    banner.classList.remove("hidden");
    fixBtn.classList.remove("hidden");
  } else {
    banner.classList.add("hidden");
    fixBtn.classList.add("hidden");
  }
  $("writeBody").innerHTML = (info.writes || [])
    .map((w, i) => `<tr><td><input type="checkbox" data-i="${i}" checked /></td><td>${w.name}</td><td>${w.class}</td><td>${w.first}-${w.last}</td><td>${w.output}</td></tr>`)
    .join("");
  $("writeModal").classList.remove("hidden");
}

async function commitWritePicker(renderNow) {
  const { scriptPath, info } = state.wpData;
  const chks = [...$("writeBody").querySelectorAll("input:checked")];
  const writes = chks.map((c) => info.writes[Number(c.dataset.i)]);
  if (!writes.length) return;
  const job = await invoke("add_job_from_script", {
    name: scriptPath.split("/").pop().replace(/\.nk.*$/i, ""),
    script: scriptPath,
    rangeText: $("wpRange").value.trim(),
    outputs: writes.map((w) => [w.name, w.output]),
    nukeExe: ($("wpNukeExe") && $("wpNukeExe").value) || $("setNukeExe").value,
    slate: $("wpSlate").checked,
    useNukex: $("wpNukex").checked,
    useGpu: $("wpGpu").checked,
    proxyMode: $("wpProxy").checked,
    useLocalFileCache: !!state.settings.use_local_file_cache,
    autoUpdateLocalization: !!state.settings.auto_update_localization,
  });
  state.activeId = job.id;
  state.selectedIds = new Set([job.id]);
  $("writeModal").classList.add("hidden");
  if (renderNow) await invoke("start_render_jobs", { ids: [job.id], allFramesAgain: false });
}

function renderAll() {
  renderCardsAndHeader();
  renderActiveJobViews();
}

function updateTelemetryUI(t) {
  if (!t) return;
  $("sCpu").innerHTML = `${t.cpu_pct.toFixed(0)}<span class="wave-unit">%</span>`;
  $("sCpuSub").textContent = `${t.cpu_ghz.toFixed(2)} GHz · ${t.gpu_temp_c ? t.gpu_temp_c.toFixed(0) + " °C" : t.core_pcts.length + " threads"}`;
  $("sRamMax").textContent = `${t.ram_total_gb.toFixed(1)} GB`;
  $("sRam").innerHTML = `${t.ram_used_gb.toFixed(1)}<span class="wave-unit"> / ${t.ram_total_gb.toFixed(1)} GB</span>`;
  $("sRamSub").textContent = `${t.ram_pct.toFixed(0)}%`;
  const diskTotal = t.disk_write_mb_s + t.disk_read_mb_s;
  $("sDisk").innerHTML = `${diskTotal.toFixed(1)}<span class="wave-unit"> MB/s</span>`;
  $("sDiskSub").textContent = `R: ${t.disk_read_mb_s.toFixed(1)} · W: ${t.disk_write_mb_s.toFixed(1)} MB/s`;
  $("sNet").innerHTML = `${t.net_mb_s.toFixed(2)}<span class="wave-unit"> MB/s</span>`;
  $("sGpu").innerHTML = `${t.gpu_pct.toFixed(0)}<span class="wave-unit">%</span>`;
  $("sGpuSub").textContent = `${t.gpu_power_w.toFixed(0)} W · VRAM ${t.vram_pct.toFixed(0)}%`;
  $("coreGridLabel").textContent = `CPU threads (${t.core_pcts.length})`;

  const grid = $("coreGrid");
  if (grid.children.length !== t.core_pcts.length) {
    grid.innerHTML = t.core_pcts.map((v) => `<div class="core-bar"><div class="core-fill" style="height:${Math.min(100, v)}%"></div></div>`).join("");
  } else {
    t.core_pcts.forEach((v, i) => {
      const fill = grid.children[i]?.firstElementChild;
      if (fill) fill.style.height = `${Math.min(100, v)}%`;
    });
  }
  const cLabel = $("compactSysLabel");
  if (cLabel) {
    cLabel.textContent = `CPU ${t.cpu_pct.toFixed(0)}% · RAM ${t.ram_used_gb.toFixed(0)}/${t.ram_total_gb.toFixed(0)}G · GPU ${t.gpu_pct.toFixed(0)}%`;
  }
  const cGrid = $("compactCoreGrid");
  if (cGrid) {
    if (cGrid.children.length !== t.core_pcts.length) {
      cGrid.innerHTML = t.core_pcts.map((v) => `<div class="core-bar"><div class="core-fill" style="height:${Math.min(100, v)}%"></div></div>`).join("");
    } else {
      t.core_pcts.forEach((v, i) => {
        const fill = cGrid.children[i]?.firstElementChild;
        if (fill) fill.style.height = `${Math.min(100, v)}%`;
      });
    }
  }

  state.loadHist.push({ cpu: t.cpu_pct, ram: t.ram_pct, gpu: t.gpu_pct, disk: diskTotal, net: t.net_mb_s });
  if (state.loadHist.length > 60) state.loadHist.shift();
  drawWaveSparkline("wvCpu", state.loadHist.map((x) => x.cpu), 100, "#38BDF8");
  drawWaveSparkline("wvRam", state.loadHist.map((x) => x.ram), 100, "#A78BFA");
  drawWaveSparkline("wvDisk", state.loadHist.map((x) => x.disk), 50, "#F59E0B");
  drawWaveSparkline("wvNet", state.loadHist.map((x) => x.net), 5, "#34D399");
  drawWaveSparkline("wvGpu", state.loadHist.map((x) => x.gpu), 100, "#F472B6");
}

async function init() {
  try {
    bindTabsAndSplitters();
    const data = await invoke("get_initial_state");
    state.settings = data.settings || {};
    state.session = data.session || {};
    state.jobs = data.jobs || [];
    state.nukeExes = data.nuke_exes || [];
    state.manuals = data.manuals || [];

    // Restore active & selected shots from session
    const jobIds = new Set(state.jobs.map((j) => j.id));
    if (state.session.selected_ids?.length) {
      state.selectedIds = new Set(state.session.selected_ids.filter((id) => jobIds.has(id)));
    }
    if (state.session.active_id && jobIds.has(state.session.active_id)) {
      state.activeId = state.session.active_id;
    } else if (state.jobs.length) {
      state.activeId = state.jobs[0].id;
    }

    // Restore splitters, tabs, pin, start-at, batch scan root
    if (state.session.left_pct) $("leftPane").style.width = `${state.session.left_pct}%`;
    if (state.session.right_top_pct) $("rightTopPane").style.height = `${state.session.right_top_pct}%`;
    if (state.session.left_tab) activateTabPane('#leftPane', state.session.left_tab);
    if (state.session.top_tab) activateTabPane('#rightTopPane', state.session.top_tab);
    if (state.session.bot_tab) activateTabPane('#rightBottomPane', state.session.bot_tab);
    if (state.session.frame_filter) $("selOutFilter").value = state.session.frame_filter;
    $("chkAlwaysOnTop").checked = !!state.session.always_on_top;
    if (state.session.compact_mode) {
      applyCompactMode(true, false);
    }
    $("chkSchedAt").checked = !!state.session.start_at_enabled;
    if (state.session.start_at_time) $("inpSchedTime").value = state.session.start_at_time;
    $("inpSchedTime").disabled = !$("chkSchedAt").checked;
    if (state.session.batch_scan_roots?.length) $("inpScanRoot").value = state.session.batch_scan_roots[0];

  applyTheme(data.theme);

  if (data.kitsu_session?.authenticated) {
    const pname = data.kitsu_session.active_project_name || data.settings?.kitsu_project_name || "Connected";
    $("kitsuBadge").textContent = `KITSU: ${data.kitsu_session.user_name} (${pname})`;
    $("kitsuBadge").className = "badge-ok kitsu-btn";
  }

  // Settings hydration (all 5 cards)
  const s = state.settings;
  $("setAutoStart").checked = !!s.auto_start;
  $("setAutoNext").checked = s.auto_next !== false;
  $("setClearAuto").checked = !!s.clear_cache_auto;
  $("setEndSound").checked = s.end_sound !== false;
  $("setCheckFrames").checked = s.check_frames !== false;
  $("setCheckPixels").checked = s.check_pixels !== false;
  $("setCheckOpen").checked = s.check_on_open !== false;
  $("setMaxRenders").value = s.max_renders || 3;
  $("setShowAllWorkers").checked = s.show_all_workers !== false;
  $("setDimOthers").checked = s.dim_others !== false;
  $("setShowHooks").checked = s.show_hooks !== false;
  $("setLogCleanup").checked = s.log_cleanup !== false;
  $("setLogDays").value = s.log_days || 15;
  $("setSkipOnFail").checked = s.skip_on_fail !== false;
  $("setFailLimit").value = s.consecutive_fail_limit || 3;

  $("setStagedGpu").checked = s.staged_gpu_ramp !== false;
  $("setVramHeadroom").value = s.vram_headroom || 15;
  $("setStickyVram").checked = s.sticky_vram_cap !== false;
  $("setCpuAffinity").value = s.cpu_affinity || "all_turbo";
  $("setWorkerPrio").value = s.worker_priority || "normal";
  $("setLimitOmp").checked = s.limit_plugin_threads !== false;
  $("setSoftGpu").checked = s.soft_gpu_clear !== false;
  $("setTurbo").checked = !!s.turbo_enabled;
  $("setTurboW").value = String(s.turbo_gpu_power ?? 600);
  $("setThermalCutoff").value = s.turbo_thermal_cutoff || 83;
  $("setTurboPlan").checked = s.turbo_power_plan !== false;
  $("setTurboClock").checked = !!s.turbo_gpu_lock_clock;

  $("setUseGpu").checked = s.use_gpu !== false;
  if ($("setAdaptiveVram")) $("setAdaptiveVram").checked = s.adaptive_vram_guard !== false;
  if ($("setVramGuardPct")) $("setVramGuardPct").value = s.vram_guard_pct || 85;
  if ($("setCleanOnRerender")) $("setCleanOnRerender").checked = s.clean_output_on_rerender !== false;
  if ($("setCleanMode")) $("setCleanMode").value = s.clean_output_mode || "pattern";
  if ($("setNasStaging")) $("setNasStaging").checked = s.nas_staging_enabled !== false;
  if ($("setDiskSpaceGuard")) $("setDiskSpaceGuard").checked = s.disk_space_guard !== false;
  if ($("setAutoHealFrames")) $("setAutoHealFrames").checked = s.auto_heal_bad_frames !== false;
  $("setFreshChunk").value = s.fresh_after_chunk || "short";
  $("setReloadAfter").value = s.reload_after || "frame";
  $("setReloadRam").value = s.reload_ram || 95;
  $("setReloadVram").value = s.reload_vram || 95;
  $("setReloadHold").value = s.reload_hold || 10;
  $("setKillRam").value = s.kill_ram || 98;
  $("setKillVram").value = s.kill_vram || 98;

  $("setNukeExe").value = s.nuke_executable || (state.nukeExes[0] || "");
  renderNukeExeList(Array.isArray(s.nuke_executables) ? s.nuke_executables : []);
  if ($("setAutoMatchNuke")) $("setAutoMatchNuke").checked = s.auto_match_nuke_version !== false;
  $("setAlwaysTop").checked = !!s.always_on_top;
  $("setShowPopup").checked = s.show_popup !== false;
  $("setUseNukex").checked = !!s.use_nukex;
  $("setProxy").checked = !!s.proxy_mode;
  $("setLocalFileCache").checked = s.use_local_file_cache !== false;
  $("setAutoLocalize").checked = !!s.auto_update_localization;
  $("setCacheWin").value = s.local_cache_win || "";
  $("setCacheMac").value = s.local_cache_mac || "";
  $("setCacheLinux").value = s.local_cache_linux || "";
  $("setNetMounts").value = s.network_mount_prefixes || "";
  $("setPathMaps").value = s.path_mappings || "";
  $("setAutoMp4").checked = !!s.auto_review_mp4;
  $("setKitsuUploadMp4").checked = s.kitsu_upload_preview !== false;
  $("setTgToken").value = s.telegram_bot_token || "";
  $("setTgChat").value = s.telegram_chat_id || "";
  $("setDiscordUrl").value = s.discord_webhook_url || "";
  $("setWebMon").checked = !!s.web_monitor_enabled;
  $("setGpuIdx").value = s.gpu_index || 0;
  $("setOpenRv").value = s.openrv_executable || (data.openrv_exes[0] || "");
  $("setKitsuDir").value = s.kitsu_tools_dir || "";

  $("setKitsuAuto").checked = s.kitsu_auto_update !== false;
  $("setPrepTask").value = s.kitsu_prep_task || "Prepare";
  $("setPrepStatus").value = s.kitsu_prep_status || "WIP (ĐagLàm💪)";
  $("setCompTask").value = s.kitsu_comp_task || "Compositing";
  $("setCompStatus").value = s.kitsu_comp_status || "WIP (ĐagLàm💪)";
  $("lblKitsuSess").textContent = data.kitsu_session?.authenticated ? `Ready (${data.kitsu_session.active_project_name || data.kitsu_session.user_name})` : "Not connected";

  // Restore Color & AfterQueue
  $("selColorSpace").value = s.color_space || "srgb";
  $("rngExposure").value = Math.round((s.exposure || 0) * 10);
  $("lblExposure").textContent = (s.exposure || 0).toFixed(1);
  $("inpLutPath").value = s.lut_path || "";
  $("chkLutEnable").checked = !!s.lut_enabled;
  $("rngLutStrength").value = Math.round((s.lut_strength ?? 1.0) * 100);
  $("lblLutStrength").textContent = `${$("rngLutStrength").value}%`;
  $("chkColorBypass").checked = !!s.color_bypass;
  $("selPowerAfter").value = s.after_queue_action || "none";

  $("manualsRow").innerHTML = state.manuals
    .map(([lbl, p]) => `<button class="btn btn-sm" data-pdf="${p}">${lbl}</button>`)
    .join("");
  $("manualsRow").querySelectorAll("button").forEach((b) => {
    b.onclick = () => invoke("open_path_in_os", { path: b.dataset.pdf });
  });

  renderAll();

  await listen("theme-updated", (ev) => applyTheme(ev.payload));
  await listen("queue-snapshot", (ev) => {
    state.jobs = ev.payload || [];
    scheduleRender();
  });
  await listen("hw-telemetry", (ev) => updateTelemetryUI(ev.payload));
  await listen("queue-finished", () => {
    if ($("setEndSound").checked) playDoneChime();
    if ($("setShowPopup").checked) {
      const doneCnt = state.jobs.filter((j) => j.state === "done").length;
      const failCnt = state.jobs.filter((j) => j.state === "failed").length;
      $("doneSummary").innerHTML = `<p><b>Batch Finished!</b></p><p>Done: ${doneCnt} shot(s) · Failed (Skipped): ${failCnt}</p>`;
      $("doneRetryFailed").classList.toggle("hidden", failCnt === 0);
      $("doneModal").classList.remove("hidden");
    }
    const afterAct = $("selPowerAfter").value;
    if (afterAct === "open_folder") {
      const p = resolveShotOutputPath(activeJob());
      if (p) invoke("open_path_in_os", { path: p });
    }
  });
  await listen("worker-log-line", (ev) => {
    const box = $("workerLogBox");
    box.textContent += "\n" + ev.payload;
    box.scrollTop = box.scrollHeight;
  });
  await listen("tauri://drag-drop", async (ev) => {
    const paths = ev.payload?.paths || [];
    if (!paths.length) return;
    const nks = paths.filter((p) => /\.nk/i.test(p));
    if (nks.length) {
      openWritePicker(nks[0].replace(/\\/g, "/"));
    } else {
      $("inpScanRoot").value = paths[0].replace(/\\/g, "/");
      $("batchModal").classList.remove("hidden");
      $("btnRunBatchScan").click();
    }
  });

  // Auto-save any Settings / AfterQueue / Color / Job change
  document.querySelectorAll('#rbot-settings input, #rbot-settings select, #rbot-settings textarea, #selPowerAfter').forEach((el) => {
    el.addEventListener("change", saveSettingsDebounced);
  });
  ["jWorkers", "jThreads", "jRam", "jChunk", "jSlate", "jFramerange"].forEach((id) => {
    $(id).addEventListener("change", async () => {
      saveSettingsDebounced();
      const j = activeJob();
      if (!j) return;
      await invoke("update_job_params", {
        id: j.id,
        workersTarget: Number($("jWorkers").value || 4),
        threads: Number($("jThreads").value || 8),
        ramGb: Number($("jRam").value || 21),
        chunkSize: Number($("jChunk").value || 10),
        rangeText: $("jFramerange").value.trim() || j.range_text,
        slate: $("jSlate").checked,
      });
    });
  });

  // Top bar & Queue Pro actions
  $("btnOpenNk").onclick = async () => {
    const p = await invoke("browse_file_or_folder", { folder: false });
    if (p) openWritePicker(p);
  };
  $("btnLiveNuke").onclick = async () => {
    const btn = $("btnLiveNuke");
    if (btn.disabled) return;
    const origText = btn.textContent;
    btn.disabled = true;
    btn.textContent = "Scanning...";
    try {
      const list = await invoke("detect_live_nuke");
      if (!list || !list.length) {
        alert("No running Nuke GUI session detected.\nMake sure Nuke is open (or install Nuke Hook in Settings).");
        return;
      }
      const valid = list.filter((s) => s.script && /\.nk/i.test(s.script));
      if (list.length === 1 && valid.length === 1) {
        await openWritePicker(valid[0].script, valid[0].exe || "");
        return;
      }
      $("liveNukeBody").innerHTML = list.map((s, i) =>
        `<tr data-idx="${i}" style="cursor:pointer"><td>${s.tier}</td><td>${s.pid}</td><td>${s.exe}</td><td>${s.script || s.title}</td></tr>`
      ).join("");
      $("liveNukeBody").querySelectorAll("tr").forEach((tr) => {
        tr.onclick = async () => {
          const s = list[Number(tr.dataset.idx)];
          $("liveNukeModal").classList.add("hidden");
          if (s.script && /\.nk/i.test(s.script)) {
            await openWritePicker(s.script, s.exe || "");
          } else {
            alert(`Cannot resolve full .nk path for:\n${s.title}\nSave the script in Nuke or install Nuke Hook in Settings.`);
          }
        };
      });
      $("liveNukeModal").classList.remove("hidden");
    } catch (err) {
      alert("From Live Nuke error: " + err);
    } finally {
      btn.disabled = false;
      btn.textContent = origText;
    }
  };
  $("btnClearQueue").onclick = async () => {
    if (!state.jobs.length) return;
    await invoke("remove_jobs", { ids: state.jobs.map((j) => j.id) });
    state.selectedIds.clear();
    state.activeId = null;
    saveSessionDebounced();
  };
  $("btnSelAll").onclick = () => { state.jobs.forEach((j) => state.selectedIds.add(j.id)); renderCardsAndHeader(); };
  $("btnSelDone").onclick = () => { state.selectedIds = new Set(state.jobs.filter((j) => j.state === "done").map((j) => j.id)); renderCardsAndHeader(); };
  $("btnClearDone").onclick = async () => {
    const doneIds = state.jobs.filter((j) => j.state === "done").map((j) => j.id);
    if (!doneIds.length) return;
    await invoke("remove_jobs", { ids: doneIds });
    doneIds.forEach((id) => state.selectedIds.delete(id));
    if (doneIds.includes(state.activeId)) state.activeId = null;
    saveSessionDebounced();
  };
  $("btnPreflight").onclick = async () => {
    const j = activeJob();
    if (!j) return;
    const res = await invoke("run_preflight", { path: j.script, first: j.first, last: j.last });
    alert(res.ok ? "Pre-Flight OK: no missing Reads or Write mismatches." : `Missing Reads: ${res.missing_reads.length}\nWarnings: ${res.warnings.join("\n")}`);
  };
  $("btnPublish").onclick = async () => {
    const pickedJobs = state.jobs.filter((j) => state.selectedIds.has(j.id));
    const targets = pickedJobs.length ? pickedJobs : (activeJob() ? [activeJob()] : []);
    if (!targets.length) return alert("Select at least one shot to publish.");
    const shots = targets.map((j) => {
      const outPath = (j.outputs?.[0]?.[1] || "").replace(/\\/g, "/");
      const outDir = outPath.includes("/") ? outPath.substring(0, outPath.lastIndexOf("/")) : outPath;
      const nkPath = (j.script || "").replace(/\\/g, "/");
      const shotDir = nkPath.includes("/") ? nkPath.substring(0, nkPath.lastIndexOf("/")) : outDir;
      return {
        shot_name: j.name,
        output_dir: outDir,
        shot_dir: shotDir,
        frames: j.frames_total || null,
      };
    });
    try {
      alert(await invoke("publish_to_kitsu_tools", { shots }));
    } catch (e) {
      alert("Send To Data error: " + e);
    }
  };
  $("chkAlwaysOnTop").onchange = (e) => {
    invoke("set_always_on_top", { onTop: e.target.checked });
    saveSessionDebounced();
  };
  const btnCompact = $("btnToggleCompact");
  if (btnCompact) {
    btnCompact.onclick = () => {
      applyCompactMode(!state.compactMode, true);
    };
  }
  const cLogSpl = $("compactLogSplitter");
  if (cLogSpl) {
    cLogSpl.addEventListener("mousedown", (e) => {
      e.preventDefault();
      const slot = $("compactLogSlot");
      const outPane = $("left-output");
      if (!slot || !outPane) return;
      const startY = e.clientY;
      const startH = slot.getBoundingClientRect().height;
      const maxH = Math.max(120, Math.round(outPane.getBoundingClientRect().height * 0.75));
      const move = (ev) => {
        const nextH = Math.max(80, Math.min(maxH, Math.round(startH - (ev.clientY - startY))));
        slot.style.flex = `0 0 ${nextH}px`;
      };
      const up = () => {
        window.removeEventListener("mousemove", move);
        window.removeEventListener("mouseup", up);
        try { localStorage.setItem("rp_compact_log_h", String(Math.round(slot.getBoundingClientRect().height))); } catch (_) {}
      };
      window.addEventListener("mousemove", move);
      window.addEventListener("mouseup", up);
    });
  }
  // HyperGlass (#hg) Theme controls
  applyHgTheme(loadHgTheme(), false);
  const bindHgPreset = (id, mode, overrides = {}) => {
    const el = $(id);
    if (el) el.onclick = () => applyHgTheme({ ...HG_DEFAULT, ...overrides, mode }, true);
  };
  bindHgPreset("btnThemeStudio", "studio");
  bindHgPreset("btnThemeHgDark", "hg_dark");
  bindHgPreset("btnThemeHgLight", "hg_light");
  if ($("btnThemeSyncKitsu")) {
    $("btnThemeSyncKitsu").onclick = () => {
      applyHgTheme({ ...HG_DEFAULT, mode: "studio" }, true);
      invoke("get_initial_state").then((init) => init?.theme && applyTheme(init.theme)).catch(() => {});
    };
  }
  ["hgFrost", "hgTint", "hgRefraction", "hgSaturation", "hgSurface"].forEach((id) => {
    const el = $(id);
    if (!el) return;
    el.oninput = () => {
      const key = id.slice(2, 3).toLowerCase() + id.slice(3);
      const cur = state.hgTheme || { ...HG_DEFAULT };
      const mode = cur.mode === "studio" ? "hg_dark" : cur.mode;
      applyHgTheme({ ...cur, mode, [key]: Number(el.value) }, true);
    };
  });
  if ($("hgFlatMax")) $("hgFlatMax").onchange = (e) => applyHgTheme({ ...(state.hgTheme || HG_DEFAULT), flatMaximized: e.target.checked }, true);
  if ($("hgFreezeBehind")) $("hgFreezeBehind").onchange = (e) => applyHgTheme({ ...(state.hgTheme || HG_DEFAULT), freezeBehind: e.target.checked }, true);
  $("chkSchedAt").onchange = () => {
    $("inpSchedTime").disabled = !$("chkSchedAt").checked;
    saveSessionDebounced();
  };
  $("inpSchedTime").onchange = saveSessionDebounced;
  $("selOutFilter").onchange = () => { saveSessionDebounced(); renderActiveJobViews(); };

  // Start-at scheduler check (every 15s)
  setInterval(() => {
    if (!$("chkSchedAt").checked) return;
    const now = new Date();
    const hhmm = `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`;
    if (hhmm === $("inpSchedTime").value) {
      $("chkSchedAt").checked = false;
      saveSessionDebounced();
      const ready = state.jobs.filter((j) => j.state === "ready").map((j) => j.id);
      if (ready.length) invoke("start_render_jobs", { ids: ready, allFramesAgain: false });
    }
  }, 15000);

  // Render controls
  $("btnRender").onclick = () => {
    const ids = state.selectedIds.size ? [...state.selectedIds] : (activeJob() ? [activeJob().id] : []);
    const hasDone = state.jobs.some((j) => ids.includes(j.id) && j.state === "done");
    invoke("start_render_jobs", { ids, allFramesAgain: hasDone });
  };
  $("btnPause").onclick = () => invoke("pause_render_jobs", { ids: state.jobs.filter((j) => j.state === "rendering" || j.state === "paused").map((j) => j.id) });
  $("btnStop").onclick = () => invoke("stop_render_jobs", { ids: state.jobs.filter((j) => ["rendering", "paused", "waiting", "starting", "finishing"].includes(j.state)).map((j) => j.id) });

  // WritePicker actions
  $("wpAddQueue").onclick = () => commitWritePicker(false);
  $("wpRenderNow").onclick = () => commitWritePicker(true);
  $("wpAutoFix").onclick = async () => {
    const { scriptPath, pf } = state.wpData;
    for (const m of pf.write_mismatches) {
      await invoke("autofix_write_path", { nkPath: scriptPath, oldOut: m.current_output, newOut: m.suggested_output, backup: true });
    }
    openWritePicker(scriptPath);
  };

  // Output actions & player
  $("selLogFilter").onchange = () => renderActiveJobViews();
  $("btnCheckFrames").onclick = () => activeJob() && invoke("check_job_frames", { id: activeJob().id });
  $("btnCheckPixels").onclick = () => activeJob() && invoke("check_job_pixels_cmd", { id: activeJob().id });
  $("btnOpenFolder").onclick = () => { const p = resolveShotOutputPath(activeJob()); p && invoke("open_path_in_os", { path: p }); };
  $("btnOpenRv").onclick = () => activeJob()?.outputs[0] && invoke("open_in_openrv", { sources: [activeJob().outputs[0][1]] });
  $("btnCopyPath").onclick = () => activeJob()?.outputs[0] && navigator.clipboard?.writeText(activeJob().outputs[0][1]);
  $("btnDeleteFrames").onclick = () => activeJob() && confirm("Delete all rendered frames for this shot?") && invoke("delete_job_frames", { id: activeJob().id, frameSpec: "" });
  $("frameSlider").oninput = (e) => {
    const j = activeJob();
    if (!j) return;
    const keys = Object.keys(j.frames || {}).map(Number);
    const f = keys[Number(e.target.value)];
    if (f !== undefined) showFramePreview(f);
  };
  $("btnPrevFrame").onclick = () => {
    const j = activeJob(); if (!j) return;
    const keys = Object.keys(j.frames || {}).map(Number);
    const idx = Math.max(0, keys.indexOf(state.selectedFrame) - 1);
    if (keys[idx] !== undefined) showFramePreview(keys[idx]);
  };
  $("btnNextFrame").onclick = () => {
    const j = activeJob(); if (!j) return;
    const keys = Object.keys(j.frames || {}).map(Number);
    const idx = Math.min(keys.length - 1, Math.max(0, keys.indexOf(state.selectedFrame)) + 1);
    if (keys[idx] !== undefined) showFramePreview(keys[idx]);
  };
  $("btnPlayFrame").onclick = () => {
    if (state.playTimer) { clearInterval(state.playTimer); state.playTimer = null; $("btnPlayFrame").textContent = "▶"; return; }
    $("btnPlayFrame").textContent = "⏸";
    const j = activeJob();
    const intervalMs = Math.max(24, Math.round(1000 / Math.max(1, j?.fps || 24)));
    state.playTimer = setInterval(() => {
      const job = activeJob(); if (!job) return;
      const keys = Object.keys(job.frames || {}).map(Number);
      if (!keys.length) return;
      const curIdx = Math.max(0, keys.indexOf(state.selectedFrame));
      const nextIdx = (curIdx + 1) % keys.length;
      showFramePreview(keys[nextIdx]);
      for (let ahead = 1; ahead <= 3; ahead++) {
        const pf = keys[(nextIdx + ahead) % keys.length];
        const rec = job.frames[pf];
        if (rec?.output_path) {
          const opts = previewCacheKey(rec);
          if (!state.previewCache.has(opts.key)) decodeFrameToCache(rec, opts).catch(() => {});
        }
      }
    }, intervalMs);
  };
  const openBigPreview = () => {
    const src = $("previewCanvas");
    if (!src.width) return;
    const dst = $("bigPreviewCanvas");
    dst.width = src.width; dst.height = src.height;
    dst.getContext("2d").drawImage(src, 0, 0);
    $("bigPreviewTitle").textContent = `${activeJob()?.name || ""} — Frame ${state.selectedFrame || ""} (Esc to close)`;
    $("bigPreviewModal").classList.remove("hidden");
  };
  $("btnBigPreview").onclick = openBigPreview;
  // Horizontal mouse-drag jog/shuttle scrub on #previewBox (double-click opens fullscreen)
  {
    const box = $("previewBox");
    let dragging = false, moved = false, lastX = 0, accumPx = 0;
    box.addEventListener("mousedown", (e) => {
      if (e.button !== 0) return;
      dragging = true; moved = false; lastX = e.clientX; accumPx = 0;
    });
    window.addEventListener("mousemove", (e) => {
      if (!dragging) return;
      const dx = e.clientX - lastX;
      lastX = e.clientX;
      if (Math.abs(dx) > 1) moved = true;
      if (state.abEnabled && state.abBmpB) {
        const cvRect = $("previewCanvas").getBoundingClientRect();
        if (cvRect.width > 0) {
          state.abRatio = Math.max(0.02, Math.min(0.98, (e.clientX - cvRect.left) / cvRect.width));
          if (state.lastBmpA) drawPreviewBitmap(state.lastBmpA);
        }
        return;
      }
      accumPx += dx;
      const stepPx = Math.abs(dx) > 18 ? 4 : 8;
      if (Math.abs(accumPx) >= stepPx) {
        const steps = Math.trunc(accumPx / stepPx);
        accumPx -= steps * stepPx;
        const j = activeJob(); if (!j) return;
        const keys = Object.keys(j.frames || {}).map(Number);
        if (!keys.length) return;
        const cur = Math.max(0, keys.indexOf(state.selectedFrame));
        const nxt = Math.max(0, Math.min(keys.length - 1, cur + steps));
        if (keys[nxt] !== undefined) showFramePreview(keys[nxt]);
      }
    });
    window.addEventListener("mouseup", () => { dragging = false; });
    box.addEventListener("dblclick", () => { if (!moved) openBigPreview(); });
  }
  $("selChannel").onchange = () => state.selectedFrame && showFramePreview(state.selectedFrame);
  $("btnAbWipe").onclick = () => {
    state.abEnabled = !state.abEnabled;
    $("btnAbWipe").classList.toggle("btn-primary", state.abEnabled);
    if (state.lastBmpA) drawPreviewBitmap(state.lastBmpA);
  };
  $("btnPickB").onclick = async () => {
    const p = await invoke("browse_file_or_folder", { folder: false });
    if (!p) return;
    state.abPathB = p;
    try {
      const opts = previewCacheKey({ output_path: p });
      state.abBmpB = await decodeFrameToCache({ output_path: p }, opts);
      state.abEnabled = true;
      $("btnAbWipe").classList.add("btn-primary");
      if (state.lastBmpA) drawPreviewBitmap(state.lastBmpA);
    } catch (e) { alert("Pick B failed: " + e); }
  };
  $("btnExportMp4").onclick = async () => {
    const j = activeJob();
    if (!j?.outputs[0]) return;
    const pat = j.outputs[0][1];
    const dir = pat.substring(0, pat.lastIndexOf("/"));
    const out = `${dir}/${j.name}_review.mp4`;
    try {
      const saved = await invoke("export_review_mp4", { pattern: pat, first: j.first, outMp4: out, fps: j.fps || 24 });
      alert(`Review MP4 exported:\n${saved}`);
    } catch (e) { alert("Export MP4 failed: " + e); }
  };

  // Color controls (debounced save)
  $("rngExposure").oninput = (e) => { $("lblExposure").textContent = (e.target.value / 10).toFixed(1); saveSettingsDebounced(); if (state.selectedFrame) showFramePreview(state.selectedFrame); };
  $("btnExposureReset").onclick = () => { $("rngExposure").value = 0; $("lblExposure").textContent = "0.0"; saveSettingsDebounced(); if (state.selectedFrame) showFramePreview(state.selectedFrame); };
  $("selColorSpace").onchange = () => { saveSettingsDebounced(); state.selectedFrame && showFramePreview(state.selectedFrame); };
  $("chkColorBypass").onchange = () => { saveSettingsDebounced(); state.selectedFrame && showFramePreview(state.selectedFrame); };
  $("chkLutEnable").onchange = () => { saveSettingsDebounced(); state.selectedFrame && showFramePreview(state.selectedFrame); };
  $("rngLutStrength").oninput = (e) => { $("lblLutStrength").textContent = `${e.target.value}%`; saveSettingsDebounced(); state.selectedFrame && showFramePreview(state.selectedFrame); };
  $("btnBrowseLut").onclick = async () => { const p = await invoke("browse_file_or_folder", { folder: false }); if (p) { $("inpLutPath").value = p; saveSettingsDebounced(); state.selectedFrame && showFramePreview(state.selectedFrame); } };
  $("btnClearLut").onclick = () => { $("inpLutPath").value = ""; $("chkLutEnable").checked = false; saveSettingsDebounced(); state.selectedFrame && showFramePreview(state.selectedFrame); };

  // Batch Scanner + Kitsu Filter
  const scriptStemFromPath = (p) => String(p || "").replace(/\\/g, "/").split("/").pop().replace(/\.nk(?:nc|ind)?$/i, "");
  const renderBatchTable = () => {
    $("batchBody").innerHTML = state.batchRows
      .map((r, i) => {
        const vers = Array.isArray(r.versions) && r.versions.length > 1 ? r.versions : null;
        const verCell = vers
          ? `<select class="inp-sel batch-ver-sel" data-i="${i}">${vers.map((v) => `<option value="${v.version}" data-path="${v.path}"${v.version === r.selected_version ? " selected" : ""}>v${String(v.version).padStart(2, "0")}</option>`).join("")}</select>`
          : `v${String(r.selected_version).padStart(2, "0")}`;
        return `<tr><td><input type="checkbox" data-i="${i}" checked /></td><td>${r.shot}</td><td>${verCell}</td><td class="batch-path-cell" data-i="${i}">${r.selected_path}</td></tr>`;
      })
      .join("");
    $("batchBody").querySelectorAll(".batch-ver-sel").forEach((sel) => {
      sel.onchange = () => {
        const idx = Number(sel.dataset.i);
        const opt = sel.options[sel.selectedIndex];
        const row = state.batchRows[idx];
        if (!row || !opt) return;
        row.selected_version = Number(opt.value);
        row.selected_path = opt.dataset.path;
        const pCell = $("batchBody").querySelector(`.batch-path-cell[data-i="${idx}"]`);
        if (pCell) pCell.textContent = row.selected_path;
      };
    });
  };
  $("btnBatchShots").onclick = () => $("batchModal").classList.remove("hidden");
  $("btnBrowseScanRoot").onclick = async () => { const f = await invoke("browse_file_or_folder", { folder: true }); if (f) { $("inpScanRoot").value = f; saveSessionDebounced(); } };
  $("btnRunBatchScan").onclick = async () => {
    const root = $("inpScanRoot").value.trim();
    if (!root) return;
    saveSessionDebounced();
    let rows = await invoke("batch_scan_folders", { roots: [root], search: $("inpScanSearch").value });
    if (state.kitsuFilterShots) {
      const allowed = new Set(state.kitsuFilterShots.map((s) => s.toLowerCase()));
      rows = rows.filter((r) => allowed.has(r.shot.toLowerCase()) || [...allowed].some((k) => r.shot.toLowerCase().includes(k)));
    }
    state.batchRows = rows;
    renderBatchTable();
  };
  $("btnBatchPasteList").onclick = async () => {
    if (!$("txtPasteList").value.trim()) {
      const clip = (await navigator.clipboard?.readText().catch(() => "")) || "";
      if (/\.nk/i.test(clip)) $("txtPasteList").value = clip;
    }
    $("pasteListModal").classList.remove("hidden");
  };
  $("btnCommitPasteList").onclick = () => {
    const raw = $("txtPasteList").value || "";
    const seen = new Set();
    const rows = [];
    for (const line of raw.split(/\r?\n/)) {
      const cleaned = line.trim().replace(/^["']|["']$/g, "").replace(/\\/g, "/");
      if (!cleaned || !/\.nk(?:nc|ind)?$/i.test(cleaned) || seen.has(cleaned.toLowerCase())) continue;
      seen.add(cleaned.toLowerCase());
      const fname = cleaned.split("/").pop() || cleaned;
      const vm = fname.match(/_v(\d+)/i);
      const ver = vm ? Number(vm[1]) : 1;
      const shot = fname.replace(/\.nk(?:nc|ind)?$/i, "").replace(/_v\d+.*$/i, "");
      rows.push({ shot, selected_version: ver, selected_path: cleaned });
    }
    state.batchRows = rows;
    renderBatchTable();
    $("pasteListModal").classList.add("hidden");
  };
  $("btnBatchKitsuFilter").onclick = async () => {
    try {
      const opts = await invoke("get_kitsu_filter_options", { projectId: "" });
      $("kfProject").innerHTML = opts.projects.map(([id, n]) => `<option value="${id}">${n}</option>`).join("");
      $("kfTaskType").innerHTML = `<option value="">(All Tasks)</option>` + opts.task_types.map(([id, n]) => `<option value="${id}">${n}</option>`).join("");
      $("kfPerson").innerHTML = `<option value="">(All Artists)</option>` + opts.persons.map(([id, n]) => `<option value="${id}">${n}</option>`).join("");
      $("kfStatuses").innerHTML = opts.statuses.map(([id, n]) => `<label class="chk-inline"><input type="checkbox" value="${id}" /> ${n}</label>`).join("");
      $("kitsuFilterModal").classList.remove("hidden");
    } catch (e) { alert("Kitsu Filter error: " + e); }
  };
  $("kfClear").onclick = () => { state.kitsuFilterShots = null; $("lblKitsuFilterTag").textContent = ""; $("kitsuFilterModal").classList.add("hidden"); };
  $("kfApply").onclick = async () => {
    const pid = $("kfProject").value;
    const ttid = $("kfTaskType").value;
    const per = $("kfPerson").value;
    const sts = [...$("kfStatuses").querySelectorAll("input:checked")].map((c) => c.value);
    state.kitsuFilterShots = await invoke("query_kitsu_filtered_shots", { projectId: pid, taskTypeId: ttid, statusIds: sts, personId: per });
    $("lblKitsuFilterTag").textContent = `Kitsu Filter active: ${state.kitsuFilterShots.length} shot(s) matched`;
    $("kitsuFilterModal").classList.add("hidden");
    if ($("inpScanRoot").value.trim()) $("btnRunBatchScan").click();
  };
  const addBatch = async (runNow) => {
    const ids = [];
    for (const c of $("batchBody").querySelectorAll("input:checked")) {
      const row = state.batchRows[Number(c.dataset.i)];
      const info = await invoke("inspect_nk_script", { path: row.selected_path, includeDisabled: false });
      const j = await invoke("add_job_from_script", {
        name: scriptStemFromPath(row.selected_path), script: row.selected_path, rangeText: `${info.first_frame}-${info.last_frame}`,
        outputs: (info.writes || []).map((w) => [w.name, w.output]), nukeExe: $("setNukeExe").value,
        slate: false, useNukex: !!state.settings.use_nukex, useGpu: !!state.settings.use_gpu,
        proxyMode: !!state.settings.proxy_mode, useLocalFileCache: !!state.settings.use_local_file_cache,
        autoUpdateLocalization: !!state.settings.auto_update_localization,
      });
      ids.push(j.id);
    }
    $("batchModal").classList.add("hidden");
    if (runNow && ids.length) await invoke("start_render_jobs", { ids, allFramesAgain: false });
  };
  $("btnBatchClear").onclick = () => {
    state.batchRows = [];
    state.kitsuFilterShots = null;
    $("batchBody").innerHTML = "";
    $("txtPasteList").value = "";
    $("lblKitsuFilterTag").textContent = "";
  };
  $("btnAddBatchQueue").onclick = () => addBatch(false);
  $("btnAddBatchRender").onclick = () => addBatch(true);

  // Farm 3.0, Settings, Turbo, INFO
  const syncSlaveState = () => invoke("set_builtin_slave", {
    enabled: $("chkBuiltinSlave").checked,
    idleOnly: $("chkSlaveIdleOnly").checked,
  });
  $("chkBuiltinSlave").onchange = syncSlaveState;
  $("chkSlaveIdleOnly").onchange = syncSlaveState;
  $("btnInstallSlave").onclick = async () => {
    try { alert(await invoke("install_farm_slave_service")); }
    catch (e) { alert("Install Slave error: " + e); }
  };
  $("btnCopyNodeCmd").onclick = () => {
    navigator.clipboard?.writeText("python trender_slave.py --daemon");
    $("lblFarmStatus").textContent = "Copied node command!";
  };
  $("btnFarmMaster").onclick = () => {
    const on = $("btnFarmMaster").classList.toggle("btn-primary");
    $("lblFarmStatus").textContent = on ? "Master listening (:8790)" : "Master offline";
  };
  $("btnRenderFarm").onclick = async () => {
    const nodes = await invoke("scan_farm_lan");
    $("lblFarmStatus").textContent = `Farm dispatching to ${nodes.length} node(s)…`;
    const ids = state.selectedIds.size ? [...state.selectedIds] : (activeJob() ? [activeJob().id] : []);
    if (ids.length) await invoke("start_render_jobs", { ids, allFramesAgain: false });
  };
  $("btnScanLan").onclick = async () => {
    const nodes = await invoke("scan_farm_lan");
    $("farmBody").innerHTML = nodes.map((n) => `<tr><td><input type="checkbox" ${n.enabled ? "checked" : ""}/></td><td>${n.name}</td><td>${n.os}</td><td>${n.ip}:${n.port}</td><td>${n.nuke_version || "-"}</td><td>${n.cpus}c (${(n.cpu_pct || 0).toFixed(0)}%) / ${n.ram_gb} GB</td><td>${n.state} (w${n.weight || 1})</td><td>LAN</td></tr>`).join("");
  };
  $("btnSmartPlan").onclick = async () => {
    const j = activeJob();
    if (!j) return;
    const p = await invoke("get_smart_hw_plan", { nkPath: j.script });
    $("lblSmartPlan").textContent = `${p.workers}x${p.threads}, ${p.cache_gb} GB, chunk ${p.chunk_size} (${p.reason})`;
    $("jWorkers").value = p.workers; $("jThreads").value = p.threads; $("jRam").value = p.cache_gb; $("jChunk").value = p.chunk_size;
    await invoke("update_job_params", { id: j.id, workersTarget: p.workers, threads: p.threads, ramGb: p.cache_gb, chunkSize: p.chunk_size, rangeText: j.range_text, slate: j.slate });
  };
  $("btnApplyTurbo").onclick = () => invoke("apply_turbo_now", { powerW: Number($("setTurboW").value || 600) });
  $("btnRestoreTurbo").onclick = () => invoke("restore_turbo_idle");
  $("btnInstallHook").onclick = async () => alert(await invoke("install_nuke_live_hook"));
  $("btnTestNotify").onclick = () => invoke("test_notify");
  $("btnAddNukeExe").onclick = async () => {
    const picked = await invoke("browse_nuke_executable");
    const cur = getConfiguredNukeExes();
    if (picked) {
      if (!cur.some((x) => x.toLowerCase() === picked.toLowerCase())) cur.push(picked);
      renderNukeExeList(cur);
      saveSettingsDebounced();
    } else {
      cur.push("");
      renderNukeExeList(cur);
    }
  };
  $("btnDetectNuke").onclick = async () => {
    const exes = await invoke("auto_detect_nuke");
    if (exes.length) {
      if (!$("setNukeExe").value) $("setNukeExe").value = exes[0];
      const cur = getConfiguredNukeExes();
      exes.forEach((p) => {
        const clean = String(p).replace(/\\/g, "/");
        if (!cur.some((x) => x.toLowerCase() === clean.toLowerCase())) cur.push(clean);
      });
      renderNukeExeList(cur);
      saveSettingsDebounced();
    } else {
      alert("No Nuke executable found.");
    }
  };
  $("btnBrowseNuke").onclick = async () => {
    const p = await invoke("browse_nuke_executable");
    if (p) {
      $("setNukeExe").value = p;
      saveSettingsDebounced();
    }
  };
  $("btnDetectRv").onclick = async () => { const exes = await invoke("auto_detect_openrv"); if (exes.length) { $("setOpenRv").value = exes[0]; saveSettingsDebounced(); } else alert("No OpenRV found."); };
  $("btnBrowseRv").onclick = async () => { const p = await invoke("browse_file_or_folder", { folder: false }); if (p) { $("setOpenRv").value = p; saveSettingsDebounced(); } };
  $("btnBrowseKitsuDir").onclick = async () => { const p = await invoke("browse_file_or_folder", { folder: true }); if (p) { $("setKitsuDir").value = p; saveSettingsDebounced(); } };
  $("btnBrowseCacheWin").onclick = async () => { const p = await invoke("browse_file_or_folder", { folder: true }); if (p) { $("setCacheWin").value = p; saveSettingsDebounced(); } };
  $("btnBrowseCacheMac").onclick = async () => { const p = await invoke("browse_file_or_folder", { folder: true }); if (p) { $("setCacheMac").value = p; saveSettingsDebounced(); } };
  $("btnBrowseCacheLinux").onclick = async () => { const p = await invoke("browse_file_or_folder", { folder: true }); if (p) { $("setCacheLinux").value = p; saveSettingsDebounced(); } };
  const populateKitsuStatusSelects = async (projectId = "", preferSaved = false) => {
    const prepSel = $("setPrepStatus");
    const compSel = $("setCompStatus");
    const prevPrep = preferSaved
      ? (state.settings.kitsu_prep_status || "WIP (ĐagLàm💪)")
      : (prepSel.value || state.settings.kitsu_prep_status || "WIP (ĐagLàm💪)");
    const prevComp = preferSaved
      ? (state.settings.kitsu_comp_status || "WIP (ĐagLàm💪)")
      : (compSel.value || state.settings.kitsu_comp_status || "WIP (ĐagLàm💪)");
    try {
      const statuses = await invoke("kitsu_list_task_statuses", { projectId });
      const buildOpts = (curVal) => {
        const opts = [`<option value="__no_change__">No Change</option>`];
        const seen = new Set(["__no_change__", "no change"]);
        for (const [, name] of (statuses || [])) {
          if (!seen.has(name.toLowerCase())) {
            seen.add(name.toLowerCase());
            opts.push(`<option value="${name}">${name}</option>`);
          }
        }
        if (curVal && !seen.has(curVal.toLowerCase())) {
          opts.push(`<option value="${curVal}">${curVal}</option>`);
        }
        return opts.join("");
      };
      prepSel.innerHTML = buildOpts(prevPrep);
      compSel.innerHTML = buildOpts(prevComp);
      prepSel.value = prevPrep;
      compSel.value = prevComp;
    } catch (_) {}
  };
  await populateKitsuStatusSelects("", true);

  // Live 1s timer for Elapsed / Gantt while any job is rendering
  setInterval(() => {
    const j = activeJob();
    if (j && j.state === "rendering") {
      updateSummaryTiles(j);
      drawGantt(j);
    }
  }, 1000);

  const loadKitsuProjectsIntoModal = async () => {
    $("klStatus").textContent = "Loading projects…";
    try {
      const res = await invoke("kitsu_list_projects");
      if (res.session?.api_url && !$("klUrl").value) {
        $("klUrl").value = res.session.api_url.replace(/\/api$/, "");
      }
      if (res.session?.user_name && !$("klEmail").value) {
        $("klEmail").value = res.session.user_name;
      }
      const sel = $("klProject");
      if (res.projects?.length) {
        sel.innerHTML = res.projects.map(([id, name]) => `<option value="${id}">${name}</option>`).join("");
        if (res.session?.active_project_id) sel.value = res.session.active_project_id;
        $("klStatus").textContent = `Loaded ${res.projects.length} open project(s).`;
      } else {
        sel.innerHTML = `<option value="">(No open projects)</option>`;
        $("klStatus").textContent = res.session ? "No open projects found." : "Not connected. Enter URL, Email, Password.";
      }
    } catch (e) {
      $("klStatus").textContent = String(e);
    }
  };
  const openKitsuLoginModal = () => {
    $("kitsuLoginModal").classList.remove("hidden");
    loadKitsuProjectsIntoModal();
  };
  if ($("klLogout")) {
    $("klLogout").onclick = async () => {
      await invoke("kitsu_logout");
      $("kitsuBadge").textContent = "KITSU: Offline";
      $("kitsuBadge").className = "badge-dim kitsu-btn";
      $("klStatus").textContent = "Signed out.";
      $("klProject").innerHTML = '<option value="">(Connect first to load projects)</option>';
    };
  }
  $("kitsuBadge").onclick = openKitsuLoginModal;
  $("btnKitsuLogin").onclick = openKitsuLoginModal;
  $("klConnect").onclick = async () => {
    try {
      $("klStatus").textContent = "Connecting…";
      const sess = await invoke("kitsu_login_manual", { url: $("klUrl").value, email: $("klEmail").value, password: $("klPass").value });
      $("lblKitsuSess").textContent = `Connected (${sess.user_name})`;
      $("kitsuBadge").textContent = `KITSU: ${sess.user_name}`;
      $("kitsuBadge").className = "badge-ok kitsu-btn";
      await loadKitsuProjectsIntoModal();
    } catch (e) { $("klStatus").textContent = String(e); }
  };
  $("klSaveProj").onclick = async () => {
    const sel = $("klProject");
    const pid = sel.value;
    const pname = sel.options[sel.selectedIndex]?.text || "";
    if (!pid) return;
    try {
      const sess = await invoke("kitsu_set_active_project", { projectId: pid, projectName: pname });
      $("lblKitsuSess").textContent = `Ready (${sess.active_project_name || sess.user_name})`;
      $("kitsuBadge").textContent = `KITSU: ${sess.user_name} (${sess.active_project_name})`;
      $("kitsuBadge").className = "badge-ok kitsu-btn";
      $("kitsuLoginModal").classList.add("hidden");
      await populateKitsuStatusSelects(pid);
    } catch (e) { $("klStatus").textContent = String(e); }
  };
  $("btnResetSettings").onclick = async () => {
    if (!confirm("Reset all RENDER+ settings to defaults?")) return;
    await invoke("reset_settings_defaults");
    location.reload();
  };
  $("btnSavePathMaps").onclick = () => $("btnSaveSettings").click();
  $("btnSaveSettings").onclick = async () => {
    collectSettingsFromDom();
    await invoke("save_settings", { settings: state.settings });
    $("lblSettingsSaved").textContent = "Saved!";
    setTimeout(() => { $("lblSettingsSaved").textContent = ""; }, 2000);
  };
  $("btnTestKitsuUpdate").onclick = async () => {
    const j = activeJob();
    if (!j) return alert("Select a shot in queue first.");
    const out = j.outputs[0]?.[1] || "";
    try { alert(await invoke("test_kitsu_auto_update", { scriptPath: j.script, outputPath: out })); }
    catch (e) { alert("Kitsu test: " + e); }
  };
  $("doneRetryFailed").onclick = async () => {
    const failedIds = state.jobs.filter((j) => j.state === "failed").map((j) => j.id);
    $("doneModal").classList.add("hidden");
    if (failedIds.length) await invoke("start_render_jobs", { ids: failedIds, allFramesAgain: false });
  };
  $("doneOpenFolder").onclick = () => { const p = resolveShotOutputPath(activeJob()); p && invoke("open_path_in_os", { path: p }); };
  $("doneOpenRv").onclick = () => activeJob()?.outputs[0] && invoke("open_in_openrv", { sources: [activeJob().outputs[0][1]] });
  $("btnCopyWallet").onclick = () => navigator.clipboard?.writeText("0x5517244f04a4b769224f1489cd41d3b70171161d");

  // Load GitHub-format Changelog into INFO -> Changelog sub-tab
  invoke("get_changelog_text").then((txt) => {
    const html = (txt || "")
      .split(/\r?\n/)
      .map((line) => {
        const t = line.trim();
        if (!t || t.startsWith("## My Modification")) return "";
        if (/^- \[\d{2}-\d{2}-\d{2}\]/.test(t)) return `<div class="cl-date">${t.slice(2)}</div>`;
        if (/^- \*\*Version /.test(t)) {
          return `<div class="cl-item">${t.slice(2).replace(/\*\*([^*]+)\*\*/, '<span class="cl-ver">$1</span>')}</div>`;
        }
        return `<div class="cl-item">${t}</div>`;
      })
      .join("");
    $("changelogView").innerHTML = html || "No changelog entries.";
  }).catch(() => {});

  // Command Palette (Ctrl+K) & Global Keyboard Shortcuts
  const buildCmdItems = (q) => {
    const cmds = [
      ["Render Selected / Active", "R", () => $("btnRender").click()],
      ["Pause Active Renders", "", () => $("btnPause").click()],
      ["Stop Active Renders", "", () => $("btnStop").click()],
      ["From Live Nuke", "", () => $("btnLiveNuke").click()],
      ["Open .nk Script…", "", () => $("btnOpenNk").click()],
      ["Batch Shot Scanner…", "", () => $("btnBatchShots").click()],
      ["Send To Data (Kitsu Tools)", "", () => $("btnPublish").click()],
      ["Check Frames", "", () => $("btnCheckFrames").click()],
      ["Check Pixels (EXR)", "", () => $("btnCheckPixels").click()],
      ["Open Output Folder", "", () => $("btnOpenFolder").click()],
      ["Open in OpenRV", "", () => $("btnOpenRv").click()],
      ["Scan Farm LAN", "", () => $("btnScanLan").click()],
      ["Apply Hardware Turbo Now", "", () => $("btnApplyTurbo").click()],
    ];
    for (const j of state.jobs) {
      cmds.push([`Jump to Shot: ${j.number}. ${j.name}`, j.state, () => {
        state.activeId = j.id;
        state.selectedIds = new Set([j.id]);
        saveSessionDebounced();
        renderAll();
      }]);
    }
    const low = (q || "").trim().toLowerCase();
    const list = $("cmdList");
    list.innerHTML = "";
    for (const [label, hint, fn] of cmds.filter(([l]) => !low || l.toLowerCase().includes(low))) {
      const b = document.createElement("button");
      b.className = "cmd-item";
      b.innerHTML = `<span>${label}</span><span class="dim">${hint}</span>`;
      b.onclick = () => { $("cmdPaletteModal").classList.add("hidden"); fn(); };
      list.appendChild(b);
    }
  };
  $("inpCmdSearch").oninput = (e) => buildCmdItems(e.target.value);

  window.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      $("inpCmdSearch").value = "";
      buildCmdItems("");
      $("cmdPaletteModal").classList.remove("hidden");
      $("inpCmdSearch").focus();
      return;
    }
    if (["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement?.tagName)) return;
    if (e.code === "Space") { e.preventDefault(); $("btnPlayFrame").click(); }
    else if (e.code === "ArrowLeft") { e.preventDefault(); $("btnPrevFrame").click(); }
    else if (e.code === "ArrowRight") { e.preventDefault(); $("btnNextFrame").click(); }
    else if (e.code === "Delete" && state.selectedIds.size) {
      e.preventDefault();
      if (confirm(`Remove ${state.selectedIds.size} selected shot(s) from queue?`)) {
        invoke("remove_jobs", { ids: [...state.selectedIds] });
      }
    }
  });
  } catch (err) {
    console.error(err);
    const b = $("lblBanner");
    if (b) {
      b.textContent = "Init error: " + err;
      b.classList.remove("hidden");
    }
  }
}

window.addEventListener("DOMContentLoaded", init);
