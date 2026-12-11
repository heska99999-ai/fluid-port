//! Compiles D3D12 Memory Allocator (`d3d12ma/`, for `src/texheap.rs`) and the
//! pure-C Windows SEH trampoline (`d3d12ma/seh.c`, for `src/pipeline/host.rs`).
//! Only a Windows target has D3D12.

fn main() {
    println!("cargo:rerun-if-changed=d3d12ma");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .flag_if_supported("/arch:AVX2")
        // Avoid MSVC 17.10+ constexpr std::mutex ABI break (0xc0000005 in MSVCP140.dll!_Mtx_lock
        // on machines with Visual C++ Redistributable < 14.40).
        .define("_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR", None)
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false)
        .compile("larp_d3d12ma");

    // Separate pure-C build for native MSVC __try/__except SEH unwinding
    // without C++ exception-handling conflicts.
    cc::Build::new()
        .flag_if_supported("/arch:AVX2")
        .file("d3d12ma/seh.c")
        .compile("larp_seh");

    // Native C + AVX2 hot-path kernels (WC non-temporal copy, 128 B diff
    // scan, 8-wide descriptor table decode, 256 B bufobj dirty spans).
    cc::Build::new()
        .opt_level(3)
        .flag_if_supported("/O2")
        .flag_if_supported("/arch:AVX2")
        .flag_if_supported("-mavx2")
        .file("d3d12ma/simd_hot.c")
        .compile("larp_simd_hot");
}
