//! Opt-in low-overhead stage breakdown profiler (`LARP_STAGE_PROFILE=1`).
//!
//! When unset (default), every hook checks a cached `OnceLock<bool>` and
//! returns immediately with zero timing calls and zero atomic writes.
//! When enabled, accumulates microsecond totals per frame across the
//! submission pipeline (`Host::submit`, `present`, `land`, `release_held`)
//! and across recording threads (via thread-local batching to avoid cache-line
//! contention), emitting two summary `INFO` lines every frame-rate report.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// Whether `LARP_STAGE_PROFILE=1` is enabled for this run.
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::on("LARP_STAGE_PROFILE");
        if on {
            tracing::info!("perf: stage breakdown profiler enabled (LARP_STAGE_PROFILE=1)");
        }
        on
    })
}

/// Submission & frame-loop stage indices (microseconds unless noted).
pub(crate) const S_LOCK: usize = 0;
pub(crate) const S_PRE: usize = 1;
pub(crate) const S_ASK: usize = 2;
pub(crate) const S_STEPS: usize = 3;
pub(crate) const S_PRELUDES: usize = 4;
pub(crate) const S_COPYBACK: usize = 5;
pub(crate) const S_FLUSH: usize = 6;
pub(crate) const S_SNAPS: usize = 7;
pub(crate) const S_OBJECTS: usize = 8;
pub(crate) const S_SMALL: usize = 9;
pub(crate) const S_TEX: usize = 10;
pub(crate) const S_CARD: usize = 11;
pub(crate) const S_TOUCH: usize = 12;
pub(crate) const S_EXEC: usize = 13;
pub(crate) const S_AFTER: usize = 14;
pub(crate) const S_PRESENT: usize = 15;
pub(crate) const S_RELEASE: usize = 16;
pub(crate) const S_LAND: usize = 17;
pub(crate) const S_SUBMITS: usize = 18;
pub(crate) const S_LISTS: usize = 19;
pub(crate) const S_SKIPPED: usize = 20;
// Fine-grained sub-timers for `small_and_heap_send`, `obj`, and `tex`.
pub(crate) const D_PIECES: usize = 21;
pub(crate) const D_OWNED: usize = 22;
pub(crate) const D_HEAP_DRAIN: usize = 23;
pub(crate) const D_HEAP_WAIT: usize = 24;
pub(crate) const D_COPY_PREP: usize = 25;
pub(crate) const D_COPY_D3D: usize = 26;
pub(crate) const D_RETIRE: usize = 27;
pub(crate) const D_COPY_RAW: usize = 28;
pub(crate) const D_COPY_OPS: usize = 29;
pub(crate) const D_COPY_RUNS: usize = 30;
pub(crate) const D_OBJ_COUNT: usize = 31;
pub(crate) const D_OBJ_SENT: usize = 32;
pub(crate) const D_TEX_MIPS: usize = 33;
pub(crate) const D_TEX_DRAIN: usize = 34;
pub(crate) const D_TEX_DUE: usize = 35;
pub(crate) const D_TEX_RB: usize = 36;
pub(crate) const D_TEX_SPARSE: usize = 37;
const S_COUNT: usize = 38;

/// Recording-thread stage indices (summed across all recording threads;
/// batched thread-locally before flushing to global atomics).
pub(crate) const R_BIND_US: usize = 0;
pub(crate) const R_BIND_CALLS: usize = 1;
pub(crate) const R_BIND_REUSED: usize = 2;
pub(crate) const R_DIRECT_US: usize = 3;
pub(crate) const R_DIRECT_HITS: usize = 4;
pub(crate) const R_LISTS_US: usize = 5;
pub(crate) const R_LISTS_CALLS: usize = 6;
pub(crate) const R_ROOTS_US: usize = 7;
pub(crate) const R_BARRIER_US: usize = 8;
pub(crate) const R_BARRIER_CALLS: usize = 9;
pub(crate) const R_CLOSE_US: usize = 10;
pub(crate) const R_CLOSE_CALLS: usize = 11;
const R_COUNT: usize = 12;

static SUBMIT: [AtomicU64; S_COUNT] = [const { AtomicU64::new(0) }; S_COUNT];
static RECORD: [AtomicU64; R_COUNT] = [const { AtomicU64::new(0) }; R_COUNT];

thread_local! {
    static REC_LOCAL: RefCell<([u64; R_COUNT], u32)> = const { RefCell::new(([0; R_COUNT], 0)) };
}

#[inline]
pub(crate) fn now() -> Option<Instant> {
    on().then(Instant::now)
}

#[inline]
pub(crate) fn add_submit(idx: usize, val: u64) {
    if on() {
        SUBMIT[idx].fetch_add(val, Relaxed);
    }
}

#[inline]
pub(crate) fn add_submit_since(idx: usize, t0: Option<Instant>) {
    if let Some(t) = t0 {
        SUBMIT[idx].fetch_add(t.elapsed().as_micros() as u64, Relaxed);
    }
}

/// RAII timer for a submission/frame-loop stage (no-op when `LARP_STAGE_PROFILE` is off).
pub(crate) struct SubmitGuard {
    idx: usize,
    start: Option<Instant>,
}

impl SubmitGuard {
    #[inline]
    pub(crate) fn new(idx: usize) -> Self {
        Self { idx, start: now() }
    }
}

impl Drop for SubmitGuard {
    #[inline]
    fn drop(&mut self) {
        if let Some(t) = self.start {
            SUBMIT[self.idx].fetch_add(t.elapsed().as_micros() as u64, Relaxed);
        }
    }
}

/// RAII timer for a recording-thread stage (no-op when `LARP_STAGE_PROFILE` is off).
pub(crate) struct RecordGuard {
    us_idx: usize,
    count_idx: Option<usize>,
    start: Option<Instant>,
}

impl RecordGuard {
    #[inline]
    pub(crate) fn new(us_idx: usize, count_idx: Option<usize>) -> Self {
        Self { us_idx, count_idx, start: now() }
    }
}

impl Drop for RecordGuard {
    #[inline]
    fn drop(&mut self) {
        if let Some(t) = self.start {
            add_record(self.us_idx, t.elapsed().as_micros() as u64);
            if let Some(c) = self.count_idx {
                add_record(c, 1);
            }
        }
    }
}

/// Advances a `Option<Instant>` cursor, attributing elapsed microseconds to `idx`.
#[inline]
pub(crate) fn step(idx: usize, cursor: &mut Option<Instant>) {
    if let Some(prev) = *cursor {
        let now = Instant::now();
        SUBMIT[idx].fetch_add(now.saturating_duration_since(prev).as_micros() as u64, Relaxed);
        *cursor = Some(now);
    }
}

/// Flushes this thread's local recording counters to the global atomics.
pub(crate) fn flush_record_local() {
    if !on() {
        return;
    }
    REC_LOCAL.with(|cell| {
        let (buf, pending) = &mut *cell.borrow_mut();
        if *pending == 0 {
            return;
        }
        for (i, v) in buf.iter_mut().enumerate() {
            if *v != 0 {
                RECORD[i].fetch_add(*v, Relaxed);
                *v = 0;
            }
        }
        *pending = 0;
    });
}

#[inline]
pub(crate) fn add_record(idx: usize, val: u64) {
    if !on() {
        return;
    }
    REC_LOCAL.with(|cell| {
        let (buf, pending) = &mut *cell.borrow_mut();
        buf[idx] = buf[idx].saturating_add(val);
        *pending += 1;
        if *pending >= 256 {
            for (i, v) in buf.iter_mut().enumerate() {
                if *v != 0 {
                    RECORD[i].fetch_add(*v, Relaxed);
                    *v = 0;
                }
            }
            *pending = 0;
        }
    });
}

/// Logs and resets the per-frame stage breakdown when `LARP_STAGE_PROFILE=1`.
pub(crate) fn report(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    flush_record_local();
    let s: [u64; S_COUNT] = std::array::from_fn(|i| SUBMIT[i].swap(0, Relaxed));
    let r: [u64; R_COUNT] = std::array::from_fn(|i| RECORD[i].swap(0, Relaxed));
    let ms = |us: u64| us as f64 / 1000.0 / frames;
    let pf = |n: u64| n as f64 / frames;

    let prep_sum = ms(s[S_ASK]
        + s[S_STEPS]
        + s[S_PRELUDES]
        + s[S_COPYBACK]
        + s[S_FLUSH]
        + s[S_SNAPS]
        + s[S_OBJECTS]
        + s[S_SMALL]
        + s[S_TEX]
        + s[S_CARD]);

    tracing::info!(
        "stage_profile submit/f (submits={:.1} lists={:.1} skip={:.1}): \
         lock={:.2} pre={:.2} | prep({:.2}ms): ask={:.2} steps={:.2} prel={:.2} cb={:.2} flush={:.2} snap={:.2} obj={:.2} small={:.2} tex={:.2} card={:.2} | \
         touch={:.2} exec={:.2} after={:.2} | present={:.2} rel={:.2} land={:.2}",
        pf(s[S_SUBMITS]),
        pf(s[S_LISTS]),
        pf(s[S_SKIPPED]),
        ms(s[S_LOCK]),
        ms(s[S_PRE]),
        prep_sum,
        ms(s[S_ASK]),
        ms(s[S_STEPS]),
        ms(s[S_PRELUDES]),
        ms(s[S_COPYBACK]),
        ms(s[S_FLUSH]),
        ms(s[S_SNAPS]),
        ms(s[S_OBJECTS]),
        ms(s[S_SMALL]),
        ms(s[S_TEX]),
        ms(s[S_CARD]),
        ms(s[S_TOUCH]),
        ms(s[S_EXEC]),
        ms(s[S_AFTER]),
        ms(s[S_PRESENT]),
        ms(s[S_RELEASE]),
        ms(s[S_LAND]),
    );

    tracing::info!(
        "stage_profile detail/f: \
         small[pieces={:.2} owned={:.2} h_drain={:.2} h_wait={:.2} c_prep={:.2} c_d3d={:.2} retire={:.2} (raw={:.0} ops={:.0} runs={:.1})] | \
         obj(n={:.0} sent={:.0}) | \
         tex[mips={:.2} drain={:.2} due={:.2} rb={:.2} sparse={:.2}]",
        ms(s[D_PIECES]),
        ms(s[D_OWNED]),
        ms(s[D_HEAP_DRAIN]),
        ms(s[D_HEAP_WAIT]),
        ms(s[D_COPY_PREP]),
        ms(s[D_COPY_D3D]),
        ms(s[D_RETIRE]),
        pf(s[D_COPY_RAW]),
        pf(s[D_COPY_OPS]),
        pf(s[D_COPY_RUNS]),
        pf(s[D_OBJ_COUNT]),
        pf(s[D_OBJ_SENT]),
        ms(s[D_TEX_MIPS]),
        ms(s[D_TEX_DRAIN]),
        ms(s[D_TEX_DUE]),
        ms(s[D_TEX_RB]),
        ms(s[D_TEX_SPARSE]),
    );

    tracing::info!(
        "stage_profile record cpu-ms/f (all threads): \
         bind={:.2} (calls={:.0} reused={:.0}) [direct={:.2} hits={:.0}, lists={:.2} calls={:.0}, roots={:.2}] | \
         barrier={:.2} (calls={:.0}) | close={:.2} (calls={:.0})",
        ms(r[R_BIND_US]),
        pf(r[R_BIND_CALLS]),
        pf(r[R_BIND_REUSED]),
        ms(r[R_DIRECT_US]),
        pf(r[R_DIRECT_HITS]),
        ms(r[R_LISTS_US]),
        pf(r[R_LISTS_CALLS]),
        ms(r[R_ROOTS_US]),
        ms(r[R_BARRIER_US]),
        pf(r[R_BARRIER_CALLS]),
        ms(r[R_CLOSE_US]),
        pf(r[R_CLOSE_CALLS]),
    );
}
