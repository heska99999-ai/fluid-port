//! Vanilla ES6 frontend controller communicating with the Rust backend over WebView2 IPC.

pub const APP_JS: &str = r##"
(function() {
  const MAX_LOG_LINES = 4000;
  const TEXT_FIELDS = [
    "larp_exe", "game_dir", "game_exe", "cache_dir", "data_dir",
    "console", "stream_budget_mb", "card_budget_mb",
    "resolution", "display_mode", "frame_rate", "upscaler", "upscaler_scale",
    "dlss_preset", "ray_reconstruction", "rr_preset", "anisotropy", "mip_bias", "frame_generation", "frame_generator", "fg_backend",
    "reflex", "frame_warp", "sharpening", "perf_overlay",
    "card_reserve", "upload_prereserve", "snapshot_pool_cap", "kept_mips_mb", "card_heap_mb",
    "heap_direct", "object_direct",
    "pipeline_wait_ms", "preload_threads", "dstorage_workers", "dstorage_staging_mb",
    "defer_lists", "controls_mode", "game_lang"
  ];
  const BOOL_FIELDS = [
    "reflex_sleep", "plane_filter", "turn_limit", "hdr", "skip_intro",
    "texheap_pack", "kept_by_heap", "card_trim", "upload_trim",
    "send_as_prepared", "driver_cache_trim", "rt_fast_trace", "residency_priority",
    "committed_rt_placed_test", "alias_direct", "arena_keep", "share_pool", "stream_small_reserve",
    "record_priority", "audio_async", "audio_lock", "audio_priority", "denormals",
    "short_spin", "weather_fix", "cull_first", "async_pipelines", "submit_ahead", "stage_profile", "card_times", "lds_meet_all"
  ];

  let state = {
    config: null,
    lang: "it",
    activeTab: "dashboard",
    running: false,
    pid: null,
    saveTimer: null,
    logBuffer: [],
    consoleFilter: "",
    lastPreviewText: "",
    lastMaintenance: null,
    lastNvStatus: null,
    lastPcCheck: null,
    pcCheckBusy: false,
    initialPcCheckDone: false
  };

  function post(payload) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(payload));
    }
  }

  function t(key) {
    const dict = (window.FLUID_I18N && window.FLUID_I18N[state.lang]) || {};
    return dict[key] !== undefined ? dict[key] : key;
  }

  function applyI18n() {
    document.documentElement.lang = state.lang;
    document.querySelectorAll("[data-i18n]").forEach((el) => {
      const key = el.getAttribute("data-i18n");
      if (key) el.textContent = t(key);
    });
    document.querySelectorAll("[data-i18n-placeholder]").forEach((el) => {
      const key = el.getAttribute("data-i18n-placeholder");
      if (key) el.setAttribute("placeholder", t(key));
    });
    document.querySelectorAll("[data-i18n-title]").forEach((el) => {
      const key = el.getAttribute("data-i18n-title");
      if (key) el.setAttribute("title", t(key));
    });
    document.getElementById("lang-it").classList.toggle("active", state.lang === "it");
    document.getElementById("lang-en").classList.toggle("active", state.lang === "en");
    updateTopbarTitle();
    updateRunStatusUi();
    updatePresetUi();
    updatePathsBadge(false);
    if (state.lastMaintenance) renderMaintenance(state.lastMaintenance);
    if (state.lastNvStatus) renderNvStatus(state.lastNvStatus);
    if (state.lastPcCheck) renderPcCheck(state.lastPcCheck);
    if (state.logBuffer.length === 0) {
      renderConsolePlaceholder();
    } else {
      updateConsoleCount();
    }
    renderExtraEnv();
  }

  function updateTopbarTitle() {
    const map = {
      dashboard: "nav_dashboard",
      display: "nav_display",
      vram: "nav_vram",
      cpu: "nav_cpu",
      maintenance: "nav_maintenance",
      console: "nav_console"
    };
    const titleEl = document.getElementById("page-title");
    if (titleEl) titleEl.textContent = t(map[state.activeTab] || "nav_dashboard");
  }

  function showToast(msg, isError) {
    const host = document.getElementById("toast-host");
    const div = document.createElement("div");
    div.className = "toast" + (isError ? " error" : "");
    div.textContent = msg;
    host.appendChild(div);
    setTimeout(() => { div.remove(); }, isError ? 5200 : 3000);
  }

  function formatBytes(bytes) {
    if (!bytes || bytes <= 0) return "0 B";
    const units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let idx = 0;
    let val = bytes;
    while (val >= 1024 && idx < units.length - 1) {
      val /= 1024;
      idx++;
    }
    return val.toFixed(idx === 0 ? 0 : val >= 100 ? 0 : 1) + " " + units[idx];
  }

  function switchTab(tab) {
    state.activeTab = tab;
    document.querySelectorAll(".nav-btn").forEach((b) => {
      b.classList.toggle("active", b.getAttribute("data-tab") === tab);
    });
    document.querySelectorAll(".tab-panel").forEach((p) => {
      p.classList.toggle("active", p.id === "tab-" + tab);
    });
    updateTopbarTitle();
    if (tab === "maintenance" && state.config) {
      post({ cmd: "scan_maintenance", config: collectConfig() });
      post({ cmd: "check_nv_profile", config: collectConfig() });
    }
  }

  function populateForm(cfg) {
    state.config = cfg;
    state.lang = cfg.ui_lang === "en" ? "en" : "it";
    TEXT_FIELDS.forEach((k) => {
      const el = document.getElementById("f-" + k);
      if (el && cfg[k] !== undefined) el.value = cfg[k];
    });
    BOOL_FIELDS.forEach((k) => {
      const el = document.getElementById("f-" + k);
      if (el && cfg[k] !== undefined) el.checked = Boolean(cfg[k]);
    });
    renderExtraEnv();
    updateFgWarning();
    applyI18n();
  }

  function updatePathsBadge(autoToggleAccordion) {
    const badge = document.getElementById("paths-status-badge");
    const acc = document.getElementById("acc-paths");
    const cfg = state.config;
    if (!cfg) return;
    const hasLarp = Boolean(cfg.larp_exe && cfg.larp_exe.trim());
    const hasGameDir = Boolean(cfg.game_dir && cfg.game_dir.trim());
    const hasGameExe = Boolean(cfg.game_exe && cfg.game_exe.trim());
    const ready = hasLarp && (hasGameDir || hasGameExe);
    if (badge) {
      badge.className = "badge " + (ready ? "badge-ok" : "badge-amber");
      badge.textContent = ready ? "✓ " + t("paths_badge_ok") : t("paths_badge_setup");
    }
    if (autoToggleAccordion && acc) {
      acc.open = !hasGameDir && !hasGameExe;
    }
  }

  function collectConfig() {
    const cfg = Object.assign({}, state.config || {});
    cfg.ui_lang = state.lang;
    TEXT_FIELDS.forEach((k) => {
      const el = document.getElementById("f-" + k);
      if (el) cfg[k] = el.value;
    });
    BOOL_FIELDS.forEach((k) => {
      const el = document.getElementById("f-" + k);
      if (el) cfg[k] = Boolean(el.checked);
    });
    cfg.extra_env = (state.config && state.config.extra_env) ? state.config.extra_env : [];
    state.config = cfg;
    return cfg;
  }

  function scheduleSave(markCustom) {
    const cfg = collectConfig();
    if (markCustom && cfg.preset !== "custom") {
      cfg.preset = "custom";
      updatePresetUi();
    }
    updateFgWarning();
    updatePathsBadge(false);
    clearTimeout(state.saveTimer);
    state.saveTimer = setTimeout(() => {
      post({ cmd: "save_config", config: collectConfig() });
    }, 220);
  }

  function normalizePresetId(id) {
    if (id === "rtx5070_lossless" || id === "nvidia_12gb_lossless") return "nvidia_12gb_lossless";
    if (id === "balanced_1440p" || id === "nvidia_8gb") return "nvidia_8gb";
    if (id === "nvidia_16_24gb_ultra") return "nvidia_16_24gb_ultra";
    if (id === "safe_diagnostic") return "safe_diagnostic";
    return "custom";
  }

  function targetNvProfileMb() {
    if (state.lastPcCheck && state.lastPcCheck.nv_recommended_mb) {
      return state.lastPcCheck.nv_recommended_mb;
    }
    const active = normalizePresetId((state.config && state.config.preset) || "nvidia_12gb_lossless");
    return active === "nvidia_8gb" ? 1024 : 2048;
  }

  function updateNvApplyLabel() {
    const applyBtn = document.getElementById("btn-nv-apply");
    if (applyBtn && !applyBtn.disabled) {
      const mb = targetNvProfileMb();
      applyBtn.textContent = mb <= 1024 ? t("btn_nv_apply_1024") : t("btn_nv_apply_2048");
    }
  }

  function updatePresetUi() {
    const active = normalizePresetId((state.config && state.config.preset) || "nvidia_12gb_lossless");
    document.querySelectorAll(".preset-card").forEach((c) => {
      c.classList.toggle("active", c.getAttribute("data-preset") === active);
    });
    const labels = {
      nvidia_12gb_lossless: t("preset_nv12_name"),
      nvidia_8gb: t("preset_nv8_name"),
      nvidia_16_24gb_ultra: t("preset_nv16_name"),
      safe_diagnostic: t("preset_safe_name"),
      custom: t("preset_custom_name")
    };
    const pill = document.getElementById("active-preset-pill");
    if (pill) pill.textContent = labels[active] || active;
    updateNvApplyLabel();
  }

  function updateFgWarning() {
    const fg = document.getElementById("f-frame_generation");
    const sleep = document.getElementById("f-reflex_sleep");
    const warn = document.getElementById("warn-fg-sleep");
    if (!fg || !sleep || !warn) return;
    const show = fg.value !== "off" && fg.value !== "default" && !sleep.checked;
    warn.classList.toggle("hidden", !show);
  }

  function updateRunStatusUi() {
    const pill = document.getElementById("run-status-pill");
    const txt = document.getElementById("run-status-text");
    const btn = document.getElementById("btn-launch-stop");
    const precache = document.getElementById("btn-precache");
    const heroBtn = document.getElementById("btn-hero-launch");
    const heroLabel = document.getElementById("btn-hero-launch-label");
    const heroPrecache = document.getElementById("btn-hero-precache");
    const dot = document.getElementById("nav-live-dot");
    if (state.running) {
      pill.classList.add("running");
      txt.textContent = t("status_running") + (state.pid ? " (PID " + state.pid + ")" : "");
      btn.textContent = t("btn_stop");
      btn.classList.remove("btn-primary");
      btn.classList.add("btn-danger");
      precache.disabled = true;
      if (heroBtn) heroBtn.classList.add("running");
      if (heroLabel) heroLabel.textContent = t("btn_hero_stop");
      if (heroPrecache) heroPrecache.disabled = true;
      dot.classList.add("running");
    } else {
      pill.classList.remove("running");
      txt.textContent = t("status_stopped");
      btn.textContent = t("btn_launch");
      btn.classList.remove("btn-danger");
      btn.classList.add("btn-primary");
      precache.disabled = false;
      if (heroBtn) heroBtn.classList.remove("running");
      if (heroLabel) heroLabel.textContent = t("btn_hero_launch");
      if (heroPrecache) heroPrecache.disabled = false;
      dot.classList.remove("running");
    }
  }

  function setHeroTile(id, status, valText, subText) {
    const tile = document.getElementById(id);
    const valEl = document.getElementById(id + "-val");
    const subEl = document.getElementById(id + "-sub");
    if (tile) {
      tile.classList.remove("st-ok", "st-warn", "st-fail");
      if (status === "ok" || status === "warn" || status === "fail") {
        tile.classList.add("st-" + status);
      }
    }
    if (valEl && valText !== undefined) valEl.textContent = valText;
    if (subEl && subText !== undefined) subEl.textContent = subText;
  }

  function updateHeroHardwareTiles() {
    const isEn = state.lang === "en";
    const report = state.lastPcCheck;
    const byId = {};
    if (report && Array.isArray(report.checks)) {
      report.checks.forEach((c) => { byId[c.id] = c; });
    }

    if (byId.gpu_vram) {
      const detail = isEn ? byId.gpu_vram.detail_en : byId.gpu_vram.detail_it;
      const parts = detail.split(" · ");
      const gpuName = parts[0] || detail;
      const vramPart = parts.slice(1).join(" · ") || "DXGI";
      setHeroTile("hero-gpu", byId.gpu_vram.status, gpuName, vramPart);
    }

    if (byId.cpu_avx2) {
      const detail = isEn ? byId.cpu_avx2.detail_en : byId.cpu_avx2.detail_it;
      const parts = detail.split(" · ");
      const cpuName = parts[0] || detail;
      const cpuMeta = parts.slice(1).join(" · ") || "x86-64-v3";
      setHeroTile("hero-cpu", byId.cpu_avx2.status, cpuName, cpuMeta);
    }

    const nv = state.lastNvStatus;
    const nvCheck = byId.nvidia_profile;
    const rebarCheck = byId.rebar;
    if (nv || nvCheck || rebarCheck) {
      const nvStatus =
        (nvCheck && nvCheck.status === "fail") || (rebarCheck && rebarCheck.status === "fail") ? "fail" :
        (nvCheck && nvCheck.status === "warn") || (rebarCheck && rebarCheck.status === "warn") ? "warn" :
        (nvCheck && nvCheck.status === "ok") || (nv && nv.shader_heap_ok) ? "ok" : "";
      const heapVal = nv && nv.shader_heap_label
        ? nv.shader_heap_label
        : (nvCheck ? (isEn ? nvCheck.detail_en : nvCheck.detail_it).split(" · ")[0] : t("hero_tile_unknown"));
      const subParts = [];
      if (nv) {
        subParts.push(nv.dxcache_isolated ? t("lbl_nv_dxcache_on") : (nv.dxcache_label || t("lbl_nv_dxcache_off")));
      }
      if (rebarCheck) {
        const rd = isEn ? rebarCheck.detail_en : rebarCheck.detail_it;
        subParts.push(rd.split(" (")[0]);
      }
      setHeroTile("hero-nv", nvStatus, heapVal, subParts.join(" · ") || "—");
    }

    const m = state.lastMaintenance;
    if (m) {
      const psoSize = formatBytes(m.pipeline_cache.bytes);
      const totalSize = formatBytes(m.cache_total.bytes);
      const sub = m.pipeline_cache.files + " files · " + totalSize;
      setHeroTile("hero-cache", m.pipeline_cache.files > 0 ? "ok" : "", psoSize, sub);
    }
  }

  function renderPreview(preview) {
    const box = document.getElementById("cmd-preview");
    const badge = document.getElementById("preview-env-count");
    if (!preview || !box) return;
    const lines = [
      "CWD: " + preview.working_dir,
      "CMD: " + preview.command_line,
      "",
      ...preview.env_lines
    ];
    state.lastPreviewText = lines.join("\n");
    box.textContent = state.lastPreviewText;
    if (badge) badge.textContent = preview.env_count + " env";
  }

  function renderExtraEnv() {
    const host = document.getElementById("extra-env-list");
    if (!host) return;
    const list = (state.config && state.config.extra_env) ? state.config.extra_env : [];
    host.innerHTML = "";
    list.forEach((entry, idx) => {
      const row = document.createElement("div");
      row.className = "env-row";

      const chk = document.createElement("input");
      chk.type = "checkbox";
      chk.checked = entry.enabled !== false;
      chk.addEventListener("change", () => {
        list[idx].enabled = chk.checked;
        scheduleSave(false);
      });

      const keyIn = document.createElement("input");
      keyIn.type = "text";
      keyIn.className = "mono";
      keyIn.placeholder = t("ph_env_key");
      keyIn.value = entry.key || "";
      keyIn.addEventListener("input", () => {
        list[idx].key = keyIn.value;
        scheduleSave(false);
      });

      const valIn = document.createElement("input");
      valIn.type = "text";
      valIn.className = "mono";
      valIn.placeholder = t("ph_env_val");
      valIn.value = entry.value || "";
      valIn.addEventListener("input", () => {
        list[idx].value = valIn.value;
        scheduleSave(false);
      });

      const del = document.createElement("button");
      del.type = "button";
      del.className = "btn btn-danger btn-sm";
      del.textContent = t("btn_remove");
      del.addEventListener("click", () => {
        list.splice(idx, 1);
        renderExtraEnv();
        scheduleSave(false);
      });

      row.appendChild(chk);
      row.appendChild(keyIn);
      row.appendChild(valIn);
      row.appendChild(del);
      host.appendChild(row);
    });
  }

  function renderNvStatus(nv) {
    state.lastNvStatus = nv;
    const heapEl = document.getElementById("nv-heap-val");
    const dxEl = document.getElementById("nv-dxcache-val");
    const dxPathEl = document.getElementById("nv-dxcache-path");
    const rawEl = document.getElementById("nv-raw-output");
    const applyBtn = document.getElementById("btn-nv-apply");
    if (applyBtn) {
      applyBtn.disabled = false;
      updateNvApplyLabel();
    }
    if (!nv) return;
    heapEl.textContent = nv.shader_heap_label || "—";
    heapEl.style.color = nv.shader_heap_ok ? "#34d399" : "#fcd34d";
    if (nv.dxcache_isolated) {
      dxEl.textContent = t("lbl_nv_dxcache_on");
      dxEl.style.color = "#34d399";
      if (dxPathEl) dxPathEl.textContent = nv.dxcache_dir || "";
    } else {
      dxEl.textContent = nv.dxcache_supported ? t("lbl_nv_dxcache_off") : (nv.dxcache_label || "—");
      dxEl.style.color = "#fcd34d";
      if (dxPathEl) dxPathEl.textContent = "";
    }
    rawEl.textContent = nv.raw_output || nv.error || "—";
    updateHeroHardwareTiles();
  }

  function renderMaintenance(m) {
    state.lastMaintenance = m;
    if (!m) return;
    document.getElementById("stat-pipeline-val").textContent = formatBytes(m.pipeline_cache.bytes);
    document.getElementById("stat-pipeline-path").textContent = m.pipeline_cache.files + " files · " + m.pipeline_cache.path;
    document.getElementById("stat-cache-val").textContent = formatBytes(m.cache_total.bytes);
    document.getElementById("stat-cache-path").textContent = m.cache_total.files + " files · " + m.cache_total.path;
    document.getElementById("stat-data-val").textContent = formatBytes(m.data_saves.bytes);
    document.getElementById("stat-data-path").textContent = m.data_saves.files + " files · " + m.data_saves.path;
    document.getElementById("stat-logs-val").textContent = formatBytes(m.logs_dir.bytes);
    document.getElementById("stat-logs-path").textContent = m.logs_dir.files + " files · " + m.logs_dir.path;
    updateHeroHardwareTiles();

    const listEl = document.getElementById("backup-list");
    listEl.innerHTML = "";
    if (!m.backups || m.backups.length === 0) {
      const empty = document.createElement("div");
      empty.className = "field-hint";
      empty.textContent = t("backups_empty");
      listEl.appendChild(empty);
      return;
    }
    m.backups.forEach((b) => {
      const row = document.createElement("div");
      row.className = "backup-row";
      const left = document.createElement("span");
      left.className = "mono";
      left.textContent = b.name;
      const right = document.createElement("span");
      right.style.color = "#94a3b8";
      right.textContent = formatBytes(b.bytes) + " (" + b.files + " files)";
      row.appendChild(left);
      row.appendChild(right);
      listEl.appendChild(row);
    });
    updateHeroHardwareTiles();
  }

  function renderPcCheck(report) {
    state.lastPcCheck = report;
    state.pcCheckBusy = false;
    const btn = document.getElementById("btn-pc-check");
    if (btn) {
      btn.disabled = false;
      btn.textContent = t("btn_pc_check");
    }
    const badge = document.getElementById("pc-check-verdict");
    const recBtn = document.getElementById("pc-check-rec-preset");
    const summaryEl = document.getElementById("pc-check-summary");
    const listEl = document.getElementById("pc-check-list");
    if (!report || !badge || !summaryEl || !listEl) return;

    badge.className = "badge " + (
      report.verdict === "ready" ? "badge-ok" :
      report.verdict === "warnings" ? "badge-warn" : "badge-fail"
    );
    badge.textContent =
      report.verdict === "ready" ? t("pccheck_verdict_ready") :
      report.verdict === "warnings" ? t("pccheck_verdict_warn") :
      t("pccheck_verdict_fail");

    if (recBtn && report.recommended_preset) {
      const recLabel = state.lang === "en" ? report.recommended_label_en : report.recommended_label_it;
      recBtn.textContent = t("pccheck_rec_prefix") + " " + recLabel;
      recBtn.setAttribute("data-rec-preset", report.recommended_preset);
      recBtn.classList.remove("hidden");
    }

    summaryEl.classList.remove("hidden");
    summaryEl.innerHTML = "";
    const makeCount = (text, cls) => {
      const span = document.createElement("span");
      span.className = "badge " + cls;
      span.textContent = text;
      return span;
    };
    summaryEl.appendChild(makeCount("✓ " + report.ok_count + " " + t("pccheck_summary_ok"), "badge-ok"));
    summaryEl.appendChild(makeCount("! " + report.warn_count + " " + t("pccheck_summary_warn"), "badge-warn"));
    summaryEl.appendChild(makeCount("× " + report.fail_count + " " + t("pccheck_summary_fail"), "badge-fail"));

    listEl.classList.remove("hidden");
    listEl.innerHTML = "";
    const isEn = state.lang === "en";
    (report.checks || []).forEach((item) => {
      const row = document.createElement("div");
      row.className = "check-row st-" + item.status;

      const left = document.createElement("div");
      left.className = "check-left";

      const icon = document.createElement("span");
      icon.className = "check-icon";
      icon.textContent = item.status === "ok" ? "✓" : item.status === "info" ? "i" : item.status === "warn" ? "!" : "×";

      const meta = document.createElement("div");
      const title = document.createElement("div");
      title.className = "check-title";
      title.textContent = isEn ? item.title_en : item.title_it;

      const detail = document.createElement("div");
      detail.className = "check-detail mono";
      detail.textContent = isEn ? item.detail_en : item.detail_it;

      meta.appendChild(title);
      meta.appendChild(detail);

      const hintText = isEn ? item.hint_en : item.hint_it;
      if (hintText) {
        const hint = document.createElement("div");
        hint.className = "check-hint";
        hint.textContent = hintText;
        meta.appendChild(hint);
      }

      left.appendChild(icon);
      left.appendChild(meta);
      row.appendChild(left);

      if (item.action === "apply_nv_profile") {
        const mb = report.nv_recommended_mb || targetNvProfileMb();
        const actBtn = document.createElement("button");
        actBtn.type = "button";
        actBtn.className = "btn btn-teal btn-sm";
        actBtn.textContent = mb <= 1024 ? t("btn_nv_apply_1024") : t("btn_nv_apply_2048");
        actBtn.addEventListener("click", () => {
          post({
            cmd: "apply_nv_profile",
            config: collectConfig(),
            mb,
            isolate_dxcache: true,
            remove: false
          });
        });
        row.appendChild(actBtn);
      }

      listEl.appendChild(row);
    });
    updateHeroHardwareTiles();
  }

  function triggerPcCheck() {
    if (state.pcCheckBusy) return;
    state.pcCheckBusy = true;
    const btn = document.getElementById("btn-pc-check");
    if (btn) {
      btn.disabled = true;
      btn.textContent = t("btn_pc_checking");
    }
    post({ cmd: "run_pc_check", config: collectConfig() });
  }

  function classifyLogLine(text, stream) {
    if (stream === "sys") return "log-sys";
    if (stream === "stderr" || /\b(ERROR|FATAL|PANIC|EXCEPTION|0x887A|0xc0000005)\b/i.test(text)) {
      return "log-error";
    }
    if (/\bWARN(ING)?\b/i.test(text)) return "log-warn";
    if (/\b(fps|sessionwatch|frame\s*time|frametime)\b/i.test(text)) return "log-telemetry";
    return "log-" + (stream || "stdout");
  }

  function updateConsoleCount() {
    const countEl = document.getElementById("console-count");
    if (!countEl) return;
    const total = state.logBuffer.length;
    const filter = state.consoleFilter;
    if (!filter) {
      countEl.textContent = total + " " + t("console_lines_suffix");
      return;
    }
    const out = document.getElementById("console-output");
    const visible = out ? out.querySelectorAll(".log-line:not(.filtered-out)").length : 0;
    countEl.textContent = visible + " / " + total + " " + t("console_lines_suffix");
  }

  function applyConsoleFilter() {
    const out = document.getElementById("console-output");
    if (!out || state.logBuffer.length === 0) {
      updateConsoleCount();
      return;
    }
    const needle = state.consoleFilter;
    out.querySelectorAll(".log-line").forEach((el) => {
      if (!needle) {
        el.classList.remove("filtered-out");
      } else {
        const matches = el.textContent.toLowerCase().includes(needle);
        el.classList.toggle("filtered-out", !matches);
      }
    });
    updateConsoleCount();
  }

  function renderConsolePlaceholder() {
    const out = document.getElementById("console-output");
    if (!out) return;
    out.innerHTML = "";
    const line = document.createElement("div");
    line.className = "log-line log-sys";
    line.textContent = t("console_ready");
    out.appendChild(line);
    updateConsoleCount();
  }

  function appendLogLine(entry) {
    const out = document.getElementById("console-output");
    if (!out) return;
    if (state.logBuffer.length === 0) {
      out.innerHTML = "";
    }
    const stamp = new Date().toLocaleTimeString([], { hour12: false });
    const text = "[" + stamp + "] " + entry.text;
    state.logBuffer.push(text);
    if (state.logBuffer.length > MAX_LOG_LINES) {
      state.logBuffer.shift();
      if (out.firstChild) out.removeChild(out.firstChild);
    }
    const div = document.createElement("div");
    const cls = classifyLogLine(entry.text || "", entry.stream || "stdout");
    div.className = "log-line " + cls;
    if (state.consoleFilter && !text.toLowerCase().includes(state.consoleFilter)) {
      div.classList.add("filtered-out");
    }
    div.textContent = text;
    out.appendChild(div);
    updateConsoleCount();
    const auto = document.getElementById("chk-autoscroll");
    if (auto && auto.checked) {
      out.scrollTop = out.scrollHeight;
    }
  }

  // Receive events pushed from Rust backend
  window.__fluidReceive = function(msg) {
    if (!msg || !msg.event) return;
    switch (msg.event) {
      case "init_data":
        populateForm(msg.config);
        renderPreview(msg.preview);
        state.running = Boolean(msg.status && msg.status.running);
        state.pid = msg.status ? msg.status.pid : null;
        updateRunStatusUi();
        renderNvStatus(msg.nv_status);
        renderMaintenance(msg.maintenance);
        updatePathsBadge(true);
        if (!state.initialPcCheckDone) {
          state.initialPcCheckDone = true;
          triggerPcCheck();
        }
        break;
      case "config_saved":
        if (msg.preview) renderPreview(msg.preview);
        document.getElementById("save-indicator").textContent = t("saved_ok");
        break;
      case "preset_applied":
        populateForm(msg.config);
        renderPreview(msg.preview);
        showToast(t("toast_preset") + " " + document.getElementById("active-preset-pill").textContent);
        break;
      case "auto_detected":
        populateForm(msg.config);
        renderPreview(msg.preview);
        showToast(t("toast_autodetect"));
        break;
      case "path_picked":
        if (msg.field && msg.path) {
          const el = document.getElementById("f-" + msg.field);
          if (el) el.value = msg.path;
          if (msg.auto_game_exe) {
            const exeEl = document.getElementById("f-game_exe");
            if (exeEl) exeEl.value = msg.auto_game_exe;
          }
          if (msg.auto_game_dir) {
            const dirEl = document.getElementById("f-game_dir");
            if (dirEl && !dirEl.value.trim()) dirEl.value = msg.auto_game_dir;
          }
          scheduleSave(false);
        }
        break;
      case "run_status":
        state.running = Boolean(msg.status && msg.status.running);
        state.pid = msg.status ? msg.status.pid : null;
        updateRunStatusUi();
        break;
      case "log_line":
        appendLogLine(msg.line);
        break;
      case "nv_status":
        renderNvStatus(msg.nv_status);
        break;
      case "nv_applied":
        renderNvStatus(msg.nv_status);
        showToast(msg.summary || t("toast_nv_ok"));
        if (state.lastPcCheck) triggerPcCheck();
        break;
      case "pc_check_result":
        renderPcCheck(msg.report);
        break;
      case "maintenance_summary":
        renderMaintenance(msg.maintenance);
        break;
      case "backup_done":
        renderMaintenance(msg.maintenance);
        showToast(t("toast_backup_ok") + " " + msg.result.files_copied + " files (" + formatBytes(msg.result.bytes_copied) + ")");
        break;
      case "zip_logs_done":
        showToast(msg.message || t("toast_ziplogs_ok"));
        break;
      case "error": {
        const applyBtn = document.getElementById("btn-nv-apply");
        if (applyBtn) {
          applyBtn.disabled = false;
          updateNvApplyLabel();
        }
        showToast(msg.message || "Error", true);
        break;
      }
    }
  };

  function bindEvents() {
    document.querySelectorAll(".nav-btn").forEach((btn) => {
      btn.addEventListener("click", () => switchTab(btn.getAttribute("data-tab")));
    });

    document.getElementById("lang-it").addEventListener("click", () => {
      state.lang = "it";
      applyI18n();
      scheduleSave(false);
    });
    document.getElementById("lang-en").addEventListener("click", () => {
      state.lang = "en";
      applyI18n();
      scheduleSave(false);
    });

    document.querySelectorAll(".preset-card").forEach((card) => {
      card.addEventListener("click", () => {
        const preset = card.getAttribute("data-preset");
        if (preset === "custom") {
          state.config.preset = "custom";
          updatePresetUi();
          scheduleSave(false);
        } else {
          post({ cmd: "apply_preset", preset, config: collectConfig() });
        }
      });
    });

    TEXT_FIELDS.forEach((k) => {
      const el = document.getElementById("f-" + k);
      if (!el) return;
      const isPath = el.getAttribute("data-path-field") === "true";
      const evt = el.tagName === "SELECT" ? "change" : "input";
      el.addEventListener(evt, () => scheduleSave(!isPath));
    });

    BOOL_FIELDS.forEach((k) => {
      const el = document.getElementById("f-" + k);
      if (!el) return;
      el.addEventListener("change", () => scheduleSave(true));
    });

    document.getElementById("btn-autodetect").addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      post({ cmd: "auto_detect", config: collectConfig() });
    });

    const toggleEnvBtn = document.getElementById("btn-toggle-env");
    if (toggleEnvBtn) {
      toggleEnvBtn.addEventListener("click", () => {
        const shown = document.body.classList.toggle("show-env-tags");
        toggleEnvBtn.classList.toggle("active", shown);
      });
    }

    const pcBtn = document.getElementById("btn-pc-check");
    if (pcBtn) {
      pcBtn.addEventListener("click", (e) => {
        e.preventDefault();
        e.stopPropagation();
        const acc = document.getElementById("acc-pccheck");
        if (acc) acc.open = true;
        triggerPcCheck();
      });
    }
    const recBtn = document.getElementById("pc-check-rec-preset");
    if (recBtn) {
      recBtn.addEventListener("click", (e) => {
        e.preventDefault();
        e.stopPropagation();
        const preset = recBtn.getAttribute("data-rec-preset");
        if (preset) {
          post({ cmd: "apply_preset", preset, config: collectConfig() });
        }
      });
    }

    document.querySelectorAll("[data-pick-file]").forEach((btn) => {
      btn.addEventListener("click", () => {
        post({
          cmd: "pick_file",
          field: btn.getAttribute("data-pick-file"),
          title: btn.getAttribute("data-pick-file")
        });
      });
    });

    document.querySelectorAll("[data-pick-folder]").forEach((btn) => {
      btn.addEventListener("click", () => {
        post({
          cmd: "pick_folder",
          field: btn.getAttribute("data-pick-folder"),
          title: btn.getAttribute("data-pick-folder")
        });
      });
    });

    document.getElementById("btn-add-env").addEventListener("click", () => {
      if (!state.config.extra_env) state.config.extra_env = [];
      state.config.extra_env.push({ key: "", value: "", enabled: true });
      renderExtraEnv();
      scheduleSave(false);
    });

    const triggerLaunchStop = () => {
      if (state.running) {
        post({ cmd: "stop" });
      } else {
        switchTab("console");
        post({ cmd: "launch", config: collectConfig(), preload: false });
      }
    };
    const triggerPrecache = () => {
      if (!state.running) {
        switchTab("console");
        post({ cmd: "launch", config: collectConfig(), preload: true });
      }
    };

    document.getElementById("btn-launch-stop").addEventListener("click", triggerLaunchStop);
    document.getElementById("btn-precache").addEventListener("click", triggerPrecache);
    const heroLaunch = document.getElementById("btn-hero-launch");
    if (heroLaunch) heroLaunch.addEventListener("click", triggerLaunchStop);
    const heroPrecache = document.getElementById("btn-hero-precache");
    if (heroPrecache) heroPrecache.addEventListener("click", triggerPrecache);

    document.getElementById("btn-nv-check").addEventListener("click", () => {
      post({ cmd: "check_nv_profile", config: collectConfig() });
    });
    document.getElementById("btn-nv-apply").addEventListener("click", () => {
      const btn = document.getElementById("btn-nv-apply");
      if (btn) {
        btn.disabled = true;
        btn.textContent = t("btn_nv_applying");
      }
      const isolate = document.getElementById("nv-isolate-chk").checked;
      post({ cmd: "apply_nv_profile", config: collectConfig(), mb: targetNvProfileMb(), isolate_dxcache: isolate, remove: false });
    });
    document.getElementById("btn-nv-remove").addEventListener("click", () => {
      post({ cmd: "apply_nv_profile", config: collectConfig(), mb: 0, isolate_dxcache: false, remove: true });
    });

    document.getElementById("btn-rescan").addEventListener("click", () => {
      post({ cmd: "scan_maintenance", config: collectConfig() });
    });
    document.getElementById("btn-backup").addEventListener("click", () => {
      post({ cmd: "backup_saves", config: collectConfig() });
    });
    document.getElementById("btn-ziplogs").addEventListener("click", () => {
      post({ cmd: "zip_logs", config: collectConfig() });
    });

    document.querySelectorAll("[data-open-folder]").forEach((btn) => {
      btn.addEventListener("click", () => {
        post({ cmd: "open_folder", config: collectConfig(), target: btn.getAttribute("data-open-folder") });
      });
    });

    document.getElementById("btn-copy-preview").addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (navigator.clipboard && state.lastPreviewText) {
        navigator.clipboard.writeText(state.lastPreviewText).then(() => showToast(t("toast_copied")));
      }
    });

    const filterInput = document.getElementById("console-filter");
    if (filterInput) {
      filterInput.addEventListener("input", () => {
        state.consoleFilter = filterInput.value.trim().toLowerCase();
        applyConsoleFilter();
      });
    }

    document.getElementById("btn-clear-log").addEventListener("click", () => {
      state.logBuffer = [];
      renderConsolePlaceholder();
    });

    document.getElementById("btn-copy-log").addEventListener("click", () => {
      if (navigator.clipboard) {
        navigator.clipboard.writeText(state.logBuffer.join("\n")).then(() => showToast(t("toast_copied")));
      }
    });
  }

  document.addEventListener("DOMContentLoaded", () => {
    bindEvents();
    renderConsolePlaceholder();
    post({ cmd: "init" });
  });
})();
"##;
