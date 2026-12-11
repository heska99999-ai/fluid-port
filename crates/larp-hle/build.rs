//! Compiles the native C + AVX2/FMA audio DSP FFT & convolution kernels
//! (`c_dsp/dsp_avx2.c`) for `src/modules/dsp/convolution.rs`.

fn main() {
    println!("cargo:rerun-if-changed=c_dsp/dsp_avx2.c");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        return;
    }
    cc::Build::new()
        .opt_level(3)
        .flag_if_supported("/O2")
        .flag_if_supported("/arch:AVX2")
        .flag_if_supported("/fp:precise")
        .flag_if_supported("-mavx2")
        .flag_if_supported("-mfma")
        .file("c_dsp/dsp_avx2.c")
        .compile("larp_dsp_avx2");
}
