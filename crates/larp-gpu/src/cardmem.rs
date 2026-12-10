//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`larp run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), which the
//!   title then streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    IDXGIAdapter3, IDXGIFactory4,
};

use crate::hostmem::Pool;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`larp run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
}

impl Figures {
    /// What the layer aims to stay under: the budget less a sixteenth of
    /// it, at least [`MARGIN_LEAST`].
    pub(crate) fn target(&self) -> u64 {
        self.budget.saturating_sub((self.budget / 16).max(MARGIN_LEAST))
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`].
    pub(crate) fn reserve(&self) -> u64 {
        (self.budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

/// The least margin between the budget and the target.
const MARGIN_LEAST: u64 = 256 << 20;
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
}

static LOOK: Mutex<Look> = Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0 });

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none,
/// or no host is made yet (the frame line's telemetry asks too, and must
/// not make one).
fn look() -> (Option<Figures>, u64) {
    // Before the look is kept: a later caller with a host gets its own.
    let Some(host) = crate::host::host_if_initialized() else {
        return (None, 0);
    };
    let frame = crate::frame::current();
    let (figures, heaps) = {
        let mut l = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if l.at.is_some_and(|at| l.frame == frame && at.elapsed() < HELD) {
            return (l.figures, l.heaps);
        }
        let asked = ASKED.load(Relaxed);
        l.figures = host.video_memory().map(|[system, used, ..]| Figures {
            budget: if asked == 0 { system } else { system.min(asked) },
            system,
            used,
        });
        l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
        PLACED_SINCE.store(0, Relaxed);
        (l.frame, l.at) = (frame, Some(Instant::now()));
        add(LOOKS, 1);
        if l.figures.is_some_and(|f| f.used > f.target()) {
            add(LOOKS_OVER, 1);
        }
        (l.figures, l.heaps)
    };
    if let Some(f) = figures {
        reserve_looked(host, f.system, f.target());
    }
    (figures, heaps)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// The texture detail the player asked for (`larp_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/larp` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice.
pub fn ask_texture_drop(levels: u32) {
    let levels = levels.min(MOST_TEXTURE_DROP);
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
    }
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    TEXTURE_DROP.load(Relaxed) as u32
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        larp_core::i18n::text("status.texture_drop_inactive").to_owned()
    }
}

/// Whether the streamed textures' heaps may grow by `bytes`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
pub(crate) fn may_grow(bytes: u64) -> bool {
    let (Some(f), at_look) = look() else { return true };
    let grown = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps.saturating_sub(at_look));
    f.used + grown + bytes <= f.target()
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under four fifths of the budget. Copies are made as the world loads,
/// before its textures and targets are on the card: the fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks.
pub(crate) fn may_place(bytes: u64) -> bool {
    let Some(f) = figures() else { return true };
    let may = f.used + PLACED_SINCE.load(Relaxed) + bytes <= f.budget / 10 * 8;
    if may {
        PLACED_SINCE.fetch_add(bytes, Relaxed);
    }
    may
}

/// Parses `LARP_ALIAS_SHARE` (primary) and `LARP_SHARE_POOL` (fallback alias).
fn parse_share_pool_env(alias_share: Option<&str>, share_pool: Option<&str>) -> Option<bool> {
    let parse = |v: Option<&str>| match v.map(str::trim) {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    };
    parse(alias_share).or_else(|| parse(share_pool))
}

/// Pure budget check for [`share_pool`]: enables alias-pool memory sharing on
/// 8/10/12 GB cards (Windows reports ~10.5–11.2 GiB on 12 GB cards vs ~14.8 GiB
/// on 16 GB cards).
pub(crate) fn is_share_pool_budget(budget: u64) -> bool {
    budget <= SHARE_UNDER
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a card whose
/// budget is at or under [`SHARE_UNDER`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `LARP_ALIAS_SHARE=1|0` (or `LARP_SHARE_POOL=1|0`) overrides it for the run.
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> = std::sync::LazyLock::new(|| {
        parse_share_pool_env(
            std::env::var("LARP_ALIAS_SHARE").ok().as_deref(),
            std::env::var("LARP_SHARE_POOL").ok().as_deref(),
        )
    });
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static BY_BUDGET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_BUDGET.get() {
        Some(&share) => share,
        None => figures().is_some_and(|f| *BY_BUDGET.get_or_init(|| is_share_pool_budget(f.budget))),
    })
}

/// The budget at or under which the alias pool's host copies share memory
/// ([`share_pool`]): covers 8 GB, 10 GB, and 12 GB GPUs (Windows reports
/// ~10.5–11.2 GiB on 12 GB cards, leaving 16 GB ~14.8 GiB+ unshared).
const SHARE_UNDER: u64 = 12 << 30;

/// Local VRAM budget ceiling at or below which `LARP_TEXHEAP_PACK` uses
/// compact 32 MiB top-tier texture heaps (covers 8 GB, 10 GB, and 12 GB GPUs:
/// Windows typically reports ~10.5–11.2 GiB on 12 GB cards vs ~14.5+ GiB on
/// 16 GB cards).
const COMPACT_TEXHEAP_MAX: u64 = 12 << 30;

/// Pure budget check for [`compact_texheap_budget`] and compact-card defaults
/// (8/10/12 GB GPUs).
pub(crate) fn is_compact_budget(budget: u64) -> bool {
    budget <= COMPACT_TEXHEAP_MAX
}

/// Pure budget check for [`compact_texheap_budget`].
fn is_compact_texheap_budget(budget: u64) -> bool {
    is_compact_budget(budget)
}

/// Whether the card's effective VRAM budget warrants compact 32 MiB top-tier
/// texture heaps under `LARP_TEXHEAP_PACK` (8/10/12 GB cards). Queries
/// `host.video_memory()` directly as a fallback if the global host is not yet
/// published, and must be called before entering `texheap::ALLOCATOR`'s
/// `OnceLock::get_or_init` to avoid re-entrancy through `look() -> bytes()`.
pub(crate) fn compact_texheap_budget(host: &crate::host::Host) -> bool {
    static COMPACT: OnceLock<bool> = OnceLock::new();
    if let Some(&compact) = COMPACT.get() {
        return compact;
    }
    let budget = figures().map(|f| f.budget).or_else(|| {
        let asked = ASKED.load(Relaxed);
        host.video_memory().map(|[system, ..]| if asked == 0 { system } else { system.min(asked) })
    });
    match budget {
        Some(b) => *COMPACT.get_or_init(|| is_compact_texheap_budget(b)),
        None => false,
    }
}

/// The bytes [`may_place`] allowed since the last look at the system.
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        format!(
            "; the streamed textures' heaps: {blocks} blocks ({} MB pooled, top {} MB), {} MB in heaps of one texture",
            mb(pooled),
            mb(crate::texheap::block_size()),
            mb(all.saturating_sub(pooled))
        )
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget < f.system { " (--card-budget)" } else { "" },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

// ---- OS VRAM reservation & over-target mip-cache trim (Neo 0002) ----

/// What `LARP_CARD_RESERVE` (or `LARP_NEO_CARD_RESERVE`) asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reserve {
    Off,
    /// The layer's target, clamped to `AvailableForReservation`.
    Target,
    /// An explicit number of bytes, clamped to `AvailableForReservation`.
    Bytes(u64),
}

/// Parses `LARP_CARD_RESERVE` / `LARP_NEO_CARD_RESERVE`.
/// Defaults to [`Reserve::Target`] (ON) unless set to `0`/`off`; a positive integer > 1
/// specifies an explicit reservation in MiB.
fn parse_reserve(value: Option<&str>) -> Reserve {
    match value.map(str::trim) {
        None | Some("") => Reserve::Target,
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => Reserve::Off,
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") => Reserve::Target,
        Some(v) => match v.parse::<u64>() {
            Ok(mb) if mb > 1 => Reserve::Bytes(mb.min(1 << 20) << 20),
            _ => Reserve::Off,
        },
    }
}

fn reserve_setting() -> Reserve {
    static ASKED: OnceLock<Reserve> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let raw = std::env::var("LARP_CARD_RESERVE")
            .ok()
            .or_else(|| std::env::var("LARP_NEO_CARD_RESERVE").ok());
        let asked = parse_reserve(raw.as_deref());
        tracing::info!(
            on = asked != Reserve::Off,
            "card memory: OS video memory reservation (LARP_CARD_RESERVE, default target; 0/off disables or MB)"
        );
        asked
    })
}

/// The bytes to reserve: what is asked, clamped to `available` (`AvailableForReservation`).
fn reserve_bytes(asked: Reserve, target: u64, available: u64) -> u64 {
    match asked {
        Reserve::Off => 0,
        Reserve::Target => target.min(available),
        Reserve::Bytes(b) => b.min(available),
    }
}

/// Minimum change in OS budget before re-applying `SetVideoMemoryReservation`.
const RESERVE_STEP: u64 = 256 << 20;

/// Whether the reservation should be applied again: never set yet, or the OS budget moved
/// by at least [`RESERVE_STEP`] (256 MiB) since the last reservation.
fn sets_again(budget_at_last: u64, budget: u64) -> bool {
    budget_at_last == 0 || budget_at_last.abs_diff(budget) >= RESERVE_STEP
}

/// Cached `IDXGIAdapter3` for the host device, queried once by adapter LUID (as `crate::texheap` does).
struct ReserveAdapter(Option<IDXGIAdapter3>);
// SAFETY: DXGI adapters are free-threaded.
unsafe impl Send for ReserveAdapter {}
// SAFETY: as above.
unsafe impl Sync for ReserveAdapter {}

fn reserve_adapter(host: &crate::host::Host) -> Option<&'static IDXGIAdapter3> {
    static ADAPTER: OnceLock<ReserveAdapter> = OnceLock::new();
    ADAPTER
        .get_or_init(|| {
            // SAFETY: plain DXGI factory creation and LUID adapter lookup on a live device.
            let found = unsafe {
                (|| -> windows::core::Result<IDXGIAdapter3> {
                    CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?
                        .EnumAdapterByLuid(host.device.GetAdapterLuid())
                })()
            };
            ReserveAdapter(
                found
                    .inspect_err(|e| tracing::warn!(error = %e, "card memory: no DXGI adapter to set VRAM reservation"))
                    .ok(),
            )
        })
        .0
        .as_ref()
}

/// The system's budget when `SetVideoMemoryReservation` was last called; 0: never.
static RESERVED_AT: AtomicU64 = AtomicU64::new(0);

/// Applies `IDXGIAdapter3::SetVideoMemoryReservation` when `LARP_CARD_RESERVE` is active and
/// the OS budget has not been reserved yet or moved by >= 256 MiB.
fn reserve_looked(host: &crate::host::Host, system_budget: u64, target: u64) {
    let asked = reserve_setting();
    if asked == Reserve::Off {
        return;
    }
    let last = RESERVED_AT.load(Relaxed);
    if !sets_again(last, system_budget) {
        return;
    }
    if RESERVED_AT
        .compare_exchange(last, system_budget.max(1), Relaxed, Relaxed)
        .is_err()
    {
        return;
    }
    let Some(adapter) = reserve_adapter(host) else { return };
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: plain DXGI local segment query into our struct.
    if unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.is_err() {
        return;
    }
    // `AvailableForReservation` is the strict upper bound accepted by `SetVideoMemoryReservation`.
    let bytes = reserve_bytes(asked, target, info.AvailableForReservation);
    // SAFETY: plain DXGI call on a live adapter.
    let set = unsafe { adapter.SetVideoMemoryReservation(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, bytes) };
    let mut after = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: as above.
    let _ = unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut after) };
    tracing::info!(
        asked_mb = bytes >> 20,
        ok = set.is_ok(),
        could_be_reserved_mb = info.AvailableForReservation >> 20,
        reserved_before_mb = info.CurrentReservation >> 20,
        reserved_now_mb = after.CurrentReservation >> 20,
        budget_before_mb = info.Budget >> 20,
        budget_now_mb = after.Budget >> 20,
        "card memory: video memory reservation set with the OS (LARP_CARD_RESERVE)"
    );
}

/// Parses `LARP_CARD_TRIM` / `LARP_NEO_CARD_TRIM`. Defaults to ON unless set to `0` or `off`.
fn parse_trim_on(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

fn trim_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let raw = std::env::var("LARP_CARD_TRIM")
            .ok()
            .or_else(|| std::env::var("LARP_NEO_CARD_TRIM").ok());
        let on = parse_trim_on(raw.as_deref());
        tracing::info!(
            on,
            "card memory: trim kept mip cache to 0 while VRAM usage exceeds target (LARP_CARD_TRIM)"
        );
        on
    })
}

/// Submissions at which the kept mip cache was trimmed to 0 due to VRAM pressure.
static TRIMMED: AtomicU64 = AtomicU64::new(0);

/// Pure limit calculation for [`kept_limit`] given whether trimming is enabled.
fn kept_limit_for(limit: u64, _explicit: bool, trim_enabled: bool, used: u64, target: u64) -> u64 {
    if !trim_enabled || used <= target || limit == 0 {
        limit
    } else {
        0
    }
}

/// The most bytes of streamed mip textures kept for later reuse (`crate::mips` `Store::trim`):
/// returns `limit` unchanged while under target (or when `LARP_CARD_TRIM=0`/`off`),
/// and `0` while `used > target` — even if `LARP_KEPT_MIPS_MB` (`_explicit`) is set —
/// so empty 64 MiB texture heaps can be released back to the OS sooner.
pub(crate) fn kept_limit(limit: u64, _explicit: bool, used: u64, target: u64) -> u64 {
    if used <= target || limit == 0 || !trim_on() {
        return limit;
    }
    let n = TRIMMED.fetch_add(1, Relaxed) + 1;
    if n == 1 || n.is_power_of_two() {
        tracing::info!(
            used_mb = used >> 20,
            target_mb = target >> 20,
            nth = n,
            "card memory: VRAM usage over target, trimming kept mip cache to 0 (LARP_CARD_TRIM; logged at powers of two)"
        );
    }
    kept_limit_for(limit, _explicit, true, used, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_defaults_on_and_parses_overrides() {
        assert_eq!(parse_reserve(None), Reserve::Target);
        assert_eq!(parse_reserve(Some("")), Reserve::Target);
        assert_eq!(parse_reserve(Some(" 1 ")), Reserve::Target);
        assert_eq!(parse_reserve(Some("on")), Reserve::Target);
        assert_eq!(parse_reserve(Some("ON")), Reserve::Target);
        assert_eq!(parse_reserve(Some("0")), Reserve::Off);
        assert_eq!(parse_reserve(Some(" 0 ")), Reserve::Off);
        assert_eq!(parse_reserve(Some("off")), Reserve::Off);
        assert_eq!(parse_reserve(Some("OFF")), Reserve::Off);
        assert_eq!(parse_reserve(Some("3000")), Reserve::Bytes(3000 << 20));
        assert_eq!(parse_reserve(Some(" 4096 ")), Reserve::Bytes(4096 << 20));
        assert_eq!(parse_reserve(Some("invalid")), Reserve::Off);
    }

    #[test]
    fn trim_defaults_on_and_respects_disable_values() {
        assert!(parse_trim_on(None));
        assert!(parse_trim_on(Some("")));
        assert!(parse_trim_on(Some("1")));
        assert!(parse_trim_on(Some("on")));
        for off in ["0", " 0 ", "off", "OFF", "Off "] {
            assert!(!parse_trim_on(Some(off)), "{off:?} must disable over-target trim");
        }
    }

    #[test]
    fn no_more_is_reserved_than_available_for_reservation() {
        let mb = |n: u64| n << 20;
        assert_eq!(reserve_bytes(Reserve::Off, mb(10_500), mb(5800)), 0);
        assert_eq!(reserve_bytes(Reserve::Target, mb(10_500), mb(5800)), mb(5800));
        assert_eq!(reserve_bytes(Reserve::Target, mb(2000), mb(5800)), mb(2000));
        assert_eq!(reserve_bytes(Reserve::Bytes(mb(9000)), mb(10_500), mb(5800)), mb(5800));
        assert_eq!(reserve_bytes(Reserve::Bytes(mb(1000)), mb(10_500), mb(5800)), mb(1000));
    }

    #[test]
    fn reservation_sets_once_and_again_when_budget_moves_by_256_mb() {
        let mb = |n: u64| n << 20;
        assert!(sets_again(0, mb(11_200)));
        assert!(!sets_again(mb(11_200), mb(11_200)));
        assert!(!sets_again(mb(11_200), mb(11_000)));
        assert!(sets_again(mb(11_200), mb(10_944)));
        assert!(sets_again(mb(10_944), mb(11_200)));
    }

    #[test]
    fn kept_limit_drops_to_zero_when_over_target_unless_trim_disabled() {
        let mb = |n: u64| n << 20;
        assert_eq!(kept_limit_for(mb(400), false, true, mb(9000), mb(10_500)), mb(400));
        assert_eq!(kept_limit_for(mb(400), false, true, mb(10_500), mb(10_500)), mb(400));
        assert_eq!(kept_limit_for(mb(400), false, true, mb(10_501), mb(10_500)), 0);
        // Explicit LARP_KEPT_MIPS_MB still trims to 0 over target while LARP_CARD_TRIM is enabled.
        assert_eq!(kept_limit_for(mb(512), true, true, mb(10_500), mb(10_500)), mb(512));
        assert_eq!(kept_limit_for(mb(512), true, true, mb(11_000), mb(10_500)), 0);
        // Disabling LARP_CARD_TRIM preserves the limit (whether default or explicit).
        assert_eq!(kept_limit_for(mb(400), false, false, mb(11_000), mb(10_500)), mb(400));
        assert_eq!(kept_limit_for(mb(512), true, false, mb(11_000), mb(10_500)), mb(512));
        assert_eq!(kept_limit_for(0, false, true, mb(11_000), mb(10_500)), 0);
        // Fast-path checks in `kept_limit` never touch the env OnceLock when under target or zero.
        assert_eq!(kept_limit(mb(400), false, mb(9000), mb(10_500)), mb(400));
        assert_eq!(kept_limit(mb(512), true, mb(9000), mb(10_500)), mb(512));
        assert_eq!(kept_limit(0, false, mb(11_000), mb(10_500)), 0);
    }

    #[test]
    fn compact_texheap_budget_covers_12gb_cards_and_leaves_16gb_at_64mb() {
        let mb = |n: u64| n << 20;
        // 8 GB (~7.1 GB), 10 GB (~9.0 GB), 12 GB RTX 5070 (~10.5 GB) -> compact 32 MiB blocks
        assert!(is_compact_texheap_budget(mb(7100)));
        assert!(is_compact_texheap_budget(mb(9000)));
        assert!(is_compact_texheap_budget(mb(10_500)));
        assert!(is_compact_texheap_budget(12 << 30));
        // 16 GB (~14.8 GB) and 24 GB (~22.5 GB) -> 64 MiB top blocks
        assert!(!is_compact_texheap_budget((12 << 30) + 1));
        assert!(!is_compact_texheap_budget(mb(14_800)));
        assert!(!is_compact_texheap_budget(mb(22_500)));
    }

    #[test]
    fn share_pool_budget_covers_12gb_cards_and_respects_env_overrides() {
        let mb = |n: u64| n << 20;
        assert!(is_share_pool_budget(mb(7100)));
        assert!(is_share_pool_budget(mb(9000)));
        assert!(is_share_pool_budget(mb(10_700)));
        assert!(is_share_pool_budget(mb(11_200)));
        assert!(is_share_pool_budget(12 << 30));
        assert!(!is_share_pool_budget((12 << 30) + 1));
        assert!(!is_share_pool_budget(mb(14_800)));

        assert_eq!(parse_share_pool_env(None, None), None);
        assert_eq!(parse_share_pool_env(Some("1"), None), Some(true));
        assert_eq!(parse_share_pool_env(Some("0"), Some("1")), Some(false));
        assert_eq!(parse_share_pool_env(None, Some("1")), Some(true));
        assert_eq!(parse_share_pool_env(None, Some(" 0 ")), Some(false));
        assert_eq!(parse_share_pool_env(Some("bad"), Some("1")), Some(true));
    }
}
