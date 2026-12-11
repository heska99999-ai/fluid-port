// Native C + AVX2 macro-tile texture detile/tile strip kernels for
// `crates/larp-formats/src/texture.rs` (100% lossless, bit-exact).
//
// Compiled with MSVC `/O2 /arch:AVX2` via `crates/larp-formats/build.rs`.
// Controlled by `LARP_C_DETILE=0` kill switch (default ON when AVX2 present).

#include <immintrin.h>
#include <stddef.h>
#include <stdint.h>

// Copies `n` 4x16-byte strips from 64-byte tile lines (`tile64`) into 4 linear
// destination rows (`dst + {0, 1, 2, 3} * row_pitch`) with lookahead prefetch.
void larp_c_detile_strip_4x16(
    const uint8_t* tile64,
    size_t block_mask,
    const uint16_t* col_strips,
    size_t n,
    size_t y_line,
    uint8_t* dst,
    size_t row_pitch
) {
    uint8_t* d0 = dst;
    uint8_t* d1 = dst + row_pitch;
    uint8_t* d2 = d1 + row_pitch;
    uint8_t* d3 = d2 + row_pitch;

    for (size_t i = 0; i < n; i++) {
        if (i + 4 < n) {
            size_t pf_idx = (y_line | (size_t)col_strips[i + 4]) & block_mask;
            _mm_prefetch((const char*)(tile64 + (pf_idx << 6)), _MM_HINT_T0);
        }
        size_t idx = (y_line | (size_t)col_strips[i]) & block_mask;
        const uint8_t* src = tile64 + (idx << 6);
        __m128i r0 = _mm_loadu_si128((const __m128i*)(src));
        __m128i r1 = _mm_loadu_si128((const __m128i*)(src + 16));
        __m128i r2 = _mm_loadu_si128((const __m128i*)(src + 32));
        __m128i r3 = _mm_loadu_si128((const __m128i*)(src + 48));
        _mm_storeu_si128((__m128i*)(d0 + (i << 4)), r0);
        _mm_storeu_si128((__m128i*)(d1 + (i << 4)), r1);
        _mm_storeu_si128((__m128i*)(d2 + (i << 4)), r2);
        _mm_storeu_si128((__m128i*)(d3 + (i << 4)), r3);
    }
}

// Inverse of `larp_c_detile_strip_4x16`: packs 4 linear rows into 64-byte tile lines.
void larp_c_tile_strip_4x16(
    uint8_t* tile64,
    size_t block_mask,
    const uint16_t* col_strips,
    size_t n,
    size_t y_line,
    const uint8_t* src,
    size_t row_pitch
) {
    const uint8_t* s0 = src;
    const uint8_t* s1 = src + row_pitch;
    const uint8_t* s2 = s1 + row_pitch;
    const uint8_t* s3 = s2 + row_pitch;

    for (size_t i = 0; i < n; i++) {
        size_t idx = (y_line | (size_t)col_strips[i]) & block_mask;
        uint8_t* dst = tile64 + (idx << 6);
        __m128i r0 = _mm_loadu_si128((const __m128i*)(s0 + (i << 4)));
        __m128i r1 = _mm_loadu_si128((const __m128i*)(s1 + (i << 4)));
        __m128i r2 = _mm_loadu_si128((const __m128i*)(s2 + (i << 4)));
        __m128i r3 = _mm_loadu_si128((const __m128i*)(s3 + (i << 4)));
        _mm_storeu_si128((__m128i*)(dst), r0);
        _mm_storeu_si128((__m128i*)(dst + 16), r1);
        _mm_storeu_si128((__m128i*)(dst + 32), r2);
        _mm_storeu_si128((__m128i*)(dst + 48), r3);
    }
}

// Copies `n` 2x16-byte strips from 32-byte tile chunks into 2 linear rows.
void larp_c_detile_strip_2_16(
    const uint8_t* tile32,
    size_t block_mask,
    const uint16_t* col_strips,
    size_t n,
    size_t y_chunk,
    uint8_t* dst,
    size_t row_pitch
) {
    uint8_t* d0 = dst;
    uint8_t* d1 = dst + row_pitch;
    for (size_t i = 0; i < n; i++) {
        if (i + 4 < n) {
            size_t pf_idx = (y_chunk | (size_t)col_strips[i + 4]) & block_mask;
            _mm_prefetch((const char*)(tile32 + (pf_idx << 5)), _MM_HINT_T0);
        }
        size_t idx = (y_chunk | (size_t)col_strips[i]) & block_mask;
        const uint8_t* src = tile32 + (idx << 5);
        __m128i r0 = _mm_loadu_si128((const __m128i*)(src));
        __m128i r1 = _mm_loadu_si128((const __m128i*)(src + 16));
        _mm_storeu_si128((__m128i*)(d0 + (i << 4)), r0);
        _mm_storeu_si128((__m128i*)(d1 + (i << 4)), r1);
    }
}

// Copies `n` 2x32-byte strips from 64-byte tile chunks into 2 linear rows via AVX2.
void larp_c_detile_strip_2_32(
    const uint8_t* tile64,
    size_t block_mask,
    const uint16_t* col_strips,
    size_t n,
    size_t y_chunk,
    uint8_t* dst,
    size_t row_pitch
) {
    uint8_t* d0 = dst;
    uint8_t* d1 = dst + row_pitch;
    for (size_t i = 0; i < n; i++) {
        if (i + 4 < n) {
            size_t pf_idx = (y_chunk | (size_t)col_strips[i + 4]) & block_mask;
            _mm_prefetch((const char*)(tile64 + (pf_idx << 6)), _MM_HINT_T0);
        }
        size_t idx = (y_chunk | (size_t)col_strips[i]) & block_mask;
        const uint8_t* src = tile64 + (idx << 6);
        __m256i r0 = _mm256_loadu_si256((const __m256i*)(src));
        __m256i r1 = _mm256_loadu_si256((const __m256i*)(src + 32));
        _mm256_storeu_si256((__m256i*)(d0 + (i << 5)), r0);
        _mm256_storeu_si256((__m256i*)(d1 + (i << 5)), r1);
    }
}
