//! Semantic HTML body markup for the Fluid Port Launcher dashboard.

pub const BODY_HTML: &str = r##"
<div class="app-shell">
  <aside class="sidebar">
    <div class="brand">
      <div class="brand-logo">{{LOGO_SVG}}</div>
      <div class="brand-text">
        <h1>Fluid Port <span class="badge badge-teal" style="font-size:10px;vertical-align:middle;">Pack 25</span></h1>
        <div class="brand-sub" data-i18n="brand_sub">NVIDIA RTX 8–24 GB · Baseline: RTX 5070 + R7 5700X</div>
      </div>
    </div>

    <nav class="nav-list">
      <button class="nav-btn active" data-tab="dashboard">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="7" height="9" rx="1.5"/><rect x="14" y="3" width="7" height="5" rx="1.5"/><rect x="14" y="12" width="7" height="9" rx="1.5"/><rect x="3" y="16" width="7" height="5" rx="1.5"/></svg>
        <span data-i18n="nav_dashboard">Dashboard & Percorsi</span>
      </button>
      <button class="nav-btn" data-tab="display">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4"/></svg>
        <span data-i18n="nav_display">Display & Upscaling</span>
      </button>
      <button class="nav-btn" data-tab="vram">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="4" y="4" width="16" height="16" rx="2"/><rect x="9" y="9" width="6" height="6"/><path d="M9 1v3M15 1v3M9 20v3M15 20v3M20 9h3M20 15h3M1 9h3M1 15h3"/></svg>
        <span data-i18n="nav_vram">VRAM & GPU</span>
      </button>
      <button class="nav-btn" data-tab="cpu">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83M2 12h4M18 12h4M4.93 19.07l2.83-2.83M16.24 7.76l2.83-2.83"/></svg>
        <span data-i18n="nav_cpu">CPU, Audio & Extra</span>
      </button>
      <button class="nav-btn" data-tab="maintenance">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg>
        <span data-i18n="nav_maintenance">NVIDIA & Manutenzione</span>
      </button>
      <button class="nav-btn" data-tab="console">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>
        <span data-i18n="nav_console">Console Live</span>
        <span id="nav-live-dot" class="live-dot"></span>
      </button>
    </nav>

    <div class="sidebar-footer">
      <div class="sidebar-status-card">
        <span data-i18n="sidebar_lossless">100% Lossless · Cache NONE</span>
        <strong>RTX</strong>
      </div>
      <div class="lang-switch">
        <button id="lang-it" class="lang-btn active" type="button">IT</button>
        <button id="lang-en" class="lang-btn" type="button">EN</button>
      </div>
      <div id="save-indicator" class="save-indicator">fluid-launcher.json</div>
    </div>
  </aside>

  <div class="main-col">
    <header class="topbar">
      <div class="topbar-left">
        <h2 id="page-title" class="page-title" data-i18n="nav_dashboard">Dashboard & Percorsi</h2>
        <span id="active-preset-pill" class="badge badge-teal">NVIDIA 12 GB Lossless</span>
      </div>
      <div class="topbar-right">
        <button id="btn-toggle-env" class="btn btn-sm btn-env-toggle" type="button" data-i18n-title="btn_toggle_env_title">&lt;/&gt;</button>
        <div id="run-status-pill" class="status-pill">
          <span class="dot"></span>
          <span id="run-status-text" data-i18n="status_stopped">Fermo</span>
        </div>
        <button id="btn-precache" class="btn btn-sm" type="button" data-i18n="btn_precache">Pre-cache Offline</button>
        <button id="btn-launch-stop" class="btn btn-primary" type="button" data-i18n="btn_launch">Avvia Fluid Port</button>
      </div>
    </header>

    <main class="workspace">
      <!-- TAB 1: DASHBOARD & PATHS -->
      <section id="tab-dashboard" class="tab-panel active">
        <div class="hero-banner">
          <div class="hero-grid-bg"></div>
          <svg class="hero-svg" viewBox="0 0 640 260" preserveAspectRatio="none" fill="none" aria-hidden="true">
            <defs>
              <linearGradient id="heroWave1" x1="0" y1="60" x2="640" y2="210" gradientUnits="userSpaceOnUse">
                <stop offset="0%" stop-color="#22d3ee" stop-opacity="0.45"/>
                <stop offset="52%" stop-color="#6366f1" stop-opacity="0.32"/>
                <stop offset="100%" stop-color="#ec4899" stop-opacity="0.38"/>
              </linearGradient>
              <linearGradient id="heroWave2" x1="80" y1="20" x2="620" y2="240" gradientUnits="userSpaceOnUse">
                <stop offset="0%" stop-color="#22d3ee" stop-opacity="0.24"/>
                <stop offset="60%" stop-color="#818cf8" stop-opacity="0.16"/>
                <stop offset="100%" stop-color="#ec4899" stop-opacity="0.06"/>
              </linearGradient>
            </defs>
            <path d="M0 185C110 120 210 215 340 148C455 88 545 145 640 92V260H0Z" fill="url(#heroWave2)"/>
            <path d="M0 165C115 95 225 190 355 122C468 62 552 122 640 68" stroke="url(#heroWave1)" stroke-width="2.5"/>
            <path d="M40 210C155 148 265 225 395 162C502 110 572 152 640 118" stroke="url(#heroWave1)" stroke-width="1.5" opacity="0.65"/>
            <circle cx="548" cy="64" r="44" fill="#ec4899" opacity="0.1"/>
            <circle cx="468" cy="112" r="56" fill="#22d3ee" opacity="0.08"/>
          </svg>
          <div class="hero-inner">
            <div class="hero-top">
              <div class="hero-copy">
                <div class="hero-eyebrow" data-i18n="hero_eyebrow">100% LOSSLESS · DIRECT3D 12 · WINDOWS 11</div>
                <h2 class="hero-title">Fluid Port</h2>
                <p class="hero-subtitle" data-i18n="hero_subtitle"></p>
              </div>
            </div>

            <div class="hero-actions">
              <button id="btn-hero-launch" class="btn btn-hero-play" type="button">
                <svg viewBox="0 0 24 24" fill="currentColor"><polygon points="6 4 20 12 6 20 6 4"/></svg>
                <span id="btn-hero-launch-label" data-i18n="btn_hero_launch">AVVIA GIOCO</span>
              </button>
              <button id="btn-hero-precache" class="btn btn-hero-secondary" type="button">
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>
                <span data-i18n="btn_hero_precache">Pre-cache Shaders</span>
              </button>
              <div class="hero-quick-links">
                <button class="hero-pill" type="button" data-open-folder="game" data-i18n="hero_quick_game"></button>
                <button class="hero-pill" type="button" data-open-folder="data" data-i18n="hero_quick_saves"></button>
                <button class="hero-pill" type="button" data-open-folder="logs" data-i18n="hero_quick_logs"></button>
              </div>
            </div>

            <div class="hero-specs-grid">
              <div id="hero-gpu" class="hero-tile">
                <div class="hero-tile-head">
                  <span data-i18n="hero_tile_gpu"></span>
                  <span class="hero-tile-dot"></span>
                </div>
                <div id="hero-gpu-val" class="hero-tile-val" data-i18n="hero_tile_scanning"></div>
                <div id="hero-gpu-sub" class="hero-tile-sub">—</div>
              </div>
              <div id="hero-cpu" class="hero-tile">
                <div class="hero-tile-head">
                  <span data-i18n="hero_tile_cpu"></span>
                  <span class="hero-tile-dot"></span>
                </div>
                <div id="hero-cpu-val" class="hero-tile-val" data-i18n="hero_tile_scanning"></div>
                <div id="hero-cpu-sub" class="hero-tile-sub">—</div>
              </div>
              <div id="hero-nv" class="hero-tile">
                <div class="hero-tile-head">
                  <span data-i18n="hero_tile_nv"></span>
                  <span class="hero-tile-dot"></span>
                </div>
                <div id="hero-nv-val" class="hero-tile-val" data-i18n="hero_tile_scanning"></div>
                <div id="hero-nv-sub" class="hero-tile-sub">—</div>
              </div>
              <div id="hero-cache" class="hero-tile">
                <div class="hero-tile-head">
                  <span data-i18n="hero_tile_cache"></span>
                  <span class="hero-tile-dot"></span>
                </div>
                <div id="hero-cache-val" class="hero-tile-val" data-i18n="hero_tile_scanning"></div>
                <div id="hero-cache-sub" class="hero-tile-sub">—</div>
              </div>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-head">
            <h3 class="card-title"><span data-i18n="presets_title">Preset Hardware (1-Click)</span> <span class="badge badge-teal">100% Lossless</span></h3>
          </div>
          <p class="card-desc" data-i18n="presets_desc"></p>
          <div class="grid-5">
            <button type="button" class="preset-card" data-preset="nvidia_12gb_lossless">
              <div class="preset-top">
                <span class="preset-icon"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="6" width="18" height="12" rx="2"/><circle cx="9" cy="12" r="2.5"/><path d="M15 10h3M15 14h3"/></svg></span>
                <span class="badge badge-ok" data-i18n="preset_nv12_badge"></span>
              </div>
              <span class="preset-name" data-i18n="preset_nv12_name"></span>
              <span class="preset-sub" data-i18n="preset_nv12_desc"></span>
            </button>
            <button type="button" class="preset-card" data-preset="nvidia_8gb">
              <div class="preset-top">
                <span class="preset-icon"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="4" y="4" width="16" height="16" rx="2"/><rect x="9" y="9" width="6" height="6"/><path d="M9 1v3M15 1v3M9 20v3M15 20v3"/></svg></span>
              </div>
              <span class="preset-name" data-i18n="preset_nv8_name"></span>
              <span class="preset-sub" data-i18n="preset_nv8_desc"></span>
            </button>
            <button type="button" class="preset-card" data-preset="nvidia_16_24gb_ultra">
              <div class="preset-top">
                <span class="preset-icon"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg></span>
              </div>
              <span class="preset-name" data-i18n="preset_nv16_name"></span>
              <span class="preset-sub" data-i18n="preset_nv16_desc"></span>
            </button>
            <button type="button" class="preset-card" data-preset="safe_diagnostic">
              <div class="preset-top">
                <span class="preset-icon"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/><path d="M12 8v4M12 16h.01"/></svg></span>
              </div>
              <span class="preset-name" data-i18n="preset_safe_name"></span>
              <span class="preset-sub" data-i18n="preset_safe_desc"></span>
            </button>
            <button type="button" class="preset-card" data-preset="custom">
              <div class="preset-top">
                <span class="preset-icon"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="4" y1="21" x2="4" y2="14"/><line x1="4" y1="10" x2="4" y2="3"/><line x1="12" y1="21" x2="12" y2="12"/><line x1="12" y1="8" x2="12" y2="3"/><line x1="20" y1="21" x2="20" y2="16"/><line x1="20" y1="12" x2="20" y2="3"/><line x1="1" y1="14" x2="7" y2="14"/><line x1="9" y1="8" x2="15" y2="8"/><line x1="17" y1="16" x2="23" y2="16"/></svg></span>
              </div>
              <span class="preset-name" data-i18n="preset_custom_name"></span>
              <span class="preset-sub" data-i18n="preset_custom_desc"></span>
            </button>
          </div>
        </div>

        <details id="acc-pccheck" class="glass-accordion">
          <summary class="accordion-summary">
            <div class="accordion-left">
              <h3 class="card-title"><span data-i18n="pccheck_title">Controllo PC</span></h3>
              <span id="pc-check-verdict" class="badge badge-indigo hidden"></span>
            </div>
            <div class="accordion-right">
              <button id="pc-check-rec-preset" class="btn btn-sm hidden" type="button"></button>
              <button id="btn-pc-check" class="btn btn-teal btn-sm" type="button" data-i18n="btn_pc_check">Esegui Controllo PC</button>
              <svg class="accordion-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2"><polyline points="6 9 12 15 18 9"/></svg>
            </div>
          </summary>
          <div class="accordion-body">
            <p class="card-desc" data-i18n="pccheck_desc"></p>
            <div id="pc-check-summary" class="verdict-bar hidden"></div>
            <div id="pc-check-list" class="check-list hidden"></div>
          </div>
        </details>

        <details id="acc-paths" class="glass-accordion">
          <summary class="accordion-summary">
            <div class="accordion-left">
              <h3 class="card-title" data-i18n="paths_title"></h3>
              <span id="paths-status-badge" class="badge badge-amber" data-i18n="paths_badge_setup"></span>
            </div>
            <div class="accordion-right">
              <button id="btn-autodetect" class="btn btn-teal btn-sm" type="button" data-i18n="btn_autodetect"></button>
              <svg class="accordion-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2"><polyline points="6 9 12 15 18 9"/></svg>
            </div>
          </summary>
          <div class="accordion-body">
            <p class="card-desc" data-i18n="paths_desc"></p>
            <div class="grid-2">
              <div class="field">
                <label class="field-label" data-i18n="lbl_larp_exe"></label>
                <div class="input-row">
                  <input id="f-larp_exe" type="text" class="mono" data-path-field="true">
                  <button class="btn btn-sm" type="button" data-pick-file="larp_exe" data-i18n="btn_browse"></button>
                </div>
              </div>
              <div class="field">
                <label class="field-label" data-i18n="lbl_game_dir"></label>
                <div class="input-row">
                  <input id="f-game_dir" type="text" class="mono" data-path-field="true">
                  <button class="btn btn-sm" type="button" data-pick-folder="game_dir" data-i18n="btn_browse"></button>
                </div>
              </div>
              <div class="field">
                <label class="field-label" data-i18n="lbl_game_exe"></label>
                <div class="input-row">
                  <input id="f-game_exe" type="text" class="mono" data-path-field="true">
                  <button class="btn btn-sm" type="button" data-pick-file="game_exe" data-i18n="btn_browse"></button>
                </div>
              </div>
              <div class="field">
                <label class="field-label" data-i18n="lbl_cache_dir"></label>
                <div class="input-row">
                  <input id="f-cache_dir" type="text" class="mono" data-path-field="true">
                  <button class="btn btn-sm" type="button" data-pick-folder="cache_dir" data-i18n="btn_browse"></button>
                </div>
              </div>
              <div class="field">
                <label class="field-label" data-i18n="lbl_data_dir"></label>
                <div class="input-row">
                  <input id="f-data_dir" type="text" class="mono" data-path-field="true">
                  <button class="btn btn-sm" type="button" data-pick-folder="data_dir" data-i18n="btn_browse"></button>
                </div>
              </div>
              <div class="grid-3">
                <div class="field">
                  <label class="field-label" data-i18n="lbl_console_model"></label>
                  <select id="f-console">
                    <option value="series-x">Series X</option>
                    <option value="series-s">Series S</option>
                    <option value="default">Default</option>
                  </select>
                </div>
                <div class="field">
                  <label class="field-label" data-i18n="lbl_stream_budget"></label>
                  <input id="f-stream_budget_mb" type="text" class="mono" placeholder="4200">
                </div>
                <div class="field">
                  <label class="field-label" data-i18n="lbl_card_budget"></label>
                  <input id="f-card_budget_mb" type="text" class="mono" placeholder="auto">
                </div>
              </div>
            </div>
          </div>
        </details>

        <details id="acc-preview" class="glass-accordion">
          <summary class="accordion-summary">
            <div class="accordion-left">
              <h3 class="card-title"><span data-i18n="preview_title"></span></h3>
              <span id="preview-env-count" class="badge badge-indigo">0 env</span>
            </div>
            <div class="accordion-right">
              <button id="btn-copy-preview" class="btn btn-sm" type="button" data-i18n="btn_copy_preview"></button>
              <svg class="accordion-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2"><polyline points="6 9 12 15 18 9"/></svg>
            </div>
          </summary>
          <div class="accordion-body">
            <div id="cmd-preview" class="code-box" style="margin-top:10px;"></div>
          </div>
        </details>
      </section>

      <!-- TAB 2: DISPLAY & UPSCALING -->
      <section id="tab-display" class="tab-panel">
        <div class="card">
          <div class="card-head">
            <h3 class="card-title" data-i18n="disp_title"></h3>
          </div>
          <div class="grid-4" style="margin-bottom:14px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_resolution"></span> <span class="env-tag">LARP_RESOLUTION</span></label>
              <select id="f-resolution">
                <option value="default">default (settings.ini / F10)</option>
                <option value="2560x1440">2560×1440 (1440p)</option>
                <option value="3440x1440">3440×1440 (Ultrawide 21:9)</option>
                <option value="5120x1440">5120×1440 (Super-UW 32:9)</option>
                <option value="3840x2160">3840×2160 (4K)</option>
                <option value="1920x1080">1920×1080 (1080p)</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_display_mode"></span> <span class="env-tag">LARP_DISPLAY_MODE</span></label>
              <select id="f-display_mode">
                <option value="borderless">borderless</option>
                <option value="windowed">windowed</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_frame_rate"></span> <span class="env-tag">LARP_FRAME_RATE</span></label>
              <input id="f-frame_rate" type="text" class="mono" placeholder="60">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_perf_overlay"></span> <span class="env-tag">LARP_PERF_OVERLAY</span></label>
              <select id="f-perf_overlay">
                <option value="off">off</option>
                <option value="mini">mini</option>
                <option value="medium">medium</option>
              </select>
            </div>
          </div>

          <div class="grid-2">
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_plane_filter"></span> <span class="env-tag">LARP_PLANE_FILTER</span></div>
                <div class="toggle-desc" data-i18n="desc_plane_filter"></div>
              </div>
              <label class="switch"><input id="f-plane_filter" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_turn_limit"></span> <span class="env-tag">LARP_TURN_LIMIT</span></div>
                <div class="toggle-desc" data-i18n="desc_turn_limit"></div>
              </div>
              <label class="switch"><input id="f-turn_limit" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_hdr"></span> <span class="env-tag">LARP_HDR</span></div>
                <div class="toggle-desc" data-i18n="desc_hdr"></div>
              </div>
              <label class="switch"><input id="f-hdr" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_skip_intro"></span> <span class="env-tag">LARP_SKIP_INTRO</span></div>
                <div class="toggle-desc" data-i18n="desc_skip_intro"></div>
              </div>
              <label class="switch"><input id="f-skip_intro" type="checkbox"><span class="slider"></span></label>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-head">
            <h3 class="card-title" data-i18n="upscale_title"></h3>
          </div>
          <div class="grid-4" style="margin-bottom:14px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_upscaler"></span> <span class="env-tag">LARP_UPSCALER</span></label>
              <select id="f-upscaler">
                <option value="default">default (settings.ini / F10)</option>
                <option value="dlss">dlss</option>
                <option value="fsr">fsr</option>
                <option value="dittosr">dittosr</option>
                <option value="off">off</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_upscaler_scale"></span> <span class="env-tag">LARP_UPSCALER_SCALE</span></label>
              <select id="f-upscaler_scale">
                <option value="default">default (settings.ini / F10)</option>
                <option value="native">native (DLAA 1.0)</option>
                <option value="ultra quality">ultra quality (0.77)</option>
                <option value="quality">quality (0.667)</option>
                <option value="balanced">balanced (0.58)</option>
                <option value="performance">performance (0.50)</option>
                <option value="ultra performance">ultra performance (0.33)</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_dlss_preset"></span> <span class="env-tag">LARP_DLSS_PRESET</span></label>
              <select id="f-dlss_preset">
                <option value="K">K (DLSS 4 Transformer)</option>
                <option value="J">J</option>
                <option value="E">E</option>
                <option value="default">default</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_sharpening"></span> <span class="env-tag">LARP_SHARPENING</span></label>
              <input id="f-sharpening" type="text" class="mono" placeholder="0.4 / off / default">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_fg"></span> <span class="env-tag">LARP_FRAME_GENERATION</span></label>
              <select id="f-frame_generation">
                <option value="default">default (settings.ini)</option>
                <option value="off">off</option>
                <option value="2x">2x</option>
                <option value="3x">3x</option>
                <option value="4x">4x</option>
                <option value="5x">5x</option>
                <option value="6x">6x</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_fg_gen"></span> <span class="env-tag">LARP_FRAME_GENERATOR</span></label>
              <select id="f-frame_generator">
                <option value="dlss">dlss</option>
                <option value="fsr">fsr</option>
                <option value="mvfg">mvfg</option>
                <option value="ditto">ditto</option>
                <option value="default">default</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_fg_backend"></span> <span class="env-tag">LARP_FG_BACKEND</span></label>
              <select id="f-fg_backend">
                <option value="default">default (ngx)</option>
                <option value="ngx">ngx</option>
                <option value="streamline">streamline</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_reflex"></span> <span class="env-tag">LARP_REFLEX</span></label>
              <select id="f-reflex">
                <option value="default">default (settings.ini)</option>
                <option value="boost">boost</option>
                <option value="on">on</option>
                <option value="off">off</option>
              </select>
            </div>
          </div>

          <div class="grid-2" style="margin-bottom:14px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_rr"></span> <span class="env-tag">LARP_RR</span></label>
              <select id="f-ray_reconstruction">
                <option value="default">default (settings.ini / F10)</option>
                <option value="on">on (DLSS RR — nvngx_dlssd.dll)</option>
                <option value="off">off (DLSS SR)</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_rr_preset"></span> <span class="env-tag">LARP_RR_PRESET</span></label>
              <select id="f-rr_preset">
                <option value="default">default (F)</option>
                <option value="F">F (Default RR)</option>
                <option value="E">E</option>
                <option value="D">D</option>
                <option value="J">J</option>
                <option value="K">K</option>
                <option value="L">L</option>
                <option value="M">M</option>
              </select>
            </div>
          </div>

          <div class="grid-2" style="margin-bottom:14px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_anisotropy"></span> <span class="env-tag">LARP_ANISOTROPY</span></label>
              <select id="f-anisotropy">
                <option value="16" data-i18n="opt_aniso_16">16x PC Ultra — consigliato (~0 ms)</option>
                <option value="8">8x</option>
                <option value="4">4x</option>
                <option value="default" data-i18n="opt_aniso_default">Default Console</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_mip_bias"></span> <span class="env-tag">LARP_MIP_BIAS</span></label>
              <select id="f-mip_bias">
                <option value="auto-soft" data-i18n="opt_mip_auto_soft">Auto-Soft — Nitido &amp; Zero Shimmer</option>
                <option value="auto" data-i18n="opt_mip_auto">Auto — NVIDIA Ultra-Sharp</option>
                <option value="off" data-i18n="opt_mip_off">Off — Bias Console</option>
                <option value="-0.5">-0.5</option>
                <option value="-1.0">-1.0</option>
              </select>
            </div>
          </div>

          <div class="field" style="margin-bottom:14px;">
            <label class="field-label"><span data-i18n="lbl_frame_warp"></span> <span class="env-tag">LARP_FRAME_WARP</span></label>
            <select id="f-frame_warp">
              <option value="off" data-i18n="opt_fw_off">Off — Disattivato (default)</option>
              <option value="on" data-i18n="opt_fw_on">On — Reflex 2 Frame Warp (solo senza FG)</option>
              <option value="with_fg" data-i18n="opt_fw_with_fg">On + FG — Reflex 2 Frame Warp + Frame Generation</option>
            </select>
            <div class="field-hint" data-i18n="desc_frame_warp"></div>
          </div>

          <div class="toggle-item" style="margin-bottom:10px;">
            <div class="toggle-meta">
              <div class="toggle-head"><span data-i18n="lbl_reflex_sleep"></span> <span class="env-tag">LARP_REFLEX_SLEEP</span></div>
              <div class="toggle-desc" data-i18n="desc_reflex_sleep"></div>
            </div>
            <label class="switch"><input id="f-reflex_sleep" type="checkbox"><span class="slider"></span></label>
          </div>
          <div id="warn-fg-sleep" class="callout hidden">
            <span>!</span>
            <span data-i18n="warn_fg_sleep"></span>
          </div>
        </div>
      </section>

      <!-- TAB 3: VRAM 8-24 GB & GPU (PACK 8-25) -->
      <section id="tab-vram" class="tab-panel">
        <div class="card">
          <div class="card-head">
            <h3 class="card-title"><span data-i18n="vram_title"></span> <span class="badge badge-teal">Cache: NONE</span></h3>
          </div>
          <p class="card-desc" data-i18n="vram_desc"></p>

          <div class="grid-4" style="margin-bottom:14px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_card_reserve"></span> <span class="env-tag">LARP_CARD_RESERVE</span></label>
              <input id="f-card_reserve" type="text" class="mono" placeholder="auto">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_snapshot_cap"></span> <span class="env-tag">LARP_SNAPSHOT_POOL_CAP</span></label>
              <input id="f-snapshot_pool_cap" type="text" class="mono" placeholder="64">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_kept_mips"></span> <span class="env-tag">LARP_KEPT_MIPS_MB</span></label>
              <input id="f-kept_mips_mb" type="text" class="mono" placeholder="512">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_upload_pre"></span> <span class="env-tag">LARP_UPLOAD_PRERESERVE</span></label>
              <input id="f-upload_prereserve" type="text" class="mono" placeholder="on">
            </div>
          </div>

          <div class="grid-2">
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_texheap_pack"></span> <span class="env-tag">LARP_TEXHEAP_PACK</span></div>
                <div class="toggle-desc" data-i18n="desc_texheap_pack"></div>
              </div>
              <label class="switch"><input id="f-texheap_pack" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_kept_by_heap"></span> <span class="env-tag">LARP_KEPT_BY_HEAP</span></div>
                <div class="toggle-desc" data-i18n="desc_kept_by_heap"></div>
              </div>
              <label class="switch"><input id="f-kept_by_heap" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_card_trim"></span> <span class="env-tag">LARP_CARD_TRIM</span></div>
                <div class="toggle-desc" data-i18n="desc_card_trim"></div>
              </div>
              <label class="switch"><input id="f-card_trim" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_upload_trim"></span> <span class="env-tag">LARP_UPLOAD_TRIM</span></div>
                <div class="toggle-desc" data-i18n="desc_upload_trim"></div>
              </div>
              <label class="switch"><input id="f-upload_trim" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_send_as_prepared"></span> <span class="env-tag">LARP_SEND_AS_PREPARED</span></div>
                <div class="toggle-desc" data-i18n="desc_send_as_prepared"></div>
              </div>
              <label class="switch"><input id="f-send_as_prepared" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_driver_cache_trim"></span> <span class="env-tag">LARP_DRIVER_CACHE_TRIM</span></div>
                <div class="toggle-desc" data-i18n="desc_driver_cache_trim"></div>
              </div>
              <label class="switch"><input id="f-driver_cache_trim" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_rt_fast_trace"></span> <span class="env-tag">LARP_RT_FAST_TRACE</span></div>
                <div class="toggle-desc" data-i18n="desc_rt_fast_trace"></div>
              </div>
              <label class="switch"><input id="f-rt_fast_trace" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_residency_priority"></span> <span class="env-tag">LARP_RESIDENCY_PRIORITY</span></div>
                <div class="toggle-desc" data-i18n="desc_residency_priority"></div>
              </div>
              <label class="switch"><input id="f-residency_priority" type="checkbox"><span class="slider"></span></label>
            </div>
          </div>
        </div>

        <div class="card card-pack12">
          <div class="card-head">
            <h3 class="card-title"><span data-i18n="pack12_title"></span> <span class="badge badge-indigo">Pack 12–25</span></h3>
          </div>
          <p class="card-desc" data-i18n="pack12_desc"></p>
          <div class="grid-3" style="margin-bottom:12px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_card_heap_mb"></span> <span class="env-tag">LARP_CARD_HEAP_MB</span></label>
              <select id="f-card_heap_mb">
                <option value="auto">auto (64 MiB <=12 GB, 128 MiB >12 GB)</option>
                <option value="64">64 MiB</option>
                <option value="96">96 MiB</option>
                <option value="128">128 MiB</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_heap_direct"></span> <span class="env-tag">LARP_HEAP_DIRECT</span></label>
              <select id="f-heap_direct">
                <option value="auto">auto (ON NVIDIA ReBAR)</option>
                <option value="1">1 (on — GPU_UPLOAD)</option>
                <option value="0">0 (off — copy queue)</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_object_direct"></span> <span class="env-tag">LARP_OBJECT_DIRECT</span></label>
              <select id="f-object_direct">
                <option value="auto">auto (ON NVIDIA ReBAR)</option>
                <option value="1">1 (on — GPU_UPLOAD)</option>
                <option value="0">0 (off — copy queue)</option>
              </select>
            </div>
          </div>
          <div class="grid-2">
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_alias_direct"></span> <span class="env-tag">LARP_ALIAS_DIRECT</span></div>
                <div class="toggle-desc" data-i18n="desc_alias_direct"></div>
              </div>
              <label class="switch"><input id="f-alias_direct" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_arena_keep"></span> <span class="env-tag">LARP_ARENA_KEEP</span></div>
                <div class="toggle-desc" data-i18n="desc_arena_keep"></div>
              </div>
              <label class="switch"><input id="f-arena_keep" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_share_pool"></span> <span class="env-tag">LARP_SHARE_POOL</span></div>
                <div class="toggle-desc" data-i18n="desc_share_pool"></div>
              </div>
              <label class="switch"><input id="f-share_pool" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_stream_small_reserve"></span> <span class="env-tag">LARP_STREAM_SMALL_RESERVE</span></div>
                <div class="toggle-desc" data-i18n="desc_stream_small_reserve"></div>
              </div>
              <label class="switch"><input id="f-stream_small_reserve" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item" style="grid-column: 1 / -1;">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_rt_placed_test"></span>
                  <span class="env-tag">LARP_COMMITTED_RT_PLACED_TEST</span>
                  <span class="badge badge-ok" data-i18n="badge_exp"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_rt_placed_test"></div>
              </div>
              <label class="switch"><input id="f-committed_rt_placed_test" type="checkbox"><span class="slider"></span></label>
            </div>
          </div>
        </div>
      </section>

      <!-- TAB 4: CPU, AUDIO & EXTRA -->
      <section id="tab-cpu" class="tab-panel">
        <div class="card">
          <div class="card-head">
            <h3 class="card-title" data-i18n="cpu_title"></h3>
          </div>
          <div class="grid-4" style="margin-bottom:14px;">
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_pipe_wait"></span> <span class="env-tag">LARP_PIPELINE_WAIT_MS</span></label>
              <input id="f-pipeline_wait_ms" type="text" class="mono" placeholder="8">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_preload_threads"></span> <span class="env-tag">LARP_PRELOAD_THREADS</span></label>
              <input id="f-preload_threads" type="text" class="mono" placeholder="12">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_ds_workers"></span> <span class="env-tag">LARP_DSTORAGE_WORKERS</span></label>
              <input id="f-dstorage_workers" type="text" class="mono" placeholder="8">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_ds_staging"></span> <span class="env-tag">LARP_DSTORAGE_STAGING_MB</span></label>
              <input id="f-dstorage_staging_mb" type="text" class="mono" placeholder="128">
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_defer_lists"></span> <span class="env-tag">LARP_DEFER_LISTS</span></label>
              <select id="f-defer_lists">
                <option value="0">0 (inline)</option>
                <option value="1">1 (deferred)</option>
                <option value="auto">auto</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_controls"></span> <span class="env-tag">LARP_CONTROLS</span></label>
              <select id="f-controls_mode">
                <option value="auto">auto</option>
                <option value="mnk">mnk</option>
                <option value="pad">pad</option>
              </select>
            </div>
            <div class="field">
              <label class="field-label"><span data-i18n="lbl_game_lang"></span> <span class="env-tag">LARP_LANGUAGE</span></label>
              <select id="f-game_lang">
                <option value="default">default (settings.ini / F10)</option>
                <option value="auto">auto</option>
                <option value="it">it (Italiano)</option>
                <option value="en">en (English)</option>
              </select>
            </div>
          </div>

          <div class="grid-2">
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_record_priority"></span> <span class="env-tag">LARP_OPT_RECORD_PRIORITY</span></div>
                <div class="toggle-desc" data-i18n="desc_record_priority"></div>
              </div>
              <label class="switch"><input id="f-record_priority" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_audio_async"></span> <span class="env-tag">LARP_AUDIO_ASYNC</span></div>
                <div class="toggle-desc" data-i18n="desc_audio_async"></div>
              </div>
              <label class="switch"><input id="f-audio_async" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_audio_lock"></span> <span class="env-tag">LARP_AUDIO_LOCK</span></div>
                <div class="toggle-desc" data-i18n="desc_audio_lock"></div>
              </div>
              <label class="switch"><input id="f-audio_lock" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_audio_prio"></span> <span class="env-tag">LARP_AUDIO_PRIORITY</span></div>
                <div class="toggle-desc" data-i18n="desc_audio_prio"></div>
              </div>
              <label class="switch"><input id="f-audio_priority" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_denormals"></span> <span class="env-tag">LARP_DENORMALS</span></div>
                <div class="toggle-desc" data-i18n="desc_denormals"></div>
              </div>
              <label class="switch"><input id="f-denormals" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_short_spin"></span>
                  <span class="env-tag">LARP_SHORT_SPIN</span>
                  <span class="badge badge-amber" data-i18n="badge_optin"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_short_spin"></div>
              </div>
              <label class="switch"><input id="f-short_spin" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_weather_fix"></span> <span class="env-tag">LARP_WEATHER_FIX</span></div>
                <div class="toggle-desc" data-i18n="desc_weather_fix"></div>
              </div>
              <label class="switch"><input id="f-weather_fix" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head"><span data-i18n="lbl_cull_first"></span> <span class="env-tag">LARP_CULL_FIRST</span></div>
                <div class="toggle-desc" data-i18n="desc_cull_first"></div>
              </div>
              <label class="switch"><input id="f-cull_first" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_async_pipe"></span>
                  <span class="env-tag">LARP_ASYNC_PIPELINES</span>
                  <span class="badge badge-amber" data-i18n="badge_optin"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_async_pipe"></div>
              </div>
              <label class="switch"><input id="f-async_pipelines" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_submit_ahead"></span>
                  <span class="env-tag">LARP_SUBMIT_AHEAD</span>
                  <span class="badge badge-amber" data-i18n="badge_optin"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_submit_ahead"></div>
              </div>
              <label class="switch"><input id="f-submit_ahead" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item caution" style="grid-column: 1 / -1;">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_stage_profile"></span>
                  <span class="env-tag">LARP_STAGE_PROFILE</span>
                  <span class="badge badge-rose" data-i18n="badge_diag"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_stage_profile"></div>
              </div>
              <label class="switch"><input id="f-stage_profile" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item caution" style="grid-column: 1 / -1;">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_card_times"></span>
                  <span class="env-tag">LARP_CARD_TIMES</span>
                  <span class="badge badge-rose" data-i18n="badge_diag"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_card_times"></div>
              </div>
              <label class="switch"><input id="f-card_times" type="checkbox"><span class="slider"></span></label>
            </div>
            <div class="toggle-item caution" style="grid-column: 1 / -1;">
              <div class="toggle-meta">
                <div class="toggle-head">
                  <span data-i18n="lbl_lds_meet_all"></span>
                  <span class="env-tag">LARP_LDS_MEET_ALL</span>
                  <span class="badge badge-amber" data-i18n="badge_optin"></span>
                </div>
                <div class="toggle-desc" data-i18n="desc_lds_meet_all"></div>
              </div>
              <label class="switch"><input id="f-lds_meet_all" type="checkbox"><span class="slider"></span></label>
            </div>
          </div>
        </div>

        <div class="card">
          <div class="card-head">
            <h3 class="card-title" data-i18n="extra_title"></h3>
            <button id="btn-add-env" class="btn btn-teal btn-sm" type="button" data-i18n="btn_add_env"></button>
          </div>
          <p class="card-desc" data-i18n="extra_desc"></p>
          <div id="extra-env-list" class="env-list"></div>
        </div>
      </section>

      <!-- TAB 5: NVIDIA & MAINTENANCE -->
      <section id="tab-maintenance" class="tab-panel">
        <div class="card">
          <div class="card-head">
            <h3 class="card-title" data-i18n="nv_title"></h3>
            <div style="display:flex;gap:8px;">
              <button id="btn-nv-check" class="btn btn-sm" type="button" data-i18n="btn_nv_check"></button>
              <button id="btn-nv-apply" class="btn btn-teal btn-sm" type="button" data-i18n="btn_nv_apply"></button>
              <button id="btn-nv-remove" class="btn btn-danger btn-sm" type="button" data-i18n="btn_nv_remove"></button>
            </div>
          </div>
          <p class="card-desc" data-i18n="nv_desc"></p>

          <div class="nv-grid">
            <div class="stat-card">
              <div class="stat-label" data-i18n="lbl_nv_heap"></div>
              <div id="nv-heap-val" class="stat-value" style="font-size:15px;">...</div>
            </div>
            <div class="stat-card">
              <div class="stat-label" data-i18n="lbl_nv_dxcache"></div>
              <div id="nv-dxcache-val" class="stat-value" style="font-size:15px;">...</div>
              <div id="nv-dxcache-path" class="stat-sub mono"></div>
            </div>
          </div>

          <label style="display:inline-flex;align-items:center;gap:8px;margin-bottom:10px;font-size:12.5px;color:var(--text-2);cursor:pointer;">
            <input id="nv-isolate-chk" type="checkbox" checked>
            <span data-i18n="lbl_nv_isolate_opt"></span>
          </label>

          <div id="nv-raw-output" class="code-box" style="max-height:110px;">—</div>
        </div>

        <div class="card">
          <div class="card-head">
            <h3 class="card-title" data-i18n="maint_title"></h3>
            <div style="display:flex;gap:8px;flex-wrap:wrap;">
              <button id="btn-rescan" class="btn btn-sm" type="button" data-i18n="btn_rescan"></button>
              <button id="btn-backup" class="btn btn-teal btn-sm" type="button" data-i18n="btn_backup"></button>
              <button id="btn-ziplogs" class="btn btn-sm" type="button" data-i18n="btn_ziplogs"></button>
            </div>
          </div>

          <div class="grid-4" style="margin-bottom:14px;">
            <div class="stat-card">
              <div class="stat-label" data-i18n="stat_pipeline"></div>
              <div id="stat-pipeline-val" class="stat-value">—</div>
              <div id="stat-pipeline-path" class="stat-sub"></div>
            </div>
            <div class="stat-card">
              <div class="stat-label" data-i18n="stat_cache_all"></div>
              <div id="stat-cache-val" class="stat-value">—</div>
              <div id="stat-cache-path" class="stat-sub"></div>
            </div>
            <div class="stat-card">
              <div class="stat-label" data-i18n="stat_data"></div>
              <div id="stat-data-val" class="stat-value">—</div>
              <div id="stat-data-path" class="stat-sub"></div>
            </div>
            <div class="stat-card">
              <div class="stat-label" data-i18n="stat_logs"></div>
              <div id="stat-logs-val" class="stat-value">—</div>
              <div id="stat-logs-path" class="stat-sub"></div>
            </div>
          </div>

          <div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:16px;">
            <button class="btn btn-sm" type="button" data-open-folder="game" data-i18n="btn_open_game"></button>
            <button class="btn btn-sm" type="button" data-open-folder="logs" data-i18n="btn_open_logs"></button>
            <button class="btn btn-sm" type="button" data-open-folder="data" data-i18n="btn_open_data"></button>
            <button class="btn btn-sm" type="button" data-open-folder="backups" data-i18n="btn_open_backups"></button>
          </div>

          <div class="field-label" style="margin-bottom:8px;" data-i18n="backups_title"></div>
          <div id="backup-list" class="backup-list"></div>
        </div>
      </section>

      <!-- TAB 6: LIVE CONSOLE -->
      <section id="tab-console" class="tab-panel">
        <div class="card console-wrap">
          <div class="console-toolbar">
            <div style="display:flex;align-items:center;gap:10px;">
              <h3 class="card-title" data-i18n="console_title"></h3>
              <span id="console-count" class="badge badge-indigo">0</span>
            </div>
            <div class="console-controls">
              <input id="console-filter" type="text" class="console-filter-input" data-i18n-placeholder="ph_console_filter">
              <label style="display:inline-flex;align-items:center;gap:6px;font-size:12px;color:var(--text-2);cursor:pointer;">
                <input id="chk-autoscroll" type="checkbox" checked>
                <span data-i18n="lbl_autoscroll"></span>
              </label>
              <button id="btn-copy-log" class="btn btn-sm" type="button" data-i18n="btn_copy_log"></button>
              <button id="btn-clear-log" class="btn btn-sm" type="button" data-i18n="btn_clear_log"></button>
            </div>
          </div>
          <div id="console-output" class="console-output"></div>
        </div>
      </section>
    </main>
  </div>
</div>
<div id="toast-host" class="toast-host"></div>
"##;
