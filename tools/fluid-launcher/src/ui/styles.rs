//! Original Fluid Port dark glass/card stylesheet (teal + indigo palette).

pub const STYLES_CSS: &str = r#"
:root {
  --bg-root: #080c15;
  --bg-sidebar: #0c1220;
  --bg-surface: #11192b;
  --bg-surface-2: #162238;
  --bg-input: #0a101d;
  --border: rgba(148, 163, 184, 0.14);
  --border-strong: rgba(148, 163, 184, 0.25);
  --border-accent: rgba(45, 212, 191, 0.45);
  --text-1: #f1f5f9;
  --text-2: #94a3b8;
  --text-3: #64748b;
  --teal: #2dd4bf;
  --teal-dark: #0d9488;
  --indigo: #6366f1;
  --indigo-soft: #818cf8;
  --emerald: #10b981;
  --amber: #f59e0b;
  --rose: #f43f5e;
  --grad-brand: linear-gradient(135deg, #14b8a6 0%, #0ea5e9 50%, #6366f1 100%);
  --grad-glow: radial-gradient(640px 280px at 78% -10%, rgba(99, 102, 241, 0.16), transparent 65%),
               radial-gradient(520px 260px at 18% -15%, rgba(20, 184, 166, 0.14), transparent 65%);
  --radius-sm: 8px;
  --radius-md: 12px;
  --radius-lg: 16px;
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
  grid-template-columns: 244px 1fr;
  height: 100vh;
  background-image: var(--grad-glow);
}

/* Sidebar */
.sidebar {
  display: flex;
  flex-direction: column;
  background: rgba(12, 18, 32, 0.92);
  border-right: 1px solid var(--border);
  padding: 18px 14px 14px;
  backdrop-filter: blur(12px);
}

.brand {
  display: flex;
  align-items: center;
  gap: 11px;
  padding: 4px 6px 16px;
  margin-bottom: 8px;
  border-bottom: 1px solid var(--border);
}

.brand-logo {
  width: 36px;
  height: 36px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
}

.brand-text h1 {
  margin: 0;
  font-size: 15.5px;
  font-weight: 700;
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
}

.nav-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  flex: 1;
}

.nav-btn {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text-2);
  padding: 10px 12px;
  border-radius: var(--radius-sm);
  font-family: inherit;
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  text-align: left;
  transition: background 0.15s ease, color 0.15s ease, border-color 0.15s ease;
}

.nav-btn:hover {
  background: rgba(148, 163, 184, 0.08);
  color: var(--text-1);
}

.nav-btn.active {
  background: linear-gradient(90deg, rgba(20, 184, 166, 0.16), rgba(99, 102, 241, 0.12));
  border-color: rgba(45, 212, 191, 0.32);
  color: var(--text-1);
}

.nav-btn svg {
  width: 17px;
  height: 17px;
  flex-shrink: 0;
  opacity: 0.85;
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
  box-shadow: 0 0 0 4px rgba(16, 185, 129, 0.2);
}

.sidebar-footer {
  border-top: 1px solid var(--border);
  padding-top: 12px;
  display: flex;
  flex-direction: column;
  gap: 10px;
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
  box-shadow: inset 0 0 0 1px rgba(45, 212, 191, 0.28);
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
  height: 64px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 24px;
  border-bottom: 1px solid var(--border);
  background: rgba(11, 16, 29, 0.72);
  backdrop-filter: blur(12px);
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
  font-size: 17px;
  font-weight: 650;
  white-space: nowrap;
}

.topbar-right {
  display: flex;
  align-items: center;
  gap: 10px;
}

.status-pill {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 5px 11px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 600;
  background: rgba(100, 116, 139, 0.16);
  border: 1px solid var(--border);
  color: var(--text-2);
}

.status-pill.running {
  background: rgba(16, 185, 129, 0.14);
  border-color: rgba(16, 185, 129, 0.42);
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
  transition: transform 0.08s ease, background 0.15s ease, border-color 0.15s ease, opacity 0.15s;
  white-space: nowrap;
}

.btn:hover:not(:disabled) {
  background: #1e2d48;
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
  background: var(--grad-brand);
  border-color: transparent;
  color: #06131c;
  font-weight: 700;
  padding: 9px 18px;
  box-shadow: 0 4px 18px rgba(20, 184, 166, 0.25);
}

.btn-primary:hover:not(:disabled) {
  filter: brightness(1.08);
  background: var(--grad-brand);
}

.btn-danger {
  background: rgba(244, 63, 94, 0.16);
  border-color: rgba(244, 63, 94, 0.45);
  color: #fda4af;
}

.btn-danger:hover:not(:disabled) {
  background: rgba(244, 63, 94, 0.28);
}

.btn-teal {
  background: rgba(20, 184, 166, 0.14);
  border-color: rgba(45, 212, 191, 0.42);
  color: var(--teal);
}

.btn-teal:hover:not(:disabled) {
  background: rgba(20, 184, 166, 0.24);
}

.btn-sm {
  padding: 6px 11px;
  font-size: 12px;
}

/* Workspace Scroll */
.workspace {
  flex: 1;
  overflow-y: auto;
  padding: 22px 24px 32px;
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
  gap: 18px;
  max-width: 1120px;
}

.tab-panel.active {
  display: flex;
}

/* Cards & Grids */
.card {
  background: rgba(17, 25, 43, 0.84);
  border: 1px solid var(--border);
  border-radius: var(--radius-lg);
  padding: 18px 20px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.22);
}

.card-warn {
  border-color: rgba(245, 158, 11, 0.35);
  background: linear-gradient(180deg, rgba(245, 158, 11, 0.06), rgba(17, 25, 43, 0.88));
}

.card-pack12 {
  border-color: rgba(99, 102, 241, 0.38);
  background: linear-gradient(180deg, rgba(99, 102, 241, 0.08), rgba(17, 25, 43, 0.88));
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
  margin: -8px 0 14px;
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
  padding: 2px 7px;
  border-radius: 999px;
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.02em;
  text-transform: uppercase;
}

.badge-teal {
  background: rgba(45, 212, 191, 0.14);
  color: var(--teal);
  border: 1px solid rgba(45, 212, 191, 0.3);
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
  border: 1px solid rgba(16, 185, 129, 0.35);
}

.env-tag {
  font-family: var(--font-mono);
  font-size: 11px;
  color: #7dd3fc;
  background: rgba(14, 165, 233, 0.1);
  border: 1px solid rgba(14, 165, 233, 0.22);
  padding: 1px 6px;
  border-radius: 5px;
}

/* Preset Cards */
.preset-card {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 14px;
  border-radius: var(--radius-md);
  border: 1px solid var(--border);
  background: var(--bg-surface-2);
  cursor: pointer;
  text-align: left;
  color: inherit;
  font-family: inherit;
  transition: border-color 0.15s, background 0.15s, transform 0.1s;
}

.preset-card:hover {
  border-color: rgba(148, 163, 184, 0.36);
  background: #1a2842;
}

.preset-card.active {
  border-color: var(--teal);
  background: linear-gradient(155deg, rgba(20, 184, 166, 0.16), rgba(99, 102, 241, 0.14));
  box-shadow: 0 0 0 1px rgba(45, 212, 191, 0.28);
}

.preset-name {
  font-size: 13.5px;
  font-weight: 700;
  color: var(--text-1);
}

.preset-sub {
  font-size: 11.5px;
  color: var(--text-2);
  line-height: 1.38;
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
  background: var(--bg-input);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-sm);
  color: var(--text-1);
  padding: 8px 10px;
  font-family: inherit;
  font-size: 13px;
  outline: none;
  transition: border-color 0.15s;
}

input[type="text"]:focus, input[type="number"]:focus, select:focus {
  border-color: var(--teal);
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
  padding: 12px 13px;
  border-radius: var(--radius-md);
  background: rgba(10, 16, 29, 0.65);
  border: 1px solid var(--border);
}

.toggle-item.caution {
  border-color: rgba(244, 63, 94, 0.34);
  background: rgba(244, 63, 94, 0.05);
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

/* Switch */
.switch {
  position: relative;
  display: inline-block;
  width: 42px;
  height: 23px;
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
  background: #23314d;
  border: 1px solid var(--border-strong);
  border-radius: 999px;
  transition: background 0.18s, border-color 0.18s;
}

.slider::before {
  content: "";
  position: absolute;
  width: 17px;
  height: 17px;
  left: 2px;
  top: 2px;
  background: #e2e8f0;
  border-radius: 50%;
  transition: transform 0.18s ease;
}

.switch input:checked + .slider {
  background: var(--teal-dark);
  border-color: var(--teal);
}

.switch input:checked + .slider::before {
  transform: translateX(19px);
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

.callout.hidden {
  display: none;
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
  background: #060a12;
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

.console-output {
  flex: 1;
  background: #050810;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-md);
  padding: 12px 14px;
  font-family: var(--font-mono);
  font-size: 12px;
  line-height: 1.5;
  overflow-y: auto;
  user-select: text;
}

.log-line {
  white-space: pre-wrap;
  word-break: break-word;
  margin-bottom: 2px;
}

.log-stdout { color: #e2e8f0; }
.log-stderr { color: #fda4af; }
.log-sys { color: #2dd4bf; font-weight: 600; }

/* Storage Stat Cards */
.stat-card {
  background: rgba(10, 16, 29, 0.72);
  border: 1px solid var(--border);
  border-radius: var(--radius-md);
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 4px;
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
  background: rgba(10, 16, 29, 0.7);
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
  background: rgba(10, 16, 29, 0.72);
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
  background: rgba(10, 16, 29, 0.78);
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
  background: #132038;
  border: 1px solid var(--border-accent);
  color: var(--text-1);
  padding: 10px 14px;
  border-radius: var(--radius-sm);
  font-size: 12.5px;
  font-weight: 500;
  box-shadow: 0 10px 28px rgba(0, 0, 0, 0.45);
  max-width: 380px;
}

.toast.error {
  border-color: rgba(244, 63, 94, 0.65);
  background: #271320;
  color: #fecdd3;
}
"#;
