//! Host copies of memory the GPU owns outside the title's alias pool
//! (`crate::shadow`'s owned copies), placed in heaps shared by many.
//!
//! Each such copy was a committed buffer of its own. Making one is a call
//! into the kernel, 1 to 3 ms on an RTX 5060, on the title's render thread
//! that binds the view asking for it. A frame reset made about 210 of them
//! in one frame (190 to 370 ms of the reset's stall), and the world's entry
//! 2,320 (640 ms). Placing a buffer in a heap made already takes
//! microseconds.
//!
//! A copy is placed at the next free offset of the heap made last, and a
//! range is never placed twice: a heap is zeroed when it is made, so a copy
//! starts with zeroed bytes, as a committed buffer did. When a copy does not
//! fit, a new heap is made and the last one is let go here: each placed copy
//! holds its heap (`crate::poolheap::hold`), so a heap goes with the last
//! copy in it, after the card is done with that copy. A copy larger than
//! [`LARGEST`] is committed as before, and so is one whose heap or placement
//! the host refuses.
//!
//! **What heaps keep.** A copy that lives on keeps its whole heap, with the
//! ranges of copies gone before it. So the bytes of the copies alive
//! (`Counts::live`) and of the heaps they keep (`Counts::kept`) are
//! counted, and a heap is made only while the heaps kept, with it, stay
//! within twice the copies alive and [`SLACK`] ([`may_grow`]). Past that a
//! copy is committed on its own until copies are let go. So the heaps
//! kept never pass twice the most bytes of copies alive at once, the slack
//! and the heap being filled; a committed buffer each kept the bytes alive.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap,
};

/// The bytes of a heap.
const HEAP: u64 = 16 << 20;
/// The largest copy placed: one heap holds 16 of them at least.
const LARGEST: u64 = 1 << 20;
/// A buffer's placement alignment.
const ALIGN: u64 = 1 << 16;
/// What the heaps kept may hold past twice the copies alive (16 GB+ cards).
const SLACK: u64 = 64 << 20;
/// Tighter slack on compact (<= 12 GiB) cards while under VRAM target.
const SLACK_COMPACT: u64 = 32 << 20;
/// Tight slack when VRAM exceeds target.
const SLACK_PRESSURE: u64 = 16 << 20;
/// Idle window before trimming an empty active slab under normal VRAM load.
const IDLE_SLAB: Duration = Duration::from_secs(5);
/// Idle window before trimming an empty active slab while VRAM exceeds target.
const IDLE_SLAB_PRESSURE: Duration = Duration::from_secs(2);

/// The bytes of copies placed and alive, and of the heaps that hold them
/// (with the one placed in now).
#[derive(Default)]
struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
}

static COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};

/// A heap's share of `Counts::kept`, given back when the last copy in it
/// and the heap's turn as the one placed in are over.
struct Book {
    counts: &'static Counts,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.counts.kept.fetch_sub(HEAP, Relaxed);
    }
}

/// A copy's place: kept with the copy, it counts the copy's bytes as alive
/// and its heap as kept until the copy is let go.
pub(crate) struct Placed {
    book: Arc<Book>,
    bytes: u64,
}

impl Drop for Placed {
    fn drop(&mut self) {
        self.book.counts.live.fetch_sub(self.bytes, Relaxed);
    }
}

/// Where in a heap whose next free offset is `next` a buffer of `size`
/// bytes goes (the offset, and the next free one after it); `None` if it
/// does not fit.
fn fit(next: u64, size: u64) -> Option<(u64, u64)> {
    let at = next.checked_next_multiple_of(ALIGN)?;
    let end = at.checked_add(size.checked_next_multiple_of(ALIGN)?)?;
    (end <= HEAP).then_some((at, end))
}

/// Effective slack ceiling given VRAM budget and over-target pressure.
fn slack_for(compact_budget: bool, over_target: bool) -> u64 {
    if over_target {
        SLACK_PRESSURE
    } else if compact_budget {
        SLACK_COMPACT
    } else {
        SLACK
    }
}

/// Current slack ceiling from live `cardmem::figures()` (falls back to `SLACK`).
fn current_slack() -> u64 {
    match crate::cardmem::figures() {
        Some(f) => slack_for(crate::cardmem::is_compact_budget(f.budget), f.used > f.target()),
        None => SLACK,
    }
}

/// Whether one more heap may be made for a copy of `size` bytes, with
/// `live` bytes of copies alive, `kept` bytes of heaps kept, and `slack`.
fn may_grow_with_slack(live: u64, kept: u64, size: u64, slack: u64) -> bool {
    kept.saturating_add(HEAP)
        <= live
            .saturating_add(size)
            .saturating_mul(2)
            .saturating_add(slack)
}

/// Whether one more heap may be made for a copy of `size` bytes, with
/// `live` bytes of copies alive and `kept` bytes of heaps kept.
fn may_grow(live: u64, kept: u64, size: u64) -> bool {
    may_grow_with_slack(live, kept, size, current_slack())
}

/// The heap placed in now, its next free offset, and when it was last placed into.
struct Now<H> {
    heap: H,
    next: u64,
    book: Arc<Book>,
    last_used: Instant,
}

/// The heaps copies are placed in, of `H` (a host heap; a stand-in in the
/// tests).
struct Slabs<H> {
    counts: &'static Counts,
    now: Option<Now<H>>,
}

impl<H: Clone> Slabs<H> {
    /// Tries to place `bytes` (already aligned to `ALIGN`) in the current heap
    /// without creating a new heap.
    fn try_place_existing(&mut self, bytes: u64) -> Option<(H, u64, Placed)> {
        let counts = self.counts;
        let n = self.now.as_mut()?;
        let (at, end) = fit(n.next, bytes)?;
        n.next = end;
        n.last_used = Instant::now();
        counts.live.fetch_add(bytes, Relaxed);
        let placed = Placed {
            book: n.book.clone(),
            bytes,
        };
        Some((n.heap.clone(), at, placed))
    }

    /// Whether creating one more heap for `bytes` stays within the `kept`
    /// budget, accounting for an empty current heap that will release its
    /// share when replaced.
    fn can_grow_for(&self, bytes: u64) -> bool {
        let counts = self.counts;
        let releasable = self
            .now
            .as_ref()
            .filter(|n| Arc::strong_count(&n.book) == 1)
            .map_or(0, |_| HEAP);
        let projected_kept = counts.kept.load(Relaxed).saturating_sub(releasable);
        may_grow(counts.live.load(Relaxed), projected_kept, bytes)
    }

    /// Installs a newly created `heap` as the current heap and places `bytes`
    /// at offset 0. Returns the placed copy plus up to two replaced/unused
    /// heaps so the caller can drop them outside the `SLABS` lock.
    fn install_new(
        &mut self,
        heap: H,
        bytes: u64,
    ) -> (Option<(H, u64, Placed)>, Option<H>, Option<H>) {
        // Another thread may have installed a fresh heap while `make` ran off-lock.
        if let Some(hit) = self.try_place_existing(bytes) {
            return (Some(hit), Some(heap), None);
        }
        let counts = self.counts;
        // Drop the old `Book` under the lock so `counts.kept` reflects an empty
        // replaced heap immediately, but defer dropping the host heap handle
        // until after the mutex is released.
        let old_heap = self.now.take().map(|old| {
            let Now { heap, book, .. } = old;
            drop(book);
            heap
        });
        if !may_grow(counts.live.load(Relaxed), counts.kept.load(Relaxed), bytes) {
            return (None, Some(heap), old_heap);
        }
        let Some((at, end)) = fit(0, bytes) else {
            return (None, Some(heap), old_heap);
        };
        counts.kept.fetch_add(HEAP, Relaxed);
        let book = Arc::new(Book { counts });
        counts.live.fetch_add(bytes, Relaxed);
        let placed = Placed {
            book: book.clone(),
            bytes,
        };
        self.now = Some(Now {
            heap: heap.clone(),
            next: end,
            book,
            last_used: Instant::now(),
        });
        (Some((heap, at, placed)), old_heap, None)
    }

    /// Releases an empty active slab (`Arc::strong_count(&book) == 1`) that has
    /// sat idle for at least [`IDLE_SLAB`] (or [`IDLE_SLAB_PRESSURE`] under VRAM
    /// pressure), returning the heap handle so the caller drops it off-lock.
    fn trim_idle_at(&mut self, now: Instant, over_target: bool) -> Option<H> {
        let window = if over_target { IDLE_SLAB_PRESSURE } else { IDLE_SLAB };
        let empty_and_idle = self.now.as_ref().is_some_and(|n| {
            Arc::strong_count(&n.book) == 1 && now.saturating_duration_since(n.last_used) >= window
        });
        if !empty_and_idle {
            return None;
        }
        self.now.take().map(|old| {
            let Now { heap, book, .. } = old;
            drop(book);
            heap
        })
    }

    /// A heap and an offset in it, never placed before, for a buffer of
    /// `size` bytes, made by `make` if the last does not hold it; `None`
    /// for a copy to commit on its own.
    #[cfg(test)]
    fn place(&mut self, size: u64, make: impl FnOnce() -> Option<H>) -> Option<(H, u64, Placed)> {
        if size == 0 || size > LARGEST {
            return None;
        }
        let bytes = size.next_multiple_of(ALIGN);
        if let Some(hit) = self.try_place_existing(bytes) {
            return Some(hit);
        }
        if !self.can_grow_for(bytes) {
            return None;
        }
        let heap = make()?;
        let (placed, _, _) = self.install_new(heap, bytes);
        placed
    }
}

/// Places a copy of `size` bytes from `slabs`, running `make` (the kernel
/// `CreateHeap` call) and any superseded `ID3D12Heap` release completely
/// outside the `slabs` lock (`#5400`).
fn place_in<H: Clone>(
    slabs: &Mutex<Slabs<H>>,
    size: u64,
    make: impl FnOnce() -> Option<H>,
) -> Option<(H, u64, Placed)> {
    if size == 0 || size > LARGEST {
        return None;
    }
    let bytes = size.next_multiple_of(ALIGN);
    {
        let mut guard = slabs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.try_place_existing(bytes) {
            return Some(hit);
        }
        if !guard.can_grow_for(bytes) {
            return None;
        }
    }
    // `CreateHeap` runs completely off-lock so concurrent placements and
    // smaller copies that still fit the current heap are never blocked.
    let heap = make()?;
    let (result, drop_outside_a, drop_outside_b) = {
        let mut guard = slabs.lock().unwrap_or_else(|e| e.into_inner());
        guard.install_new(heap, bytes)
    };
    drop(drop_outside_a);
    drop(drop_outside_b);
    result
}

static SLABS: Mutex<Slabs<ID3D12Heap>> = Mutex::new(Slabs {
    counts: &COUNTS,
    now: None,
});

/// A heap and an offset in it, never placed before, for a buffer of
/// `size` bytes, and the place to keep with the copy; `None` for a copy to
/// commit on its own.
pub(crate) fn place(size: u64) -> Option<(ID3D12Heap, u64, Placed)> {
    place_in(&SLABS, size, make)
}

/// Trims an idle empty active slab heap (dropping its `ID3D12Heap` outside the
/// `SLABS` lock). Returns `true` if a heap was released.
pub(crate) fn trim_idle() -> bool {
    let over_target = crate::cardmem::figures().is_some_and(|f| f.used > f.target());
    let released = {
        let Ok(mut guard) = SLABS.try_lock() else {
            return false;
        };
        guard.trim_idle_at(Instant::now(), over_target)
    };
    if let Some(heap) = released {
        drop(heap);
        tracing::debug!(freed_mb = HEAP >> 20, "ownedslab: trimmed idle empty slab heap");
        true
    } else {
        false
    }
}

fn make() -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP,
        Properties: D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(error = ?made.err(), "host copies: no heap to place them in: each is made on its own (said once)")
        });
        return None;
    };
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Elevated);
    crate::host::name(&heap, || "host copies of memory the GPU owns".to_owned());
    tracing::debug!(
        live_mb = COUNTS.live.load(Relaxed) >> 20,
        kept_mb = (COUNTS.kept.load(Relaxed) + HEAP) >> 20,
        "host copies: a heap made for copies of memory the GPU owns"
    );
    Some(heap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> &'static Counts {
        Box::leak(Box::default())
    }

    #[test]
    fn copies_are_placed_one_after_another_on_64_kib() {
        assert_eq!(fit(0, 1), Some((0, ALIGN)));
        assert_eq!(fit(ALIGN, 3 * ALIGN), Some((ALIGN, 4 * ALIGN)));
        assert_eq!(fit(ALIGN + 1, ALIGN), Some((2 * ALIGN, 3 * ALIGN)));
    }

    #[test]
    fn a_copy_that_does_not_fit_asks_for_a_new_heap() {
        assert_eq!(fit(HEAP - ALIGN, ALIGN), Some((HEAP - ALIGN, HEAP)));
        assert_eq!(fit(HEAP - ALIGN, ALIGN + 1), None);
        assert_eq!(fit(HEAP, 1), None);
        assert_eq!(fit(u64::MAX - 1, ALIGN), None);
    }

    #[test]
    fn the_largest_copy_fits_a_fresh_heap_many_times() {
        const { assert!(LARGEST <= HEAP / 16) };
        assert_eq!(fit(0, LARGEST), Some((0, LARGEST)));
    }

    #[test]
    fn copies_and_heaps_are_counted_until_let_go() {
        let c = counts();
        let mut slabs = Slabs::<u32> {
            counts: c,
            now: None,
        };
        let a = slabs.place(1, || Some(1)).unwrap();
        let b = slabs.place(ALIGN + 1, || unreachable!()).unwrap();
        assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
        assert_eq!(
            (c.live.load(Relaxed), c.kept.load(Relaxed)),
            (3 * ALIGN, HEAP)
        );
        assert!(slabs.place(LARGEST + 1, || unreachable!()).is_none());
        drop((a, b));
        assert_eq!(c.live.load(Relaxed), 0);
        // The heap placed in now is still kept.
        assert_eq!(c.kept.load(Relaxed), HEAP);
        slabs.now = None;
        assert_eq!(c.kept.load(Relaxed), 0);
    }

    /// Places 200,000 copies of 64 KiB, the `n`th let go `life(n)` copies
    /// later (never for `None`), and checks after each that the heaps kept
    /// stay within twice the most copies alive so far, the slack and the
    /// heap being filled. Returns the copies placed, those left to commit,
    /// and the bytes of copies alive and of heaps kept at the end.
    fn churn(life: impl Fn(u32) -> Option<u32>) -> (u32, u32, u64, u64) {
        let c = counts();
        let mut slabs = Slabs::<u32> {
            counts: c,
            now: None,
        };
        let mut alive: std::collections::BTreeMap<u32, Vec<Placed>> = Default::default();
        let mut forever = Vec::new();
        let (mut placed, mut committed, mut most) = (0, 0, 0);
        for n in 0..200_000u32 {
            alive.remove(&n);
            match slabs.place(ALIGN, || Some(n)) {
                Some((_, _, p)) => {
                    placed += 1;
                    match life(n) {
                        Some(l) => alive.entry(n + l.max(1)).or_default().push(p),
                        None => forever.push(p),
                    }
                }
                None => committed += 1,
            }
            let (live, kept) = (c.live.load(Relaxed), c.kept.load(Relaxed));
            most = most.max(live);
            assert!(
                kept <= 2 * most + SLACK + HEAP,
                "kept {kept} most alive {most} at {n}"
            );
        }
        (
            placed,
            committed,
            c.live.load(Relaxed),
            c.kept.load(Relaxed),
        )
    }

    /// Copies let go after a few hundred others, as a frame's are: all are
    /// placed.
    #[test]
    fn short_lived_copies_are_all_placed() {
        let (placed, committed, _, kept) = churn(|n| Some(200 + n % 300));
        assert_eq!((placed, committed), (200_000, 0));
        // The copies of about two heaps alive at the end.
        assert!(kept <= 3 * HEAP, "kept {kept}");
    }

    /// Lifetimes from one copy to about 100,000, spread: the heaps kept stay
    /// within the bound, and every copy is placed or committed.
    #[test]
    fn staggered_lifetimes_stay_within_the_bound() {
        let (placed, committed, _, _) = churn(|n| Some(n.wrapping_mul(2_654_435_761) % 100_000));
        assert_eq!(placed + committed, 200_000);
    }

    /// One copy in seven kept for good pins every heap: past the bound the
    /// rest are committed on their own, and the heaps kept stay within it.
    #[test]
    fn copies_kept_for_good_fall_back_to_their_own_buffers() {
        let (placed, committed, _, _) = churn(|n| (n % 7 != 0).then_some(300));
        assert!(
            placed > 0 && committed > 0,
            "placed {placed} committed {committed}"
        );
    }

    /// `#5400`: `CreateHeap` (`make`) runs outside the `SLABS` lock so another
    /// thread can lock `SLABS` and place a smaller copy while heap creation is
    /// in flight.
    #[test]
    fn make_runs_outside_slabs_lock_and_concurrent_threads_do_not_leak_kept() {
        use std::sync::Barrier;

        let c = counts();
        let slabs = Arc::new(Mutex::new(Slabs::<u32> {
            counts: c,
            now: None,
        }));
        // Fill almost the whole first heap, leaving 2 * ALIGN free so a 1-ALIGN
        // copy still fits while a 3-ALIGN copy must call `make()` off-lock.
        let mut hold = Vec::new();
        for _ in 0..((HEAP / ALIGN) - 2) {
            hold.push(place_in(&slabs, ALIGN, || Some(1)).unwrap());
        }

        let entered_make = Arc::new(Barrier::new(2));
        let release_make = Arc::new(Barrier::new(2));

        let slabs_t = slabs.clone();
        let entered_t = entered_make.clone();
        let release_t = release_make.clone();
        let t = std::thread::spawn(move || {
            place_in(&slabs_t, 3 * ALIGN, || {
                entered_t.wait();
                release_t.wait();
                Some(2)
            })
        });

        // Wait until thread `t` is inside `make()`.
        entered_make.wait();
        // If `SLABS` were still held across `make()`, this would deadlock!
        let concurrent = place_in(&slabs, ALIGN, || unreachable!("should fit in heap 1")).unwrap();
        assert_eq!(concurrent.0, 1);
        release_make.wait();

        let big = t.join().unwrap().unwrap();
        assert_eq!((big.0, big.1), (2, 0));
        drop((hold, concurrent, big));
        slabs.lock().unwrap().now = None;
        assert_eq!(c.live.load(Relaxed), 0);
        assert_eq!(c.kept.load(Relaxed), 0);
    }

    #[test]
    fn idle_empty_slab_is_trimmed_after_window_while_pinned_slab_stays() {
        let c = counts();
        let mut slabs = Slabs::<u32> { counts: c, now: None };
        let placed = slabs.place(ALIGN, || Some(42)).unwrap();
        let t0 = slabs.now.as_ref().unwrap().last_used;

        // While a copy is still alive in the slab, even past IDLE_SLAB it must stay.
        assert!(slabs.trim_idle_at(t0 + IDLE_SLAB + Duration::from_secs(10), true).is_none());
        assert_eq!(c.kept.load(Relaxed), HEAP);

        // Once the copy drops, it is empty; stays before window, trims at window.
        drop(placed);
        assert_eq!(c.live.load(Relaxed), 0);
        assert!(slabs.trim_idle_at(t0 + IDLE_SLAB_PRESSURE - Duration::from_millis(1), true).is_none());
        assert!(slabs.trim_idle_at(t0 + IDLE_SLAB - Duration::from_millis(1), false).is_none());
        let trimmed = slabs.trim_idle_at(t0 + IDLE_SLAB_PRESSURE, true);
        assert_eq!(trimmed, Some(42));
        assert_eq!(c.kept.load(Relaxed), 0);
    }

    #[test]
    fn slack_tightens_on_compact_budget_and_over_target_pressure() {
        assert_eq!(slack_for(false, false), SLACK);
        assert_eq!(slack_for(true, false), SLACK_COMPACT);
        assert_eq!(slack_for(false, true), SLACK_PRESSURE);
        assert_eq!(slack_for(true, true), SLACK_PRESSURE);
        assert!(may_grow_with_slack(0, 0, ALIGN, SLACK_PRESSURE));
        assert!(!may_grow_with_slack(0, SLACK_PRESSURE, ALIGN, SLACK_PRESSURE));
    }
}
