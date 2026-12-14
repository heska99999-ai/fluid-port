//! The layer's allocator of streamed memory, in place of the title's pager.
//!
//! **What it replaces.** The title's pager hands streamed resources
//! address ranges in two windows (A for the CPU, B for the GPU) and
//! maps pool pages under them with page-mapping calls on its own copy
//! queue. Here the windows are one
//! arena of ordinary title memory, write-watched like any plain reservation
//! (`crate::watch`), and nothing is mapped or unmapped in it: the
//! front end replaces the pager's entry points whole (`apps/larp`
//! `hooks::stream_pager`) and they call this module. `xmem_pager_init`
//! publishes the arena as both windows, so every address the title derives
//! from them (window B to A and back) is the arena address itself; the
//! title's own windows stay reserved and idle.
//!
//! **The arena.** A reservation of the window's size in the title's own
//! window's address range, made by the runtime as the title's plain
//! reservations are (`larp_hle` xmem `XMemVirtualAlloc`, registered in
//! `crate::regions`). Its pages are committed where the title's pager
//! mapped pool pages and decommitted where it unmapped them: a block's
//! first pages, as many as its chunk's size rounded to 64 KiB (the title
//! maps no more of a block), and a small page, at the hand-out; all of them
//! when the block or the emptied small page goes back to the free ones
//! (one a storage read still writes: when it leaves its rest). So what the
//! process has committed of the arena is what is handed out, and a title
//! or layer access to memory given back faults as it would on the console
//! once the unmap ran, where it read whatever the next owner wrote. The
//! layer's own reads of title memory at an address it holds from before a
//! release go through the kernel and fail there (`crate::safecopy`). Two
//! of its accesses come after the recording. The rectangle expansion
//! (`crate::draw`) reads its vertices at the submission: a streamed
//! buffer's only where a pipeline got no rectangle stage and its vertex
//! buffer is a piece (the pieces' line counts those reads). It reads a
//! piece's system copy with a copy that fails instead of faulting
//! (`crate::safecopy` `copy_known`): a page decommitted by then leaves the
//! rectangles zeroed and not drawn (counted in the pieces' line), and one
//! handed out again holds the next owner's bytes, as on the console. A
//! read-back's rows (`crate::host` `read_backs`) are written to the
//! address of the title's buffer object, which for a streamed buffer is
//! its piece's and no memory at all (`crate::pieces`).
//!
//! **The shapes.** As the title's pager hands them out:
//! - A chunk of over 61441 bytes gets a block of its own: 64 KiB pages, a
//!   power of two of them, aligned to the block's size, from a buddy
//!   allocator over the arena's pages ([`Buddy`]); the lowest free address
//!   that fits is taken.
//! - A smaller chunk gets 4 KiB slots in a small page (one 64 KiB page of 16
//!   slots); a chunk of the CPU (a resource map's virtual chunk) and one of
//!   the GPU (a physical chunk) never share a page. The first run of free
//!   slots that fits is taken, in the lowest page that has one.
//! - A map with a page count (`small_pages`, the trim of its last virtual
//!   chunk) gives back all of that chunk but its first slots: its page
//!   becomes a small page whose first `small_pages` slots stay handed out.
//!
//! **The budget.** The title's counter `g_mem_stream_pool_used` is kept as
//! the title's pager keeps it, under the title's own lock
//! (`g_xmem_pager_lock`, through the title's lock functions): a block adds
//! its chunk's size rounded to 64 KiB at the map's success, a new small
//! page adds 64 KiB, a small page emptied takes it back. A map whose
//! estimate does not fit under `g_mem_stream_pool_budget` is refused and
//! sets `g_mem_stream_starved`; a new small page is refused when the
//! counter stands at the budget. The peak is kept. This module keeps its
//! own count from what it holds, for the frame line beside the title's.
//!
//! **The GPU side.** Nothing of the arena is on the card: a buffer whose
//! memory lies in it has a piece of the layer's buffers (`crate::pieces`),
//! made from its bytes there and released when the memory comes back here
//! (a block, a small page's slots), and the ray-tracing structures named
//! in that memory end with it (`crate::rt::released`). Mip levels hold no
//! range of the arena: they are held under handles (`crate::mips`). A
//! loaded texture's bytes come with its chunk and go to the card under a
//! handle at the place; the pages that hold nothing else stay handed out
//! and committed, their content given up (`crate::streamed::placed`). Where
//! the title's pager would have unmapped pages of window B, the texture
//! events hear it (`crate::texevents::unmapped`).
//!
//! **Reads in flight.** The title's pager counts a block's users: a storage
//! read into a block holds it from its enqueue to its batch's poll, so a
//! block released meanwhile is not handed out again until the read is done.
//! Here a block or an emptied small page that a read the layer serves still
//! writes ([`install`]'s question, answered by the storage queue) rests
//! until it does not, and is looked at again before the next block is taken.
//! The title's count leaves at the release, as the title's does.
//!
//! **Checks.** A wrong hand-out corrupts memory silently. Every hand-out is
//! taken from free space only, so two live ones cannot overlap; every
//! release is checked against what is live there (a block of that shape, or
//! slots all handed out), and one that does not match is refused and said
//! loudly ([`breach`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

/// The pager's page and a small page's slot.
pub const PAGE: usize = 64 << 10;
const SLOT: usize = 4 << 10;
/// The smallest chunk that gets a block of its own (the title's
/// `xmem_pager_alloc_resource_map`: a chunk of 0 to 61441 bytes gets slots).
const BIG: u64 = 61442;
/// Orders of the buddy allocator: blocks of 1 to 2^MAX_ORDER pages.
const MAX_ORDER: usize = 20;
/// Default retained committed arena capacity when pages are freed (`[VODKA V3]`: 256 MiB).
const DEFAULT_ARENA_KEEP: u64 = 256 << 20;
/// Upper clamp for `LARP_ARENA_KEEP` in MiB (4 GiB).
const MAX_ARENA_KEEP_MB: u64 = 4096;

fn parse_pager_backoff(raw: Option<&str>) -> bool {
    !raw.map(str::trim).is_some_and(|v| {
        v == "0"
            || v.eq_ignore_ascii_case("off")
            || v.eq_ignore_ascii_case("false")
            || v.eq_ignore_ascii_case("no")
    })
}

/// Whether consecutive stream-budget refusals yield on a `Condvar` instead of
/// busy-spinning (`LARP_PAGER_BACKOFF`, default ON; `#3746`).
fn pager_backoff_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_pager_backoff(std::env::var("LARP_PAGER_BACKOFF").ok().as_deref());
        tracing::info!(on, "pager: stream-budget refusal Condvar backoff (LARP_PAGER_BACKOFF)");
        on
    })
}

/// Parses `LARP_ARENA_KEEP` (retained committed free arena bytes; `[VODKA V3]`).
///
/// Default is 256 MiB (`None` / empty / `on` / `true` / `yes`). `0` / `off` /
/// `false` / `no` disables retention (immediate `VirtualFree(MEM_DECOMMIT)`).
/// A positive integer specifies MiB (clamped to `4096` MiB).
fn parse_arena_keep(raw: Option<&str>) -> u64 {
    let Some(v) = raw.map(str::trim) else {
        return DEFAULT_ARENA_KEEP;
    };
    if v.is_empty()
        || v.eq_ignore_ascii_case("on")
        || v.eq_ignore_ascii_case("true")
        || v.eq_ignore_ascii_case("yes")
    {
        return DEFAULT_ARENA_KEEP;
    }
    if v == "0"
        || v.eq_ignore_ascii_case("off")
        || v.eq_ignore_ascii_case("false")
        || v.eq_ignore_ascii_case("no")
    {
        return 0;
    }
    match v.parse::<u64>() {
        Ok(0) => 0,
        Ok(mb) => mb.min(MAX_ARENA_KEEP_MB) << 20,
        Err(_) => DEFAULT_ARENA_KEEP,
    }
}

/// Retained committed arena bytes (`LARP_ARENA_KEEP`, default 256 MiB; `[VODKA V3]`).
fn arena_keep_bytes() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| {
        let bytes = parse_arena_keep(std::env::var("LARP_ARENA_KEEP").ok().as_deref());
        tracing::info!(keep_mb = bytes >> 20, "pager: retained committed arena pool (LARP_ARENA_KEEP)");
        bytes
    })
}

/// Classifies a pager refusal so budget vs slot wake signals stay separate
/// (`#5963`) and `#4097` small-reserve successes (`<= SMALL_RESERVE_MAX_ALLOC`)
/// do not reset the refusal backoff streak for larger (`> 256 KiB`) allocations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefusalKind {
    BudgetLarge,
    BudgetSmall,
    Slot,
}

impl RefusalKind {
    #[inline]
    const fn budget_for(alloc_bytes: u64) -> Self {
        if alloc_bytes <= SMALL_RESERVE_MAX_ALLOC {
            Self::BudgetSmall
        } else {
            Self::BudgetLarge
        }
    }

    #[inline]
    const fn is_budget(self) -> bool {
        matches!(self, Self::BudgetLarge | Self::BudgetSmall)
    }
}

struct BackoffEpochs {
    budget: u64,
    slot: u64,
}

/// `Condvar`-based refusal backoff (`#3746`, `#5963`): replaces busy-spinning
/// when `alloc_map` repeatedly hits the stream budget or arena room limits,
/// separating budget vs slot wake signals and isolating `#4097` small-reserve
/// successes from resetting large-allocation backoff streaks.
///
/// Lock order: `epochs` is a strict leaf lock (never holds or acquires `Locked`
/// or `STATE`). Callers snapshot the relevant epoch while holding `Locked`,
/// drop `Locked` and `STATE`, and only then call [`Self::wait_after_refusal`].
struct RefusalBackoff {
    epochs: Mutex<BackoffEpochs>,
    budget_cv: Condvar,
    slot_cv: Condvar,
    large_budget_streak: AtomicU32,
    small_budget_streak: AtomicU32,
    slot_streak: AtomicU32,
}

impl RefusalBackoff {
    const fn new() -> Self {
        Self {
            epochs: Mutex::new(BackoffEpochs { budget: 0, slot: 0 }),
            budget_cv: Condvar::new(),
            slot_cv: Condvar::new(),
            large_budget_streak: AtomicU32::new(0),
            small_budget_streak: AtomicU32::new(0),
            slot_streak: AtomicU32::new(0),
        }
    }

    #[inline]
    fn streak_for(&self, kind: RefusalKind) -> &AtomicU32 {
        match kind {
            RefusalKind::BudgetLarge => &self.large_budget_streak,
            RefusalKind::BudgetSmall => &self.small_budget_streak,
            RefusalKind::Slot => &self.slot_streak,
        }
    }

    fn snapshot_epoch(&self, kind: RefusalKind) -> u64 {
        let e = self.epochs.lock().unwrap_or_else(|err| err.into_inner());
        if kind.is_budget() { e.budget } else { e.slot }
    }

    fn on_success(&self, alloc_bytes: u64) {
        self.slot_streak.store(0, Relaxed);
        self.small_budget_streak.store(0, Relaxed);
        // Only a >256 KiB allocation success proves global headroom above the
        // `#4097` small-reserve band; small-reserve hits must not reset large
        // budget refusal streaks.
        if alloc_bytes > SMALL_RESERVE_MAX_ALLOC {
            self.large_budget_streak.store(0, Relaxed);
        }
    }

    fn notify_free(&self, freed_budget: bool, freed_slots: bool) {
        if !freed_budget && !freed_slots {
            return;
        }
        if freed_budget {
            self.large_budget_streak.store(0, Relaxed);
            self.small_budget_streak.store(0, Relaxed);
        }
        self.slot_streak.store(0, Relaxed);
        let mut e = self.epochs.lock().unwrap_or_else(|err| err.into_inner());
        if freed_budget {
            e.budget = e.budget.wrapping_add(1);
            self.budget_cv.notify_all();
        }
        e.slot = e.slot.wrapping_add(1);
        self.slot_cv.notify_all();
    }

    /// Progressive backoff delay for consecutive refusal `streak` (1-indexed):
    /// `None` on the first refusal (so single-threaded eviction runs immediately),
    /// then `1 ms -> 2 ms -> 4 ms -> 8 ms`.
    const fn delay_for_streak(streak: u32) -> Option<Duration> {
        if streak <= 1 {
            None
        } else {
            let shift = if streak - 2 > 3 { 3 } else { streak - 2 };
            Some(Duration::from_millis(1u64 << shift))
        }
    }

    /// Waits briefly after a refusal (MUST be called with `Locked` and `STATE`
    /// already dropped) until `free_map` advances the matching epoch or the
    /// progressive timeout expires.
    fn wait_after_refusal(&self, kind: RefusalKind, seen_epoch: u64, enabled: bool) {
        let streak = self.streak_for(kind).fetch_add(1, Relaxed).saturating_add(1);
        if !enabled {
            return;
        }
        let Some(timeout) = Self::delay_for_streak(streak) else {
            return;
        };
        let e = self.epochs.lock().unwrap_or_else(|err| err.into_inner());
        if kind.is_budget() {
            let _ = self.budget_cv.wait_timeout_while(e, timeout, |cur| cur.budget == seen_epoch);
        } else {
            let _ = self.slot_cv.wait_timeout_while(e, timeout, |cur| cur.slot == seen_epoch);
        }
    }
}

static REFUSAL_BACKOFF: RefusalBackoff = RefusalBackoff::new();

/// Checked budget estimate for a resource map's chunk sizes (`#2434`): returns
/// `None` if rounding or summing any chunk would overflow `u64`.
fn estimate_map_bytes(sizes: impl Iterator<Item = u64>) -> Option<u64> {
    let (mut slots, mut blocks) = (0u64, 0u64);
    for s in sizes {
        let rounded4k = s.checked_add(4095)?;
        if rounded4k < 0x10000 {
            slots = slots.checked_add(rounded4k & 0xF000)?;
        } else {
            let b = s.checked_add(0xFFFF)? & !0xFFFF;
            blocks = blocks.checked_add(b)?;
        }
    }
    let slot_pages = slots.checked_add(0xFFFF)? & !0xFFFF;
    blocks.checked_add(slot_pages)
}

/// Tracks which 64 KiB arena pages are currently `MEM_COMMIT`, allowing up to
/// `keep_cap_pages` freed pages to remain committed for zero-syscall reuse
/// (`[VODKA V3]` `LARP_ARENA_KEEP`).
struct ArenaPages {
    bits: Vec<u64>,
    total_pages: u32,
    kept_free_pages: u32,
    keep_cap_pages: u32,
}

impl ArenaPages {
    fn new(total_pages: u32, keep_bytes: u64) -> Self {
        let words = (total_pages as usize).div_ceil(64);
        let keep_cap_pages = (keep_bytes / PAGE as u64).min(u64::from(total_pages)) as u32;
        Self {
            bits: vec![0u64; words],
            total_pages,
            kept_free_pages: 0,
            keep_cap_pages,
        }
    }

    #[inline]
    fn is_committed(&self, page: u32) -> bool {
        let idx = page as usize;
        (self.bits[idx / 64] >> (idx % 64)) & 1 != 0
    }

    fn set_range(&mut self, page: u32, pages: u32, committed: bool) {
        for p in page..page.saturating_add(pages).min(self.total_pages) {
            let idx = p as usize;
            let mask = 1u64 << (idx % 64);
            if committed {
                self.bits[idx / 64] |= mask;
            } else {
                self.bits[idx / 64] &= !mask;
            }
        }
    }

    /// Ensures all `pages` starting at `page` are committed, invoking
    /// `do_commit(start, count)` only for contiguous uncommitted sub-runs.
    /// Returns `true` when the entire range is committed and ready to hand out.
    fn commit_range(
        &mut self,
        page: u32,
        pages: u32,
        mut do_commit: impl FnMut(u32, u32) -> bool,
    ) -> bool {
        if pages == 0 {
            return true;
        }
        let end = page.saturating_add(pages).min(self.total_pages);
        let mut cur = page;
        while cur < end {
            if self.is_committed(cur) {
                cur += 1;
                continue;
            }
            let run_start = cur;
            while cur < end && !self.is_committed(cur) {
                cur += 1;
            }
            let run_len = cur - run_start;
            if !do_commit(run_start, run_len) {
                return false;
            }
            self.set_range(run_start, run_len, true);
            self.kept_free_pages += run_len;
        }
        let span = end - page;
        self.kept_free_pages = self.kept_free_pages.saturating_sub(span);
        true
    }

    /// Returns `pages` starting at `page` from handed-out to free: keeps pages
    /// committed while `kept_free_pages < keep_cap_pages` and calls
    /// `do_decommit(start, count)` for any excess pages.
    fn release_range(
        &mut self,
        page: u32,
        pages: u32,
        mut do_decommit: impl FnMut(u32, u32) -> bool,
    ) {
        if pages == 0 {
            return;
        }
        let end = page.saturating_add(pages).min(self.total_pages);
        let mut cur = page;
        while cur < end {
            if !self.is_committed(cur) {
                cur += 1;
                continue;
            }
            let run_start = cur;
            while cur < end && self.is_committed(cur) {
                cur += 1;
            }
            let run_len = cur - run_start;
            let room = self.keep_cap_pages.saturating_sub(self.kept_free_pages);
            let keep = run_len.min(room);
            self.kept_free_pages += keep;
            let drop_len = run_len - keep;
            if drop_len > 0 {
                let drop_start = run_start + keep;
                if do_decommit(drop_start, drop_len) {
                    self.set_range(drop_start, drop_len, false);
                } else {
                    self.kept_free_pages += drop_len;
                }
            }
        }
    }
}

/// Where the title keeps what the allocator works with: offsets resolved to
/// addresses in its image.
#[derive(Clone, Copy, Debug)]
pub struct Title {
    /// `g_xmem_pager_lock` and the title's functions that take and give
    /// it (`fn(&lock)`).
    pub lock: usize,
    pub lock_fn: usize,
    pub unlock_fn: usize,
    /// `g_mem_stream_pool_used`, `g_mem_stream_pool_budget` (eight bytes
    /// each), `g_mem_stream_starved` (a byte) and the peak of the used
    /// count (eight bytes).
    pub used: usize,
    pub budget: usize,
    pub starved: usize,
    pub peak: usize,
    /// `g_mem_stream_category_budgets`: [`CATEGORIES`] budgets of eight
    /// bytes each.
    pub categories: usize,
}

/// The title's streaming categories, each with a budget of its own.
const CATEGORIES: usize = 10;

/// Where the title keeps the allocator's lock and counters ([`install`]).
static TITLE: OnceLock<Title> = OnceLock::new();
/// The pool budget the launch asked for, in bytes; 0 for the title's own
/// ([`install`], [`lower_budget`]).
static ASKED: AtomicU64 = AtomicU64::new(0);
/// Whether a storage read the layer serves, not finished, writes `[at, at +
/// len)` (`larp_hle` dstorage `destination_in_flight`).
static IN_FLIGHT: OnceLock<fn(usize, usize) -> bool> = OnceLock::new();
/// The arena's start and length, from [`open`].
static ARENA: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
/// The length of the reservation [`open`] was given, which the title is told as its windows'
/// size (the arena is its whole 64 KiB pages).
static RESERVED: AtomicUsize = AtomicUsize::new(0);

/// Whether any of `[at, at + len)` lies in the address range of streamed memory: the
/// reservation published as the pager's windows, `[base, base + its size)` as the title tests
/// an address against them (false before [`open`]). No buffer of `crate::rt` that holds
/// ray-tracing structures has a card range that meets it, so a structure's card address is
/// never a prebuilt structure's title address, nor an address the title would rebase as one
/// of its windows'.
pub(crate) fn meets_window(at: u64, len: u64) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed) as u64, RESERVED.load(Relaxed) as u64);
    size != 0 && at < base + size && base < at.saturating_add(len.max(1))
}

/// Whether `[at, at + len)` lies in the arena (none before [`open`]).
pub(crate) fn in_arena(at: usize, len: usize) -> bool {
    let (base, size) = (ARENA[0].load(Relaxed), ARENA[1].load(Relaxed));
    size != 0 && at >= base && at.checked_add(len).is_some_and(|end| end <= base + size)
}

/// The front end replaced the pager's entry points; `title` is where the
/// title keeps its lock and counters, `in_flight` whether a storage read
/// still writes a range, `budget` the pool budget the launch asked for in
/// place of the title's ([`lower_budget`]). Call before the title runs.
pub fn install(title: Title, in_flight: fn(usize, usize) -> bool, budget: Option<u64>) {
    let _ = TITLE.set(title);
    let _ = IN_FLIGHT.set(in_flight);
    ASKED.store(budget.unwrap_or(0), Relaxed);
}

/// The pool budget to lower the title's to: the launch's own where it asked
/// for one, else — on a card whose dedicated memory is under 10 GiB — a
/// third of the smaller of that and the process's current card budget,
/// else none (the title's stands). The classification is by the adapter's
/// physical memory, not the process budget (which moves with other
/// processes and `--card-budget`): a large card under pressure is not a
/// small card. The title's budgets are sized for a console's memory and
/// it asks the system nothing, so on an 8 GB card the unasked-for budget
/// streams past what the card can hold beside the title's other memory
/// and the layer's own heaps; a third leaves that memory its room while
/// staying near the 2500 MB the setup guide recommends there.
/// [`lower_budget`] still only ever lowers.
fn auto_stream_budget(asked: u64, process_budget: u64, physical: u64) -> u64 {
    if asked != 0 {
        return asked;
    }
    if physical == 0 || physical >= (10 << 30) {
        return 0;
    }
    (process_budget.min(physical) / 3) & !0xFFFF
}

/// Where the title's pool budget came from: [`BUDGET_TITLES`] until
/// [`lower_budget`] lowers it.
static BUDGET_FROM: AtomicU8 = AtomicU8::new(BUDGET_TITLES);
const BUDGET_TITLES: u8 = 0;
const BUDGET_ASKED: u8 = 1;
const BUDGET_AUTO: u8 = 2;

/// [`BUDGET_FROM`] in words, for the refusal line.
fn budget_from(from: u8) -> &'static str {
    match from {
        BUDGET_ASKED => "asked for at launch",
        BUDGET_AUTO => "automatic for this card's memory",
        _ => "the title's own",
    }
}

/// The budget the launch asked for (`larp run --stream-budget`) takes
/// the place of the title's, with the category budgets lowered in its
/// ratio. Where the launch asked for none and the adapter's dedicated
/// memory is under 10 GiB, a third of the smaller of that and the
/// process's card budget is asked for instead ([`auto_stream_budget`]).
///
/// The title's budgets are constants its graphics init sets by the console
/// it sees (`xmem_set_stream_budgets`: the pool's and one for each
/// category), sized for a console's memory; it asks the system nothing.
/// The card's memory the layer takes for streamed textures and buffers
/// follows what the title streams, so a card with less memory than the
/// console needs the title to stream less, and the budgets are the title's
/// own means for that: its fit lowers the level caps of the lowest
/// priority owners of a category that is over its budget, and a hand-out
/// past the pool's is refused. Lowering the pool's alone would refuse
/// loads without telling the fit what to thin, hence the categories.
///
/// Called from [`open`]: the title's init calls the pager's init right
/// after it has set the budgets and has read the pool's for nothing but
/// that call's arguments, and no hand-out comes before it. A budget is a
/// multiple of 64 KiB, as the title counts its use (a small page is
/// refused where the use equals the budget). Only lower: one at or above
/// the title's leaves the title's.
/// Maximum allocation size eligible for the small-allocation budget reserve
/// (`256 KiB`: covers 64 KiB small pages, UI/map tiles, and 213 KiB phone
/// gallery thumbnails while keeping large world textures/geometry strictly
/// bounded by `g_mem_stream_pool_budget`; upstream `#4097`).
const SMALL_RESERVE_MAX_ALLOC: u64 = 256 << 10;
/// Protected headroom above a lowered `g_mem_stream_pool_budget` reserved
/// exclusively for small allocations (`<= SMALL_RESERVE_MAX_ALLOC`), clamped
/// to [`NATIVE_BUDGET`].
const SMALL_RESERVE_BYTES: u64 = 128 << 20;
/// The title's native `g_mem_stream_pool_budget` before [`lower_budget`]
/// lowered it (`0` if never lowered or reserve disabled).
static NATIVE_BUDGET: AtomicU64 = AtomicU64::new(0);

fn small_reserve_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::default_on("LARP_STREAM_SMALL_RESERVE"))
}

#[inline]
fn small_reserve_native_ceiling(from: u8, own: u64, process_budget: u64) -> u64 {
    if from == BUDGET_ASKED && process_budget > 0 { own } else { 0 }
}

#[inline]
fn budget_limit_for(bytes: u64, budget: u64, native_budget: u64) -> u64 {
    if bytes <= SMALL_RESERVE_MAX_ALLOC && native_budget > budget {
        budget.saturating_add(SMALL_RESERVE_BYTES).min(native_budget)
    } else {
        budget
    }
}

#[inline]
fn allows_handout(used: u64, alloc_bytes: u64, charge_bytes: u64, budget: u64, native_budget: u64) -> bool {
    let limit = budget_limit_for(alloc_bytes, budget, native_budget);
    used.checked_add(charge_bytes).is_some_and(|sum| sum <= limit)
}

fn lower_budget() {
    let asked = ASKED.load(Relaxed) & !0xFFFF;
    let from = if asked != 0 { BUDGET_ASKED } else { BUDGET_AUTO };
    let source = if asked != 0 { "--stream-budget" } else { "auto for this card's memory" };
    let physical = crate::host::host().map_or(0, |h| h.adapter_memory());
    let process = crate::cardmem::figures().map_or(0, |f| f.budget);
    let asked = auto_stream_budget(asked, process, physical);
    if asked == 0 {
        return;
    }
    let t = title();
    // SAFETY: the title's pool budget, eight bytes in its mapped image.
    let own = unsafe { (t.budget as *const u64).read_volatile() };
    if own == 0 || asked >= own {
        tracing::warn!(
            asked_mb = asked >> 20,
            title_mb = own >> 20,
            "streamed memory: the budget asked for ({}) is not below the title's, which stays",
            source
        );
        return;
    }
    let mut categories = [[0u64; 2]; CATEGORIES];
    for (i, c) in categories.iter_mut().enumerate() {
        let at = (t.categories + i * 8) as *mut u64;
        // SAFETY: the title's ten budgets, eight bytes each, in its mapped
        // image; its init thread is in the pager's init and nothing reads
        // them before a hand-out.
        unsafe {
            c[0] = at.read_volatile();
            c[1] = ((u128::from(c[0]) * u128::from(asked) / u128::from(own)) as u64) & !0xFFFF;
            at.write_volatile(c[1]);
        }
    }
    // SAFETY: the title's pool budget, as above.
    unsafe { (t.budget as *mut u64).write_volatile(asked) };
    let reserve_ceiling = if small_reserve_enabled() {
        small_reserve_native_ceiling(from, own, process)
    } else {
        0
    };
    NATIVE_BUDGET.store(reserve_ceiling, Relaxed);
    BUDGET_FROM.store(from, Relaxed);
    let mb = |i: usize| categories.iter().map(|c| format!("{:.1}", c[i] as f64 / 1048576.0)).collect::<Vec<_>>().join(", ");
    if reserve_ceiling > asked {
        let reserve_mb = budget_limit_for(SMALL_RESERVE_MAX_ALLOC, asked, reserve_ceiling).saturating_sub(asked) >> 20;
        tracing::info!(
            "streamed memory: the title's pool budget lowered from {} MB to {} MB (+{} MB reserve for <=256 KiB \
             allocations, LARP_STREAM_SMALL_RESERVE, {}), its category budgets from {} MB to {} MB",
            own >> 20,
            asked >> 20,
            reserve_mb,
            source,
            mb(0),
            mb(1)
        );
    } else {
        tracing::info!(
            "streamed memory: the title's pool budget lowered from {} MB to {} MB ({}), its category budgets from {} MB to {} MB",
            own >> 20,
            asked >> 20,
            source,
            mb(0),
            mb(1)
        );
    }
}

/// The arena `[base, base + len)` was reserved (in place of
/// `xmem_pager_init`): hand-outs come from it from now on.
pub fn open(base: usize, len: usize) {
    let pages = (len / PAGE) as u32;
    RESERVED.store(len, Relaxed);
    ARENA[0].store(base, Relaxed);
    ARENA[1].store(pages as usize * PAGE, Relaxed);
    *state() = Some(State::new(base, pages));
    lower_budget();
    tracing::debug!(
        base = format_args!("{base:#x}"),
        len = format_args!("{:#x}", pages as usize * PAGE),
        "streamed memory: the layer's allocator serves the pager's hand-outs from this arena (both of the pager's \
         windows)"
    );
    // A structure buffer made before the range was known may meet it (counted).
    crate::rt::window_opened(base as u64, len as u64);
}

/// The arena of `len` bytes could not be reserved: the pager's windows
/// stay unset (said).
pub fn not_reserved(len: usize) {
    tracing::error!(
        len = format_args!("{len:#x}"),
        "streamed memory: the arena could not be reserved; the pager's windows stay unset"
    );
}

fn title() -> &'static Title {
    TITLE.get().expect("the allocator is installed before the title runs")
}

/// The title's lock, held while this lives.
struct Locked(&'static Title);

impl Locked {
    fn take() -> Locked {
        let t = title();
        // SAFETY: the title's lock function on its lock, as its pager calls it.
        let lock: extern "system" fn(usize) = unsafe { std::mem::transmute(t.lock_fn) };
        lock(t.lock);
        Locked(t)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: as above.
        let unlock: extern "system" fn(usize) = unsafe { std::mem::transmute(self.0.unlock_fn) };
        unlock(self.0.lock);
    }
}

/// Sentinel for [`BudgetSnapshot::starved_frame`] meaning no locked refusal
/// has published `g_mem_stream_starved = 1` for the current frame yet.
const NO_STARVED_FRAME: u64 = u64::MAX;

/// Synchronized Rust-atomic mirror of the title's stream pool budget state,
/// updated exclusively while holding [`Locked`] (and on single-threaded
/// initialization) using a monotonic seqlock sequence counter.
///
/// Protocol:
/// - `alloc_map()` NEVER reads or writes title-owned memory (`used`, `budget`,
///   `starved`) outside [`Locked`].
/// - `seq` is `0` before the first locked publication, odd while a locked
///   writer is mutating fields, and even (`>= 2`) when `(used, budget,
///   starved_frame)` form a coherent snapshot. Every locked mutation or
///   invalidation advances `seq` by `+2`, preventing ABA even when a free and
///   a subsequent refusal happen in the same frame.
/// - Every `Locked::set_used(v)` updates `used = v` under `seq`; if `v`
///   decreased (memory freed), it also resets `starved_frame = NO_STARVED_FRAME`
///   inside the same sequence update so any in-flight or subsequent reader
///   re-enters `Locked`.
/// - On any locked budget refusal in frame `f`, `alloc_map()` writes
///   `g_mem_stream_starved = 1` **under `Locked`** and publishes
///   `(used, budget, starved_frame = f)` under `seq`.
/// - `try_fast_refuse(total, frame)` may refuse lock-free ONLY when:
///   1. `seq1 = seq.load(Acquire)` is non-zero and even,
///   2. `starved_frame == frame` (guaranteeing `g_mem_stream_starved` was
///      already set under `Locked` in this frame),
///   3. `fence(Acquire); seq.load(Relaxed) == seq1` (guaranteeing no free,
///      budget update, or same-frame re-publication interleaved with the read),
///   4. `!allows_handout(used, total, total, budget, NATIVE_BUDGET.load(Relaxed))`.
struct BudgetSnapshot {
    seq: AtomicU64,
    used: AtomicU64,
    budget: AtomicU64,
    starved_frame: AtomicU64,
}

impl BudgetSnapshot {
    const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            used: AtomicU64::new(0),
            budget: AtomicU64::new(0),
            starved_frame: AtomicU64::new(NO_STARVED_FRAME),
        }
    }

    /// Executes a writer update exclusively under [`Locked`], advancing `seq`
    /// to odd before mutating payload fields and to the next even generation
    /// with `Release` afterward.
    #[inline]
    fn write_locked(&self, f: impl FnOnce()) {
        let s = self.seq.load(Relaxed);
        debug_assert_eq!(s & 1, 0, "BudgetSnapshot writer must hold Locked");
        self.seq.store(s.wrapping_add(1), Relaxed);
        std::sync::atomic::fence(Release);
        f();
        self.seq.store(s.wrapping_add(2), Release);
    }

    /// Publishes `(used, budget)` read while holding [`Locked`].
    fn publish_locked(&self, used: u64, budget: u64) {
        let uninitialized = self.seq.load(Relaxed) == 0;
        let prev_used = self.used.load(Relaxed);
        let prev_budget = self.budget.load(Relaxed);
        let freed = used < prev_used || budget > prev_budget;
        if !uninitialized && !freed && used == prev_used && budget == prev_budget {
            return;
        }
        self.write_locked(|| {
            self.used.store(used, Relaxed);
            self.budget.store(budget, Relaxed);
            if freed {
                self.starved_frame.store(NO_STARVED_FRAME, Relaxed);
            }
        });
    }

    /// Publishes an updated `used` counter written while holding [`Locked`].
    fn set_used_locked(&self, used: u64) {
        if self.seq.load(Relaxed) == 0 {
            return;
        }
        let prev = self.used.load(Relaxed);
        if used == prev {
            return;
        }
        self.write_locked(|| {
            self.used.store(used, Relaxed);
            if used < prev {
                self.starved_frame.store(NO_STARVED_FRAME, Relaxed);
            }
        });
    }

    /// Publishes that `g_mem_stream_starved = 1` was written under [`Locked`]
    /// during `frame` alongside the current `(used, budget)`.
    fn publish_starved_locked(&self, used: u64, budget: u64, frame: u64) {
        self.write_locked(|| {
            self.used.store(used, Relaxed);
            self.budget.store(budget, Relaxed);
            self.starved_frame.store(frame, Relaxed);
        });
    }

    /// Lock-free fast-path refusal check using only our own Rust atomics.
    #[inline]
    fn try_fast_refuse(&self, total: u64, frame: u64) -> bool {
        self.try_fast_refuse_with_hooks(total, frame, || {}, || {})
    }

    #[inline]
    fn try_fast_refuse_with_hooks(
        &self,
        total: u64,
        frame: u64,
        after_frame: impl FnOnce(),
        after_fields: impl FnOnce(),
    ) -> bool {
        let seq1 = self.seq.load(Acquire);
        if seq1 == 0 || (seq1 & 1) != 0 {
            return false;
        }
        let starved_frame = self.starved_frame.load(Relaxed);
        if starved_frame != frame {
            return false;
        }
        after_frame();
        let used = self.used.load(Relaxed);
        let budget = self.budget.load(Relaxed);
        after_fields();
        std::sync::atomic::fence(Acquire);
        if self.seq.load(Relaxed) != seq1 {
            return false;
        }
        !allows_handout(used, total, total, budget, NATIVE_BUDGET.load(Relaxed))
    }
}

static BUDGET_SNAPSHOT: BudgetSnapshot = BudgetSnapshot::new();

/// Sets the title's `g_mem_stream_starved` byte to 1 only if it is currently 0.
/// Must ONLY be called while holding [`Locked`]. `starved` sits 8 bytes below
/// `g_mem_stream_pool_used` (same 64-byte cache line), so skipping redundant
/// stores avoids dirtying that shared cache line unnecessarily.
#[inline]
unsafe fn mark_starved_locked(starved: usize) {
    let ptr = starved as *mut u8;
    // SAFETY: caller holds `Locked` and `starved` is the title's live byte.
    unsafe {
        if ptr.read_volatile() == 0 {
            ptr.write_volatile(1);
        }
    }
}

/// Returns whether adding `total` bytes to `used` exceeds `budget`, matching
/// the title's wrapping arithmetic.
#[cfg(test)]
#[inline]
fn exceeds_budget(used: u64, total: u64, budget: u64) -> bool {
    used.wrapping_add(total) > budget
}

/// Computes the title's pre-allocation budget estimate for a resource map of
/// `count` chunks whose sizes come from `size(i)`.
#[cfg(test)]
#[inline]
fn estimate_map_total(count: usize, size: impl Fn(usize) -> u64) -> u64 {
    let (mut slots, mut blocks) = (0u32, 0u64);
    for i in 0..count {
        let s = size(i);
        if s.wrapping_add(4095) < 0x10000 {
            slots = slots.wrapping_add((s.wrapping_add(4095) & 0xF000) as u32);
        } else {
            blocks = blocks.wrapping_add(round64k(s));
        }
    }
    blocks.wrapping_add(u64::from(slots.wrapping_add(0xFFFF) & 0xFFFF_0000))
}

impl Locked {
    fn used(&self) -> u64 {
        // SAFETY: the title's counter, eight bytes in its image; written
        // under the lock this holds.
        unsafe { (self.0.used as *const u64).read_volatile() }
    }
    fn set_used(&self, v: u64) {
        // SAFETY: as above.
        unsafe { (self.0.used as *mut u64).write_volatile(v) };
        BUDGET_SNAPSHOT.set_used_locked(v);
    }
    fn budget(&self) -> u64 {
        // SAFETY: as above.
        unsafe { (self.0.budget as *const u64).read_volatile() }
    }
    fn starve(&self) {
        // SAFETY: holding `Locked`; `starved` is the title's live byte.
        unsafe { mark_starved_locked(self.0.starved) }
    }
    fn peak(&self) {
        let used = self.used();
        // SAFETY: the title's peak, eight bytes in its image.
        unsafe {
            let peak = self.0.peak as *mut u64;
            if peak.read_volatile() < used {
                peak.write_volatile(used);
            }
        }
    }
}

/// What a block was handed out for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A resource map's virtual chunk: the CPU's.
    Cpu,
    /// A physical chunk: the GPU's.
    Gpu,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    order: u8,
    kind: Kind,
    /// Its first pages that are committed: its chunk's.
    committed: u32,
}

/// A small page: whether it holds GPU chunks, and which of its 16 slots are
/// handed out.
#[derive(Clone, Copy, Debug)]
struct Small {
    gpu: bool,
    used: u16,
}

/// The longest run of free slots in a small page's bitmap: its start and
/// length.
fn longest_free(used: u16) -> (u32, u32) {
    let (mut best, mut at, mut run) = ((0, 0), 0, 0);
    for slot in 0..16 {
        if used >> slot & 1 == 0 {
            if run == 0 {
                at = slot;
            }
            run += 1;
            if run > best.1 {
                best = (at, run);
            }
        } else {
            run = 0;
        }
    }
    best
}

/// The first run of `n` free slots in a small page's bitmap.
fn first_fit(used: u16, n: u32) -> Option<u32> {
    let mask = ((1u32 << n) - 1) as u16;
    (0..=16 - n).find(|&slot| used & (mask << slot) == 0)
}

/// The buddy allocator over the arena's pages: free blocks by order, each
/// at a page aligned to its size.
struct Buddy {
    free: Vec<BTreeSet<u32>>,
}

impl Buddy {
    fn new(pages: u32) -> Buddy {
        let mut free = vec![BTreeSet::new(); MAX_ORDER + 1];
        let mut at = 0u32;
        while at < pages {
            let order = (0..=MAX_ORDER as u32)
                .rev()
                .find(|&k| at % (1 << k) == 0 && at as u64 + (1u64 << k) <= pages as u64)
                .unwrap_or(0);
            free[order as usize].insert(at);
            at += 1 << order;
        }
        Buddy { free }
    }

    /// A block of 2^`order` pages: the lowest free one that fits.
    fn take(&mut self, order: usize) -> Option<u32> {
        let (mut k, at) =
            (order..=MAX_ORDER).filter_map(|k| Some((k, *self.free[k].first()?))).min_by_key(|&(_, at)| at)?;
        self.free[k].remove(&at);
        while k > order {
            k -= 1;
            self.free[k].insert(at + (1 << k));
        }
        Some(at)
    }

    fn give(&mut self, mut at: u32, mut order: usize) {
        while order < MAX_ORDER {
            let buddy = at ^ (1 << order);
            if !self.free[order].remove(&buddy) {
                break;
            }
            at = at.min(buddy);
            order += 1;
        }
        self.free[order].insert(at);
    }
}

/// The order of the block for `bytes`: the power of two of pages that holds
/// them.
fn order_for(bytes: u64) -> usize {
    let pages = bytes.div_ceil(PAGE as u64).max(1);
    pages.next_power_of_two().trailing_zeros() as usize
}

fn round64k(bytes: u64) -> u64 {
    bytes.wrapping_add(0xFFFF) & !0xFFFF
}

struct State {
    base: usize,
    pages: u32,
    buddy: Buddy,
    /// Per-page `MEM_COMMIT` bitmap and kept-free pool (`[VODKA V3]` `LARP_ARENA_KEEP`).
    committed_pages: ArenaPages,
    /// Live blocks by first page.
    blocks: BTreeMap<u32, Block>,
    /// Small pages by page, and per class (CPU 0, GPU 1) and longest free
    /// run (1 to 16) the pages that have it.
    small: BTreeMap<u32, Small>,
    runs: [[BTreeSet<u32>; 17]; 2],
    /// Blocks given back while a storage read still wrote them (first
    /// page, order and committed pages): free again once it does not
    /// ([`State::settle`]).
    resting: Vec<(u32, usize, u32)>,
    /// What is handed out, by the allocator's own count: blocks of chunks
    /// (their chunks' bytes rounded to 64 KiB), small pages (64 KiB each).
    counted: u64,
}

/// Settles resting blocks in place, keeping the vector's allocation for later waits.
fn settle_resting(
    resting: &mut Vec<(u32, usize, u32)>,
    mut written: impl FnMut(u32, usize) -> bool,
    mut release: impl FnMut(u32, usize, u32),
) {
    let mut i = 0;
    while i < resting.len() {
        let (page, order, committed) = resting[i];
        if written(page, order) {
            i += 1;
        } else {
            // Resting ranges are independent; their order does not affect release.
            resting.swap_remove(i);
            release(page, order, committed);
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(base: usize, pages: u32) -> State {
        State {
            base,
            pages,
            buddy: Buddy::new(pages),
            committed_pages: ArenaPages::new(pages, arena_keep_bytes()),
            blocks: BTreeMap::new(),
            small: BTreeMap::new(),
            runs: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            resting: Vec::new(),
            counted: 0,
        }
    }

    fn address(&self, page: u32) -> usize {
        self.base + page as usize * PAGE
    }

    /// The arena page of `address`, if it lies in the arena.
    fn page_of(&self, address: usize) -> Option<u32> {
        let off = address.checked_sub(self.base)?;
        let page = (off / PAGE) as u32;
        (page < self.pages).then_some(page)
    }

    /// Whether a storage read still writes the block of 2^`order` pages at
    /// `page`. Asks the scheduler's destination index with the allocator's
    /// lock held: counted, with its time.
    fn written(&self, page: u32, order: usize) -> bool {
        Self::written_at(self.base, page, order)
    }

    fn written_at(base: usize, page: u32, order: usize) -> bool {
        let Some(f) = IN_FLIGHT.get() else { return false };
        let started = std::time::Instant::now();
        let written = f(base + page as usize * PAGE, PAGE << order);
        add(IN_FLIGHT_ASKS, 1);
        add(IN_FLIGHT_NS, started.elapsed().as_nanos() as u64);
        written
    }

    /// A block nothing holds any more, its first `committed` pages
    /// committed, goes back to the free ones and its pages to the system,
    /// unless a storage read still writes it: then it rests as it is.
    fn give(&mut self, page: u32, order: usize, committed: u32) {
        if self.written(page, order) {
            self.resting.push((page, order, committed));
            add(RESTED, 1);
        } else {
            self.decommit(page, committed);
            self.buddy.give(page, order);
        }
    }

    /// The resting blocks whose reads are done go back to the free ones.
    fn settle(&mut self) {
        let base = self.base;
        let (resting, buddy, committed_pages) =
            (&mut self.resting, &mut self.buddy, &mut self.committed_pages);
        settle_resting(
            resting,
            |page, order| Self::written_at(base, page, order),
            |page, order, committed| {
                committed_pages.release_range(page, committed, |p, n| Self::decommit_at(base, p, n));
                buddy.give(page, order);
            },
        );
    }

    /// Commits any uncommitted pages in `page..page + pages` (`[VODKA V3]`
    /// reuses already-committed pages from the `LARP_ARENA_KEEP` pool with zero
    /// syscalls); false if the host refused.
    fn commit(&mut self, page: u32, pages: u32) -> bool {
        let base = self.base;
        self.committed_pages
            .commit_range(page, pages, |p, n| Self::commit_at(base, p, n))
    }

    fn commit_at(base: usize, page: u32, pages: u32) -> bool {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
        let _zone = larp_tracy::zone_fine!("streamed: arena pages committed");
        let started = std::time::Instant::now();
        let (at, len) = (base + page as usize * PAGE, pages as usize * PAGE);
        // SAFETY: inside the arena's reservation, which is ours.
        let done = unsafe { VirtualAlloc(at as *const _, len, MEM_COMMIT, PAGE_READWRITE) };
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if done.is_null() {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = std::io::Error::last_os_error().to_string(),
                "streamed memory: the host refused to commit pages of the arena; the hand-out is refused"
            );
            return false;
        }
        add(COMMITS, 1);
        COMMITTED.fetch_add(len as u64, Relaxed);
        true
    }

    /// Releases `pages` committed pages from `page`, retaining up to
    /// `LARP_ARENA_KEEP` free committed bytes for fast reuse and decommitting
    /// any excess back to the OS.
    fn decommit(&mut self, page: u32, pages: u32) {
        let base = self.base;
        self.committed_pages
            .release_range(page, pages, |p, n| Self::decommit_at(base, p, n));
    }

    fn decommit_at(base: usize, page: u32, pages: u32) -> bool {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        let _zone = larp_tracy::zone_fine!("streamed: arena pages decommitted");
        let started = std::time::Instant::now();
        let (at, len) = (base + page as usize * PAGE, pages as usize * PAGE);
        // SAFETY: pages of the arena's reservation that nothing is handed
        // out in and no storage read writes (`give`, `settle`).
        let done = unsafe { VirtualFree(at as *mut _, len, MEM_DECOMMIT) } != 0;
        add(SYSTEM_NS, started.elapsed().as_nanos() as u64);
        if !done {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len = format_args!("{len:#x}"),
                error = std::io::Error::last_os_error().to_string(),
                "streamed memory: the host refused to decommit pages of the arena; they stay committed"
            );
            return false;
        }
        add(DECOMMITS, 1);
        COMMITTED.fetch_sub(len as u64, Relaxed);
        true
    }

    /// A block that holds `bytes`, handed out as `kind`: it counts `bytes`
    /// (a multiple of 64 KiB).
    fn block(&mut self, bytes: u64, kind: Kind) -> Option<usize> {
        let order = order_for(bytes);
        self.settle();
        let Some(page) = self.buddy.take(order) else {
            refuse(REFUSED_ROOM, round64k(bytes));
            return None;
        };
        let committed = (round64k(bytes) / PAGE as u64) as u32;
        if !self.commit(page, committed) {
            self.buddy.give(page, order);
            refuse(REFUSED_ROOM, round64k(bytes));
            return None;
        }
        self.blocks.insert(page, Block { order: order as u8, kind, committed });
        self.counted += round64k(bytes);
        Some(self.address(page))
    }

    /// Gives back the block at `address` that was handed out as `kind` for
    /// `bytes`: its bytes counted, or None (said) if no such block is live.
    fn unblock(&mut self, address: usize, bytes: u64, kind: Kind, what: &str) -> Option<Block> {
        let page = self.page_of(address).filter(|&p| self.address(p) == address);
        let Some((page, b)) = page.and_then(|p| Some((p, *self.blocks.get(&p)?))) else {
            breach(format_args!("{what}: {address:#x}+{bytes:#x} is no block handed out; nothing is given back"));
            return None;
        };
        if b.kind != kind || (PAGE << b.order) < round64k(bytes) as usize {
            breach(format_args!(
                "{what}: {address:#x}+{bytes:#x} does not match the block handed out there ({:?}, {:#x} bytes); \
                 nothing is given back",
                b.kind,
                PAGE << b.order
            ));
            return None;
        }
        // Lock order: pager then pieces. Finish any deferred vertex copy
        // and invalidate its identity before decommitting or reusing the block.
        crate::pieces::released(address, PAGE << b.order);
        self.blocks.remove(&page);
        self.give(page, b.order as usize, b.committed);
        self.counted = self.counted.saturating_sub(round64k(bytes));
        crate::rt::released(address, PAGE << b.order);
        Some(b)
    }

    fn index(&mut self, page: u32, s: Small, on: bool) {
        let run = if s.used == u16::MAX { 0 } else { longest_free(s.used).1 } as usize;
        if run == 0 {
            return;
        }
        let set = &mut self.runs[usize::from(s.gpu)][run];
        if on {
            set.insert(page);
        } else {
            set.remove(&page);
        }
    }

    fn set_small(&mut self, page: u32, s: Small) {
        if let Some(old) = self.small.insert(page, s) {
            self.index(page, old, false);
        }
        self.index(page, s, true);
    }

    /// `n` slots (1 to 16) in a small page of the class, from an existing
    /// page if one has them; a new page adds 64 KiB to the title's count,
    /// unless it stands at the budget.
    fn slots(&mut self, t: &Locked, n: u32, gpu: bool) -> Option<usize> {
        if n <= 15 {
            let found = (n as usize..=16)
                .filter_map(|run| self.runs[usize::from(gpu)][run].first().copied())
                .min();
            if let Some(page) = found {
                let mut s = self.small[&page];
                let slot = first_fit(s.used, n).expect("a page indexed by its longest free run has it");
                s.used |= (((1u32 << n) - 1) as u16) << slot;
                self.set_small(page, s);
                return Some(self.address(page) + slot as usize * SLOT);
            }
        }
        let asked = u64::from(n) * SLOT as u64;
        if !allows_handout(t.used(), asked, PAGE as u64, t.budget(), NATIVE_BUDGET.load(Relaxed)) {
            refuse(REFUSED_BUDGET, asked);
            return None;
        }
        self.settle();
        let Some(page) = self.buddy.take(0) else {
            refuse(REFUSED_ROOM, asked);
            return None;
        };
        if !self.commit(page, 1) {
            self.buddy.give(page, 0);
            refuse(REFUSED_ROOM, asked);
            return None;
        }
        t.set_used(t.used() + PAGE as u64);
        self.counted += PAGE as u64;
        self.set_small(page, Small { gpu, used: ((1u32 << n) - 1) as u16 });
        add(SMALL_PAGES, 1);
        Some(self.address(page))
    }

    /// Gives back `n` slots from `address` (the title's
    /// `xmem_pager_free_small`): a page handed out as a one-page block
    /// becomes a small page first, all of its slots handed out; a small page
    /// emptied goes back, and takes 64 KiB from the title's count.
    fn unslot(&mut self, t: &Locked, address: usize, n: u32, what: &str) {
        let Some(page) = self.page_of(address) else {
            breach(format_args!("{what}: {address:#x} is outside the arena; nothing is given back"));
            return;
        };
        let slot = ((address - self.address(page)) / SLOT) as u32;
        if n == 0 || slot + n > 16 || address % SLOT != 0 {
            breach(format_args!(
                "{what}: {n} slots from {address:#x} do not lie in one small page; nothing is given back"
            ));
            return;
        }
        if !self.small.contains_key(&page) {
            match self.blocks.get(&page) {
                Some(b) if b.order == 0 => {
                    let gpu = b.kind == Kind::Gpu;
                    self.blocks.remove(&page);
                    // Its 64 KiB stay counted, as the small page's.
                    self.set_small(page, Small { gpu, used: u16::MAX });
                    add(MADE_SMALL, 1);
                }
                _ => {
                    breach(format_args!(
                        "{what}: {n} slots from {address:#x}, a page that is no small page; nothing is given back"
                    ));
                    return;
                }
            }
        }
        let mut s = self.small[&page];
        let mask = (((1u32 << n) - 1) as u16) << slot;
        if s.used & mask != mask {
            breach(format_args!(
                "{what}: {n} slots from {address:#x}, of which some were not handed out (page {:#06x}); nothing is \
                 given back",
                s.used
            ));
            return;
        }
        // As in unblock, wait for the copy before publishing free slots.
        // A page with live siblings is immediately reusable via set_small.
        crate::pieces::released(address, n as usize * SLOT);
        crate::rt::released(address, n as usize * SLOT);
        s.used &= !mask;
        if s.used != 0 {
            self.set_small(page, s);
            return;
        }
        self.index(page, self.small[&page], false);
        self.small.remove(&page);
        self.give(page, 0, 1);
        t.set_used(t.used().wrapping_sub(PAGE as u64));
        self.counted = self.counted.saturating_sub(PAGE as u64);
        add(SMALL_EMPTIED, 1);
        // The title's pager unmaps it for both processors.
        let at = self.address(page);
        crate::texevents::unmapped(at, PAGE);
    }
}

/// A chunk of a resource map, 24 bytes from +16: `{source, destination,
/// size}`; the virtual chunks first.
///
/// # Safety
/// `map` is a live resource map with at least `i + 1` chunks.
unsafe fn chunk(map: *mut u8, i: usize) -> *mut u64 {
    // SAFETY: by the contract.
    unsafe { map.add(16 + 24 * i).cast::<u64>() }
}

/// In place of `xmem_pager_alloc_resource_map(cmds, map)`: every chunk of
/// the map gets its memory (the destination of each written in the map,
/// the map's base the first chunk's), or none does. True if they did.
///
/// # Safety
/// `map` is the title's resource map (`virtual_count` at +0,
/// `physical_count` at +1, the base at +8, the chunks from +16), alive and
/// the caller's for the call.
pub unsafe fn alloc_map(map: *mut u8) -> bool {
    // SAFETY: the map's header and chunks, by the contract. `map` is
    // caller-owned for this call, so compute its budget estimate before
    // acquiring the title's global pager lock.
    let (virtuals, physicals) = unsafe { (usize::from(map.read()), usize::from(map.add(1).read())) };
    let count = virtuals + physicals;
    // SAFETY: as above.
    let size = |i: usize| unsafe { chunk(map, i).add(2).read_unaligned() };
    // The title's estimate before any hand-out: blocks by their 64 KiB, the
    // slots of the small chunks (4 KiB each) by the 64 KiB pages they would
    // fill together, checked against overflow (`#2434`).
    let Some(total) = estimate_map_bytes((0..count).map(size)) else {
        let t = Locked::take();
        t.starve();
        refuse(REFUSED_BUDGET, u64::MAX);
        return false;
    };
    // Lock-free fast-path refusal using ONLY our own synchronized atomic
    // `BUDGET_SNAPSHOT` (never reading or writing title memory outside
    // `Locked`). On the first refusal of each frame (or after any free),
    // `starved_frame != frame`, so we take `Locked`, refresh `(used, budget)`,
    // set `g_mem_stream_starved = 1` under `Locked`, and publish
    // `starved_frame = frame`. Remaining refusals in the same frame fast-reject
    // without contending on `g_xmem_pager_lock`.
    let frame = crate::frame::current();
    if BUDGET_SNAPSHOT.try_fast_refuse(total, frame) {
        refuse(REFUSED_BUDGET, total);
        if pager_backoff_enabled() {
            let kind = RefusalKind::budget_for(total);
            let seen_epoch = REFUSAL_BACKOFF.snapshot_epoch(kind);
            // Re-check snapshot after capturing epoch so a concurrent free
            // cannot be missed before sleeping on the condvar.
            if BUDGET_SNAPSHOT.try_fast_refuse(total, frame) {
                REFUSAL_BACKOFF.wait_after_refusal(kind, seen_epoch, true);
            }
        }
        return false;
    }
    let t = Locked::take();
    let (used, budget) = (t.used(), t.budget());
    if !allows_handout(used, total, total, budget, NATIVE_BUDGET.load(Relaxed)) {
        let kind = RefusalKind::budget_for(total);
        let seen_epoch = REFUSAL_BACKOFF.snapshot_epoch(kind);
        t.starve();
        BUDGET_SNAPSHOT.publish_starved_locked(used, budget, frame);
        refuse(REFUSED_BUDGET, total);
        drop(t);
        REFUSAL_BACKOFF.wait_after_refusal(kind, seen_epoch, pager_backoff_enabled());
        return false;
    }
    BUDGET_SNAPSHOT.publish_locked(used, budget);
    let mut g = state();
    let Some(st) = g.as_mut() else {
        breach(format_args!("a resource map's hand-out before the arena was opened; it is refused"));
        return false;
    };
    let mut done = 0;
    for i in 0..count {
        let s = size(i);
        let gpu = i >= virtuals;
        let at = if s < BIG {
            st.slots(&t, slots_for(s), gpu)
        } else {
            st.block(round64k(s), if gpu { Kind::Gpu } else { Kind::Cpu })
        };
        let Some(at) = at else { break };
        // SAFETY: as above.
        unsafe { chunk(map, i).add(1).write_unaligned(at as u64) };
        done += 1;
    }
    if done < count {
        let failed_size = size(done);
        let failed_asked = u64::from(slots_for(failed_size)) * SLOT as u64;
        let kind = if failed_size < BIG
            && !allows_handout(t.used(), failed_asked, PAGE as u64, t.budget(), NATIVE_BUDGET.load(Relaxed))
        {
            RefusalKind::budget_for(failed_asked)
        } else {
            RefusalKind::Slot
        };
        // What was handed out goes back, the last first; the title's count
        // keeps only what its small pages did.
        for i in (0..done).rev() {
            let s = size(i);
            // SAFETY: as above.
            let at = unsafe { chunk(map, i).add(1).read_unaligned() } as usize;
            if s < BIG {
                st.unslot(&t, at, slots_for(s), "a refused map's hand-out back");
            } else {
                let kind = if i >= virtuals { Kind::Gpu } else { Kind::Cpu };
                let _ = st.unblock(at, round64k(s), kind, "a refused map's hand-out back");
            }
        }
        add(REFUSED_MAPS, 1);
        let seen_epoch = REFUSAL_BACKOFF.snapshot_epoch(kind);
        drop(g);
        drop(t);
        REFUSAL_BACKOFF.wait_after_refusal(kind, seen_epoch, pager_backoff_enabled());
        return false;
    }
    for i in 0..count {
        let s = size(i);
        let gpu = i >= virtuals;
        if s >= BIG {
            t.set_used(t.used().wrapping_add(round64k(s)));
            add(if gpu { BLOCKS_GPU } else { BLOCKS_CPU }, 1);
        } else {
            add(if gpu { SLOTS_GPU } else { SLOTS_CPU }, 1);
        }
    }
    t.peak();
    REFUSAL_BACKOFF.on_success(total);
    // SAFETY: as above; the title's map takes its first chunk's address as
    // its base (whatever +24 holds when the map is empty).
    unsafe { map.add(8).cast::<u64>().write_unaligned(map.add(24).cast::<u64>().read_unaligned()) };
    true
}

/// The slots of a small chunk of `size` bytes; a chunk of no bytes takes
/// one, so that its address is its own.
fn slots_for(size: u64) -> u32 {
    (size.wrapping_add(4095) >> 12).clamp(1, 16) as u32
}

/// In place of `xmem_pager_free_resource_map(cmds, map)`: the map's chunks
/// go back, but with a page count at +2 (`small_pages`) the last virtual
/// chunk keeps its first `small_pages` slots (as a small page), and the
/// title's loop then walks one chunk fewer from the first.
///
/// # Safety
/// As [`alloc_map`].
pub unsafe fn free_map(map: *mut u8) {
    let t = Locked::take();
    let used_before = t.used();
    let mut freed_slots = false;
    // SAFETY: the map's header, by the contract.
    let (mut virtuals, physicals, kept) =
        unsafe { (usize::from(map.read()), usize::from(map.add(1).read()), map.add(2).cast::<u16>().read_unaligned()) };
    // SAFETY: the map's chunks.
    let field = |i: usize, f: usize| unsafe { chunk(map, i).add(f).read_unaligned() };
    let mut g = state();
    let Some(st) = g.as_mut() else {
        breach(format_args!("a resource map's release before the arena was opened; nothing is given back"));
        return;
    };
    // The first physical chunk, as the header says.
    let first_physical = virtuals;
    if kept != 0 && virtuals != 0 {
        let i = virtuals - 1;
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        trim(st, &t, at, size, kept);
        freed_slots = true;
        virtuals -= 1;
    } else if kept != 0 {
        breach(format_args!("a map with a page count and no virtual chunk; the count is not read"));
    }
    if kept != 0 && physicals != 0 {
        breach(format_args!(
            "a map with a page count and {physicals} physical chunks: the title's release walks its chunks from the \
             first to one before the last, as here"
        ));
    }
    for i in 0..virtuals + physicals {
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        let gpu = i >= first_physical;
        if size < BIG {
            st.unslot(&t, at, slots_for(size), "a map's small chunk");
            add(if gpu { FREED_SLOTS_GPU } else { FREED_SLOTS_CPU }, 1);
            freed_slots = true;
            continue;
        }
        let bytes = round64k(size);
        if st.unblock(at, bytes, if gpu { Kind::Gpu } else { Kind::Cpu }, "a map's chunk").is_none() {
            continue;
        }
        t.set_used(t.used().wrapping_sub(bytes));
        add(if gpu { FREED_GPU } else { FREED_CPU }, 1);
        if gpu {
            crate::texevents::unmapped(at, bytes as usize);
        }
    }
    let freed_budget = t.used() < used_before;
    // Wake backed-off waiters whose condition actually changed (`#3746`, `#5963`)
    // before releasing `Locked` so no wake can be lost.
    REFUSAL_BACKOFF.notify_free(freed_budget, freed_slots);
}

/// The trim of the chunk at `at`, `size` bytes, to its first `kept` slots
/// (the title's release of a map with a page count): the 64 KiB pages past
/// the kept slots' go back (and leave the title's count), and the kept
/// slots' last page becomes a small page whose slots past them go back.
fn trim(st: &mut State, t: &Locked, at: usize, size: u64, kept: u16) {
    add(TRIMS, 1);
    let keep = (u64::from(kept) << 12).wrapping_add(0xFFFF) & 0x1FFF_0000;
    let gone = (size.wrapping_add(4095) & !0xFFFF).wrapping_sub(keep);
    if size >= BIG {
        let Some(page) = st.page_of(at).filter(|&p| st.address(p) == at) else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return;
        };
        let Some(b) = st.blocks.get(&page).copied() else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return;
        };
        if b.order != 0 || gone != 0 {
            // The title's trim writer trims chunks of at most 64 KiB, which
            // are one page.
            breach(format_args!(
                "a trim of {at:#x}+{size:#x} to {kept} slots, a block of {} pages: not a shape the title makes; the \
                 chunk is kept whole",
                1u32 << b.order
            ));
            return;
        }
        if kept & 0xF != 0 {
            st.unslot(t, at + (usize::from(kept) << 12), 16 - u32::from(kept & 0xF), "a trim");
        }
        return;
    }
    // A chunk of slots: the slots past the kept ones go back. Under 61441
    // bytes the title's own arithmetic would also give back a range of
    // pages that is not there (its 64 KiB rounding of the size is 0 and of
    // the kept slots is not).
    if gone != 0 {
        breach(format_args!(
            "a trim of the small chunk {at:#x}+{size:#x} to {kept} slots, which the title's release would mishandle; \
             its slots past those go back"
        ));
    }
    let n = slots_for(size);
    if u32::from(kept) < n {
        st.unslot(t, at + (usize::from(kept) << 12), n - u32::from(kept), "a trim of a small chunk");
    }
}

/// Something the allocator was asked that does not match what it holds:
/// said loudly (the first [`SAID`] of them), counted for the report.
fn breach(what: std::fmt::Arguments) {
    const SAID: u64 = 64;
    let n = BREACHES.fetch_add(1, Relaxed);
    if n < SAID {
        tracing::error!("streamed memory: {what} (an invariant of the allocator broken; {} so far)", n + 1);
    } else if n == SAID {
        tracing::error!("streamed memory: further broken invariants are counted in the report only");
    }
}

// Per-frame counts.
const BLOCKS_CPU: usize = 0;
const BLOCKS_GPU: usize = 1;
const SLOTS_CPU: usize = 2;
const SLOTS_GPU: usize = 3;
const FREED_CPU: usize = 5;
const FREED_GPU: usize = 6;
const FREED_SLOTS_CPU: usize = 7;
const FREED_SLOTS_GPU: usize = 8;
const SMALL_PAGES: usize = 10;
const SMALL_EMPTIED: usize = 11;
const MADE_SMALL: usize = 12;
const TRIMS: usize = 13;
const REFUSED_BUDGET: usize = 14;
const REFUSED_MAPS: usize = 15;
const REFUSED_ROOM: usize = 16;
const RESTED: usize = 21;
const COMMITS: usize = 22;
const DECOMMITS: usize = 23;
/// Nanoseconds in the system's commits and decommits.
const SYSTEM_NS: usize = 24;
/// Asks whether a storage read writes a block ([`State::written`]), and
/// the nanoseconds in them.
const IN_FLIGHT_ASKS: usize = 25;
const IN_FLIGHT_NS: usize = 26;
/// The bytes asked for by the hand-outs refused for the budget and for room
/// (a refused map's estimate; a refused chunk's blocks or slots).
const REFUSED_BUDGET_BYTES: usize = 27;
const REFUSED_ROOM_BYTES: usize = 28;
const COUNTS: usize = 29;

static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static BREACHES: AtomicU64 = AtomicU64::new(0);
/// Bytes of the arena committed now.
static COMMITTED: AtomicU64 = AtomicU64::new(0);

fn add(i: usize, n: u64) {
    FRAME[i].fetch_add(n, Relaxed);
}

/// A hand-out of `bytes` refused for the reason `i` ([`REFUSED_BUDGET`] or
/// [`REFUSED_ROOM`]): counted, and its bytes summed.
fn refuse(i: usize, bytes: u64) {
    add(i, 1);
    add(if i == REFUSED_BUDGET { REFUSED_BUDGET_BYTES } else { REFUSED_ROOM_BYTES }, bytes);
}

/// The shortest time between two INFO lines of refused hand-outs.
const REFUSALS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Hand-outs refused for the title's budget and for room in the arena: how
/// many, and the bytes they asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Refused {
    budget: u64,
    budget_bytes: u64,
    room: u64,
    room_bytes: u64,
}

/// Hand-outs refused since the last INFO line about them, so a pool held at
/// its budget shows in the log of every build (the frame line below is DEBUG
/// only) without a line each frame (#375).
struct Refusals {
    /// When the last line was said; `None` before the first.
    said: Option<std::time::Instant>,
    sum: Refused,
}

impl Refusals {
    const fn new() -> Self {
        Self {
            said: None,
            sum: Refused { budget: 0, budget_bytes: 0, room: 0, room_bytes: 0 },
        }
    }

    /// Adds the refusals of one report. Returns the refusals to say now and
    /// the time since the last line (`None` for the first), at most once a
    /// [`REFUSALS_EVERY`]; the sums start again from zero once said.
    fn note(
        &mut self,
        now: std::time::Instant,
        r: Refused,
    ) -> Option<(Refused, Option<std::time::Duration>)> {
        let sum = &mut self.sum;
        // Saturating: a garbage estimate must not panic a debug build.
        sum.budget = sum.budget.saturating_add(r.budget);
        sum.budget_bytes = sum.budget_bytes.saturating_add(r.budget_bytes);
        sum.room = sum.room.saturating_add(r.room);
        sum.room_bytes = sum.room_bytes.saturating_add(r.room_bytes);
        if sum.budget == 0 && sum.room == 0 {
            return None;
        }
        let since = self.said.map(|s| now.saturating_duration_since(s));
        if since.is_some_and(|d| d < REFUSALS_EVERY) {
            return None;
        }
        self.said = Some(now);
        Some((std::mem::take(&mut self.sum), since))
    }

    /// Whether refusals are summed but not said yet.
    fn held(&self) -> bool {
        self.sum != Refused::default()
    }
}

/// Whether a report must take [`REFUSALS`]' lock: it has refusals (or their
/// bytes) to add, or some are held for a later line.
fn must_note(r: Refused, held: bool) -> bool {
    held || r != Refused::default()
}

/// The INFO line of the refusals `r` said `since` the last (`None`: since
/// the start), with the title's pool's use and budget in bytes and where
/// the budget came from ([`budget_from`]).
fn refusals_line(
    r: Refused,
    since: Option<std::time::Duration>,
    used: u64,
    budget: u64,
    from: &str,
) -> String {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let since = since.map_or_else(
        || "since the start".to_owned(),
        |d| format!("in the last {} s", d.as_secs()),
    );
    let refusals = if r.budget == 1 { "refusal" } else { "refusals" };
    format!(
        "streamed memory: {} {refusals} of {:.1} MB in all for the title's budget and {} of {:.1} MB \
         for room in the arena {since} (in use {:.1} MB of a {:.1} MB budget, {from}); while \
         refused, the title may show lower-detail or missing streamed models and textures",
        r.budget,
        mb(r.budget_bytes),
        r.room,
        mb(r.room_bytes),
        mb(used),
        mb(budget),
    )
}

static REFUSALS: Mutex<Refusals> = Mutex::new(Refusals::new());
/// [`Refusals::held`] as of the last report, so a report with nothing
/// refused and nothing held skips the lock.
static REFUSALS_HELD: AtomicBool = AtomicBool::new(false);

/// The title's streamed pool's use and budget, in bytes.
fn title_use() -> (u64, u64) {
    let t = title();
    // SAFETY: the title's counters, eight bytes each in its image; read
    // without its lock, for the log.
    unsafe {
        (
            (t.used as *const u64).read_volatile(),
            (t.budget as *const u64).read_volatile(),
        )
    }
}

/// The allocator's frame line, in every build, beside the line of changes
/// of title memory's mapping (`crate::host`).
pub(crate) fn line(frames: f64) {
    if ARENA[1].load(Relaxed) == 0 {
        return;
    }
    let n: [u64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let c: [f64; COUNTS] = n.map(|n| n as f64 / frames);
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let refused = Refused {
        budget: n[REFUSED_BUDGET],
        budget_bytes: n[REFUSED_BUDGET_BYTES],
        room: n[REFUSED_ROOM],
        room_bytes: n[REFUSED_ROOM_BYTES],
    };
    let said = if must_note(refused, REFUSALS_HELD.load(Relaxed)) {
        let mut r = REFUSALS.lock().unwrap_or_else(|e| e.into_inner());
        let said = r.note(std::time::Instant::now(), refused);
        REFUSALS_HELD.store(r.held(), Relaxed);
        said
    } else {
        None
    };
    if let Some((r, since)) = said {
        let (used, budget) = title_use();
        let from = budget_from(BUDGET_FROM.load(Relaxed));
        tracing::info!("{}", refusals_line(r, since, used, budget, from));
    }
    // The registry walk and allocator lock below are only for the debug
    // line. Do not stop a title present or streaming worker for a hidden line.
    if !tracing::enabled!(tracing::Level::DEBUG) { return; }
    let (counted, resting) = state().as_ref().map_or((0, 0), |s| (s.counted, s.resting.len()));
    let (used, budget) = title_use();
    let (textures, texture_bytes, texture_pages) =
        crate::texevents::placed_in(ARENA[0].load(Relaxed) as u64, ARENA[1].load(Relaxed) as u64);
    tracing::debug!(
        "streamed memory per frame (the layer's allocator): handed out {:.1} CPU blocks, {:.1} GPU blocks, {:.1} CPU \
         slot runs, {:.1} GPU slot runs ({:.1} new small pages); given back {:.1} CPU blocks, {:.1} GPU blocks, \
         {:.1} CPU slot runs, {:.1} GPU slot runs ({:.1} small pages emptied, {:.2} trims, {:.2} blocks made small \
         pages); refused {:.2} for the budget, {:.2} maps undone, {:.2} for room in the arena; blocks given back \
         under a read {:.2} (resting now {}); now in use {:.1} MB by its count, {:.1} MB by the title's \
         (g_mem_stream_pool_used, budget {:.1} MB), arena committed {:.1} MB ({:.1} commits and {:.1} decommits a \
         frame, {:.3} ms in them); {:.1} asks whether a storage read writes a block, {:.3} ms in them; \
         textures placed in it now {} of \
         {:.1} MB, {:.1} MB of that on pages that hold nothing else; loaded textures' pages given up to the system \
         since the start {:.1} MB; broken invariants since the start {}",
        c[BLOCKS_CPU],
        c[BLOCKS_GPU],
        c[SLOTS_CPU],
        c[SLOTS_GPU],
        c[SMALL_PAGES],
        c[FREED_CPU],
        c[FREED_GPU],
        c[FREED_SLOTS_CPU],
        c[FREED_SLOTS_GPU],
        c[SMALL_EMPTIED],
        c[TRIMS],
        c[MADE_SMALL],
        c[REFUSED_BUDGET],
        c[REFUSED_MAPS],
        c[REFUSED_ROOM],
        c[RESTED],
        resting,
        mb(counted),
        mb(used),
        mb(budget),
        mb(COMMITTED.load(Relaxed)),
        c[COMMITS],
        c[DECOMMITS],
        c[SYSTEM_NS] / 1e6,
        c[IN_FLIGHT_ASKS],
        c[IN_FLIGHT_NS] / 1e6,
        textures,
        mb(texture_bytes),
        mb(texture_pages),
        mb(crate::mips::given_up_bytes()),
        BREACHES.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn auto_stream_budget_only_lowers_small_cards_without_an_asked_budget() {
        const MIB: u64 = 1 << 20;
        // An asked-for budget always stands, whatever the card.
        assert_eq!(auto_stream_budget(2000 * MIB, 8 << 30, 8 << 30), 2000 * MIB);
        assert_eq!(auto_stream_budget(2000 * MIB, 16 << 30, 16 << 30), 2000 * MIB);
        // No ask: a third of the smaller of process budget and the adapter's
        // physical memory, gated on the physical size being under 10 GiB.
        assert_eq!(auto_stream_budget(0, 8 << 30, 8 << 30), ((8 << 30) / 3) & !0xFFFF);
        assert_eq!(auto_stream_budget(0, 6 << 30, 8 << 30), 2 << 30);
        // A larger adapter whose process budget currently sits below the
        // gate (pressure, or a low --card-budget) is not a small card.
        assert_eq!(auto_stream_budget(0, 8 << 30, 16 << 30), 0);
        assert_eq!(auto_stream_budget(0, 4 << 30, 16 << 30), 0);
        // At and above the physical gate, and with either figure unknown,
        // nothing is asked for.
        assert_eq!(auto_stream_budget(0, 10 << 30, 10 << 30), 0);
        assert_eq!(auto_stream_budget(0, 16 << 30, 16 << 30), 0);
        assert_eq!(auto_stream_budget(0, 0, 0), 0);
        assert_eq!(auto_stream_budget(0, 8 << 30, 0), 0);
    }

    fn refused(budget: u64, budget_bytes: u64, room: u64, room_bytes: u64) -> Refused {
        Refused { budget, budget_bytes, room, room_bytes }
    }

    #[test]
    fn deferred_rect_read_loses_its_slot_on_partial_free_or_trim() {
        use crate::pieces::test_support::{ADDRESS, PieceRange};
        use crate::pieces::{Reader, readable_piece};

        // Only existing slots may be handed out. A full budget rules out
        // allocating another page even if the free-run index is broken.
        static FULL: AtomicU64 = AtomicU64::new(PAGE as u64);
        static COUNTERS: OnceLock<Title> = OnceLock::new();
        extern "system" fn unlock(_: usize) {}
        let t = Locked(COUNTERS.get_or_init(|| Title {
            lock: 0,
            lock_fn: 0,
            unlock_fn: unlock as *const () as usize,
            used: FULL.as_ptr() as usize,
            budget: FULL.as_ptr() as usize,
            starved: 0,
            peak: 0,
            categories: 0,
        }));
        let bytes = vec![0x11u8; 2 * PAGE];
        let base = bytes.as_ptr() as usize;
        let aligned = base.next_multiple_of(PAGE);
        let range = PieceRange::new();
        for trim_block in [false, true] {
            let mut st = State::new(aligned, 1);
            assert_eq!(st.buddy.take(0), Some(0));
            st.counted = PAGE as u64;
            let at = aligned + if trim_block { 15 * SLOT } else { SLOT };
            range.place(&bytes[at - base..at - base + 48]);
            let (from, piece) = readable_piece(ADDRESS, 48, Reader::Rects);
            let piece = piece.expect("the slot has a piece");
            assert_eq!(from as usize, at);
            assert_eq!(piece.with_source(at, 48, || Some(())), Some(()));

            if trim_block {
                st.blocks.insert(0, Block { order: 0, kind: Kind::Cpu, committed: 1 });
                trim(&mut st, &t, aligned, PAGE as u64, 15);
            } else {
                st.set_small(0, Small { gpu: false, used: 0b11 });
                st.unslot(&t, at, 1, "test");
            }
            assert_eq!(st.small[&0].used & 1, 1, "the sibling slot stays live");
            assert_eq!(st.slots(&t, 1, false), Some(at));
            assert_eq!(piece.with_source(at, 48, || Some(())), None);
            assert_eq!(st.counted, PAGE as u64);
        }
    }

    #[test]
    fn settling_resting_entries_reuses_capacity_while_reads_remain_in_flight() {
        let mut resting = Vec::with_capacity(8);
        resting.extend([(1u32, 0usize, 1u32), (2, 0, 1), (3, 0, 1), (4, 0, 1)]);
        let capacity = resting.capacity();
        let mut released = [0u32; 2];
        let mut released_count = 0;

        settle_resting(
            &mut resting,
            |page, _| page % 2 == 0,
            |page, _, _| {
                released[released_count] = page;
                released_count += 1;
            },
        );

        released.sort_unstable();
        assert_eq!(released, [1, 3]);
        assert_eq!(resting.len(), 2);
        assert!(resting.iter().all(|(page, _, _)| page % 2 == 0));
        assert_eq!(resting.capacity(), capacity);

        for _ in 0..32 {
            settle_resting(
                &mut resting,
                |_, _| true,
                |_, _, _| panic!("in-flight entries must remain"),
            );
            assert_eq!(resting.capacity(), capacity);
        }
    }

    #[test]
    fn refusals_quiet_until_a_hand_out_is_refused() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert_eq!(r.note(t0, Refused::default()), None);
        assert_eq!(r.note(t0 + Duration::from_secs(600), Refused::default()), None);
    }

    #[test]
    fn first_refusal_said_at_once_then_at_most_once_a_period() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert_eq!(
            r.note(t0, refused(3, 3 << 20, 1, 64 << 10)),
            Some((refused(3, 3 << 20, 1, 64 << 10), None))
        );
        // Within the period: counted and summed, not said.
        assert_eq!(
            r.note(t0 + Duration::from_secs(1), refused(5, 5 << 20, 0, 0)),
            None
        );
        assert_eq!(
            r.note(
                t0 + REFUSALS_EVERY - Duration::from_millis(1),
                refused(2, 8 << 10, 4, 4 << 20)
            ),
            None
        );
        // At the period: the sums since the last line, per reason, and the time since it.
        assert_eq!(
            r.note(t0 + REFUSALS_EVERY, Refused::default()),
            Some((refused(7, (5 << 20) + (8 << 10), 4, 4 << 20), Some(REFUSALS_EVERY)))
        );
        // Counts and bytes start again from zero.
        assert_eq!(r.note(t0 + 3 * REFUSALS_EVERY, Refused::default()), None);
        assert_eq!(
            r.note(t0 + 3 * REFUSALS_EVERY, refused(0, 0, 2, 128 << 10)),
            Some((refused(0, 0, 2, 128 << 10), Some(2 * REFUSALS_EVERY)))
        );
    }

    #[test]
    fn refusals_line_says_the_bytes_refused_per_reason() {
        let line = refusals_line(
            refused(12, 48 << 20, 3, 1_258_291),
            Some(REFUSALS_EVERY),
            1998 << 20,
            2000 << 20,
            budget_from(BUDGET_AUTO),
        );
        assert_eq!(
            line,
            "streamed memory: 12 refusals of 48.0 MB in all for the title's budget and 3 of 1.2 MB \
             for room in the arena in the last 60 s (in use 1998.0 MB of a 2000.0 MB budget, \
             automatic for this card's memory); while refused, the title may show lower-detail or \
             missing streamed models and textures"
        );
        let first = refusals_line(
            refused(1, 64 << 10, 0, 0),
            None,
            0,
            0,
            budget_from(BUDGET_TITLES),
        );
        assert!(first.contains(
            "1 refusal of 0.1 MB in all for the title's budget and 0 of 0.0 MB for room in the \
             arena since the start (in use 0.0 MB of a 0.0 MB budget, the title's own)"
        ));
        assert_eq!(budget_from(BUDGET_ASKED), "asked for at launch");
    }

    #[test]
    fn the_lock_is_taken_only_with_refusals_new_or_held() {
        assert!(!must_note(Refused::default(), false));
        assert!(must_note(Refused::default(), true));
        assert!(must_note(refused(0, 0, 1, 0), false));
        // Bytes swapped in the report after their count still go in.
        assert!(must_note(refused(0, 64 << 10, 0, 0), false));
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert!(!r.held());
        assert!(r.note(t0, refused(1, 1, 0, 0)).is_some());
        assert!(!r.held());
        assert_eq!(r.note(t0, refused(0, 0, 1, 1)), None);
        assert!(r.held());
        assert!(r.note(t0 + REFUSALS_EVERY, Refused::default()).is_some());
        assert!(!r.held());
    }

    #[test]
    fn refusal_sums_saturate() {
        let mut r = Refusals::new();
        let t0 = Instant::now();
        assert!(r.note(t0, refused(1, 1, 0, 0)).is_some());
        assert_eq!(r.note(t0, refused(1, u64::MAX, 0, 0)), None);
        assert_eq!(
            r.note(t0 + REFUSALS_EVERY, Refused::default()),
            Some((refused(1, u64::MAX, 0, 0), Some(REFUSALS_EVERY)))
        );
    }

    #[test]
    fn estimate_map_bytes_computes_slots_and_blocks_and_guards_overflow() {
        assert_eq!(estimate_map_bytes([].into_iter()), Some(0));
        // Small chunks sum into 4 KiB slots rounded up to 64 KiB pages.
        assert_eq!(estimate_map_bytes([4096, 4096].into_iter()), Some(64 << 10));
        assert_eq!(estimate_map_bytes([61440, 4096].into_iter()), Some(64 << 10));
        assert_eq!(estimate_map_bytes([61440, 8192].into_iter()), Some(128 << 10));
        // Large chunks round up to 64 KiB blocks.
        assert_eq!(estimate_map_bytes([65536, 65537].into_iter()), Some(192 << 10));
        // Overflowing chunk size or sum is rejected instead of wrapping.
        assert_eq!(estimate_map_bytes([u64::MAX].into_iter()), None);
        assert_eq!(estimate_map_bytes([u64::MAX - 0xFFFF, 65536].into_iter()), None);
    }

    #[test]
    fn arena_keep_and_backoff_env_parsers_work() {
        assert_eq!(parse_arena_keep(None), DEFAULT_ARENA_KEEP);
        assert_eq!(parse_arena_keep(Some("")), DEFAULT_ARENA_KEEP);
        assert_eq!(parse_arena_keep(Some("on")), DEFAULT_ARENA_KEEP);
        assert_eq!(parse_arena_keep(Some("0")), 0);
        assert_eq!(parse_arena_keep(Some("off")), 0);
        assert_eq!(parse_arena_keep(Some("128")), 128 << 20);
        assert_eq!(parse_arena_keep(Some("999999")), MAX_ARENA_KEEP_MB << 20);
        assert_eq!(parse_arena_keep(Some("garbage")), DEFAULT_ARENA_KEEP);

        assert!(parse_pager_backoff(None));
        assert!(parse_pager_backoff(Some("1")));
        assert!(!parse_pager_backoff(Some("0")));
        assert!(!parse_pager_backoff(Some("off")));
    }

    #[test]
    fn arena_pages_keeps_up_to_cap_reuses_without_commit_and_decommits_excess() {
        // 16-page arena, keep cap = 4 pages (256 KiB).
        let mut ap = ArenaPages::new(16, 4 * PAGE as u64);
        let mut commits = Vec::new();
        let mut decommits = Vec::new();

        // Commit 6 pages -> 1 commit call.
        assert!(ap.commit_range(0, 6, |p, n| {
            commits.push((p, n));
            true
        }));
        assert_eq!(commits, vec![(0, 6)]);
        assert_eq!(ap.kept_free_pages, 0);

        // Release all 6 pages -> first 4 kept committed, last 2 decommitted.
        ap.release_range(0, 6, |p, n| {
            decommits.push((p, n));
            true
        });
        assert_eq!(decommits, vec![(4, 2)]);
        assert_eq!(ap.kept_free_pages, 4);
        assert!(ap.is_committed(0) && ap.is_committed(3));
        assert!(!ap.is_committed(4) && !ap.is_committed(5));

        // Re-commit pages 0..6 -> only uncommitted 4..6 hit `do_commit`!
        commits.clear();
        assert!(ap.commit_range(0, 6, |p, n| {
            commits.push((p, n));
            true
        }));
        assert_eq!(commits, vec![(4, 2)]);
        assert_eq!(ap.kept_free_pages, 0);

        // Cap = 0 -> immediate decommit of every released page.
        let mut no_keep = ArenaPages::new(8, 0);
        assert!(no_keep.commit_range(0, 3, |_, _| true));
        let mut freed = Vec::new();
        no_keep.release_range(0, 3, |p, n| {
            freed.push((p, n));
            true
        });
        assert_eq!(freed, vec![(0, 3)]);
        assert_eq!(no_keep.kept_free_pages, 0);
    }

    #[test]
    fn small_alloc_reserve_protects_small_handouts_without_raising_large_cap() {
        const KIB: u64 = 1 << 10;
        const MIB: u64 = 1 << 20;
        let lowered = 4800 * MIB;
        let native = 6236 * MIB;

        assert_eq!(budget_limit_for(64 * KIB, lowered, native), (4800 + 128) * MIB);
        assert_eq!(budget_limit_for(256 * KIB, lowered, native), (4800 + 128) * MIB);
        assert_eq!(budget_limit_for(320 * KIB, lowered, native), lowered);
        assert_eq!(budget_limit_for(4 * MIB, lowered, native), lowered);
        assert_eq!(budget_limit_for(64 * KIB, native, 0), native);
        assert_eq!(budget_limit_for(64 * KIB, (6236 - 32) * MIB, native), native);
        assert_eq!(small_reserve_native_ceiling(BUDGET_ASKED, native, 10800 * MIB), native);
        assert_eq!(small_reserve_native_ceiling(BUDGET_AUTO, native, 10800 * MIB), 0);
        assert_eq!(small_reserve_native_ceiling(BUDGET_ASKED, native, 0), 0);
        assert!(allows_handout(lowered, 64 * KIB, 64 * KIB, lowered, native));
        assert!(!allows_handout(lowered, 512 * KIB, 512 * KIB, lowered, native));
    }

    #[test]
    fn refusal_backoff_separates_budget_vs_slot_wakes_and_isolates_small_reserve_streaks() {
        assert_eq!(RefusalBackoff::delay_for_streak(1), None);
        assert_eq!(RefusalBackoff::delay_for_streak(2), Some(Duration::from_millis(1)));
        assert_eq!(RefusalBackoff::delay_for_streak(3), Some(Duration::from_millis(2)));
        assert_eq!(RefusalBackoff::delay_for_streak(4), Some(Duration::from_millis(4)));
        assert_eq!(RefusalBackoff::delay_for_streak(5), Some(Duration::from_millis(8)));
        assert_eq!(RefusalBackoff::delay_for_streak(99), Some(Duration::from_millis(8)));

        let backoff = RefusalBackoff::new();
        let b0 = backoff.snapshot_epoch(RefusalKind::BudgetLarge);
        let s0 = backoff.snapshot_epoch(RefusalKind::Slot);

        // First refusal returns immediately without sleeping (streak 0 -> 1).
        backoff.wait_after_refusal(RefusalKind::BudgetLarge, b0, true);
        assert_eq!(backoff.streak_for(RefusalKind::BudgetLarge).load(Relaxed), 1);

        // A `#4097` small-reserve success (<= 256 KiB) must NOT reset the large-budget streak.
        backoff.on_success(64 << 10);
        backoff.on_success(SMALL_RESERVE_MAX_ALLOC);
        assert_eq!(backoff.streak_for(RefusalKind::BudgetLarge).load(Relaxed), 1);

        // A slot-only free (no 64 KiB page/block freed) advances slot_epoch ONLY,
        // leaving budget_epoch and large_budget_streak untouched (`#5963`).
        backoff.notify_free(false, true);
        assert_eq!(backoff.snapshot_epoch(RefusalKind::BudgetLarge), b0);
        assert_ne!(backoff.snapshot_epoch(RefusalKind::Slot), s0);
        assert_eq!(backoff.streak_for(RefusalKind::BudgetLarge).load(Relaxed), 1);

        // Slot waiter with stale `s0` returns immediately without sleeping.
        backoff.wait_after_refusal(RefusalKind::Slot, s0, true);
        backoff.wait_after_refusal(RefusalKind::Slot, s0, true);

        // A budget free advances BOTH epochs and resets all streaks.
        backoff.notify_free(true, false);
        assert_ne!(backoff.snapshot_epoch(RefusalKind::BudgetLarge), b0);
        assert_eq!(backoff.streak_for(RefusalKind::BudgetLarge).load(Relaxed), 0);
        assert_eq!(backoff.streak_for(RefusalKind::Slot).load(Relaxed), 0);
        // Budget waiter with stale `b0` returns immediately without sleeping.
        backoff.wait_after_refusal(RefusalKind::BudgetLarge, b0, true);
        backoff.wait_after_refusal(RefusalKind::BudgetLarge, b0, true);

        // A large allocation success (> 256 KiB) resets the large-budget streak.
        assert!(backoff.streak_for(RefusalKind::BudgetLarge).load(Relaxed) > 0);
        backoff.on_success(SMALL_RESERVE_MAX_ALLOC + (64 << 10));
        assert_eq!(backoff.streak_for(RefusalKind::BudgetLarge).load(Relaxed), 0);

        // No-op free (neither budget nor slots) advances nothing.
        let b1 = backoff.snapshot_epoch(RefusalKind::BudgetLarge);
        let s1 = backoff.snapshot_epoch(RefusalKind::Slot);
        backoff.notify_free(false, false);
        assert_eq!(backoff.snapshot_epoch(RefusalKind::BudgetLarge), b1);
        assert_eq!(backoff.snapshot_epoch(RefusalKind::Slot), s1);
    }

    #[test]
    fn estimate_map_total_and_budget_check_match_title_rounding() {
        // Two small chunks (100 B + 4096 B -> 2 x 4 KiB slots -> rounds up to 64 KiB)
        // plus one 64 KiB+1 block (rounds up to 128 KiB) = 192 KiB.
        let sizes = [100u64, 4096, 0x10001];
        assert_eq!(estimate_map_total(sizes.len(), |i| sizes[i]), 192 << 10);
        // Empty map costs 0.
        assert_eq!(estimate_map_total(0, |_| 0), 0);
        // Exact boundary fits; 1 byte over exceeds.
        assert!(!exceeds_budget(1000, 500, 1500));
        assert!(exceeds_budget(1000, 501, 1500));
        // mark_starved_locked transitions 0 -> 1 and leaves 1 intact.
        let mut starved: u8 = 0;
        // SAFETY: stack variable is valid for the duration of the test.
        unsafe {
            mark_starved_locked(std::ptr::from_mut(&mut starved) as usize);
            assert_eq!(starved, 1);
            mark_starved_locked(std::ptr::from_mut(&mut starved) as usize);
            assert_eq!(starved, 1);
        }
    }

    #[test]
    fn budget_snapshot_protocol_enforces_per_frame_starved_sync_and_free_invalidation() {
        let snap = BudgetSnapshot::new();
        // Uninitialized: never fast-refuses.
        assert!(!snap.try_fast_refuse(1 << 20, 1));

        // Published under budget: never fast-refuses while total fits.
        snap.publish_locked(900 << 20, 1000 << 20);
        assert!(!snap.try_fast_refuse(50 << 20, 1));
        // Over budget, but starved not yet published for frame 1: must take lock.
        assert!(!snap.try_fast_refuse(200 << 20, 1));

        // First locked refusal in frame 1 publishes starved_frame = 1.
        snap.publish_starved_locked(900 << 20, 1000 << 20, 1);
        assert!(snap.try_fast_refuse(200 << 20, 1));
        // Smaller request that still fits is never fast-refused.
        assert!(!snap.try_fast_refuse(100 << 20, 1));
        // Next frame (frame 2) requires one locked refusal to re-publish starved.
        assert!(!snap.try_fast_refuse(200 << 20, 2));

        // Freeing memory lowers `used` and invalidates `starved_frame` immediately.
        snap.publish_starved_locked(950 << 20, 1000 << 20, 2);
        assert!(snap.try_fast_refuse(100 << 20, 2));
        snap.set_used_locked(800 << 20);
        assert!(!snap.try_fast_refuse(100 << 20, 2));
        assert!(!snap.try_fast_refuse(300 << 20, 2));
    }

    #[test]
    fn budget_snapshot_rejects_stale_fast_refuse_on_concurrent_free_and_same_frame_aba() {
        const MIB: u64 = 1 << 20;
        let snap = BudgetSnapshot::new();

        // 1. Exact interleaving: Thread B reads `starved_frame == 7`, then Thread A
        //    frees memory under `Locked` (`950 -> 800 MiB`) before B finishes.
        snap.publish_starved_locked(950 * MIB, 1000 * MIB, 7);
        let refused_after_frame_free = snap.try_fast_refuse_with_hooks(
            100 * MIB,
            7,
            || snap.set_used_locked(800 * MIB),
            || {},
        );
        assert!(
            !refused_after_frame_free,
            "fast refusal must fall back to Locked when a free interleaves after reading starved_frame"
        );

        // 2. Free interleaves AFTER B has already read stale `(used=950, budget=1000)`
        //    and right before its final decision.
        snap.publish_starved_locked(950 * MIB, 1000 * MIB, 7);
        let refused_after_fields_free = snap.try_fast_refuse_with_hooks(
            100 * MIB,
            7,
            || {},
            || snap.set_used_locked(800 * MIB),
        );
        assert!(
            !refused_after_fields_free,
            "fast refusal must fall back to Locked when a free linearizes before the final seq check"
        );

        // 3. Same-frame ABA interleaving: B reads stale `(starved_frame=7, used=950, budget=1000)`,
        //    then A frees down to 800 MiB AND another larger refusal (300 MiB) immediately
        //    re-publishes `starved_frame = 7` in the SAME frame. A plain `starved_frame == 7`
        //    re-check would suffer ABA and falsely refuse B's 100 MiB request; monotonic `seq`
        //    forces fallback to Locked.
        snap.publish_starved_locked(950 * MIB, 1000 * MIB, 7);
        let refused_same_frame_aba = snap.try_fast_refuse_with_hooks(
            100 * MIB,
            7,
            || {},
            || {
                snap.set_used_locked(800 * MIB);
                snap.publish_starved_locked(800 * MIB, 1000 * MIB, 7);
            },
        );
        assert!(
            !refused_same_frame_aba,
            "monotonic seq must defeat same-frame free+republish ABA and fall back to Locked"
        );
        // After falling back, the newly published 800 MiB snapshot still accurately
        // fast-refuses 300 MiB and admits 100 MiB (returns false -> Locked).
        assert!(!snap.try_fast_refuse(100 * MIB, 7));
        assert!(snap.try_fast_refuse(300 * MIB, 7));

        // 4. In-progress writer (odd seq) forces immediate fallback without reading fields.
        snap.seq.fetch_add(1, Release);
        assert!(!snap.try_fast_refuse(300 * MIB, 7));
        snap.seq.fetch_add(1, Release);
        assert!(snap.try_fast_refuse(300 * MIB, 7));
    }

    #[test]
    fn budget_snapshot_concurrent_refusals_frees_and_frame_ticks_stay_consistent() {
        use std::sync::Arc;

        struct FakeTitle {
            used: u64,
            budget: u64,
            starved: u8,
            starved_publishes: u64,
        }

        let lock = Arc::new(Mutex::new(FakeTitle {
            used: 960 << 20,
            budget: 1000 << 20,
            starved: 0,
            starved_publishes: 0,
        }));
        let snap = Arc::new(BudgetSnapshot::new());
        let frame = Arc::new(AtomicU64::new(1));
        let fast_refusals = Arc::new(AtomicU64::new(0));
        let locked_refusals = Arc::new(AtomicU64::new(0));

        let mut threads = Vec::new();
        for _ in 0..6 {
            let (lock, snap, frame, fast_refusals, locked_refusals) = (
                Arc::clone(&lock),
                Arc::clone(&snap),
                Arc::clone(&frame),
                Arc::clone(&fast_refusals),
                Arc::clone(&locked_refusals),
            );
            threads.push(std::thread::spawn(move || {
                for i in 0..20_000u64 {
                    let f = frame.load(Acquire);
                    let req = 64 << 20;
                    if snap.try_fast_refuse(req, f) {
                        fast_refusals.fetch_add(1, Relaxed);
                        continue;
                    }
                    let mut guard = lock.lock().unwrap();
                    if exceeds_budget(guard.used, req, guard.budget) {
                        guard.starved = 1;
                        guard.starved_publishes += 1;
                        snap.publish_starved_locked(guard.used, guard.budget, f);
                        locked_refusals.fetch_add(1, Relaxed);
                    } else {
                        guard.used += req;
                        snap.set_used_locked(guard.used);
                    }
                    if i % 4000 == 0 {
                        std::thread::yield_now();
                    }
                }
            }));
        }

        // Concurrent frame-tick & occasional free/re-fill thread.
        {
            let (lock, snap, frame) = (Arc::clone(&lock), Arc::clone(&snap), Arc::clone(&frame));
            threads.push(std::thread::spawn(move || {
                for tick in 2..=25u64 {
                    {
                        let mut guard = lock.lock().unwrap();
                        guard.starved = 0;
                        if tick % 5 == 0 && guard.used >= (128 << 20) {
                            guard.used -= 128 << 20;
                            snap.set_used_locked(guard.used);
                        }
                    }
                    frame.store(tick, Release);
                    std::thread::yield_now();
                }
            }));
        }

        for t in threads {
            t.join().expect("worker panicked");
        }
        let g = lock.lock().unwrap();
        assert!(g.used <= g.budget, "budget invariant broken: {} > {}", g.used, g.budget);
        assert!(fast_refusals.load(Relaxed) > 0, "expected lock-free fast refusals");
        assert!(locked_refusals.load(Relaxed) > 0, "expected locked starved refreshes");
        assert!(g.starved_publishes >= locked_refusals.load(Relaxed));
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_pager_budget_snapshot_vs_locked_refusal_storm() {
        use std::hint::black_box;
        use std::sync::Arc;

        const THREADS: usize = 4;
        const ITERS_PER_THREAD: u64 = 250_000;
        const REQ: u64 = 128 << 20;

        // Baseline: every refusal acquires the global pager mutex.
        let baseline_lock = Arc::new(Mutex::new((2477u64 << 20, 2478u64 << 20, 0u8)));
        let t0 = Instant::now();
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let lock = Arc::clone(&baseline_lock);
                std::thread::spawn(move || {
                    let mut refused = 0u64;
                    for _ in 0..ITERS_PER_THREAD {
                        let mut g = lock.lock().unwrap();
                        if exceeds_budget(g.0, REQ, g.1) {
                            g.2 = 1;
                            refused += 1;
                        }
                    }
                    black_box(refused)
                })
            })
            .collect();
        for h in handles {
            let _ = h.join().unwrap();
        }
        let baseline_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // Optimized: BudgetSnapshot fast path (1 locked refusal per frame, rest lock-free).
        let opt_lock = Arc::new(Mutex::new((2477u64 << 20, 2478u64 << 20, 0u8)));
        let snap = Arc::new(BudgetSnapshot::new());
        let lock_acqs = Arc::new(AtomicU64::new(0));
        let t1 = Instant::now();
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let (lock, snap, lock_acqs) = (Arc::clone(&opt_lock), Arc::clone(&snap), Arc::clone(&lock_acqs));
                std::thread::spawn(move || {
                    let mut refused = 0u64;
                    for i in 0..ITERS_PER_THREAD {
                        // Simulate ~30 frames over the 1M-refusal burst (~8333 refusals/frame/thread).
                        let frame = i / 8_333;
                        if snap.try_fast_refuse(REQ, frame) {
                            refused += 1;
                            continue;
                        }
                        lock_acqs.fetch_add(1, Relaxed);
                        let mut g = lock.lock().unwrap();
                        if exceeds_budget(g.0, REQ, g.1) {
                            g.2 = 1;
                            snap.publish_starved_locked(g.0, g.1, frame);
                            refused += 1;
                        }
                    }
                    black_box(refused)
                })
            })
            .collect();
        for h in handles {
            let _ = h.join().unwrap();
        }
        let opt_ms = t1.elapsed().as_secs_f64() * 1000.0;
        let total = THREADS as u64 * ITERS_PER_THREAD;
        let acqs = lock_acqs.load(Relaxed);
        println!(
            "pager refusal storm ({total} refusals across {THREADS} threads): locked={baseline_ms:.2} ms ({:.1}M/s) -> snapshot={opt_ms:.2} ms ({:.1}M/s, {:.2}x faster; lock acquisitions {total} -> {acqs})",
            total as f64 / baseline_ms / 1000.0,
            total as f64 / opt_ms / 1000.0,
            baseline_ms / opt_ms,
        );
    }
}
