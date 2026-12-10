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

Fluid Port is a Windows x64 compatibility layer built on **[`larpcity/larp`](https://github.com/larpcity/larp)** (GPL-3.0-or-later fork of VIctory). You must supply your own legitimately obtained copy of the supported Xbox Series X|S title build.

> [!NOTE]
> **Not a competition:** Fluid Port is **not meant to compete** with `larpcity/larp`, VIctory, `larpcity-neo`, `vodka`, or any other fork. The core engine, shader translator, HLE services, and most optimizations belong to the upstream maintainers and community contributors credited below. The only goal here is to share a tested, **100% lossless** Windows build and an easy desktop launcher that works out of the box. Please support upstream **`larpcity/larp`** first.

- **100% Lossless Policy:** No `FAST_FP`, no `FAST_MUL_LEGACY`, no lossy HLSL/LOD/shadow cuts, and no default draw-skipping.
- **Clean Repo:** Contains **zero** game files, copyrighted assets, or third-party proprietary DLLs (`cargo xtask policy` verified).

---

## Highlights

- **Standalone Desktop Launcher (`tools/fluid-launcher/`):** Native Rust + Windows WebView2 app (English & Italian, zero Node.js) with **1-Click PC System Check**, auto-recommended **NVIDIA 8 / 12 / 16–24 GB** presets, 1-Click UAC `nv-profile` setup, save backup, and live log console. Keeps the in-game **`F10` menu 100% unlocked**.
- **Auto-Scaling VRAM Stack (8–24 GB):** Placed RT/DS heaps (`#4573`, reclaiming ~1–2 GB on 12 GB cards), 5-pool compact D3D12MA (`LARP_TEXHEAP_PACK`), whole-heap mip eviction, WDDM residency repromotion, Blackwell Enhanced Barriers (`#5501`/`#5502`), and automatic NVIDIA `DXCache` working-set trimming.
- **Dense-City CPU & Recording Stack:** Lock-free `HeapPass::begin` (`#5664`), `TableSlab` scratch (`#4212`), `TexReadCache` (`#4241`), `LARP_SEND_AS_PREPARED`, thread-affine command allocators (`#5573`), lock-free `card_dirty`/`watch` (`#5646`), and native SSE2 `insertq` thunk (`#5559`+`#5616`) for Intel AVX2 CPUs.
- **Bit-Exact Blackwell Shaders:** Pre-integrated upstream open PRs including `#5603` structured `-O3` sun shadows, `#5449` Wave32 4×32 mesh folding, `#5513`–`#5519` DXIL passes, and `#4550` Blackwell ray-extent ordering.
- **Native C/C++ Hot Paths & Release Codegen:** C **`libdeflate 1.26`**, static C **`libopus`**, AVX2 BCPack & WC `safecopy`, MSVC C SEH PSO crash isolator (`warm-bad.txt`), compiled with **Fat LTO + `x86-64-v3` (AVX2)**.

<details>
<summary><strong>Detailed Bundled Features &amp; Pack History (Pack 7B+ → Pack 15)</strong></summary>

- **Upstream Foundation (`larpcity/larp` `main`):** Core D3D12.X layer, DXIL translator, HLE, `#2811` black-object fix, `#3251` SSR, `#4477`/`#5602` `WaitOnAddress` fence waits, RCAS sharpening, `#5573`, `#5507`, `#5522`, `#5591`, `#5646`, `#5629`, `#5559`+`#5616`, `#5614`/`#5632`/`#5635`/`#5594`/`#5663`.
- **Pre-Integrated Open Upstream PRs:** `#5664`, `#5603`, `#5449`, `#5513`–`#5519`, `#4550`, `#5601`, `#5604`, `#5531`, `#4573`, `#4684`, `#5100`, `#5501`/`#5502`, `#4212`, `#2891`, `#4241`, `#4234`, `#4910`, `#3751`, `#4097`, `#3746`, `#3431`, `#4660`, `#5174`, `#3092`, `#3362`, `#2220`.
- **Credited Community Ports:** `OceanDrive` (`direct_table`/`dirty_roots`), `cullfirst.rs`, `sov87/larp-weather-fix` (`LARP_WEATHER_FIX`), `vodka` lossless CPU micro-opts & Alt-Tab/pause DLSS-G recovery, `MiniXS` (`#563`/`#557`), `ReVIctory` (`#462`), `larpcity-neo` (`Neo 0006`).
- **Pack 7B+ → 11:** Wave32 shader fixes, `LARP_RT_FAST_TRACE`, `drivercache.rs`, Fat LTO + AVX2, 256-bit Bloom `RangeFilter`, 32-way recording shards, `LARP_TEXHEAP_PACK`, `LARP_KEPT_BY_HEAP`, `LARP_SEND_AS_PREPARED`.
- **Pack 12 → 13B:** Placed RT/DS (`#4573`), C `libdeflate` + static C `libopus`, lock-free C++17 `HeapTable`, MSVC SEH PSO isolator, standalone Desktop Launcher, lock-free `HostHeap::make_from`, AVX2 `safecopy`, Blackwell barriers.
- **Pack 14 → 15:** 12-PR bit-exact Blackwell shader pack (`#5603` + `#5449` + `#5513`–`#5519`), `#5664` + `#4212`/`#2891`/`#4241`/`#4234`/`#4910` + `#5646` dense-city CPU stack, `#5629` FG pacer, universal NVIDIA 8/12/16–24 GB launcher presets (**1,526 tests passing, 0 warnings**).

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

- **Core Foundations:** [VIctory](https://github.com/Marvisak/VIctory) (Marvisak & contributors), [`larpcity/larp`](https://github.com/larpcity/larp) maintainers & PR authors, [`larpcity-neo`](https://github.com/larpcity/larpcity-neo), and [XCL](https://github.com/ivall/xcl) (ivall, GPL-2.0-only).
- **Credited Community Forks (GPL-3.0-or-later):** `SpaYco/OceanDrive`, `skuza-oss/vodka` *(lossless host fixes only)*, `Androtim/MiniXS`, `ReTerryDavis/ReVIctory`, `sov87/larp-weather-fix`, `Bad3r/larp`, `readmet3xt-lab/foxhound`, `GimzzyLarpV4`, and `DropItLikeItsHot`.
- **OSS Libraries:** AMD D3D12MA (MIT), AMD FidelityFX RCAS/CAS (MIT), `libdeflate` (MIT/Apache-2.0), `libopus` (BSD-3-Clause), `wry`/`tao` (MIT/Apache-2.0).

Licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)). Not affiliated with the game's publisher, Microsoft/Xbox, NVIDIA, or AMD. `crates/larp-formats/src/bcpack-tables.bin` is third-party data (as in upstream) and not covered by the GPL.
