//! Global illumination ultra (the title's quality 3), made usable: its row of the ray-tracing
//! quality table, as shipped on both consoles, has three empty ranges.
//!
//! The table (title+0x6B4D760, `.data`) holds four rows of 0x100 bytes by the global illumination
//! quality, low to ultra. At +0x80, +0x90 and +0xA0 of a row are three ranges (f32 x 4 each: start,
//! end, then two more) that `sr_init_reset` copies into the reflections' live globals at every frame
//! reset; the reflections' constants take 1 / (end - start) of each. The ultra row has [1, 1, 1, 1]
//! in all three (the PS5's eboot carries the same row, byte for byte), so at ultra those constants
//! are a division by zero. Low has [0.5, 1, 0.5, 0.5], medium [0.75, 1, 0.75, 0.75], high
//! [0, 0.25, 0, 0]; the title's own setting is medium. sov87's larp-rt-ultra (GPL-3.0-or-later)
//! guarded the same row with medium's ranges; so does this, once, before the title runs, so every
//! reset copies finite ranges (the live ones included, ultra chosen at the start or later).
//!
//! The rest of the row is left as it is. Its other half of the fix is the water reflections'
//! temporal resolve, which at ultra's full-resolution trace was dispatched from an empty record
//! (`larp_gpu` `draw.rs`, `sr_water_resolve_back`).
//!
//! Every byte of the four rows' ranges is compared first; on any difference (another build)
//! nothing is written. `LARP_GI_ULTRA_FIX=0` writes nothing.

/// The table, by offset in the image.
const TABLE: usize = 0x6B4_D760;
/// A row's size, and the ultra row's number.
const ROW: usize = 0x100;
const ULTRA: usize = 3;
/// The three ranges in a row.
const RANGES: [usize; 3] = [0x80, 0x90, 0xA0];

/// Each row's range as this build ships it (all three of a row alike).
const SHIPPED: [[f32; 4]; 4] = [
    [0.5, 1.0, 0.5, 0.5],
    [0.75, 1.0, 0.75, 0.75],
    [0.0, 0.25, 0.0, 0.0],
    [1.0, 1.0, 1.0, 1.0],
];

/// What the ultra row gets: medium's ranges (larp-rt-ultra's `SAFE_RANGE`).
const GUARDED: [f32; 4] = [0.75, 1.0, 0.75, 0.75];

/// Verifies all four rows' ranges in `table` (length `4 * ROW`) and rewrites
/// the ultra row's three ranges to [`GUARDED`] on an exact match.
fn guard_table(table: &mut [u8]) -> Result<(), (usize, usize, [f32; 4], [f32; 4])> {
    let at = |row: usize, range: usize| row * ROW + range;
    for (row, &shipped) in SHIPPED.iter().enumerate() {
        for range in RANGES {
            let off = at(row, range);
            // SAFETY: `table.len() >= 4 * ROW`, and `range + 16 <= ROW`.
            let found = unsafe { table.as_ptr().add(off).cast::<[f32; 4]>().read_unaligned() };
            if found.map(f32::to_bits) != shipped.map(f32::to_bits) {
                return Err((row, range, found, shipped));
            }
        }
    }
    for range in RANGES {
        let off = at(ULTRA, range);
        // SAFETY: `table.len() >= 4 * ROW`, writable slice, `range + 16 <= ROW`.
        unsafe { table.as_mut_ptr().add(off).cast::<[f32; 4]>().write_unaligned(GUARDED) };
    }
    Ok(())
}

/// Guards the ultra row of the image mapped at `base` (`size` bytes).
///
/// # Safety
/// The image is mapped at `base` for `size` bytes, its `.data` writable, and no title thread runs.
pub unsafe fn install(base: usize, size: usize) {
    if std::env::var("LARP_GI_ULTRA_FIX").is_ok_and(|v| matches!(v.trim(), "0" | "off")) {
        tracing::info!("gi ultra: LARP_GI_ULTRA_FIX=0, the ultra row is left as shipped");
        return;
    }
    if TABLE + 4 * ROW > size {
        tracing::info!("gi ultra: the image is too small for this build's table; nothing written");
        return;
    }
    // SAFETY: inside the mapped image's writable `.data` (checked above), before any title thread runs.
    let table = unsafe { std::slice::from_raw_parts_mut((base + TABLE) as *mut u8, 4 * ROW) };
    match guard_table(table) {
        Ok(()) => {
            tracing::info!(
                "gi ultra: the ultra row's three reflection ranges were [1, 1, 1, 1] (a division by zero); now medium's {GUARDED:?}"
            );
        }
        Err((row, range, found, shipped)) => {
            tracing::warn!(
                "gi ultra: row {row} +{range:#x} is {found:?}, not this build's {shipped:?}; the ultra row is left as it is"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped_table() -> Vec<u8> {
        let mut buf = vec![0xA5u8; 4 * ROW];
        for (row, &vals) in SHIPPED.iter().enumerate() {
            for range in RANGES {
                let off = row * ROW + range;
                // SAFETY: `off + 16 <= 4 * ROW`.
                unsafe { buf.as_mut_ptr().add(off).cast::<[f32; 4]>().write_unaligned(vals) };
            }
        }
        buf
    }

    #[test]
    fn guards_matching_ultra_ranges_and_leaves_other_rows_untouched() {
        let mut table = shipped_table();
        assert!(guard_table(&mut table).is_ok());
        for range in RANGES {
            let off = ULTRA * ROW + range;
            let got = unsafe { table.as_ptr().add(off).cast::<[f32; 4]>().read_unaligned() };
            assert_eq!(got.map(f32::to_bits), GUARDED.map(f32::to_bits));
        }
        // Sentinel bytes outside the three ultra ranges stay untouched.
        assert_eq!(table[ULTRA * ROW], 0xA5);
        assert_eq!(table[ULTRA * ROW + 0xB0], 0xA5);
    }

    #[test]
    fn mismatched_table_is_left_unmodified() {
        let mut table = shipped_table();
        let off = 2 * ROW + RANGES[0];
        unsafe { table.as_mut_ptr().add(off).cast::<[f32; 4]>().write_unaligned([0.1, 0.2, 0.3, 0.4]) };
        let before = table.clone();
        assert!(guard_table(&mut table).is_err());
        assert_eq!(table, before);
    }
}
