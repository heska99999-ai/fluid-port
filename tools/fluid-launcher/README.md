# Fluid Port Launcher 2.0 (`v0.25.0` — Pack 25 Liquid-Glass Edition)

<p align="center">
  <img src="../../docs/assets/fluid-launcher-preview.svg" width="100%" alt="Fluid Port Launcher 2.0 — Pack 25 Liquid-Glass Edition">
</p>

Launcher desktop nativo Windows per **Fluid Port `v0.25.0` (Pack 25 · Cache: FULL)** in Rust + Windows WebView2 (zero Node.js, nessun runtime esterno), progettato come crate standalone isolato dal workspace principale (`[workspace]`). Supporta tutte le GPU **NVIDIA RTX (8–24 GB)** e CPU **AMD Ryzen / Intel AVX2** (calibrato e verificato principalmente su **RTX 5070 12 GB + Ryzen 7 5700X**), con cornice Windows 11 DWM ossidiana (`#060913`) e interfaccia **Liquid-Glass 2.0**.

## Novità di Fluid Port Launcher 2.0 (`v0.25.0` — Pack 25)
- **Selettore NVIDIA Reflex 2 — Frame Warp (`LARP_FRAME_WARP` / `LARP_FRAME_WARP_WITH_FG`):** controllo dedicato in *Display & Upscaling* (`Off`, `On — Reflex 2 Frame Warp`, `On + FG — Reflex 2 + Frame Generation`) con nota chiara su `nvngx_latewarp.dll` in `bin\dlss\`, affiancato dal check informativo #11 (`id: "latewarp"`) nel **Controllo PC** (non bloccante quando la DLL opzionale non è installata).
- **Calibrazione VRAM 12 GB per Sessioni Lunghe (`4200 MB`):** il preset **`NVIDIA 12 GB Lossless`** usa ora `--stream-budget 4200` (`4.328 MB` effettivi con `+128 MB` `LARP_STREAM_SMALL_RESERVE`), stabilizzando la VRAM a `~8,8–9,5 GB / 10,8 GB` anche dopo ore di gioco senza alcun calo dopo il minuto 14.
- **Interfaccia Liquid-Glass Obsidian & Cornice DWM Windows 11:** barra del titolo nativa ossidiana, sidebar compatta a 6 schede con badge **`Pack 25`**, Hero Stage con **4 tile hardware live**, ricerca/filtro istantaneo su impostazioni e **Console Live**, toggle **`</>`** per tag tecnici `LARP_*`, slider `%` RCAS e accordion glassmorfici (`<details>`).
- **Grafica PC Oltre Console (100% Lossless):** **Filtro Anisotropico PC `16x`** (`LARP_ANISOTROPY`), **DLSS Mip-Bias `Auto-Soft`** (`LARP_MIP_BIAS`), **DLSS 4 Ray Reconstruction** (`LARP_RR` / `LARP_RR_PRESET`) e sharpening **AMD FidelityFX RCAS** zero-copy HDR-safe.

## Funzionalità principali
- **Controllo PC (Diagnostica 1-Click, 11 check):** verifica CPU AVX2 (AMD Ryzen SSE4a / Intel AVX2 `insertq` + `clzero`), RAM/pagefile, GPU & VRAM via DXGI, Windows HAGS, **Resizable BAR / SAM via probe Vulkan**, profilo NVIDIA (`1024`/`2048 MiB` Shader Heap + isolamento DXCache `#4660`), file runtime (`bin\dlss`, `bin\fsr`, `bin\D3D12`, `bin\shader-replace`), spazio libero sul disco cache, conflitti RivaTuner (`RTSS` / `RTSSHooks64.dll`), rilevamento passivo DLL esterne (OptiScaler / MFG-Unlocker) e **stato opzionale `nvngx_latewarp.dll` (Reflex 2 Frame Warp)**, proponendo automaticamente il preset migliore.
- **Rilevamento automatico percorsi & persistenza (`fluid-launcher.json`):** rileva `larp.exe`, cartella del titolo (`game-dir.txt` / `LARP_GAME_DIR`), cache e dati; dialoghi nativi Windows e piena retrocompatibilità con file `fluid-launcher.json`, `options.ini` e `controls.ini` esistenti.
- **Preset hardware universali 1-click (100% Lossless):**
  - *NVIDIA 12 GB Lossless (Consigliato — calibrato su RTX 5070 12 GB + Ryzen 7 5700X)* — **menu F10 100% sbloccato**, **`--stream-budget 4200`**, **`16x` Anisotropico + `Auto-Soft` Mip-Bias**, `frame_warp = "off"` (opt-in), **`Placed RT/DS` (`LARP_COMMITTED_RT_PLACED_TEST=1`) attivo**, `LARP_SHORT_SPIN=0` (`1500 µs`), DLSS Preset K, `nv-profile 2048 MiB` e intero stack Pack 8–25.
  - *NVIDIA 8 GB* (`--stream-budget 2800`, `1080p`, DLSS Quality, `8x` AF + `Auto-Soft`, `Placed RT/DS` ON, `nv-profile 1024 MiB`), *NVIDIA 16–24 GB Ultra* (`--stream-budget 6000`, `1440p`, DLAA, `16x` AF + `Auto-Soft`, `nv-profile 2048 MiB`), *Sicuro / Diagnostico* (`LARP_COMMITTED_RT_PLACED_TEST=0`, `LARP_HEAP_DIRECT=0`, `LARP_OBJECT_DIRECT=0`, `LARP_MIP_BIAS=off`, `LARP_STAGE_PROFILE=1` + `LARP_CARD_TIMES=1`) e *Personalizzato*.
- **Configuratore visuale completo `LARP_*` (Pack 8–25):**
  - **Display & Upscaling:** risoluzione (`default`, `2560x1440`, `3440x1440`, `5120x1440`), DLSS/FSR/DittoSR, **DLSS Ray Reconstruction (`LARP_RR` / `LARP_RR_PRESET`)**, **NVIDIA Reflex 2 Frame Warp (`LARP_FRAME_WARP` / `LARP_FRAME_WARP_WITH_FG`)**, DLSS Frame Generation `2x–6x`, Reflex (`LARP_REFLEX_SLEEP`), **Filtro Anisotropico `16x` (`LARP_ANISOTROPY`)**, **Mip-Bias `Auto-Soft` (`LARP_MIP_BIAS`)**, AMD RCAS sharpen, `LARP_PLANE_FILTER`, `LARP_TURN_LIMIT`, HDR10 e skip intro.
  - **VRAM 8–24 GB & GPU (Pack 8–25):** `--stream-budget`, `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, `LARP_CARD_RESERVE`/`TRIM` (con isteresi proporzionale Pack 25), `LARP_UPLOAD_TRIM`, `LARP_SNAPSHOT_POOL_CAP`, `LARP_SEND_AS_PREPARED` (ReBAR-aware `min_weight=64`), `LARP_DRIVER_CACHE_TRIM`, `LARP_RT_FAST_TRACE`, `LARP_RESIDENCY_PRIORITY`, `LARP_ALIAS_DIRECT`, `LARP_ARENA_KEEP` (`256 MiB`), `LARP_SHARE_POOL`, `LARP_CARD_HEAP_MB`, `LARP_STREAM_SMALL_RESERVE` (`+128 MiB`), `LARP_HEAP_DIRECT` / `LARP_OBJECT_DIRECT` (`GPU_UPLOAD` ReBAR 256-stripe) e `LARP_COMMITTED_RT_PLACED_TEST`.
  - **CPU, Audio & Diagnostica:** `LARP_OPT_RECORD_PRIORITY`, `LARP_AUDIO_ASYNC`, `LARP_AUDIO_LOCK`, `LARP_AUDIO_PRIORITY`, `LARP_DENORMALS`, `LARP_SHORT_SPIN`, `LARP_WEATHER_FIX`, `LARP_CULL_FIRST`, `LARP_ASYNC_PIPELINES`, `LARP_SUBMIT_AHEAD`, `LARP_STAGE_PROFILE`, `LARP_CARD_TIMES`, `LARP_LDS_MEET_ALL` + variabili personalizzate `KEY=VALUE`.
- **Profilo NVIDIA & Manutenzione:** `larp.exe nv-profile` (`2048 MiB` + isolamento DXCache `#4660`) 1-click UAC, dimensione cache shader/pipeline (in **Pack 25** il warm manifest source-keyed rigenera automaticamente la cache una tantum al primo avvio), backup 1-click di `data\` in `backups\save-YYYYMMDD-HHMMSS\`, `zip-logs` e apertura rapida cartelle.
- **Avvio, Pre-cache Offline e Console Live con Filtro:** lancia `larp.exe` scrivendo `logs\play.log` pulito (senza codici ANSI), con stato Running/Stopped, pulsante Stop, Pre-cache Offline 1-click, filtro testo istantaneo e Copia Log.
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
