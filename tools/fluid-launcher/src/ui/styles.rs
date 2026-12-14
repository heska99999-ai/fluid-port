//! Fluid Port AAA "Liquid-Glass" Obsidian stylesheet (cyan + indigo + rose palette).

pub const STYLES_CSS: &str = r#"
:root {
  --bg-root: #060913;
  --bg-sidebar: rgba(8, 12, 24, 0.86);
  --bg-surface: rgba(13, 20, 36, 0.72);
  --bg-surface-2: rgba(19, 29, 52, 0.76);
  --bg-input: rgba(6, 10, 20, 0.86);
  --border: rgba(148, 163, 184, 0.13);
  --border-strong: rgba(148, 163, 184, 0.24);
  --border-accent: rgba(34, 211, 238, 0.48);
  --glass-highlight: inset 0 1px 0 rgba(255, 255, 255, 0.08);
  --text-1: #f8fafc;
  --text-2: #94a3b8;
  --text-3: #64748b;
  --teal: #22d3ee;
  --teal-dark: #0891b2;
  --indigo: #6366f1;
  --indigo-soft: #818cf8;
  --magenta: #ec4899;
  --emerald: #10b981;
  --amber: #f59e0b;
  --rose: #f43f5e;
  --grad-brand: linear-gradient(135deg, #22d3ee 0%, #6366f1 56%, #ec4899 100%);
  --grad-play: linear-gradient(135deg, #22d3ee 0%, #3b82f6 50%, #8b5cf6 100%);
  --grad-glow: radial-gradient(760px 360px at 82% -8%, rgba(99, 102, 241, 0.17), transparent 65%),
               radial-gradient(620px 300px at 14% -12%, rgba(34, 211, 238, 0.15), transparent 65%),
               radial-gradient(560px 280px at 56% 108%, rgba(236, 72, 153, 0.09), transparent 68%);
  --radius-sm: 9px;
  --radius-md: 13px;
  --radius-lg: 18px;
  --font-ui: "Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif;
  --font-mono: "Cascadia Code", "Consolas", ui-monospace, monospace;
}

* {
  box-sizing: border-box;
}

html, body {
  margin: 0;
  padding: 0;
  height: 100%;
  background: var(--bg-root);
  color: var(--text-1);
  font-family: var(--font-ui);
  font-size: 13.5px;
  line-height: 1.45;
  overflow: hidden;
  user-select: none;
}

.app-shell {
  display: grid;
  grid-template-columns: 256px 1fr;
  height: 100vh;
  background-color: var(--bg-root);
  background-image: var(--grad-glow);
}

/* Sidebar */
.sidebar {
  display: flex;
  flex-direction: column;
  background: var(--bg-sidebar);
  border-right: 1px solid var(--border);
  padding: 18px 14px 14px;
  backdrop-filter: blur(18px);
  box-shadow: inset -1px 0 0 rgba(255, 255, 255, 0.03);
}

.brand {
  display: flex;
  align-items: center;
  gap: 11px;
  padding: 4px 6px 16px;
  margin-bottom: 10px;
  border-bottom: 1px solid var(--border);
}

.brand-logo {
  width: 38px;
  height: 38px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
}

.brand-text h1 {
  margin: 0;
  font-size: 15.5px;
  font-weight: 750;
  letter-spacing: 0.01em;
  background: var(--grad-brand);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}

.brand-sub {
  font-size: 11px;
  color: var(--text-3);
  font-weight: 500;
  margin-top: 2px;
}

.nav-list {
  display: flex;
  flex-direction: column;
  gap: 5px;
  flex: 1;
}

.nav-btn {
  position: relative;
  display: flex;
  align-items: center;
  gap: 11px;
  width: 100%;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text-2);
  padding: 10px 13px;
  border-radius: 11px;
  font-family: inherit;
  font-size: 13px;
  font-weight: 550;
  cursor: pointer;
  text-align: left;
  transition: background 0.16s ease, color 0.16s ease, border-color 0.16s ease, transform 0.12s ease;
}

.nav-btn:hover {
  background: rgba(148, 163, 184, 0.08);
  color: var(--text-1);
}

.nav-btn.active {
  background: linear-gradient(90deg, rgba(34, 211, 238, 0.16), rgba(99, 102, 241, 0.12) 65%, rgba(236, 72, 153, 0.06));
  border-color: rgba(34, 211, 238, 0.32);
  color: var(--text-1);
  box-shadow: var(--glass-highlight), 0 4px 16px rgba(6, 9, 19, 0.35);
}

.nav-btn.active::before {
  content: "";
  position: absolute;
  left: -1px;
  top: 7px;
  bottom: 7px;
  width: 3px;
  border-radius: 999px;
  background: var(--grad-brand);
  box-shadow: 0 0 10px rgba(34, 211, 238, 0.75);
}

.nav-btn svg {
  width: 17px;
  height: 17px;
  flex-shrink: 0;
  opacity: 0.82;
}

.nav-btn.active svg {
  color: var(--teal);
  opacity: 1;
}

.live-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  margin-left: auto;
  background: var(--text-3);
  transition: background 0.2s, box-shadow 0.2s;
}

.live-dot.running {
  background: var(--emerald);
  box-shadow: 0 0 0 4px rgba(16, 185, 129, 0.22);
}

.sidebar-footer {
  border-top: 1px solid var(--border);
  padding-top: 12px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.sidebar-status-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 8px 10px;
  border-radius: 10px;
  background: rgba(13, 20, 36, 0.72);
  border: 1px solid var(--border);
  box-shadow: var(--glass-highlight);
  font-size: 11px;
  color: var(--text-2);
}

.sidebar-status-card strong {
  color: var(--teal);
  font-weight: 700;
}

.lang-switch {
  display: grid;
  grid-template-columns: 1fr 1fr;
  background: var(--bg-input);
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
  padding: 3px;
  gap: 3px;
}

.lang-btn {
  border: none;
  background: transparent;
  color: var(--text-2);
  padding: 6px 0;
  border-radius: 6px;
  font-family: inherit;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: all 0.15s ease;
}

.lang-btn.active {
  background: var(--bg-surface-2);
  color: var(--teal);
  box-shadow: inset 0 0 0 1px rgba(34, 211, 238, 0.34);
}

.save-indicator {
  font-size: 11px;
  color: var(--text-3);
  text-align: center;
  min-height: 16px;
}

/* Main Column */
.main-col {
  display: flex;
  flex-direction: column;
  min-width: 0;
  height: 100vh;
}

.topbar {
  height: 62px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 24px;
  border-bottom: 1px solid var(--border);
  background: rgba(8, 12, 24, 0.72);
  backdrop-filter: blur(16px);
  flex-shrink: 0;
  gap: 16px;
}

.topbar-left {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
}

.page-title {
  margin: 0;
  font-size: 16.5px;
  font-weight: 650;
  white-space: nowrap;
  letter-spacing: -0.01em;
}

.topbar-right {
  display: flex;
  align-items: center;
  gap: 9px;
}

.btn-env-toggle {
  font-family: var(--font-mono);
  font-size: 11.5px;
  font-weight: 700;
  padding: 5px 9px;
  border-radius: 8px;
  background: rgba(13, 20, 36, 0.78);
  border: 1px solid var(--border);
  color: var(--text-2);
}

.btn-env-toggle:hover:not(:disabled) {
  color: var(--text-1);
  border-color: var(--border-strong);
}

.btn-env-toggle.active {
  background: rgba(34, 211, 238, 0.16);
  border-color: rgba(34, 211, 238, 0.5);
  color: var(--teal);
  box-shadow: 0 0 12px rgba(34, 211, 238, 0.2);
}

.status-pill {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 5px 11px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 600;
  background: rgba(100, 116, 139, 0.14);
  border: 1px solid var(--border);
  color: var(--text-2);
}

.status-pill.running {
  background: rgba(16, 185, 129, 0.14);
  border-color: rgba(16, 185, 129, 0.45);
  color: #34d399;
}

.status-pill .dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: currentColor;
}

/* Buttons */
.btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 7px;
  padding: 8px 14px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--border-strong);
  background: var(--bg-surface-2);
  color: var(--text-1);
  font-family: inherit;
  font-size: 13px;
  font-weight: 600;
  cursor: pointer;
  box-shadow: var(--glass-highlight);
  transition: transform 0.12s ease, background 0.16s ease, border-color 0.16s ease, box-shadow 0.16s ease, opacity 0.15s;
  white-space: nowrap;
}

.btn:hover:not(:disabled) {
  background: rgba(30, 45, 72, 0.9);
  border-color: rgba(148, 163, 184, 0.4);
}

.btn:active:not(:disabled) {
  transform: translateY(1px);
}

.btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.btn-primary {
  background: var(--grad-play);
  border-color: rgba(255, 255, 255, 0.16);
  color: #041019;
  font-weight: 750;
  padding: 9px 18px;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.35), 0 6px 20px rgba(34, 211, 238, 0.28);
}

.btn-primary:hover:not(:disabled) {
  filter: brightness(1.09);
  background: var(--grad-play);
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.42), 0 8px 26px rgba(34, 211, 238, 0.38);
}

.btn-danger {
  background: rgba(244, 63, 94, 0.18);
  border-color: rgba(244, 63, 94, 0.48);
  color: #fda4af;
}

.btn-danger:hover:not(:disabled) {
  background: rgba(244, 63, 94, 0.3);
}

.btn-teal {
  background: rgba(34, 211, 238, 0.13);
  border-color: rgba(34, 211, 238, 0.4);
  color: var(--teal);
}

.btn-teal:hover:not(:disabled) {
  background: rgba(34, 211, 238, 0.22);
}

.btn-sm {
  padding: 6px 11px;
  font-size: 12px;
}

/* Hero Banner Stage */
.hero-banner {
  position: relative;
  overflow: hidden;
  border-radius: 20px;
  border: 1px solid rgba(148, 163, 184, 0.18);
  background:
    radial-gradient(520px 260px at 88% 12%, rgba(236, 72, 153, 0.22), transparent 68%),
    radial-gradient(560px 280px at 16% 0%, rgba(34, 211, 238, 0.22), transparent 68%),
    linear-gradient(145deg, rgba(15, 23, 42, 0.92) 0%, rgba(9, 14, 29, 0.94) 55%, rgba(6, 9, 19, 0.96) 100%);
  padding: 24px 26px 20px;
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.12),
    0 18px 42px rgba(0, 0, 0, 0.46);
}

.hero-grid-bg {
  position: absolute;
  inset: 0;
  background-image:
    linear-gradient(rgba(148, 163, 184, 0.05) 1px, transparent 1px),
    linear-gradient(90deg, rgba(148, 163, 184, 0.05) 1px, transparent 1px);
  background-size: 34px 34px;
  mask-image: linear-gradient(180deg, rgba(0, 0, 0, 0.65) 0%, transparent 82%);
  -webkit-mask-image: linear-gradient(180deg, rgba(0, 0, 0, 0.65) 0%, transparent 82%);
  pointer-events: none;
}

.hero-svg {
  position: absolute;
  right: -12px;
  top: -8px;
  width: 62%;
  height: 100%;
  opacity: 0.75;
  pointer-events: none;
}

.hero-inner {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  gap: 18px;
}

.hero-top {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 20px;
  flex-wrap: wrap;
}

.hero-copy {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-width: 640px;
}

.hero-eyebrow {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.09em;
  text-transform: uppercase;
  color: var(--teal);
}

.hero-title {
  margin: 0;
  font-size: 28px;
  font-weight: 800;
  letter-spacing: -0.025em;
  line-height: 1.12;
  background: linear-gradient(100deg, #ffffff 0%, #e0f2fe 45%, #a5b4fc 80%, #f9a8d4 100%);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}

.hero-subtitle {
  margin: 0;
  font-size: 13px;
  color: var(--text-2);
  line-height: 1.48;
}

.hero-actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 10px;
}

.btn-hero-play {
  padding: 12px 26px;
  font-size: 14.5px;
  font-weight: 800;
  letter-spacing: 0.01em;
  border-radius: 12px;
  background: var(--grad-brand);
  border: 1px solid rgba(255, 255, 255, 0.24);
  color: #04101a;
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.42),
    0 10px 28px rgba(34, 211, 238, 0.34),
    0 4px 16px rgba(236, 72, 153, 0.22);
  transition: transform 0.14s ease, filter 0.16s ease, box-shadow 0.16s ease;
}

.btn-hero-play:hover:not(:disabled) {
  transform: translateY(-2px);
  filter: brightness(1.08);
  background: var(--grad-brand);
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.5),
    0 14px 34px rgba(34, 211, 238, 0.44),
    0 6px 20px rgba(236, 72, 153, 0.3);
}

.btn-hero-play.running {
  background: linear-gradient(135deg, #f43f5e 0%, #e11d48 100%);
  color: #ffffff;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.28), 0 10px 26px rgba(244, 63, 94, 0.35);
}

.btn-hero-play.running:hover:not(:disabled) {
  background: linear-gradient(135deg, #fb7185 0%, #f43f5e 100%);
}

.btn-hero-play svg,
.btn-hero-secondary svg {
  width: 16px;
  height: 16px;
  flex-shrink: 0;
}

.btn-hero-secondary {
  padding: 11px 16px;
  font-size: 13px;
  font-weight: 650;
  border-radius: 12px;
  background: rgba(15, 23, 42, 0.72);
  border: 1px solid rgba(148, 163, 184, 0.26);
  color: var(--text-1);
  backdrop-filter: blur(12px);
}

.btn-hero-secondary:hover:not(:disabled) {
  background: rgba(30, 41, 59, 0.88);
  border-color: rgba(34, 211, 238, 0.48);
  color: var(--teal);
}

.hero-quick-links {
  display: inline-flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  margin-left: auto;
}

.hero-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 6px 11px;
  border-radius: 999px;
  background: rgba(15, 23, 42, 0.65);
  border: 1px solid rgba(148, 163, 184, 0.18);
  color: var(--text-2);
  font-family: inherit;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: color 0.15s, border-color 0.15s, background 0.15s;
}

.hero-pill:hover {
  color: var(--text-1);
  border-color: rgba(34, 211, 238, 0.45);
  background: rgba(34, 211, 238, 0.12);
}

.hero-specs-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 10px;
}

@media (max-width: 1020px) {
  .hero-specs-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}

.hero-tile {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 11px 13px;
  border-radius: 13px;
  background: rgba(8, 13, 26, 0.68);
  border: 1px solid rgba(148, 163, 184, 0.14);
  backdrop-filter: blur(14px);
  box-shadow: var(--glass-highlight);
  min-width: 0;
  transition: border-color 0.16s ease;
}

.hero-tile.st-ok {
  border-color: rgba(16, 185, 129, 0.34);
}

.hero-tile.st-warn {
  border-color: rgba(245, 158, 11, 0.42);
}

.hero-tile.st-fail {
  border-color: rgba(244, 63, 94, 0.46);
}

.hero-tile-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.05em;
  text-transform: uppercase;
  color: var(--text-3);
}

.hero-tile-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--teal);
  flex-shrink: 0;
}

.hero-tile.st-ok .hero-tile-dot {
  background: var(--emerald);
  box-shadow: 0 0 8px rgba(16, 185, 129, 0.7);
}

.hero-tile.st-warn .hero-tile-dot {
  background: var(--amber);
  box-shadow: 0 0 8px rgba(245, 158, 11, 0.7);
}

.hero-tile.st-fail .hero-tile-dot {
  background: var(--rose);
  box-shadow: 0 0 8px rgba(244, 63, 94, 0.7);
}

.hero-tile-val {
  font-size: 13px;
  font-weight: 700;
  color: var(--text-1);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.hero-tile-sub {
  font-size: 11px;
  color: var(--text-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* Workspace Scroll */
.workspace {
  flex: 1;
  overflow-y: auto;
  padding: 20px 24px 32px;
}

.workspace::-webkit-scrollbar {
  width: 9px;
}

.workspace::-webkit-scrollbar-track {
  background: transparent;
}

.workspace::-webkit-scrollbar-thumb {
  background: rgba(148, 163, 184, 0.22);
  border-radius: 999px;
  border: 2px solid transparent;
  background-clip: content-box;
}

.tab-panel {
  display: none;
  flex-direction: column;
  gap: 16px;
  max-width: 1140px;
}

.tab-panel.active {
  display: flex;
}

/* Cards & Glass Accordions */
.card {
  background: var(--bg-surface);
  border: 1px solid var(--border);
  border-radius: var(--radius-lg);
  padding: 18px 20px;
  backdrop-filter: blur(16px);
  box-shadow: var(--glass-highlight), 0 10px 30px rgba(0, 0, 0, 0.3);
}

.card-warn {
  border-color: rgba(245, 158, 11, 0.35);
  background: linear-gradient(180deg, rgba(245, 158, 11, 0.07), rgba(13, 20, 36, 0.78));
}

.card-pack12 {
  border-color: rgba(99, 102, 241, 0.36);
  background: linear-gradient(180deg, rgba(99, 102, 241, 0.09), rgba(13, 20, 36, 0.78));
}

.glass-accordion {
  background: var(--bg-surface);
  border: 1px solid var(--border);
  border-radius: var(--radius-lg);
  backdrop-filter: blur(16px);
  box-shadow: var(--glass-highlight), 0 8px 26px rgba(0, 0, 0, 0.28);
  overflow: hidden;
  transition: border-color 0.16s ease;
}

.glass-accordion[open] {
  border-color: rgba(148, 163, 184, 0.22);
}

.accordion-summary {
  list-style: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 14px 18px;
  cursor: pointer;
  user-select: none;
  transition: background 0.15s ease;
}

.accordion-summary::-webkit-details-marker {
  display: none;
}

.accordion-summary:hover {
  background: rgba(148, 163, 184, 0.05);
}

.accordion-left {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
  flex-wrap: wrap;
}

.accordion-right {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.accordion-chevron {
  width: 17px;
  height: 17px;
  color: var(--text-2);
  transition: transform 0.2s ease, color 0.15s ease;
  flex-shrink: 0;
}

.glass-accordion[open] .accordion-chevron {
  transform: rotate(180deg);
  color: var(--teal);
}

.accordion-body {
  padding: 4px 18px 18px;
  border-top: 1px solid rgba(148, 163, 184, 0.08);
}

.accordion-body > .card-desc {
  margin-top: 10px;
}

.card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 14px;
}

.card-title {
  margin: 0;
  font-size: 14.5px;
  font-weight: 650;
  display: flex;
  align-items: center;
  gap: 8px;
}

.card-desc {
  margin: -6px 0 14px;
  font-size: 12.5px;
  color: var(--text-2);
}

.grid-2 {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 14px;
}

.grid-3 {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}

.grid-4 {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
}

.grid-5 {
  display: grid;
  grid-template-columns: repeat(5, minmax(0, 1fr));
  gap: 10px;
}

@media (max-width: 1080px) {
  .grid-5 { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}

@media (max-width: 980px) {
  .grid-4 { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .grid-3 { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}

/* Badges */
.badge {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.02em;
  text-transform: uppercase;
}

.badge-teal {
  background: rgba(34, 211, 238, 0.14);
  color: var(--teal);
  border: 1px solid rgba(34, 211, 238, 0.34);
}

.badge-indigo {
  background: rgba(99, 102, 241, 0.18);
  color: #a5b4fc;
  border: 1px solid rgba(129, 140, 248, 0.35);
}

.badge-amber {
  background: rgba(245, 158, 11, 0.15);
  color: #fcd34d;
  border: 1px solid rgba(245, 158, 11, 0.35);
}

.badge-rose {
  background: rgba(244, 63, 94, 0.16);
  color: #fda4af;
  border: 1px solid rgba(244, 63, 94, 0.38);
}

.badge-ok {
  background: rgba(16, 185, 129, 0.15);
  color: #34d399;
  border: 1px solid rgba(16, 185, 129, 0.36);
}

/* Technical LARP_* env tags: hidden by default for clean consumer UX, toggled via </> */
.env-tag {
  display: none;
  align-items: center;
  font-family: var(--font-mono);
  font-size: 10.5px;
  color: #7dd3fc;
  background: rgba(14, 165, 233, 0.12);
  border: 1px solid rgba(56, 189, 248, 0.25);
  padding: 1px 6px;
  border-radius: 5px;
}

body.show-env-tags .env-tag {
  display: inline-flex;
}

/* Preset Cards */
.preset-card {
  display: flex;
  flex-direction: column;
  gap: 7px;
  padding: 14px;
  border-radius: 14px;
  border: 1px solid var(--border);
  background: rgba(15, 23, 42, 0.68);
  box-shadow: var(--glass-highlight);
  cursor: pointer;
  text-align: left;
  color: inherit;
  font-family: inherit;
  transition: border-color 0.16s ease, background 0.16s ease, transform 0.14s ease, box-shadow 0.16s ease;
}

.preset-card:hover {
  border-color: rgba(148, 163, 184, 0.34);
  background: rgba(23, 35, 62, 0.84);
  transform: translateY(-2px);
}

.preset-card.active {
  border-color: var(--teal);
  background: linear-gradient(155deg, rgba(34, 211, 238, 0.16), rgba(99, 102, 241, 0.15) 65%, rgba(236, 72, 153, 0.08));
  box-shadow:
    var(--glass-highlight),
    0 0 0 1px rgba(34, 211, 238, 0.35),
    0 8px 24px rgba(34, 211, 238, 0.16);
}

.preset-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.preset-icon {
  width: 28px;
  height: 28px;
  border-radius: 8px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  background: rgba(148, 163, 184, 0.1);
  border: 1px solid rgba(148, 163, 184, 0.16);
  color: var(--text-2);
  flex-shrink: 0;
}

.preset-icon svg {
  width: 16px;
  height: 16px;
}

.preset-card.active .preset-icon {
  background: rgba(34, 211, 238, 0.18);
  border-color: rgba(34, 211, 238, 0.45);
  color: var(--teal);
}

.preset-name {
  font-size: 13.5px;
  font-weight: 700;
  color: var(--text-1);
}

.preset-sub {
  font-size: 11.5px;
  color: var(--text-2);
  line-height: 1.4;
}

/* Form Controls */
.field {
  display: flex;
  flex-direction: column;
  gap: 5px;
}

.field-label {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12.5px;
  font-weight: 600;
  color: var(--text-1);
}

.field-hint {
  font-size: 11.5px;
  color: var(--text-3);
}

.input-row {
  display: flex;
  gap: 8px;
}

input[type="text"], input[type="number"], select {
  width: 100%;
  background-color: var(--bg-input);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-sm);
  color: var(--text-1);
  padding: 8px 11px;
  font-family: inherit;
  font-size: 13px;
  outline: none;
  transition: border-color 0.15s ease, box-shadow 0.15s ease;
}

select {
  appearance: none;
  -webkit-appearance: none;
  padding-right: 32px;
  cursor: pointer;
  background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12' viewBox='0 0 24 24' fill='none' stroke='%2394a3b8' stroke-width='2.5' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpolyline points='6 9 12 15 18 9'/%3E%3C/svg%3E");
  background-repeat: no-repeat;
  background-position: right 10px center;
  background-size: 12px 12px;
}

select option {
  background: #0b1222;
  color: var(--text-1);
}

input[type="text"]:focus, input[type="number"]:focus, select:focus {
  border-color: var(--teal);
  box-shadow: 0 0 0 3px rgba(34, 211, 238, 0.14);
}

input.mono {
  font-family: var(--font-mono);
  font-size: 12px;
}

/* Toggle Rows */
.toggle-item {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 14px;
  padding: 12px 14px;
  border-radius: var(--radius-md);
  background: rgba(8, 13, 25, 0.68);
  border: 1px solid var(--border);
  box-shadow: var(--glass-highlight);
  transition: border-color 0.15s ease;
}

.toggle-item:hover {
  border-color: rgba(148, 163, 184, 0.24);
}

.toggle-item.caution {
  border-color: rgba(244, 63, 94, 0.34);
  background: rgba(244, 63, 94, 0.06);
}

.toggle-meta {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.toggle-head {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  font-weight: 600;
  font-size: 13px;
}

.toggle-desc {
  font-size: 11.8px;
  color: var(--text-2);
}

/* Glowing Pill Switch */
.switch {
  position: relative;
  display: inline-block;
  width: 44px;
  height: 24px;
  flex-shrink: 0;
  margin-top: 2px;
}

.switch input {
  opacity: 0;
  width: 0;
  height: 0;
}

.slider {
  position: absolute;
  inset: 0;
  cursor: pointer;
  background: rgba(30, 41, 59, 0.9);
  border: 1px solid var(--border-strong);
  border-radius: 999px;
  transition: background 0.18s ease, border-color 0.18s ease, box-shadow 0.18s ease;
}

.slider::before {
  content: "";
  position: absolute;
  width: 18px;
  height: 18px;
  left: 2px;
  top: 2px;
  background: #cbd5e1;
  border-radius: 50%;
  box-shadow: 0 2px 5px rgba(0, 0, 0, 0.35);
  transition: transform 0.18s ease, background 0.18s ease;
}

.switch input:checked + .slider {
  background: linear-gradient(135deg, #06b6d4 0%, #6366f1 100%);
  border-color: var(--teal);
  box-shadow: 0 0 12px rgba(34, 211, 238, 0.36);
}

.switch input:checked + .slider::before {
  transform: translateX(20px);
  background: #ffffff;
}

/* Warning Callout */
.callout {
  padding: 10px 13px;
  border-radius: var(--radius-sm);
  font-size: 12px;
  border: 1px solid rgba(245, 158, 11, 0.35);
  background: rgba(245, 158, 11, 0.09);
  color: #fde68a;
  display: flex;
  align-items: center;
  gap: 9px;
}

.hidden {
  display: none !important;
}

/* Extra Env Table */
.env-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.env-row {
  display: grid;
  grid-template-columns: 26px 1fr 1fr auto;
  gap: 8px;
  align-items: center;
}

/* Code / Preview / Console */
.code-box {
  background: rgba(4, 7, 15, 0.9);
  border: 1px solid var(--border);
  border-radius: var(--radius-md);
  padding: 12px 14px;
  font-family: var(--font-mono);
  font-size: 12px;
  color: #cbd5e1;
  white-space: pre-wrap;
  word-break: break-all;
  user-select: text;
  max-height: 220px;
  overflow-y: auto;
}

.console-wrap {
  display: flex;
  flex-direction: column;
  height: calc(100vh - 134px);
  min-height: 400px;
  gap: 12px;
}

.console-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}

.console-controls {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}

.console-filter-input {
  width: 220px !important;
  padding: 6px 10px !important;
  font-size: 12px !important;
  font-family: var(--font-mono) !important;
}

.console-output {
  flex: 1;
  background: rgba(4, 6, 13, 0.94);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-md);
  padding: 12px 14px;
  font-family: var(--font-mono);
  font-size: 12px;
  line-height: 1.52;
  overflow-y: auto;
  user-select: text;
}

.log-line {
  white-space: pre-wrap;
  word-break: break-word;
  padding: 1px 6px;
  margin-bottom: 2px;
  border-radius: 4px;
}

.log-line.filtered-out {
  display: none;
}

.log-stdout { color: #e2e8f0; }
.log-stderr { color: #fda4af; background: rgba(244, 63, 94, 0.08); }
.log-error { color: #fda4af; background: rgba(244, 63, 94, 0.12); font-weight: 600; }
.log-warn { color: #fcd34d; background: rgba(245, 158, 11, 0.09); }
.log-telemetry { color: #67e8f9; background: rgba(34, 211, 238, 0.07); }
.log-sys { color: #22d3ee; font-weight: 600; }

/* Storage Stat Cards */
.stat-card {
  background: rgba(8, 13, 25, 0.72);
  border: 1px solid var(--border);
  border-radius: var(--radius-md);
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 4px;
  box-shadow: var(--glass-highlight);
}

.stat-label {
  font-size: 11.5px;
  color: var(--text-2);
  font-weight: 600;
}

.stat-value {
  font-size: 19px;
  font-weight: 750;
  color: var(--text-1);
}

.stat-sub {
  font-size: 11px;
  color: var(--text-3);
  font-family: var(--font-mono);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.backup-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 170px;
  overflow-y: auto;
}

.backup-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 8px 11px;
  border-radius: var(--radius-sm);
  background: rgba(8, 13, 25, 0.74);
  border: 1px solid var(--border);
  font-size: 12px;
}

.nv-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 12px;
  margin-bottom: 12px;
}

/* PC System Check */
.verdict-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 10px;
  padding: 9px 12px;
  margin-bottom: 10px;
  border-radius: var(--radius-sm);
  background: rgba(8, 13, 25, 0.74);
  border: 1px solid var(--border);
  font-size: 12.5px;
  color: var(--text-2);
}

.check-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.check-row {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  background: rgba(8, 13, 25, 0.78);
  border: 1px solid var(--border);
  border-left: 3px solid var(--border-strong);
}

.check-row.st-ok {
  border-left-color: var(--emerald);
}

.check-row.st-warn {
  border-left-color: var(--amber);
  background: rgba(245, 158, 11, 0.06);
}

.check-row.st-fail {
  border-left-color: var(--rose);
  background: rgba(244, 63, 94, 0.08);
}

.check-left {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  min-width: 0;
}

.check-icon {
  width: 22px;
  height: 22px;
  border-radius: 50%;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  font-size: 12px;
  font-weight: 700;
  flex-shrink: 0;
  margin-top: 1px;
}

.check-row.st-ok .check-icon {
  background: rgba(16, 185, 129, 0.18);
  color: #34d399;
}

.check-row.st-warn .check-icon {
  background: rgba(245, 158, 11, 0.18);
  color: #fcd34d;
}

.check-row.st-fail .check-icon {
  background: rgba(244, 63, 94, 0.2);
  color: #fda4af;
}

.check-title {
  font-size: 13px;
  font-weight: 600;
  color: var(--text-1);
}

.check-detail {
  font-size: 12px;
  color: var(--text-2);
  margin-top: 2px;
  word-break: break-word;
}

.check-hint {
  font-size: 11.5px;
  color: #fcd34d;
  margin-top: 4px;
}

.check-row.st-fail .check-hint {
  color: #fda4af;
}

.badge-warn {
  background: rgba(245, 158, 11, 0.18);
  color: #fcd34d;
  border: 1px solid rgba(245, 158, 11, 0.42);
}

.badge-fail {
  background: rgba(244, 63, 94, 0.2);
  color: #fda4af;
  border: 1px solid rgba(244, 63, 94, 0.45);
}

/* Toast */
.toast-host {
  position: fixed;
  right: 20px;
  bottom: 20px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  z-index: 999;
  pointer-events: none;
}

.toast {
  background: rgba(15, 24, 44, 0.94);
  backdrop-filter: blur(14px);
  border: 1px solid var(--border-accent);
  color: var(--text-1);
  padding: 10px 14px;
  border-radius: 10px;
  font-size: 12.5px;
  font-weight: 500;
  box-shadow: var(--glass-highlight), 0 12px 30px rgba(0, 0, 0, 0.5);
  max-width: 380px;
}

.toast.error {
  border-color: rgba(244, 63, 94, 0.65);
  background: rgba(39, 19, 32, 0.95);
  color: #fecdd3;
}
"#;
