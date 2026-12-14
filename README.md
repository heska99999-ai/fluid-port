<p align="center">
  <img src="docs/assets/fluid-port-hero.svg" width="100%" alt="Fluid Port v0.25.0 — Pack 25">
</p>

<p align="center">
  <img alt="Pack 25" src="https://img.shields.io/badge/Pack%2025-Cache%3A%20FULL-22d3ee?style=flat-square&labelColor=0b1326">
  <img alt="Version v0.25.0" src="https://img.shields.io/badge/Release-v0.25.0--pack25-38bdf8?style=flat-square&labelColor=0b1326">
  <img alt="Rust 2024" src="https://img.shields.io/badge/Rust-2024%20edition-f472b6?style=flat-square&logo=rust&logoColor=white&labelColor=0b1326">
  <img alt="Windows 10/11 x64" src="https://img.shields.io/badge/Windows-10%2F11%20x64-60a5fa?style=flat-square&logo=windows&logoColor=white&labelColor=0b1326">
  <img alt="Direct3D 12" src="https://img.shields.io/badge/Graphics-Direct3D%2012-818cf8?style=flat-square&labelColor=0b1326">
  <img alt="100% Lossless" src="https://img.shields.io/badge/Quality-100%25%20Lossless-34d399?style=flat-square&labelColor=0b1326">
  <img alt="License GPL-3.0" src="https://img.shields.io/badge/License-GPL--3.0-a78bfa?style=flat-square&labelColor=0b1326">
</p>

<p align="center">
  <a href="#i-4-pilastri-di-fluid-port">I 4 Pilastri</a> ·
  <a href="#fluid-port-launcher-20-liquid-glass--avvio-rapido">Launcher 2.0 &amp; Quick Start</a> ·
  <a href="#aggiornamento-pack-25--pack-24-v0250-pack25--cache-full-100-lossless">Novità Pack 25 &amp; Benchmark</a> ·
  <a href="#confronto-verificato-con-larpcitylarp">Confronto vs larp</a> ·
  <a href="#dettaglio-delle-ottimizzazioni">Dettaglio tecnico</a> ·
  <a href="#profilo-consigliato">Profilo PC</a> ·
  <a href="#compilazione-e-verifiche">Compilazione</a> ·
  <a href="#licenze-e-crediti">Licenze</a>
</p>

---

## Panoramica

**Fluid Port (`v0.25.0-pack25`)** è un fork ad alte prestazioni su base **[`larpcity/larp`](https://github.com/larpcity/larp)** (`upstream/main`, `v1.3.1+`) per eseguire su **Windows 10/11 x64** una specifica build Xbox Series X|S di un titolo, di cui l'utente deve possedere una copia ottenuta legittimamente. Carica il codice x86-64 nel processo Windows, implementa i servizi della console, traduce D3D12X in Direct3D 12 e gli shader della console in DXIL. Non è un emulatore della console né un prodotto ufficiale.

Supporta tutte le GPU **NVIDIA RTX (8–24 GB)** e CPU **AMD Ryzen / Intel AVX2** (calibrato e verificato su **RTX 5070 12 GB Blackwell + Ryzen 7 5700X 8c/16t + 32 GB DDR4**) seguendo una regola ferrea: **100% lossless — zero perdita di qualità grafica**, nessun `FAST_FP`, nessun taglio lossy su HLSL, LOD o Ray Tracing. I nomi interni restano quelli di `larp` (`larp.exe`, crate `larp-*`, variabili `LARP_*`) per importare gli aggiornamenti upstream senza attrito.

> [!IMPORTANT]
> Fluid Port non è affiliato, approvato o supportato dall'editore del titolo, da Microsoft/Xbox, da NVIDIA o da AMD. Il repository non distribuisce il gioco né parti di esso, né shader o asset proprietari: `cargo xtask policy` verifica automaticamente ogni commit.

---

## I 4 Pilastri di Fluid Port

| ⚡ Compilatore DXIL Pack 25 &amp; Async Compute | 🎯 Zero Input Lag, Reflex 2 Frame Warp &amp; Pacing 99% GPU |
| :--- | :--- |
| **53 profili `OptProfile` per-shader**, auto-`LICM \| HANDLE_HOIST` con guardia di liveness `<= 96`, `WideLoads` (`dx.op.rawBufferLoad`), `sink_and_rematerialize`, fast-skip NVIDIA Wave32 **`WaveAnyTrue`**, **`SUN_TILE_PACK`** e **91 replacement shader `.dxil` verificati**, sopra la coda hardware **`D3D12_COMMAND_LIST_TYPE_COMPUTE`** (`sends_boundary`), `subrender_order` longest-first 8T e thin-list `list/thin` a 4 worker. | Supporto nativo **NVIDIA Reflex 2 Frame Warp (`NGX Feature 15`, `LARP_FRAME_WARP`)** con watermark sub-frame `500 Hz` pad/mouse, orbita 3ª persona, deadband `0,08°/0,03°` e warp HUDless; polling gamepad ad alta risoluzione a **`500 Hz` (`2 ms`) `THREAD_PRIORITY_HIGHEST`** (EcoQoS off); submission-fence pacing `max_in_flight = 1` anche sotto DLSS-FG + `SetMaximumFrameLatency(2)` e `sendprep` ReBAR (`min_weight = 64`). |
| **🛡️ VRAM Hysteresis Sessioni Lunghe, 16x AF &amp; Dual-SIMD** | **🖥️ Fluid Port Launcher 2.0 "Liquid-Glass"** |
| Riserva calda chunk `SPARE`, trim proporzionale con isteresi su `kept_limit` + rilascio whole-heap `drop_by_heap`, preset 12 GB calibrato a **`4200 MB`** (`~8,8–9,5 GB / 10,8 GB` stabili dopo ore), **`16x` PC Anisotropic Filtering**, **`Auto-Soft` DLSS Mip-Bias**, `GPU_UPLOAD` 256-stripe `align(64)` + singola `_mm_sfence` e **BC7 Dual-SIMD** (`AVX2 rANS` + `SSE2/BMI2 PEXT` + C `libdeflate`). | App nativa Rust + Windows WebView2 (zero Node.js, bilingue **IT / EN**) con cornice Windows 11 DWM ossidiana, **Hero Stage** con **4 tile hardware live**, selettore **NVIDIA Reflex 2 Frame Warp**, **Controllo PC 1-Click (11 verifiche** incl. probe ReBAR Vulkan, `nvngx_latewarp.dll` e warning RTSS), toggle **`</>`** env-tag, filtro Console Live e menu in-game **`F10` 100% libero**. |

---

## Fluid Port Launcher 2.0 (Liquid-Glass) &amp; Avvio Rapido

<p align="center">
  <img src="docs/assets/fluid-launcher-preview.svg" width="100%" alt="Fluid Port Launcher 2.0 — Pack 25 Liquid-Glass">
</p>

### Avvio Rapido in 3 Passi
1. **Controllo PC &amp; `nv-profile` 1-Click:** avvia `fluid-launcher.exe`, clicca **Controllo PC** (11 verifiche: GPU/VRAM, CPU `AVX2`/`BMI2`, Resizable BAR via Vulkan, HAGS, DLL runtime, `nvngx_latewarp.dll` opzionale e conflitti `RTSS`) e, se richiesto, clicca **Applica `nv-profile` (UAC)** (`2048 MiB` Shader Heap + isolamento DXCache su 12–24 GB; `1024 MiB` su 8 GB).
2. **Scelta Preset Hardware 1-Click:** seleziona il preset per la tua GPU (**`NVIDIA 12 GB Lossless`** predefinito con `--stream-budget 4200`, **`NVIDIA 8 GB`**, **`NVIDIA 16–24 GB Ultra`** o **`Sicuro / Diagnostico`**) — tutti con **`16x` Anisotropico**, **`Auto-Soft` Mip-Bias** e **menu `F10` 100% libero**.
3. **Avvio &amp; Personalizzazione Live:** clicca **`▶ AVVIA GIOCO`** (al primo avvio di **Pack 25** il warm manifest source-keyed ricompila automaticamente la cache shader ottimizzata una tantum; gli avvii successivi tornano a ~20 s). In gioco premi **`F10`** per regolare risoluzione (`2560×1440` / ultrawide), DLSS 4 / DLAA / RR, Frame Generation `2x–6x`, Reflex e nitidezza.

---

## 🚀 Aggiornamento Pack 25 + Pack 24 (`v0.25.0-pack25` · `Cache: FULL`, 100% Lossless)

**`v0.25.0-pack25`** unifica il grande salto **Pack 25 (`Cache: FULL`, 100% bit-exact lossless)** sul compilatore shader DXIL con tutto lo stack runtime di **Pack 24**, il **polling pad a 500 Hz + NVIDIA Reflex 2 Frame Warp**, il **fix definitivo VRAM Minuto 14+** e il nuovo **Fluid Port Launcher 2.0 Liquid-Glass**:

- **Compilatore Shader DXIL GPU Unlock (`Pack 25`, `Cache: FULL`, 100% bit-exact):**
  - **53 profili per-shader `OptProfile`** (`emit/by_hash/profiles.rs`, `LARP_SHADER_PROFILES=1`) con auto-**`LICM | HANDLE_HOIST`** protetto da guardia di liveness `<= 96` valori vivi (`LARP_AUTO_OPT_PROFILE=1`), **`coalesce_raw_loads`** (`WideLoads` `dx.op.rawBufferLoad` vector widening, `LARP_ABI_WIDE_LOADS=1`) e **`sink_and_rematerialize`** (`emit/bitcode/opt.rs`).
  - **Fast-skip NVIDIA Wave32 `WaveAnyTrue`** sui blocchi lighting/material (`emit/bitcode/opt/guarded.rs`, `LARP_LIGHTING_GATES=1`, `LARP_WAVE_FAST_SKIP=1`) + **`SUN_TILE_PACK`** (`emit/by_hash.rs`, `LARP_SUN_TILE_PACK=1`).
  - **91 replacement shader `.dxil` verificati**, inclusi i 4 nuovi compute shader every-frame GI &amp; Material Masks (`2dc364df5d3278b8`, `34fb51b8a0312e82`, `940c2635dc1312f4`, `f0c91b4d2578f5bf`, sorgenti HLSL inclusi nel repo GPL-3.0).
- **Zero Input Lag, Pacing 99% GPU &amp; NVIDIA Reflex 2 Frame Warp (`framewarp.rs`, `gameinput.rs`, `playstation.rs`, `host.rs`, `sendprep.rs`):**
  - **NVIDIA Reflex 2 Frame Warp (`NGX Feature 15`, opt-in `LARP_FRAME_WARP=1` / `LARP_FRAME_WARP_WITH_FG=1`):** usa `nvngx_latewarp.dll` fornita dall'utente/driver (`LARP_LATEWARP_PATH` / `bin\dlss\` / `bin\streamline\` / `ProgramData\NVIDIA\NGX\models\latewarp`) con watermark sub-frame `500 Hz` pad + Raw Mouse, inferenza orbita 3ª persona, deadband anti-shimmer `0,08° / 0,03°` e warp HUDless pre-UI.
  - **Polling gamepad `500 Hz` (`2 ms`) `THREAD_PRIORITY_HIGHEST`** con waitable timer ad alta risoluzione e Windows 11 EcoQoS disattivato su `gameinput` e reader PlayStation USB/BT (rumble separato a `8 ms`).
  - **Submission-fence pacing `max_in_flight = 1`** attivo anche sotto DLSS-FG interno + `SetMaximumFrameLatency(2)`, e pesatura `sendprep` ReBAR-aware (`LARP_SEND_AS_PREPARED_MIN_WEIGHT=64`, `900–1.000` split precoci ogni 5 s).
- **Stabilità Sessioni Lunghe &amp; Trim VRAM con Isteresi (`host.rs`, `cardmem.rs`, `mips.rs`):**
  - **Riserva calda chunk scratch `SPARE`** (`(cap / 4).max(8 MiB)`, età minima `1.000 ms`) sopra `target_mb`: azzera i cicli distruttivi `CreateCommittedResource`/`Release` WDDM che causavano cali dopo il minuto 14.
  - **Trim proporzionale con isteresi su `kept_limit`** (`64 MiB` di pavimento caldo sotto `< 256 MiB` di sforamento; `0` solo a `>= 256 MiB`) + rilascio whole-heap `drop_by_heap` su `limit == 0`, abbinato al budget streaming 12 GB calibrato a **`4200 MB`** (`~8,8–9,5 GB` VRAM stabili dopo ore di gioco).
- **Motore Multi-Core, Grafica PC 16x AF &amp; Launcher 2.0 (`Pack 24` incluso):**
  - Coda hardware **`D3D12_COMMAND_LIST_TYPE_COMPUTE`** (`LARP_ASYNC_COMPUTE=1`) + taglio **`sends_boundary`** (`LARP_ASYNC_DEP_SCHED=1`), **`LARP_BARRIER_MERGE=1`** + **`LARP_TRANSITION_RUNS=1`**, **`subrender_order`** longest-first 8T (`LARP_RECORD_ORDER=1`), **`list/thin`** 16-shard 4-worker (`LARP_DEFER_LISTS=1`) + `sendprep` in `LARP_SUBMIT_AHEAD`, **`heapfeed`** 256-stripe `align(64)` + singola `_mm_sfence` + skip `cards_own`, decoder **`BC7 SSE2 + BMI2 PEXT`** (`LARP_BCPACK_BC7`), **`16x` PC Anisotropic Filtering** (`LARP_ANISOTROPY=16`), **`Auto-Soft` DLSS Mip-Bias** (`LARP_MIP_BIAS=auto-soft`), **`rr/gbuffer.rs`** zero-alloc + `LARP_RR_PREWARM_SR`, **`gi_ultra.rs`**, **`hair.rs`**, **`audio_mix_unlock`**, blocklist `RETIRED_REPLACEMENTS`, `drivercache` $O(\log N)$ e **Fluid Port Launcher 2.0 "Liquid-Glass"**.

### Risultati Misurati su Baseline Reale (Run 9 Verificata)
Hardware di test: **NVIDIA RTX 5070 12 GB (Blackwell) + AMD Ryzen 7 5700X (8c/16t) + 32 GB DDR4**, **`2560×1440`**, **`series-x`**, **`texture_detail = full`**, **100% Lossless**:

| Metrica (Sessione Reale Città Densa) | Pre-Pack 24 | **Fluid Port `v0.25.0` (Pack 25)** | Guadagno / Note |
| :--- | :---: | :---: | :--- |
| **Media sostenuta gameplay (11+ min)** | `~22–24 FPS` | **`30,2 – 31,7 FPS` nativi** | Inclusi incroci da `8.395+` draw a `30,6 FPS`; cutscene `30,0 FPS` |
| **Picchi gameplay / DLSS FG 3x** | — | **`33,8 – 44,1 FPS` nativi / `92 – 115+ FPS` FG 3x** | Con DLSS Quality + `Auto-Soft` Mip-Bias + `16x` AF |
| **1440p DLAA nativo (picchi estremi `12.800+` draw)** | `17,0 FPS` | **`22,9 – 23,4 FPS`** | **`+34,7%` FPS nativi**, GPU busy `62–73% → 89–99%` |
| **Latenza &amp; Frame Pacing** | — | **`0` input lag pad · `0` run in ritardo** | Polling `500 Hz` `HIGHEST` + Reflex sleep `4,1–16,6 ms`, `median delta 1,8–5,2 ms` |
| **Scritture in-place ReBAR (`GPU_UPLOAD`)** | — | **`100,00%` `heapfeed` · `99,5%` `objdirect`** | 256 stripe `align(64)` + singola `_mm_sfence` |
| **VRAM a regime (preset 12 GB `4200 MB`)** | — | **`~8,8 – 9,5 GB / 10,8 GB`** | **`~1,3 – 1,8 GB` margine permanente**, zero cali minuto 14+ |

---

## Confronto verificato con `larpcity/larp`

Confronto aggiornato a **`v0.25.0-pack25` (Pack 25)** rispetto a `larpcity/larp` (`upstream/main`, `v1.3.1+`):

| Area / Miglioria | `larpcity/larp` (`main`) | **Fluid Port (Pack 25)** | Note |
| :--- | :---: | :---: | :--- |
| **Motore core, fix NVIDIA `#2811` oggetti neri, SSR `#3251`, `WaitOnAddress` `#4477`/`#5602`, RCAS, `#5573`, `#5646`/`#5629`/`#5559`+`#5616`, sync `v1.3.1` (`#6271`/`#6272`/`#5928`/`#6202`/`#1586`)** | ✅ Incluso | ✅ Incluso | Condiviso con `upstream/main` |
| **Compilatore DXIL GPU Unlock (Pack 25)** — 53 `OptProfile`, auto-`LICM \| HANDLE_HOIST` (guard `<= 96`), `WideLoads`, `sink_and_rematerialize`, Wave32 `WaveAnyTrue` gates, `SUN_TILE_PACK`, 91 replacement `.dxil` verificati | ❌ | ✅ Esclusivo | 100% bit-exact lossless (`Cache: FULL` una tantum) |
| **Zero Input Lag &amp; NVIDIA Reflex 2 Frame Warp (Pack 25)** — `framewarp.rs` NGX Feature 15 (`LARP_FRAME_WARP`), `500 Hz` `HIGHEST` gamepad polling, pacing `max_in_flight = 1` anche con DLSS-FG, `sendprep` ReBAR `min_weight = 64` | ❌ | ✅ Esclusivo | Zero input lag sul pad anche a 99% GPU |
| **Async Compute + Multi-Core Engine (Pack 24–25)** — coda hardware `COMPUTE` + `sends_boundary`, `LARP_BARRIER_MERGE` + `LARP_TRANSITION_RUNS`, `subrender_order` longest-first 8T, `list/thin` 16-shard 4-worker (`LARP_DEFER_LISTS=1`), sharding 64-bucket `subrender.rs` | ❌ | ✅ Esclusivo | `30,2–31,7 FPS` sostenuti / `+34,7%` DLAA su 12.800+ draw |
| **Grafica PC Oltre Console 100% Lossless** — `16x` PC Anisotropic (`LARP_ANISOTROPY=16`), `Auto-Soft` Mip-Bias (`LARP_MIP_BIAS`), `rr/gbuffer.rs` zero-alloc + `LARP_RR_PREWARM_SR`, `gi_ultra.rs`, `hair.rs`, blocklist `RETIRED_REPLACEMENTS` | ❌ | ✅ Esclusivo | Zero costo FPS |
| **VRAM Sessioni Lunghe 8–24 GB &amp; ReBAR** — `SPARE` hot floor + trim proporzionale con isteresi (`64 MiB` / `256 MiB`) + `drop_by_heap`, `4200 MB` 12 GB preset, `heapfeed` 256-stripe `align(64)`, `Placed RT/DS`, 5-pool D3D12MA, `drivercache` $O(\log N)$ | ❌ | ✅ Esclusivo | `~8,8–9,5 GB / 10,8 GB` stabili dopo ore |
| **Launcher Desktop Liquid-Glass 2.0 (`tools/fluid-launcher/`)** — Rust + WebView2, cornice DWM Win11, Hero Stage + 4 tile live, selettore Reflex 2, Controllo PC 11 check (ReBAR Vulkan + `nvngx_latewarp.dll` + RTSS), `nv-profile` UAC 1-Click, `</>`, IT/EN | ❌ | ✅ Esclusivo | Zero Node.js; lascia F10 100% libero |
| **Moduli nativi C/C++ &amp; Dual-SIMD** — C **`libdeflate 1.26`**, C **`libopus`** statico, **isolatore crash PSO C SEH**, **BC7 Dual-SIMD** (`AVX2 rANS` + `SSE2/BMI2 PEXT`), Fat LTO + `x86-64-v3` + `/arch:AVX2` | ❌ *(Rust `zlib-rs` / `opus-pure`, `lto="thin"`, BC7 scalare)* | ✅ Esclusivo | Drop-in 100% lossless |

---

## Dettaglio delle ottimizzazioni

Hardware di riferimento: **NVIDIA GeForce RTX 5070 12 GB (Blackwell)**, **AMD Ryzen 7 5700X (8c/16t, singolo CCD)**, **32 GB DDR4**, Resizable BAR (`GPU_UPLOAD`), monitor **2560×1440 164 Hz VRR**.

### 1. NVIDIA Blackwell (RTX 5070 12 GB), Compilatore Shader Pack 25 &amp; Qualità Visiva PC
- **Compilatore DXIL Pack 25 (`Cache: FULL`, 100% bit-exact):** 53 profili `OptProfile` (`LARP_SHADER_PROFILES`), auto-`LICM | HANDLE_HOIST` + `sink_and_rematerialize` con guardia di liveness `<= 96` (`LARP_AUTO_OPT_PROFILE`), `WideLoads` vector widening (`LARP_ABI_WIDE_LOADS`), fast-skip NVIDIA Wave32 `WaveAnyTrue` (`LARP_LIGHTING_GATES` / `LARP_WAVE_FAST_SKIP`), `SUN_TILE_PACK` (`LARP_SUN_TILE_PACK`) e **91 replacement shader `.dxil` verificati**.
- **Qualità PC oltre console (`Cache: NONE`, zero costo FPS):** `LARP_ANISOTROPY=16` porta il filtro anisotropico dei sampler dinamici a `16x` sulle GPU discrete (`>= 6 GiB`), `LARP_MIP_BIAS=auto-soft` applica l'offset LOD ottimale per DLSS/FSR (`0.0` in DLAA nativo, `-0.585` in Quality, `-1.0` in Performance), `rr/gbuffer.rs` abilita il fast-path zero-alloc per **DLSS 4 Ray Reconstruction** (`LARP_RR_PREWARM_SR=1`), mentre `gi_ultra.rs` (`LARP_GI_ULTRA_FIX=1`) e `hair.rs` (`LARP_HAIR_TILE_SHADOWS=1`) risolvono div-by-zero GI Ultra e ombre capelli a runtime.
- **Fix definitivo oggetti/facce neri su NVIDIA (`#2811`), SSR (`#3251`) &amp; RTX 50 Blackwell (`#6164`/`#4426`/`#2998`):** aggira alla radice il bug driver `cbufferLoadLegacy` (`USER_ZERO`), elimina i blocchi SSR 4×4 e i quadrati solari lampeggianti `#4602` su RTX 50, con `LARP_F16_NATIVE`, `LARP_F16_SHORT`, `LARP_MESH_DYNAMIC_COUNTS`, `#5449` Wave32 4×32 mesh folding, `#5603` ombre solari strutturate `-O3` (`40,7 KB`) e blocklist `RETIRED_REPLACEMENTS`.
- **VRAM 12 GB stabile in sessioni lunghe:** riserva calda chunk `SPARE` sopra `target_mb`, trim proporzionale con isteresi su `kept_limit` (`64 MiB` / `256 MiB`) + `drop_by_heap` whole-heap, `Placed RT/DS` default ON su `<= 12 GiB`, 5-pool D3D12MA `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, priorità WDDM a livelli, fix VRAM su switch live `F10` e preset 12 GB calibrato a **`4200 MB`**.

### 2. CPU (Ryzen 7 5700X 8c/16t), Async Compute, 500 Hz Input &amp; Reflex 2 Frame Warp
- **NVIDIA Reflex 2 Frame Warp (`framewarp.rs`) &amp; 500 Hz Gamepad Polling:** integrazione NGX Feature 15 (`LARP_FRAME_WARP=1` / `LARP_FRAME_WARP_WITH_FG=1`) con watermark sub-frame `500 Hz` pad/mouse, orbita 3ª persona e deadband `0,08°/0,03°`; polling gamepad a **`500 Hz` (`2 ms`) `THREAD_PRIORITY_HIGHEST`** (EcoQoS off) e submission-fence pacing `max_in_flight = 1` anche con DLSS-FG interno.
- **Coda hardware Async Compute &amp; Barriere:** `LARP_ASYNC_COMPUTE=1` + `LARP_ASYNC_DEP_SCHED=1` (`sends_boundary`), `LARP_BARRIER_MERGE=1` + `LARP_TRANSITION_RUNS=1` e `sendprep` ReBAR-aware (`LARP_SEND_AS_PREPARED_MIN_WEIGHT=64`).
- **Thin Command-Lists &amp; Longest-First Recording:** **`LARP_DEFER_LISTS=1`** (`list/thin.rs` 16-shard 4-worker) + **`LARP_RECORD_ORDER=1`** (*longest-first* 8T) + `sendprep` fuso in `LARP_SUBMIT_AHEAD`.
- **Audio fuori dai thread del gioco (`#3858` + `audio_mix_unlock`):** C `libopus` statico + DSP C AVX2/FMA su worker dedicati, XMA parallelo MMCSS `"Pro Audio"`, `LARP_AUDIO_LOCK=1` e patch retail `audio_mix_unlock`.
- **Hot-path &amp; Streaming Dual-SIMD:** persistent `direct_table`, `heapfeed.rs` 256-stripe `align(64)` + singola `_mm_sfence`, 64-bucket `subrender.rs` + `VIEW_CACHE` + TEB GPR, 16.384 descriptor lock, `SubmitPool` 3-worker, **BC7 Dual-SIMD** (`AVX2 rANS` + `SSE2/BMI2 PEXT`), C `libdeflate 1.26` + `inflate_cache` 256 MiB, `LARP_BG_ECORES`, `LARP_ZERO_LOOPS`, `drivercache` $O(\log N)$ e commit guard `min(ullAvailPhys, ullAvailPageFile)`.

### 3. Input, Risoluzione &amp; Interfaccia
- **Risoluzione nativa 1440p (e ultrawide `3440x1440` / `5120x1440`):** auto-patch del pool UI, area filter esatto (`LARP_PLANE_FILTER`) e rimozione cap rotazione camera (`#3362`).
- **Mouse &amp; tastiera nativi** (Raw Input su thread dedicato `LARP_MOUSE_RAW_THREAD=1`, telecamera diretta, mappa mondo) + **DualSense/DS4 nativi** (`500 Hz` `HIGHEST`, grilletti adattivi, lightbar, haptics USB).
- **Menu `F10` e pannello `F9` completamente in italiano** (`locales/it.json`, `#2224`/`#6309`).

---

<details>
<summary><strong>📜 Cronologia tecnica completa Pack 7B+ → Pack 23 (clicca per espandere)</strong></summary>

<br>

Tutti i pack seguenti rispettano la politica **100% lossless** (nessun `FAST_FP`, nessun taglio lossy su HLSL/LOD/RT) e sono verificati su Windows dalla suite completa workspace + launcher (**0 falliti, 0 warning**) e da `cargo xtask policy`. I Pack **8–13B, 15, 16, 17/17.1, 19, 21A/21B, 21.1 e 22** sono **`Cache: NONE`**; **Pack 14, 18, 20, 20.1 e 23** raggruppano i lotti shader Blackwell bit-exact (`Cache: FULL`).

- **Pack 7B+** (`e04ab7df`, `61a950a9`):
  - *Shader Wave32 Blackwell &amp; cache hygiene:* `#4059` pre-pass SSR WaveWide, `#3832` cube `_cl`, `#3586` clamp `TMin` su rayquery, Darner `#849` negated LDS atomic, `#3883` + `#3656` float phi e SM 6.2 FP16 nativo, `#3887` guarded branch facts, `#3505` elisione masked select, `#3908` Wave32 `wave_base`, `#432` + `ffc5094a` fix ombre tiled (parked-pair webs), `#4293` guard codici scalari VALU `>= 128`, chiavi cache scoped (`#3099`/`#3683`/`#3875`/`#3755`).
  - *GPU/CPU &amp; DLSS-FG:* `#4136` `Picked::same`, `#2839` `HeapPassWalk`, `#3072` `SlotTable`, `#2950` `Lasts`/`BuiltPool`/`SPARE_STATES` (drop non bloccante), `#4434` deduplicazione compilazioni grafica in `Queue::pop`, `#4179` controllo `D3D12_FORMAT_SUPPORT1_BUFFER`/typed UAV, `#4418`/`#4420` trasformazioni camera Streamline (risolve il flicker paraurti/ruote `#3838`).
- **Pack 8** (`c27fc46a`, `e64c60a3` — **`Cache: NONE`**):
  - `LARP_RT_FAST_TRACE` (`PREFER_FAST_TRACE` su TLAS e BLAS statiche), prenotazione VRAM OS 12 GB `LARP_CARD_RESERVE` (`IDXGIAdapter3::SetVideoMemoryReservation`) + `LARP_CARD_TRIM` (svuota la cache mip se la VRAM supera il target).
  - Opt-out **Windows 11 EcoQoS** + priorità `normal` dei worker durante bulk compile (`LARP_PIPELINE_HOLD_PRIORITY=normal`, `below` in gameplay), isteresi priorità blob-writer Neo + flush d'uscita a 90 s (`LARP_NEO_BLOB_FLUSH_S`).
  - XMA `PacketCursor` $O(1)$ (`#3828`), trimmer working-set NVIDIA DXCache `.nvph` (`LARP_DRIVER_CACHE_TRIM`), build release con **Fat LTO** (`lto = "fat"`, `codegen-units = 1`).
- **Pack 8B** (`55bb621f`, `a288e92c` — **`Cache: NONE`**):
  - Codegen **`x86-64-v3` + `/arch:AVX2`** su crate Rust e shim C++ (`D3D12MA`), `#4912` XMA `f32` carry + thread audio **MMCSS `"Pro Audio"`** (`LARP_AUDIO_PRIORITY`) + `LARP_AUDIO_LOCK` attivo di default.
  - Retry DirectStorage su `os error 32` + `#3292` + `#4014`, sicurezza null/overflow `xgameui` (`#3307`), Neo `0001-pipelines-ahead` (`LARP_NEO_PIPELINES_AHEAD=1` opt-in).
  - `#3986` incremental stage sweep fuori dal submit lock, `#4178` + `#4726` `Picks` span cache + monotonic gate + `Shadow::whole_due`, scaling reaper/spare, e default **ON** per `LARP_DESCRIPTOR_STRIPES=2` (16.384 lock), `LARP_COALESCE_SENDS`, `LARP_TEXTURE_AT_CACHE` e `LARP_KEEP_WORLD_LOAD`.
- **Pack 9** (`d7f63125`, `93aab77b`, `8d4654d2` — **`Cache: NONE`**):
  - `RangeFilter` **Bloom lock-free a 256 bit** in `descriptor/stage.rs`, **MXCSR FTZ+DAZ** sui thread del titolo (`LARP_DENORMALS`) + `LARP_PRIORITY_BOOST`, **32-way `RECORDING_SHARDS`** (`passes.rs`/`list.rs`), bulk decode in `tablefill.rs`, `peek_host_pipeline()`, `subrender.rs` `VIEW_CACHE` + FxHash.
  - `shadow/cold_skip.rs` (`LARP_COLD_SKIP`: skip $O(1)$ per chunk da 2 MiB non scritti), `barriers.rs` `dedup_globals` / `twin_barrier_actions`.
  - `rt.rs` rimozione in-place `ALLOW_COMPACTION` + `LiveSlab` da 2 MiB (`#1444`), sharpening **AMD FidelityFX RCAS/CAS** zero-copy e HDR-safe (`sharpen.rs` + `dlss.rs`).
- **Pack 10** (`882fff22`, `88ebcce1` — **`Cache: NONE`**):
  - `LARP_WRITEBACK_SKIP`, `#3362` `LARP_TURN_LIMIT` (rimuove il cap di rotazione camera per-frame), `LARP_TEXHEAP_FAST` (cache TLS a 256 entry per `GetResourceAllocationInfo`), `LARP_MESH_WARM` (JIT warming mesh PSO sui compile worker), `LARP_SHORT_SPIN` (opt-in `=1` per coda `250 µs` con waitable timer; da Pack 16 il default è OFF = `1500 µs` per pacing privo di jitter), `LARP_PLANE_FILTER` (area filter esatto 4K→1440p).
  - `LARP_D3D12_BACKGROUND=0` di default, `LARP_FAST_HEAP_PASS` + `LARP_HEAP_HELD_SNAP` (snapshot held CoW $O(1)$ a 64 bucket), `#3092` `LARP_TEX_EARLY`, e fix layout **thick 3D slabs** (`#3845`/`#4123` per nuvole e volumi 3D).
- **Pack 11** (`b7dddaa3`, `049ecdaa` — **`Cache: NONE`**):
  - `LARP_TEXHEAP_PACK`: 5 pool D3D12MA segregati per taglia con blocchi compatti **8/16/32 MiB** su GPU `<= 12 GB` + algoritmo TLSF `MIN_MEMORY`.
  - `LARP_KEPT_BY_HEAP`: eviction prioritaria per intero **`ID3D12Heap`** sotto pressione VRAM (`mips.rs` + `shim.cpp`) per restituire subito memoria al sistema/WDDM.
  - `LARP_SEND_AS_PREPARED` lock-order-safe (`host/sendprep.rs`: divide le submission grandi in gruppi indipendenti per sovrapporre CPU/GPU), `LARP_UPLOAD_TRIM` e `LARP_SNAPSHOT_POOL_CAP` (tetto **64 MiB** sui pool snapshot/staging).
- **Pack 12 — Wave 1 &amp; Wave 2 C/C++ (`Cache: NONE`, 100% lossless):**
  - *DLSS, Streamline FG &amp; Ray Tracing:* `#5174` fallback su rifiuto feature NGX (evita schermo nero su RTX 5070), maschera reattiva/trasparenza DLSS (`LARP_WATER_MASK`) e coerenza esposizione (`LARP_DLSS_AUTO_EXPOSURE`), `#4409` + `#5193` Streamline `state.kept` via `host::retire` e `aspect_viewport`, `#5484` barriere pre-copy UAV + `#5464` validazione `PERFORM_UPDATE` e barriere overlap in `rt.rs`.
  - *VRAM 12 GB, Residency, Pager &amp; Alias:* `#4650` + `#4684` priorità WDDM su alias pool (`LARP_RESIDENCY_ALIAS_POOL`) e auto-repromotion post-pressione (`LARP_RESIDENCY_REPROMOTE`), `#4573` placed RT/DS opt-in (`LARP_COMMITTED_RT_PLACED_TEST=1`), `#5400` `CreateHeap` fuori dal lock `SLABS` + `uploaded_copy <= 1 MiB` in `ownedslab`, `#4620` + `trim_idle_card_spare()` su heap `Kind::Card` inattivi, `#3746` backoff `Condvar` su `stream_budget` (`LARP_PAGER_BACKOFF`) + ritenzione arena `256 MiB` (`LARP_ARENA_KEEP`) + overflow guard `#2434`, `LARP_ALIAS_DIRECT` (copy GPU-to-GPU diretto per texture aliased stessa famiglia typeless), `#4585` VA alias pool `2 GiB → ~4 GiB`.
  - *GPU Core, Descriptors, Pipeline, Mips &amp; Shadow:* `#5466` fix unlock read-lock in `wcheap.rs`, `#5145` + `#4831` null-clearing descrittori ritirati e retirement immediato compatibile con `RangeFilter`, `#4283` guard frame obsoleti su `LARP_PIPELINE_WAIT_MS`, `#3431` 27 static sampler append-only, `#4448` + `#5399` + `#4404` + `#4914` memcpy mip fuori mutex, `slots_showing_batch`, barriere `mips_send` a onde e tier scratch `1 MiB`, `#5470` drop `Arc<Shadow>` fuori da `BUFFERS.write()`, `_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR` su build D3D12MA MSVC.
  - *HLE, Hook, NV-Profile &amp; Stabilità:* `#5461` + `#5356` ritenzione COM `IDStorageFile` e guard `10 GiB` spazio disco su cache decode, `#5264` protezione manifest `xgamesave`, `#5132` sanitizzazione `NaN`/`Inf` in DSP convolution, `#4477` detour `WaitOnAddress` su fence retail `+0x4FB0AD0` (`LARP_OPT_FENCE_WAIT`), `#4313` + `#4660` query profilo effective-path e isolamento/cap DXCache NVIDIA (`nv-profile --isolate-dxcache --dxcache-mb`).
  - *Wave 2 — Moduli nativi C/C++ ad alto ROI:* DirectStorage `zlib` migrato a **C `libdeflate 1.26`** (`LARP_ZLIB_BACKEND=rs` per fallback `zlib-rs`), estensioni C++17 a `d3d12ma/shim.cpp` (priorità WDDM `HIGH` sul pool RT/DS + `HeapTable` lock-free atomica senza `SRWLOCK`/`unordered_map` su hot path + repromotion RT/DS), e **isolatore C SEH nativo (`d3d12ma/seh.c`, `LARP_PIPELINE_SEH`)** che intercetta crash hardware `nvgpucomp64`/`amdxc64` durante `Create*PipelineState` registrando la chiave in `warm-bad.txt`.
  - *Launcher standalone (`tools/fluid-launcher/`):* dashboard grafica dark in Rust + Windows WebView2 (bilingue IT/EN) con preset RTX 5070, configuratore `LARP_*`, gestione `nv-profile` 1-click UAC, backup salvataggi e console live.
- **Pack 12B (`Cache: NONE`, 100% lossless — Stabilità GPU/HLE/Loader + C `libopus`):**
  - *GPU Core, RT &amp; Descriptors:* `#5507` ordinamento cross-queue grafica ↔ async-compute RT in `Touch::meet()`, `#5522` slack +4 KiB su buffer SRV/UAV tipizzati (risolve blocchi quadrati di nebbia/nuvole in cielo), `#5488` ownership `ID3D12Resource` dentro `Shifts` contro UAF su `HostHeap` drop, `#5504` `HeapPass` che pubblica il frame stamp solo dopo refresh/aggiornamenti buffer, `ReVIctory#462` fix `is_texture_view` su viste null/buffer/RTAS, `#5538` seqlock `WindowSlot` Acquire/Release su `streamed::WINDOWS`.
  - *Audio C `libopus`, HLE, Input &amp; Loader:* decodifica APU Opus migrata da `opus-pure` a **C `libopus` statico** (`opusic-sys 0.7.9`, AVX2+SSE4.1 SIMD, zero DLL esterne), `#5534` `Arc<Backing>` + `HeapSlice` bounds-checked contro UAF `ApuFree`, `#5490` ritenzione `Arc<Queue>` e `CompletionRoutine` in `xasync::complete_call`, `#5543` `end_other_threads` heap-free e loader-lock-free in chiusura, `MiniXS#563` keepalive `ES_DISPLAY_REQUIRED` su input gamepad (anti-black-screen su lunghe sessioni pad), `MiniXS#557` guard sentinel `0xFFFFFDEADBEEF` in `XMemFree`, `#5524` trigger LMB/RMB attivi in ruota radiale alla guida.
- **Pack 13 (`Cache: NONE`, 100% lossless — CPU Prepare/Recording + VRAM 12 GB &amp; RAM + Blackwell Barriers):**
  - *CPU Prepare &amp; Recording (Ryzen 7 5700X):* fast-path lock-free Acquire in `HostHeap::make_from` su draw slot invariati, `sendprep::execute` sposta `plan(lists)` fuori dal submit lock + TLS `HAS_PLANNED` in `host.rs`, `#5071` skip slot `heappass` non toccati su buffer GPU-taken, fast-path puro GPR (TEB TLS cache) in `subrender.rs` `larp_track_cell` senza save/restore XMM sugli hit, `owned_upload_bufobj_written` (`S_OBJECTS`) disaccoppiato dal mutex globale `OWNED_SENDS` con diff AVX2 8×32 B + `Shadow::has_pending` lock-free, copie WC AVX2 unrolled (`vmovdqu` + `vzeroupper` su uscita normale e SEH fault) in `safecopy.rs`, fast-path lock-free `HostTexture::fast_layout` (`AtomicU32`) e `mips::KEPT_BYTES`/`KEPT_COUNT`.
  - *VRAM 12 GB, RAM &amp; Blackwell DCC/HTILE:* `cardmem::SHARE_UNDER` alzato a `12 GiB` (`LARP_SHARE_POOL`, recupera ~700–1.400 MiB VRAM su RTX 12 GB) + `Priority::Critical` (`HIGH`) su tutti gli alias-pool heap, `#5100` `LARP_CARD_HEAP_MB` (default `64 MiB` su `<= 12 GiB`), idle-slab time-trim su `ownedslab.rs` + routing upload `1–16 MiB` su `Kind::Card`, cap `MAX_IDLE_ARENAS` per shard `heapfeed`/`OWNED_SENDS` con `trim_uploads` fuori lock (+150–350 MiB RAM/shared), `#5502` preservazione `LAYOUT_SHADER_RESOURCE` (DCC/HTILE Blackwell intatti) + `#5501` barriere Enhanced Texture scoped per twin `depth_and_unordered` + verifica `PREFER_FAST_TRACE` su BLAS statiche e rehydrated.
- **Pack 13B (`Cache: NONE`, 100% lossless — Audit `play.log` + Gemme da `larpcity-neo`):**
  - *Fix CPU/RAM dal log reale:* `drivercache.rs` riconosce ora anche i file `.nvph` della DXCache isolata (`\nv-dxcache\` e `\dxcache\`, liberando davvero il working set RAM); `host/sendprep.rs` aggiunge un pre-check `weight_below_min` lock-free e zero-alloc prima di `LINE.lock()`/clone/`Summary`, elimina il doppio `has_duplicates` (stack path `<= 16` liste) e sposta la ri-verifica diagnostica di `sent()` dietro `debug_assertions`/`diagnostics` (elimina `0,85–1,54 ms/frame` sprecati in CPU).
  - *Gemme lossless da `larpcity-neo`:* `#3751` `LARP_OPT_RECORD_PRIORITY` (default ON su CPU `<= 16` thread come Ryzen 7 5700X, alza gli 8 thread di recording a `THREAD_PRIORITY_HIGHEST` evitando starvation dai 14 job thread del titolo: `-2,3` a `-3,6 ms/frame`), `#4097` `LARP_STREAM_SMALL_RESERVE` (`+128 MiB` riservati sopra `--stream-budget` per piccole allocazioni `<= 256 KiB` UI/mappa/thumbnail), e `Neo 0006` variabili runtime-only del launcher escluse dall'identità di `pipeline/manifest.rs` (niente più invalidazione del warm manifest cambiando flag del launcher).
- **Pack 14 (`Cache: FULL SHADER REBUILD` — 100% bit-exact lossless — DLAA Blackwell Boost + Stabilità CPU/GPU):**
  - *Stabilità CPU/GPU &amp; taglia-stutter:* `#5602` alza il timeout di sicurezza `WaitOnAddress` in `fence_wait_detour` da `1 ms` a `25 ms` (−99,7% wakeup kernel spuri durante frame GPU-bound), `#5573` `ID3D12CommandAllocator` affini al thread tramite `Home` per-thread (elimina la contesa globale su `FREE` tra gli 8 thread di recording e taglia la `p99` worst-case), `#5591` bilanciamento write-lock `wcheap`, `#5576` clamp range subresource twin copy, `#5561` registrazione `CARDED` prima di pubblicare `entry.shadow`, `#5557` saturazione bound subresource `HostTexture::stated`, `#5556` guard zero-length/overflow + Acquire/Release in `tablefill`, `#5567` guard branch interni in `larp-loader::replay`, `#5577` rifiuto campioni carry XMA non-finiti.
  - *Ombre solari Blackwell `-O3` (`#5603`):* `191ecaed66eea3b1.compute.dxil` (`CS_ShadowRenderTiledCascades`) ricompilato da HLSL strutturato bit-exact (`173.496 B` → **`40.712 B`**, `5.182` → `269` SSA PHI) con soglia `STRUCTURED_O3_MAX_BYTES = 80_000` in `shader_replace.rs` così Blackwell `616–620` usa direttamente `-O3` senza `ptxas` OOM.
  - *Lotto Shader Bit-Exact Lossless per RTX 5070 Blackwell:* `#5449` Wave32 4×32 mesh shader folding (raggruppa i mesh shader 64–128 lane indipendenti in 1 sola wave da 32), `#5513` compute `UAVMemoryFence` solo sulle barriere che attraversano scritture UAV, `#5514` fold catene `v_div_scale/fmas/fixup` in IEEE `fdiv`, `#5515` `norm_quotient` bit-exact a 2 op (snellisce ~9.746 shader), `#5516` `Ubfe`/`Ibfe` DXIL nativi, `#5517` elisione straddle load `buffer_load_ushort` quando l'offset non è `3 mod 4`, `#5518` hoist `URem` fault-ring nel ramo freddo, `#5519` `v_cmp_class` a maschera costante + narrowing 24-bit `v_mul/mad_*24`, `#4550` subnormal inline ray extent su Blackwell, `#5604` fix `pairs.rs` (ballot condizionale + `WAVE_READ_AT` mod 64), `#5601` filtro wave-wide `CascadesAlphaCB` su NVIDIA, `#5531` `LARP_LDS_MEET_ALL` opt-in contro eventuale glow RT in zone scure.
  - *Launcher (`tools/fluid-launcher/`):* promosso `LARP_COMMITTED_RT_PLACED_TEST=1` (`Placed RT/DS`, −1 GB VRAM confermato in DLAA) di default nel preset 12 GB e aggiunti i toggle UI per **`LARP_CARD_TIMES`** (profilazione tempi GPU per-pass/cross-queue) e **`LARP_LDS_MEET_ALL`**.
- **Pack 15 (`Cache: NONE`, 100% lossless — Dense-City CPU, FG Pacing &amp; Compatibilità Universale NVIDIA/AMD/Intel):**
  - *Dense-City CPU Recording &amp; Submission (`crates/larp-gpu`):* **`#5664`** separa `CLAIMED` (`fetch_max`) da `COMPLETED` in `HeapPass::begin` (elimina lo stallo 7-thread `WHOLE_PASS` da 2–3 ms/frame introdotto da `#5504`), **`#4212`** `TableSlab` scratch bump-pointer 64 KiB in `State::place`, **`#2891`** `Built::rebuild_entries` single-pass in `stand_inner`, **`#4241`** `TexReadCache` + `HostList::uses_shader_read_batch`, **`#4234`** `HostList::keep_batch` + `pso_unk`/`root_unk` pre-cast, **`#4910`** log descrittori 256K (`MET_LOOK = 4096`), **`#5646`** `card_dirty`/`watch` lock-free + scratch TLS, e 7 ottimizzazioni CPU lossless da `vodka` (`VertexView`/`IndexView` dedup, `CAST_USE_DIRTY` TLS guard, skip `upload_view` vuoto, `root_uav` memo, `all_in_target`, `descriptor/stage.rs` fast-path + splitmix inline).
  - *Frame Generation, HLE, Intel `insertq` &amp; Stabilità:* **`#5629`** pacer `LARP_FG_MIDFRAME` per DLSS FG 2x (sincronizzato sui draw tardi in `host.rs`), recovery automatico FG post Alt-Tab e cooldown 15 s su mappa/pausa (`slfg.rs`), **`#5559`+`#5616`** thunk SSE2 nativo `insertq` per CPU Intel AVX2 (costo zero su AMD Ryzen SSE4a), `#5614` override visibili in F10, `#5632` relaunch quoting, `#5635` null guard `analytics_info`, `#5594` protezione cicli symlink `xpackage`, `#5663` aritmetica checked su reloc/TLS loader, RAII `SetThreadExecutionState` anti-sleep durante cutscene (`run.rs`) e clamp pulito `LARP_SUBRENDER_WORKERS`.
  - *Launcher universale (`tools/fluid-launcher/`):* preset per fascia VRAM (**`NVIDIA 8 GB`**, **`NVIDIA 12 GB Lossless`** default calibrato su RTX 5070 12 GB + Ryzen 7 5700X, **`NVIDIA 16–24 GB Ultra`**, **`Sicuro / Diagnostico`**) con piena retrocompatibilità per `rtx5070_lossless`, e **Controllo PC** con auto-raccomandazione preset + `nv-profile` (`1024`/`2048 MiB`), rilevamento RTX 20/30 (FSR FG/MVFG) e CPU AMD/Intel.
- **Pack 16 (`a9f23d1e` — `Cache: NONE`, 100% lossless — Kernel C/AVX2 &amp; Frame Pacing):**
  - Kernel nativi C/AVX2 per GPU/DSP/detile, allineamento pacing frame-rate da Darner/Vodka `v0.5.1` (`LARP_SHORT_SPIN` riportato a default OFF = **`1500 µs`** spin tail per assorbire l'overshoot del timer Windows sotto carico; `=1` opt-in per `250 µs`), cap FPS stabilizzati e aggiunta `SECURITY.md`.
- **Pack 17 (`fb4ec2bb`) &amp; Pack 17.1 (`84aa3181` — `Cache: NONE`, 100% lossless — Compute Detiling, Tiled Alias Pool &amp; `GPU_UPLOAD` Direct):**
  - **`#5479`** detiling mip su GPU compute, **`#5693`** tiled alias pool riservato, **`#5707`/`#5696`** scritture dirette su heap `GPU_UPLOAD` (Resizable BAR) estese in **Pack 17.1** con **256 lock per-stripe** eliminando la contesa su `FEED.lock`.
  - **`#5697`** present asincrono e pacing DLSS-FG, **`#5408`/`#5409`** riduzioni CPU su list/barrier/pool, **`#5706`** submit-ahead, e kernel C AVX2 `met_in_slice`.
- **Pack 18 (`55dfd057` — `Cache: FULL` — Blackwell GPU Unlock):**
  - **`#5477`** root signature unificate, **`#5478`** packing degli shift su `t252`, **`#5475`** compilazione DXC FP16 nativa su Blackwell.
- **Pack 19 (`5dcbc7a1` — `Cache: NONE`, 100% lossless — City Streaming CPU Unlock):**
  - **`#5698`**, **`#5717`**, **`#5673`**, **`#5668`**, compattazione RT, COM pinning senza `AddRef`/`Release` ridondanti sul hot-path, e fast-path `byte_views`.
- **Pack 20 (`8745ee38`) &amp; Pack 20.1 (`e7a4a0e8`, `48f7ef25` — `Cache: FULL` — Blackwell Mesh32, DLSS RR &amp; Fix Visivi):**
  - *Pack 20:* **`#5510`** Blackwell `mesh32` + `f16-short`, **`#5531`** fix RT notturno via `SWITCHES`, **`#5513`** supporto **DLSS Ray Reconstruction (RR)**, e pacchetto GPU barriere/BVH/shadow (`#1485`, `#4011`, `#5521`, `#5522`, `#5525`, `#5585`).
  - *Pack 20.1:* **`#1816`** fix halo su acqua/bordi, **`#3260`/`#3261`** fix shader trucco/specchi, **`#239`** guardia RAM in compilazione su sistemi 32 GB, fix upstream `#1025`/`#2268`/`#2676`/`#3035`/`#3328`/`#3372` + DirectStorage `#185`, e ripristino compatibilità NGX DLSS SR/RR su `Ultra Quality (0.77)` (`48f7ef25`).
- **Pack 21A &amp; Pack 21B (`Cache: NONE`, 100% lossless — Stutter Elimination, 12 GB VRAM/32 GB Commit &amp; CPU Hot-Path):**
  - *Pack 21A (VRAM 12 GB &amp; Submit Stutter):* **`LARP_COMMITTED_RT_PLACED_TEST`** (`Placed RT/DS`) promosso a **default ON su GPU `<= 12 GiB`** (`resource.rs`, override via `=0`/`=1`); in `d3d12ma/shim.cpp` routing committed per RT `>= 12 MiB` e fallback cross-pool `NEVER_ALLOCATE | MIN_MEMORY` sui pool texture prima di creare nuovi heap; pressure-gating `make_soon` in `mips.rs` oltre il target VRAM; eliminazione dello stall sincrono `MakeResident` (`20–100 ms`) dal submit thread (`residency.rs`); deferral bounded (`8` frame) degli unmap sparsi 2 Hz quando `COMPUTE` ha voli attivi (`sparse.rs` + `host.rs::has_compute_flights`); pool persistente a 3 worker (`SubmitPool`) in `host.rs` al posto di `std::thread::scope` per `make_ahead`/`send_shared` (elimina stutter `LdrpLoaderLock`/`DLL_THREAD_ATTACH`); buffer scratch TLS con tetto `8 MiB/worker` in `dstorage.rs` (fallback transient oltre `8 MiB`); e avviso non bloccante su RivaTuner / `RTSSHooks64.dll` nel Controllo PC (`tools/fluid-launcher/src/syscheck.rs`).
  - *Pack 21B (CPU Hot-Path, Env Hygiene &amp; Guards):* API condivisa `larp_core::switch::{on,get,default_on,off}` estesa a tutti i parser env (`LARP_D3D12_DRED`, `LARP_GPU_TIMING`, `LARP_RT_WHOLE`, `LARP_PIX`, `LARP_CAPTURE`, ecc., risolvendo i bug `.is_some()`/`.is_none()`); headroom RAM Windows basato su `min(ullAvailPhys, ullAvailPageFile)` (`host.rs`) per rilasciare gli shadow idle prima di `STATUS_COMMITMENT_LIMIT` su 32 GB RAM; `host/sendprep.rs` zero-alloc (`for_each_host_list` + scratch TLS + `Instant::now()` gated su `LARP_CARD_TIMES`); `list::recycle` con stack bitset e skip `draw::State::clear()` sugli stati puliti (`#4219`); `targets_viewed`/`probe_view_words` su stack e `byte_views` fast-path (`draw.rs`); seqlock record `STRIPE` esteso da `64` a `1024` (`descriptor.rs`); `try_lock` migliorato in `shadow/objdirect.rs`; `RefusalBackoff` in `pager.rs` con epoch budget/slot separati (`#5963` + `#4097`); e guardia Blackwell `616–620` generalizzata per DXIL flat `-O3` oversized con sidecar `nvidia-od/` (`shader_replace.rs`).
- **Pack 21.1 (`Cache: NONE`, 100% lossless — Allineamento Launcher, Warm Manifest `RUNTIME_ONLY` &amp; Sync Documentazione):**
  - *Launcher (`tools/fluid-launcher/`):* emissione esplicita di `LARP_COMMITTED_RT_PLACED_TEST=0` quando `Placed RT/DS` è disattivato o in preset `Sicuro / Diagnostico` (coerente col default ON su `<= 12 GiB` di Pack 21A); ripristino `short_spin = false` in tutti i preset (`LARP_SHORT_SPIN=0`, coda `1500 µs` di Pack 16); aggiornamento badge/UI/i18n/README da Pack 15 a Pack 21.1 con nuovi controlli retrocompatibili per **`LARP_RR`** / **`LARP_RR_PRESET`**, **`LARP_HEAP_DIRECT`**, **`LARP_OBJECT_DIRECT`** e **`LARP_SUBMIT_AHEAD`**; +5 unit test launcher (`14/14` verdi).
  - *Runtime &amp; Warm Manifest (`crates/` &amp; `apps/`):* ampliamento completo di `RUNTIME_ONLY` e `RUNTIME_ONLY_PREFIXES` (`+LARP_DS_`, `+LARP_PANEL_`) in `pipeline/manifest.rs` affinché nessun knob runtime Pack 16–21B/launcher invalidi `warm-manifest-v1.bin` (mantenendo nell'identità tutti i `larp_shader::SWITCHES` e i knob shader/PSO/D3D12), migrazione di 36 letture booleane ad-hoc in 33 file a `larp_core::switch` e nuovi test d'identità warm-manifest (`1.320` test verdi).
  - *Documentazione (`docs/` &amp; `README.md`):* aggiornamento completo di `docs/environment-variables.md`, `docs/troubleshooting-and-crashes.md`, `docs/faq.md`, `docs/setup-and-quickstart.md` e `README.md` a tutti i default e comportamenti Pack 16–21.1 (semantica `larp_core::switch`, `LARP_SHORT_SPIN`, `LARP_COMMITTED_RT_PLACED_TEST`, `LARP_BLACKWELL_OD`, guardia commit Windows, avviso RTSS/`RTSSHooks64.dll` e distinzione `RUNTIME_ONLY` vs cache-invalidating).
- **Pack 22 (`ba45deb5` — `Cache: NONE`, 100% lossless — Sync Upstream `v1.3.1`, Fix VODKA/Bad3r/ReVIctory &amp; CLI `tdr`/`--safe`):**
  - *GPU Core, VRAM 12 GB &amp; Alias Pool:* sync upstream **`v1.3.1`** con **`#6271`** (azzeramento texture pooled discarded prima di shader read/write — risolve bordi acqua `#5320` e blocchi focus-view con alias sharing), **`#6272`** (condivisione dinamica alias pool per bisogno su NVIDIA 12–16 GB), **`#3330`** (`host/scopes.rs` split submit scopes), **`#6276`+`#6291`** (drop/zero fuori lock + batch idle shadow release), **`#6285`** (sync deferred rect copies con `pieces`), **`#6286`** (scoping wait PresentX), **`#5930`** (wrap-around free descriptor run); fix race **`#5693`** da **VODKA** (`poolheap::send` segnala `tiles_fence` prima di `small_send`/`texture_send` + valvola di sicurezza `LARP_ALIAS_TILED=0`).
  - *Allocator, Inflate Cache &amp; RT Scratch (`Bad3r/larp` + `ReVIctory`-inspired):* narrowing ricerca TLSF in `D3D12MemAlloc.cpp` + cache L2 condivisa `InfoSlot` a 4.096 slot in `shim.cpp`; crescita single-flight `larp-heaps-ahead` + ritenzione off-thread fino a 3 upload heap inattivi (`384 MiB`, trim automatico sotto `!host_ram_ok()` o `> 75%` shared VRAM); default `LARP_SEND_AS_PREPARED_PARTS = 3` su CPU `> 12` thread (`2` su `<= 12`); cache in-RAM plain-`zlib` a 16 shard (`inflate_cache.rs`, `LARP_INFLATE_CACHE_MB`, default `256 MiB` su `>= 24 GiB` RAM); pool riutilizzabile UAV scratch per rehydrate BLAS (`rt.rs`, onde 4 MiB, max 4 buffer / `32 MiB`) + `#6124`/`#2004`/`#4927`.
  - *Display, FG, HLE, Loader &amp; CLI:* `#6127` clamp render size a 256 tile (fix bordo destro `5120x1440`), `#716` split indirect dispatch in 4 parti, `#5288` render scale con upscaler off, `#2577`/`#6111`/`#3782`/`#1446` FG/Streamline, `#3624` `LARP_FSR_PROXY`/`LARP_FSR_PROXY_UI` opt-in AMD SDR, `LARP_CATALOG_MMAP=1`, `#6267`/`#5914`/`#4371`/`#3056`/`#4955` DirectStorage, `#4991`/`#4581` (`LARP_PATCH_WAITS` patch in-place `monitorx`/`mwaitx` su Intel)/`#4383`/`#6188` (minidump asincrono `LARP_CRASH_DUMP=small|full|0`), `#3890`/`#6003`/`#4329` (`LARP_SMOOTH_STEERING`), `#2767` 1P nativo, `#6203` (`LARP_RECORD_SET_GUARD`), `#6309`/`#2688` i18n (637 chiavi), e nuovi comandi CLI **`larp tdr`** (`#4990`) e **`--safe` / `--safe-strict`** (`#1879`).
- **Pack 23 (`Cache: FULL` — 100% bit-exact lossless — Fix Shader Blackwell/RTX 50, Compiler Perf &amp; Architettura Cache Source-Keyed):**
  - *Fix visivi RTX 50 / Blackwell &amp; Shader Core (`larp-shader` &amp; `shaders/replace/`):* **`#6164`** (`eae3498e` + `b8f3f797` + `view_heap_layout.hlsli` — risolve i quadrati solari lampeggianti `#4602` su RTX 50), **`#4426`** (`rounded_point_samples`), **`#2998`+`#6302`** (`fog_tile_bounds` — bound nebbia atmosferica alla griglia visibile), **`#5912`** (`v_readfirstlane_b32` su EXEC vuoto su RTX 50/Wave32), **`#6294`** (`v_permlane16`/`v_permlanex16` in `console_lanes`), soundness lowering (`#4114`/`#5982`/`#5980`/`#5970`/`#6121`), correttezza ISA (`#2095`/`#1837`/`#4694`/`#4916`/`#3641`/`#5329`/`#3387`/`#5590`/`#2096`/`#3825`), codegen DXIL bit-exact (`#6235`/`#4501`/`#5978`/`#5949`/`#5929`) e velocità traduttore (`#5017`/`#4316`/`#6196`/`#3436`/`#2088`).
  - *Architettura Cache &amp; Resilienza Worker (`larp-gpu`/`larp-pipeline`):* **`#5928`** warm manifest **source-keyed** (hash di tutti i 29 sorgenti pipeline/descriptor + sorgenti/dati `larp-shader` + `LARP_RUSTC_VERSION`/`LARP_BUILD_CONFIG` — invalidazione automatica senza cache stantie), **`#5926`** chiavi traduzione canonicalizzate (`shader_cache::settings_digest()`), **`#6202`** formato `VSH2` con riuso metadati nativi e persistenza background limitata a `32 MiB`, e **`#1586`** recovery panic Rust sui pipeline worker (`catch_translation` / `Pending::catch_make`).
  - *Launcher &amp; Documentazione:* aggiornamento UI/i18n/README del launcher (`tools/fluid-launcher/`, `14/14` test verdi) e documentazione `docs/` completa a Pack 23.

</details>

---

## Limiti noti e stato (`v0.25.0-pack25`)

### Superati
- ~~Oggetti, auto, terreno e facce neri o sfarfallanti su NVIDIA dopo 10–25 min (`#433`/`#1938`)~~ → **risolto alla radice** (`#2811`, senza bisogno di `LARP_SETTLE_AT_PRESENT`).
- ~~Cali di FPS dopo 13–14 minuti di sessione su 12 GB VRAM~~ → **risolto** (riserva calda `SPARE` + trim proporzionale con isteresi su `kept_limit` + `--stream-budget 4200`).
- ~~Input lag sul pad a 99% di carico GPU~~ → **risolto** (polling gamepad `500 Hz` `HIGHEST` + pacing `max_in_flight = 1` anche sotto DLSS-FG + supporto opt-in NVIDIA Reflex 2 Frame Warp).
- ~~Riflessi SSR a quadretti 4×4 e quadrati solari lampeggianti su RTX 50~~ → **risolti** (`#3251`, `#6164`).
- ~~Risoluzione F10 bloccata su `default` (4K) / niente mouse / nitidezza console~~ → **risolto:** `2560x1440` e ultrawide nativi, mouse Raw Input su thread dedicato, DLAA + DLSS 4 Preset K + FG 2x–6x + `16x` Anisotropic + `Auto-Soft` Mip-Bias.

### Limiti noti attuali
- **Sperimentale e specifico per una sola build:** diversi hook (prima persona, telecamera guida, patch `tint` `#553`, `gi_ultra`, `hair`, `audio_mix_unlock`, meteo dinamico `weather.rs`) si attivano solo verificando l'hash esatto della build retail.
- **Ricostruzione cache una tantum (`Cache: FULL` in Pack 25):** al primo avvio di `v0.25.0-pack25` il warm manifest source-keyed ricompila automaticamente la cache shader/pipeline una volta sola (~5–10 minuti con 12 thread); ogni avvio successivo resta intorno ai **~20 secondi**. Non serve cancellare manualmente `cache\`.
- **NVIDIA Shader Heap (impostazione driver):** va mantenuto a **`2048 MiB`** (`bin\larp.exe nv-profile` o 1-Click dal Launcher) per prevenire crash `0x887A0005` Device Lost.
- **NVIDIA Reflex 2 Frame Warp (opzionale):** richiede `nvngx_latewarp.dll` fornita dall'utente/driver in `bin\dlss\` (non inclusa nel repo per policy GPL-3.0). Senza la DLL il modulo resta in standby a costo zero.
- **Salvataggi:** conviene salvare manualmente dal menu e usare il backup 1-click del Launcher sulla cartella `data\`.

---

## Profilo consigliato

Supporta tutte le **NVIDIA RTX (8–24 GB)** e CPU **AMD Ryzen / Intel AVX2** (calibrato e verificato principalmente su **RTX 5070 12 GB Blackwell + Ryzen 7 5700X 8c/16t + 32 GB DDR4**, 100% lossless):

- **Metodo consigliato (1-Click con [Fluid Port Launcher 2.0](tools/fluid-launcher/README.md)):**
  1. Avvia `fluid-launcher.exe`, clicca **Controllo PC** (11 verifiche incl. ReBAR Vulkan e `nvngx_latewarp.dll`) e, se segnalato, **Applica `nv-profile` (UAC)** (`1024 MiB` su 8 GB / **`2048 MiB`** su 12–24 GB + isolamento `DXCache` `#4660`).
  2. Seleziona il preset per la tua GPU (`NVIDIA 8 GB`, **`NVIDIA 12 GB Lossless`** default con **`--stream-budget 4200`**, o `NVIDIA 16–24 GB Ultra`): lascia **100% libero il menu in-game `F10`**, attiva **`16x` Anisotropico + `Auto-Soft` Mip-Bias**, usa **`Placed RT/DS`**, `LARP_DLSS_PRESET=K`, `LARP_OPT_RECORD_PRIORITY=1`, `LARP_STREAM_SMALL_RESERVE=1`, `LARP_SHARE_POOL=1` e l'intero stack **Pack 8–25**.
  3. In gioco dal menu **`F10`** scegli liberamente `resolution = 2560x1440`, `upscaler = dlss`, **`upscaler_mode = native` (DLAA 1:1)** oppure **`ultra quality`** / `quality`, `frame_generation = 2x` o `3x`, `reflex = boost`, `upscaler_sharpening = 0.1–0.3`, `motion_blur = off`.
- **NVIDIA Shader Heap da CLI (alternativa manuale, PowerShell Amministratore):**
  ```powershell
  & "bin\larp.exe" nv-profile --mb 2048 --isolate-dxcache
  ```
- **Switch già attivi di default nel runtime (disattivabili con `=0` / `off` per A/B):**
  - *Pack 25 (`Cache: FULL` shader + `Cache: NONE` runtime):* **`LARP_SHADER_PROFILES`**, **`LARP_AUTO_OPT_PROFILE`**, **`LARP_ABI_WIDE_LOADS`**, **`LARP_LIGHTING_GATES`**, **`LARP_WAVE_FAST_SKIP`**, **`LARP_SUN_TILE_PACK`**, **`LARP_SEND_AS_PREPARED_MIN_WEIGHT=64`**.
  - *Pack 24 (`Cache: NONE`):* **`LARP_ASYNC_COMPUTE`**, **`LARP_ASYNC_DEP_SCHED`**, **`LARP_BARRIER_MERGE`**, **`LARP_TRANSITION_RUNS`**, **`LARP_RECORD_ORDER`**, **`LARP_DEFER_LISTS=1`**, **`LARP_BCPACK_BC7`** (auto Zen 3+/BMI2), **`LARP_ANISOTROPY=16`** (`>= 6 GiB` discrete), **`LARP_MIP_BIAS=auto-soft`**, **`LARP_GI_ULTRA_FIX`**, **`LARP_HAIR_TILE_SHADOWS`**, **`LARP_RR_PREWARM_SR`**, **`LARP_MOUSE_RAW_THREAD`**, **`LARP_SESSION_WATCH`**, **`LARP_ZERO_LOOPS`** (CPU non-`clzero`), **`LARP_BG_ECORES`** (CPU ibride).
  - *Pack 8–23:* `LARP_DIRECT_TABLES`, `LARP_CULL_FIRST`, `LARP_F16_NATIVE`, `LARP_F16_SHORT`, `LARP_MESH_DYNAMIC_COUNTS`, `LARP_BLACKWELL_OD`, `LARP_BYTE_VIEWS`, `LARP_CATALOG_MMAP`, `LARP_ALIAS_TILED`, `LARP_INFLATE_CACHE_MB` (`256` MiB su `>= 24 GiB` RAM), `LARP_PATCH_WAITS`, `LARP_CRASH_DUMP=small`, `LARP_AUDIO_ASYNC`, `LARP_AUDIO_LOCK`, `LARP_AUDIO_PRIORITY`, `LARP_RESIDENCY_PRIORITY`, `LARP_RESIDENCY_ALIAS_POOL`, `LARP_RESIDENCY_REPROMOTE`, `LARP_DESCRIPTOR_STRIPES=2` (16.384 lock), `LARP_COALESCE_SENDS`, `LARP_TEXTURE_AT_CACHE`, `LARP_KEEP_WORLD_LOAD`, `LARP_RT_FAST_TRACE`, `LARP_CARD_RESERVE`, `LARP_CARD_TRIM`, `LARP_DRIVER_CACHE_TRIM`, `LARP_DENORMALS`, `LARP_PRIORITY_BOOST`, `LARP_COLD_SKIP`, `LARP_WRITEBACK_SKIP`, `LARP_TEXHEAP_FAST`, `LARP_MESH_WARM`, `LARP_PLANE_FILTER`, `LARP_FAST_HEAP_PASS`, `LARP_HEAP_HELD_SNAP`, `LARP_TEX_EARLY`, `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, `LARP_SEND_AS_PREPARED`, `LARP_UPLOAD_TRIM`, `LARP_SNAPSHOT_POOL_CAP` (`64` MiB), `LARP_PAGER_BACKOFF`, `LARP_ARENA_KEEP` (`256` MiB), `LARP_ALIAS_DIRECT`, `LARP_OPT_FENCE_WAIT` (`25 ms`), `LARP_PIPELINE_SEH`, `LARP_ZLIB_BACKEND=libdeflate`, `LARP_CARD_HEAP_MB` (`64` MiB su `<= 12 GiB`), `LARP_SHARE_POOL`, `LARP_COMMITTED_RT_PLACED_TEST` (attivo su `<= 12 GiB`), `LARP_OPT_RECORD_PRIORITY` (attivo su `<= 16` thread), `LARP_STREAM_SMALL_RESERVE` (`+128 MiB`).
- **Switch opt-in / diagnostici (default OFF nel runtime):** **`LARP_FRAME_WARP=1`** *(NVIDIA Reflex 2 Frame Warp)*, **`LARP_FRAME_WARP_WITH_FG=1`**, `LARP_SHORT_SPIN=1`, `LARP_SUBMIT_AHEAD=1`, `LARP_SMOOTH_STEERING=1`, `LARP_FSR_PROXY=1`, `LARP_RECORD_SET_GUARD=1`, `LARP_FOREIGN_SHADER_REPLACE=1`, `LARP_CARD_TIMES=1`, `LARP_STAGE_PROFILE=1`, `LARP_METRICS=<csv>`, `LARP_AB=<s,switch>`, `LARP_LDS_MEET_ALL=1`, `LARP_D3D12_BACKGROUND=0`, `LARP_NEO_PIPELINES_AHEAD=0`, `LARP_WATER_MASK=0`.
- **Pre-cache offline (una tantum):** dal launcher clicca **`Pre-cache Shaders`** (oppure avvia `larp.exe` con `LARP_PRELOAD=1`, `LARP_QUAD_PREWARM=1`, `LARP_PRELOAD_THREADS=12`).

---

## Compilazione e verifiche

Requisiti: Windows 10/11 x64, Rust (`rust-toolchain.toml`), Visual Studio Build Tools C++, `CMake` (per `libopus` statico) e `dxc` (Windows SDK).

```powershell
# 1. Verifica policy asset (nessun file del gioco o binary blob nel repo)
cargo xtask policy

# 2. Suite test completa (workspace + launcher, 0 falliti)
cargo test --workspace --exclude larp-gpu --locked
cargo test -p larp-gpu --locked -- --test-threads=1
cargo test --manifest-path tools\fluid-launcher\Cargo.toml --locked

# 3. Build release (larp.exe Fat-LTO + launcher grafico standalone)
cargo build --release --locked -p larp
cargo build --release --locked --manifest-path tools\fluid-launcher\Cargo.toml
```

Gli eseguibili escono in `target\release\larp.exe` e `tools\fluid-launcher\target\release\fluid-launcher.exe`. Per attivare l'hook automatico sui commit: `cargo xtask install-hooks`.

---

## Come si gioca

In una cartella dedicata esterna al repository (es. `Fluid Port\`):

```text
Fluid Port\
  fluid-launcher.exe  <- da tools\fluid-launcher\target\release\fluid-launcher.exe (avvio consigliato)
  fluid-launcher.json <- generato automaticamente dal launcher
  configure.cmd, series-x.cmd, series-s.cmd
  options.ini, game-dir.txt
  bin\
    larp.exe          <- da target\release\larp.exe
    launch.ps1
    dlss\, fsr\, D3D12\, shader-replace\
  cache\, data\, logs\
```

Documentazione dettagliata:
- [Fluid Port Launcher 2.0 (guida &amp; preset)](tools/fluid-launcher/README.md)
- [Guida rapida e setup](docs/setup-and-quickstart.md)
- [Variabili d'ambiente (`LARP_*`)](docs/environment-variables.md)
- [Controlli, mouse e DualSense](docs/controls-and-input.md)
- [Risoluzione problemi e crash](docs/troubleshooting-and-crashes.md)
- [FAQ](docs/faq.md)
- [Canali release e politica cache](docs/releases.md)

---

## Struttura del repository

| Cartella | Cosa contiene |
| :--- | :--- |
| `apps/larp` | eseguibile CLI/launcher, `nv-profile`, `tdr`, `zip-logs`, `mods`, `bar`, `fgtools`, `gi_ultra`, `hair`, `subrender_order`, `weather`, hook |
| `crates/larp-*` | core/i18n, loader (`zeroloops`), HLE console (`gameinput` 500 Hz, `placement`, `dstorage`), GPU D3D12 (`framewarp`, `queues`, `list/thin`, `sampler`, `mip_bias`, `rr/gbuffer`, `heapfeed`, `barriers`), traduttore shader DXIL (`OptProfile`, `WideLoads`, `WaveAnyTrue`), pipeline, formati (`bcpack/avx2`, `bcpack/bc7_fast`) |
| `shaders/replace/` | sorgenti HLSL GPL-3.0 dei replacement shader verificati |
| `locales/` | traduzioni UI (`F9`/`F10`), incluso italiano (`locales/it.json`) |
| `xtask` | controllo policy asset (`cargo xtask policy`) |
| `tools/` | launcher grafico standalone WebView2 **Liquid-Glass 2.0** (`tools/fluid-launcher/`), benchmark e analisi frame-timing (`frame-report`, `measure`, `descriptor_locks.rs`) |
| `docs/` | guide complete (`environment-variables.md`, `faq.md`, ecc.) e artwork vettoriale SVG (`docs/assets/`) |

---

## Licenze e crediti

Il codice è **GPL-3.0-or-later** ([LICENSE](LICENSE)). La licenza non concede diritti su materiali di terzi.

- **[VIctory](https://github.com/Marvisak/VIctory)** di Marvisak e contributori.
- **[larpcity/larp](https://github.com/larpcity/larp)** e **[larpcity/larpcity-neo](https://github.com/larpcity/larpcity-neo)**: base upstream e ricerca performance su cui poggia questo fork.
- **Port &amp; contributi comunitari GPL-3.0-or-later:** `skuza-oss/vodka` (sole patch 100% lossless), `nerofrizzy/Whiskey`, `shadder6/SHADDER`, `larpalpatin/LarpCeption`, `cuddlyblanket/larp-frontier`, `sov87/larp-rt-ultra`, `sov87/larp-weather-fix`, `SpaYco/OceanDrive`, `Bad3r/larp`, `Androtim/MiniXS`, `ReTerryDavis/ReVIctory`, `clancy`, `GimzzyLarpV4` / `DropItLikeItsHot` / `readmet3xt-lab/foxhound` (decoder BCPack AVX2).
- **[XCL](https://github.com/ivall/xcl)** di ivall (GPL-2.0-only).
- **Librerie di terzi:** AMD D3D12 Memory Allocator, AMD FidelityFX RCAS/CAS (MIT), `libdeflate` / `libdeflater` (Apache-2.0 / MIT), `libopus` / `opusic-sys` (BSD-3-Clause).

`bcpack-tables.bin` è materiale di terzi non coperto dalla GPL e non va ridistribuito pubblicamente. DLSS, Reflex, Streamline, FSR e gli altri marchi appartengono ai rispettivi titolari.
