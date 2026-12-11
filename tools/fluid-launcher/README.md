# Fluid Port Launcher

Launcher desktop nativo Windows per **Fluid Port (Pack 15)** in Rust + Windows WebView2 (zero Node.js, nessun runtime esterno), progettato come crate standalone isolato dal workspace principale (`[workspace]`). Supporta tutte le GPU **NVIDIA RTX (8–24 GB)** e CPU **AMD Ryzen / Intel AVX2** (calibrato e verificato principalmente su RTX 5070 12 GB + Ryzen 7 5700X).

## Funzionalità principali
- **Controllo PC (Diagnostica 1-Click):** verifica in un clic CPU AVX2 (AMD Ryzen SSE4a o Intel AVX2 con thunk `insertq`), RAM/pagefile, GPU & VRAM via DXGI (segnalando FSR FG/MVFG su RTX 20/30), Windows HAGS, profilo NVIDIA (`1024`/`2048 MiB` Shader Heap + isolamento DXCache `#4660`), file runtime (`bin\dlss`, `bin\fsr`, `bin\D3D12`, `bin\shader-replace`) e spazio libero sul disco cache, proponendo automaticamente il preset migliore.
- **Rilevamento automatico percorsi & persistenza (`fluid-launcher.json`):** rileva `larp.exe`, cartella del titolo (`game-dir.txt` / `LARP_GAME_DIR`), cache e dati; dialoghi nativi Windows per selezionare file/cartelle.
- **Preset hardware universali 1-click (100% Lossless):**
  - *NVIDIA 12 GB Lossless (Consigliato — calibrato su RTX 5070 12 GB + Ryzen 7 5700X)* — **menu F10 100% sbloccato**, `--stream-budget 4800`, **`Placed RT/DS` (`LARP_COMMITTED_RT_PLACED_TEST=1`) attivo** (~1–2 GB VRAM risparmiati in DLAA), DLSS Preset K, `nv-profile 2048 MiB` e intero stack Pack 8–15.
  - *NVIDIA 8 GB* (`--stream-budget 2800`, `1080p`, DLSS Quality, `Placed RT/DS` ON, `nv-profile 1024 MiB`), *NVIDIA 16–24 GB Ultra* (`--stream-budget 6000`, `1440p`, DLAA, `nv-profile 2048 MiB`), *Sicuro / Diagnostico* (`LARP_STAGE_PROFILE=1` + `LARP_CARD_TIMES=1`) e *Personalizzato*.
- **Configuratore visuale completo `LARP_*` (Pack 8–15):**
  - **Display & Upscaling:** risoluzione (`default`, `2560x1440`, `3440x1440`, `5120x1440`), DLSS/FSR/DittoSR, DLSS Frame Generation `2x–6x`, Reflex (`LARP_REFLEX_SLEEP`), AMD RCAS sharpen, `LARP_PLANE_FILTER`, `LARP_TURN_LIMIT`, HDR10 e skip intro.
  - **VRAM 8–24 GB & GPU (Pack 8–15):** `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, `LARP_CARD_RESERVE`/`TRIM`, `LARP_UPLOAD_TRIM`, `LARP_SNAPSHOT_POOL_CAP`, `LARP_SEND_AS_PREPARED`, `LARP_DRIVER_CACHE_TRIM`, `LARP_RT_FAST_TRACE`, `LARP_RESIDENCY_PRIORITY`, `LARP_ALIAS_DIRECT`, `LARP_ARENA_KEEP` (`256 MiB`), `LARP_SHARE_POOL`, `LARP_CARD_HEAP_MB`, `LARP_STREAM_SMALL_RESERVE` (`+128 MiB` UI/mappa) e `LARP_COMMITTED_RT_PLACED_TEST` (`Placed RT/DS`).
  - **CPU, Audio & Diagnostica:** `LARP_OPT_RECORD_PRIORITY` (`THREAD_PRIORITY_HIGHEST` sugli 8 thread di recording), `LARP_AUDIO_ASYNC` (C `libopus` statico), `LARP_AUDIO_LOCK`, `LARP_AUDIO_PRIORITY` (MMCSS Pro Audio), `LARP_DENORMALS`, `LARP_SHORT_SPIN`, `LARP_WEATHER_FIX`, `LARP_CULL_FIRST`, `LARP_ASYNC_PIPELINES`, `LARP_STAGE_PROFILE`, **`LARP_CARD_TIMES`** (tempi GPU per pass vs attese cross-queue), **`LARP_LDS_MEET_ALL`** (fix opt-in glow RT zone scure su NVIDIA) + variabili personalizzate `KEY=VALUE`.
- **Profilo NVIDIA & Manutenzione:** controllo stato `larp.exe nv-profile` (`2048 MiB` + isolamento DXCache `#4660`), applicazione 1-click con elevazione UAC nativa (`ShellExecuteExW`), dimensione cache shader/pipeline, backup 1-click di `data\` in `backups\save-YYYYMMDD-HHMMSS\`, `zip-logs` e apertura rapida cartelle.
- **Avvio, Pre-cache Offline e Console Live:** lancia `larp.exe` scrivendo `logs\play.log` pulito (senza codici ANSI), con stato Running/Stopped, pulsante Stop, Pre-cache Offline 1-click e Copia Log.
- **Interfaccia bilingue (`IT` / `EN`)** con italiano predefinito e cambio istantaneo.

## Compilazione ed esecuzione

```powershell
cd tools\fluid-launcher
cargo test --locked
cargo build --release --locked
```

L'eseguibile viene generato in `tools\fluid-launcher\target\release\fluid-launcher.exe`. Copialo nella tua cartella di gioco (es. `Fluid Port\`) accanto a `bin\larp.exe` e avvialo direttamente.

## Licenza
GPL-3.0-or-later, in linea con Fluid Port.
