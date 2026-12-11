// Native C + AVX2/FMA 2048-point real FFT & partitioned convolution kernels
// for `crates/larp-hle/src/modules/dsp/` (100% lossless, IEEE-754 precise).
//
// Compiled with MSVC `/O2 /arch:AVX2 /fp:precise` (or GCC/Clang
// `-O3 -mavx2 -mfma`) via `crates/larp-hle/build.rs`.
// Controlled by `LARP_C_DSP=0` kill switch (default ON when AVX2+FMA present).

#include <immintrin.h>
#include <stddef.h>
#include <stdint.h>

#define CFFT_SIZE 1024
#define CFFT_HALF 512
#define HALF_BINS 1024

// Sanitizes 1024 f32 input samples (non-finite NaN/Inf -> 0.0f) using 8-wide
// AVX2 bit masking and returns 1 if every resulting sample is +/-0.0f, else 0.
int larp_c_dsp_sanitize_and_check_silent(const float* input, float* clean) {
    const __m256i exp_mask = _mm256_set1_epi32(0x7F800000);
    const __m256i abs_mask = _mm256_set1_epi32(0x7FFFFFFF);
    __m256i any_nz = _mm256_setzero_si256();

    for (size_t i = 0; i < CFFT_SIZE; i += 8) {
        __m256 vf = _mm256_loadu_ps(input + i);
        __m256i vi = _mm256_castps_si256(vf);
        __m256i exp = _mm256_and_si256(vi, exp_mask);
        __m256i is_inf_or_nan = _mm256_cmpeq_epi32(exp, exp_mask);
        __m256i finite_i = _mm256_andnot_si256(is_inf_or_nan, vi);
        _mm256_storeu_ps(clean + i, _mm256_castsi256_ps(finite_i));
        // Ignore sign bit so -0.0f counts as silent (matching `v != 0.0f`).
        any_nz = _mm256_or_si256(any_nz, _mm256_and_si256(finite_i, abs_mask));
    }

    return _mm256_testz_si256(any_nz, any_nz) ? 1 : 0;
}

// In-place 1024-point radix-2 DIT complex FFT over 32-byte-aligned SoA arrays.
// Uses exact mul/add/sub (no FMA contraction in butterflies) so output matches
// the pure-Rust scalar reference bit-for-bit across all stages.
void larp_c_dsp_fft1024(
    float* re,
    float* im,
    const float* tw_re,
    const float* tw_im,
    int inverse,
    int skip_stage0
) {
    // Stage 0: half = 1, step = 2.
    if (!skip_stage0) {
        for (size_t i = 0; i < CFFT_SIZE; i += 2) {
            float ur = re[i], tr = re[i + 1];
            float ui = im[i], ti = im[i + 1];
            re[i] = ur + tr;
            im[i] = ui + ti;
            re[i + 1] = ur - tr;
            im[i + 1] = ui - ti;
        }
    }

    // Stage 1: half = 2, step = 4, twiddles = [1, +/- i].
    if (inverse) {
        for (size_t i = 0; i < CFFT_SIZE; i += 4) {
            float u0r = re[i], u0i = im[i];
            float t0r = re[i + 2], t0i = im[i + 2];
            re[i] = u0r + t0r;
            im[i] = u0i + t0i;
            re[i + 2] = u0r - t0r;
            im[i + 2] = u0i - t0i;

            float u1r = re[i + 1], u1i = im[i + 1];
            float v1r = re[i + 3], v1i = im[i + 3];
            float t1r = -v1i, t1i = v1r;
            re[i + 1] = u1r + t1r;
            im[i + 1] = u1i + t1i;
            re[i + 3] = u1r - t1r;
            im[i + 3] = u1i - t1i;
        }
    } else {
        for (size_t i = 0; i < CFFT_SIZE; i += 4) {
            float u0r = re[i], u0i = im[i];
            float t0r = re[i + 2], t0i = im[i + 2];
            re[i] = u0r + t0r;
            im[i] = u0i + t0i;
            re[i + 2] = u0r - t0r;
            im[i + 2] = u0i - t0i;

            float u1r = re[i + 1], u1i = im[i + 1];
            float v1r = re[i + 3], v1i = im[i + 3];
            float t1r = v1i, t1i = -v1r;
            re[i + 1] = u1r + t1r;
            im[i + 1] = u1i + t1i;
            re[i + 3] = u1r - t1r;
            im[i + 3] = u1i - t1i;
        }
    }

    // Stage 2: half = 4, step = 8 (128-bit SSE aligned loads/stores).
    {
        __m128 wr = _mm_load_ps(tw_re + 4);
        __m128 wi = _mm_load_ps(tw_im + 4);
        for (size_t base = 0; base < CFFT_SIZE; base += 8) {
            __m128 ar = _mm_load_ps(re + base);
            __m128 ai = _mm_load_ps(im + base);
            __m128 br = _mm_load_ps(re + base + 4);
            __m128 bi = _mm_load_ps(im + base + 4);
            __m128 tr = _mm_sub_ps(_mm_mul_ps(br, wr), _mm_mul_ps(bi, wi));
            __m128 ti = _mm_add_ps(_mm_mul_ps(br, wi), _mm_mul_ps(bi, wr));
            _mm_store_ps(re + base, _mm_add_ps(ar, tr));
            _mm_store_ps(im + base, _mm_add_ps(ai, ti));
            _mm_store_ps(re + base + 4, _mm_sub_ps(ar, tr));
            _mm_store_ps(im + base + 4, _mm_sub_ps(ai, ti));
        }
    }

    // Stages 3..9: half = 8, 16, 32, 64, 128, 256, 512 (8-wide AVX2).
    for (size_t half = 8; half < CFFT_SIZE; half <<= 1) {
        size_t step = half << 1;
        const float* wr_base = tw_re + half;
        const float* wi_base = tw_im + half;
        for (size_t base = 0; base < CFFT_SIZE; base += step) {
            float* ur = re + base;
            float* ui = im + base;
            float* vr = ur + half;
            float* vi = ui + half;
            for (size_t k = 0; k < half; k += 8) {
                __m256 ar = _mm256_load_ps(ur + k);
                __m256 ai = _mm256_load_ps(ui + k);
                __m256 br = _mm256_load_ps(vr + k);
                __m256 bi = _mm256_load_ps(vi + k);
                __m256 cr = _mm256_load_ps(wr_base + k);
                __m256 ci = _mm256_load_ps(wi_base + k);
                __m256 tr = _mm256_sub_ps(_mm256_mul_ps(br, cr), _mm256_mul_ps(bi, ci));
                __m256 ti = _mm256_add_ps(_mm256_mul_ps(br, ci), _mm256_mul_ps(bi, cr));
                _mm256_store_ps(ur + k, _mm256_add_ps(ar, tr));
                _mm256_store_ps(ui + k, _mm256_add_ps(ai, ti));
                _mm256_store_ps(vr + k, _mm256_sub_ps(ar, tr));
                _mm256_store_ps(vi + k, _mm256_sub_ps(ai, ti));
            }
        }
    }
}

// Vectorized 8-wide R2C unpack (matches `fft::r2c_unpack` exactly).
void larp_c_dsp_r2c_unpack(
    const float* src_re,
    const float* src_im,
    float* dst_re,
    float* dst_im,
    const float* r2c_re,
    const float* r2c_im
) {
    dst_re[0] = src_re[0] + src_im[0];
    dst_im[0] = 0.0f;
    dst_re[CFFT_HALF] = src_re[CFFT_HALF];
    dst_im[CFFT_HALF] = -src_im[CFFT_HALF];

    const __m256 half_v = _mm256_set1_ps(0.5f);
    const __m256i rev = _mm256_setr_epi32(7, 6, 5, 4, 3, 2, 1, 0);

    size_t k = 1;
    for (; k + 8 <= CFFT_HALF; k += 8) {
        size_t nk_lo = CFFT_SIZE - (k + 7);
        __m256 ar = _mm256_loadu_ps(src_re + k);
        __m256 ai = _mm256_loadu_ps(src_im + k);
        __m256 br = _mm256_permutevar8x32_ps(_mm256_loadu_ps(src_re + nk_lo), rev);
        __m256 bi = _mm256_permutevar8x32_ps(_mm256_loadu_ps(src_im + nk_lo), rev);

        __m256 er = _mm256_mul_ps(half_v, _mm256_add_ps(ar, br));
        __m256 ei = _mm256_mul_ps(half_v, _mm256_sub_ps(ai, bi));
        __m256 dr = _mm256_mul_ps(half_v, _mm256_sub_ps(ar, br));
        __m256 di = _mm256_mul_ps(half_v, _mm256_add_ps(ai, bi));

        __m256 tr = _mm256_loadu_ps(r2c_re + k);
        __m256 ti = _mm256_loadu_ps(r2c_im + k);
        __m256 pr = _mm256_sub_ps(_mm256_mul_ps(tr, dr), _mm256_mul_ps(ti, di));
        __m256 pi = _mm256_add_ps(_mm256_mul_ps(tr, di), _mm256_mul_ps(ti, dr));

        _mm256_storeu_ps(dst_re + k, _mm256_add_ps(er, pr));
        _mm256_storeu_ps(dst_im + k, _mm256_add_ps(ei, pi));
        _mm256_storeu_ps(dst_re + nk_lo, _mm256_permutevar8x32_ps(_mm256_sub_ps(er, pr), rev));
        _mm256_storeu_ps(dst_im + nk_lo, _mm256_permutevar8x32_ps(_mm256_sub_ps(pi, ei), rev));
    }
    for (; k < CFFT_HALF; k++) {
        size_t nk = CFFT_SIZE - k;
        float ar = src_re[k], ai = src_im[k];
        float br = src_re[nk], bi = src_im[nk];
        float er = 0.5f * (ar + br);
        float ei = 0.5f * (ai - bi);
        float dr = 0.5f * (ar - br);
        float di = 0.5f * (ai + bi);
        float tr = r2c_re[k], ti = r2c_im[k];
        float pr = tr * dr - ti * di;
        float pi = tr * di + ti * dr;
        dst_re[k] = er + pr;
        dst_im[k] = ei + pi;
        dst_re[nk] = er - pr;
        dst_im[nk] = pi - ei;
    }
}

// Vectorized 8-wide in-place C2R pack (matches `fft::c2r_pack` exactly).
void larp_c_dsp_c2r_pack(
    float* re,
    float* im,
    const float* r2c_re,
    const float* r2c_im
) {
    im[0] = re[0];
    re[CFFT_HALF] *= 2.0f;
    im[CFFT_HALF] *= -2.0f;

    const __m256i rev = _mm256_setr_epi32(7, 6, 5, 4, 3, 2, 1, 0);

    size_t k = 1;
    for (; k + 8 <= CFFT_HALF; k += 8) {
        size_t nk_lo = CFFT_SIZE - (k + 7);
        __m256 ar = _mm256_loadu_ps(re + k);
        __m256 ai = _mm256_loadu_ps(im + k);
        __m256 br = _mm256_permutevar8x32_ps(_mm256_loadu_ps(re + nk_lo), rev);
        __m256 bi = _mm256_permutevar8x32_ps(_mm256_loadu_ps(im + nk_lo), rev);

        __m256 er = _mm256_add_ps(ar, br);
        __m256 ei = _mm256_sub_ps(ai, bi);
        __m256 dr = _mm256_sub_ps(ar, br);
        __m256 di = _mm256_add_ps(ai, bi);

        __m256 tr = _mm256_loadu_ps(r2c_re + k);
        __m256 ti = _mm256_loadu_ps(r2c_im + k);
        __m256 pr = _mm256_add_ps(_mm256_mul_ps(tr, dr), _mm256_mul_ps(ti, di));
        __m256 pi = _mm256_sub_ps(_mm256_mul_ps(tr, di), _mm256_mul_ps(ti, dr));

        _mm256_storeu_ps(re + k, _mm256_add_ps(er, pr));
        _mm256_storeu_ps(im + k, _mm256_add_ps(ei, pi));
        _mm256_storeu_ps(re + nk_lo, _mm256_permutevar8x32_ps(_mm256_sub_ps(er, pr), rev));
        _mm256_storeu_ps(im + nk_lo, _mm256_permutevar8x32_ps(_mm256_sub_ps(pi, ei), rev));
    }
    for (; k < CFFT_HALF; k++) {
        size_t nk = CFFT_SIZE - k;
        float ar = re[k], ai = im[k];
        float br = re[nk], bi = im[nk];
        float er = ar + br;
        float ei = ai - bi;
        float dr = ar - br;
        float di = ai + bi;
        float tr = r2c_re[k], ti = r2c_im[k];
        float pr = tr * dr + ti * di;
        float pi = tr * di - ti * dr;
        re[k] = er + pr;
        im[k] = ei + pi;
        re[nk] = er - pr;
        im[nk] = pi - ei;
    }
}

// 16-wide (2x8 unrolled) AVX2+FMA spectral complex multiply-set.
void larp_c_dsp_cmul_set(
    float* dst_re,
    float* dst_im,
    const float* x_re,
    const float* x_im,
    const float* h_re,
    const float* h_im
) {
    for (size_t b = 0; b < HALF_BINS; b += 16) {
        __m256 xr0 = _mm256_load_ps(x_re + b);
        __m256 xi0 = _mm256_load_ps(x_im + b);
        __m256 hr0 = _mm256_load_ps(h_re + b);
        __m256 hi0 = _mm256_load_ps(h_im + b);

        __m256 xr1 = _mm256_load_ps(x_re + b + 8);
        __m256 xi1 = _mm256_load_ps(x_im + b + 8);
        __m256 hr1 = _mm256_load_ps(h_re + b + 8);
        __m256 hi1 = _mm256_load_ps(h_im + b + 8);

        _mm256_store_ps(dst_re + b, _mm256_fmsub_ps(xr0, hr0, _mm256_mul_ps(xi0, hi0)));
        _mm256_store_ps(dst_im + b, _mm256_fmadd_ps(xr0, hi0, _mm256_mul_ps(xi0, hr0)));
        _mm256_store_ps(dst_re + b + 8, _mm256_fmsub_ps(xr1, hr1, _mm256_mul_ps(xi1, hi1)));
        _mm256_store_ps(dst_im + b + 8, _mm256_fmadd_ps(xr1, hi1, _mm256_mul_ps(xi1, hr1)));
    }
}

// 16-wide (2x8 unrolled) AVX2+FMA spectral complex multiply-accumulate.
void larp_c_dsp_cmul_acc(
    float* dst_re,
    float* dst_im,
    const float* x_re,
    const float* x_im,
    const float* h_re,
    const float* h_im
) {
    for (size_t b = 0; b < HALF_BINS; b += 16) {
        __m256 xr0 = _mm256_load_ps(x_re + b);
        __m256 xi0 = _mm256_load_ps(x_im + b);
        __m256 hr0 = _mm256_load_ps(h_re + b);
        __m256 hi0 = _mm256_load_ps(h_im + b);
        __m256 dr0 = _mm256_load_ps(dst_re + b);
        __m256 di0 = _mm256_load_ps(dst_im + b);

        __m256 xr1 = _mm256_load_ps(x_re + b + 8);
        __m256 xi1 = _mm256_load_ps(x_im + b + 8);
        __m256 hr1 = _mm256_load_ps(h_re + b + 8);
        __m256 hi1 = _mm256_load_ps(h_im + b + 8);
        __m256 dr1 = _mm256_load_ps(dst_re + b + 8);
        __m256 di1 = _mm256_load_ps(dst_im + b + 8);

        _mm256_store_ps(dst_re + b, _mm256_fnmadd_ps(xi0, hi0, _mm256_fmadd_ps(xr0, hr0, dr0)));
        _mm256_store_ps(dst_im + b, _mm256_fmadd_ps(xi0, hr0, _mm256_fmadd_ps(xr0, hi0, di0)));
        _mm256_store_ps(dst_re + b + 8, _mm256_fnmadd_ps(xi1, hi1, _mm256_fmadd_ps(xr1, hr1, dr1)));
        _mm256_store_ps(dst_im + b + 8, _mm256_fmadd_ps(xi1, hr1, _mm256_fmadd_ps(xr1, hi1, di1)));
    }
}
