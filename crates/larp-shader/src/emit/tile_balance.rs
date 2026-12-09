//! `CS_ShadowTileBalanceRTCost` (`7b2c3c1db2298f44`, game build 1.0.2.1) with
//! its tile loop bounded as the console's array bounds it
//! (`LARP_TILE_BALANCE_CLAMP`, on unless `=0`).
//!
//! Ported from TrustNo1/Darner commit `4aa5ce6` (GPL-3.0-or-later).
//!
//! The program (wave64, 8 x 6 threads, no LDS) first fills a 12-entry
//! register array, `v11..v22`, with slices 1 to 12 of a 3D texture, then reads
//! a packed hi16/lo16 range from slice 0 and loops `for i in lo..=hi` reading
//! entry `i` (`v_movrels_b32 v56, v11` at 0x14e4). The loop counter is the
//! array index itself, so valid data runs at most 12 rounds (`0..=11`). On PC
//! some lanes read ranges past 11 (up to 65,535) and spin until the compute
//! loop cap (0.4-0.9 ms GPU/frame), and a lane stopped by the cap leaves
//! without writing.
//!
//! The rule clamps `hi` to `min(hi, 11)` before the loop's entry test:
//! ```text
//! 0x114c  v_cmp_gt_u32 vcc, v28, v29   ->  v_min_u32 v29, 11, v29
//! 0x116c  v_mov_b32 v42, v32           ->  v_cmp_gt_u32 vcc, v28, v29
//! ```
//! `v42` was already set to `v32` (0) at 0x112c and is not written between;
//! VCC and `v29` are not modified between 0x114c and 0x116c. For every valid
//! range (`hi <= 11`) the program is bit-identical to the console; for any
//! out-of-range value, lanes run at most 12 iterations and exit cleanly.

use crate::native::{HwStage, NativeProgram};

/// The hash a run's log names the program by (first 16 hex digits of BLAKE3).
const PROGRAM: &str = "7b2c3c1db2298f44";
/// Its code's size.
const CODE_BYTES: usize = 11_648;
/// The loop's entry test, `v_cmp_gt_u32 vcc, v28, v29` (`lo > hi`: no round).
const ENTRY_TEST: usize = 0x114c;
const ENTRY_TEST_WORD: u32 = 0x7d88_3b1c;
/// `v_mov_b32 v42, v32`, which writes the 0 `v42` already holds.
const SPARE: usize = 0x116c;
const SPARE_WORD: u32 = 0x7e54_0320;
/// `v_min_u32 v29, 11, v29` (VOP2 0x13, inline constant 11 as source 0).
const CLAMP_WORD: u32 = 0x263a_3a8b;
/// The last index of the console's 12-entry register array.
pub(crate) const LAST_INDEX: u32 = 11;
const _: () = assert!(CLAMP_WORD & 0x1ff == 128 + LAST_INDEX);

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_clamp<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let before = FORCED.replace(Some(on));
    let r = f();
    FORCED.set(before);
    r
}

/// `LARP_TILE_BALANCE_CLAMP`: on unless set to `0`.
fn clamp_on() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCED.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_TILE_BALANCE_CLAMP").is_none_or(|v| v != "0"))
}

fn word(code: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(code[at..at + 4].try_into().unwrap())
}

/// Bounds the tile loop of `native` if the rule is on and `container` is the
/// exact target program; returns whether it patched the code.
pub(super) fn apply(container: &[u8], native: &mut NativeProgram) -> bool {
    let found = clamp_on()
        && native.stage == HwStage::Cs
        && native.wave64
        && native.code.len() == CODE_BYTES
        && word(&native.code, ENTRY_TEST) == ENTRY_TEST_WORD
        && word(&native.code, SPARE) == SPARE_WORD
        && blake3::hash(container).to_hex()[..16] == *PROGRAM;
    if found {
        clamp(&mut native.code);
    }
    found
}

/// Patches the two instruction words on code already verified to match.
pub(crate) fn clamp(code: &mut [u8]) {
    code[ENTRY_TEST..ENTRY_TEST + 4].copy_from_slice(&CLAMP_WORD.to_le_bytes());
    code[SPARE..SPARE + 4].copy_from_slice(&ENTRY_TEST_WORD.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx10;
    use crate::native::{ComputeIo, StageIo};

    fn names_at(code: &[u8]) -> (Option<&'static str>, Option<&'static str>) {
        let insts = gfx10::decode(code).unwrap();
        let at = |offset| insts.iter().find(|i| i.offset == offset).and_then(gfx10::Instruction::name);
        (at(ENTRY_TEST), at(SPARE))
    }

    #[test]
    fn only_the_target_program_is_bounded_and_clamp_decodes_cleanly() {
        let mut code: Vec<u8> = (0..CODE_BYTES / 4)
            .flat_map(|i| {
                if i == CODE_BYTES / 4 - 1 {
                    0xbf81_0000u32
                } else {
                    0xbf80_0000
                }
                .to_le_bytes()
            })
            .collect();
        code[ENTRY_TEST..ENTRY_TEST + 4].copy_from_slice(&ENTRY_TEST_WORD.to_le_bytes());
        code[SPARE..SPARE + 4].copy_from_slice(&SPARE_WORD.to_le_bytes());
        let mut native = NativeProgram {
            stage: HwStage::Cs,
            wave64: true,
            vgprs: 80,
            layout: Vec::new(),
            used: Vec::new(),
            io: StageIo::Cs(ComputeIo {
                rsrc2: 0,
                threads: [8, 6, 1],
            }),
            code: code.clone(),
        };
        assert!(!with_clamp(true, || apply(b"another container", &mut native)));
        assert_eq!(native.code, code);
        assert_eq!(names_at(&native.code), (Some("v_cmp_gt_u32"), Some("v_mov_b32")));
        clamp(&mut native.code);
        assert_eq!(names_at(&native.code), (Some("v_min_u32"), Some("v_cmp_gt_u32")));
        assert_eq!(native.code[SPARE..SPARE + 4], code[ENTRY_TEST..ENTRY_TEST + 4]);
    }
}
