<h1 align="center">Fluid Port</h1>

<p align="center">
  A <strong>100% lossless</strong> Windows x64 fork of <strong><code>larpcity/larp</code></strong> built for all DX12 Ultimate <strong>NVIDIA RTX GPUs (8–24 GB)</strong> and <strong>AMD Ryzen / Intel AVX2 CPUs</strong> (primarily tuned &amp; verified on RTX 5070 12 GB + Ryzen 7 5700X), featuring dense-city CPU/GPU optimizations, VRAM auto-scaling, native C/C++ hot-path modules, a curated bit-exact Blackwell shader pack, and a standalone Rust + WebView2 desktop launcher.
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024%20edition-ef91ab?logo=rust&logoColor=white">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-x64-5878a9?logo=windows&logoColor=white">
  <img alt="Direct3D 12" src="https://img.shields.io/badge/Graphics-D3D12-9988b5">
  <img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-3fb950">
  <img alt="Quality" src="https://img.shields.io/badge/Visual%20Policy-100%25%20Lossless-2ea043">
</p>

<p align="center">
  <a href="#overview">Overview</a> ·
  <a href="#community-note">Community Note</a> ·
  <a href="#whats-bundled-on-top-of-upstream-larpcitylarp">What's Bundled</a> ·
  <a href="#technical-highlights">Technical Highlights</a> ·
  <a href="#pack-history-pack-7b--pack-15">Pack History</a> ·
  <a href="#recommended-setup">Recommended Setup</a> ·
  <a href="#building--verification">Building</a> ·
  <a href="#credits--license">Credits &amp; License</a>
</p>

---

## Overview

Fluid Port is a Windows x64 compatibility layer for running a specific Xbox Series X|S title build on PC (you must supply your own legitimately obtained copy of the game). It loads the x86-64 title executable into a Windows process, provides HLE console services, translates D3D12.X to host D3D12, and compiles console shaders to DXIL. It is not a console emulator and is not an official product.

Fluid Port builds on **[`larpcity/larp`](https://github.com/larpcity/larp)** (GPL-3.0-or-later fork of VIctory). Internal crate, binary, and environment variable names (`larp.exe`, `larp-*`, `LARP_*`) are intentionally preserved so upstream bug fixes and security hardening can be integrated cleanly.

> [!IMPORTANT]
> Fluid Port is not affiliated with, endorsed by, or supported by the game's publisher, Microsoft/Xbox, NVIDIA, or AMD. This repository contains **zero game files, proprietary assets, copyrighted binaries, or third-party SDK DLLs** — verified automatically on every build via `cargo xtask policy` (`444 files ok`).

### Community Note
Fluid Port is **not meant to compete** with [`larpcity/larp`](https://github.com/larpcity/larp), [VIctory](https://github.com/Marvisak/VIctory), [`larpcity-neo`](https://github.com/larpcity/larpcity-neo), `vodka`, or any other fork in this ecosystem.

The vast majority of the core engine, shader translation, HLE services, and low-level research belongs to the upstream maintainers and community PR authors credited below. The only goal of this repository is to share a cohesive, tested, **100% lossless** Windows build — together with a beginner-friendly desktop launcher — that simply works out of the box. If you find this useful, please follow and support upstream **`larpcity/larp`** and the original authors first!

### Engineering Policy: 100% Lossless Only
Every optimization bundled in Fluid Port must preserve visual fidelity:
- **No** `FAST_FP` / `FAST_MUL_LEGACY` / approximate float flags.
- **No** lossy HLSL replacement hacks, forced LOD downgrades, shadow/RT pass removals, or default draw-skipping.
- Every shader translation change is strictly **bit-exact** (or fixes a verified correctness bug) and validated on Windows against the workspace GPU/DXIL test suite (**1,517 workspace tests + 9 launcher tests = 1,526 passed, 0 failed, 0 warnings**).

---

## What's Bundled on Top of Upstream `larpcity/larp`

This table simply documents what is currently bundled on top of **`larpcity/larp` (`upstream/main` as of December 10, 2026)** so users know what they are getting (many open upstream PRs listed below will naturally be superseded as upstream merges them):

| Subsystem / Feature | `larpcity/larp` (`main`) | **Fluid Port (Pack 15)** | Notes |
| --- | :---: | :---: | --- |
| **Core engine, NVIDIA `#2811` black-object fix, SSR `#3251`, `WaitOnAddress` `#4477`/`#5602`, RCAS sharpening, `#5573` thread-affine allocators, `#5507`/`#5522`/`#5591`, `#5646`/`#5629`/`#5559`+`#5616`/`#5614`/`#5632`/`#5635`/`#5594`/`#5663`** | ✅ Upstream | ✅ Included | Core foundation from `larpcity/larp` & `VIctory` |
| **Standalone Desktop Launcher (`tools/fluid-launcher/`)** — Rust + WebView2, 1-Click PC System Check, universal NVIDIA 8/12/16–24 GB VRAM presets, 1-Click UAC `nv-profile`, save backup, live console (EN/IT) | — | ✅ Added here | Zero Node.js; keeps in-game `F10` menu 100% unlocked by default |
| **CPU/GPU Submission & Recording Additions** — `host/sendprep.rs` (`LARP_SEND_AS_PREPARED`), 64-shard `subrender.rs` + `VIEW_CACHE` + TEB GPR fast-path, 32-way `RECORDING_SHARDS`, 256-bit Bloom `RangeFilter`, `shadow/cold_skip.rs`, `heappass.rs`, lossless CPU micro-optimizations | — | ✅ Bundled here | Tuned on 8c/16t (`Ryzen 7 5700X`), auto-scales across AMD Ryzen & Intel AVX2 |
| **Auto-Scaling NVIDIA VRAM Stack (8–24 GB)** — 5-pool compact D3D12MA (`LARP_TEXHEAP_PACK`), whole-heap mip eviction (`LARP_KEPT_BY_HEAP`), lock-free C++17 `HeapTable` + WDDM RT/DS priority (`shim.cpp`), `LARP_CARD_RESERVE`/`TRIM`, `LARP_UPLOAD_TRIM`, `LARP_SNAPSHOT_POOL_CAP`, `drivercache.rs` (incl. isolated `nv-dxcache`), `LARP_SHARE_POOL` (`<= 12 GiB`) | — | ✅ Bundled here | Keeps native 1440p DLAA cleanly under 12 GB WDDM budget; auto-scales on 8 GB & 16–24 GB |
| **Native C/C++ Hot-Path Modules** — C **`libdeflate 1.26`** (DirectStorage inflate), static C **`libopus`** (APU audio SIMD), MSVC C **SEH PSO crash isolator** (`d3d12ma/seh.c` + `warm-bad.txt`) | *(Rust `zlib-rs` / `opus-pure`)* | ✅ Bundled here | Drop-in lossless replacements (`LARP_ZLIB_BACKEND=rs` fallback kept) |
| **Release Codegen & SIMD** — `x86-64-v3` + `/arch:AVX2` + **Fat LTO** (`codegen-units = 1`), AVX2 BCPack decoder (`bcpack/avx2.rs`), AVX2 WC `safecopy` & `bufobj` diff | *(`lto = "thin"`, scalar BCPack)* | ✅ Bundled here | Runs on all AVX2 CPUs (AMD Ryzen Zen 1–5 & Intel Haswell+) |
| **Community Ports Integrated & Tested Together** — `OceanDrive` `direct_table`/`dirty_roots`, `cullfirst.rs` culling guard, `weather.rs` dynamic weather & seasons (`LARP_WEATHER_FIX`), `LARP_ALIAS_DIRECT`, `LARP_ARENA_KEEP`, `vodka` lossless Alt-Tab/pause FG recovery & cutscene anti-sleep | — | ✅ Credited ports | All credited below; opt-out via `LARP_*=0` for A/B testing |
| **Open Upstream Blackwell Shader PRs (Bit-Exact)** — `#5603` structured `-O3` sun shadows (`173 KB → 40.7 KB`), `#5449` Wave32 4×32 mesh folding, `#5513`–`#5519` (7 DXIL passes), `#3656` native SM 6.2 FP16, `#3887`, `#3505`, `#3908`, `#4059`, `#4550`, `#5601`, `#5604`, `#5531` | ⏳ Open upstream PRs | ✅ Pre-integrated | Authored by upstream contributors; batched into Pack 14 (`Cache: FULL` once, 100% bit-exact) |
| **Open Upstream Dense-City CPU / GPU / VRAM PRs** — **`#5664`**, **`#4212`**, **`#2891`**, **`#4241`**, **`#4234`**, **`#4910`**, `#4573` `Placed RT/DS`, `#4684` residency repromotion, `#5100` `LARP_CARD_HEAP_MB`, `#5501`/`#5502` Blackwell DCC/HTILE Enhanced Barriers, `#3751` `LARP_OPT_RECORD_PRIORITY`, `#4097` `+128 MiB` small reserve, `#3746` pager backoff, `#3431` 27 static samplers, `#4660` DXCache isolation, `#5174` DLSS fallback, `#3092` `LARP_TEX_EARLY`, `#3362` `LARP_TURN_LIMIT`, `#2220` F9 VRAM target | ⏳ Open upstream PRs | ✅ Pre-integrated | Authored by upstream contributors; tested together on Windows NVIDIA (1,526 tests passing) |

---

## Technical Highlights

**Hardware compatibility:** Supports all **DX12 Ultimate NVIDIA RTX GPUs (RTX 20 / 30 / 40 / 50 — 8, 12, 16, and 24 GB)** and all **AVX2 CPUs (AMD Ryzen Zen 1–5 and Intel Haswell+, with native SSE2 `insertq` thunk `#5559`+`#5616` for Intel)**. Runtime defaults (`LARP_CARD_HEAP_MB`, `LARP_SHARE_POOL`, `LARP_TEXHEAP_PACK`, `LARP_OPT_RECORD_PRIORITY`) auto-scale to detected hardware.  
**Primary tuned & verified reference hardware:** **NVIDIA GeForce RTX 5070 12 GB (Blackwell)**, **AMD Ryzen 7 5700X (8c/16t, single CCD)**, **32 GB DDR4**, Resizable BAR (`GPU_UPLOAD`), **2560×1440 164 Hz VRR**.

### 1. Blackwell Bit-Exact Shaders & Visual Accuracy
- **Structured `-O3` Sun Shadows (`#5603`):** `191ecaed66eea3b1.compute.dxil` (`CS_ShadowRenderTiledCascades`) refactored from 6,525 flat lines (`173.5 KB`, `5,182` SSA PHIs) to structured HLSL (`40.7 KB`, `269` PHIs), unlocking full `-O3` execution on NVIDIA Blackwell `616–620` drivers without `ptxas` OOM.
- **Wave32 4×32 Mesh Folding (`#5449`):** folds lane-independent 64/96/128-lane console mesh shaders into a single 32-lane wave on NVIDIA/Intel GPUs, significantly improving SM occupancy.
- **Bit-Exact DXIL Passes (`#5513`–`#5519`, `#3656`, `#3883`, `#3887`, `#3505`, `#3908`):** native SM 6.2 `f16` ops, IEEE `fdiv` folding, 2-op `norm_quotient`, native `Ubfe`/`Ibfe`, `ushort` straddle-load elision, cold-branch `URem` hoisting, constant-mask `v_cmp_class`, 24-bit narrowing, and scoped compute `UAVMemoryFence`.
- **Correctness & Image Quality:** `#4550` subnormal inline ray extent ordering on Blackwell, `#4059` wave-wide SSR pre-passes, `#5601` wave-wide `CascadesAlphaCB` filter decisions on NVIDIA, `#5604` `pairs.rs` ballot/wrap fixes, `#5531` opt-in `LARP_LDS_MEET_ALL=1` for dark-area RT glow, `LARP_PLANE_FILTER` exact area filter for 4K→1440p UI planes, and `cullfirst.rs` depth-pyramid protection.

### 2. 12 GB VRAM Headroom & Blackwell Barriers
- **Placed Render Targets (`#4573`, `LARP_COMMITTED_RT_PLACED_TEST=1`):** enabled by default in the launcher's RTX 5070 preset; allocates standalone RT/DS textures as placed resources in dedicated RT/DS heaps, reclaiming **~1–2 GB of real VRAM** on 12 GB NVIDIA cards and keeping native 1440p DLAA cleanly under WDDM budget.
- **5-Pool D3D12MA Packing & Eviction:** `LARP_TEXHEAP_PACK` (compact 8/16/32 MiB TLSF `MIN_MEMORY` pools), `LARP_KEPT_BY_HEAP` (whole-`ID3D12Heap` eviction), `LARP_CARD_HEAP_MB=64`, `LARP_SHARE_POOL` (`SHARE_UNDER = 12 GiB`), `LARP_STREAM_SMALL_RESERVE` (`+128 MiB` for `<= 256 KiB` UI/map textures), WDDM tiered residency priorities + automatic repromotion (`#4684`), and lock-free C++17 `HeapTable` in `d3d12ma/shim.cpp`.
- **Blackwell DCC/HTILE Preservation:** `#5502` preserves `LAYOUT_SHADER_RESOURCE` across copy brackets and `#5501` replaces global twin barriers with per-resource Enhanced Texture barriers.
- **Working-Set Hygiene:** `drivercache.rs` periodically trims cold mapped NVIDIA `.nvph` pages (including isolated `\nv-dxcache\` directories) to standby RAM, `LARP_UPLOAD_TRIM` + `LARP_SNAPSHOT_POOL_CAP=64` cap staging growth, and `LARP_ARENA_KEEP=256` reuses committed streaming arenas.

### 3. Dense-City CPU Recording, Frame Generation, Native C/C++ & Stability
- **Low-Contention 8-Thread Recording (`Pack 13 → Pack 15`):** lock-free `CLAIMED`/`COMPLETED` `HeapPass::begin` (`#5664`, eliminating 7-thread `WHOLE_PASS` stalls), `TableSlab` 64 KiB bump-pointer scratch (`#4212`), single-pass `Built::rebuild_entries` (`#2891`), `TexReadCache` + batched `SHADER_READ` (`#4241`), `HostList::keep_batch` + pre-cast COM pointers (`#4234`), 256K descriptor logs (`#4910`), lock-free `card_dirty`/`watch` scratch (`#5646`), 64-shard `subrender.rs` + TEB GPR `larp_track_cell`, 32-way `RECORDING_SHARDS`, `LARP_OPT_RECORD_PRIORITY` (`#3751`), thread-affine `ID3D12CommandAllocator` pools (`#5573`), `LARP_SEND_AS_PREPARED`, 256-bit Bloom `RangeFilter`, `shadow/cold_skip.rs`, and `HostTexture::fast_layout`.
- **Frame Generation & Universal CPU Support:** `#5629` closed-loop `LARP_FG_MIDFRAME` pacer synced with late submissions, automatic Alt-Tab `dlssg_rearm` + 15 s map/pause recovery (`slfg.rs`), `#5559`+`#5616` native SSE2 `insertq` thunk for Intel AVX2 CPUs (zero overhead on AMD Ryzen SSE4a), and RAII `SetThreadExecutionState` anti-sleep during cutscenes.
- **Native C Hot Paths:** DirectStorage `zlib` decompression on **C `libdeflate 1.26`** (`LARP_ZLIB_BACKEND=rs` fallback available), APU Opus decoding on static **C `libopus`** (`opusic-sys`, AVX2/SSE4.1 SIMD), and AVX2 bit-exact BCPack decompression (`crates/larp-formats/src/bcpack/avx2.rs`).
- **Driver Crash Isolation & Frame Pacing:** native MSVC C SEH trampoline (`d3d12ma/seh.c`, `LARP_PIPELINE_SEH`) catches GPU driver compiler crashes during PSO creation and logs failing keys to `warm-bad.txt`; `#4477` + `#5602` replace busy-spin fence waits with `WaitOnAddress` (`25 ms` safety ceiling); `LARP_SHORT_SPIN` uses a high-resolution waitable timer with a `250 µs` spin tail; `LARP_DENORMALS` enables MXCSR FTZ+DAZ matching console FP behavior.

---

## Pack History (Pack 7B+ → Pack 15)

- **Pack 7B+:** Wave32 shader correctness & cache hygiene (`#4059`, `#3832`, `#3586`, `#3883`, `#3656`, `#3887`, `#3505`, `#3908`, `#432`, `#4293`, scoped cache keys) + Streamline camera fixes (`#4418`/`#4420`) and GPU queue/pool improvements.
- **Pack 8 (`Cache: NONE`):** `LARP_RT_FAST_TRACE`, `LARP_CARD_RESERVE`/`TRIM`, Windows 11 EcoQoS opt-out, XMA `PacketCursor`, `drivercache.rs`, Fat LTO release builds.
- **Pack 8B (`Cache: NONE`):** `x86-64-v3` + `/arch:AVX2` codegen, XMA `f32` carry + MMCSS `"Pro Audio"` (`LARP_AUDIO_PRIORITY`), `LARP_AUDIO_LOCK`, incremental stage sweep (`#3986`), `LARP_DESCRIPTOR_STRIPES=2` (16,384 locks), `LARP_COALESCE_SENDS`.
- **Pack 9 (`Cache: NONE`):** 256-bit Bloom `RangeFilter`, `LARP_DENORMALS`, 32-way `RECORDING_SHARDS`, `subrender.rs` `VIEW_CACHE` + FxHash, `shadow/cold_skip.rs`, `rt.rs` `LiveSlab`, RCAS/CAS sharpening.
- **Pack 10 (`Cache: NONE`):** `LARP_WRITEBACK_SKIP`, `#3362` `LARP_TURN_LIMIT`, `LARP_TEXHEAP_FAST`, `LARP_MESH_WARM`, `LARP_SHORT_SPIN`, `LARP_PLANE_FILTER`, `LARP_FAST_HEAP_PASS`, `LARP_HEAP_HELD_SNAP`, `#3092` `LARP_TEX_EARLY`, thick 3D slabs (`#3845`/`#4123`).
- **Pack 11 (`Cache: NONE`):** `LARP_TEXHEAP_PACK` (5-pool D3D12MA), `LARP_KEPT_BY_HEAP`, lock-order-safe `LARP_SEND_AS_PREPARED`, `LARP_UPLOAD_TRIM`, `LARP_SNAPSHOT_POOL_CAP=64`.
- **Pack 12 — Wave 1 & Wave 2 C/C++ (`Cache: NONE`):** DLSS `#5174` + `LARP_WATER_MASK`, Streamline `#4409`/`#5193`, RT `#5484`/`#5464`, residency repromotion `#4684`, `#4573` `Placed RT/DS`, `#5400` off-lock `ownedslab`, `#3746` pager backoff + `LARP_ARENA_KEEP=256`, `LARP_ALIAS_DIRECT`, `#3431` 27 static samplers, `#4477` `WaitOnAddress`, `#4660` DXCache isolation, **C `libdeflate 1.26`**, lock-free C++17 `HeapTable`, **C SEH PSO isolator (`seh.c`)**, and **Fluid Port Launcher** (`tools/fluid-launcher/`).
- **Pack 12B (`Cache: NONE`):** `#5507`, `#5522` (sky/cloud squares), `#5488`, `#5504`, `ReVIctory#462`, `#5538`, **static C `libopus`** (`opusic-sys`), `#5534`, `#5490`, `#5543`, `MiniXS#563`/`#557`, `#5524`.
- **Pack 13 & 13B (`Cache: NONE`):** lock-free `HostHeap::make_from` fast path, `sendprep` zero-alloc pre-check + off-lock planning, `#5071`, TEB GPR `larp_track_cell`, AVX2 `safecopy` + `bufobj` diff, `HostTexture::fast_layout`, `SHARE_UNDER = 12 GiB`, `#5100` `LARP_CARD_HEAP_MB`, `#5501`/`#5502` Blackwell barriers, isolated `nv-dxcache` matching in `drivercache.rs`, `#3751` `LARP_OPT_RECORD_PRIORITY`, `#4097` `LARP_STREAM_SMALL_RESERVE`, warm manifest runtime-var exclusions (`Neo 0006`).
- **Pack 14 (`Cache: FULL SHADER REBUILD` — 100% bit-exact lossless):** `#5602` (`25 ms` fence wait), `#5573` (thread-affine command allocators), `#5591`/`#5576`/`#5561`/`#5557`/`#5556`/`#5567`/`#5577` stability fixes, **`#5603`** structured `-O3` Blackwell sun shadows (`40.7 KB`), 12-PR Blackwell bit-exact shader pack (`#5449`, `#5513`–`#5519`, `#4550`, `#5604`, `#5601`, `#5531`), and launcher Pack 14 update (`Placed RT/DS` default ON, `LARP_CARD_TIMES` & `LARP_LDS_MEET_ALL` toggles).
- **Pack 15 (`Cache: NONE`, 100% lossless — Dense-City CPU, FG Pacing & Universal NVIDIA/AMD/Intel Support):** `#5664` lock-free `HeapPass::begin` (fixes 7-thread `WHOLE_PASS` stall), `#4212` `TableSlab` 64 KiB bump-pointer scratch, `#2891` `Built::rebuild_entries`, `#4241` `TexReadCache` + batched `SHADER_READ`, `#4234` `HostList::keep_batch` + pre-cast COM pointers, `#4910` 256K descriptor logs, `#5646` lock-free `card_dirty`/`watch` scratch, 7 lossless `vodka` CPU optimizations, `#5629` `LARP_FG_MIDFRAME` + Alt-Tab/pause FG recovery (`slfg.rs`), `#5559`+`#5616` Intel AVX2 `insertq` thunk, `#5614`/`#5632`/`#5635`/`#5594`/`#5663`, cutscene anti-sleep guard, and universal NVIDIA 8/12/16–24 GB launcher presets with auto PC System Check recommendation.

---

## Recommended Setup

### Quick Start with Fluid Port Launcher (Recommended)
Place the compiled executables in an external runtime folder alongside the `bin\` runtime assets (`dlss\`, `fsr\`, `D3D12\`, `shader-replace\`):

```text
Fluid Port\
  fluid-launcher.exe   <- from tools\fluid-launcher\target\release\fluid-launcher.exe
  fluid-launcher.json  <- generated automatically on first launch
  configure.cmd, series-x.cmd, series-s.cmd
  options.ini, game-dir.txt
  bin\
    larp.exe           <- from target\release\larp.exe
    launch.ps1
    dlss\, fsr\, D3D12\, shader-replace\
  cache\, data\, logs\
```

1. Launch **`fluid-launcher.exe`** and click **PC System Check** to verify AVX2 CPU (AMD Ryzen or Intel), RAM/pagefile, GPU/VRAM, Windows HAGS, NVIDIA driver profile, runtime folders, and disk space — it automatically recommends the best VRAM-tier preset for your hardware.
2. If flagged, click **Apply `nv-profile` (UAC)** (or run `bin\larp.exe nv-profile --mb 2048 --isolate-dxcache` — `--mb 1024` on 8 GB GPUs — from an elevated PowerShell) to raise NVIDIA's shader heap and isolate `DXCache`.
3. Select the preset matching your GPU (**`NVIDIA 8 GB`**, **`NVIDIA 12 GB Lossless`** default — tuned & verified on RTX 5070 12 GB + Ryzen 7 5700X — or **`NVIDIA 16–24 GB Ultra`**):
   - Leaves the in-game **`F10` menu 100% unlocked** (resolution, upscaler, DLAA/Ultra Quality/Quality, Frame Generation, Reflex, sharpening, and language stay editable live in `F10` / `settings.ini`).
   - Enables **`Placed RT/DS`** (`LARP_COMMITTED_RT_PLACED_TEST=1`) on 8–12 GB GPUs, `LARP_DLSS_PRESET=K`, `LARP_DSTORAGE_WORKERS=8`, `LARP_OPT_RECORD_PRIORITY=1`, `LARP_STREAM_SMALL_RESERVE=1`, `LARP_SHARE_POOL=1`, and the full Pack 8–15 stack.
4. Click **Launch Fluid Port** (or **Offline Pre-cache** for a one-time unattended shader/pipeline compile).
5. In-game via **`F10`**, configure your preferred display/upscaler settings (e.g., `2560x1440` DLAA or Ultra Quality + DLSS FG 2x/3x on RTX 40/50 12–24 GB; `1080p` DLSS Quality + FSR FG 2x/MVFG on RTX 20/30 or 8 GB cards; `Reflex Boost`, `manual_mip_bias = 0`, `motion_blur = off`).

> [!NOTE]
> The first launch after a `Cache: FULL` shader update (such as Pack 14) automatically recompiles the shader/pipeline cache once (~5–10 minutes with 12 threads). Every subsequent launch takes ~20 seconds.

### Documentation
- [Fluid Port Launcher Guide](tools/fluid-launcher/README.md)
- [Setup & Quick Start](docs/setup-and-quickstart.md)
- [Environment Variables (`LARP_*`)](docs/environment-variables.md)
- [Controls, Mouse & DualSense](docs/controls-and-input.md)
- [Troubleshooting & Crashes](docs/troubleshooting-and-crashes.md)
- [FAQ](docs/faq.md)
- [Release Channels & Cache Labels](docs/releases.md)

---

## Building & Verification

Requirements on Windows 10/11 x64:
- Rust toolchain matching [`rust-toolchain.toml`](rust-toolchain.toml)
- Visual Studio Build Tools (C++ workload / MSVC)
- `CMake` (required to compile static `libopus` via `opusic-sys`)
- Windows SDK `dxc.exe` (for compiling replacement shaders)

```powershell
# 1. Verify asset policy (no copyrighted game files or binaries in the repo)
cargo xtask policy

# 2. Run the full test suites (1,517 workspace tests + 9 launcher tests = 1,526 passed)
cargo test --workspace --exclude larp-gpu --locked
cargo test -p larp-gpu --locked -- --test-threads=1
cargo test --manifest-path tools\fluid-launcher\Cargo.toml --locked

# 3. Build optimized release binaries (Fat LTO + x86-64-v3 / AVX2)
cargo build --release --locked -p larp
cargo build --release --locked --manifest-path tools\fluid-launcher\Cargo.toml
```

Output binaries: `target\release\larp.exe` and `tools\fluid-launcher\target\release\fluid-launcher.exe`.
*(If `cmake.exe` is not on your default `PATH`, set `$env:CMAKE = "C:\path\to\cmake.exe"` before building.)*

---

## Repository Layout

| Path | Description |
| --- | --- |
| `apps/larp` | CLI entry point, `nv-profile`, `zip-logs`, mod loader, dynamic weather hooks, title detours |
| `crates/larp-*` | Core/i18n, PE loader, console HLE, D3D12 GPU layer, DXIL shader translator, pipeline cache, formats (incl. AVX2 BCPack) |
| `locales/` | In-game `F9`/`F10` UI translations |
| `xtask` | Asset policy checker (`cargo xtask policy`) and git hook installer |
| `tools/fluid-launcher` | Standalone Rust + Windows WebView2 desktop launcher (bilingual IT/EN) |
| `tools/` | Frame-report, audio tests, and microbenchmarks |
| `docs/` | Setup, environment variables, controls, FAQ, and troubleshooting guides |

---

## Credits & License

Fluid Port exists only because of the extraordinary work done by the original authors, upstream maintainers, and community developers. Full credit belongs to them:

### Upstream Foundations
- **[VIctory](https://github.com/Marvisak/VIctory)** — **Marvisak and contributors**, who built the original compatibility layer and made this entire ecosystem possible.
- **[`larpcity/larp`](https://github.com/larpcity/larp)** — the upstream maintainers and every PR author whose core D3D12.X, DXIL shader compiler, Ray Tracing, DLSS/FG, HLE, and CPU/VRAM pull requests form the backbone of Fluid Port.
- **[`larpcity/larpcity-neo`](https://github.com/larpcity/larpcity-neo)** — performance research, pipeline warm manifest hygiene (`Neo 0006`), and ahead-of-time pipeline ideas.
- **[XCL](https://github.com/ivall/xcl)** — **ivall** (GPL-2.0-only).

### Community Forks & Contributors (GPL-3.0-or-later)
Every lossless community port integrated in Fluid Port is credited to its respective project and authors:
- **`SpaYco/OceanDrive`** — persistent `direct_table`, `dirty_roots`, `State::bind` reuse, `TableCtx`, and placed texture sRGB fixes.
- **`skuza-oss/vodka`** — lossless CPU hot-path micro-optimizations (`perf/city-cpu-sprint2`), DLSS-G Alt-Tab foreground re-arm / `#67` map-pause recovery, `SetThreadExecutionState` cutscene anti-sleep guard, and `LARP_SUBRENDER_WORKERS` clamping *(only 100% lossless host-side fixes were ported)*.
- **`Androtim/MiniXS`** — gamepad display keepalive (`#563`) and `XMemFree` sentinel guard (`#557`).
- **`ReTerryDavis/ReVIctory`** — `is_texture_view` descriptor fix (`#462`).
- **`sov87/larp-weather-fix`** — dynamic weather & seasonal progression hooks (`apps/larp/src/weather.rs`).
- **`Bad3r/larp`, `readmet3xt-lab/foxhound`, `GimzzyLarpV4` & `DropItLikeItsHot`** — AVX2 BCPack decoding research and community testing.

### Open-Source Third-Party Libraries
- **AMD D3D12 Memory Allocator (D3D12MA)** (MIT)
- **AMD FidelityFX RCAS/CAS** (MIT)
- **`libdeflate` / `libdeflater`** (Apache-2.0 / MIT)
- **`libopus` / `opusic-sys`** (BSD-3-Clause)
- **`wry` / `tao`** (Apache-2.0 / MIT — WebView2 launcher windowing)

### License
Source code is licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)). The license grants no rights to any third-party or copyrighted game materials. `crates/larp-formats/src/bcpack-tables.bin` is third-party data (included as in upstream `larpcity/larp`) and is not covered by the GPL. DLSS, Streamline, Reflex, FSR, Xbox, NVIDIA, and AMD are trademarks of their respective owners.
