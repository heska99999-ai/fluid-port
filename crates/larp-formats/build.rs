//! Compiles the native C + AVX2 texture detile/tile strip kernels
//! (`c_native/detile_avx2.c`) for `src/texture.rs`.

fn main() {
    println!("cargo:rerun-if-changed=c_native/detile_avx2.c");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        return;
    }
    cc::Build::new()
        .opt_level(3)
        .flag_if_supported("/O2")
        .flag_if_supported("/arch:AVX2")
        .flag_if_supported("-mavx2")
        .file("c_native/detile_avx2.c")
        .compile("larp_detile_avx2");
}
