//! Measuring aid, in every build (nothing without the variable):
//! `LARP_METRICS=<csv>` gets one line per present, for comparing runs and the
//! phases of `LARP_AB` offline:
//!
//! - `frame`, `time_ms` (since the first line), `frame_ms` (since the last);
//! - `draws`: draws run on the host since the last present (the world is
//!   on screen from the first frame of 500 or more);
//! - `ram_commit_mb`, `ram_working_set_mb`: the process's private committed
//!   memory and working set;
//! - `vram_used_mb`, `vram_budget_mb`, `shared_used_mb`: the card's own
//!   memory this process uses and the budget the system gives it, and the
//!   PC's memory shared with the card in use (where what does not fit on
//!   the card goes), read every [`VRAM_EVERY`] presents;
//! - `ab`: the `LARP_AB` switches on (a bit each);
//! - `card_<pool>_mb`, `card_free_mb`, `pc_layer_mb`: the layer's own account
//!   (`crate::hostmem`) read with the card's memory: what each pool holds on
//!   the card, the free space of the layer's heaps there, and all the layer
//!   holds in the PC's memory; of the free space, the streamed textures'
//!   heaps' (`card_streamed_free_mb`), kept mip textures (`kept_mips_mb`), and
//!   the count of `crate::heaps`' heaps (`layer_heaps`);
//! - `page_faults`: the process's page faults since the last line (soft
//!   ones included: first touches of fresh memory, write-watch and guard
//!   faults), the last column.

use std::io::Write;
use std::sync::{Mutex, OnceLock};

/// Presents between two readings of the card's memory (a system call each).
const VRAM_EVERY: u64 = 15;
/// Extra columns appended after `crate::hostmem::POOLS` by [`pool_columns`].
const EXTRA_POOL_COLUMNS: usize = 5;

struct Out {
    file: std::io::BufWriter<std::fs::File>,
    start: std::time::Instant,
    last_ms: f64,
    drawn: u64,
    vram: [u64; 3],
    pools: Vec<u64>,
    lines: u64,
    /// The process's page-fault count at the last line.
    faults: u64,
}

/// The account's columns: a pool's name as in the code, lower case.
fn pool_columns() -> String {
    crate::hostmem::POOLS
        .iter()
        .map(|p| format!(",card_{}_mb", format!("{p:?}").to_ascii_lowercase()))
        .collect::<String>()
        + ",card_free_mb,pc_layer_mb,card_streamed_free_mb,kept_mips_mb,layer_heaps"
}

fn header_line() -> String {
    format!(
        "frame,time_ms,frame_ms,draws,ram_commit_mb,ram_working_set_mb,vram_used_mb,vram_budget_mb,shared_used_mb,ab{},page_faults",
        pool_columns()
    )
}

/// The account's figures in MB (and heap count), in [`pool_columns`]'s order.
fn pool_figures() -> Vec<u64> {
    use crate::hostmem::{POOLS, Place};
    let a = crate::hostmem::now();
    let mut v: Vec<u64> = Vec::with_capacity(POOLS.len() + EXTRA_POOL_COLUMNS);
    v.extend(POOLS.iter().map(|&p| a.pools[p as usize][Place::Card as usize] >> 20));
    v.push(a.free[Place::Card as usize] >> 20);
    v.push(a.total(Place::Pc) >> 20);
    // Of the free space: the streamed textures' heaps' (D3D12 Memory
    // Allocator's); the rest is in the layer's heaps, held by count.
    v.push(a.streamed_free >> 20);
    v.push(crate::mips::kept_bytes() >> 20);
    let [.., heaps, _released] = crate::heaps::counts();
    v.push(heaps);
    v
}

#[allow(clippy::too_many_arguments)]
fn format_row(
    frame: u64,
    now_ms: f64,
    dt_ms: f64,
    draws: u64,
    ram_commit_mb: u64,
    ram_working_set_mb: u64,
    vram_mb: [u64; 3],
    ab: u32,
    pools: &[u64],
    faulted: u64,
) -> String {
    let [used, budget, shared] = vram_mb;
    let pools: String = pools.iter().map(|v| format!(",{v}")).collect();
    format!(
        "{frame},{now_ms:.3},{dt_ms:.3},{draws},{ram_commit_mb},{ram_working_set_mb},{used},{budget},{shared},{ab}{pools},{faulted}"
    )
}

fn out() -> Option<&'static Mutex<Out>> {
    static OUT: OnceLock<Option<Mutex<Out>>> = OnceLock::new();
    OUT.get_or_init(|| {
        let path = std::env::var_os("LARP_METRICS").filter(|p| !p.is_empty())?;
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path).ok()?);
        writeln!(file, "{}", header_line()).ok()?;
        tracing::info!(
            path = %std::path::Path::new(&path).display(),
            "metrics: a line per present (LARP_METRICS)"
        );
        Some(Mutex::new(Out {
            file,
            start: std::time::Instant::now(),
            last_ms: 0.0,
            drawn: crate::draw::drawn(),
            vram: [0; 3],
            pools: vec![0; crate::hostmem::POOLS.len() + EXTRA_POOL_COLUMNS],
            lines: 0,
            faults: 0,
        }))
    })
    .as_ref()
}

/// The title's present `frame` was counted.
pub(crate) fn presented(frame: u64) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let Some(out) = out() else {
        return;
    };
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: a valid out structure of the size given.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    let drawn = crate::draw::drawn();
    let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
    if o.lines.is_multiple_of(VRAM_EVERY)
        && let Some([budget, used, _, shared]) =
            crate::host::host_if_initialized().and_then(|h| h.video_memory())
    {
        o.vram = [used, budget, shared];
        o.pools = pool_figures();
    }
    o.lines += 1;
    let now = o.start.elapsed().as_secs_f64() * 1000.0;
    let dt = now - o.last_ms;
    o.last_ms = now;
    let draws = drawn.saturating_sub(o.drawn);
    o.drawn = drawn;
    let mb = |b: u64| b >> 20;
    let ab = crate::ab::bits();
    // The first line counts from the process's start.
    let faults = u64::from(c.PageFaultCount);
    let faulted = faults.saturating_sub(o.faults);
    o.faults = faults;
    let row = format_row(
        frame,
        now,
        dt,
        draws,
        mb(c.PagefileUsage as u64),
        mb(c.WorkingSetSize as u64),
        o.vram.map(mb),
        ab,
        &o.pools,
        faulted,
    );
    let _ = writeln!(o.file, "{row}");
    // Whole lines on disk now and then: a run is often ended by force.
    if o.lines.is_multiple_of(60) {
        let _ = o.file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_header_and_row_have_matching_column_counts() {
        let header = header_line();
        let cols: Vec<&str> = header.split(',').collect();
        let expected_pools = crate::hostmem::POOLS.len() + EXTRA_POOL_COLUMNS;
        assert_eq!(
            pool_columns().split(',').filter(|s| !s.is_empty()).count(),
            expected_pools
        );
        let figures = pool_figures();
        assert_eq!(figures.len(), expected_pools);
        let row = format_row(42, 1000.5, 16.667, 1234, 4096, 3072, [6000, 10000, 256], 3, &figures, 17);
        assert_eq!(row.split(',').count(), cols.len(), "header={header}\nrow={row}");
        assert_eq!(cols.first().copied(), Some("frame"));
        assert_eq!(cols.last().copied(), Some("page_faults"));
    }
}
