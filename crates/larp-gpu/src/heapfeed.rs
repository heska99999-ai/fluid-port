//! The title's graphics heap as one buffer in the card's memory, fed from
//! title memory at the moments the title states a range of it written.
//!
//! Title memory stays what the title reads and writes. The heap's title
//! buffer (the title's resource over its transient pool, frame heaps and
//! pools) gets one buffer in the card's memory, which shaders bind and
//! which is the layer's only copy of it (`crate::shadow`, the fed heap).
//! Its whole range goes up once when it is made ([`fill`]). After that the
//! title-side hooks call [`written`] with each range the title announces:
//! the bytes are taken from title memory into upload memory at once, on the
//! caller's thread, and a copy of them into the card buffer is queued.
//! Ahead of every host submission the copies queued so far go to the copy
//! queue (`crate::host`, `Host::copy_send`), and the submission's queue
//! waits for them (`Host::behind_copies`). Nothing comes back from the card
//! and nothing is compared: the card's own writes live in the card buffer
//! alone, and the ranges the card alone writes (the title's frame heaps 4
//! and 5, [`cards_own`]) are never a copy's destination.
//!
//! The feed knows nothing of the title's structures: the hooks turn the
//! title's calls into byte ranges.
//!
//! The feed's lock protects what the feed holds; upload memory is made with
//! no lock held, since every submission takes the lock, and the range it
//! was made for is worked out again under the lock before it is cut
//! (`Feed`).
//!
//! Diagnostics builds, `LARP_HEAP_CHECK=1`: the feed keeps a model in
//! the PC's memory of every byte it queued, the first fill's included, and
//! at each flip ([`flipped`]) compares title memory with it over the heap's
//! range but the transient pool ([`transient_pool`]), whose pages of
//! contexts still recording differ rightly. A difference is a CPU write no
//! announcement carried; one in the card's own ranges is a CPU write where
//! the design has the CPU write nothing. And at each list's submission
//! ([`Reads`]) it compares title memory with the model over the ranges of
//! the heap the list's binds read, the transient pool's included: a
//! difference there is bytes a list is sent to read that had not gone up
//! as they are, announced after the list or written after their
//! announcement.
//!
//! Such a difference is one of three things, which the submission alone
//! cannot tell apart: bytes the title wrote for the list's frame and
//! announced only after the submission (the card is stale for the list);
//! bytes inside a wide view that no shader of the list reads; bytes the
//! title already wrote for a later frame, or a list submitted late (a part
//! a queue held behind a wait). So each differing range is said with the
//! list's host queue, whether it is a released part, how many frame-heap
//! flips lie between the recording of its binds and its submission, the
//! program whose bind asked and the runs of differing bytes in it (where in
//! a view they lie); and it is followed ([`Follow`]) to the announcements
//! that cover its runs afterwards: which announcement, before the list's
//! flight landed or by which flip, and whether it carried the bytes the
//! list was sent beside, or never within [`FOLLOW_FLIPS`] flips.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

use crate::host::{CopyClass, CopyRef};
use crate::shadow::Shadow;
use crate::staging::{Made, Piece, Staging, Want};

/// `LARP_HEAP_DIRECT`: announcements written in place into `GPU_UPLOAD` card memory.
mod direct;

/// Resolves `LARP_HEAP_DIRECT` / `LARP_OBJECT_DIRECT` env value against the
/// native Windows discrete NVIDIA default guard.
pub(crate) fn direct_from(value: Option<&str>, validated: bool) -> bool {
    direct::direct_from(value, validated)
}

/// `LARP_HEAP_DIRECT`: whether the fed heap is asked for in card memory the
/// CPU maps ([`direct`]).
pub(crate) fn direct_wanted() -> bool {
    direct::wanted()
}

/// Whether the fed heap may be made in card memory the CPU maps
/// ([`direct::mapped_heap_allowed`]).
pub(crate) fn mapped_heap_allowed(upload_heaps: bool) -> bool {
    direct::mapped_heap_allowed(upload_heaps)
}

/// `Host::submit`, under the submission lock, right after its last take of
/// the queued copies ([`take_for_send`], [`send`]) and of the buffer
/// objects' uploads (`crate::shadow::owned_sends`): advances the submission
/// cut counter for `LARP_OBJECT_DIRECT` (`crate::shadow::objdirect`).
/// The fed heap itself writes directly under 256 per-stripe locks with
/// `_mm_sfence()` (`written_direct`), requiring zero `FEED` lock here.
pub(crate) fn cut(number: u64) {
    if crate::bufobj::direct_wanted() {
        direct::cut_locked(number);
    }
}

/// The newest host submission past its cut ([`cut`]): a write in place now
/// is first seen by the next one.
pub(crate) fn direct_cut() -> u64 {
    direct::cut_now()
}

/// The rule of a write in place ([`direct`]), for the buffer objects'
/// (`crate::shadow`, `LARP_OBJECT_DIRECT`): marks `copy` and `direct`
/// against the submissions finished and cut.
pub(crate) fn direct_may_write(copy: u64, direct: u64, finished: u64, cut: u64) -> bool {
    direct::may_write(copy, direct, finished, cut)
}

/// What the title's announcement was (for the counts only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A cache write-back of cached heap memory.
    WriteBack,
    /// The frame heaps' flip: what was allocated after the write-back job.
    Flip,
    /// A transient page released.
    TransientRelease,
    /// A kept transient page at a kick, up to its cursor.
    TransientKick,
    /// A transient page its context retired and still holds, at the enqueue
    /// of lists that read it.
    TransientRetired,
    /// The material constants pool.
    Material,
    /// The record pool.
    RecordPool,
    /// The instance lists a view's finish job fills (frame heap 5).
    InstanceLists,
    /// A write of the layer's own into title memory ([`layer_wrote`]).
    Layer,
}

#[cfg(feature = "diagnostics")]
impl Event {
    /// The announcement in words, for the check's lines.
    fn words(self) -> &'static str {
        match self {
            Event::WriteBack => "a cache write-back",
            Event::Flip => "the frame heaps' flip",
            Event::TransientRelease => "a transient release",
            Event::TransientKick => "a transient kick",
            Event::TransientRetired => "a retired transient page at an enqueue",
            Event::Material => "the material constants",
            Event::RecordPool => "the record pool",
            Event::InstanceLists => "a view's instance lists",
            Event::Layer => "a write of ours",
        }
    }
}

/// How many [`Event`]s there are.
const EVENTS: usize = 9;

/// Whether the title-side hooks are all in ([`hooked`]).
static HOOKED: AtomicBool = AtomicBool::new(false);

/// Whether the heap is not fed: said once, at the first ask for its title
/// buffer that finds it cannot be ([`feeding`], [`refused`]).
static NOT_FED: AtomicBool = AtomicBool::new(false);

/// The title-side hooks are all in: announcements will come. Without this
/// the heap is not fed.
pub fn hooked() {
    HOOKED.store(true, Ordering::Relaxed);
}

/// Whether the heap is fed here (or is to be, once its title buffer is
/// asked for): otherwise a hook has nothing to tell.
pub fn on() -> bool {
    HOOKED.load(Ordering::Relaxed) && !NOT_FED.load(Ordering::Acquire)
}

/// A title buffer `[start, start + len)` of the graphics heap is asked for
/// a copy (`crate::shadow`): whether the heap is fed. Says once why not.
pub(crate) fn feeding(start: u64, len: u64) -> bool {
    if NOT_FED.load(Ordering::Acquire) {
        return false;
    }
    if made() {
        return true;
    }
    if !HOOKED.load(Ordering::Relaxed) {
        refused(
            start,
            len,
            "the heap events' hooks, the title's statements that a range of the heap is written, are not all in \
             for this build (`apps/larp` `heap_events`)",
        );
        return false;
    }
    if !crate::titleviews::shown(start as usize, len as usize) {
        refused(start, len, "the runtime's views do not show all of its memory");
        return false;
    }
    true
}

/// The heap is not fed from now on, for `why`: each title buffer in it has
/// a host copy of its own, as other title memory (said once).
pub(crate) fn refused(start: u64, len: u64, why: &str) {
    if !NOT_FED.swap(true, Ordering::AcqRel) {
        tracing::warn!("the title's graphics heap {start:#x}+{len:#x} is not fed, its buffers have host copies of their own: {why}");
    }
}

/// Whether the card buffer is made ([`fill`]).
pub(crate) fn made() -> bool {
    RANGE[1].load(Ordering::Acquire) != 0
}

/// A title buffer `[start, start + len)` of the graphics heap that the fed
/// heap does not hold has a host copy of its own beside it (said once: the
/// heap has one title buffer over all of it, and that is what is fed).
pub(crate) fn beside(start: u64, len: u64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::warn!(
            "the title's graphics heap: a title buffer {start:#x}+{len:#x} outside the fed heap's range has a host copy of its own (said once)"
        )
    });
}

/// A named part of the heap's title memory, `[from, to)`, for the check's
/// report ([`regions`]).
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub name: &'static str,
    pub from: usize,
    pub to: usize,
}

/// A copy queued: `len` bytes from `offset` of upload buffer `buffer` (cut
/// from arena `arena`, `crate::staging::Piece`), to offset `at` of the card
/// buffer.
pub(crate) struct Queued {
    /// Its place among all copies queued, whichever shard queued it
    /// ([`SEQ`]): copies go to the card in this order.
    pub(crate) seq: u64,
    pub(crate) buffer: ID3D12Resource,
    pub(crate) offset: u64,
    pub(crate) arena: Option<usize>,
    pub(crate) at: u64,
    pub(crate) len: u64,
    /// Number of [`Staging`] arena cuts coalesced into this copy, so
    /// [`Staging::taken`] decrements `waiting` once per cut.
    pieces: u32,
}

/// The card buffer and what it is of.
struct Heap {
    /// Title memory `[start, end)`: the heap's title buffer.
    start: usize,
    end: usize,
    /// Its copy, the fed heap (`Shadow::fed`), which holds the card buffer.
    shadow: Arc<Shadow>,
}

/// What the feed holds, under one lock: an announcement takes its bytes and
/// queues its copy under it, so the copies are queued in the order the
/// bytes were taken, whatever threads announce.
///
/// The lock protects what the feed holds; the host's calls that make memory
/// (upload memory, `crate::staging`) are made with no lock held, since every
/// submission takes this lock ([`send`]). Where a range needs upload memory
/// not yet made, the announcement lets the lock go, has it made, takes the
/// lock again and goes on from that range ([`written`], [`fill`]).
struct Feed {
    heap: Option<Heap>,
    /// `LARP_HEAP_DIRECT`: where the CPU maps the card buffer, when
    /// announcements are written in place ([`direct`]); 0 otherwise.
    direct: usize,
    queued: Vec<Queued>,
    staging: Staging,
    /// The ranges the card alone writes, `[from, to)`, sorted and apart
    /// ([`cards_own`]).
    cards_own: Vec<(usize, usize)>,
    /// The heap's named parts ([`regions`]), for the check's report.
    #[cfg(feature = "diagnostics")]
    regions: Vec<Region>,
    /// With the check ([`check_on`]): the heap's bytes as the feed queued
    /// them, from the heap's start.
    #[cfg(feature = "diagnostics")]
    model: Option<Vec<u8>>,
    /// With the check: the differing ranges of lists' reads being followed
    /// to the announcements that cover them.
    #[cfg(feature = "diagnostics")]
    follow: Follow,
}

static FEED: Mutex<Feed> = Mutex::new(Feed {
    heap: None,
    direct: 0,
    queued: Vec::new(),
    staging: Staging::with_max_idle("upload memory of the fed graphics heap", uploads_made, 2),
    cards_own: Vec::new(),
    #[cfg(feature = "diagnostics")]
    regions: Vec::new(),
    #[cfg(feature = "diagnostics")]
    model: None,
    #[cfg(feature = "diagnostics")]
    follow: Follow::new(),
});

/// The transient pool's title range `[from, to)` ([`transient_pool`]).
static TRANSIENT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The title's transient pool is `[range.0, range.1)` of title memory: the
/// check leaves it out ([`flipped`]).
pub fn transient_pool(range: (usize, usize)) {
    TRANSIENT[0].store(range.0 as u64, Ordering::Relaxed);
    TRANSIENT[1].store(range.1 as u64, Ordering::Relaxed);
}

/// `LARP_HEAP_CHECK=1` (diagnostics builds): the check of what went up
/// against title memory, at each flip and at each list's submission.
#[cfg(feature = "diagnostics")]
pub(crate) fn check_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_HEAP_CHECK").is_some_and(|v| v == "1"))
}

fn feed() -> std::sync::MutexGuard<'static, Feed> {
    FEED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Releases idle upload arenas of the feed and of its shards ([`shards`]),
/// dropping the D3D12 upload buffers outside every lock.
pub(crate) fn trim_uploads(finished: u64, now: u64) {
    let mut released = Vec::new();
    if let Ok(mut feed) = FEED.try_lock() {
        released.extend(feed.staging.trim(finished, now));
    }
    for shard in shards() {
        let shard_released = match shard.try_lock() {
            Ok(mut shard) => shard.staging.trim(finished, now),
            Err(_) => continue,
        };
        released.extend(shard_released);
    }
    let count = released.len();
    drop(released);
    if count != 0 {
        tracing::debug!(arenas = count, "fed graphics heap: released idle upload arenas");
    }
}

/// The heap's title range `[start, end)` once its card buffer is made (0, 0
/// before): asked with no lock. Set once, under the feed's lock.
static RANGE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether copies are queued (asked at every submission).
static QUEUED: AtomicBool = AtomicBool::new(false);

/// Since the last frame line: per [`Event`], copies queued and their bytes;
/// then ranges refused (in the card's own memory) and their bytes; ranges
/// dropped before the card buffer was made and their bytes; reads of title
/// memory that faulted and went through the kernel; microseconds the
/// feed's lock was held by announcements.
static COUNTS: [AtomicU64; 2 * EVENTS + 6] = [const { AtomicU64::new(0) }; 2 * EVENTS + 6];
const REFUSED: usize = 2 * EVENTS;
const DROPPED: usize = 2 * EVENTS + 2;
const FAULTED: usize = 2 * EVENTS + 4;
const HELD_US: usize = 2 * EVENTS + 5;

fn count(at: usize, n: u64) {
    COUNTS[at].fetch_add(n, Ordering::Relaxed);
}

/// Upload buffers made for the feed since the start: arenas, buffers of
/// their own; and their bytes.
static MADE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// [`Staging`]'s note of an upload buffer made.
fn uploads_made(arena: bool, bytes: u64) {
    let i = usize::from(!arena);
    MADE[i].fetch_add(1, Ordering::Relaxed);
    MADE[2 + i].fetch_add(bytes, Ordering::Relaxed);
}

/// Copies `len` bytes of title memory at `src` into `dst` (upload memory
/// of ours). The source lies in the heap's range, which the runtime's views
/// showed whole when the card buffer was made and which stays reserved for
/// the run, so it is read where it is; a fault all the same goes to the
/// kernel's read, and a range the kernel cannot read either is zeros.
fn take(src: usize, dst: *mut u8, len: usize) {
    if crate::safecopy::copy_known(src as *const u8, dst, len) {
        return;
    }
    count(FAULTED, 1);
    // SAFETY: `dst` is mapped upload memory of `len` bytes, a piece cut
    // for this range alone, written only by this thread.
    let into = unsafe { std::slice::from_raw_parts_mut(dst, len) };
    if !crate::host::read_title(src as *const u8, into) {
        into.fill(0);
    }
}

/// Whether a consecutive queued copy `(arena, offset, at, len)` from the same
/// staging arena buffer can be coalesced into the previous entry `(prev_arena,
/// prev_offset, prev_at, prev_len, prev_pieces)` without introducing any gap.
#[inline]
fn can_coalesce_span(
    prev_arena: Option<usize>,
    prev_offset: u64,
    prev_at: u64,
    prev_len: u64,
    prev_pieces: u32,
    arena: Option<usize>,
    offset: u64,
    at: u64,
    len: u64,
) -> Option<u64> {
    if arena.is_some()
        && prev_arena == arena
        && prev_offset.checked_add(prev_len) == Some(offset)
        && prev_at.checked_add(prev_len) == Some(at)
        && prev_pieces < u32::MAX
    {
        prev_len.checked_add(len)
    } else {
        None
    }
}

/// The most bytes between two copies that are filled to make them one
/// ([`gap_fillable`]).
const GAP_MOST: usize = 4096;

/// Maximum number of intervening output entries scanned when checking
/// whether a contiguous same-arena copy may commute past copies from other
/// shards without crossing an overlapping destination range.
const MAX_COALESCE_LOOKBACK: usize = 64;

/// Whether `[from, to)` meets none of `own` (sorted and apart).
#[inline]
fn disjoint(from: usize, to: usize, own: &[(usize, usize)]) -> bool {
    let i = own.partition_point(|&(_, b)| b <= from);
    own.get(i).is_none_or(|&(a, _)| a >= to)
}

/// The pad a copy of `len` bytes ending at title address `to` may add: the
/// cut's bytes past `len` ([`Staging::piece`]), taken from title memory too,
/// when they lie within the fed heap `[.., end)` and outside the ranges the
/// card alone writes `own`. Queued with the copy, they make its upload piece
/// and its destination both end on the piece's bound, so a copy that begins
/// there coalesces with it.
fn pad_fillable(len: u64, to: usize, end: usize, own: &[(usize, usize)]) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let pad = (Staging::piece(len) - len) as usize;
    if pad == 0 {
        return None;
    }
    let pad_end = to.checked_add(pad)?;
    (pad_end <= end && disjoint(to, pad_end, own)).then_some(pad)
}

/// The gap `[last, at)` before a copy of `piece_len` bytes at title address
/// `at` of the fed heap `[start, end)`: filled when it is at most
/// [`GAP_MOST`] bytes, inside the heap, outside the ranges the card alone
/// writes `own`, and only where filling it makes one copy of both neighbours:
/// the copy before it from a staging arena `last_arena`, and the copy after it
/// not a buffer of its own ([`Staging::from_arena`]). Its length must also be
/// the whole of its cut ([`Staging::piece`]): a shorter cut's pad would lie
/// over the next copy's destination, and the cut would be wasted.
fn gap_fillable(
    last_arena: Option<usize>,
    last: usize,
    at: usize,
    piece_len: u64,
    start: usize,
    end: usize,
    own: &[(usize, usize)],
) -> Option<usize> {
    if at <= last || last_arena.is_none() || !Staging::from_arena(piece_len) {
        return None;
    }
    let gap = at - last;
    (Staging::piece(gap as u64) == gap as u64
        && gap <= GAP_MOST
        && last >= start
        && at <= end
        && disjoint(last, at, own))
    .then_some(gap)
}

/// The gap before a copy, cut only where it can be one copy with both
/// neighbours: [`gap_fillable`]'s, and nothing when upload memory was made for
/// the copy after it (`made`). A cut from made is a new arena, or a buffer of
/// its own, never continuing the copy queued last ([`gap_continues`]); and
/// made spent on a gap that is then given back would be dropped here, under
/// the feed's lock, for nothing.
fn gap_to_cut(
    made: bool,
    last_arena: Option<usize>,
    last: usize,
    at: usize,
    piece_len: u64,
    start: usize,
    end: usize,
    own: &[(usize, usize)],
) -> Option<usize> {
    if made {
        return None;
    }
    gap_fillable(last_arena, last, at, piece_len, start, end, own)
}

/// Whether a gap piece of `gap_len` bytes, cut at `gap_offset` of
/// `gap_arena`, is one copy with the piece cut next at `offset` of `arena`:
/// from the same arena buffer, the gap's cut ending where the next begins.
/// The gap's length must be the whole of its cut (on the piece's bound): its
/// pad would lie over the next piece's destination.
fn gap_joins(gap_arena: Option<usize>, gap_offset: u64, gap_len: u64, arena: Option<usize>, offset: u64) -> bool {
    gap_arena.is_some() && gap_arena == arena && gap_offset.checked_add(gap_len) == Some(offset)
}

/// Whether a gap piece of `gap_len` bytes, cut at `gap_offset` of
/// `gap_arena`, continues the copy queued last (`last_arena`, `last_offset`,
/// `last_len`): from the same arena buffer, the gap's cut beginning where that
/// copy's ends. A gap that does not is no copy with it (a rollover, or a pad
/// of the last cut left unqueued): filling it would only add a copy.
fn gap_continues(
    last_arena: Option<usize>,
    last_offset: u64,
    last_len: u64,
    gap_arena: Option<usize>,
    gap_offset: u64,
) -> bool {
    gap_arena.is_some()
        && gap_arena == last_arena
        && last_offset.checked_add(last_len) == Some(gap_offset)
}

/// Coalesces arena-backed copies in `queued` (already in [`SEQ`] order) that
/// touch contiguously in both their upload arena buffer and card destination.
///
/// A copy `cur` may merge into an earlier copy `prev` from the same upload
/// buffer even when copies from other shards sit between them in [`SEQ`]
/// order, provided none of those intervening copies overlap `cur`'s card
/// destination `[cur.at, cur.at + cur.len)`. Moving `cur` ahead of disjoint
/// copies preserves exact byte-for-byte write ordering on the card.
fn coalesce_spans<T, K: Copy + Eq>(
    queued: &mut Vec<T>,
    mut key: impl FnMut(&T) -> Option<K>,
    mut span: impl FnMut(&T) -> (u64, u64, u64),
    mut extend: impl FnMut(&mut T, &T, u64),
) {
    if queued.len() < 2 {
        return;
    }
    let mut last_by_buf: Vec<(K, usize)> = Vec::with_capacity(16);
    let mut out_len = 0usize;
    for read_idx in 0..queued.len() {
        let cur_key = key(&queued[read_idx]);
        let (cur_off, cur_at, cur_len) = span(&queued[read_idx]);
        let cur_end = cur_at.saturating_add(cur_len);
        let mut merged = false;
        if let Some(k) = cur_key
            && let Some(&(_, prev_idx)) = last_by_buf.iter().find(|&&(bk, _)| bk == k)
            && out_len - 1 - prev_idx <= MAX_COALESCE_LOOKBACK
        {
            let (prev_off, prev_at, prev_len) = span(&queued[prev_idx]);
            if prev_off.checked_add(prev_len) == Some(cur_off)
                && prev_at.checked_add(prev_len) == Some(cur_at)
                && let Some(merged_len) = prev_len.checked_add(cur_len)
            {
                let disjoint_after = queued[prev_idx + 1..out_len].iter().all(|mid| {
                    let (_, mid_at, mid_len) = span(mid);
                    mid_at.saturating_add(mid_len) <= cur_at || cur_end <= mid_at
                });
                if disjoint_after {
                    let (head, tail) = queued.split_at_mut(read_idx);
                    extend(&mut head[prev_idx], &tail[0], merged_len);
                    merged = true;
                }
            }
        }
        if !merged {
            if out_len != read_idx {
                queued.swap(out_len, read_idx);
            }
            if let Some(k) = cur_key {
                if let Some(entry) = last_by_buf.iter_mut().find(|&&mut (bk, _)| bk == k) {
                    entry.1 = out_len;
                } else {
                    last_by_buf.push((k, out_len));
                }
            }
            out_len += 1;
        }
    }
    queued.truncate(out_len);
}

/// Coalesces contiguous same-arena [`Queued`] copies after merging shards in
/// [`SEQ`] order.
fn coalesce_queued(queued: &mut Vec<Queued>) {
    coalesce_spans(
        queued,
        |q| q.arena.map(|_| q.buffer.as_raw() as usize),
        |q| (q.offset, q.at, q.len),
        |prev, cur, merged_len| {
            prev.len = merged_len;
            prev.pieces = prev.pieces.saturating_add(cur.pieces);
        },
    );
}

/// Trims queued copies against `own` (the card's own ranges at submission
/// time: a flip since a copy was queued may have given the card ranges it
/// crosses), preserving order. Staging cuts for every entry in `queued` were
/// already marked taken by the caller before merging.
fn trim_queued_list(queued: &mut Vec<Queued>, start: usize, own: &[(usize, usize)]) {
    if own.is_empty() || queued.is_empty() {
        return;
    }
    let any_overlap = queued.iter().any(|q| {
        let from = start + q.at as usize;
        !disjoint(from, from + q.len as usize, own)
    });
    if !any_overlap {
        return;
    }
    let old = std::mem::take(queued);
    let mut kept = Vec::with_capacity(old.len());
    for q in old {
        let from = start + q.at as usize;
        let to = from + q.len as usize;
        if disjoint(from, to, own) {
            kept.push(q);
            continue;
        }
        let mut pieces = q.pieces;
        for (a, b) in copy_parts(q.at, q.len, start, own) {
            kept.push(Queued {
                seq: q.seq,
                buffer: q.buffer.clone(),
                offset: q.offset + (a as u64 - q.at),
                arena: q.arena,
                at: a as u64,
                len: (b - a) as u64,
                pieces: std::mem::take(&mut pieces),
            });
        }
    }
    *queued = kept;
}

impl Feed {
    /// Appends a queued copy, coalescing with the previous entry when both
    /// come from the same staging arena and touch contiguously in both upload
    /// offset and card-buffer destination.
    fn push_queued(&mut self, buffer: ID3D12Resource, offset: u64, arena: Option<usize>, at: u64, len: u64) {
        // A merge keeps `prev`'s place in the order ([`SEQ`]), so only when
        // no copy (of the feed or of a shard) was numbered since it.
        if let Some(prev) = self.queued.last_mut()
            && prev.seq + 1 == SEQ.load(Ordering::Relaxed)
            && prev.buffer == buffer
            && let Some(merged_len) =
                can_coalesce_span(prev.arena, prev.offset, prev.at, prev.len, prev.pieces, arena, offset, at, len)
        {
            prev.len = merged_len;
            prev.pieces += 1;
            return;
        }
        let was_empty = self.queued.is_empty();
        self.queued.push(Queued { seq: next_seq(), buffer, offset, arena, at, len, pieces: 1 });
        if was_empty {
            QUEUED.store(true, Ordering::Release);
        }
    }

    /// Title bytes `[from, to)` of the heap `[start, end)` into upload memory,
    /// and their copy queued, in this one section of the feed's lock. The
    /// cut's pad, and the gap before it, are filled where that only coalesces
    /// copies ([`pad_fillable`], [`gap_fillable`], [`gap_joins`]).
    /// `made`: upload memory made for this range's [`Want`] with the lock let
    /// go, taken first; what of it is not used stays there for the caller to
    /// drop with the lock let go. `Err`: the range needs upload memory not yet
    /// made, and nothing was taken or queued.
    ///
    /// `defer`: where given, the bytes are not taken here but left for the
    /// caller to take with the lock let go ([`Pending::take`]), one writer
    /// counted in the queue's generation until then ([`WRITING`]); the
    /// submission that takes the copy waits for it ([`writers_done`]).
    fn queue(
        &mut self,
        start: usize,
        end: usize,
        from: usize,
        to: usize,
        made: &mut Option<Made>,
        mut defer: Option<&mut Vec<Pending>>,
    ) -> Result<(), Want> {
        if self.direct != 0 {
            let base = Direct(self.direct as *mut u8);
            #[cfg(feature = "diagnostics")]
            if let Some(model) = &mut self.model {
                let beside = &mut model[from - start..to - start];
                take(from, beside.as_mut_ptr(), to - from);
                // SAFETY: `base` maps `[0, end - start)` of the card buffer, apart from `model`.
                unsafe { std::ptr::copy_nonoverlapping(beside.as_ptr(), base.0.add(from - start), to - from) };
                store_fence();
                DIRECT_RANGES.fetch_add(1, Ordering::Relaxed);
                DIRECT_BYTES.fetch_add((to - from) as u64, Ordering::Relaxed);
                return Ok(());
            }
            write_direct(base, start, from, to);
            DIRECT_RANGES.fetch_add(1, Ordering::Relaxed);
            DIRECT_BYTES.fetch_add((to - from) as u64, Ordering::Relaxed);
            return Ok(());
        }
        let len = (to - from) as u64;
        // The gap before this copy is cut first, so that its upload and its
        // destination both continue the copy queued before it: kept only if
        // the announced piece's cut then joins it ([`gap_joins`]) and it
        // continues that copy ([`gap_continues`]).
        let mut gap: Option<(usize, Piece)> = None;
        if let Some(last) = self.queued.last() {
            let last_end = start + last.at as usize + last.len as usize;
            if let Some(gap_len) =
                gap_to_cut(made.is_some(), last.arena, last_end, from, len, start, end, &self.cards_own)
            {
                gap = Some((last_end, self.staging.cut_from(gap_len as u64, made)?));
            }
        }
        let piece = match self.staging.cut_from(len, made) {
            Ok(piece) => piece,
            Err(want) => {
                // The gap's cut was not queued: given back (it is cut again
                // when the announced range is retried).
                if let Some((_, gap)) = gap {
                    self.staging.taken(gap.arena, 0);
                }
                return Err(want);
            }
        };
        let Piece { buffer, offset, data, arena } = piece;
        if let Some((last_end, gap)) = gap {
            let continues = self
                .queued
                .last()
                .is_some_and(|last| gap_continues(last.arena, last.offset, last.len, gap.arena, gap.offset));
            if continues && gap_joins(gap.arena, gap.offset, (from - last_end) as u64, arena, offset) {
                self.queue_piece(
                    start,
                    last_end,
                    from,
                    None,
                    gap.buffer,
                    gap.offset,
                    gap.data,
                    gap.arena,
                    defer.as_deref_mut(),
                );
            } else {
                // Not one copy with both neighbours: the cut is given back,
                // nothing of it queued.
                self.staging.taken(gap.arena, 0);
            }
        }
        // The cut's pad, filled with the title's bytes there when it may be
        // (it makes the copy after it coalesce).
        let pad = if arena.is_some() { pad_fillable(len, to, end, &self.cards_own) } else { None };
        self.queue_piece(start, from, to, pad, buffer, offset, data, arena, defer);
        Ok(())
    }

    /// Title bytes `[from, to)` taken into `data` (a cut at `offset` of
    /// `arena`, whose copy goes to heap offset `from - start`), and their copy
    /// queued; `pad` bytes after `to` too, from the cut's pad, when given.
    #[allow(clippy::too_many_arguments)]
    fn queue_piece(
        &mut self,
        start: usize,
        from: usize,
        to: usize,
        pad: Option<usize>,
        buffer: ID3D12Resource,
        offset: u64,
        data: *mut u8,
        arena: Option<usize>,
        defer: Option<&mut Vec<Pending>>,
    ) {
        let len = to - from;
        let queued = (len + pad.unwrap_or(0)) as u64;
        // With the check: taken into the model, and from there into the
        // upload memory (write-combined: not read back).
        #[cfg(feature = "diagnostics")]
        if let Some(model) = &mut self.model {
            let beside = &mut model[from - start..from - start + queued as usize];
            take(from, beside.as_mut_ptr(), len);
            if let Some(pad) = pad {
                take(to, unsafe { beside.as_mut_ptr().add(len) }, pad);
            }
            // SAFETY: `data` is mapped upload memory of the cut's bytes,
            // `queued` at most (`pad` is the cut's pad), apart from the model.
            unsafe { std::ptr::copy_nonoverlapping(beside.as_ptr(), data, queued as usize) };
            self.push_queued(buffer, offset, arena, (from - start) as u64, queued);
            return;
        }
        match defer {
            Some(pending) if outside_lock() => {
                let generation = GENERATION.load(Ordering::Relaxed) & 1;
                WRITING[generation].fetch_add(1, Ordering::AcqRel);
                pending.push(Pending {
                    src: from,
                    dst: data,
                    len,
                    pad: pad.unwrap_or(0),
                    writer: &WRITING[generation],
                });
            }
            _ => {
                take(from, data, len);
                if let Some(pad) = pad {
                    // SAFETY: the cut holds `Staging::piece(len)` bytes, and `pad` is
                    // what lies of it past `len`.
                    take(to, unsafe { data.add(len) }, pad);
                }
            }
        }
        self.push_queued(buffer, offset, arena, (from - start) as u64, queued);
    }
}

/// The order of every copy queued, across the feed and its shards.
static SEQ: AtomicU64 = AtomicU64::new(0);

fn next_seq() -> u64 {
    SEQ.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Shards. Each title thread announces through one shard of its own choosing
// (round robin at its first announcement): a lock, upload memory and a queue
// of its own, so ~14 title job threads announcing thousands of ranges a
// frame do not all take one lock (xperf, larp 1.3.1 on an 18-core Xeon:
// 23,000-33,000 stacks a second waiting in `written`'s lock, half of the
// time inside `written` spent spinning in it). Copies carry a number from
// one counter ([`SEQ`]); a submission takes every shard's queue with all
// shards held and sends the copies in that number's order, so a later copy
// of the same bytes still lands later. The heap's range and the card's own
// ranges are read without the feed's lock ([`RANGE`], [`CARDS_OWN`]).
// Shards made (8, the count every A/B on #2837 ran with).
const SHARDS_MADE: usize = 8;
// ---------------------------------------------------------------------------

struct Shard {
    staging: Staging,
    queued: Vec<Queued>,
    /// [`COUNTS`] of this shard's announcements, counted under its lock
    /// (one shared array took two contended atomic adds a range) and taken
    /// into the frame line ([`line`]).
    counts: [u64; 2 * EVENTS + 6],
}

impl Shard {
    /// Appends a queued copy to this shard, coalescing immediately with the
    /// previous entry when no other shard numbered a copy in between and both
    /// come from the same staging arena touching contiguously in upload offset
    /// and card destination.
    fn push_queued(&mut self, buffer: ID3D12Resource, offset: u64, arena: Option<usize>, at: u64, len: u64) {
        if let Some(prev) = self.queued.last_mut()
            && prev.seq + 1 == SEQ.load(Ordering::Relaxed)
            && prev.buffer == buffer
            && let Some(merged_len) =
                can_coalesce_span(prev.arena, prev.offset, prev.at, prev.len, prev.pieces, arena, offset, at, len)
        {
            prev.len = merged_len;
            prev.pieces += 1;
            return;
        }
        self.queued.push(Queued { seq: next_seq(), buffer, offset, arena, at, len, pieces: 1 });
    }
}

/// Writers of a shard still taking bytes, by the parity of their generation
/// ([`WRITING`] per shard, a cache line each: one shared pair took two
/// contended atomic operations a range from every title thread).
#[repr(align(128))]
struct ShardWriting([std::sync::atomic::AtomicUsize; 2]);

static SHARD_WRITING: [ShardWriting; MAX_SHARDS] =
    [const { ShardWriting([const { std::sync::atomic::AtomicUsize::new(0) }; 2]) }; MAX_SHARDS];
const MAX_SHARDS: usize = 32;

/// Whether [`CARDS_OWN`] holds any range: when not (the usual case), an
/// announcement does not take its lock (a read lock and an `Arc` clone a
/// range, four contended atomic operations, xperf 12/07).
static CARDS_OWN_ANY: AtomicBool = AtomicBool::new(false);

fn shards() -> &'static [Mutex<Shard>] {
    static SHARDS: OnceLock<Box<[Mutex<Shard>]>> = OnceLock::new();
    SHARDS.get_or_init(|| {
        let n = SHARDS_MADE.min(MAX_SHARDS);
        tracing::info!(shards = n, "the fed graphics heap: announcements through shards of their own");
        (0..n)
            .map(|_| {
                Mutex::new(Shard {
                    staging: Staging::with_max_idle("upload memory of the fed graphics heap", uploads_made, 1),
                    queued: Vec::new(),
                    counts: [0; 2 * EVENTS + 6],
                })
            })
            .collect()
    })
}

/// This thread's shard, and its index.
fn my_shard(shards: &'static [Mutex<Shard>]) -> (usize, &'static Mutex<Shard>) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    thread_local! {
        static MINE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    }
    let i = MINE.with(|m| {
        if m.get() == usize::MAX {
            m.set(NEXT.fetch_add(1, Ordering::Relaxed));
        }
        m.get()
    });
    let i = i % shards.len();
    (i, &shards[i])
}

/// The card's own ranges as last told ([`cards_own`]), read without the feed's lock.
static CARDS_OWN: std::sync::RwLock<Option<Arc<Vec<(usize, usize)>>>> = std::sync::RwLock::new(None);

/// Moved each time [`CARDS_OWN`] changes (after it is written): an
/// announcement keeps the ranges per thread ([`cards_own_mine`]) and reads
/// only this, written once a change, where the read lock and the `Arc`
/// clone and drop were contended atomic operations at every announcement
/// (a fifth of a core at a heavy spot, xperf 12/07 larp-r4-720p).
static CARDS_OWN_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `f` given [`CARDS_OWN`] as this thread last took it, refreshed when
/// [`CARDS_OWN_GEN`] has moved (not cloned: its count is shared too).
fn cards_own_mine<R>(f: impl FnOnce(Option<&[(usize, usize)]>) -> R) -> R {
    thread_local! {
        static MINE: std::cell::RefCell<(u64, Option<Arc<Vec<(usize, usize)>>>)> = const { std::cell::RefCell::new((0, None)) };
    }
    let generation = CARDS_OWN_GEN.load(Ordering::Acquire);
    MINE.with(|m| {
        let mut m = m.borrow_mut();
        if m.0 != generation {
            // Taken after the generation was read: no older than it (a newer
            // one is taken again at the next announcement).
            m.1 = CARDS_OWN.read().unwrap_or_else(|e| e.into_inner()).clone();
            m.0 = generation;
        }
        f(m.1.as_deref().map(Vec::as_slice))
    })
}

/// Calls `f` with the current card-owned ranges slice (`&[]` on the common
/// fast path where [`CARDS_OWN_ANY`] is false, or the thread-local cached
/// slice via [`cards_own_mine`] otherwise).
#[inline]
fn with_cards_own<R>(f: impl FnOnce(&[(usize, usize)]) -> R) -> R {
    if CARDS_OWN_ANY.load(Ordering::Acquire) {
        cards_own_mine(|own| f(own.unwrap_or(&[])))
    } else {
        f(&[])
    }
}

/// [`written`] through this thread's shard, the heap made: false when the
/// shards are off (the caller goes the feed's way).
fn written_sharded(address: usize, end: usize, len: usize, event: Event) -> bool {
    let shards = shards();
    if shards.is_empty() {
        return false;
    }
    #[cfg(feature = "diagnostics")]
    if check_on() {
        return false;
    }
    let (start, stop) = (RANGE[0].load(Ordering::Acquire) as usize, RANGE[1].load(Ordering::Acquire) as usize);
    if stop == 0 {
        return false;
    }
    let (from, to) = (address.max(start), end.min(stop));
    if from >= to {
        return true;
    }
    // The usual case, no card's own range met: one piece, nothing allocated.
    let split = if CARDS_OWN_ANY.load(Ordering::Acquire) {
        cards_own_mine(|own| {
            let own = own?;
            let i = own.partition_point(|&(_, b)| b <= from);
            own.get(i).is_some_and(|&(a, _)| a < to).then(|| outside(from, to, own).into_iter().collect::<Vec<_>>())
        })
    } else {
        None
    };
    let single = [(from, to)];
    let pieces: &[(usize, usize)] = split.as_deref().unwrap_or(&single);
    let kept: usize = pieces.iter().map(|&(a, b)| b - a).sum();
    if kept < to - from {
        count(REFUSED, 1);
        count(REFUSED + 1, (to - from - kept) as u64);
    }
    let (index, shard) = my_shard(shards);
    let writing = &SHARD_WRITING[index].0;
    let mut made: Option<Made> = None;
    let mut pending: [Option<Pending>; 8] = [const { None }; 8];
    let mut i = 0;
    while i < pieces.len() {
        let mut want = None;
        let mut n = 0;
        with_cards_own(|own| {
            let mut s = shard.lock().unwrap_or_else(|e| e.into_inner());
            while i < pieces.len() && n + 2 <= pending.len() {
                let (a, b) = pieces[i];
                let piece_len = (b - a) as u64;
                let mut gap: Option<(usize, Piece)> = None;
                let last_info = s.queued.last().map(|last| {
                    (last.arena, start + last.at as usize + last.len as usize, last.offset, last.len)
                });
                if let Some((last_arena, last_end, _, _)) = last_info
                    && let Some(gap_len) =
                        gap_to_cut(made.is_some(), last_arena, last_end, a, piece_len, start, stop, own)
                {
                    match s.staging.cut_from(gap_len as u64, &mut made) {
                        Ok(g) => gap = Some((last_end, g)),
                        Err(w) => {
                            want = Some(w);
                            break;
                        }
                    }
                }
                let piece = match s.staging.cut_from(piece_len, &mut made) {
                    Ok(piece) => piece,
                    Err(w) => {
                        if let Some((_, g)) = gap {
                            s.staging.taken(g.arena, 0);
                        }
                        want = Some(w);
                        break;
                    }
                };
                let generation = GENERATION.load(Ordering::Relaxed) & 1;
                if let Some((last_end, g)) = gap {
                    let continues = last_info.is_some_and(|(la, _, lo, ll)| {
                        gap_continues(la, lo, ll, g.arena, g.offset)
                    });
                    let gap_len = a - last_end;
                    if continues && gap_joins(g.arena, g.offset, gap_len as u64, piece.arena, piece.offset) {
                        writing[generation].fetch_add(1, Ordering::AcqRel);
                        s.push_queued(g.buffer, g.offset, g.arena, (last_end - start) as u64, gap_len as u64);
                        pending[n] = Some(Pending {
                            src: last_end,
                            dst: g.data,
                            len: gap_len,
                            pad: 0,
                            writer: &writing[generation],
                        });
                        n += 1;
                    } else {
                        s.staging.taken(g.arena, 0);
                    }
                }
                let pad = if piece.arena.is_some() { pad_fillable(piece_len, b, stop, own) } else { None };
                let queued_len = piece_len + pad.unwrap_or(0) as u64;
                writing[generation].fetch_add(1, Ordering::AcqRel);
                s.push_queued(piece.buffer, piece.offset, piece.arena, (a - start) as u64, queued_len);
                pending[n] = Some(Pending {
                    src: a,
                    dst: piece.data,
                    len: b - a,
                    pad: pad.unwrap_or(0),
                    writer: &writing[generation],
                });
                n += 1;
                i += 1;
                s.counts[2 * event as usize] += 1;
                s.counts[2 * event as usize + 1] += piece_len;
            }
            // Set under the shard's lock: a submission clears it before it
            // takes the shards' queues with their locks, so one seen set
            // here is not stale (and a line set already is not written).
            if n > 0 && !QUEUED.load(Ordering::Relaxed) {
                QUEUED.store(true, Ordering::Release);
            }
        });
        for p in pending.iter_mut().take(n) {
            if let Some(p) = p.take() {
                p.take();
            }
        }
        drop(made.take());
        if let Some(w) = want {
            match w.make() {
                Some(m) => made = Some(m),
                None => {
                    no_upload_memory();
                    return true;
                }
            }
        }
    }
    let _ = len;
    true
}

/// Every shard's queue, taken for submission `number` with all shards held,
/// the generation moved on under the same holds. Returns `(generation, queues)`
/// so the caller can release the feed's lock before sorting, trimming, and
/// coalescing.
fn take_all_shards(number: u64) -> (usize, Vec<Vec<Queued>>) {
    let shards = shards();
    let mut held: Vec<std::sync::MutexGuard<'static, Shard>> =
        shards.iter().map(|m| m.lock().unwrap_or_else(|e| e.into_inner())).collect();
    let generation = next_generation();
    let mut queues = Vec::with_capacity(held.len());
    for s in held.iter_mut() {
        let q = std::mem::take(&mut s.queued);
        for x in &q {
            s.staging.taken_many(x.arena, x.pieces, number);
        }
        queues.push(q);
    }
    drop(held);
    (generation, queues)
}

/// The feed's queue (`into`) with the shards' queues merged in, in [`SEQ`]
/// order: the order the copies were numbered in, whichever queue holds them,
/// so a later copy of the same bytes lands later on the card. Each queue is
/// in that order already (numbered and pushed under its own lock), so a
/// k-way merge over the non-empty queues moves each element exactly once
/// without `O(N log N)` swaps.
fn merge_in_seq<T>(into: &mut Vec<T>, queues: impl IntoIterator<Item = Vec<T>>, seq: impl Fn(&T) -> u64) {
    let mut non_empty: Vec<Vec<T>> = Vec::with_capacity(9);
    let mut total = into.len();
    if !into.is_empty() {
        non_empty.push(std::mem::take(into));
    }
    for q in queues {
        if !q.is_empty() {
            total += q.len();
            non_empty.push(q);
        }
    }
    if non_empty.is_empty() {
        return;
    }
    if non_empty.len() == 1 {
        *into = non_empty.pop().unwrap();
        return;
    }
    // Each input queue is already strictly ascending in `seq`.
    let mut streams: Vec<(u64, T, std::vec::IntoIter<T>)> = Vec::with_capacity(non_empty.len());
    for q in non_empty {
        let mut it = q.into_iter();
        if let Some(first) = it.next() {
            streams.push((seq(&first), first, it));
        }
    }
    let mut out = Vec::with_capacity(total);
    while streams.len() > 1 {
        let mut best = 0usize;
        let mut best_seq = streams[0].0;
        for i in 1..streams.len() {
            let s = streams[i].0;
            if s < best_seq {
                best_seq = s;
                best = i;
            }
        }
        let next = streams[best].2.next();
        if let Some(nxt) = next {
            let nxt_seq = seq(&nxt);
            let item = std::mem::replace(&mut streams[best].1, nxt);
            streams[best].0 = nxt_seq;
            out.push(item);
        } else {
            let (_, item, _) = streams.swap_remove(best);
            out.push(item);
        }
    }
    if let Some((_, last, rest)) = streams.pop() {
        out.push(last);
        out.extend(rest);
    }
    *into = out;
}

/// A range queued under the feed's lock whose bytes are taken with it let
/// go: all title threads announce ranges, and taking the bytes of each in
/// one section of one lock made them wait on one another (xperf, larp 1.3.1
/// on an 18-core Xeon: ~14 title job threads at 2,000-4,300 switches a
/// second each, blocked in this lock).
struct Pending {
    src: usize,
    dst: *mut u8,
    len: usize,
    /// Optional staging cut pad bytes immediately following `src + len` / `dst + len`.
    pad: usize,
    /// The writers' count (feed's or shard's, of its generation) it is counted in.
    writer: &'static std::sync::atomic::AtomicUsize,
}

impl Pending {
    /// The bytes as they are now into the piece cut for them; the writer
    /// counted for it let go.
    fn take(self) {
        take(self.src, self.dst, self.len);
        if self.pad != 0 {
            // SAFETY: the cut holds `Staging::piece(len)` bytes, and `pad` is
            // what lies of it past `len`.
            take(self.src + self.len, unsafe { self.dst.add(self.len) }, self.pad);
        }
        self.writer.fetch_sub(1, Ordering::Release);
    }
}

/// The bytes of an announcement are taken with the feed's lock let go.
const fn outside_lock() -> bool {
    true
}

/// The queue's generation: moved on, under the feed's lock, by each
/// submission that takes the queue. A writer counted in a generation
/// belongs to the copies of that queue.
static GENERATION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Writers still taking bytes, by the parity of their generation.
static WRITING: [std::sync::atomic::AtomicUsize; 2] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

/// Called under the feed's lock by a submission taking the queue: the
/// generation moves on; returns the one taken, to wait for.
fn next_generation() -> usize {
    GENERATION.fetch_add(1, Ordering::Relaxed) & 1
}

/// With the feed's lock let go: waits until every writer of `generation`
/// has taken its bytes (a memcpy each, under a microsecond to a few), so
/// that no copy goes to the card from upload memory still being written.
fn writers_done(generation: usize) {
    let mut spins = 0u32;
    let busy = || {
        WRITING[generation].load(Ordering::Acquire) != 0
            || SHARD_WRITING.iter().any(|w| w.0[generation].load(Ordering::Acquire) != 0)
    };
    while busy() {
        spins += 1;
        if spins < 64 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
}

/// No upload memory could be made for a range of the heap: it did not go
/// up (said once).
fn no_upload_memory() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| tracing::warn!("the fed graphics heap: no upload memory; a range did not go up (said once)"));
}

/// The fed heap `shadow` (`Shadow::fed`) is made: it is registered, and its
/// whole range goes up from title memory, under the feed's lock (an
/// announcement is then either before it, and inside it, or after it, and
/// queued). Its upload memory is made first with no lock held
/// ([`Feed`]); the lock is then taken again, and if another fill came first
/// what was made is dropped with the lock let go. False if no upload memory
/// could be had for it (the heap is then not fed), or if another fill came
/// first.
pub(crate) fn fill(shadow: &Arc<Shadow>) -> bool {
    let (start, len) = shadow.span();
    let (start, end) = (start as usize, (start + len) as usize);
    let mut made: Option<Made> = None;
    let direct = shadow.fed_mapping().and_then(Direct::new);
    loop {
        let mut feed = feed();
        if feed.heap.is_some() {
            drop(feed);
            drop(made);
            return false;
        }
        #[cfg(feature = "diagnostics")]
        if check_on() {
            feed.model = Some(vec![0; end - start]);
        }
        feed.direct = direct.map_or(0, |d| d.0 as usize);
        if let Err(want) = feed.queue(start, end, start, end, &mut made, None) {
            feed.direct = 0;
            #[cfg(feature = "diagnostics")]
            {
                feed.model = None;
            }
            drop(feed);
            drop(made.take());
            match want.make() {
                Some(m) => {
                    made = Some(m);
                    continue;
                }
                None => {
                    no_upload_memory();
                    return false;
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        if check_on() {
            tracing::debug!(
                "the fed graphics heap's check (LARP_HEAP_CHECK=1): title memory against what went up, at each flip and at \
                 each list's submission over the ranges its binds read"
            );
        }
        feed.heap = Some(Heap { start, end, shadow: shadow.clone() });
        // (Before the range: a caller that finds the range finds the copy and direct mapping.)
        let _ = FED.set(shadow.clone());
        if let Some(base) = direct {
            let _ = DIRECT.set(base);
        }
        RANGE[0].store(start as u64, Ordering::Release);
        RANGE[1].store(end as u64, Ordering::Release);
        drop(feed);
        drop(made);
        tracing::info!(
            "the title's graphics heap {start:#x}+{len:#x}: one buffer in the card's memory, fed from title memory at the \
             title's announcements {}; nothing compared, nothing fetched back, no guards",
            if direct.is_some() {
                "written straight into it under 256 stripe locks (LARP_HEAP_DIRECT=1, GPU_UPLOAD), with no copies"
            } else {
                "through the copy queue"
            }
        );
        return true;
    }
}

/// The fed heap, if it holds title memory `[start, start + len)`: another
/// title buffer inside the heap's shares its copy. Lock-free via [`FED`] and
/// [`RANGE`] (set once in [`fill`] before [`RANGE`] is published).
pub(crate) fn holding(start: u64, len: u64) -> Option<Arc<Shadow>> {
    holds(start, len).then(|| FED.get().cloned()).flatten()
}

/// Whether title memory `[at, at + len)` lies in the fed heap (two loads).
pub(crate) fn holds(at: u64, len: u64) -> bool {
    let end = RANGE[1].load(Ordering::Acquire);
    end != 0 && at >= RANGE[0].load(Ordering::Acquire) && at.saturating_add(len) <= end
}

/// The fed heap's copy once its card buffer is made, with no lock: it is
/// made once and never let go (the feed holds it for the run), so what
/// is made on its buffer or answers with it needs no count of its own.
static FED: OnceLock<Arc<Shadow>> = OnceLock::new();

/// [`FED`], if title memory `[at, at + len)` lies in the fed heap.
pub(crate) fn copy_holding(at: u64, len: u64) -> Option<&'static Arc<Shadow>> {
    if !holds(at, len) {
        return None;
    }
    FED.get()
}

/// The card buffer, with the title range it is of (start, bytes), once it
/// is made. Lock-free: `fill` initializes [`FED`] and `RANGE[0]` before
/// releasing `RANGE[1]`.
pub(crate) fn card_buffer() -> Option<(ID3D12Resource, u64, u64)> {
    let end = RANGE[1].load(Ordering::Acquire);
    if end == 0 {
        return None;
    }
    let start = RANGE[0].load(Ordering::Acquire);
    let fed = FED.get()?;
    Some((fed.buffer.clone(), start, end - start))
}

const OUTSIDE_INLINE: usize = 4;

/// Stack-first storage for the disjoint pieces returned by [`outside`].
/// `cards_own` holds only frame heaps 4 and 5 (typically 2–4 ranges), so
/// announcements never heap-allocate under `FEED`.
struct OutsidePieces {
    inline: [(usize, usize); OUTSIDE_INLINE],
    inline_len: usize,
    spilled: Vec<(usize, usize)>,
}

impl OutsidePieces {
    #[inline]
    fn new() -> Self {
        Self { inline: [(0, 0); OUTSIDE_INLINE], inline_len: 0, spilled: Vec::new() }
    }

    #[inline]
    fn push(&mut self, piece: (usize, usize)) {
        if self.inline_len < OUTSIDE_INLINE {
            self.inline[self.inline_len] = piece;
            self.inline_len += 1;
        } else {
            self.spilled.push(piece);
        }
    }

    #[cfg(any(feature = "diagnostics", test))]
    fn iter(&self) -> impl Iterator<Item = &(usize, usize)> {
        self.inline[..self.inline_len].iter().chain(self.spilled.iter())
    }
}

struct OutsideIntoIter {
    inline: [(usize, usize); OUTSIDE_INLINE],
    inline_idx: usize,
    inline_len: usize,
    spilled: std::vec::IntoIter<(usize, usize)>,
}

impl Iterator for OutsideIntoIter {
    type Item = (usize, usize);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.inline_idx < self.inline_len {
            let item = self.inline[self.inline_idx];
            self.inline_idx += 1;
            Some(item)
        } else {
            self.spilled.next()
        }
    }
}

impl IntoIterator for OutsidePieces {
    type Item = (usize, usize);
    type IntoIter = OutsideIntoIter;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        OutsideIntoIter {
            inline: self.inline,
            inline_idx: 0,
            inline_len: self.inline_len,
            spilled: self.spilled.into_iter(),
        }
    }
}

/// `[from, to)` without the ranges in `skip` (sorted and apart), in order.
fn outside(from: usize, to: usize, skip: &[(usize, usize)]) -> OutsidePieces {
    let mut out = OutsidePieces::new();
    if from >= to {
        return out;
    }
    if skip.is_empty() || to <= skip[0].0 || from >= skip[skip.len() - 1].1 {
        out.push((from, to));
        return out;
    }
    let mut at = from;
    for &(a, b) in skip {
        if b <= at {
            continue;
        }
        if a >= to {
            break;
        }
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
        if at >= to {
            break;
        }
    }
    if at < to {
        out.push((at, to));
    }
    out
}

/// The parts of a queued copy at heap offset `at` of `len` bytes outside the
/// card's own ranges `own` (title addresses, `start` the heap's), as heap
/// offsets in order ([`outside`]): what of it is still sent.
fn copy_parts(at: u64, len: u64, start: usize, own: &[(usize, usize)]) -> OutsidePieces {
    let from = start + at as usize;
    let mut parts = OutsidePieces::new();
    for (a, b) in outside(from, from + len as usize, own) {
        parts.push((a - start, b - start));
    }
    parts
}

/// These bytes of title memory, `[address, address + len)`, are final now
/// (`event`: what the title's announcement was). Cut to the heap's range:
/// their copy into the card buffer is queued, with the bytes as they are
/// now, ahead of the next host submission; what lies in the card's own
/// ranges ([`cards_own`]) is refused (counted). Before the card buffer is
/// made they are dropped (counted): its first fill carries them. Called
/// from any title thread.
///
/// Where a range needs upload memory not yet made, the feed's lock is let
/// go while it is made ([`Feed`]) and the announcement goes on from that
/// range with the lock taken again, the ranges worked out again with the
/// card's own ranges as they are then. Each range's bytes are taken and
/// its copy queued in one section of the lock, so a later copy of the same
/// bytes holds later bytes.
pub fn written(address: usize, len: usize, event: Event) {
    if len == 0 || !on() {
        return;
    }
    let end = address.saturating_add(len);
    // Outside the heap, once its range is known: no lock.
    let (start, stop) = (RANGE[0].load(Ordering::Acquire) as usize, RANGE[1].load(Ordering::Acquire) as usize);
    if stop != 0 && (address >= stop || end <= start) {
        return;
    }
    if stop != 0 && written_direct(address, end, event) {
        return;
    }
    if written_sharded(address, end, len, event) {
        return;
    }
    // Where the bytes not yet queued begin, and upload memory made for the
    // range there.
    let mut at = address;
    let mut made: Option<Made> = None;
    // Whether this announcement is counted among those refused in part.
    let mut refused = false;
    // Ranges queued whose bytes are taken with the lock let go.
    let mut pending: Vec<Pending> = Vec::new();
    loop {
        let mut feed = feed();
        let held = std::time::Instant::now();
        let Some(heap) = &feed.heap else {
            drop(feed);
            drop(made);
            count(DROPPED, 1);
            count(DROPPED + 1, len as u64);
            return;
        };
        let heap_end = heap.end;
        let (start, from, to) = (heap.start, at.max(heap.start), end.min(heap_end));
        // The range that wants upload memory, and where it begins.
        let mut wanted: Option<(Want, usize)> = None;
        if from < to {
            let pieces = outside(from, to, &feed.cards_own);
            let mut kept = 0;
            for (a, b) in pieces {
                match feed.queue(start, heap_end, a, b, &mut made, Some(&mut pending)) {
                    Ok(()) => {
                        kept += b - a;
                        count(2 * event as usize, 1);
                        count(2 * event as usize + 1, (b - a) as u64);
                        // With the check: the differing runs this covers are stated.
                        #[cfg(feature = "diagnostics")]
                        if let Feed { follow, model: Some(model), .. } = &mut *feed {
                            follow.stated(a, b, event, model, start);
                        }
                    }
                    Err(want) => {
                        wanted = Some((want, a));
                        break;
                    }
                }
            }
            // The card's own bytes passed over in this section.
            let passed = wanted.as_ref().map_or(to, |w| w.1) - from;
            if kept < passed {
                if !refused {
                    count(REFUSED, 1);
                    refused = true;
                }
                count(REFUSED + 1, (passed - kept) as u64);
            }
        }
        drop(feed);
        count(HELD_US, held.elapsed().as_micros() as u64);
        for p in pending.drain(..) {
            p.take();
        }
        // Made for a range that came out otherwise: dropped unlocked.
        drop(made.take());
        let Some((want, a)) = wanted else { return };
        match want.make() {
            Some(m) => made = Some(m),
            None => {
                no_upload_memory();
                return;
            }
        }
        at = a;
    }
}

/// The fed heap's card buffer mapped for the CPU (write-combined card memory:
/// `D3D12_HEAP_TYPE_GPU_UPLOAD`), mapped for the run. Written by announcements
/// holding the stripe locks of their range ([`STRIPE_LOCKS`]), or by the first
/// fill under the feed's lock; never read.
#[derive(Clone, Copy)]
struct Direct(*mut u8);

// SAFETY: the mapping lives for the run (the fed heap is never let go) and
// each of its bytes is written by one thread at a time (its stripe's lock).
unsafe impl Send for Direct {}
// SAFETY: concurrent threads access disjoint stripes under `STRIPE_LOCKS`.
unsafe impl Sync for Direct {}

impl Direct {
    fn new(base: *mut u8) -> Option<Direct> {
        (!base.is_null()).then_some(Direct(base))
    }
}

/// Writes to write-combined memory before this leave the CPU's buffers
/// before any store after it.
#[inline]
fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE is part of x86-64.
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
    #[cfg(not(target_arch = "x86_64"))]
    std::sync::atomic::fence(Ordering::SeqCst);
}

/// Title bytes `[from, to)` of the heap that begins at `start` into the
/// mapped card buffer at `base`, then a store fence.
#[inline]
fn write_direct(base: Direct, start: usize, from: usize, to: usize) {
    // SAFETY: `[from - start, to - start)` lies in the mapped buffer, which
    // spans the heap's range.
    take(from, unsafe { base.0.add(from - start) }, to - from);
    store_fence();
}

/// The mapped card buffer, once [`fill`] has written the whole heap into it
/// (set before [`RANGE`]), where the fed heap lies in card memory the CPU maps.
static DIRECT: OnceLock<Direct> = OnceLock::new();

/// Direct-write telemetry since the last frame line: ranges and bytes.
static DIRECT_RANGES: AtomicU64 = AtomicU64::new(0);
static DIRECT_BYTES: AtomicU64 = AtomicU64::new(0);

/// The heap's title range in stripes of `1 << STRIPE_SHIFT` bytes (4 KiB),
/// each protected by `STRIPE_LOCKS[stripe % STRIPES]`.
const STRIPE_SHIFT: u32 = 12;
const STRIPES: usize = 256;

/// 256 per-stripe locks so ~14 title job threads announcing 10,000+ ranges a
/// frame write into `GPU_UPLOAD` card memory in parallel without contending on
/// `FEED` (upstream `93e3508f75`).
static STRIPE_LOCKS: [Mutex<()>; STRIPES] = [const { Mutex::new(()) }; STRIPES];

/// The card's own ranges as [`written_direct`] reads them: written only with
/// every stripe lock held (`cards_own`), read only with one held.
struct DirectOwn(std::cell::UnsafeCell<Vec<(usize, usize)>>);

// SAFETY: written only with every stripe lock held, read only with one held.
unsafe impl Sync for DirectOwn {}

static DIRECT_OWN: DirectOwn = DirectOwn(std::cell::UnsafeCell::new(Vec::new()));

/// `[from, to)` cut at 4 KiB stripe bounds, in order: `(lock_index, at, till)`.
fn stripe_spans(from: usize, to: usize) -> impl Iterator<Item = (usize, usize, usize)> {
    let mut at = from;
    std::iter::from_fn(move || {
        if at >= to {
            return None;
        }
        let stripe = at >> STRIPE_SHIFT;
        let till = ((stripe + 1) << STRIPE_SHIFT).min(to);
        let span = (stripe % STRIPES, at, till);
        at = till;
        Some(span)
    })
}

/// Every stripe lock, taken in rising order.
fn lock_stripes() -> Vec<std::sync::MutexGuard<'static, ()>> {
    STRIPE_LOCKS.iter().map(|lock| lock.lock().unwrap_or_else(|e| e.into_inner())).collect()
}

/// [`written`] where the card buffer is mapped ([`DIRECT`]) and the check is
/// off: stripe by stripe, each piece outside [`DIRECT_OWN`] is written in place
/// under its 4 KiB stripe lock. False where it does not apply.
fn written_direct(address: usize, end: usize, event: Event) -> bool {
    let Some(&base) = DIRECT.get() else { return false };
    #[cfg(feature = "diagnostics")]
    if check_on() {
        return false;
    }
    let (start, stop) = (RANGE[0].load(Ordering::Acquire) as usize, RANGE[1].load(Ordering::Acquire) as usize);
    let (from, to) = (address.max(start), end.min(stop));
    if from >= to {
        return true;
    }
    let has_own = CARDS_OWN_ANY.load(Ordering::Acquire);
    let mut kept = 0usize;
    for (stripe, at, till) in stripe_spans(from, to) {
        let lock = STRIPE_LOCKS[stripe].lock().unwrap_or_else(|e| e.into_inner());
        if has_own {
            // SAFETY: a stripe lock is held ([`DirectOwn`]).
            let pieces = outside(at, till, unsafe { &*DIRECT_OWN.0.get() });
            for (a, b) in pieces {
                write_direct(base, start, a, b);
                kept += b - a;
            }
        } else {
            write_direct(base, start, at, till);
            kept += till - at;
        }
        drop(lock);
    }
    count(2 * event as usize, 1);
    count(2 * event as usize + 1, kept as u64);
    DIRECT_RANGES.fetch_add(1, Ordering::Relaxed);
    DIRECT_BYTES.fetch_add(kept as u64, Ordering::Relaxed);
    if kept < to - from {
        count(REFUSED, 1);
        count(REFUSED + 1, (to - from - kept) as u64);
    }
    true
}

/// The layer itself wrote title memory `[at, at + len)` on the CPU (a value
/// a title list writes when it has run, what a card wrote put back, a title
/// copy carried out in memory: `crate::watch::our_write`,
/// `crate::queue::Written`): what of it lies in the fed heap goes up to the
/// card buffer as an announcement does, since title memory is the truth of
/// every byte the CPU writes there.
pub(crate) fn layer_wrote(at: usize, len: usize) {
    let (start, end) = (RANGE[0].load(Ordering::Acquire) as usize, RANGE[1].load(Ordering::Acquire) as usize);
    if end != 0 && at < end && at.saturating_add(len) > start {
        written(at, len, Event::Layer);
    }
}

/// The set of title address ranges `[from, to)` the card alone writes (the
/// title's frame heaps 4 and 5) is now `ranges`: what an announcement holds
/// there is refused ([`written`]). The hooks tell it at each frame flip.
pub fn cards_own(ranges: &[(usize, usize)]) {
    let mut own: Vec<(usize, usize)> = ranges.iter().copied().filter(|&(a, b)| a < b).collect();
    own.sort_unstable();
    let mut joined: Vec<(usize, usize)> = Vec::with_capacity(own.len());
    for (a, b) in own {
        match joined.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => joined.push((a, b)),
        }
    }
    {
        let mut shared = CARDS_OWN.write().unwrap_or_else(|e| e.into_inner());
        // Told at every frame flip, mostly the same: kept, so the threads' copies stay good.
        if shared.as_deref() != Some(&joined) {
            *shared = Some(Arc::new(joined.clone()));
            CARDS_OWN_GEN.fetch_add(1, Ordering::Release);
        }
    }
    CARDS_OWN_ANY.store(!joined.is_empty(), Ordering::Release);
    // Every stripe lock first so no direct announcement reads `DIRECT_OWN` while it updates.
    let stripes = lock_stripes();
    // SAFETY: every stripe lock is held ([`DirectOwn`]).
    unsafe { *DIRECT_OWN.0.get() = joined.clone() };
    feed().cards_own = joined;
    drop(stripes);
}

/// The heap's named parts are now `named` (the title's frame heaps' buffers
/// and pools, as the hooks know them): the check reports the bytes that
/// differ by them. The hooks tell it at each frame flip.
pub fn regions(named: &[Region]) {
    #[cfg(feature = "diagnostics")]
    if check_on() {
        let mut feed = feed();
        if feed.regions.len() != named.len() || feed.regions.iter().zip(named).any(|(a, b)| (a.from, a.to) != (b.from, b.to)) {
            feed.regions = named.to_vec();
        }
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = named;
}

/// The title's frame heaps flipped (after the flip's own [`written`]
/// calls): with the check, title memory is compared with what went up, the
/// flip is counted ([`FLIPS`]), and the differing ranges of lists' reads
/// that are followed far enough are settled ([`Follow::flipped`]).
pub fn flipped() {
    #[cfg(feature = "diagnostics")]
    crate::passrec::flip();
    #[cfg(feature = "diagnostics")]
    if check_on() && on() {
        check();
        let flips = FLIPS.fetch_add(1, Ordering::Relaxed) + 1;
        let lines = feed().follow.flipped(flips);
        for line in lines {
            tracing::debug!("{line}");
        }
    }
}

/// The check's counts since the last report: flips checked, bytes that
/// differed, the 4 KiB pages they lay in, and of the bytes those in the
/// card's own ranges.
#[cfg(feature = "diagnostics")]
static CHECKED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// At a flip, with the check: title memory over the heap's range but the
/// transient pool against the model, under the feed's lock (no announcement
/// changes either meanwhile). One line when something differs: the bytes,
/// the 4 KiB pages they lie in, those in the card's own ranges, and the
/// first sixteen differing bytes with what went up and what is there now.
#[cfg(feature = "diagnostics")]
fn check() {
    const CHUNK: usize = 1 << 20;
    let feed = feed();
    let (Some(heap), Some(model)) = (&feed.heap, &feed.model) else { return };
    let transient = (TRANSIENT[0].load(Ordering::Relaxed) as usize, TRANSIENT[1].load(Ordering::Relaxed) as usize);
    // Not before the transient pool is known: its pages would be compared.
    if transient.0 >= transient.1 {
        return;
    }
    let skip = [transient];
    // The bytes that differ, by named part; the last count is of those in
    // none.
    let mut by_part = vec![0u64; feed.regions.len() + 1];
    let own = |at: usize| {
        let i = feed.cards_own.partition_point(|&(_, b)| b <= at);
        feed.cards_own.get(i).is_some_and(|&(a, _)| a <= at)
    };
    let mut now = vec![0u8; CHUNK];
    let (mut bytes, mut pages, mut in_own, mut unread) = (0u64, 0u64, 0u64, 0u64);
    let mut last_page = usize::MAX;
    // The first differing bytes: the address, what went up, what title
    // memory holds.
    let mut first: Vec<(usize, u8, u8)> = Vec::new();
    for (a, b) in outside(heap.start, heap.end, &skip) {
        let mut at = a;
        while at < b {
            let n = (b - at).min(CHUNK);
            let now = &mut now[..n];
            if !crate::safecopy::copy_known(at as *const u8, now.as_mut_ptr(), n) && !crate::host::read_title(at as *const u8, now) {
                unread += n as u64;
                at += n;
                continue;
            }
            let was = &model[at - heap.start..at - heap.start + n];
            if now != was {
                for (i, (&is, &went)) in now.iter().zip(was).enumerate().filter(|(_, (x, y))| x != y) {
                    let address = at + i;
                    bytes += 1;
                    if address >> 12 != last_page {
                        last_page = address >> 12;
                        pages += 1;
                    }
                    in_own += u64::from(own(address));
                    let part = feed.regions.iter().position(|r| (r.from..r.to).contains(&address));
                    by_part[part.unwrap_or(feed.regions.len())] += 1;
                    if first.len() < 16 {
                        first.push((address, went, is));
                    }
                }
            }
            at += n;
        }
    }
    let parts: Vec<String> = by_part
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .map(|(i, n)| format!("{} {n}", feed.regions.get(i).map_or("elsewhere in the heap", |r| r.name)))
        .collect();
    drop(feed);
    for (c, v) in CHECKED.iter().zip([1, bytes, pages, in_own]) {
        c.fetch_add(v, Ordering::Relaxed);
    }
    if bytes > 0 || unread > 0 {
        let first: Vec<String> = first.iter().map(|(a, went, is)| format!("{a:#x} {went:02x}>{is:02x}")).collect();
        tracing::debug!(
            "the fed graphics heap at the flip: {bytes} bytes of title memory differ from what went up, in {pages} pages \
             of 4 KiB, {in_own} of them in the card's own ranges; by part: {}; the first (address, the byte that went \
             up > the byte there now) {}; {unread} bytes could not be read",
            parts.join(", "),
            first.join(", ")
        );
    }
}

/// The frame heaps' flips since the check began ([`flipped`]): the clock
/// the check measures lists and announcements by. The title records the
/// lists of frame k between the flip that begins k and the next one, and
/// states frame k's frame-heap bytes final at its write-back job (after
/// the first flip) and at the next flip's ranges.
#[cfg(feature = "diagnostics")]
static FLIPS: AtomicU64 = AtomicU64::new(0);

/// A program whose bind asked for a range: its stage and the first 8 bytes
/// of its hash, as other lines print programs.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Program {
    stage: &'static str,
    hash: u64,
}

#[cfg(feature = "diagnostics")]
fn program_words(program: Option<Program>) -> String {
    match program {
        Some(p) => format!("{} {:016x}", p.stage, p.hash),
        None => "no program (a bind outside a stage's roots and tables)".to_owned(),
    }
}

#[cfg(feature = "diagnostics")]
thread_local! {
    /// With the check: the program whose stage this thread binds
    /// ([`Binding`]).
    static PROGRAM: std::cell::Cell<Option<Program>> = const { std::cell::Cell::new(None) };
    /// With the check: the submission this thread prepares: its host
    /// queue ([`Submitting`], `usize::MAX` none), and whether its lists are
    /// a part a queue held behind a wait and released ([`Released`]).
    static SUBMITTING: std::cell::Cell<(usize, bool)> = const { std::cell::Cell::new((usize::MAX, false)) };
}

/// With the check, while a stage of a draw or dispatch is bound
/// (`crate::draw`, `State::bind`): the asks of the fed heap this thread
/// makes meanwhile are that stage's program's. Nothing without the check.
#[cfg(feature = "diagnostics")]
#[must_use]
pub(crate) struct Binding(Option<Option<Program>>);

#[cfg(feature = "diagnostics")]
impl Binding {
    /// The stage `stage` of the program whose hash is `hash` (as logged).
    pub(crate) fn stage(stage: &'static str, hash: &str) -> Binding {
        if !check_on() {
            return Binding(None);
        }
        let hash = hash.get(..16).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(0);
        Binding(Some(PROGRAM.replace(Some(Program { stage, hash }))))
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Binding {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            PROGRAM.set(before);
        }
    }
}

/// With the check, while `Host::submit` prepares a submission on this
/// thread: the host queue its lists go to (`crate::queues`).
#[cfg(feature = "diagnostics")]
#[must_use]
pub(crate) struct Submitting(Option<usize>);

#[cfg(feature = "diagnostics")]
impl Submitting {
    pub(crate) fn to(queue: usize) -> Submitting {
        if !check_on() {
            return Submitting(None);
        }
        let (before, held) = SUBMITTING.get();
        SUBMITTING.set((queue, held));
        Submitting(Some(before))
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Submitting {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            SUBMITTING.set((before, SUBMITTING.get().1));
        }
    }
}

/// With the check, while a part a queue held behind a wait is submitted
/// (`crate::queue::release_held`): its lists are such a part.
#[cfg(feature = "diagnostics")]
#[must_use]
pub(crate) struct Released(Option<bool>);

#[cfg(feature = "diagnostics")]
impl Released {
    pub(crate) fn part() -> Released {
        if !check_on() {
            return Released(None);
        }
        let (queue, before) = SUBMITTING.get();
        SUBMITTING.set((queue, true));
        Released(Some(before))
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for Released {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            SUBMITTING.set((SUBMITTING.get().0, before));
        }
    }
}

/// Who asked for a range: the bind's kind (`crate::askwhy`), and the
/// program whose bind it was.
#[cfg(feature = "diagnostics")]
type Asker = (&'static str, Option<Program>);

/// With the check: the ranges of the fed heap a list's binds read (each
/// ask of the fed heap's copy, `Shadow::refresh`), each once, compared with
/// the model at the list's submission ([`Reads::check`]). Left out: asks
/// that declare no size, asks of what the card writes (unordered views, a
/// copy's destination), asks spanning a whole copy, and asks of more than
/// [`reads::WIDEST`] bytes (a view of a pool, a frame heap or the heap
/// itself that its stage reads a part of by an index: most of it is other
/// lists' memory, some still being written), each counted. A range asked
/// for twice in a list is its first asker's.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(crate) struct Reads {
    /// The first address, the bytes, and who asked.
    ranges: Vec<(u64, u64, Asker)>,
    seen: std::collections::HashSet<(u64, u64)>,
    /// [`FLIPS`] when the first range was noted: the frame the list's
    /// binds were recorded in.
    recorded: u64,
}

/// The reads' counts since the last report: ranges compared and their
/// bytes; ranges that differed, their differing bytes, and of the ranges
/// those in the transient pool; asks left out for no size, for their kind;
/// ranges cut for the card's own memory; ranges that could not be read;
/// asks left out for their width.
#[cfg(feature = "diagnostics")]
static READS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
#[cfg(feature = "diagnostics")]
mod reads {
    pub(super) const RANGES: usize = 0;
    pub(super) const BYTES: usize = 1;
    pub(super) const DIFFER: usize = 2;
    pub(super) const DIFFER_BYTES: usize = 3;
    pub(super) const DIFFER_TRANSIENT: usize = 4;
    pub(super) const NO_SIZE: usize = 5;
    pub(super) const KIND: usize = 6;
    pub(super) const OWN: usize = 7;
    pub(super) const UNREAD: usize = 8;
    pub(super) const WIDE: usize = 9;
    /// The bytes of the widest ask compared.
    pub(super) const WIDEST: u64 = 1 << 20;
    /// The differing ranges said in full between two reports, at most:
    /// this many for each part of the heap, none of them said before (the
    /// ranges of a run's start do not use up the world's).
    pub(super) const SAID_MOST: u32 = 8;
    /// And in a whole run, at most: each differing range is looked for
    /// among those said.
    pub(super) const SAID_IN_ALL: usize = 1024;
    /// The readers the report names, the most differing ranges first.
    pub(super) const READERS_SAID: usize = 16;
}

/// The list being submitted, for the check ([`Reads::check`]): its host
/// queue (`usize::MAX`: not known), whether it is a part a queue held and
/// released, its submission's number (`crate::host::started`), and
/// [`FLIPS`] when its binds were recorded.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct Sent {
    queue: usize,
    held: bool,
    number: u64,
    recorded: u64,
}

/// A reader of a differing range in the tally: who asked, the heap's part,
/// the host queue, whether the list was a released part, and whether it was
/// submitted after a flip that followed the recording of its binds.
#[cfg(feature = "diagnostics")]
type ReaderKey = (Asker, &'static str, usize, bool, bool);

/// The differing ranges and their differing bytes since the last report, by
/// reader.
#[cfg(feature = "diagnostics")]
static READS_BY: Mutex<Vec<(ReaderKey, (u64, u64))>> = Mutex::new(Vec::new());

/// The differing ranges said in full so far (their first address and
/// bytes), and how many of each part of the heap since the last report
/// ([`reads::SAID_MOST`]).
#[cfg(feature = "diagnostics")]
type Said = (Vec<(usize, usize)>, Vec<(&'static str, u32)>);
#[cfg(feature = "diagnostics")]
static READS_SAID: Mutex<Said> = Mutex::new((Vec::new(), Vec::new()));

/// Whether the differing range `[a, b)` in `part` is to be said in full:
/// not said before, and its part's count not full.
#[cfg(feature = "diagnostics")]
fn say(a: usize, b: usize, part: &'static str) -> bool {
    let mut said = READS_SAID.lock().unwrap_or_else(|e| e.into_inner());
    let (ranges, parts) = &mut *said;
    if ranges.len() >= reads::SAID_IN_ALL || ranges.contains(&(a, b - a)) {
        return false;
    }
    let at = match parts.iter().position(|(p, _)| *p == part) {
        Some(at) => at,
        None => {
            parts.push((part, 0));
            parts.len() - 1
        }
    };
    if parts[at].1 >= reads::SAID_MOST {
        return false;
    }
    parts[at].1 += 1;
    ranges.push((a, b - a));
    true
}

#[cfg(feature = "diagnostics")]
impl Reads {
    /// A bind asks for `len` bytes at title address `address` of the fed
    /// heap (cut to the heap's end), by `ask`, for the program this thread
    /// binds ([`Binding`]).
    pub(crate) fn note(&mut self, address: u64, len: u64, ask: crate::askwhy::Ask) {
        use crate::askwhy::Who;
        if matches!(ask.who(), Who::RootUav | Who::TableUav | Who::CopyDest | Who::HeapViews | Who::RtWhole) {
            READS[reads::KIND].fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Some(declared) = ask.declared() else {
            READS[reads::NO_SIZE].fetch_add(1, Ordering::Relaxed);
            return;
        };
        let len = len.min(declared);
        if len > reads::WIDEST {
            READS[reads::WIDE].fetch_add(1, Ordering::Relaxed);
            return;
        }
        if len != 0 && self.seen.insert((address, len)) {
            if self.ranges.is_empty() {
                self.recorded = FLIPS.load(Ordering::Relaxed);
            }
            self.ranges.push((address, len, (ask.who_words(), PROGRAM.get())));
        }
    }

    /// At the list's submission, before the copies queued are sent: each
    /// range's bytes in title memory against the model, the submission
    /// as this thread prepares it ([`Submitting`], [`Released`]).
    pub(crate) fn check(&mut self) {
        if !self.ranges.is_empty() {
            let (queue, held) = SUBMITTING.get();
            compare(&self.ranges, Sent { queue, held, number: crate::host::started(), recorded: self.recorded });
        }
        self.ranges.clear();
        self.seen.clear();
    }

    /// At the list's reset.
    pub(crate) fn reuse(&mut self) {
        use crate::host::Reuse;
        self.ranges.reuse();
        self.seen.reuse();
    }
}

/// Differing bytes less than this far apart are one run.
#[cfg(feature = "diagnostics")]
const RUN_GAP: usize = 16;
/// The runs of a differing range said and followed, at most: its first.
#[cfg(feature = "diagnostics")]
const RUNS: usize = 8;
/// The bytes of title memory kept from a run's start at the submission,
/// against which an announcement's are held ([`Stated::same`]).
#[cfg(feature = "diagnostics")]
const SAMPLE: usize = 16;
/// The flips after a submission over which its differing ranges are
/// followed: as many as a frame heap has buffers at most, so a range of a
/// frame heap is not followed into its buffer's next frame.
#[cfg(feature = "diagnostics")]
const FOLLOW_FLIPS: u64 = 3;
/// The differing ranges followed at once, at most; more are counted.
#[cfg(feature = "diagnostics")]
const FOLLOW_MOST: usize = 4096;

/// An announcement ([`written`]) that covered the first byte of a run of
/// differing bytes after the list's submission.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct Stated {
    event: Event,
    /// Whether the list's flight had landed (`crate::host::finished`).
    landed: bool,
    /// Flips between the submission and the announcement.
    flips: u64,
    /// Whether the announcement carried, from the run's start, the bytes
    /// title memory held at the submission: the bytes the list was sent
    /// beside are the ones the title stated final then.
    same: bool,
}

/// A run of differing bytes of a followed range: title memory `[from, to)`,
/// the first [`SAMPLE`] bytes from `from` at the submission (`n` of them),
/// and the first announcement that covered `from`.
#[cfg(feature = "diagnostics")]
struct Run {
    from: usize,
    to: usize,
    now: [u8; SAMPLE],
    n: u8,
    stated: Option<Stated>,
}

/// A differing range of a list's reads, followed from the list's
/// submission until each of its runs is stated or [`FOLLOW_FLIPS`] flips
/// have passed.
#[cfg(feature = "diagnostics")]
struct Followed {
    /// Its number in the lines.
    id: u64,
    /// Whether the range was said in full: its outcome is said too.
    said: bool,
    /// Title memory `[at, at + len)`, in the heap's part `part`.
    at: usize,
    len: usize,
    part: &'static str,
    asker: Asker,
    sent: Sent,
    /// [`FLIPS`] at the submission.
    flip: u64,
    runs: Vec<Run>,
    /// The range's runs beyond those followed.
    more: u32,
}

#[cfg(feature = "diagnostics")]
impl Followed {
    /// The line said when a range said in full is settled.
    fn line(&self) -> String {
        let stated = self.runs.iter().filter(|r| r.stated.is_some()).count();
        let runs: Vec<String> = self
            .runs
            .iter()
            .map(|r| {
                let place = format!("+{:#x} ({} bytes)", r.from - self.at, r.to - r.from);
                match r.stated {
                    None => format!("{place}: not stated"),
                    Some(s) => format!(
                        "{place}: {} {} {} flips after the submission, {} bytes",
                        s.event.words(),
                        if s.landed { "after its flight landed," } else { "before its flight landed," },
                        s.flips,
                        if s.same { "the same" } else { "other" },
                    ),
                }
            })
            .collect();
        format!(
            "the fed graphics heap's range {} ({:#x} bytes at {:#x} in {}, read by a {} of {}, submission {}) followed to the \
             title's statements: {stated} of its first {} runs of differing bytes (of {}) stated by the flip {FOLLOW_FLIPS} \
             after the submission: {}",
            self.id,
            self.len,
            self.at,
            self.part,
            self.asker.0,
            program_words(self.asker.1),
            self.sent.number,
            self.runs.len(),
            self.runs.len() + self.more as usize,
            runs.join(", "),
        )
    }
}

/// The outcome of a settled range, by its first run: stated before the
/// list's flight landed (the same bytes, other bytes), after it landed and
/// before the next flip (same, other), by flip [`FOLLOW_FLIPS`] (same,
/// other), or not by then.
#[cfg(feature = "diagnostics")]
const OUTCOMES: usize = 7;

#[cfg(feature = "diagnostics")]
fn outcome(stated: Option<Stated>) -> usize {
    match stated {
        Some(s) if !s.landed => usize::from(!s.same),
        Some(s) if s.flips == 0 => 2 + usize::from(!s.same),
        Some(s) => 4 + usize::from(!s.same),
        None => 6,
    }
}

/// The ranges settled since the last report, by the heap's part, whether
/// the list was submitted after a flip that followed its recording, and
/// whether it was a released part ([`outcome`]); and the differing ranges
/// not followed ([`FOLLOW_MOST`]).
#[cfg(feature = "diagnostics")]
type OutcomeKey = (&'static str, bool, bool);
#[cfg(feature = "diagnostics")]
static SETTLED: Mutex<Vec<(OutcomeKey, [u64; OUTCOMES])>> = Mutex::new(Vec::new());
#[cfg(feature = "diagnostics")]
static UNFOLLOWED: AtomicU64 = AtomicU64::new(0);

/// The differing ranges being followed, under the feed's lock: a range is
/// added at its list's submission ([`compare`]), every announcement queued
/// marks the runs whose first byte it covers ([`Follow::stated`]), and at
/// each flip the ranges whose runs are all stated, or whose
/// [`FOLLOW_FLIPS`] flips have passed, are settled ([`Follow::flipped`]).
#[cfg(feature = "diagnostics")]
struct Follow {
    ranges: Vec<Followed>,
    /// Each followed run's first byte, its range's place in `ranges` and
    /// its place in that range's runs; sorted by the first byte when
    /// `sorted`.
    index: Vec<(usize, u32, u8)>,
    sorted: bool,
    next: u64,
}

#[cfg(feature = "diagnostics")]
impl Follow {
    const fn new() -> Follow {
        Follow { ranges: Vec::new(), index: Vec::new(), sorted: true, next: 0 }
    }

    /// A differing range `[at, at + now.len())` of a list's reads at its
    /// submission: `runs` its first runs of differing bytes (offsets from
    /// `at`), `more` the others, `now` title memory over it. Its number,
    /// unless [`FOLLOW_MOST`] are followed already.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        at: usize,
        now: &[u8],
        part: &'static str,
        asker: Asker,
        sent: Sent,
        runs: &[(usize, usize)],
        more: u32,
        said: bool,
    ) -> Option<u64> {
        if self.ranges.len() >= FOLLOW_MOST {
            UNFOLLOWED.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let id = self.next;
        self.next += 1;
        let place = self.ranges.len() as u32;
        let index = &mut self.index;
        let runs = runs
            .iter()
            .enumerate()
            .map(|(k, &(from, to))| {
                let n = SAMPLE.min(now.len() - from);
                let mut sample = [0; SAMPLE];
                sample[..n].copy_from_slice(&now[from..from + n]);
                index.push((at + from, place, k as u8));
                Run { from: at + from, to: at + to, now: sample, n: n as u8, stated: None }
            })
            .collect();
        self.sorted = false;
        self.ranges.push(Followed {
            id,
            said,
            at,
            len: now.len(),
            part,
            asker,
            sent,
            flip: FLIPS.load(Ordering::Relaxed),
            runs,
            more,
        });
        Some(id)
    }

    /// An announcement `event` of `[from, to)` was queued, its bytes now in
    /// `model` (the heap's from `start`): each followed run whose first
    /// byte it covers and that nothing stated yet is stated by it.
    fn stated(&mut self, from: usize, to: usize, event: Event, model: &[u8], start: usize) {
        if self.index.is_empty() {
            return;
        }
        if !self.sorted {
            self.index.sort_unstable_by_key(|r| r.0);
            self.sorted = true;
        }
        let Follow { ranges, index, .. } = self;
        let (flips, finished) = (FLIPS.load(Ordering::Relaxed), crate::host::finished());
        let first = index.partition_point(|r| r.0 < from);
        for &(at, place, k) in index[first..].iter().take_while(|r| r.0 < to) {
            let range = &mut ranges[place as usize];
            let run = &mut range.runs[usize::from(k)];
            if run.stated.is_some() {
                continue;
            }
            let n = usize::from(run.n).min(to - at);
            run.stated = Some(Stated {
                event,
                landed: finished >= range.sent.number,
                flips: flips.saturating_sub(range.flip),
                same: model[at - start..at - start + n] == run.now[..n],
            });
        }
    }

    /// Flip `now` ([`FLIPS`]): the ranges whose runs are all stated, or
    /// whose [`FOLLOW_FLIPS`] flips have passed, are settled and counted;
    /// the lines of those said in full come back.
    fn flipped(&mut self, now: u64) -> Vec<String> {
        let mut lines = Vec::new();
        let before = self.ranges.len();
        let mut settled = SETTLED.lock().unwrap_or_else(|e| e.into_inner());
        self.ranges.retain(|r| {
            if now < r.flip + FOLLOW_FLIPS && r.runs.iter().any(|run| run.stated.is_none()) {
                return true;
            }
            let key = (r.part, r.flip > r.sent.recorded, r.sent.held);
            let at = match settled.iter().position(|(k, _)| *k == key) {
                Some(at) => at,
                None => {
                    settled.push((key, [0; OUTCOMES]));
                    settled.len() - 1
                }
            };
            settled[at].1[outcome(r.runs.first().and_then(|run| run.stated))] += 1;
            if r.said {
                lines.push(r.line());
            }
            false
        });
        if self.ranges.len() != before {
            self.index.clear();
            for (place, r) in self.ranges.iter().enumerate() {
                for (k, run) in r.runs.iter().enumerate() {
                    self.index.push((run.from, place as u32, k as u8));
                }
            }
            self.sorted = false;
        }
        lines
    }
}

/// The ranges a list being submitted reads in the fed heap (the first
/// address, the bytes, who asked), outside the card's own: title memory now
/// against the model, under the feed's lock (every announcement so far is
/// in the model, and its copy goes ahead of the submission). A range that
/// differs is counted by its reader ([`ReaderKey`]), followed ([`Follow`]),
/// and the first [`reads::SAID_MOST`] apart ones of each part since the
/// last report are said with
/// the list's submission, the runs of differing bytes, and sixteen bytes of
/// both from the first that differs.
#[cfg(feature = "diagnostics")]
fn compare(ranges: &[(u64, u64, Asker)], sent: Sent) {
    let add = |at: usize, n: u64| {
        READS[at].fetch_add(n, Ordering::Relaxed);
    };
    let mut feed = feed();
    let Feed { heap, model, follow, cards_own, regions, .. } = &mut *feed;
    let (Some(heap), Some(model)) = (heap.as_ref(), model.as_ref()) else { return };
    let transient = (TRANSIENT[0].load(Ordering::Relaxed) as usize, TRANSIENT[1].load(Ordering::Relaxed) as usize);
    let late = FLIPS.load(Ordering::Relaxed).saturating_sub(sent.recorded);
    let mut now: Vec<u8> = Vec::new();
    for &(address, len, asker) in ranges {
        let (from, to) = ((address as usize).max(heap.start), (address.saturating_add(len) as usize).min(heap.end));
        if from >= to {
            continue;
        }
        let pieces = outside(from, to, cards_own.as_slice());
        if pieces.iter().map(|&(a, b)| b - a).sum::<usize>() < to - from {
            add(reads::OWN, 1);
        }
        for (a, b) in pieces {
            now.resize(b - a, 0);
            if !crate::safecopy::copy_known(a as *const u8, now.as_mut_ptr(), b - a) && !crate::host::read_title(a as *const u8, &mut now) {
                add(reads::UNREAD, 1);
                continue;
            }
            add(reads::RANGES, 1);
            add(reads::BYTES, (b - a) as u64);
            let went = &model[a - heap.start..b - heap.start];
            if now.as_slice() == went {
                continue;
            }
            // The differing bytes, and their runs (offsets from `a`): the
            // first [`RUNS`] kept, the others counted.
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let (mut differing, mut more, mut end, mut kept) = (0u64, 0u32, None::<usize>, false);
            for (i, _) in now.iter().zip(went).enumerate().filter(|(_, (x, y))| x != y) {
                differing += 1;
                if end.is_some_and(|e| i < e + RUN_GAP) {
                    if kept && let Some(run) = runs.last_mut() {
                        run.1 = i + 1;
                    }
                } else {
                    kept = runs.len() < RUNS;
                    if kept {
                        runs.push((i, i + 1));
                    } else {
                        more += 1;
                    }
                }
                end = Some(i + 1);
            }
            let first = runs.first().map_or(0, |r| r.0);
            let in_transient = (transient.0..transient.1).contains(&a);
            let part = if in_transient {
                "the transient pool"
            } else {
                regions.iter().find(|r| (r.from..r.to).contains(&a)).map_or("elsewhere in the heap", |r| r.name)
            };
            add(reads::DIFFER, 1);
            add(reads::DIFFER_BYTES, differing);
            add(reads::DIFFER_TRANSIENT, u64::from(in_transient));
            {
                let key = (asker, part, sent.queue, sent.held, late > 0);
                let mut by = READS_BY.lock().unwrap_or_else(|e| e.into_inner());
                match by.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, n)) => {
                        n.0 += 1;
                        n.1 += differing;
                    }
                    None => by.push((key, (1, differing))),
                }
            }
            let said = say(a, b, part);
            let id = follow.add(a, &now, part, asker, sent, &runs, more, said);
            if said {
                let hex = |bytes: &[u8]| bytes[first..bytes.len().min(first + 16)].iter().map(|b| format!("{b:02x}")).collect::<String>();
                let places: Vec<String> = runs.iter().map(|&(x, y)| format!("+{x:#x} ({} bytes)", y - x)).collect();
                tracing::warn!(
                    "the fed graphics heap at a list's submission (frame {}, submission {} to the {} queue{}, {late} flips after \
                     its binds were recorded): the {:#x} bytes at {a:#x} in {part} that a {} of {} reads differ from what \
                     went up in {differing} bytes, in {} runs (bytes under {RUN_GAP} apart are one run), the first {}; at \
                     +{first:#x}: went up {}, there now {}; the ask was {len:#x} bytes at {address:#x}; {}",
                    crate::frame::current(),
                    sent.number,
                    queue_words(sent.queue),
                    if sent.held { ", a part held behind a wait and released" } else { "" },
                    b - a,
                    asker.0,
                    program_words(asker.1),
                    runs.len() + more as usize,
                    places.join(", "),
                    hex(went),
                    hex(&now),
                    match id {
                        Some(id) => format!("followed as range {id}"),
                        None => format!("not followed ({FOLLOW_MOST} are)"),
                    },
                );
            }
        }
    }
}

/// A host queue's name for the check's lines.
#[cfg(feature = "diagnostics")]
fn queue_words(queue: usize) -> &'static str {
    if queue == usize::MAX { "unknown" } else { crate::queues::name(queue) }
}

/// The diagnostics report's lines of the check ([`CHECKED`], [`READS`],
/// [`SETTLED`]), per frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    if !check_on() {
        return;
    }
    let [flips, bytes, pages, own] = CHECKED.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    tracing::debug!(
        "the fed graphics heap's check per frame: {flips:.2} flips checked, {bytes:.0} bytes of title memory differing \
         from what went up, in {pages:.1} pages of 4 KiB, {own:.0} of the bytes in the card's own ranges"
    );
    let r = READS.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    let mut by = std::mem::take(&mut *READS_BY.lock().unwrap_or_else(|e| e.into_inner()));
    by.sort_unstable_by_key(|&(_, (ranges, _))| std::cmp::Reverse(ranges));
    let (named, rest) = by.split_at(by.len().min(reads::READERS_SAID));
    let mut readers: Vec<String> = named
        .iter()
        .map(|&(((who, program), part, queue, held, late), (ranges, bytes))| {
            format!(
                "a {who} of {} in {part}, {} queue{}{}: {ranges} ({bytes} bytes)",
                program_words(program),
                queue_words(queue),
                if held { ", released parts" } else { "" },
                if late { ", submitted after a flip since their recording" } else { "" },
            )
        })
        .collect();
    if !rest.is_empty() {
        readers.push(format!(
            "{} other readers: {} ({} bytes)",
            rest.len(),
            rest.iter().map(|(_, (n, _))| n).sum::<u64>(),
            rest.iter().map(|(_, (_, b))| b).sum::<u64>()
        ));
    }
    tracing::debug!(
        "the fed graphics heap's reads at lists' submissions per frame: {:.1} ranges ({:.2} MB) of binds compared with \
         what went up, {:.2} differing ({:.1} bytes), {:.2} of them in the transient pool; not compared: {:.1} asks with \
         no size, {:.1} of what the card writes or of a whole copy, {:.1} wider than {} bytes, {:.2} ranges cut for the \
         card's own memory, {:.2} not readable; differing since the last line, by reader (ranges, not per frame): [{}]; \
         said in full since the start {} (at most {} apart ones of each part between two lines)",
        r[reads::RANGES],
        r[reads::BYTES] / 1e6,
        r[reads::DIFFER],
        r[reads::DIFFER_BYTES],
        r[reads::DIFFER_TRANSIENT],
        r[reads::NO_SIZE],
        r[reads::KIND],
        r[reads::WIDE],
        reads::WIDEST,
        r[reads::OWN],
        r[reads::UNREAD],
        readers.join(", "),
        READS_SAID.lock().unwrap_or_else(|e| e.into_inner()).0.len(),
        reads::SAID_MOST,
    );
    READS_SAID.lock().unwrap_or_else(|e| e.into_inner()).1.clear();
    let settled = std::mem::take(&mut *SETTLED.lock().unwrap_or_else(|e| e.into_inner()));
    let settled: Vec<String> = settled
        .iter()
        .map(|&((part, late, held), n)| {
            format!(
                "{part}, lists submitted {}{}: before their flights landed {}/{}, after and before the next flip {}/{}, by \
                 flip {FOLLOW_FLIPS} {}/{}, not stated {}",
                if late { "after a flip since their recording" } else { "in the frame they were recorded in" },
                if held { ", released parts" } else { "" },
                n[0],
                n[1],
                n[2],
                n[3],
                n[4],
                n[5],
                n[6],
            )
        })
        .collect();
    tracing::debug!(
        "the fed graphics heap's differing ranges settled since the last line (ranges, not per frame), by the first \
         announcement after the submission that covered the first byte of their first run of differing bytes, the \
         same/other bytes as title memory held there at the submission: [{}]; {} differing ranges not followed",
        settled.join("; "),
        UNFOLLOWED.swap(0, Ordering::Relaxed),
    );
}

/// For the frame line, when the heap is fed: per frame, the copies queued
/// and their megabytes by [`Event`], the ranges refused and dropped, and
/// the microseconds announcements held the feed's lock. (What the copy
/// queue was sent, and the submissions put behind it: `crate::host`
/// `copy_line`.)
pub(crate) fn line(frames: f64) {
    let mut c: [u64; 2 * EVENTS + 6] = std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed));
    for shard in shards() {
        let mut s = shard.lock().unwrap_or_else(|e| e.into_inner());
        for (sum, n) in c.iter_mut().zip(std::mem::replace(&mut s.counts, [0; 2 * EVENTS + 6])) {
            *sum += n;
        }
    }
    if !made() {
        return;
    }
    let n = |v: u64| v as f64 / frames;
    let mb = |v: u64| v as f64 / 1e6 / frames;
    let e = |event: Event| (n(c[2 * event as usize]), mb(c[2 * event as usize + 1]));
    let [w, f, r, k, t, m, p, i, l] = [
        Event::WriteBack,
        Event::Flip,
        Event::TransientRelease,
        Event::TransientKick,
        Event::TransientRetired,
        Event::Material,
        Event::RecordPool,
        Event::InstanceLists,
        Event::Layer,
    ]
    .map(e);
    tracing::debug!(
        "the fed graphics heap per frame: copies queued (MB) at cache write-backs {:.1} ({:.2}), the frame heaps' flip \
         {:.1} ({:.2}), transient releases {:.1} ({:.2}), transient kicks {:.1} ({:.2}), retired transient pages still held at an \
         enqueue {:.1} ({:.2}), the material constants {:.1} \
         ({:.2}), the record pool {:.1} ({:.2}), views' instance lists {:.1} ({:.2}), writes of ours {:.1} ({:.2}); ranges refused in the card's own \
         memory {:.2} ({:.3} MB), dropped before \
         the card buffer was made {:.2} ({:.3} MB); the feed's lock held by announcements {:.0} microseconds; reads of \
         title memory that faulted {:.2}",
        w.0,
        w.1,
        f.0,
        f.1,
        r.0,
        r.1,
        k.0,
        k.1,
        t.0,
        t.1,
        m.0,
        m.1,
        p.0,
        p.1,
        i.0,
        i.1,
        l.0,
        l.1,
        n(c[REFUSED]),
        mb(c[REFUSED + 1]),
        n(c[DROPPED]),
        mb(c[DROPPED + 1]),
        n(c[HELD_US]),
        n(c[FAULTED]),
    );
    lie_line(frames);
    let direct_ranges = DIRECT_RANGES.swap(0, Ordering::Relaxed);
    let direct_bytes = DIRECT_BYTES.swap(0, Ordering::Relaxed);
    if DIRECT.get().is_some() {
        tracing::info!(
            "the fed graphics heap written in place (LARP_HEAP_DIRECT=1, 256 stripe locks) per frame: {:.0} ranges ({:.2} MB); 100.00 % in place",
            direct_ranges as f64 / frames,
            direct_bytes as f64 / 1e6 / frames,
        );
    }
}

/// How the copies of the sends since the last line lie in the card buffer
/// ([`lie`]): sends, their copies; of the copies, sorted by where they go
/// in their send and each held against the furthest byte those before it
/// reach, those that begin before it, at it (and of these, those whose
/// upload piece also begins where that copy's ends), within [`LIE_NEAR`]
/// bytes behind it and those bytes, within [`LIE_CLOSE`] and those bytes,
/// and further.
static LIE: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
const LIE_NEAR: u64 = 64;
const LIE_CLOSE: u64 = 4096;

/// Counts how the copies of one send lie in the card buffer ([`LIE`]), for
/// what fewer and larger copies could be: copies that touch are one copy
/// if their upload pieces touch as well; copies with a gap between are one
/// only by a copy that writes the gap too.
fn lie(queued: &[Queued]) {
    let mut order: Vec<&Queued> = queued.iter().collect();
    order.sort_unstable_by_key(|q| q.at);
    let mut counts = [0u64; 10];
    (counts[0], counts[1]) = (1, order.len() as u64);
    // The copy before that reaches furthest.
    let mut reach: Option<&Queued> = None;
    for q in order {
        if let Some(r) = reach {
            let end = r.at + r.len;
            match q.at.checked_sub(end) {
                None => counts[2] += 1,
                Some(0) => {
                    counts[3] += 1;
                    counts[4] += u64::from(q.buffer == r.buffer && q.offset == r.offset + r.len);
                }
                Some(gap) if gap <= LIE_NEAR => (counts[5], counts[6]) = (counts[5] + 1, counts[6] + gap),
                Some(gap) if gap <= LIE_CLOSE => (counts[7], counts[8]) = (counts[7] + 1, counts[8] + gap),
                Some(_) => counts[9] += 1,
            }
            if q.at + q.len <= end {
                continue;
            }
        }
        reach = Some(q);
    }
    for (sum, n) in LIE.iter().zip(counts) {
        sum.fetch_add(n, Ordering::Relaxed);
    }
}

/// Behind [`line`], where sends were counted ([`lie`]).
fn lie_line(frames: f64) {
    let c = LIE.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    if c[0] == 0.0 {
        return;
    }
    tracing::info!(
        "the fed graphics heap's copies by where they lie (LARP_CARD_TIMES), per frame: {:.1} sends of {:.1} copies; sorted by where they go in their send, each against the furthest byte those before it reach: {:.1} begin          before it, {:.1} at it ({:.1} of them with their upload pieces touching too), {:.1} within {LIE_NEAR} bytes          behind it ({:.0} bytes between), {:.1} within {LIE_CLOSE} ({:.1} KB between), {:.1} further; the first of          each send and those further make {:.1} blocks",
        c[0],
        c[1],
        c[2],
        c[3],
        c[4],
        c[5],
        c[6],
        c[7],
        c[8] / 1e3,
        c[9],
        c[0] + c[9],
    );
}

/// Whether copies wait for a submission ([`send`]).
pub(crate) fn queued() -> bool {
    QUEUED.load(Ordering::Acquire)
}

/// Invokes `on_taken(arena)` once per original staging cut represented by
/// `queued` (accounting for coalesced [`Queued::pieces`]).
#[cfg(test)]
fn take_queued_pieces<T>(
    queued: &[T],
    mut arena_and_pieces: impl FnMut(&T) -> (Option<usize>, u32),
    mut on_taken: impl FnMut(Option<usize>),
) {
    for q in queued {
        let (arena, pieces) = arena_and_pieces(q);
        for _ in 0..pieces {
            on_taken(arena);
        }
    }
}

/// Drains `feed` and every shard for submission `number`, then merges in
/// [`SEQ`] order, trims against `cards_own`, coalesces contiguous same-arena
/// copies, and waits for in-flight writers — all outside the `FEED` lock.
fn drain_for_send(number: u64) -> Option<(Vec<Queued>, ID3D12Resource)> {
    let t_hd = crate::stageprof::now();
    let (generation, mut queued, shard_queues, heap_start, cards_own, buffer) = {
        let mut feed = feed();
        QUEUED.store(false, Ordering::Release);
        let queued = std::mem::take(&mut feed.queued);
        for q in &queued {
            feed.staging.taken_many(q.arena, q.pieces, number);
        }
        // The shards' queues too, the generation moved on with them all held
        // (the feed's lock held as well: no announcement of either way is
        // between its count and its queueing).
        let (generation, shard_queues) = take_all_shards(number);
        let heap = feed.heap.as_ref()?;
        let cards_own = if feed.cards_own.is_empty() { Vec::new() } else { feed.cards_own.clone() };
        (generation, queued, shard_queues, heap.start, cards_own, heap.shadow.buffer.clone())
    };
    merge_in_seq(&mut queued, shard_queues, |q| q.seq);
    trim_queued_list(&mut queued, heap_start, &cards_own);
    coalesce_queued(&mut queued);
    crate::stageprof::add_submit_since(crate::stageprof::D_HEAP_DRAIN, t_hd);
    let t_hw = crate::stageprof::now();
    writers_done(generation);
    crate::stageprof::add_submit_since(crate::stageprof::D_HEAP_WAIT, t_hw);
    if queued.is_empty() {
        return None;
    }
    if crate::cardzones::times() {
        lie(&queued);
    }
    Some((queued, buffer))
}

/// Drains queued fed-heap copies for submission `number` so `Host::submit`
/// can batch them with disjoint `small_send` copies in one `copy_send` call.
pub(crate) fn take_for_send(number: u64) -> Option<(Vec<Queued>, ID3D12Resource)> {
    drain_for_send(number)
}

/// Ahead of host submission `number`'s lists: every copy queued so far goes
/// to the copy queue (`Host::copy_send`), in the order queued, the staging
/// pieces taken by `number`. The submission's queue goes behind them where
/// its lists are sent (`Host::behind_copies`).
pub(crate) fn send(host: &crate::host::Host, number: u64) {
    let Some((queued, buffer)) = drain_for_send(number) else {
        return;
    };
    // Borrow both destination (`&buffer`) and source (`&q.buffer`) via `CopyRef`
    // so `copy_send_refs` performs zero per-copy COM AddRef/Release traffic.
    let copies: Vec<CopyRef<'_>> = queued
        .iter()
        .map(|q| CopyRef {
            class: CopyClass::Heap,
            to: &buffer,
            from: &q.buffer,
            offset: q.offset,
            at: q.at,
            len: q.len,
        })
        .collect();
    host.copy_send_refs(number, &copies);
    // A buffer of its own is kept until this submission has finished (its
    // queue ran behind the copy); an arena's piece by its arena.
    for q in queued {
        if q.arena.is_none() {
            crate::host::retire(q.buffer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_outside(from: usize, to: usize, skip: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut at = from;
        for &(a, b) in skip.iter().filter(|&&(a, b)| a < to && b > from) {
            if a > at {
                out.push((at, a));
            }
            at = at.max(b);
        }
        if at < to {
            out.push((at, to));
        }
        out
    }

    #[test]
    fn outside_stack_first_matches_reference_and_avoids_heap_alloc() {
        // Common no-overlap fast path: 0 heap allocation.
        let skip = [(0x1000, 0x2000), (0x5000, 0x6000)];
        let pieces = outside(0x2000, 0x5000, &skip);
        assert_eq!(pieces.spilled.capacity(), 0);
        assert_eq!(pieces.into_iter().collect::<Vec<_>>(), vec![(0x2000, 0x5000)]);

        // Empty range or fully skipped range.
        assert!(outside(0x1200, 0x1800, &skip).into_iter().collect::<Vec<_>>().is_empty());
        assert!(outside(0x3000, 0x3000, &skip).into_iter().collect::<Vec<_>>().is_empty());

        // Spill past OUTSIDE_INLINE (7 disjoint pieces).
        let many_skip: Vec<(usize, usize)> = (0..6).map(|i| (100 + i * 20, 110 + i * 20)).collect();
        let got: Vec<_> = outside(90, 230, &many_skip).into_iter().collect();
        let expected = old_outside(90, 230, &many_skip);
        assert_eq!(got, expected);
        assert_eq!(got.len(), 7);

        // Randomized equivalence over 500 cases.
        let mut seed = 0xCAFE_BABE_1357_2468u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..500 {
            let mut skip = Vec::new();
            let mut cur = (next() % 40) as usize;
            let n = (next() % 10) as usize;
            for _ in 0..n {
                let len = 1 + (next() % 20) as usize;
                skip.push((cur, cur + len));
                cur += len + 1 + (next() % 20) as usize;
            }
            let from = (next() % 250) as usize;
            let to = from + (next() % 200) as usize;
            let pieces = outside(from, to, &skip);
            let got: Vec<_> = pieces.iter().copied().collect();
            let got_into: Vec<_> = pieces.into_iter().collect();
            let expected = old_outside(from, to, &skip);
            assert_eq!(got, expected, "from={from} to={to} skip={skip:?}");
            assert_eq!(got_into, expected);
        }
    }

    #[test]
    fn coalesce_span_merges_only_contiguous_arena_copies_and_tracks_pieces() {
        // Touching arena cuts merge cleanly.
        assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(0), 256, 1280, 512), Some(768));
        // Non-16-aligned previous length -> next staging cut padded, offset does not touch -> no merge.
        assert_eq!(can_coalesce_span(Some(0), 0, 1024, 20, 1, Some(0), 32, 1044, 16), None);
        // Destination gap -> no merge (never overwrites gap bytes).
        assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(0), 256, 1280 + 64, 256), None);
        // Overlapping / out-of-order destination -> no merge.
        assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(0), 256, 1024, 256), None);
        // Different staging arena -> no merge.
        assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, 1, Some(1), 256, 1280, 256), None);
        // Standalone upload buffer (`arena: None`) -> never merged (each must retire separately).
        assert_eq!(can_coalesce_span(None, 0, 1024, 256, 1, None, 256, 1280, 256), None);
        // Piece count saturation guard.
        assert_eq!(can_coalesce_span(Some(0), 0, 1024, 256, u32::MAX, Some(0), 256, 1280, 256), None);

        // Simulate a stream of cuts and verify total `pieces` equals total cuts (preserving Staging::waiting).
        struct FakeQueued {
            arena: Option<usize>,
            offset: u64,
            at: u64,
            len: u64,
            pieces: u32,
        }
        let mut q: Vec<FakeQueued> = Vec::new();
        let mut staging_offset = 0u64;
        let mut total_cuts = 0u32;
        for i in 0..200u64 {
            let len: u64 = if i % 11 == 0 { 20 } else { 256 };
            let at = if i % 25 == 0 { i * 1024 } else { q.last().map_or(0, |p| p.at + p.len) };
            let offset = staging_offset;
            staging_offset += len.next_multiple_of(16);
            total_cuts += 1;
            if let Some(prev) = q.last_mut()
                && let Some(merged_len) =
                    can_coalesce_span(prev.arena, prev.offset, prev.at, prev.len, prev.pieces, Some(0), offset, at, len)
            {
                prev.len = merged_len;
                prev.pieces += 1;
            } else {
                q.push(FakeQueued { arena: Some(0), offset, at, len, pieces: 1 });
            }
        }
        assert!(q.len() < 40, "expected substantial coalescing, got {} entries from 200 cuts", q.len());
        assert_eq!(q.iter().map(|e| e.pieces).sum::<u32>(), total_cuts);
    }

    #[test]
    fn staging_taken_decremented_once_per_coalesced_cut() {
        // Mirrors `Staging::cut_current` (+1 waiting per cut) and `Staging::taken`
        // (-1 waiting per call) across 2 arenas plus standalone (`arena: None`) cuts,
        // exercising the exact `take_queued_pieces` drain helper used by `take_for_send` and `send`.
        struct Entry {
            arena: Option<usize>,
            offset: u64,
            at: u64,
            len: u64,
            pieces: u32,
        }

        let mut waiting = [0u32; 2];
        let mut cuts_per_arena = [0u32; 2];
        let mut standalone_cuts = 0u32;
        let mut arena_off = [0u64; 2];
        let mut queued: Vec<Entry> = Vec::new();

        let mut push_cut = |arena: Option<usize>, at: u64, len: u64| {
            let offset = match arena {
                Some(i) => {
                    waiting[i] += 1;
                    cuts_per_arena[i] += 1;
                    let off = arena_off[i];
                    arena_off[i] += len.max(1).next_multiple_of(16);
                    off
                }
                None => {
                    standalone_cuts += 1;
                    0
                }
            };
            if let Some(prev) = queued.last_mut()
                && let Some(merged_len) =
                    can_coalesce_span(prev.arena, prev.offset, prev.at, prev.len, prev.pieces, arena, offset, at, len)
            {
                prev.len = merged_len;
                prev.pieces += 1;
            } else {
                queued.push(Entry { arena, offset, at, len, pieces: 1 });
            }
        };

        // 5 contiguous cuts in arena 0 -> coalesced into 1 entry with pieces == 5.
        for i in 0..5u64 {
            push_cut(Some(0), 0x1000 + i * 256, 256);
        }
        // Standalone cut (`arena: None`) -> never merges.
        push_cut(None, 0x1500, 256);
        // 4 contiguous cuts in arena 1 -> coalesced into 1 entry with pieces == 4.
        for i in 0..4u64 {
            push_cut(Some(1), 0x4000 + i * 512, 512);
        }
        // Non-16-aligned tail merges into the preceding aligned run, while the cut
        // AFTER it (offset padded to 16 bytes) does NOT merge across the 12-byte pad.
        push_cut(Some(1), 0x4800, 20);
        push_cut(Some(1), 0x4814, 64);

        assert_eq!(queued.len(), 4);
        assert_eq!(queued[0].pieces, 5);
        assert_eq!(queued[1].pieces, 1);
        assert_eq!(queued[2].pieces, 5);
        assert_eq!(queued[3].pieces, 1);
        assert_eq!(waiting, [5, 6]);

        let mut taken_per_arena = [0u32; 2];
        let mut taken_none = 0u32;
        take_queued_pieces(
            &queued,
            |e| (e.arena, e.pieces),
            |arena| match arena {
                Some(i) => {
                    assert!(waiting[i] > 0, "Staging::taken underflow on arena {i}");
                    waiting[i] -= 1;
                    taken_per_arena[i] += 1;
                }
                None => taken_none += 1,
            },
        );
        assert_eq!(waiting, [0, 0]);
        assert_eq!(taken_per_arena, cuts_per_arena);
        assert_eq!(taken_none, standalone_cuts);
    }

    #[test]
    fn queued_mirror_concurrent_append_and_drain_never_hides_nonempty_queue() {
        use std::sync::atomic::AtomicUsize;

        // Mirrors the exact `FEED` + `QUEUED` protocol:
        // - Producers hold mutex, either coalesce into `last_mut()` or push and
        //   set `flag.store(true, Release)` only when transitioning empty -> non-empty.
        // - Drainers gate on `flag.load(Acquire)`, take mutex, store `flag.store(false, Release)`,
        //   and drain via `mem::take`.
        struct MockFeed {
            flag: AtomicBool,
            queue: Mutex<Vec<(u64, u64, u32)>>, // (at, len, pieces)
        }

        let feed = Arc::new(MockFeed { flag: AtomicBool::new(false), queue: Mutex::new(Vec::new()) });
        let stop = Arc::new(AtomicBool::new(false));
        let drained_pieces = Arc::new(AtomicUsize::new(0));

        const PRODUCERS: usize = 4;
        const ITEMS_PER_PRODUCER: usize = 4_000;

        let mut consumers = Vec::new();
        for _ in 0..2 {
            let f = Arc::clone(&feed);
            let stop = Arc::clone(&stop);
            let drained = Arc::clone(&drained_pieces);
            consumers.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    if f.flag.load(Ordering::Acquire) {
                        let batch = {
                            let mut q = f.queue.lock().unwrap();
                            f.flag.store(false, Ordering::Release);
                            if q.is_empty() {
                                continue;
                            }
                            std::mem::take(&mut *q)
                        };
                        let pieces: usize = batch.iter().map(|&(_, _, p)| p as usize).sum();
                        drained.fetch_add(pieces, Ordering::Relaxed);
                    } else {
                        std::thread::yield_now();
                    }
                }
            }));
        }

        let mut producers = Vec::new();
        for tid in 0..PRODUCERS {
            let f = Arc::clone(&feed);
            producers.push(std::thread::spawn(move || {
                for i in 0..ITEMS_PER_PRODUCER {
                    let mut q = f.queue.lock().unwrap();
                    let at = ((tid * ITEMS_PER_PRODUCER + i) as u64) * 256;
                    // Exercise both the coalescing branch (no flag write) and the empty -> non-empty branch.
                    if let Some(prev) = q.last_mut()
                        && prev.0 + prev.1 == at
                    {
                        prev.1 += 256;
                        prev.2 += 1;
                    } else {
                        let was_empty = q.is_empty();
                        q.push((at, 256, 1));
                        if was_empty {
                            f.flag.store(true, Ordering::Release);
                        }
                    }
                }
            }));
        }

        for p in producers {
            p.join().unwrap();
        }
        stop.store(true, Ordering::Release);
        for c in consumers {
            c.join().unwrap();
        }

        // One final check using ONLY the `QUEUED` mirror: if anything remained in the queue,
        // `flag` MUST be true (never hidden behind `false`).
        if feed.flag.load(Ordering::Acquire) {
            let batch = {
                let mut q = feed.queue.lock().unwrap();
                feed.flag.store(false, Ordering::Release);
                std::mem::take(&mut *q)
            };
            let pieces: usize = batch.iter().map(|&(_, _, p)| p as usize).sum();
            drained_pieces.fetch_add(pieces, Ordering::Relaxed);
        }

        assert!(
            feed.queue.lock().unwrap().is_empty(),
            "non-empty queue was hidden behind QUEUED == false"
        );
        assert!(!feed.flag.load(Ordering::Acquire));
        assert_eq!(drained_pieces.load(Ordering::Relaxed), PRODUCERS * ITEMS_PER_PRODUCER);
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_heapfeed_outside_and_coalesce() {
        use std::hint::black_box;
        use std::time::Instant;

        // 1. outside() on 4 cards_own ranges x 2,000,000 announcements.
        const ANNOUNCE: usize = 2_000_000;
        let skip = [(0x10_0000, 0x20_0000), (0x40_0000, 0x50_0000), (0x80_0000, 0x90_0000), (0xC0_0000, 0xD0_0000)];
        let ranges = [(0x25_0000, 0x25_1000), (0x35_0000, 0x45_0000), (0x01_0000, 0x02_0000), (0xE0_0000, 0xE1_0000)];

        let t0 = Instant::now();
        let mut old_bytes = 0usize;
        for i in 0..ANNOUNCE {
            let (from, to) = ranges[i & 3];
            for (a, b) in old_outside(black_box(from), black_box(to), black_box(&skip)) {
                old_bytes += b - a;
            }
        }
        let old_outside_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        let mut new_bytes = 0usize;
        for i in 0..ANNOUNCE {
            let (from, to) = ranges[i & 3];
            for (a, b) in outside(black_box(from), black_box(to), black_box(&skip)) {
                new_bytes += b - a;
            }
        }
        let new_outside_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(old_bytes, new_bytes);

        println!(
            "heapfeed outside() ({ANNOUNCE} announcements, 4 cards_own ranges): old={old_outside_ms:.2} ms -> new={new_outside_ms:.2} ms ({:.2}x)",
            old_outside_ms / new_outside_ms
        );
    }

    /// A queued copy as the order sees it: its number, where it lands on the
    /// card, and the byte it writes (its step, to tell the writes apart).
    #[derive(Clone, Copy, Debug)]
    struct Card {
        seq: u64,
        at: usize,
        len: usize,
        value: u8,
    }

    fn apply(card: &mut [u8], copies: &[Card]) {
        for c in copies {
            card[c.at..c.at + c.len].fill(c.value);
        }
    }

    /// Copies numbered across the feed and three shards in one fixed
    /// interleaving, with overlapping card ranges: the merged queue gives the
    /// card the bytes of the interleaving applied in order, where the queues
    /// taken one after the other (no merge by number) would not.
    #[test]
    fn copies_from_separate_shards_reach_the_card_in_the_order_they_were_numbered() {
        // (queue: 0 the feed, 1..=3 shards; card offset; length)
        let steps: [(usize, usize, usize); 12] = [
            (1, 0, 32),
            (2, 8, 16),
            (0, 4, 8),
            (3, 0, 4),
            (1, 12, 8),
            (2, 0, 64),
            (3, 30, 10),
            (0, 16, 16),
            (1, 31, 1),
            (3, 2, 4),
            (2, 40, 8),
            (1, 44, 20),
        ];
        let mut queues: [Vec<Card>; 4] = Default::default();
        let mut in_order = Vec::new();
        for (step, &(queue, at, len)) in steps.iter().enumerate() {
            let c = Card { seq: next_seq(), at, len, value: step as u8 + 1 };
            queues[queue].push(c);
            in_order.push(c);
        }

        let mut expected = [0u8; 64];
        apply(&mut expected, &in_order);

        let [feed, a, b, c] = queues;
        let mut unmerged = feed.clone();
        unmerged.extend(a.iter().chain(&b).chain(&c).copied());
        let mut naive = [0u8; 64];
        apply(&mut naive, &unmerged);
        assert_ne!(naive, expected, "the steps must overlap so that the order shows");

        let mut drained = feed;
        merge_in_seq(&mut drained, [a, b, c], |c| c.seq);
        assert_eq!(drained.len(), steps.len());
        assert!(drained.windows(2).all(|w| w[0].seq < w[1].seq));
        let values: Vec<u8> = drained.iter().map(|c| c.value).collect();
        assert_eq!(values, (1..=steps.len() as u8).collect::<Vec<_>>());
        let mut card = [0u8; 64];
        apply(&mut card, &drained);
        assert_eq!(card, expected);
    }

    /// Threads numbering their copies under their own shard's lock, as
    /// `written_sharded` does, all to one overlapping range: the merged queue
    /// is in one strictly rising order, keeps each thread's own order, loses
    /// nothing, and leaves on the card the copy numbered last.
    #[test]
    fn copies_numbered_under_shard_locks_on_many_threads_merge_into_one_order() {
        const THREADS: usize = 8;
        const EACH: usize = 2_000;
        let shards: Vec<Mutex<Vec<(Card, usize, usize)>>> = (0..THREADS / 2).map(|_| Mutex::new(Vec::new())).collect();
        std::thread::scope(|s| {
            for t in 0..THREADS {
                let shard = &shards[t % shards.len()];
                s.spawn(move || {
                    for i in 0..EACH {
                        let mut q = shard.lock().unwrap();
                        let c = Card { seq: next_seq(), at: (i % 7) * 2, len: 8, value: (t * 31 + i) as u8 };
                        q.push((c, t, i));
                    }
                });
            }
        });
        let mut queues: Vec<Vec<(Card, usize, usize)>> = shards.into_iter().map(|m| m.into_inner().unwrap()).collect();
        let mut drained = queues.remove(0);
        merge_in_seq(&mut drained, queues, |x| x.0.seq);

        assert_eq!(drained.len(), THREADS * EACH);
        assert!(drained.windows(2).all(|w| w[0].0.seq < w[1].0.seq));
        let mut next = [0usize; THREADS];
        for &(_, t, i) in &drained {
            assert_eq!(i, next[t], "thread {t}'s copies out of its own order");
            next[t] += 1;
        }
        let copies: Vec<Card> = drained.iter().map(|x| x.0).collect();
        let mut card = [0u8; 24];
        apply(&mut card, &copies);
        for (byte, &got) in card.iter().enumerate() {
            let last = copies.iter().filter(|c| (c.at..c.at + c.len).contains(&byte)).max_by_key(|c| c.seq);
            assert_eq!(got, last.map_or(0, |c| c.value), "byte {byte}");
        }
    }

    #[test]
    fn pad_fill_only_inside_the_heap_and_outside_the_card_own() {
        let end = 0x2000;
        let own = [(0x1F80, 0x1FA0)];
        // 20 bytes at 0x1FE0: 12 of pad, inside the heap and clear of the card's own.
        assert_eq!(pad_fillable(20, 0x1FE0, end, &own), Some(12));
        // The pad may end exactly where the card's own begins...
        assert_eq!(pad_fillable(20, 0x1F74, end, &own), Some(12));
        // ...or begin exactly where it ends.
        assert_eq!(pad_fillable(20, 0x1FA0, end, &own), Some(12));
        // The pad [0x1F90, 0x1F9C) meets the card's own.
        assert_eq!(pad_fillable(20, 0x1F90, end, &own), None);
        // The pad [0x1FF8, 0x2004) is past the heap's end.
        assert_eq!(pad_fillable(20, 0x1FF8, end, &own), None);
        // On the piece's bound: no pad.
        assert_eq!(pad_fillable(32, 0x1FE0, end, &own), None);
        assert_eq!(pad_fillable(0, 0x1FE0, end, &own), None);
    }

    #[test]
    fn gap_fill_only_aligned_arena_backed_small_gaps_inside_the_heap_and_outside_the_card_own() {
        let (start, end) = (0x1000, 0x10000);
        // 4096 bytes (the most): filled; one more: not.
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x2000, 0x100, start, end, &[]), Some(0x1000));
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x2001, 0x100, start, end, &[]), None);
        // Not on the cut's bound: its cut is longer than the gap, so the pad
        // would lie over the next copy's destination (never filled).
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x1011, 0x100, start, end, &[]), None);
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x101F, 0x100, start, end, &[]), None);
        // The copy before the gap is a buffer of its own: nothing to coalesce with.
        assert_eq!(gap_fillable(None, 0x1000, 0x2000, 0x100, start, end, &[]), None);
        // The copy after the gap is a buffer of its own (over `ARENA_PIECE_MOST`): the gap cannot join it.
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x2000, (4 << 20) + 1, start, end, &[]), None);
        // At `ARENA_PIECE_MOST` it is still an arena piece: filled.
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x2000, 4 << 20, start, end, &[]), Some(0x1000));
        // Meets the card's own.
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x1800, 0x100, start, end, &[(0x1500, 0x1600)]), None);
        // Clear of it.
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x1800, 0x100, start, end, &[(0x1900, 0x1A00)]), Some(0x800));
        // Outside the heap, or nothing to fill.
        assert_eq!(gap_fillable(Some(0), 0x0800, 0x1000, 0x100, start, end, &[]), None);
        assert_eq!(gap_fillable(Some(0), 0xFF00, 0x10010, 0x100, start, end, &[]), None);
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x1000, 0x100, start, end, &[]), None);
    }

    #[test]
    fn gap_joins_only_a_same_arena_contiguous_cut() {
        assert!(gap_joins(Some(0), 0x100, 0x20, Some(0), 0x120));
        assert!(!gap_joins(Some(0), 0x100, 0x20, Some(1), 0x120));
        assert!(!gap_joins(Some(0), 0x100, 0x18, Some(0), 0x120));
        assert!(!gap_joins(None, 0x100, 0x20, None, 0x120));
        assert!(!gap_joins(Some(0), 0x100, 0x20, Some(0), 0x140));
    }

    #[test]
    fn pad_and_gap_fill_merge_announcements_into_one_copy() {
        struct Entry {
            arena: Option<usize>,
            offset: u64,
            at: u64,
            len: u64,
            pieces: u32,
        }
        struct Sim {
            start: usize,
            end: usize,
            own: Vec<(usize, usize)>,
            queued: Vec<Entry>,
            used: u64,
            waiting: u32,
        }
        impl Sim {
            fn cut(&mut self, len: u64) -> u64 {
                let offset = self.used;
                self.used += Staging::piece(len);
                self.waiting += 1;
                offset
            }
            fn queue_cut(&mut self, offset: u64, at: u64, len: u64, pad: Option<usize>) {
                let queued_len = len + pad.unwrap_or(0) as u64;
                if let Some(prev) = self.queued.last_mut()
                    && let Some(merged) = can_coalesce_span(
                        prev.arena, prev.offset, prev.at, prev.len, prev.pieces, Some(0), offset, at, queued_len,
                    )
                {
                    prev.len = merged;
                    prev.pieces += 1;
                    return;
                }
                self.queued.push(Entry { arena: Some(0), offset, at, len: queued_len, pieces: 1 });
            }
            fn announce(&mut self, from: usize, to: usize) {
                let last = self
                    .queued
                    .last()
                    .map(|e| (e.arena, self.start + e.at as usize + e.len as usize, e.offset, e.len));
                if let Some((last_arena, last_end, last_offset, last_len)) = last
                    && let Some(gap) =
                        gap_fillable(last_arena, last_end, from, (to - from) as u64, self.start, self.end, &self.own)
                {
                    let gap_offset = self.cut(gap as u64);
                    if gap_continues(last_arena, last_offset, last_len, Some(0), gap_offset)
                        && gap_joins(Some(0), gap_offset, gap as u64, Some(0), self.used)
                    {
                        self.queue_cut(gap_offset, (last_end - self.start) as u64, gap as u64, None);
                    } else {
                        self.waiting -= 1;
                    }
                }
                let offset = self.cut((to - from) as u64);
                let pad = pad_fillable((to - from) as u64, to, self.end, &self.own);
                self.queue_cut(offset, (from - self.start) as u64, (to - from) as u64, pad);
            }
        }
        let mut sim = Sim { start: 0x1000, end: 0x2000, own: Vec::new(), queued: Vec::new(), used: 0, waiting: 0 };
        sim.announce(0x1010, 0x1020);
        sim.announce(0x1020, 0x1034);
        sim.announce(0x1050, 0x1060);
        sim.announce(0x1080, 0x1090);
        assert_eq!(sim.queued.len(), 1, "one copy");
        assert_eq!(sim.queued[0].offset, 0);
        assert_eq!(sim.queued[0].at, 0x10);
        assert_eq!(sim.queued[0].len, 0x80);
        assert_eq!(sim.queued[0].pieces, 6);
        assert_eq!(sim.waiting, 6);
    }

    #[test]
    fn a_gap_that_does_not_join_is_given_back() {
        let (start, end) = (0x1000, 0x2000);
        assert_eq!(gap_fillable(Some(0), 0x1020, 0x1039, 0x100, start, end, &[]), None);
        let gap = gap_fillable(Some(0), 0x1020, 0x1040, 0x100, start, end, &[]).unwrap();
        assert_eq!(gap, 0x20);
        assert!(gap_joins(Some(0), 0x10, gap as u64, Some(0), 0x10 + Staging::piece(gap as u64)));
        assert!(!gap_joins(Some(0), 0x10, gap as u64, Some(1), 0x10 + Staging::piece(gap as u64)));
    }

    #[test]
    fn gap_continues_only_the_last_cut_of_its_arena() {
        assert!(gap_continues(Some(0), 0x100, 0x20, Some(0), 0x120));
        assert!(!gap_continues(Some(0), 0x100, 0x20, Some(1), 0x120));
        assert!(!gap_continues(Some(0), 0x100, 0x18, Some(0), 0x120));
        assert!(!gap_continues(None, 0x100, 0x20, Some(0), 0x120));
        assert!(!gap_continues(Some(0), 0x100, 0x20, None, 0x120));
        assert!(!gap_continues(Some(0), u64::MAX, 16, Some(0), 0));
        assert!(!gap_continues(Some(0), 0x100, 0x20, Some(0), 0x140));
    }

    #[test]
    fn a_gap_across_an_arena_rollover_is_not_queued() {
        let (last_arena, last_offset, last_len) = (Some(0), 0x100u64, 0x20u64);
        let (gap_arena, gap_offset, gap_len) = (Some(1), 0x0u64, 0x20u64);
        let (piece_arena, piece_offset) = (Some(1), 0x20u64);
        assert!(gap_joins(gap_arena, gap_offset, gap_len, piece_arena, piece_offset));
        assert!(!gap_continues(last_arena, last_offset, last_len, gap_arena, gap_offset));
        let gap_offset = 0x120;
        assert!(gap_continues(last_arena, last_offset, last_len, Some(0), gap_offset));
        assert!(gap_joins(Some(0), gap_offset, gap_len, Some(0), gap_offset + gap_len));
    }

    #[test]
    fn a_made_buffer_is_held_for_the_piece_and_never_cut_for_a_gap() {
        let (start, end) = (0x1000, 0x10000);
        assert_eq!(gap_fillable(Some(0), 0x1000, 0x2000, 0x100, start, end, &[]), Some(0x1000));
        assert_eq!(gap_to_cut(false, Some(0), 0x1000, 0x2000, 0x100, start, end, &[]), Some(0x1000));
        assert_eq!(gap_to_cut(true, Some(0), 0x1000, 0x2000, 0x100, start, end, &[]), None);
        assert_eq!(gap_to_cut(true, None, 0x1000, 0x2000, 0x100, start, end, &[]), None);
        assert_eq!(gap_to_cut(true, Some(0), 0x1000, 0x1011, 0x100, start, end, &[]), None);
    }

    #[test]
    fn a_trimmed_copy_keeps_its_parts_in_order_and_their_upload_offsets() {
        let (at, len, start, offset) = (0x140u64, 0x40u64, 0x1000usize, 0x800u64);
        let own = [(0x1150usize, 0x1160usize)];
        let parts: Vec<(u64, u64, u64)> = copy_parts(at, len, start, &own)
            .into_iter()
            .map(|(a, b)| (a as u64, offset + a as u64 - at, (b - a) as u64))
            .collect();
        assert_eq!(parts, vec![(0x140, 0x800, 0x10), (0x160, 0x820, 0x20)]);
        assert_eq!(copy_parts(0x150, 0x10, start, &own).into_iter().count(), 0);
        let parts: Vec<_> = copy_parts(0x100, 0x40, start, &own).into_iter().collect();
        assert_eq!(parts, vec![(0x100, 0x140)]);
    }

    #[test]
    fn coalesce_spans_merges_across_disjoint_shards_and_blocks_overlapping_writes() {
        #[derive(Clone, Debug, PartialEq, Eq)]
        struct Op {
            buf: Option<usize>, // None = standalone upload buffer
            offset: u64,
            at: u64,
            len: u64,
            pieces: u32,
        }

        // Case 1: 4 interleaved shards writing disjoint contiguous runs collapse into 4 copies.
        let mut ops = Vec::new();
        for step in 0..16u64 {
            for shard in 0..4usize {
                ops.push(Op {
                    buf: Some(shard),
                    offset: step * 32,
                    at: (shard as u64) * 0x1000 + step * 32,
                    len: 32,
                    pieces: 1,
                });
            }
        }
        coalesce_spans(
            &mut ops,
            |o| o.buf,
            |o| (o.offset, o.at, o.len),
            |prev, cur, merged| {
                prev.len = merged;
                prev.pieces += cur.pieces;
            },
        );
        assert_eq!(ops.len(), 4);
        for (shard, op) in ops.iter().enumerate() {
            assert_eq!(op.buf, Some(shard));
            assert_eq!(op.offset, 0);
            assert_eq!(op.at, (shard as u64) * 0x1000);
            assert_eq!(op.len, 16 * 32);
            assert_eq!(op.pieces, 16);
        }

        // Case 2: Intervening copy from another shard overlaps `cur` -> MUST NOT merge.
        let mut blocked = vec![
            Op { buf: Some(0), offset: 0, at: 0x100, len: 0x20, pieces: 1 },
            Op { buf: Some(1), offset: 0, at: 0x120, len: 0x10, pieces: 1 }, // overlaps next op!
            Op { buf: Some(0), offset: 0x20, at: 0x120, len: 0x20, pieces: 1 },
        ];
        coalesce_spans(
            &mut blocked,
            |o| o.buf,
            |o| (o.offset, o.at, o.len),
            |prev, cur, merged| {
                prev.len = merged;
                prev.pieces += cur.pieces;
            },
        );
        assert_eq!(blocked.len(), 3, "overlapping shard write must prevent reordering");

        // Case 3: Standalone buffer (`buf: None`) never merges even if offsets touch.
        let mut standalone = vec![
            Op { buf: None, offset: 0, at: 0x100, len: 0x20, pieces: 1 },
            Op { buf: None, offset: 0x20, at: 0x120, len: 0x20, pieces: 1 },
        ];
        coalesce_spans(
            &mut standalone,
            |o| o.buf,
            |o| (o.offset, o.at, o.len),
            |prev, cur, merged| {
                prev.len = merged;
                prev.pieces += cur.pieces;
            },
        );
        assert_eq!(standalone.len(), 2);

        // Case 4: Randomized byte-for-byte equivalence against uncoalesced replay across 8 shards
        // with intentional overlaps.
        let mut seed = 0xDEAD_BEEF_9876_5432u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..200 {
            let mut arenas = vec![vec![0u8; 4096]; 4];
            let mut used = [0u64; 4];
            let mut last_at = [0u64; 4];
            let mut raw = Vec::new();
            for step in 0..40usize {
                let s = (next() % 4) as usize;
                let len = 16 * (1 + (next() % 3));
                let at = if next() % 3 != 0 && last_at[s] + len <= 256 {
                    last_at[s]
                } else {
                    (next() % 12) * 16
                };
                let off = used[s];
                used[s] += len;
                let byte = ((step * 7 + s * 3 + 1) & 0xFF) as u8;
                arenas[s][off as usize..(off + len) as usize].fill(byte);
                last_at[s] = at + len;
                raw.push(Op { buf: Some(s), offset: off, at, len, pieces: 1 });
            }
            let replay = |list: &[Op]| {
                let mut card = [0u8; 256];
                for o in list {
                    let src = &arenas[o.buf.unwrap()][o.offset as usize..(o.offset + o.len) as usize];
                    card[o.at as usize..(o.at + o.len) as usize].copy_from_slice(src);
                }
                card
            };
            let expected = replay(&raw);
            let mut coalesced = raw.clone();
            coalesce_spans(
                &mut coalesced,
                |o| o.buf,
                |o| (o.offset, o.at, o.len),
                |prev, cur, merged| {
                    prev.len = merged;
                    prev.pieces += cur.pieces;
                },
            );
            assert_eq!(replay(&coalesced), expected, "coalesced replay differed from SEQ-ordered replay");
        }
    }

    #[test]
    fn a_range_is_cut_at_the_stripes_bounds_each_piece_under_its_own_lock() {
        let size = 1usize << STRIPE_SHIFT;
        let from = 5 * size - 10;
        let to = (STRIPES + 7) * size + 3;
        let spans: Vec<_> = stripe_spans(from, to).collect();
        assert_eq!(spans.first().map(|s| s.1), Some(from));
        assert_eq!(spans.last().map(|s| s.2), Some(to));
        for w in spans.windows(2) {
            assert_eq!(w[0].2, w[1].1, "the pieces follow on");
        }
        for &(lock, at, till) in &spans {
            assert!(at < till);
            assert_eq!(at >> STRIPE_SHIFT, (till - 1) >> STRIPE_SHIFT, "one stripe a piece");
            assert_eq!(lock, (at >> STRIPE_SHIFT) % STRIPES);
        }
        assert_eq!(stripe_spans(from, from).count(), 0);
        assert_eq!(stripe_spans(size, size + 1).collect::<Vec<_>>(), vec![(1, size, size + 1)]);
    }

    #[test]
    fn direct_writes_land_at_the_range_offset_and_nowhere_else() {
        let title: Vec<u8> = (0..64u8).collect();
        let start = title.as_ptr() as usize;
        let mut card = vec![0xEEu8; 64];
        let base = Direct::new(card.as_mut_ptr()).expect("not null");
        write_direct(base, start, start + 8, start + 20);
        write_direct(base, start, start + 60, start + 64);
        for (i, &b) in card.iter().enumerate() {
            let wanted = if (8..20).contains(&i) || (60..64).contains(&i) { i as u8 } else { 0xEE };
            assert_eq!(b, wanted, "byte {i}");
        }
        assert!(Direct::new(std::ptr::null_mut()).is_none());
    }
}
