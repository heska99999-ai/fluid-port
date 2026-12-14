//! Fast BMI2 + SSE2 BC7 block decoder (`LARP_BCPACK_BC7`, default auto-enabled
//! on Intel and AMD Zen 3+ with hardware 3-cycle `PEXT`). The same records as
//! [`super::bc7`], the exact same bytes out: a block's endpoints are rebuilt
//! one row of eight 16-bit values at a time (SSE2), its indices summed four
//! bits a pixel in two words, and the block packed with `PEXT` from
//! control-word layouts made once from the tables, instead of a value and a
//! branch at a time.
//!
//! From LarpCeption (github.com/larpalpatin/LarpCeption, GPL-3.0; commit
//! 9b9beb9, `crates/larp-formats/src/bcpack/bc7_fast.rs`), which took it from
//! larp-xmem-gfx1031; fitted to this decoder's record loop with CPUID gating
//! for hardware vs microcoded BMI2.

use std::arch::x86_64::*;
use std::sync::OnceLock;

use super::{
    ANCHOR2, ANCHOR3A, ANCHOR3B, BC7_INDEX, Bc7Ep, Bc7Ix, Bits, Error, HISTORY, Tables,
    bc7_precision, pbits, pick, references,
};

/// Decodes the x86 effective CPU family from CPUID leaf 1 `EAX`.
fn effective_family(eax: u32) -> u32 {
    let base = (eax >> 8) & 0xF;
    if base == 0xF {
        base + ((eax >> 20) & 0xFF)
    } else {
        base
    }
}

/// Returns `false` only for `AuthenticAMD` CPUs with effective family `<= 0x17`
/// (Excavator / Zen 1 / Zen+ / Zen 2), where `PEXT`/`PDEP` are microcoded
/// (~18 cycles). AMD Zen 3 (family `0x19`, e.g. Ryzen 7 5700X), Zen 4/5
/// (`0x19`/`0x1A`), and Intel Haswell+ execute `PEXT` in hardware (3 cycles).
fn vendor_has_fast_bmi2(vendor: &[u8; 12], family: u32) -> bool {
    !(vendor == b"AuthenticAMD" && family <= 0x17)
}

/// Checks via CPUID leaf 0 and leaf 1 whether this CPU has fast hardware BMI2.
fn has_fast_hardware_bmi2() -> bool {
    let leaf0 = __cpuid(0);
    if leaf0.eax < 1 {
        return false;
    }
    let mut vendor = [0u8; 12];
    vendor[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());
    let leaf1 = __cpuid(1);
    vendor_has_fast_bmi2(&vendor, effective_family(leaf1.eax))
}

fn parse_on(asked: Option<&str>, has_bmi2: bool, fast_bmi2: bool) -> bool {
    let normalized = asked.map(|v| v.trim().to_ascii_lowercase());
    match normalized.as_deref() {
        Some("0" | "off" | "false" | "scalar") => false,
        Some("1" | "on" | "true" | "fast") => has_bmi2,
        _ => has_bmi2 && fast_bmi2,
    }
}

/// Whether the BMI2 BC7 decoder is enabled for this process (asked once).
///
/// - `LARP_BCPACK_BC7=0|off|false|scalar` forces scalar.
/// - `LARP_BCPACK_BC7=1|on|true|fast` enables whenever BMI2 is available.
/// - Default (unset/empty): enabled when BMI2 is present and hardware-fast
///   (Intel Haswell+, AMD Zen 3+ family `>= 0x19`).
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("LARP_BCPACK_BC7").ok();
        let has_bmi2 = std::arch::is_x86_feature_detected!("bmi2");
        let fast_bmi2 = has_bmi2 && has_fast_hardware_bmi2();
        parse_on(asked.as_deref(), has_bmi2, fast_bmi2)
    })
}

// Indices in the history are left-aligned in 4-bit fields, one per pixel.
const INDEX_HIGH: u64 = 0x8888_8888_8888_8888;

/// A block's endpoints and its two index sets, 4 bits a pixel.
#[derive(Clone, Copy, Default)]
pub(super) struct History {
    ep: Bc7Ep,
    ix: [u64; 2],
}

impl History {
    fn from_dictionary(&(ep, ix): &(Bc7Ep, Bc7Ix)) -> Self {
        let ix = std::array::from_fn(|set| {
            let width = ix.bits[set];
            if !(1..=16).contains(&width) {
                return 0;
            }
            ix.ix[set].iter().enumerate().fold(0, |packed, (p, &v)| {
                let index = (v as u16) << (16 - width) >> 12;
                packed | u64::from(index) << (4 * p)
            })
        });
        Self { ep, ix }
    }
}

/// What a control word decides, worked out once.
pub(super) struct Control {
    ctrl: u16,
    subsets: usize,
    order: [usize; 4],
    scale: [u16; 8],
    mask: [u16; 8],
    fields: [u64; 4],
    field_bits: [u32; 4],
    pbit_mask: u64,
    pbit_count: u32,
    prefix: Bits,
    index_order: [usize; 2],
    index_bits: [u8; 2],
    index_masks: [u64; 2],
    index_live: [u64; 2],
}

impl Control {
    fn new(ctrl: u16) -> Self {
        let mode = ctrl & 7;
        let subsets = usize::from((ctrl & 0xff) >> 6);
        let part = usize::from(ctrl >> 8 & 63);
        let rot = usize::from(ctrl >> 3 & 3);
        let prec = bc7_precision(ctrl);
        let scale = std::array::from_fn(|k| {
            let p = prec[k / 2];
            if p == 0 { 0 } else { 1 << (16 - p) }
        });
        let mask = scale.map(|s: u16| s.wrapping_neg());
        let mut order = [0, 1, 2, 3];
        if rot != 0 {
            order.swap(3, rot - 1);
        }
        let fields = std::array::from_fn(|ch| {
            let p = mask[ch * 2];
            let p = p & !if ch == 0 && pbits(mode) { scale[0] } else { 0 };
            let mut value = u64::from(p).wrapping_mul(0x0001_0001_0001_0001);
            if subsets <= 1 {
                value &= if subsets == 1 { 0xffff_ffff } else { 0 };
            }
            value
        });
        let field_bits = fields.map(u64::count_ones);
        let pbit_pattern = match mode {
            1 => 0x0000_0001_0000_0001,
            m if pbits(m) => 0x0001_0001_0001_0001,
            _ => 0,
        };
        let pbit_pattern = pbit_pattern
            & match subsets {
                0 => 0,
                1 => 0xffff_ffff,
                _ => u64::MAX,
            };
        // Even a control word with zero red precision still reserves its p-bits.
        let pbit_mask = pbit_pattern * u64::from(scale[0]);
        let pbit_count = pbit_pattern.count_ones();

        let mut prefix = Bits::default();
        prefix.put(1 << mode, u32::from(mode) + 1);
        match mode {
            0 => prefix.put(part as u64, 4),
            1 | 2 | 3 | 7 => prefix.put(part as u64, 6),
            4 => {
                prefix.put(rot as u64, 2);
                prefix.put(u64::from(ctrl >> 5 & 1), 1);
            }
            5 => prefix.put(rot as u64, 2),
            _ => {}
        }
        let anchors = 8 | match subsets {
            2 => 8u64 << (4 * ANCHOR2[part]),
            3 => (8u64 << (4 * ANCHOR3A[part])) | (8u64 << (4 * ANCHOR3B[part])),
            _ => 0,
        };
        let index_order = if mode == 4 { [1, 0] } else { [0, 1] };
        let index_bits = BC7_INDEX[usize::from(mode)];
        let index_live = index_bits.map(|bits| ((15 << (4 - bits)) & 15) * 0x1111_1111_1111_1111);
        let index_masks = index_live.map(|mask| mask & !anchors);
        Self {
            ctrl,
            subsets,
            order,
            scale,
            mask,
            fields,
            field_bits,
            pbit_mask,
            pbit_count,
            prefix,
            index_order,
            index_bits,
            index_masks,
            index_live,
        }
    }
}

/// Cached precomputed BC7 tables stored inside `Tables`.
pub(super) type Packed = (Vec<Control>, Vec<History>);

/// The controls and dictionary of `t`, made the first time (per tables).
fn packed(t: &Tables) -> &Packed {
    t.packed_bc7.get_or_init(|| {
        (
            t.ctrl7.iter().copied().map(Control::new).collect(),
            t.bc7.iter().map(History::from_dictionary).collect(),
        )
    })
}

/// [`super::bc7`] on BMI2. Only call where [`on`] says so.
pub(super) fn blocks<'a>(
    records: impl Iterator<Item = &'a [u8]>,
    out: impl Iterator<Item = &'a mut [u8]>,
    t: &Tables,
) -> Result<(), Error> {
    let (controls, dictionary) = packed(t);
    let mut history = [History::default(); HISTORY];
    for (i, (s, block)) in records.zip(out).enumerate() {
        let s: &[u8; 32] = s
            .try_into()
            .map_err(|_| Error("BC7 record is not 32 bytes"))?;
        // SAFETY: `on` found BMI2; SSE2 is baseline on x86_64.
        unsafe { decode_block(i, s, block, controls, dictionary, &mut history)? };
    }
    Ok(())
}

const INDEX_RESIDUAL: [[[u8; 256]; 2]; 3] = {
    let mut table = [[[0; 256]; 2]; 3];
    let mut i = 0;
    while i < 256 {
        let mut even = 0u8;
        let mut odd = 0u8;
        let mut b = 0;
        while b < 4 {
            even |= ((i >> (2 * b) & 1) << b) as u8;
            odd |= ((i >> (2 * b + 1) & 1) << b) as u8;
            b += 1;
        }
        let even = (even >> 1) ^ (even & 1).wrapping_neg();
        let odd = (odd >> 1) ^ (odd & 1).wrapping_neg();
        let mut bits = 0;
        while bits < 3 {
            let a = (even << (2 - bits)) & 15;
            let b = (odd << (2 - bits)) & 15;
            table[bits][0][i] = a | (b << 4);
            table[bits][1][i] = b | (a << 4);
            bits += 1;
        }
        i += 1;
    }
    table
};

fn indices(s: &[u8; 32], set: usize, bits: u8, base: u64, live: u64) -> u64 {
    let order = if set == 0 {
        [22, 23, 24, 25, 26, 27, 28, 29]
    } else {
        [12, 13, 14, 15, 16, 17, 20, 21]
    };
    let t = &INDEX_RESIDUAL[usize::from(bits - 2)];
    let residual = u64::from_le_bytes(std::array::from_fn(|p| {
        t[usize::from(p < 6)][usize::from(s[order[p]])]
    }));
    // Each carry from the low three bits stays within its original field.
    let sum = ((base & !INDEX_HIGH) + (residual & !INDEX_HIGH)) ^ ((base ^ residual) & INDEX_HIGH);
    sum & live
}

#[inline]
fn row_bits(row: [u16; 8]) -> __m128i {
    // SAFETY: both types are 16 bytes and all bit patterns are valid.
    unsafe { std::mem::transmute(row) }
}

// The caller checks BMI2 at runtime. SSE2 is baseline for x86_64.
#[target_feature(enable = "bmi2,sse2")]
fn decode_block(
    i: usize,
    s: &[u8; 32],
    block: &mut [u8],
    controls: &[Control],
    dictionary: &[History],
    history: &mut [History; HISTORY],
) -> Result<(), Error> {
    let zero = History::default();
    let (ep_ref, ix_ref) = references(s, true);
    let control = &controls[usize::from(s[31] & 15) << 5 | usize::from(s[30] & 31)];
    if control.ctrl == 0 {
        return Err(Error("unused BC7 control code"));
    }
    let base = &pick(i, ep_ref, history, dictionary, &zero).ep;
    let common = control.subsets.min(usize::from((base.ctrl & 0xff) >> 6));
    let three = control.subsets == 3;
    let mut ep = Bc7Ep {
        ctrl: control.ctrl,
        ..Default::default()
    };
    let scale = row_bits(control.scale);
    let mask = row_bits(control.mask);
    if control.subsets > 0 {
        let raw = [
            s[4],
            s[5],
            s[6],
            s[7],
            s[8],
            s[9],
            if three { 0 } else { s[10] },
            if three { 0 } else { s[11] },
        ];
        ep.rows[0] = reconstruct_row(raw, base.rows[0], scale, mask);
    }
    if control.subsets > 1 {
        let raw = [
            s[12],
            s[13],
            s[14],
            s[15],
            s[16],
            s[17],
            if three { 0 } else { s[18] },
            if three { 0 } else { s[19] },
        ];
        ep.rows[1] = reconstruct_row(raw, base.rows[usize::from(common > 1)], scale, mask);
    }
    if three {
        // In three-subset modes the first two rows have only RGB.
        let raw = [s[20], s[21], s[10], s[11], s[18], s[19], 0, 0];
        ep.rows[2] = reconstruct_row(raw, base.rows[if common == 3 { 2 } else { 0 }], scale, mask);
    }
    let rx = &pick(i, ix_ref, history, dictionary, &zero).ix;
    let ix = std::array::from_fn(|set| {
        let bits = control.index_bits[set];
        if bits != 0 {
            indices(s, set, bits, rx[set], control.index_live[set])
        } else {
            0
        }
    });
    history[i % HISTORY] = History { ep, ix };
    block.copy_from_slice(&pack(control, &ep, ix));
    Ok(())
}

#[inline]
#[target_feature(enable = "sse2")]
fn reconstruct_row(raw: [u8; 8], base: [u16; 8], scale: __m128i, mask: __m128i) -> [u16; 8] {
    let zero = _mm_setzero_si128();
    let bytes = _mm_unpacklo_epi8(_mm_cvtsi64_si128(i64::from_le_bytes(raw)), zero);
    let sign = _mm_sub_epi16(zero, _mm_and_si128(bytes, _mm_set1_epi16(1)));
    let residual = _mm_xor_si128(_mm_srli_epi16::<1>(bytes), sign);
    let sum = _mm_add_epi16(row_bits(base), _mm_mullo_epi16(residual, scale));
    // SAFETY: both types are 16 bytes and all bit patterns are valid.
    unsafe { std::mem::transmute(_mm_and_si128(sum, mask)) }
}

#[inline]
#[target_feature(enable = "bmi2")]
fn pack(control: &Control, ep: &Bc7Ep, ix: [u64; 2]) -> [u8; 16] {
    // PEXT also removes each anchor pixel's omitted index bit.
    let mut w = Bits {
        v: control.prefix.v,
        at: control.prefix.at,
    };
    let pair = |row: usize, ch: usize| {
        u64::from(ep.rows[row][2 * ch]) | u64::from(ep.rows[row][2 * ch + 1]) << 16
    };
    let pair01 = |ch| pair(0, ch) | pair(1, ch) << 32;
    let three = control.subsets == 3;

    for ch in control.order {
        let mask = control.fields[ch];
        let mut code = _pext_u64(pair01(ch), mask);
        let mut n = control.field_bits[ch];
        if three {
            let third = mask & 0xffff_ffff;
            code |= _pext_u64(pair(2, ch), third) << n;
            n += third.count_ones();
        }
        put(&mut w, code, n);
    }
    let mask = control.pbit_mask;
    let mut pbits = _pext_u64(pair01(0), mask);
    let mut count = control.pbit_count;
    if three {
        let third = mask & 0xffff_ffff;
        pbits |= _pext_u64(pair(2, 0), third) << count;
        count += count / 2;
    }
    put(&mut w, pbits, count);
    for set in control.index_order {
        let mask = control.index_masks[set];
        put(&mut w, _pext_u64(ix[set], mask), mask.count_ones());
    }
    w.v.to_le_bytes()
}

#[inline]
fn put(w: &mut Bits, v: u64, n: u32) {
    if w.at < 128 {
        w.v |= u128::from(v) << w.at;
    }
    w.at += n;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bcpack::{BUILTIN, Tables, bc7};

    #[test]
    fn parse_on_respects_env_and_hardware_bmi2_gating() {
        for off in ["0", "off", "OFF", "false", "False", "scalar", " SCALAR "] {
            assert!(!parse_on(Some(off), true, true), "off={off:?}");
        }
        for force in ["1", "on", "ON", "true", "True", "fast", " FAST "] {
            assert!(parse_on(Some(force), true, false), "force with slow bmi2={force:?}");
            assert!(!parse_on(Some(force), false, false), "force without bmi2={force:?}");
        }
        // Default (unset / empty): requires both BMI2 and hardware-fast BMI2.
        assert!(parse_on(None, true, true));
        assert!(parse_on(Some(""), true, true));
        assert!(!parse_on(None, true, false));
        assert!(!parse_on(Some(""), true, false));
        assert!(!parse_on(None, false, false));
    }

    #[test]
    fn vendor_family_gating_excludes_only_pre_zen3_amd() {
        // Zen 2 (0x17) and Bulldozer/Excavator (0x15): microcoded PEXT -> false.
        assert!(!vendor_has_fast_bmi2(b"AuthenticAMD", 0x15));
        assert!(!vendor_has_fast_bmi2(b"AuthenticAMD", 0x17));
        // Zen 3 (0x19, e.g. Ryzen 7 5700X) and Zen 4/5 (0x1A): hardware PEXT -> true.
        assert!(vendor_has_fast_bmi2(b"AuthenticAMD", 0x19));
        assert!(vendor_has_fast_bmi2(b"AuthenticAMD", 0x1A));
        // Intel Haswell+ (family 6) and other vendors -> true.
        assert!(vendor_has_fast_bmi2(b"GenuineIntel", 0x06));
        assert!(vendor_has_fast_bmi2(b"GenuineIntel", 0x17));

        // Verify CPUID leaf 1 EAX family decoding: base=0xF + ext=0x08 => 0x17 (Zen 2);
        // base=0xF + ext=0x0A => 0x19 (Zen 3); base=0x6 => 0x06 (Intel).
        assert_eq!(effective_family((0x08 << 20) | (0x0F << 8)), 0x17);
        assert_eq!(effective_family((0x0A << 20) | (0x0F << 8)), 0x19);
        assert_eq!(effective_family((0x0B << 20) | (0x0F << 8)), 0x1A);
        assert_eq!(effective_family((0x00 << 20) | (0x06 << 8)), 0x06);
    }

    #[test]
    fn fast_bc7_matches_scalar_byte_for_byte_across_all_modes_and_controls() {
        if !std::arch::is_x86_feature_detected!("bmi2") {
            return;
        }
        let tables = Tables::parse_with(BUILTIN, false).unwrap();

        // Collect every active control code in `tables.ctrl7` and verify all 8 BC7 modes
        // (0..=7), rotations (0..=3), p-bits, and 1/2/3 subsets are represented.
        let valid_codes: Vec<usize> = tables
            .ctrl7
            .iter()
            .enumerate()
            .filter_map(|(idx, &ctrl)| (ctrl != 0).then_some(idx))
            .collect();
        let mut seen_modes = [false; 8];
        let mut seen_rots = [false; 4];
        let mut seen_subsets = [false; 4];
        for &code in &valid_codes {
            let ctrl = tables.ctrl7[code];
            seen_modes[usize::from(ctrl & 7)] = true;
            seen_rots[usize::from((ctrl >> 3) & 3)] = true;
            let subsets = usize::from((ctrl & 0xff) >> 6);
            if subsets < seen_subsets.len() {
                seen_subsets[subsets] = true;
            }
        }
        assert_eq!(seen_modes, [true; 8], "all 8 BC7 modes must be exercised");
        assert_eq!(seen_rots, [true; 4], "all 4 BC7 rotations must be exercised");
        assert!(seen_subsets[1] && seen_subsets[2] && seen_subsets[3], "1/2/3 subsets must be exercised");

        // Build deterministic 32-byte records covering every valid control code multiple times
        // across zero refs, dictionary refs, and rolling history refs (past 256-entry wrap).
        let total = valid_codes.len() * 3;
        let mut records = Vec::with_capacity(total * 32);
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next_u8 = || -> u8 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        };
        for round in 0..3usize {
            for (k, &code) in valid_codes.iter().enumerate() {
                let mut rec = [0u8; 32];
                for byte in &mut rec[..30] {
                    *byte = next_u8();
                }
                // Round 0: mix of zero ref and dictionary refs; rounds 1-2: history & dict refs.
                if round == 0 && k % 5 == 0 {
                    rec[0] = 0;
                    rec[1] = 0;
                    rec[2] = 0;
                    rec[3] = 0;
                } else {
                    rec[0] &= 0x0f;
                    rec[1] &= 0x0f;
                    rec[2] &= 0x0f;
                    rec[3] &= 0x0f;
                }
                rec[30] = (code & 31) as u8;
                rec[31] = ((code >> 5) & 15) as u8;
                records.extend_from_slice(&rec);
            }
        }

        let mut scalar_out = vec![0u8; total * 16];
        let mut fast_out = vec![0u8; total * 16];
        bc7(records.chunks_exact(32), scalar_out.chunks_exact_mut(16), &tables).unwrap();
        blocks(records.chunks_exact(32), fast_out.chunks_exact_mut(16), &tables).unwrap();

        for idx in 0..total {
            let a = &scalar_out[idx * 16..(idx + 1) * 16];
            let b = &fast_out[idx * 16..(idx + 1) * 16];
            assert_eq!(a, b, "BC7 mismatch at block {idx} (code={})", valid_codes[idx % valid_codes.len()]);
        }
    }
}
