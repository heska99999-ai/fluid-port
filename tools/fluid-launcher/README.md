# Fluid Port Launcher

Native Windows desktop hub and configurator for **Fluid Port (Pack 15)** written in Rust + Windows WebView2 (zero Node.js, no external runtime dependencies), structured as a standalone crate isolated from the main workspace. Supports all DX12 Ultimate **NVIDIA RTX GPUs (8–24 GB)** and **AMD Ryzen / Intel AVX2 CPUs** (primarily tuned & verified on RTX 5070 12 GB + Ryzen 7 5700X).

## Features
- **1-Click PC System Check:** inspects AVX2 CPU support (AMD Ryzen SSE4a or Intel AVX2 with `insertq` thunk), RAM & pagefile, DXGI GPU & VRAM budget (noting FSR FG / MVFG on RTX 20/30), Windows HAGS, NVIDIA driver profile (`1024`/`2048 MiB` shader heap + `#4660` DXCache isolation), runtime directories (`bin\dlss`, `bin\fsr`, `bin\D3D12`, `bin\shader-replace`), and free disk space on the cache drive, then automatically recommends the matching VRAM-tier preset.
- **Automatic Path Discovery & Persistence (`fluid-launcher.json`):** auto-detects `larp.exe`, title folder (`game-dir.txt` / `LARP_GAME_DIR`), cache, and save directories, with native Windows file/folder pickers.
- **1-Click Universal NVIDIA Hardware Presets (100% Lossless):**
  - *NVIDIA 12 GB Lossless (Recommended — tuned & verified on RTX 5070 12 GB + Ryzen 7 5700X)* — keeps the in-game **`F10` menu 100% unlocked**, `--stream-budget 4800`, **`Placed RT/DS` (`LARP_COMMITTED_RT_PLACED_TEST=1`) ON** (~1–2 GB VRAM saved in native DLAA), DLSS Preset K, `nv-profile 2048 MiB`, and the full Pack 8–15 stack.
  - *NVIDIA 8 GB* (`--stream-budget 2800`, `1080p`, DLSS Quality, `Placed RT/DS` ON, `nv-profile 1024 MiB`), *NVIDIA 16–24 GB Ultra* (`--stream-budget 6000`, `1440p`, DLAA, `nv-profile 2048 MiB`), *Safe / Diagnostic* (`LARP_STAGE_PROFILE=1` + `LARP_CARD_TIMES=1`), and *Custom*.
- **Full Visual `LARP_*` Configurator (Pack 8–15):**
  - **Display & Upscaling:** output resolution (`default`, `2560x1440`, `3440x1440`, `5120x1440`), DLSS/FSR/DittoSR, DLSS Frame Generation `2x–6x`, Reflex (`LARP_REFLEX_SLEEP`), AMD RCAS sharpening, `LARP_PLANE_FILTER`, `LARP_TURN_LIMIT`, native HDR10, and intro skip.
  - **VRAM 8–24 GB & GPU (Pack 8–15):** `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, `LARP_CARD_RESERVE`/`TRIM`, `LARP_UPLOAD_TRIM`, `LARP_SNAPSHOT_POOL_CAP`, `LARP_SEND_AS_PREPARED`, `LARP_DRIVER_CACHE_TRIM`, `LARP_RT_FAST_TRACE`, `LARP_RESIDENCY_PRIORITY`, `LARP_ALIAS_DIRECT`, `LARP_ARENA_KEEP` (`256 MiB`), `LARP_SHARE_POOL`, `LARP_CARD_HEAP_MB`, `LARP_STREAM_SMALL_RESERVE` (`+128 MiB` UI/map reserve), and `LARP_COMMITTED_RT_PLACED_TEST` (`Placed RT/DS`).
  - **CPU, Audio & Diagnostics:** `LARP_OPT_RECORD_PRIORITY` (`THREAD_PRIORITY_HIGHEST` for the 8 recording threads), `LARP_AUDIO_ASYNC` (static C `libopus`), `LARP_AUDIO_LOCK`, `LARP_AUDIO_PRIORITY` (MMCSS Pro Audio), `LARP_DENORMALS`, `LARP_SHORT_SPIN`, `LARP_WEATHER_FIX`, `LARP_CULL_FIRST`, `LARP_ASYNC_PIPELINES`, `LARP_STAGE_PROFILE`, **`LARP_CARD_TIMES`** (per-pass GPU vs cross-queue wait timings), **`LARP_LDS_MEET_ALL`** (opt-in NVIDIA dark-area RT glow fix), plus custom `KEY=VALUE` overrides.
- **NVIDIA Profile & Maintenance:** live `larp.exe nv-profile` check (`2048 MiB` + `#4660` DXCache isolation), 1-click native UAC elevation (`ShellExecuteExW`), cache size readout, 1-click timestamped save backups (`backups\save-YYYYMMDD-HHMMSS\`), `zip-logs`, and quick folder shortcuts.
- **Launch, Offline Pre-cache & Live Console:** launches `larp.exe` while teeing ANSI-stripped logs to `logs\play.log`, showing real-time output, Running/Stopped status, Stop button, 1-click Offline Pre-cache, and Copy Log.
- **Bilingual UI (`EN` / `IT`)** with instant switching.

## Building & Running

```powershell
cd tools\fluid-launcher
cargo test --locked
cargo build --release --locked
```

The binary is emitted at `tools\fluid-launcher\target\release\fluid-launcher.exe`. Place it in your runtime folder (e.g., `Fluid Port\`) beside `bin\larp.exe` and launch it directly.

## License
GPL-3.0-or-later, matching Fluid Port.
