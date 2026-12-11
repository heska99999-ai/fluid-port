<h1 align="center">Fluid Port</h1>

<p align="center">
  A <strong>100% lossless</strong> Windows x64 fork of <strong><code>larpcity/larp</code></strong> with a standalone Rust + WebView2 desktop launcher.<br>
  Built for all DX12 Ultimate <strong>NVIDIA RTX GPUs (8–24 GB)</strong> and <strong>AMD Ryzen / Intel AVX2 CPUs</strong> (primarily tested on RTX 5070 12 GB + Ryzen 7 5700X).
</p>

<p align="center">
  <img alt="Windows x64" src="https://img.shields.io/badge/Windows-x64-5878a9?logo=windows&logoColor=white">
  <img alt="Direct3D 12" src="https://img.shields.io/badge/Graphics-D3D12-9988b5">
  <img alt="100% Lossless" src="https://img.shields.io/badge/Visuals-100%25%20Lossless-2ea043">
  <img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-3fb950">
</p>

<p align="center">
  <a href="#quick-start">Quick Start</a> ·
  <a href="#highlights">Highlights</a> ·
  <a href="#building">Building</a> ·
  <a href="#credits--license">Credits &amp; License</a> ·
  <a href="SECURITY.md">Security</a>
</p>

---

## About & Community Note

Fluid Port is a Windows x64 compatibility layer built on **[`larpcity/larp`](https://git.larpcity.xyz/larpcity/larp)** (GitHub mirror: [`larpcity/larp`](https://github.com/larpcity/larp), GPL-3.0-or-later fork of VIctory). You must supply your own legitimately obtained copy of the supported Xbox Series X|S title build.

> [!NOTE]
> **Not a competition:** Fluid Port is **not meant to compete** with `larpcity/larp`, VIctory, `larpcity-neo`, `vodka`, or any other fork. The core engine, shader translator, HLE services, and most optimizations belong to the upstream maintainers and community contributors credited below. The only goal here is to share a tested, **100% lossless** Windows build and an easy desktop launcher that works out of the box. Please support upstream **`larpcity/larp`** first.

- **100% Lossless Policy:** No `FAST_FP`, no `FAST_MUL_LEGACY`, no lossy HLSL/LOD/shadow cuts, and no default draw-skipping.
- **Clean Repo:** Contains **zero** game files, copyrighted assets, or third-party proprietary DLLs (`cargo xtask policy` verified).

---

## Highlights

- **Standalone Desktop Launcher (`tools/fluid-launcher/`):** Native Rust + Windows WebView2 app (English & Italian, zero Node.js) with **1-Click PC System Check**, auto-recommended **NVIDIA 8 / 12 / 16–24 GB** presets, 1-Click UAC `nv-profile` setup, save backup, and live log console. Keeps the in-game **`F10` menu 100% unlocked**.
- **Auto-Scaling VRAM & Visual Accuracy (8–24 GB):** Tile-by-tile alias pool (`#5693`) with `#1816` common-byte overlap limits (eliminates water/edge color halos), Placed RT/DS heaps (`#4573`), `LARP_TEXHEAP_PACK`, Blackwell Enhanced Barriers (`#5501`/`#5502`) + barrier dedup (`#1485`), 32 GB compile RAM guard (`#239`), and opt-in **DLSS Ray Reconstruction** (`#5513`, toggleable in `F10`) + `DLSS Ultra Quality` (`#5585`).
- **Dense-City CPU & Streaming Stack:** Off-thread mip texture creation & 4-thread parallel copy recording (`#5698`), O(log N) `pieces` segment tree (`#5717`), GPU compute detiling (`#5479`), 256-stripe lock-free `GPU_UPLOAD` direct heap writes (`#5707`/`#5696`), lock-free `HeapPass::begin` (`#5664`), `TableSlab` + per-list `byte_views`, BVH/RT in-place reads (`#5525`), `LARP_SEND_AS_PREPARED`, and SSE2 `insertq` thunk (`#5559`+`#5616`) for Intel AVX2 CPUs.
- **Bit-Exact Blackwell Shaders:** Unified root signatures (`#5477`), `t252` 2-bit shift packing (`#5478`), Wave32 4×32 mesh passes + group-uniform hoist + halved `f32→f16` narrowing (`#5510`), `LARP_LDS_MEET_ALL` dark-area RT glow fix (`#5531`), mirror makeup fix (`#3260`/`#3261`), `#5603` structured `-O3` sun shadows, `#5513`–`#5519` DXIL passes, and `#4550` Blackwell ray-extent ordering.
- **Native C/C++ Hot Paths & Release Codegen:** C **`libdeflate 1.26`**, static C **`libopus`**, C/AVX2 GPU/DSP/detile/BCPack/`safecopy` kernels, MSVC C SEH PSO crash isolator (`warm-bad.txt`), compiled with **Fat LTO + `x86-64-v3` (AVX2)**.

<details>
<summary><strong>Detailed Bundled Features &amp; Pack History (Pack 7B+ → Pack 20.1)</strong></summary>

- **Upstream Foundation (`git.larpcity.xyz/larpcity/larp` `main`):** Core D3D12.X layer, DXIL translator, HLE, `#2811` black-object fix, `#3251` SSR, `#4477`/`#5602` `WaitOnAddress` fence waits, RCAS sharpening, `#5573`, `#5507`, `#5522`, `#5591`, `#5646`, `#5629`, `#5668`, `#5673`, `#1485`, `#4011`, `#1025`, `#2268`, `#2676`, `#3035`, `#3328`, `#3372`, `#5559`+`#5616`, `#5614`/`#5632`/`#5635`/`#5594`/`#5663`.
- **Pre-Integrated Open Upstream PRs:** `#5510`, `#5513` (DLSS RR), `#5585`, `#5525`, `#5522`, `#5521`, `#5698`, `#5717`, `#5477`, `#5478`, `#5475`, `#5479`, `#5693`, `#5696`/`#5707`, `#5697`, `#5706`, `#5408`/`#5409`, `#5664`, `#5603`, `#5513`–`#5519`, `#4550`, `#5601`, `#5604`, `#5531`, `#3260`/`#3261`, `#1816`, `#4573`, `#4684`, `#5100`, `#5501`/`#5502`, `#4212`, `#2891`, `#4241`, `#4234`, `#4910`, `#3751`, `#4097`, `#3746`, `#3431`, `#4660`, `#5174`, `#3092`, `#3362`, `#2220`.
- **Credited Community Ports:** `OceanDrive` (`direct_table`/`dirty_roots`), `cullfirst.rs`, `sov87/larp-weather-fix` (`LARP_WEATHER_FIX`), `vodka` lossless host fixes (`v0.5.1`–`v0.5.4`: COM pinning, RT compaction, `byte_views`, `#239` 32 GB compile RAM guard, `#1816`/`#3260`/`#3261` ports, Alt-Tab DLSS-G recovery), `MiniXS` (`#563`/`#557`), `ReVIctory` (`#462`), `larpcity-neo` (`Neo 0006`).
- **Pack 7B+ → 13B:** Wave32 shader fixes, `LARP_RT_FAST_TRACE`, `drivercache.rs`, Fat LTO + AVX2, `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, `LARP_SEND_AS_PREPARED`, Placed RT/DS (`#4573`), C `libdeflate` + static C `libopus`, MSVC SEH PSO isolator, standalone Desktop Launcher, AVX2 `safecopy`, Blackwell barriers.
- **Pack 14 → 17.1:** Bit-exact Blackwell shader pack (`#5603` + `#5513`–`#5519`), `#5664` + `#4212`/`#4241`/`#5646` dense-city CPU stack, native C/AVX2 GPU/DSP/detile kernels, GPU compute detiling (`#5479`), tiled alias pool (`#5693`), 256-stripe lock-free `GPU_UPLOAD` heapfeed (`#5696`/`#5707`), DLSS-FG async present & pacing (`#5697`), universal NVIDIA 8/12/16–24 GB launcher presets.
- **Pack 18 → 20.1:** Unified root signatures (`#5477`), `t252` shift packing (`#5478`), `#5475` `-O3` RT replacements, off-thread mip streaming (`#5698`), O(log N) `pieces` (`#5717`), `#5673` graphics queue mutex, `#5510` Wave32 mesh passes + hoist + halved `f32→f16` (+9.4% GPU), `#5531` `LARP_LDS_MEET_ALL` in `SWITCHES`, opt-in DLSS Ray Reconstruction (`#5513`) + Ultra Quality (`#5585`), `#1816` water/edge halo fix, `#3260`/`#3261` mirror makeup fix, `#239` 32 GB compile RAM guard, `#1485`/`#4011`/`#5521`/`#5522`/`#5525`/`#1025`/`#2268`/`#2676`/`#3035`/`#3328`/`#3372` (**0 warnings, full policy & unit test pass**).

</details>

---

## Quick Start

1. Download the latest release zip (or build from source) and place your own runtime assets (`dlss\`, `fsr\`, `D3D12\`, `shader-replace\`) inside `bin\`.
2. Run **`fluid-launcher.exe`** and click **PC System Check** — it verifies your hardware and recommends the best preset (`NVIDIA 8 GB`, `NVIDIA 12 GB Lossless`, or `NVIDIA 16–24 GB Ultra`).
3. If prompted, click **Apply `nv-profile` (UAC)** to raise NVIDIA's shader heap and isolate `DXCache`.
4. Click **Launch Fluid Port** (first launch after a shader update compiles the shader cache once; subsequent launches take ~20 s). Adjust resolution, DLAA/DLSS, Frame Generation, and Reflex live anytime in-game with **`F10`**.

**Docs:** [Launcher Guide](tools/fluid-launcher/README.md) · [Setup](docs/setup-and-quickstart.md) · [Env Vars](docs/environment-variables.md) · [Controls](docs/controls-and-input.md) · [Troubleshooting](docs/troubleshooting-and-crashes.md) · [FAQ](docs/faq.md)

---

## Building

Requires Windows 10/11 x64, Rust ([`rust-toolchain.toml`](rust-toolchain.toml)), Visual Studio C++ Build Tools, `CMake` (for static `libopus`), and Windows SDK `dxc.exe`.

```powershell
cargo xtask policy
cargo test --workspace --exclude larp-gpu --locked
cargo test -p larp-gpu --locked -- --test-threads=1
cargo build --release --locked -p larp
cargo build --release --locked --manifest-path tools\fluid-launcher\Cargo.toml
```

---

## Credits & License

Full credit goes to the original authors and community developers who built this ecosystem:

- **Core Foundations:** [VIctory](https://github.com/Marvisak/VIctory) (Marvisak & contributors), [`larpcity/larp`](https://git.larpcity.xyz/larpcity/larp) maintainers & PR authors (`@iPixzl`, `@hasmangreg`, `@ivorycrayon`, and all upstream contributors), [`larpcity-neo`](https://github.com/larpcity/larpcity-neo), and [XCL](https://github.com/ivall/xcl) (ivall, GPL-2.0-only).
- **Credited Community Forks (GPL-3.0-or-later):** `SpaYco/OceanDrive`, `skuza-oss/vodka` *(lossless host fixes only)*, `Androtim/MiniXS`, `ReTerryDavis/ReVIctory`, `sov87/larp-weather-fix`, `Bad3r/larp`, `readmet3xt-lab/foxhound`, `GimzzyLarpV4`, and `DropItLikeItsHot`.
- **OSS Libraries:** AMD D3D12MA (MIT), AMD FidelityFX RCAS/CAS (MIT), `libdeflate` (MIT/Apache-2.0), `libopus` (BSD-3-Clause), `wry`/`tao` (MIT/Apache-2.0).

Licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)). Not affiliated with the game's publisher, Microsoft/Xbox, NVIDIA, or AMD. `crates/larp-formats/src/bcpack-tables.bin` is third-party data (as in upstream) and not covered by the GPL.
