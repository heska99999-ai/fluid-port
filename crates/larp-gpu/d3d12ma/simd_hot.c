// Native C + AVX2 hot-path kernels for larp-gpu (100% lossless, bit-exact).
//
// Compiled with MSVC `/O2 /arch:AVX2` (or GCC/Clang `-O3 -mavx2`) via
// `crates/larp-gpu/build.rs`. Every entry point has an exact Rust fallback
// guarded by `LARP_C_SIMD` (default ON; `LARP_C_SIMD=0` disables for A/B).

#include <immintrin.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef _MSC_VER
#include <intrin.h>
#endif

static inline uint32_t larp_ctz32(uint32_t x) {
#ifdef _MSC_VER
    unsigned long idx;
    _BitScanForward(&idx, x);
    return (uint32_t)idx;
#else
    return (uint32_t)__builtin_ctz(x);
#endif
}

static inline uint32_t larp_bsr32(uint32_t x) {
#ifdef _MSC_VER
    unsigned long idx;
    _BitScanReverse(&idx, x);
    return (uint32_t)idx;
#else
    return (uint32_t)(31 - __builtin_clz(x));
#endif
}

// Non-temporal threshold: below 4 KiB temporal stores have lower latency and
// avoid sfence overhead; at >= 4 KiB streaming stores avoid polluting L1/L2/L3
// on Ryzen/Intel CPUs during write-combined / staging uploads.
#define LARP_NT_THRESHOLD 4096u

// Fast sequential copy into write-combined or large staging memory.
// Uses 32-byte aligned AVX2 `_mm256_stream_si256` + `_mm_sfence()` for
// transfers >= 4 KiB, and 128-byte unrolled `vmovdqu` for 128..4095 bytes.
void larp_c_copy_wc_nt(uint8_t* dst, const uint8_t* src, size_t len) {
    if (len == 0) {
        return;
    }
    if (len < 128) {
        memcpy(dst, src, len);
        return;
    }

    if (len >= LARP_NT_THRESHOLD) {
        // Align `dst` up to a 32-byte boundary for `_mm256_stream_si256`.
        uintptr_t mis = (uintptr_t)dst & 31u;
        if (mis != 0) {
            size_t head = 32u - (size_t)mis;
            memcpy(dst, src, head);
            dst += head;
            src += head;
            len -= head;
        }

        while (len >= 128) {
            _mm_prefetch((const char*)(src + 512), _MM_HINT_NTA);
            __m256i v0 = _mm256_loadu_si256((const __m256i*)(src));
            __m256i v1 = _mm256_loadu_si256((const __m256i*)(src + 32));
            __m256i v2 = _mm256_loadu_si256((const __m256i*)(src + 64));
            __m256i v3 = _mm256_loadu_si256((const __m256i*)(src + 96));
            _mm256_stream_si256((__m256i*)(dst), v0);
            _mm256_stream_si256((__m256i*)(dst + 32), v1);
            _mm256_stream_si256((__m256i*)(dst + 64), v2);
            _mm256_stream_si256((__m256i*)(dst + 96), v3);
            src += 128;
            dst += 128;
            len -= 128;
        }
        while (len >= 32) {
            __m256i v = _mm256_loadu_si256((const __m256i*)src);
            _mm256_stream_si256((__m256i*)dst, v);
            src += 32;
            dst += 32;
            len -= 32;
        }
        if (len > 0) {
            memcpy(dst, src, len);
        }
        _mm_sfence();
        return;
    }

    while (len >= 128) {
        __m256i v0 = _mm256_loadu_si256((const __m256i*)(src));
        __m256i v1 = _mm256_loadu_si256((const __m256i*)(src + 32));
        __m256i v2 = _mm256_loadu_si256((const __m256i*)(src + 64));
        __m256i v3 = _mm256_loadu_si256((const __m256i*)(src + 96));
        _mm256_storeu_si256((__m256i*)(dst), v0);
        _mm256_storeu_si256((__m256i*)(dst + 32), v1);
        _mm256_storeu_si256((__m256i*)(dst + 64), v2);
        _mm256_storeu_si256((__m256i*)(dst + 96), v3);
        src += 128;
        dst += 128;
        len -= 128;
    }
    while (len >= 32) {
        __m256i v = _mm256_loadu_si256((const __m256i*)src);
        _mm256_storeu_si256((__m256i*)dst, v);
        src += 32;
        dst += 32;
        len -= 32;
    }
    if (len > 0) {
        memcpy(dst, src, len);
    }
}

// Returns the byte offset of the first differing byte in `a[0..len]` vs
// `b[0..len]`, or `len` when both buffers are identical.
size_t larp_c_first_diff(const uint8_t* a, const uint8_t* b, size_t len) {
    size_t pos = 0;

    while (pos + 128 <= len) {
        __m256i eq0 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + pos)),
            _mm256_loadu_si256((const __m256i*)(b + pos)));
        __m256i eq1 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + pos + 32)),
            _mm256_loadu_si256((const __m256i*)(b + pos + 32)));
        __m256i eq2 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + pos + 64)),
            _mm256_loadu_si256((const __m256i*)(b + pos + 64)));
        __m256i eq3 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + pos + 96)),
            _mm256_loadu_si256((const __m256i*)(b + pos + 96)));
        __m256i all = _mm256_and_si256(_mm256_and_si256(eq0, eq1), _mm256_and_si256(eq2, eq3));
        if ((uint32_t)_mm256_movemask_epi8(all) != 0xFFFFFFFFu) {
            uint32_t m0 = ~(uint32_t)_mm256_movemask_epi8(eq0);
            if (m0 != 0) return pos + larp_ctz32(m0);
            uint32_t m1 = ~(uint32_t)_mm256_movemask_epi8(eq1);
            if (m1 != 0) return pos + 32u + larp_ctz32(m1);
            uint32_t m2 = ~(uint32_t)_mm256_movemask_epi8(eq2);
            if (m2 != 0) return pos + 64u + larp_ctz32(m2);
            uint32_t m3 = ~(uint32_t)_mm256_movemask_epi8(eq3);
            return pos + 96u + larp_ctz32(m3);
        }
        pos += 128;
    }

    while (pos + 32 <= len) {
        __m256i eq = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + pos)),
            _mm256_loadu_si256((const __m256i*)(b + pos)));
        uint32_t diff = ~(uint32_t)_mm256_movemask_epi8(eq);
        if (diff != 0) {
            return pos + larp_ctz32(diff);
        }
        pos += 32;
    }

    while (pos < len) {
        if (a[pos] != b[pos]) {
            return pos;
        }
        pos++;
    }
    return len;
}

// Returns the byte offset of the last differing byte in `a[0..len]` vs
// `b[0..len]`, or `len` when both buffers are identical.
size_t larp_c_last_diff(const uint8_t* a, const uint8_t* b, size_t len) {
    size_t pos = len;
    size_t tail = len & 31u;
    while (tail > 0) {
        pos--;
        if (a[pos] != b[pos]) {
            return pos;
        }
        tail--;
    }

    while (pos >= 128) {
        size_t base = pos - 128;
        __m256i eq0 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + base)),
            _mm256_loadu_si256((const __m256i*)(b + base)));
        __m256i eq1 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + base + 32)),
            _mm256_loadu_si256((const __m256i*)(b + base + 32)));
        __m256i eq2 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + base + 64)),
            _mm256_loadu_si256((const __m256i*)(b + base + 64)));
        __m256i eq3 = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + base + 96)),
            _mm256_loadu_si256((const __m256i*)(b + base + 96)));
        __m256i all = _mm256_and_si256(_mm256_and_si256(eq0, eq1), _mm256_and_si256(eq2, eq3));
        if ((uint32_t)_mm256_movemask_epi8(all) != 0xFFFFFFFFu) {
            uint32_t m3 = ~(uint32_t)_mm256_movemask_epi8(eq3);
            if (m3 != 0) return base + 96u + larp_bsr32(m3);
            uint32_t m2 = ~(uint32_t)_mm256_movemask_epi8(eq2);
            if (m2 != 0) return base + 64u + larp_bsr32(m2);
            uint32_t m1 = ~(uint32_t)_mm256_movemask_epi8(eq1);
            if (m1 != 0) return base + 32u + larp_bsr32(m1);
            uint32_t m0 = ~(uint32_t)_mm256_movemask_epi8(eq0);
            return base + larp_bsr32(m0);
        }
        pos = base;
    }

    while (pos >= 32) {
        pos -= 32;
        __m256i eq = _mm256_cmpeq_epi8(
            _mm256_loadu_si256((const __m256i*)(a + pos)),
            _mm256_loadu_si256((const __m256i*)(b + pos)));
        uint32_t diff = ~(uint32_t)_mm256_movemask_epi8(eq);
        if (diff != 0) {
            return pos + larp_bsr32(diff);
        }
    }

    return len;
}

// Decodes `n` descriptor-table layout words from `src` into `dst`:
//   index = (word >> 16) & 0x3FF
//   dst[i] = index | class_bits
// Returns the maximum `index` seen (or 0 when `n == 0`).
uint32_t larp_c_decode_table_run(
    const uint32_t* src,
    uint32_t* dst,
    size_t n,
    uint32_t class_bits
) {
    size_t i = 0;
    uint32_t highest = 0;

    if (n >= 8) {
        __m256i vmask = _mm256_set1_epi32(0x3FF);
        __m256i vcls = _mm256_set1_epi32((int32_t)class_bits);
        __m256i vmax = _mm256_setzero_si256();

        while (i + 8 <= n) {
            __m256i words = _mm256_loadu_si256((const __m256i*)(src + i));
            __m256i idx = _mm256_and_si256(_mm256_srli_epi32(words, 16), vmask);
            vmax = _mm256_max_epu32(vmax, idx);
            __m256i out = _mm256_or_si256(idx, vcls);
            _mm256_storeu_si256((__m256i*)(dst + i), out);
            i += 8;
        }

        __m128i hi = _mm256_extracti128_si256(vmax, 1);
        __m128i lo = _mm256_castsi256_si128(vmax);
        __m128i m = _mm_max_epu32(lo, hi);
        m = _mm_max_epu32(m, _mm_shuffle_epi32(m, _MM_SHUFFLE(1, 0, 3, 2)));
        m = _mm_max_epu32(m, _mm_shuffle_epi32(m, _MM_SHUFFLE(2, 3, 0, 1)));
        highest = (uint32_t)_mm_cvtsi128_si32(m);
    }

    while (i < n) {
        uint32_t word;
        memcpy(&word, src + i, sizeof(uint32_t));
        uint32_t idx = (word >> 16) & 0x3FFu;
        if (idx > highest) {
            highest = idx;
        }
        dst[i] = idx | class_bits;
        i++;
    }

    return highest;
}

// 256-byte block AVX2 diff scanner with 1-block gap coalescing (exact match for
// `shadow::bufobj_dirty_spans`). Writes `[start, end)` pairs into `out_pairs`
// (`2 * count` elements). Returns `SIZE_MAX` if `out_cap` is exceeded so caller
// can retry with a larger buffer without ever truncating.
size_t larp_c_bufobj_dirty_spans(
    const uint8_t* prev,
    const uint8_t* cur,
    size_t len,
    size_t* out_pairs,
    size_t out_cap
) {
    const size_t BLOCK = 256u;
    size_t count = 0;
    size_t pos = 0;

    while (pos + BLOCK <= len) {
        _mm_prefetch((const char*)(prev + pos + 512), _MM_HINT_T0);
        _mm_prefetch((const char*)(cur + pos + 512), _MM_HINT_T0);

        const uint8_t* p0 = prev + pos;
        const uint8_t* c0 = cur + pos;
        __m256i eq0 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0)), _mm256_loadu_si256((const __m256i*)(c0)));
        __m256i eq1 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 32)), _mm256_loadu_si256((const __m256i*)(c0 + 32)));
        __m256i eq2 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 64)), _mm256_loadu_si256((const __m256i*)(c0 + 64)));
        __m256i eq3 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 96)), _mm256_loadu_si256((const __m256i*)(c0 + 96)));
        __m256i eq4 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 128)), _mm256_loadu_si256((const __m256i*)(c0 + 128)));
        __m256i eq5 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 160)), _mm256_loadu_si256((const __m256i*)(c0 + 160)));
        __m256i eq6 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 192)), _mm256_loadu_si256((const __m256i*)(c0 + 192)));
        __m256i eq7 = _mm256_cmpeq_epi8(_mm256_loadu_si256((const __m256i*)(p0 + 224)), _mm256_loadu_si256((const __m256i*)(c0 + 224)));

        __m256i a = _mm256_and_si256(_mm256_and_si256(eq0, eq1), _mm256_and_si256(eq2, eq3));
        __m256i b = _mm256_and_si256(_mm256_and_si256(eq4, eq5), _mm256_and_si256(eq6, eq7));
        size_t end = pos + BLOCK;
        if ((uint32_t)_mm256_movemask_epi8(_mm256_and_si256(a, b)) != 0xFFFFFFFFu) {
            if (count > 0 && pos <= out_pairs[2 * count - 1] + BLOCK) {
                out_pairs[2 * count - 1] = end;
            } else {
                if (count >= out_cap) {
                    return (size_t)-1;
                }
                out_pairs[2 * count] = pos;
                out_pairs[2 * count + 1] = end;
                count++;
            }
        }
        pos = end;
    }

    if (pos < len) {
        if (memcmp(prev + pos, cur + pos, len - pos) != 0) {
            if (count > 0 && pos <= out_pairs[2 * count - 1] + BLOCK) {
                out_pairs[2 * count - 1] = len;
            } else {
                if (count >= out_cap) {
                    return (size_t)-1;
                }
                out_pairs[2 * count] = pos;
                out_pairs[2 * count + 1] = len;
                count++;
            }
        }
    }

    return count;
}

// Backward AVX2 interval-overlap scan over a contiguous slice of monotonic
// `(seq, c_start, c_end)` u64 triples (`n` triples = `3 * n` u64s).
// Returns:
//   1 = found an entry with `seq > stamp && c_start < end && start < c_end`
//   2 = encountered `seq <= stamp` (no match; caller need not scan older slices)
//   0 = scanned entire slice with `seq > stamp` and found no match
int larp_c_met_in_slice(
    const uint64_t* triples,
    size_t n,
    uint64_t stamp,
    uint64_t start,
    uint64_t end
) {
    if (n == 0) {
        return 0;
    }
    const __m256i bias = _mm256_set1_epi64x((int64_t)0x8000000000000000ULL);
    const __m256i v_start_b = _mm256_set1_epi64x((int64_t)(start ^ 0x8000000000000000ULL));
    const __m256i v_end_b = _mm256_set1_epi64x((int64_t)(end ^ 0x8000000000000000ULL));

    size_t i = n;
    while (i >= 4) {
        const uint64_t* p = triples + (i - 4) * 3;
        // Entries are monotonic in `seq`: if the oldest of these 4 has
        // `seq <= stamp`, fall through to the exact scalar tail.
        if (p[0] <= stamp) {
            break;
        }
        __m256i v_cs = _mm256_xor_si256(
            _mm256_setr_epi64x((int64_t)p[1], (int64_t)p[4], (int64_t)p[7], (int64_t)p[10]),
            bias);
        __m256i v_ce = _mm256_xor_si256(
            _mm256_setr_epi64x((int64_t)p[2], (int64_t)p[5], (int64_t)p[8], (int64_t)p[11]),
            bias);
        __m256i lt1 = _mm256_cmpgt_epi64(v_end_b, v_cs);
        __m256i lt2 = _mm256_cmpgt_epi64(v_ce, v_start_b);
        __m256i hit = _mm256_and_si256(lt1, lt2);
        if (!_mm256_testz_si256(hit, hit)) {
            return 1;
        }
        i -= 4;
    }

    while (i > 0) {
        i--;
        const uint64_t* p = triples + i * 3;
        if (p[0] <= stamp) {
            return 2;
        }
        if (p[1] < end && start < p[2]) {
            return 1;
        }
    }

    return 0;
}
