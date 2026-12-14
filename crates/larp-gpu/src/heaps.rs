//! Host buffers cut from heaps of ours, for the buffers a frame makes and
//! lets go.
//!
//! A committed buffer is an allocation of the graphics kernel's on
//! Microsoft's runtime (`crate::made`): made and freed every frame by the
//! hundred, they keep the card at paging work. A placed buffer is a piece of
//! a heap that stays: making one maps nothing, and letting it go gives its
//! piece back for the next. vkd3d-proton cuts its buffers so by itself.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a
//! buffer on; it is given back when the host destroys the buffer, by a
//! private-data object of the buffer's that the host releases then (as
//! `crate::host`'s `Gone`). The layer lets a buffer go only once the
//! submissions that name it have finished (`crate::host::retire`, a list's
//! reset), so a piece is never taken again while the card may use it.
//!
//! What a piece holds when it is taken again is what the buffer before it
//! held: a committed buffer starts zeroed, a placed one does not. So only
//! buffers whose taker writes every byte it reads later are cut here: upload
//! memory the CPU fills, read-back buffers a copy fills, ray tracing's
//! structures, scratch, decoded inputs, instance arrays and compacted sizes
//! (zeroed by their maker), a list's indirect arguments, and buffer objects'
//! uploaded copies, whose every byte of the object goes up before their
//! first use (`crate::shadow`'s `Shadow::uploaded_copy`). Other host copies
//! of title memory, which are read where nothing was written, stay committed
//! (the fed graphics heap's is placed over a heap of its own, new and
//! zeroed: `Host::uav_buffer_in_heap`).
//!
//! A piece may also be taken with no buffer in it ([`Tiles`]): the memory
//! that tiles of a reserved buffer are mapped to, ray tracing's structure
//! memory and positions' pool (`crate::sparse`), whose takers write every
//! byte before it is read too.
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. A heap
//! with every piece free is released, but for one spare of each kind kept
//! empty for the next buffers: made and let go every frame, they would
//! otherwise make and release a heap at the boundary, also while the card's
//! use is past the layer's target, where it stays on a small card. So
//! memory the reserved buffers give back is the card's again, but for one
//! heap. A heap's number stays its own while it lives (pieces name it); a released
//! one's number is taken by the next heap made. Releasing is safe once every
//! piece is free: a buffer's piece is given back when the host destroys the
//! buffer, and a [`Tiles`] only once no tile is mapped to it and no
//! submission may use it.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made with no lock held; the heap is
//! installed under the lock afterwards, its number looked for again there
//! ([`take`]). A heap is released after the lock is let go ([`put_back`]).
//!
//! **One creation at a time.** Takes short of room at once would each make
//! a heap (a burst of texture uploads made nine upload heaps at once, each
//! waiting on paging and on the driver's lock, all but one then released):
//! instead one makes it and the others wait for it ([`GROWN`]) and take
//! their pieces from it. Upload heaps are also made ahead, by a thread of
//! their own, once their kind's free room falls under [`AHEAD`]
//! ([`grow_ahead`]), so that a take seldom waits for a creation at all.
//!
//! **Upload heaps stay.** Making an upload heap during play holds the
//! kernel's residency lock for 90-140 ms, and every title thread making a
//! texture then waits on that lock: so an upload heap left empty is not
//! released at once but kept, marked idle ([`Heap::empty_since`]). The
//! once-a-second sweep ([`second`]) releases empty ones only while the kind
//! holds more than its session's peak (at most [`RETAIN_MOST`]), each idle
//! for [`RETAIN_IDLE`], with no heap made or asked ahead for as long
//! ([`Pool::busy`]), and keeps [`RETAIN_LEAST`] empty ones whatever; when
//! the PC's memory shared with the card or Windows commit headroom runs low
//! ([`pc_pressure`] / [`trim_upload_under_pressure`]) it releases every empty
//! one but one, as before. Heaps are released on the heaps' thread, not on
//! the thread giving a piece back. Other kinds are released as before.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// Default heap size (Upload / ReadBack / Shared, and Card on > 12 GiB cards),
/// compact Card heap size (<= 12 GiB cards), and the largest buffer cut from a
/// heap (larger ones are committed, as before).
const DEFAULT_HEAP: u64 = 128 << 20;
const COMPACT_CARD_HEAP: u64 = 64 << 20;
const CARD_HEAP_MIN_MB: u64 = 16;
const CARD_HEAP_MAX_MB: u64 = 256;
const MOST: u64 = 32 << 20;
/// What a buffer is placed on (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;
/// Cooldown before retrying `CreateHeap` after a transient OOM refusal (`#4620`).
const REFUSED_COOLDOWN: Duration = Duration::from_secs(2);
/// How long an empty spare `Kind::Card` heap may sit idle while VRAM exceeds
/// target before `trim_idle_card_spare` releases it (`[VODKA V5]`).
const IDLE_CARD_SPARE: Duration = Duration::from_secs(5);
/// Free room of upload heaps under which one more is made ahead
/// ([`grow_ahead`]): a texture events' arena (32 MiB) and as much again.
const AHEAD: u64 = 2 * MOST;
/// How long a take waits for another thread's heap creation before it makes
/// one itself (a creation that never ends must not stop every take).
const GROW_WAIT: Duration = Duration::from_secs(2);
/// How long a kept upload heap stands empty, and how long after a burst,
/// before the sweep may release it ([`Pool::sweep`]).
const RETAIN_IDLE: Duration = Duration::from_secs(10);
/// The most upload heaps kept when more were held at the peak (capped at 3 = 384 MiB).
const RETAIN_MOST: usize = 3;
/// Empty upload heaps kept whatever the peak, except under memory pressure.
const RETAIN_LEAST: usize = 2;

/// Resolves the `Kind::Card` pooled heap size from `LARP_CARD_HEAP_MB` and the
/// effective VRAM budget (`#5100`). Defaults to 64 MiB on `<= 12 GiB` cards and
/// 128 MiB above; explicit values are clamped to `16..=256 MiB`.
fn resolve_card_heap_size(env: Option<&str>, budget: Option<u64>) -> u64 {
    if let Some(mb) = env.and_then(|s| s.trim().parse::<u64>().ok()).filter(|&mb| mb > 0) {
        return mb.clamp(CARD_HEAP_MIN_MB, CARD_HEAP_MAX_MB) << 20;
    }
    if budget.is_some_and(crate::cardmem::is_compact_budget) {
        COMPACT_CARD_HEAP
    } else {
        DEFAULT_HEAP
    }
}

/// Heap size in bytes for `kind` (`#5100` `LARP_CARD_HEAP_MB` for `Kind::Card`).
fn heap_size_for(kind: Kind) -> u64 {
    if kind != Kind::Card {
        return DEFAULT_HEAP;
    }
    static ENV: std::sync::LazyLock<Option<u64>> = std::sync::LazyLock::new(|| {
        std::env::var("LARP_CARD_HEAP_MB")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&mb| mb > 0)
            .map(|mb| mb.clamp(CARD_HEAP_MIN_MB, CARD_HEAP_MAX_MB) << 20)
    });
    if let Some(size) = *ENV {
        return size;
    }
    static BY_BUDGET: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    if let Some(&size) = BY_BUDGET.get() {
        return size;
    }
    match crate::cardmem::figures() {
        Some(f) => *BY_BUDGET.get_or_init(|| {
            let size = resolve_card_heap_size(None, Some(f.budget));
            tracing::info!(card_heap_mb = size >> 20, budget_mb = f.budget >> 20, "heaps: card pool heap size");
            size
        }),
        None => DEFAULT_HEAP,
    }
}

/// Where a buffer's memory is and how it is reached.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Kind {
    /// The card's memory; shaders may write it.
    Card = 0,
    /// Upload memory, mapped for writing.
    Upload = 1,
    /// Read-back memory.
    ReadBack = 2,
    /// System memory the CPU maps (write-back) and shaders read and write
    /// (`Host::shared_buffer`'s).
    Shared = 3,
}

impl Kind {
    /// Where its heaps lie, for `crate::hostmem`.
    fn place(self) -> crate::hostmem::Place {
        if self == Kind::Card { crate::hostmem::Place::Card } else { crate::hostmem::Place::Pc }
    }
}

struct Heap<T = ID3D12Heap> {
    heap: T,
    /// Total size of this heap in bytes (`DEFAULT_HEAP` or `LARP_CARD_HEAP_MB`).
    size: u64,
    /// Free pieces: offset to length, none touching another.
    free: BTreeMap<u64, u64>,
    /// Their bytes.
    free_bytes: u64,
    /// When this heap became completely empty as a kept spare (`[VODKA V5]`
    /// for `Kind::Card`, or retained idle upload heap for [`Pool::sweep`]).
    empty_since: Option<Instant>,
}

impl<T> Heap<T> {
    fn with_first_taken(heap: T, size: u64, len: u64) -> Self {
        let mut free = BTreeMap::new();
        if size > len {
            free.insert(len, size - len);
        }
        Self { heap, size, free, free_bytes: size - len, empty_since: None }
    }

    fn empty(&self) -> bool {
        self.free_bytes == self.size
    }
}

/// Transient OOM refusal state for a [`Pool`] (`#4620`): avoids permanently
/// latching `refused = true` after a momentary VRAM spike.
#[derive(Default)]
struct RefusalState {
    until: Option<Instant>,
    said: bool,
    pending_recovery: bool,
}

impl RefusalState {
    const fn new() -> Self {
        Self { until: None, said: false, pending_recovery: false }
    }

    fn is_active(&self, now: Instant) -> bool {
        self.until.is_some_and(|u| now < u)
    }

    /// Records a `CreateHeap` refusal and returns `true` the first time so the
    /// caller can emit a one-time warning.
    fn note_refused(&mut self, now: Instant) -> bool {
        self.until = Some(now + REFUSED_COOLDOWN);
        self.pending_recovery = true;
        let first = !self.said;
        self.said = true;
        first
    }

    /// Clears the cooldown early when a heap of this kind is freed.
    fn clear_cooldown(&mut self) {
        self.until = None;
    }

    /// Marks `CreateHeap` healthy again; returns `true` once after a prior
    /// refusal so the caller can log recovery.
    fn note_recovered(&mut self) -> bool {
        self.until = None;
        std::mem::replace(&mut self.pending_recovery, false)
    }
}

/// Whether an empty spare card heap has been idle long enough under VRAM
/// pressure to be released (`[VODKA V5]`).
fn should_trim_idle(empty: bool, empty_since: Option<Instant>, now: Instant, over_target: bool) -> bool {
    over_target
        && empty
        && empty_since.is_some_and(|since| now.saturating_duration_since(since) >= IDLE_CARD_SPARE)
}

struct Pool<T = ID3D12Heap> {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap<T>>>,
    /// Cooldown backoff after a transient `CreateHeap` OOM refusal (`#4620`).
    refusal: RefusalState,
    /// A heap of this kind is being made by one thread: takes short of room
    /// wait for it ([`HeapRequest::Wait`]).
    growing: bool,
    /// The most heaps of the kind held at once this session.
    peak: usize,
    /// When a heap of the kind was last made, or one asked for ahead: a
    /// burst; nothing kept is released within [`RETAIN_IDLE`] of it.
    busy: Option<Instant>,
}
// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Pool {}

#[derive(Debug, PartialEq, Eq)]
enum HeapRequest<T> {
    Existing(T, usize, u64),
    Grow,
    /// Another thread is making a heap of the kind: wait for it, then ask
    /// again (only asked with `one`).
    Wait,
}

impl<T: Clone> Pool<T> {
    /// Take an existing fit before consulting single-flight wait or cooldown.
    /// With `one`, a growth already under way makes this a [`HeapRequest::Wait`]
    /// (asked before the cooldown, so a waiter never opens a retry it does not
    /// make), and a growth begun here is noted in [`Pool::growing`] (cleared by
    /// [`Pool::grown`]).
    fn request_as(&mut self, len: u64, one: bool, now: impl FnOnce() -> Instant) -> Option<HeapRequest<T>> {
        let fullest = self
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref()?;
                let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
                Some((h.free_bytes, i, at, n))
            })
            .min_by_key(|&(free, ..)| free);
        if let Some((_, i, at, n)) = fullest
            && let Some(h) = self.heaps[i].as_mut()
        {
            h.free.remove(&at);
            if n > len {
                h.free.insert(at + len, n - len);
            }
            h.free_bytes -= len;
            h.empty_since = None;
            return Some(HeapRequest::Existing(h.heap.clone(), i, at));
        }
        if one && self.growing {
            return Some(HeapRequest::Wait);
        }
        if self.refusal.is_active(now()) {
            return None;
        }
        if one {
            self.growing = true;
        }
        Some(HeapRequest::Grow)
    }

    /// The growth noted by [`Pool::request_as`] ended (made or not).
    fn grown(&mut self) {
        self.growing = false;
    }

    /// Free bytes over the kind's heaps.
    fn free_bytes(&self) -> u64 {
        self.heaps.iter().flatten().map(|h| h.free_bytes).sum()
    }

    /// Whether a heap is to be made ahead ([`grow_ahead`]): free room under
    /// [`AHEAD`], no growth under way and growth not paused.
    fn wants_ahead(&self, now: Instant) -> bool {
        !self.growing && !self.refusal.is_active(now) && self.free_bytes() < AHEAD
    }

    /// Heaps held now.
    fn held(&self) -> usize {
        self.heaps.iter().flatten().count()
    }

    /// Heaps with every piece free.
    fn empties(&self) -> usize {
        self.heaps.iter().flatten().filter(|h| h.empty()).count()
    }

    /// A heap was installed at `now`: the peak and the burst noted.
    fn note_made(&mut self, now: Instant) {
        self.peak = self.peak.max(self.held());
        self.busy = Some(now);
    }

    /// The empty upload heaps kept that go now, taken out of the table
    /// (released by the caller, after the lock).
    /// With `pressure` (shared VRAM > 75% or Windows commit headroom low):
    /// every empty one but the last to go idle, as without retention.
    /// Else none within [`RETAIN_IDLE`] of a burst ([`Pool::busy`]), and
    /// then the longest idle first, each idle at least [`RETAIN_IDLE`],
    /// while more heaps are held than `max(min(peak, RETAIN_MOST), floor)`
    /// and more than [`RETAIN_LEAST`] are empty.
    fn sweep(&mut self, now: Instant, pressure: bool, floor: usize) -> Vec<Heap<T>> {
        let mut empty: Vec<(Instant, usize)> = self
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref()?;
                h.empty().then(|| (h.empty_since.unwrap_or(now), i))
            })
            .collect();
        let mut gone = Vec::new();
        if empty.len() <= 1 {
            return gone;
        }
        // The longest idle first.
        empty.sort();
        if pressure {
            for &(_, i) in &empty[..empty.len() - 1] {
                gone.extend(self.heaps[i].take());
            }
            if !gone.is_empty() {
                self.refusal.clear_cooldown();
            }
            return gone;
        }
        if self.busy.is_some_and(|at| now.saturating_duration_since(at) < RETAIN_IDLE) {
            return gone;
        }
        let target = self.peak.min(RETAIN_MOST).max(floor);
        let mut held = self.held();
        let mut left = empty.len();
        for &(since, i) in &empty {
            if held <= target || left <= RETAIN_LEAST || now.saturating_duration_since(since) < RETAIN_IDLE {
                break;
            }
            gone.extend(self.heaps[i].take());
            held -= 1;
            left -= 1;
        }
        if !gone.is_empty() {
            self.refusal.clear_cooldown();
        }
        gone
    }
}

/// Woken when a heap's creation noted in [`Pool::growing`] ends.
static GROWN: std::sync::Condvar = std::sync::Condvar::new();

/// Clears [`Pool::growing`] of a kind when dropped, the creation over (made,
/// failed or unwound), and wakes the waiters.
struct Growing(usize);

impl Drop for Growing {
    fn drop(&mut self) {
        pools()[self.0].grown();
        GROWN.notify_all();
    }
}

static POOLS: Mutex<[Pool; 4]> = Mutex::new([
    Pool { heaps: Vec::new(), refusal: RefusalState::new(), growing: false, peak: 0, busy: None },
    Pool { heaps: Vec::new(), refusal: RefusalState::new(), growing: false, peak: 0, busy: None },
    Pool { heaps: Vec::new(), refusal: RefusalState::new(), growing: false, peak: 0, busy: None },
    Pool { heaps: Vec::new(), refusal: RefusalState::new(), growing: false, peak: 0, busy: None },
]);

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), heaps released.
static COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Heaps made ahead ([`grow_ahead`]) since the start.
static COUNT_AHEAD: AtomicU64 = AtomicU64::new(0);

fn pools() -> std::sync::MutexGuard<'static, [Pool; 4]> {
    POOLS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A heap of `kind` made: the driver call, counted and noted; `None` (and the kind committed from
/// then on) where the host refuses.
fn create(device: &ID3D12Device, kind: Kind) -> Option<(ID3D12Heap, u64)> {
    let heap_size = heap_size_for(kind);
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: heap_size,
        Properties: match kind {
            Kind::Card => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Kind::Upload => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            Kind::ReadBack => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            Kind::Shared => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.ok().and(heap) else {
        let mut pools = pools();
        let pool = &mut pools[kind as usize];
        if pool.refusal.note_refused(Instant::now()) {
            tracing::warn!(
                kind = kind as usize,
                retry_secs = REFUSED_COOLDOWN.as_secs(),
                "no heap for placed buffers: falling back to committed buffers temporarily and retrying after cooldown (said once)"
            );
        }
        return None;
    };
    crate::made::at("heap of placed buffers", heap_size);
    crate::hostmem::heap_of_pieces(kind.place(), heap_size);
    crate::residency::set_heap(
        device,
        &heap,
        if kind == Kind::Card { crate::residency::Priority::Critical } else { crate::residency::Priority::Low },
    );
    crate::host::name(&heap, || "a heap of placed buffers".into());
    Some((heap, heap_size))
}

/// A piece of `len` bytes of a heap of `kind`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room.
///
/// `POOLS` protects the table only: the heap is made with no lock held, so
/// that a creation (a driver call of 128 MiB) never holds up the buffers the
/// host gives back ([`put_back`]) or another take that finds room. The made
/// heap is then installed under the lock, in a free number looked for again
/// (one may have been released meanwhile), with its first piece cut from it.
/// A heap is in `POOLS` only once installed, so nothing cuts from it or
/// releases it before. A take short of room while another makes a heap of
/// the kind waits for it (module comment, "One creation at a time"), up to
/// [`GROW_WAIT`], then grows beside it.
#[track_caller]
fn take(device: &ID3D12Device, kind: Kind, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    let began = Instant::now();
    let mut pools_held = pools();
    let noted = loop {
        // Past the wait, a take grows beside the other creation (not noted).
        let asked_one = began.elapsed() < GROW_WAIT;
        match pools_held[kind as usize].request_as(len, asked_one, Instant::now)? {
            HeapRequest::Existing(heap, number, at) => {
                let ahead = if kind == Kind::Upload {
                    let now = Instant::now();
                    let want = pools_held[kind as usize].wants_ahead(now);
                    if want {
                        pools_held[kind as usize].growing = true;
                        pools_held[kind as usize].busy = Some(now);
                    }
                    want
                } else {
                    false
                };
                drop(pools_held);
                if ahead {
                    grow_ahead(device, kind);
                }
                return Some((heap, number, at));
            }
            HeapRequest::Grow => break asked_one,
            HeapRequest::Wait => {
                pools_held = GROWN
                    .wait_timeout(pools_held, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
    };
    drop(pools_held);
    // Noted as growing when asked with `one`: cleared however this ends.
    let _growing = noted.then_some(Growing(kind as usize));
    let (heap, heap_size) = create(device, kind)?;
    if len > heap_size {
        crate::hostmem::heap_of_pieces_gone(kind.place(), heap_size);
        drop(heap);
        return None;
    }
    let made = Heap::with_first_taken(heap.clone(), heap_size, len);
    let number = install_in(kind, made);
    Some((heap, number, 0))
}

/// Makes a heap of `kind` ahead on the heap thread (started at the first),
/// installed with every piece free ([`install_in`]); [`Pool::growing`] is set
/// by the caller and cleared here. Without the thread nothing is made ahead.
fn grow_ahead(device: &ID3D12Device, kind: Kind) {
    if let Err(Job::Grow(_, kind)) = send_job(Job::Grow(device.clone(), kind)) {
        drop(Growing(kind as usize));
    }
}

/// What the heaps' thread ("larp-heaps-ahead") is asked to do.
enum Job {
    /// Make a heap of the kind ahead ([`grow_ahead`]).
    Grow(ID3D12Device, Kind),
    /// Release a kept heap the sweep let go ([`second`] / [`trim_upload_under_pressure`]).
    Release(ID3D12Heap),
}
// SAFETY: D3D12 devices and heaps are free-threaded.
unsafe impl Send for Job {}

/// Hands `job` to the heaps' thread (started at the first); returns the job
/// where there is no thread.
fn send_job(job: Job) -> Result<(), Job> {
    static THREAD: std::sync::OnceLock<Option<Mutex<std::sync::mpsc::Sender<Job>>>> = std::sync::OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::channel::<Job>();
        let work = move || {
            for job in receive {
                match job {
                    Job::Grow(device, kind) => {
                        let _growing = Growing(kind as usize);
                        if pools()[kind as usize].refusal.is_active(Instant::now()) {
                            continue;
                        }
                        if let Some((heap, heap_size)) = create(&device, kind) {
                            install_in(kind, Heap::with_first_taken(heap, heap_size, 0));
                            COUNT_AHEAD.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Job::Release(heap) => drop(heap),
                }
            }
        };
        match std::thread::Builder::new().name("larp-heaps-ahead".into()).spawn(work) {
            Ok(_) => Some(Mutex::new(send)),
            Err(e) => {
                tracing::warn!("heaps of placed buffers: no thread to make them ahead: {e}");
                None
            }
        }
    });
    match thread {
        Some(send) => send.lock().unwrap_or_else(|e| e.into_inner()).send(job).map_err(|e| e.0),
        None => Err(job),
    }
}

/// Whether the PC's memory shared with the card or Windows commit headroom is
/// short: `!host_ram_ok()` (Pack 21B floor) OR shared VRAM past three quarters
/// of its budget. Without figures, not.
fn pc_pressure() -> bool {
    if !crate::host::host_ram_ok() {
        return true;
    }
    let Some([_, _, budget, used]) = crate::host::host_if_initialized().and_then(|h| h.video_memory()) else {
        return false;
    };
    budget > 0 && used > budget / 4 * 3
}

fn release_upload_heaps(gone: Vec<Heap>, pressure: bool) -> usize {
    let count = gone.len();
    if count == 0 {
        return 0;
    }
    tracing::debug!(heaps = count, pressure, "heaps of placed buffers: kept upload heaps released");
    for h in gone {
        crate::hostmem::heap_of_pieces_gone(Kind::Upload.place(), h.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
        if let Err(Job::Release(heap)) = send_job(Job::Release(h.heap)) {
            drop(heap);
        }
    }
    count
}

/// Once a second (with the frame line): the kept upload heaps that go now
/// ([`Pool::sweep`]) are released on the heaps' thread. Asks the system for
/// its memory figures only when more than one upload heap is empty.
pub(crate) fn second() {
    if pools()[Kind::Upload as usize].empties() <= 1 {
        return;
    }
    let pressure = pc_pressure();
    let floor = crate::perf_flags::upload_prereserve();
    let gone = pools()[Kind::Upload as usize].sweep(Instant::now(), pressure, floor);
    release_upload_heaps(gone, pressure);
}

/// Immediately releases all idle empty upload heaps down to 1 off-thread on
/// `larp-heaps-ahead` (for Pack 21B Windows commit-headroom pressure relief).
pub(crate) fn trim_upload_under_pressure() -> usize {
    if pools()[Kind::Upload as usize].empties() <= 1 {
        return 0;
    }
    let gone = pools()[Kind::Upload as usize].sweep(Instant::now(), true, 0);
    release_upload_heaps(gone, true)
}

/// Installs `made` in its kind's table, in a free number looked for under
/// the lock (one may have been released meanwhile): returns its number.
fn install_in(kind: Kind, made: Heap) -> usize {
    let mut pools = pools();
    let pool = &mut pools[kind as usize];
    let recovered = pool.refusal.note_recovered();
    let number = match pool.heaps.iter().position(Option::is_none) {
        Some(i) => {
            pool.heaps[i] = Some(made);
            i
        }
        None => {
            pool.heaps.push(Some(made));
            pool.heaps.len() - 1
        }
    };
    pool.note_made(Instant::now());
    drop(pools);
    if recovered {
        tracing::info!(kind = kind as usize, "heaps: pooled heap creation recovered after transient refusal");
    }
    number
}

/// `LARP_UPLOAD_PRERESERVE`: makes the heaps of upload memory the flag asks for, empty, once, as the host
/// starts (in the thread that makes it, before any scene).
pub(crate) fn prereserve(device: &ID3D12Device) {
    for _ in 0..crate::perf_flags::upload_prereserve() {
        let Some((heap, heap_size)) = create(device, Kind::Upload) else { return };
        let mut made = Heap::with_first_taken(heap, heap_size, 0);
        made.empty_since = Some(Instant::now());
        let _ = install_in(Kind::Upload, made);
    }
}

/// Gives a placed buffer's piece back ([`put_back`]), counted.
fn give(kind: usize, heap: usize, at: u64, len: u64) {
    put_back(kind, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

/// A piece free again: joined with the free pieces beside it. A heap it
/// leaves empty is released unless it is its kind's spare (module comment,
/// "Heaps go back"); an upload heap is kept, marked idle, for the sweep
/// (module comment, "Upload heaps stay").
fn put_back(kind: usize, heap: usize, mut at: u64, mut len: u64) {
    let retain = kind == Kind::Upload as usize;
    let released = {
        let mut pools = pools();
        let pool = &mut pools[kind];
        let Some(Some(h)) = pool.heaps.get_mut(heap) else { return };
        h.free_bytes += len;
        if let Some((&before, &n)) = h.free.range(..at).next_back()
            && before + n == at
        {
            h.free.remove(&before);
            at = before;
            len += n;
        }
        if let Some(&n) = h.free.get(&(at + len)) {
            h.free.remove(&(at + len));
            len += n;
        }
        h.free.insert(at, len);
        if retain {
            if h.empty() {
                h.empty_since.get_or_insert_with(Instant::now);
                pool.refusal.clear_cooldown();
            }
            return;
        }
        let other_empty = || pool.heaps.iter().enumerate().any(|(i, h)| i != heap && h.as_ref().is_some_and(Heap::empty));
        if pool.heaps[heap].as_ref().is_some_and(Heap::empty) {
            if other_empty() {
                pool.refusal.clear_cooldown();
                pool.heaps[heap].take()
            } else {
                if let Some(h) = pool.heaps[heap].as_mut() {
                    h.empty_since = Some(Instant::now());
                }
                None
            }
        } else {
            None
        }
    };
    // Dropped outside the lock: the host's release of the heap.
    if let Some(h) = released {
        let place = if kind == Kind::Card as usize { crate::hostmem::Place::Card } else { crate::hostmem::Place::Pc };
        crate::hostmem::heap_of_pieces_gone(place, h.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
}

/// Releases any empty spare `Kind::Card` heap that has sat idle for at least
/// [`IDLE_CARD_SPARE`] while local VRAM usage exceeds the card target
/// (`[VODKA V5]`), and trims any idle empty `ownedslab` heap.
///
/// Must be called outside [`POOLS`] (and outside `SPARSE`) so querying
/// `cardmem::figures()` and dropping the `ID3D12Heap` never contend on locks.
pub(crate) fn trim_idle_card_spare() -> usize {
    let _ = crate::ownedslab::trim_idle();
    let Some(figures) = crate::cardmem::figures() else {
        return 0;
    };
    let over_target = figures.used > figures.target();
    if !over_target {
        return 0;
    }
    let now = Instant::now();
    let released: Vec<Heap> = {
        let mut pools = pools();
        let pool = &mut pools[Kind::Card as usize];
        let mut out = Vec::new();
        for slot in &mut pool.heaps {
            if slot
                .as_ref()
                .is_some_and(|h| should_trim_idle(h.empty(), h.empty_since, now, over_target))
                && let Some(h) = slot.take()
            {
                out.push(h);
            }
        }
        if !out.is_empty() {
            pool.refusal.clear_cooldown();
        }
        out
    };
    let count = released.len();
    let mut freed_bytes = 0u64;
    for h in released {
        freed_bytes += h.size;
        crate::hostmem::heap_of_pieces_gone(crate::hostmem::Place::Card, h.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
    if count > 0 {
        tracing::debug!(
            trimmed = count,
            freed_mb = freed_bytes >> 20,
            "heaps: trimmed idle card spare heap(s) under VRAM pressure"
        );
    }
    count
}

/// Refreshes residency priority and synchronously repromotes all live
/// `Kind::Card` heaps back into local VRAM after a transient WDDM pressure
/// event (`#4684`).
pub(crate) fn repromote_card_heaps(device: &ID3D12Device) {
    let card_heaps: Vec<ID3D12Heap> = {
        let pools = pools();
        pools[Kind::Card as usize]
            .heaps
            .iter()
            .flatten()
            .map(|h| h.heap.clone())
            .collect()
    };
    if crate::residency::repromote_heaps(device, &card_heaps, crate::residency::Priority::Critical) {
        tracing::debug!(heaps = card_heaps.len(), "heaps: repromoted card buffer heaps to local VRAM after pressure");
    }
}

/// The piece a placed buffer lies in, given back when the host destroys the
/// buffer: private data of the buffer, a minimal COM object (its first
/// field the table of `IUnknown`'s three methods). Its bytes are counted in
/// `pool` (`crate::hostmem`) while it is taken.
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: crate::hostmem::Pool,
    kind: Kind,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Piece::query, add_ref: Piece::add_ref, release: Piece::release };

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x8f3a_2c51_6d0b_4e7a_9c14_5b2e_71d8_a6f3);

impl Piece {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        let left = unsafe { &*this.cast::<Piece>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `buffer`.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            crate::hostmem::piece_back(piece.pool, piece.kind.place(), piece.len);
            give(piece.kind as usize, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// A buffer of `size` bytes of `kind` for `pool`, placed in a heap of ours,
/// starting in `state` with `flags`; `None` where it is too large for one
/// or no heap can be made (the caller makes a committed one, as before).
/// Its bytes are not zeroed.
#[track_caller]
pub(crate) fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let len = size.max(1).next_multiple_of(STEP);
    if len > MOST.min(heap_size_for(kind)) {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed = unsafe { device.CreatePlacedResource(&heap, at, &desc, state, None, &mut made) };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(kind as usize, number, at, len);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                kind = kind as usize,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return None;
    };
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        pool,
        kind,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of
    // its own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it
        // out of the heap instead, so that nothing else is placed in it
        // while this buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    // Counted while taken; a lost piece stays counted, as it stays taken.
    crate::hostmem::piece(pool, kind.place(), len);
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    Some(buffer)
}

/// A piece of a heap of ours with no buffer placed in it: memory that tiles of a reserved
/// resource are mapped to (`crate::sparse`). Counted in its pool (`crate::hostmem`) while it is
/// held, and given back when it is dropped: its holder drops it only once no tile is mapped to
/// it and no submission that may use it is running, so a piece is never another buffer's while
/// the card may reach it through a mapping.
/// A piece that was one buffer's is another's only in a later submission: D3D12 needs no
/// aliasing barrier there ("the synchronization definition of ExecuteCommandLists is equivalent
/// to an aliasing barrier", `CreatePlacedResource`), and a buffer needs no initialization.
pub(crate) struct Tiles {
    heap: ID3D12Heap,
    number: usize,
    at: u64,
    len: u64,
    kind: Kind,
    pool: crate::hostmem::Pool,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Tiles {}
// SAFETY: as above.
unsafe impl Sync for Tiles {}

impl Tiles {
    /// The heap it lies in.
    pub(crate) fn heap(&self) -> &ID3D12Heap {
        &self.heap
    }

    /// Its offset in the heap, in bytes (on 64 KiB, a tile's size).
    pub(crate) fn at(&self) -> u64 {
        self.at
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        crate::hostmem::piece_back(self.pool, self.kind.place(), self.len);
        put_back(self.kind as usize, self.number, self.at, self.len);
    }
}

/// A piece of `len` bytes (whole 64 KiB tiles, at most the largest piece a buffer is cut from)
/// of a heap of `kind` for `pool`, with no buffer in it; `None` where it is larger or no heap
/// has room and none can be made.
pub(crate) fn tiles(device: &ID3D12Device, kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Option<Tiles> {
    if len == 0 || !len.is_multiple_of(STEP) || len > MOST.min(heap_size_for(kind)) {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    crate::hostmem::piece(pool, kind.place(), len);
    Some(Tiles { heap, number, at, len, kind, pool })
}

/// For the line of `crate::made`: buffers placed and given back since the
/// start, pieces lost, heaps made ahead since the start ([`grow_ahead`]),
/// heaps held, heaps released since the start.
pub(crate) fn counts() -> [u64; 6] {
    let heaps = pools().iter().map(|p| p.heaps.iter().flatten().count() as u64).sum();
    [
        COUNT[0].load(Ordering::Relaxed),
        COUNT[1].load(Ordering::Relaxed),
        COUNT[2].load(Ordering::Relaxed),
        COUNT_AHEAD.load(Ordering::Relaxed),
        heaps,
        COUNT[3].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
pub(crate) static CARD_HEAP_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        COMPACT_CARD_HEAP, DEFAULT_HEAP, Heap, HeapRequest, IDLE_CARD_SPARE, Kind, MOST, Pool,
        REFUSED_COOLDOWN, RETAIN_IDLE, RETAIN_LEAST, RETAIN_MOST, RefusalState, STEP, buffer,
        resolve_card_heap_size, should_trim_idle,
    };

    /// A buffer object's uploaded copy (`crate::shadow`'s
    /// `Shadow::uploaded_copy`) as it asks for it: a card-heap piece in the
    /// copies' pool with unordered access, of the asked width, given back
    /// when the host destroys it and then taken by the next one; a copy past
    /// the largest piece is left to the caller, which commits it. Skipped
    /// without a D3D12 device.
    #[test]
    fn uploaded_copies_are_card_heap_pieces_up_to_the_largest() {
        let _guard = super::CARD_HEAP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON, D3D12CreateDevice,
            ID3D12Device,
        };
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("no D3D12 device: skipped");
            return;
        }
        let device = device.expect("a device");
        let copy = |size| {
            buffer(
                &device,
                Kind::Card,
                crate::hostmem::Pool::Copies,
                size,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            )
        };
        for size in [STEP, 3 * STEP, MOST] {
            let placed = copy(size).expect("placed in a card heap");
            // SAFETY: a live buffer.
            let desc = unsafe { placed.GetDesc() };
            assert_eq!(desc.Width, size);
            assert!(desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS));
            // SAFETY: as above.
            let at = unsafe { placed.GetGPUVirtualAddress() };
            drop(placed);
            let again = copy(size).expect("placed again");
            // SAFETY: as above.
            assert_eq!(unsafe { again.GetGPUVirtualAddress() }, at, "the piece given back is taken again");
        }
        assert!(copy(MOST + STEP).is_none(), "past the largest piece: committed by the caller");
    }

    fn unexpected_clock() -> Instant {
        panic!("clock should not be consulted")
    }

    impl Pool<u8> {
        fn test_new() -> Pool<u8> {
            Pool { heaps: Vec::new(), refusal: RefusalState::new(), growing: false, peak: 0, busy: None }
        }

        /// `n` heaps installed now, numbered from `first`, every piece free
        /// and idle since `idle`.
        fn test_empties(&mut self, first: u8, n: u8, idle: Instant) {
            for i in 0..n {
                let mut h = Heap::with_first_taken(first + i, DEFAULT_HEAP, 0);
                h.empty_since = Some(idle);
                self.heaps.push(Some(h));
            }
            self.peak = self.peak.max(self.held());
        }
    }

    #[test]
    fn refusal_backoff_retries_after_cooldown_and_recovers() {
        let mut state = RefusalState::new();
        let t0 = Instant::now();
        assert!(!state.is_active(t0));

        // First refusal warns once and blocks retries during cooldown.
        assert!(state.note_refused(t0));
        assert!(state.is_active(t0));
        assert!(state.is_active(t0 + REFUSED_COOLDOWN - Duration::from_millis(1)));

        // Cooldown expires -> retry allowed.
        assert!(!state.is_active(t0 + REFUSED_COOLDOWN));

        // Second refusal does not repeat warning.
        assert!(!state.note_refused(t0 + REFUSED_COOLDOWN));
        assert!(state.is_active(t0 + REFUSED_COOLDOWN + Duration::from_millis(500)));

        // Freeing a heap clears cooldown immediately.
        state.clear_cooldown();
        assert!(!state.is_active(t0 + REFUSED_COOLDOWN + Duration::from_millis(500)));

        // Successful CreateHeap logs recovery once.
        assert!(state.note_recovered());
        assert!(!state.note_recovered());
    }

    #[test]
    fn idle_card_spare_trim_requires_empty_duration_and_vram_pressure() {
        let t0 = Instant::now();
        let ready = t0 + IDLE_CARD_SPARE;

        assert!(!should_trim_idle(false, Some(t0), ready, true));
        assert!(!should_trim_idle(true, None, ready, true));
        assert!(!should_trim_idle(true, Some(t0), ready, false));
        assert!(!should_trim_idle(true, Some(t0), ready - Duration::from_millis(1), true));
        assert!(should_trim_idle(true, Some(t0), ready, true));
    }

    #[test]
    fn card_heap_size_defaults_to_64mb_on_12gb_and_respects_env_clamp() {
        let mb = |n: u64| n << 20;
        // 8/10/12 GB VRAM budgets -> 64 MiB default card heap
        assert_eq!(resolve_card_heap_size(None, Some(mb(7_100))), COMPACT_CARD_HEAP);
        assert_eq!(resolve_card_heap_size(None, Some(mb(10_700))), COMPACT_CARD_HEAP);
        assert_eq!(resolve_card_heap_size(None, Some(12 << 30)), COMPACT_CARD_HEAP);
        // 16 GB+ or unknown -> 128 MiB default card heap
        assert_eq!(resolve_card_heap_size(None, Some((12 << 30) + 1)), DEFAULT_HEAP);
        assert_eq!(resolve_card_heap_size(None, Some(mb(14_800))), DEFAULT_HEAP);
        assert_eq!(resolve_card_heap_size(None, None), DEFAULT_HEAP);
        // Explicit LARP_CARD_HEAP_MB overrides budget and clamps to 16..=256 MiB
        assert_eq!(resolve_card_heap_size(Some("32"), Some(mb(14_800))), mb(32));
        assert_eq!(resolve_card_heap_size(Some(" 96 "), Some(mb(10_700))), mb(96));
        assert_eq!(resolve_card_heap_size(Some("4"), Some(mb(10_700))), mb(16));
        assert_eq!(resolve_card_heap_size(Some("512"), Some(mb(10_700))), mb(256));
        // Invalid or zero falls back to budget default
        assert_eq!(resolve_card_heap_size(Some("0"), Some(mb(10_700))), COMPACT_CARD_HEAP);
        assert_eq!(resolve_card_heap_size(Some("bad"), Some(mb(14_800))), DEFAULT_HEAP);
    }

    #[test]
    fn one_growth_at_a_time_makes_the_others_wait_and_then_take_from_it() {
        let start = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        // The first take short of room grows, the others wait for it.
        assert_eq!(pool.request_as(MOST, true, || start), Some(HeapRequest::Grow));
        assert!(pool.growing);
        for _ in 0..8 {
            assert_eq!(pool.request_as(MOST, true, unexpected_clock), Some(HeapRequest::Wait));
        }
        // Past the wait (`one` false) they would each grow.
        assert_eq!(pool.request_as(MOST, false, || start), Some(HeapRequest::Grow));
        // The heap is in: the waiters' pieces come from it, three of them.
        pool.heaps.push(Some(Heap::with_first_taken(5, DEFAULT_HEAP, MOST)));
        pool.grown();
        for i in 1..4 {
            assert_eq!(pool.request_as(MOST, true, unexpected_clock), Some(HeapRequest::Existing(5, 0, i * MOST)));
        }
        // Full: the next grows (one again).
        assert_eq!(pool.request_as(MOST, true, || start), Some(HeapRequest::Grow));
        assert_eq!(pool.request_as(MOST, true, unexpected_clock), Some(HeapRequest::Wait));
    }

    #[test]
    fn a_waiter_never_consults_cooldown_while_growth_is_in_flight() {
        let start = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        assert_eq!(pool.request_as(STEP, true, || start), Some(HeapRequest::Grow));
        assert!(pool.refusal.note_refused(start));
        // Still noted as growing (the failing thread clears it after): a
        // waiter waits without consulting the clock/cooldown.
        assert_eq!(pool.request_as(STEP, true, unexpected_clock), Some(HeapRequest::Wait));
        pool.grown();
        // During cooldown: refused.
        assert_eq!(pool.request_as(STEP, true, || start), None);
        // Past cooldown: retry is opened by the next take, which grows.
        let due = start + REFUSED_COOLDOWN;
        assert_eq!(pool.request_as(STEP, true, || due), Some(HeapRequest::Grow));
        assert!(pool.growing);
    }

    #[test]
    fn upload_heaps_are_made_ahead_only_when_room_is_low_and_none_is_growing() {
        let now = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        assert!(pool.wants_ahead(now), "no heap at all: no room");
        pool.heaps.push(Some(Heap::with_first_taken(1, DEFAULT_HEAP, MOST)));
        assert!(!pool.wants_ahead(now), "96 MiB free");
        pool.heaps.push(Some(Heap::with_first_taken(2, DEFAULT_HEAP, DEFAULT_HEAP)));
        assert_eq!(pool.request_as(2 * MOST, true, || now), Some(HeapRequest::Existing(1, 0, MOST)));
        assert_eq!(pool.free_bytes(), MOST);
        assert!(pool.wants_ahead(now), "32 MiB free");
        pool.growing = true;
        assert!(!pool.wants_ahead(now), "one is being made");
        pool.growing = false;
        pool.refusal.note_refused(now);
        assert!(!pool.wants_ahead(now), "growth paused");
    }

    #[test]
    fn a_heap_made_ahead_starts_with_every_piece_free() {
        let h = Heap::with_first_taken(1u8, DEFAULT_HEAP, 0);
        assert!(h.empty());
        assert_eq!(h.free.iter().collect::<Vec<_>>(), [(&0, &DEFAULT_HEAP)]);
    }

    #[test]
    fn kept_upload_heaps_stay_up_to_the_peak() {
        let start = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        // A burst made the most kept; all are empty again.
        let n = RETAIN_MOST as u8;
        pool.test_empties(0, n, start);
        pool.note_made(start);
        assert_eq!(pool.peak, RETAIN_MOST);
        let late = start + 10 * RETAIN_IDLE;
        assert!(pool.sweep(late, false, 0).is_empty(), "never fewer than the peak up to the most: all stay");
        assert_eq!(pool.held(), RETAIN_MOST);
        // Taking from a kept heap clears its idle mark.
        match pool.request_as(MOST, true, unexpected_clock) {
            Some(HeapRequest::Existing(_, i, 0)) => assert!(pool.heaps[i].as_ref().unwrap().empty_since.is_none()),
            other => panic!("expected a kept heap, got {other:?}"),
        }
    }

    #[test]
    fn kept_upload_heaps_past_the_most_go_only_idle_and_outside_a_burst() {
        let start = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        let n = RETAIN_MOST as u8 + 3;
        pool.test_empties(0, n, start);
        pool.note_made(start);
        // Within the burst's quiet time: nothing goes.
        assert!(pool.sweep(start + RETAIN_IDLE / 2, false, 0).is_empty());
        // Idle long enough and the burst over: back down to the most.
        let late = start + RETAIN_IDLE;
        let gone = pool.sweep(late, false, 0);
        assert_eq!(gone.len(), 3);
        assert_eq!(pool.held(), RETAIN_MOST);
        // Heaps only just idle are not let go, past the most or not.
        let mut fresh = Pool::<u8>::test_new();
        fresh.test_empties(0, n, late);
        assert!(fresh.sweep(late + Duration::from_secs(1), false, 0).is_empty());
        // A new burst holds everything again.
        fresh.busy = Some(late + RETAIN_IDLE);
        assert!(fresh.sweep(late + RETAIN_IDLE + Duration::from_secs(1), false, 0).is_empty());
        assert_eq!(fresh.sweep(late + 2 * RETAIN_IDLE, false, 0).len(), 3);
    }

    #[test]
    fn kept_upload_heaps_keep_the_least_spares() {
        let start = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        pool.test_empties(0, 4, start);
        pool.peak = 1; // as if the peak were lower than what is empty
        let gone = pool.sweep(start + RETAIN_IDLE, false, 0);
        assert_eq!(gone.len(), 4 - RETAIN_LEAST);
        assert_eq!(pool.empties(), RETAIN_LEAST);
    }

    #[test]
    fn memory_pressure_releases_every_empty_upload_heap_but_one() {
        let start = Instant::now();
        let mut pool = Pool::<u8>::test_new();
        pool.test_empties(0, 3, start);
        pool.heaps.push(Some(Heap::with_first_taken(9, DEFAULT_HEAP, STEP)));
        pool.note_made(start);
        // At once, in a burst too: the most recently idle stays.
        let gone = pool.sweep(start, true, 0);
        assert_eq!(gone.len(), 2);
        assert_eq!(pool.empties(), 1);
        assert_eq!(pool.held(), 2, "the heap with a piece taken stays");
        assert!(pool.sweep(start, true, 0).is_empty());
    }
}
