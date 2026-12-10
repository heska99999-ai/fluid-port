# Security Policy

## Supported Versions

Only the latest release on the `main` branch is actively maintained and receives security or stability updates.

| Version | Supported |
| --- | --- |
| `main` / latest Pack release | :white_check_mark: |
| Older releases | :x: |

## Reporting a Vulnerability

If you discover a security vulnerability (for example: arbitrary file write in save/cache handling, command injection in `fluid-launcher`, PE loader memory-safety bug, or unsafe deserialization):

1. **Please do not open a public GitHub issue** with exploit details.
2. Report it privately using GitHub's **Private Vulnerability Reporting** ("Security" tab -> "Report a vulnerability") on this repository.
3. Include a minimal reproduction, affected file/function, and expected impact.

For vulnerabilities affecting the core upstream engine (`larp-*`), please also consider reporting them directly to upstream [`larpcity/larp`](https://github.com/larpcity/larp).

## Release Verification & Supply-Chain Hygiene

- Every GitHub Release includes a `SHA256SUMS.txt` file covering both the release `.zip` and every binary inside it. Always verify checksums before running downloaded executables.
- Every commit is checked by `cargo xtask policy` to guarantee the repository contains zero game binaries, proprietary DLLs, or hidden payloads.
- Prebuilt release binaries are compiled from this repository's source with `--remap-path-prefix` and `/PDBALTPATH:%_PDB%` and contain no third-party closed-source DLLs.

## Note on `unsafe` Rust Usage

Fluid Port is a low-level Windows x64 compatibility layer (like Wine, Xenia, or upstream `larpcity/larp`). It maps an Xbox x86-64 PE executable into host virtual memory, implements raw D3D12.X COM vtables, installs Win32 VEH/SEH handlers, and bridges Win32 / D3D12 / C / C++ FFI boundaries (`D3D12MA`, `libdeflate`, `libopus`, `mimalloc`).

Because those operations inherently cross FFI and raw memory boundaries, `unsafe` blocks are unavoidable in the loader, HLE, and GPU crates. To keep them auditable and safe:
- The workspace enforces `unsafe_op_in_unsafe_fn = "deny"` (Rust 2024).
- Pure computational modules where `unsafe` is unnecessary (such as the scalar FFT reference in `crates/larp-hle/src/modules/dsp/fft.rs`) enforce `#![forbid(unsafe_code)]`.
- Every `unsafe` block is required to carry a `// SAFETY:` invariant comment and is exercised by the automated workspace test suite (`1,526+` tests).
