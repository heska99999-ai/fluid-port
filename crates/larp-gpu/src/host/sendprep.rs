//! Split a large immediate title submission at dependency-closed list
//! boundaries so the GPU can run one group while the CPU prepares the next.
//! Each group uses the normal late flight path. The title queue lock and the
//! host's grouped submission guard (`Host::sweep` -> `enter_submit_guard` ->
//! `host.submitted`) keep the groups ordered across concurrent calls without
//! inverting the lock hierarchy.
//!
//! A cut must keep unknown title writes and setup syncs in the first group.
//! Later preparations must neither change what an earlier preparation
//! reads nor consume writes produced by an earlier group's flight. Duplicate
//! title lists use the original batch so they share their detached recording.
//!
//! `LARP_SEND_AS_PREPARED` defaults to live. Set it to `0` or `off` to disable
//! splitting, or `report` to time proposed cuts in a single submission.
//! `LARP_SEND_AS_PREPARED_PARTS` allows two or three groups. By default CPUs
//! with more than 12 logical processors use three groups (a quarter, a quarter,
//! and a half of the batch's preparation weight) so the GPU starts sooner, and
//! 12 or fewer use two halves.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::object::This;

const OFF: u8 = 0;
const REPORT: u8 = 1;
const LIVE: u8 = 2;

/// Default minimum weight under `LARP_HEAP_DIRECT` (ReBAR direct-in-place
/// writes reduce deferred copy counts, so batches carry smaller step weights).
const MIN_WEIGHT_DIRECT: u64 = 64;
/// Default minimum weight without `LARP_HEAP_DIRECT`.
const MIN_WEIGHT_LEGACY: u64 = 256;

/// Boundaries looked at and found not closed, at most, in one call.
const MAX_TRIES: usize = 4;

fn parse_min_weight(val: Option<&str>, direct: bool) -> u64 {
    val.and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(if direct { MIN_WEIGHT_DIRECT } else { MIN_WEIGHT_LEGACY })
        .max(1)
}

/// `LARP_SEND_AS_PREPARED_MIN_WEIGHT`: minimum batch weight before splitting
/// (defaults to `64` when `LARP_HEAP_DIRECT` is active, else `256`).
fn min_weight() -> u64 {
    static MIN: OnceLock<u64> = OnceLock::new();
    *MIN.get_or_init(|| {
        let direct = crate::heapfeed::direct_wanted();
        parse_min_weight(
            std::env::var("LARP_SEND_AS_PREPARED_MIN_WEIGHT").ok().as_deref(),
            direct,
        )
    })
}

/// Base preparation weight of a single `HostList` (excluding per-step 64 KiB
/// copy/fill byte weights): counts deferred copies, textures, uploads, barrier
/// layout entries, plus `+2` for non-skippable title lists so ReBAR batches
/// (whose buffers bypass deferred copies) reflect their real GPU/CPU work.
#[inline]
fn host_base_weight(
    copies: usize,
    textures: usize,
    uploads: usize,
    barrier_entries: usize,
    active_title: bool,
) -> u64 {
    1 + (copies + textures + uploads + barrier_entries) as u64 + if active_title { 2 } else { 0 }
}

fn parse_mode(val: Option<&str>) -> u8 {
    match val.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => OFF,
        "report" => REPORT,
        _ => LIVE,
    }
}

/// The default group count for a CPU of `logical` processors: 3 (a quarter,
/// a quarter and a half of its weight: the card starts sooner) above 12, else
/// 2 (a half each), since each group is a submission of its own to prepare.
fn parts_for(logical: usize) -> usize {
    if logical > 12 { 3 } else { 2 }
}

fn parse_parts_for(val: Option<&str>, logical: usize) -> usize {
    val.and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| parts_for(logical))
        .clamp(2, 3)
}

/// The switch's value, read once.
fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let m = parse_mode(std::env::var("LARP_SEND_AS_PREPARED").ok().as_deref());
        if m != OFF {
            FIRST_FRAME.store(crate::frame::current(), Relaxed);
            tracing::info!(
                mode = name(m),
                parts = parts(),
                min_weight = min_weight(),
                "send as prepared: {}",
                if m == REPORT {
                    "groups planned and timed, behaviour unchanged"
                } else {
                    "each group of a submission goes to the queue once prepared"
                }
            );
        }
        m
    })
}

fn name(m: u8) -> &'static str {
    match m {
        REPORT => "report",
        LIVE => "1",
        _ => "off",
    }
}

/// `LARP_SEND_AS_PREPARED_PARTS`: the most groups a call is split into
/// (defaults to [`parts_for`] this PC's logical processor count).
fn parts() -> usize {
    static PARTS: OnceLock<usize> = OnceLock::new();
    *PARTS.get_or_init(|| {
        let logical = std::thread::available_parallelism().map_or(0, |n| n.get());
        parse_parts_for(std::env::var("LARP_SEND_AS_PREPARED_PARTS").ok().as_deref(), logical)
    })
}

// The counters, since the start.
const CALLS: usize = 0;
const SMALL: usize = 1;
const SPLIT: usize = 2;
const GROUPS: usize = 3;
const EARLY: usize = 4;
const ADVANCE_US: usize = 5;
const SUBMITS: usize = 6;
const OUTSIDE_US: usize = 7;
const PLAN_US: usize = 8;
// Cut-offs: a boundary where a cut was due and could not be made, by the
// first reason found (in this order).
const CUT_TWICE: usize = 9;
const CUT_RUN: usize = 10;
const CUT_TITLE_WRITE: usize = 11;
const CUT_READ_REFRESH: usize = 12;
const CUT_READ_FILL: usize = 13;
const CUT_READ_HOST: usize = 14;
const CUT_READ_COPY: usize = 15;
const MISSED: usize = 16;
const LATER_BLOCKED: usize = 17;
const UNMATCHED: usize = 18;
const ORDER_BAD: usize = 19;
const DEP_UNSENT: usize = 20;
const N: usize = 21;

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static FIRST_FRAME: AtomicU64 = AtomicU64::new(0);

fn add(i: usize, n: u64) {
    TOTAL[i].fetch_add(n, Relaxed);
}

/// Says a must-be-zero event, the first few times.
fn said(counter: &str, what: std::fmt::Arguments) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 40 {
        tracing::warn!(
            "send as prepared (LARP_SEND_AS_PREPARED={}): {counter}: {what}",
            name(mode())
        );
    }
}

#[cfg_attr(not(any(debug_assertions, feature = "diagnostics")), allow(dead_code))]
fn reason_name(r: usize) -> &'static str {
    match r {
        CUT_TWICE => "a list named twice",
        CUT_RUN => "a later list may write unknown title memory or order the submission across queues",
        CUT_TITLE_WRITE => "a later preparation writes what an earlier list reads",
        CUT_READ_REFRESH => "a later refresh of another copy over what an earlier list's shaders write",
        CUT_READ_FILL => "a later fill reads what an earlier list writes",
        CUT_READ_HOST => "a later read on the CPU of what an earlier list writes",
        CUT_READ_COPY => "a later title buffer copy touches what an earlier list writes",
        _ => "?",
    }
}

// Read kinds of a list's steps.
const K_REFRESH: u8 = 0;
const K_FILL: u8 = 1;
const K_HOST: u8 = 2;
const K_COPY: u8 = 3;

/// What a title list's host lists do at submission, as the checks need it.
#[derive(Default, Clone)]
struct Summary {
    weight: u64,
    /// A step that may write title memory anywhere, or a setup sync.
    run: bool,
    /// What its steps read: (copy for a refresh, else 0; from; to; kind).
    reads: Vec<(usize, usize, usize, u8)>,
    /// What it writes for later preparation to see: shaders' declared
    /// writes, read-backs, card copies (owner, from, to; owner 0 matches
    /// every copy).
    writes: Vec<(usize, usize, usize)>,
    /// Title memory its buffer copies write (from, to).
    title_writes: Vec<(usize, usize)>,
}

impl Summary {
    fn clear(&mut self) {
        self.weight = 0;
        self.run = false;
        self.reads.clear();
        self.writes.clear();
        self.title_writes.clear();
    }
}

/// Accumulates one host list `h` into `s`. With `line` (the flights' writes in
/// the air, joined, and by copy), what planning may take to the card is counted
/// among the writes: copies that meet the flights' writes, and the bytes other
/// copies' flights write under a refresh (a refresh followed by card copies
/// closes them as that copy's writes).
fn accumulate_host_summary(
    s: &mut Summary,
    h: &super::HostList,
    line: Option<(&[(usize, usize)], &[(usize, usize, usize)])>,
) {
    use super::Step;
    let barrier_entries = h.barrier_entries_len();
    let active_title = h.is_title() && !h.skippable_after_steps();
    let d = h.deferred();
    s.weight += host_base_weight(
        d.copies.len(),
        d.textures.len(),
        d.uploads.len(),
        barrier_entries,
        active_title,
    );
    for step in &d.copies {
        match step {
            &Step::Copy(dst, src, len, _) => {
                s.weight += (len >> 16) as u64;
                s.reads.push((0, src, src + len, K_COPY));
                s.reads.push((0, dst, dst + len, K_COPY));
                s.title_writes.push((dst, dst + len));
                // A copy may move to the card when it meets a flight.
                s.writes.push((0, dst, dst + len));
            }
            &Step::Fill(_, src, len, _) => {
                s.weight += (len >> 16) as u64;
                s.reads.push((0, src, src + len, K_FILL));
            }
            &Step::HostRead(src, len, _) => s.reads.push((0, src, src + len, K_HOST)),
            Step::Refresh(copy, address, len, _) | Step::Exact(copy, address, len, _) => {
                let (from, to) = (*address, *address + *len);
                let mine = std::sync::Arc::as_ptr(copy) as usize;
                s.reads.push((mine, from, to, K_REFRESH));
                if matches!(step, Step::Refresh(..))
                    && let Some((w, by)) = line
                    && super::touches_other(w, by, mine, from, to)
                {
                    // This may update a GPU-visible copy during
                    // preparation, ahead of every list in the group.
                    s.title_writes.push((from, to));
                    for &(o, a, b) in by.iter().filter(|&&(o, a, b)| o != mine && a < to && from < b) {
                        s.writes.push((o, a.max(from), b.min(to)));
                    }
                }
            }
            Step::GpuWrite(copy, address, len) => {
                s.writes.push((std::sync::Arc::as_ptr(copy) as usize, *address, *address + *len));
            }
            Step::Run(_) => s.run = true,
            Step::Host(_) => {}
        }
    }
    s.writes
        .extend(d.writes.iter().map(|&(at, _, len)| (0, at, at.saturating_add(len))));
    for &(_, at, [row, rows, pitch]) in d.backs.iter() {
        if row > 0 && rows > 0 {
            let span = rows.saturating_sub(1).saturating_mul(pitch).saturating_add(row);
            s.writes.push((0, at, at.saturating_add(span)));
        }
    }
}

/// The prefix's writes and reads, joined, for the checks of what follows.
#[derive(Default)]
struct Prefix {
    written: Vec<(usize, usize)>,
    by_copy: Vec<(usize, usize, usize)>,
    read: Vec<(usize, usize)>,
}

impl Prefix {
    fn clear(&mut self) {
        self.written.clear();
        self.by_copy.clear();
        self.read.clear();
    }

    fn take(&mut self, summaries: &[Summary]) {
        let writes = || summaries.iter().flat_map(|s| s.writes.iter().copied());
        super::join_ranges(&mut self.written, writes().map(|(_, a, b)| (a, b)));
        super::join_copy_ranges(&mut self.by_copy, writes());
        super::join_ranges(
            &mut self.read,
            summaries.iter().flat_map(|s| s.reads.iter().map(|&(_, a, b, _)| (a, b))),
        );
    }
}

/// Whether `copy`'s refresh of `[from, to)` meets a write of another copy
/// (owner 0, a read-back or a card copy of unknown copy, is another to every
/// copy: a copy is never at address 0).
fn meets_other(p: &Prefix, copy: usize, from: usize, to: usize) -> bool {
    super::touches_other(&p.written, &p.by_copy, copy, from, to)
}

/// Why `rest` is not closed against the prefix `p`, if it is not.
fn rest_reason(p: &Prefix, rest: &[Summary]) -> Option<usize> {
    if rest.iter().any(|s| s.run) {
        return Some(CUT_RUN);
    }
    if rest
        .iter()
        .flat_map(|s| s.title_writes.iter())
        .any(|&(a, b)| super::touches(&p.read, a, b))
    {
        return Some(CUT_TITLE_WRITE);
    }
    if p.written.is_empty() {
        return None;
    }
    for s in rest {
        for &(copy, a, b, kind) in &s.reads {
            let hit = match kind {
                K_REFRESH => meets_other(p, copy, a, b),
                _ => super::touches(&p.written, a, b),
            };
            if hit {
                return Some(match kind {
                    K_REFRESH => CUT_READ_REFRESH,
                    K_FILL => CUT_READ_FILL,
                    K_HOST => CUT_READ_HOST,
                    _ => CUT_READ_COPY,
                });
            }
        }
    }
    None
}

/// Maximum number of title-list boundaries (`parts()` is clamped to `2..=3`,
/// so at most 3 groups => 4 boundary indices `[0, b1, b2, n]`).
const MAX_BOUNDS: usize = 4;

/// Reusable per-thread scratch storage for [`plan_unique_into`], eliminating
/// per-submission heap allocations for line ranges, summaries, host counts,
/// prefix ranges, and cut bounds.
#[derive(Default)]
struct PlanScratch {
    written: Vec<(usize, usize)>,
    by_copy: Vec<(usize, usize, usize)>,
    summaries: Vec<Summary>,
    counts: Vec<usize>,
    prefix: Prefix,
    bounds: Vec<usize>,
}

thread_local! {
    static PLAN_SCRATCH: RefCell<PlanScratch> = RefCell::new(PlanScratch::default());
}

/// The groups of a call (used by unit tests).
#[cfg(test)]
struct Plan {
    bounds: Vec<usize>,
}

fn has_duplicates(lists: &[This]) -> bool {
    if lists.len() <= 16 {
        for (i, &a) in lists.iter().enumerate() {
            if a.is_null() {
                continue;
            }
            if lists[i + 1..].contains(&a) {
                return true;
            }
        }
        return false;
    }
    let mut seen = super::FastSet::<This>::default();
    lists
        .iter()
        .copied()
        .filter(|list| !list.is_null())
        .any(|list| !seen.insert(list))
}

/// Lock-free, zero-allocation weight pre-check for `lists`: returns `true` if
/// the total preparation weight is strictly below [`min_weight`], letting
/// small submissions skip `LINE.lock()`, range copying, and `Summary` work
/// entirely.
fn weight_below_min(lists: &[This]) -> bool {
    use super::Step;
    let threshold = min_weight();
    let mut weight = 0u64;
    for &list in lists {
        let below = crate::list::for_each_host_list(list, |h| {
            let barrier_entries = h.barrier_entries_len();
            let active_title = h.is_title() && !h.skippable_after_steps();
            let d = h.deferred();
            weight += host_base_weight(
                d.copies.len(),
                d.textures.len(),
                d.uploads.len(),
                barrier_entries,
                active_title,
            );
            if weight >= threshold {
                return false;
            }
            for step in &d.copies {
                match step {
                    &Step::Copy(_, _, len, _) | &Step::Fill(_, _, len, _) => {
                        weight += (len >> 16) as u64;
                        if weight >= threshold {
                            return false;
                        }
                    }
                    _ => {}
                }
            }
            true
        });
        if !below {
            return false;
        }
    }
    true
}

/// Plans the cuts of `lists` (the call's lists that run at once).
#[cfg(test)]
fn plan(lists: &[This]) -> Plan {
    let n = lists.len();
    if has_duplicates(lists) {
        add(CUT_TWICE, 1);
        return Plan { bounds: vec![0, n] };
    }
    let mut scratch = PlanScratch::default();
    plan_unique_into(lists, &mut scratch, false);
    Plan { bounds: scratch.bounds }
}

/// Plans the cuts of `lists` already verified duplicate-free and `>= MIN_WEIGHT`
/// into reusable TLS `scratch` with zero per-call heap allocations in steady state.
fn plan_unique_into(lists: &[This], scratch: &mut PlanScratch, want_counts: bool) {
    {
        let line = super::line();
        scratch.written.clear();
        scratch.written.extend_from_slice(&line.written);
        scratch.by_copy.clear();
        scratch.by_copy.extend_from_slice(&line.by_copy);
    }
    scratch.counts.clear();
    let n = lists.len();
    if scratch.summaries.len() < n {
        scratch.summaries.resize_with(n, Summary::default);
    }
    let line_slice = Some((scratch.written.as_slice(), scratch.by_copy.as_slice()));
    for (idx, &list) in lists.iter().enumerate() {
        let s = &mut scratch.summaries[idx];
        s.clear();
        let mut host_count = 0usize;
        crate::list::for_each_host_list(list, |h| {
            host_count += 1;
            accumulate_host_summary(s, h, line_slice);
            true
        });
        // Keep setup syncs in the first group because they order the whole
        // submission behind earlier work on the other queue.
        s.run |= crate::list::has_setup_sync(list);
        if want_counts {
            scratch.counts.push(host_count);
        }
    }
    cut_bounds_with_min_into(
        &scratch.summaries[..n],
        parts(),
        min_weight(),
        &mut scratch.prefix,
        &mut scratch.bounds,
    );
    // Keep retained high-water scratch bounded after unusually huge calls.
    if scratch.summaries.len() > 256 && n <= 256 {
        scratch.summaries.truncate(256);
    }
}

#[cfg(test)]
fn cut_bounds(sums: &[Summary], groups: usize) -> Vec<usize> {
    let mut prefix = Prefix::default();
    let mut bounds = Vec::new();
    cut_bounds_with_min_into(sums, groups, MIN_WEIGHT_LEGACY, &mut prefix, &mut bounds);
    bounds
}

#[cfg(test)]
fn cut_bounds_into(sums: &[Summary], groups: usize, prefix: &mut Prefix, bounds: &mut Vec<usize>) {
    cut_bounds_with_min_into(sums, groups, MIN_WEIGHT_LEGACY, prefix, bounds);
}

fn cut_bounds_with_min_into(
    sums: &[Summary],
    groups: usize,
    min_w: u64,
    prefix: &mut Prefix,
    bounds: &mut Vec<usize>,
) {
    let n = sums.len();
    bounds.clear();
    let total: u64 = sums.iter().map(|s| s.weight).sum();
    if total < min_w {
        add(SMALL, 1);
        bounds.push(0);
        bounds.push(n);
        return;
    }
    let num_targets = groups.saturating_sub(1);
    let target_at = |idx: usize| total >> (num_targets - idx);
    bounds.push(0);
    let mut t = 0;
    let mut weight = 0u64;
    prefix.clear();
    let mut covered = 0;
    let mut tries = 0;
    for j in 1..n {
        weight += sums[j - 1].weight;
        if t >= num_targets {
            break;
        }
        if weight < target_at(t) {
            continue;
        }
        prefix.take(&sums[covered..j]);
        covered = j;
        match rest_reason(prefix, &sums[j..]) {
            None => {
                bounds.push(j);
                while t < num_targets && weight >= target_at(t) {
                    t += 1;
                }
            }
            Some(why) => {
                add(why, 1);
                // Each look scans what follows: a few, then the rest goes
                // as one group.
                tries += 1;
                if tries >= MAX_TRIES {
                    break;
                }
            }
        }
    }
    add(MISSED, (num_targets - t) as u64);
    bounds.push(n);
}

/// The call this thread is sending, for the hooks in `Host::submit`.
struct Call {
    mode: u8,
    timing: bool,
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    bounds: Vec<usize>,
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    summaries: Vec<Summary>,
    /// Report: where each group's runs end in the one submission.
    run_ends: Vec<usize>,
    /// Live: the group being submitted.
    group: usize,
    /// Live: number of groups sent so far (tracked even when timing is off).
    sent_groups: usize,
    /// The last group sent, and the fence value behind it.
    last_sent: Option<(usize, u64)>,
    /// Live (when timing is on): when each group was sent.
    sends: Vec<Instant>,
    /// The submission under way (when timing is on): its start, and each run's preparation's end.
    begun: Option<Instant>,
    prepared: Vec<Instant>,
}

thread_local! {
    static CALL: RefCell<Option<Call>> = const { RefCell::new(None) };
}

/// Clears this thread's call when the send is over, however it ends.
struct Clear;
impl Drop for Clear {
    fn drop(&mut self) {
        CALL.with(|c| *c.borrow_mut() = None);
    }
}

/// Whether per-submission `Instant::now()` instrumentation is active: always
/// in `REPORT` mode, or when `LARP_CARD_TIMES` / diagnostics profiling is on.
#[inline]
fn timing_active(m: u8) -> bool {
    m == REPORT || crate::cardzones::times()
}

/// Plans dependency-closed group cuts for `LARP_SUBMIT_AHEAD` (`crate::queue::Ahead::take`)
/// into `out`, using the zero-allocation TLS [`PLAN_SCRATCH`] and updating `sendprep` counters.
///
/// Returns `bounds_len`: `0` or `<= 2` when the batch stays a single group, or `3..=4` when
/// split into 2–3 dependency-closed groups (`out[..bounds_len]`).
pub(crate) fn plan_ahead_cuts(lists: &[This], out: &mut [usize; MAX_BOUNDS]) -> usize {
    if mode() != LIVE {
        return 0;
    }
    line_due();
    add(CALLS, 1);
    if lists.len() < 2 {
        add(SMALL, 1);
        return 0;
    }
    if has_duplicates(lists) {
        add(CUT_TWICE, 1);
        return 0;
    }
    if weight_below_min(lists) {
        add(SMALL, 1);
        return 0;
    }
    let timing = timing_active(LIVE);
    let planning = timing.then(Instant::now);
    let mut bounds_len = 0usize;
    PLAN_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        plan_unique_into(lists, &mut scratch, false);
        bounds_len = copy_ahead_bounds(&scratch.bounds, out);
    });
    if let Some(t) = planning {
        add(PLAN_US, t.elapsed().as_micros() as u64);
    }
    record_ahead_split_stats(bounds_len);
    bounds_len
}

#[inline]
fn copy_ahead_bounds(bounds: &[usize], out: &mut [usize; MAX_BOUNDS]) -> usize {
    let bounds_len = bounds.len();
    debug_assert!(bounds_len >= 2 && bounds_len <= MAX_BOUNDS);
    out[..bounds_len].copy_from_slice(bounds);
    bounds_len
}

#[inline]
fn record_ahead_split_stats(bounds_len: usize) {
    let groups = bounds_len.saturating_sub(1);
    if groups > 1 {
        add(SPLIT, 1);
        add(GROUPS, groups as u64);
        add(EARLY, (groups - 1) as u64);
    }
}

/// Submits pre-split detached groups from `LARP_SUBMIT_AHEAD` (`crate::queue::Ahead::run`)
/// under a single [`super::SubmitGroup`] when `groups.len() > 1`, keeping cross-submission
/// ordering atomic while the GPU starts executing group `0` as the layer prepares groups `1..`.
pub(crate) fn execute_ahead_groups(
    host: &super::Host,
    groups: Vec<(Vec<crate::list::Detached>, Vec<usize>)>,
    queue: usize,
) {
    let mut non_empty = Vec::with_capacity(groups.len());
    for (taken, order) in groups {
        if order.is_empty() {
            crate::list::recycle(taken, &order);
        } else {
            non_empty.push((taken, order));
        }
    }
    let total = non_empty.len();
    if total == 0 {
        return;
    }
    if total == 1 {
        let (taken, order) = non_empty.into_iter().next().unwrap();
        host.execute_late(taken, order, queue, [0; 2]);
        return;
    }
    let mut group = host.begin_submit_group();
    for (g, (taken, order)) in non_empty.into_iter().enumerate() {
        let is_last = g + 1 == total;
        host.execute_late_group(taken, order, queue, [0; 2], Some((&mut group, is_last)));
    }
    drop(group);
}

/// From `crate::queue`'s `submit_cut`, for the lists of a call that run at
/// once, sent ahead ([`super::late`]): `false` with the switch off (the
/// caller sends them as before), else they are sent here.
///
/// Lock hierarchy is strictly preserved:
/// `queue.held` (caller) -> `Host::sweep` (`SweepGuard`) ->
/// `enter_submit_guard()` (`ActiveGuard`) -> `host.submitted.lock()`.
pub(crate) fn execute(host: &super::Host, lists: &[This], queue: usize) -> bool {
    let m = mode();
    if m == OFF {
        return false;
    }
    line_due();
    add(CALLS, 1);
    if lists.len() < 2 {
        add(SMALL, 1);
        return false;
    }
    if has_duplicates(lists) {
        add(CUT_TWICE, 1);
        return false;
    }
    if weight_below_min(lists) {
        add(SMALL, 1);
        return false;
    }
    let timing = timing_active(m);
    let planning = timing.then(Instant::now);
    let mut stack_bounds = [0usize; MAX_BOUNDS];
    let mut bounds_len = 0usize;
    let mut report_run_ends = Vec::new();
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    let mut diag_bounds = Vec::new();
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    let mut diag_summaries = Vec::new();
    PLAN_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        plan_unique_into(lists, &mut scratch, m == REPORT);
        bounds_len = scratch.bounds.len();
        debug_assert!(bounds_len >= 2 && bounds_len <= MAX_BOUNDS);
        stack_bounds[..bounds_len].copy_from_slice(&scratch.bounds);
        let groups = bounds_len - 1;
        if groups > 1 {
            if m == REPORT {
                report_run_ends.reserve(groups);
                let mut at = 0usize;
                for g in 0..groups {
                    at += scratch.counts[stack_bounds[g]..stack_bounds[g + 1]].iter().sum::<usize>();
                    report_run_ends.push(at);
                }
            } else {
                #[cfg(any(debug_assertions, feature = "diagnostics"))]
                {
                    diag_bounds.extend_from_slice(&scratch.bounds);
                    diag_summaries.extend(scratch.summaries[..lists.len()].iter().cloned());
                }
            }
        }
    });
    if let Some(t) = planning {
        add(PLAN_US, t.elapsed().as_micros() as u64);
    }
    let mut group = host.begin_submit_group();
    let groups = bounds_len - 1;
    if groups == 1 {
        // Submit the single unsplit group directly using our already-acquired
        // `SubmitGroup` to avoid a redundant sweep/ActiveGuard/submitted lock
        // release and re-acquire in the caller.
        let (taken, order) = crate::list::detach(lists);
        host.execute_late_group(taken, order, queue, [0; 2], Some((&mut group, true)));
        drop(group);
        return true;
    }
    let _clear = Clear;
    if m == REPORT {
        let (taken, order) = crate::list::detach(lists);
        let at = report_run_ends.last().copied().unwrap_or(0);
        if at == order.len() && order.iter().enumerate().all(|(i, &o)| i == o) {
            CALL.with(|c| {
                *c.borrow_mut() = Some(Call {
                    mode: m,
                    timing,
                    #[cfg(any(debug_assertions, feature = "diagnostics"))]
                    bounds: stack_bounds[..bounds_len].to_vec(),
                    #[cfg(any(debug_assertions, feature = "diagnostics"))]
                    summaries: Vec::new(),
                    run_ends: report_run_ends,
                    group: 0,
                    sent_groups: 0,
                    last_sent: None,
                    sends: Vec::new(),
                    begun: None,
                    prepared: Vec::new(),
                })
            });
        } else {
            add(UNMATCHED, 1);
        }
        host.execute_late_group(taken, order, queue, [0; 2], Some((&mut group, true)));
        drop(group);
        return true;
    }
    CALL.with(|c| {
        *c.borrow_mut() = Some(Call {
            mode: m,
            timing,
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            bounds: diag_bounds,
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            summaries: diag_summaries,
            run_ends: Vec::new(),
            group: 0,
            sent_groups: 0,
            last_sent: None,
            sends: Vec::new(),
            begun: None,
            prepared: Vec::new(),
        })
    });
    for g in 0..groups {
        CALL.with(|c| {
            if let Some(call) = c.borrow_mut().as_mut() {
                call.group = g;
            }
        });
        let (taken, order) = crate::list::detach(&lists[stack_bounds[g]..stack_bounds[g + 1]]);
        let is_last = g + 1 == groups;
        host.execute_late_group(taken, order, queue, [0; 2], Some((&mut group, is_last)));
    }
    drop(group);
    let (sent_groups, sends) = CALL
        .with(|c| {
            c.borrow_mut()
                .as_mut()
                .map(|call| (call.sent_groups, std::mem::take(&mut call.sends)))
        })
        .unwrap_or_default();
    add(GROUPS, sent_groups as u64);
    if sent_groups > 1 {
        add(SPLIT, 1);
        add(EARLY, (sent_groups - 1) as u64);
        if sends.len() > 1 {
            let last = sends[sends.len() - 1];
            let advance: u64 = sends[..sends.len() - 1]
                .iter()
                .map(|&t| last.duration_since(t).as_micros() as u64)
                .sum();
            add(ADVANCE_US, advance);
        }
    }
    true
}

/// `Host::submit`, on entry.
pub(super) fn begin() {
    let m = mode();
    if m == OFF || !timing_active(m) {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut()
            && call.timing
        {
            call.begun = Some(Instant::now());
            call.prepared.clear();
        }
    });
}

/// `Host::submit`: a run's steps have run.
pub(super) fn prepared() {
    let m = mode();
    if m == OFF || !timing_active(m) {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut()
            && call.timing
        {
            call.prepared.push(Instant::now());
        }
    });
}

/// `Host::submit`: the submission's preparing waits for flights or settles
/// them (a read of what they write, a step that may write title memory, a
/// stale refresh under their writes, a fill's wait, the card's compare
/// results low). Counted for the later groups of a split call: the cost the
/// checks did not foresee.
pub(super) fn blocked() {
    if mode() != LIVE {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow().as_ref()
            && call.group > 0
        {
            add(LATER_BLOCKED, 1);
        }
    });
}

/// `Host::submit`: the group was sent with its fence signalled behind it.
pub(super) fn sent(sent: &super::Sent, runs: usize) {
    if mode() == OFF {
        return;
    }
    let super::Sent { queue, fence, back, backs, closed, .. } = sent;
    CALL.with(|c| {
        let mut c = c.borrow_mut();
        let Some(call) = c.as_mut() else { return };
        let now = call.timing.then(Instant::now);
        if let (Some(now), Some(begun)) = (now, call.begun.take()) {
            let outside = match (call.prepared.first(), call.prepared.last()) {
                (Some(&first), Some(&last)) => first.duration_since(begun) + now.duration_since(last),
                _ => now.duration_since(begun),
            };
            add(SUBMITS, 1);
            add(OUTSIDE_US, outside.as_micros() as u64);
        }
        if call.mode == REPORT {
            let groups = call.run_ends.len();
            add(GROUPS, groups as u64);
            if groups > 1 {
                add(SPLIT, 1);
                add(EARLY, (groups - 1) as u64);
            }
            if call.prepared.len() != runs || call.run_ends.last() != Some(&runs) {
                add(UNMATCHED, 1);
                return;
            }
            if let Some(now) = now {
                let advance: u64 = call.run_ends[..groups - 1]
                    .iter()
                    .filter(|&&end| end > 0)
                    .map(|&end| now.duration_since(call.prepared[end - 1]).as_micros() as u64)
                    .sum();
                add(ADVANCE_US, advance);
            }
            return;
        }
        // Live: in order, above the group before.
        let g = call.group;
        if let Some((before, value)) = call.last_sent
            && (g <= before || *fence <= value)
        {
            add(ORDER_BAD, 1);
            said(
                "order_violations",
                format_args!("group {g} sent after group {before} (fence {fence} after {value}) on host queue {queue}"),
            );
        }
        call.last_sent = Some((g, *fence));
        call.sent_groups += 1;
        if let Some(now) = now {
            call.sends.push(now);
        }
        #[cfg(any(debug_assertions, feature = "diagnostics"))]
        {
            let end = call.bounds[g + 1];
            let rest = &call.summaries[end..];
            if rest.is_empty() {
                return;
            }
            // Check against this group's actual write ranges, including
            // the card copies that preparation added.
            let mut p = Prefix::default();
            p.take(&call.summaries[call.bounds[g]..end]);
            let more: Vec<(usize, usize, usize)> = back
                .iter()
                .flat_map(|(s, r)| {
                    let o = std::sync::Arc::as_ptr(s) as usize;
                    r.iter().map(move |&(a, b)| (o, a, b))
                })
                .chain(backs.iter().map(|&(a, b)| (0, a, b)))
                .chain(super::closed_in_line(closed))
                .collect();
            super::join_ranges(&mut p.written, more.iter().map(|&(_, a, b)| (a, b)));
            super::join_copy_ranges(&mut p.by_copy, more);
            if let Some(why) = rest_reason(&p, rest) {
                add(DEP_UNSENT, 1);
                said(
                    "sent_with_unsent_dependency",
                    format_args!("group {g} of {}: {}", call.bounds.len() - 1, reason_name(why)),
                );
            }
            if let Some(now) = now {
                add(PLAN_US, now.elapsed().as_micros() as u64);
            }
        }
        #[cfg(not(any(debug_assertions, feature = "diagnostics")))]
        let _ = (back, backs, closed);
    });
}

/// The interval's line every 5 s; called at each call with the switch on.
fn line_due() {
    static LINE_MS: AtomicU64 = AtomicU64::new(0);
    static SHOWN: Mutex<([u64; N], u64, u64)> = Mutex::new(([0; N], 0, 0));
    let now = super::now_ms();
    let last = LINE_MS.load(Relaxed);
    if now < last + 5_000 || LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let frame = crate::frame::current();
    let (d, frames, secs) = {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let d: [u64; N] = std::array::from_fn(|i| total[i].saturating_sub(shown.0[i]));
        let since = if shown.2 == 0 { FIRST_FRAME.load(Relaxed) } else { shown.1 };
        let secs = (if shown.2 == 0 { 0 } else { now.saturating_sub(shown.2) }) as f64 / 1e3;
        *shown = (total, frame, now.max(1));
        (d, frame.saturating_sub(since).max(1) as f64, secs)
    };
    say(&d, frames, &format!("last {secs:.0} s"));
}

fn say(d: &[u64; N], frames: f64, when: &str) {
    let per = |n: u64| n as f64 / frames;
    let ms = |us: u64| us as f64 / 1e3 / frames;
    let outside = if d[SUBMITS] == 0 {
        0.0
    } else {
        d[OUTSIDE_US] as f64 / 1e3 / d[SUBMITS] as f64
    };
    tracing::info!(
        "send as prepared (LARP_SEND_AS_PREPARED={}) {when}: frames={frames:.0} calls={} split_calls={} small_calls={} \
         groups_per_frame={:.2} sent_early_per_frame={:.2} ms_gained_per_frame={:.2} ({}) \
         outside_steps_ms_per_submission={outside:.3} submissions={} plan_check_ms_per_frame={:.3} \
         later_groups_waited_for_flights={} unmatched={}; cut-offs: named_twice={} run={} title_write={} read_refresh={} \
         read_fill={} read_host={} read_copy={} targets_missed={}; must be zero: order_violations={} \
         sent_with_unsent_dependency={}",
        name(mode()),
        d[CALLS],
        d[SPLIT],
        d[SMALL],
        per(d[GROUPS]),
        per(d[EARLY]),
        ms(d[ADVANCE_US]),
        if mode() == REPORT {
            "upper bound: planned groups' last list prepared to the send"
        } else {
            "early groups on the queue ahead of their call's last"
        },
        d[SUBMITS],
        ms(d[PLAN_US]),
        d[LATER_BLOCKED],
        d[UNMATCHED],
        d[CUT_TWICE],
        d[CUT_RUN],
        d[CUT_TITLE_WRITE],
        d[CUT_READ_REFRESH],
        d[CUT_READ_FILL],
        d[CUT_READ_HOST],
        d[CUT_READ_COPY],
        d[MISSED],
        d[ORDER_BAD],
        d[DEP_UNSENT],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_switch_defaults_live_supports_kill_switch_and_report_mode() {
        assert_eq!(parse_mode(None), LIVE);
        assert_eq!(parse_mode(Some("")), LIVE);
        assert_eq!(parse_mode(Some("1")), LIVE);
        assert_eq!(parse_mode(Some("on")), LIVE);
        assert_eq!(parse_mode(Some("report")), REPORT);
        assert_eq!(parse_mode(Some(" REPORT ")), REPORT);
        assert_eq!(parse_mode(Some("0")), OFF);
        assert_eq!(parse_mode(Some("off")), OFF);
        assert_eq!(parse_mode(Some("FALSE")), OFF);
        assert_eq!(parse_mode(Some("no")), OFF);

        assert_eq!(parse_parts_for(None, 0), 2);
        assert_eq!(parse_parts_for(None, 12), 2);
        assert_eq!(parse_parts_for(None, 13), 3);
        assert_eq!(parse_parts_for(None, 24), 3);
        assert_eq!(parse_parts_for(Some("1"), 24), 2);
        assert_eq!(parse_parts_for(Some("2"), 24), 2);
        assert_eq!(parse_parts_for(Some("3"), 8), 3);
        assert_eq!(parse_parts_for(Some("9"), 8), 3);
    }

    #[test]
    fn three_groups_only_above_twelve_logical_processors() {
        assert_eq!(parts_for(0), 2, "unknown");
        assert_eq!(parts_for(12), 2);
        assert_eq!(parts_for(13), 3);
        assert_eq!(parts_for(24), 3);
    }

    #[test]
    fn a_refused_quarter_cut_still_cuts_at_the_half() {
        // 8 lists of weight 40 (total 320 >= MIN_WEIGHT 256).
        // For 3 groups: quarter target = 80 (j=2), half target = 160 (j=4).
        // Cut at j=2 is refused because list 2 writes what list 0 reads;
        // the next closed boundary at j=3 is taken, then j=4 for the half cut.
        let mut sums: Vec<Summary> = (0..8)
            .map(|_| Summary { weight: 40, ..Default::default() })
            .collect();
        sums[0].reads.push((0, 0x10_0000, 0x10_0100, K_COPY));
        sums[2].title_writes.push((0x10_0000, 0x10_0100));
        assert_eq!(cut_bounds(&sums, 3), vec![0, 3, 4, 8]);
    }

    #[test]
    fn only_heavy_batches_are_split_at_title_list_boundaries() {
        let mut lists = [63, 64, 128].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_bounds(&lists, 3), [0, 3]);
        lists[0].weight += 1;
        assert_eq!(cut_bounds(&lists, 3), [0, 1, 2, 3]);
        assert_eq!(cut_bounds(&lists, 2), [0, 2, 3]);
    }

    #[test]
    fn duplicate_title_lists_keep_their_single_submission() {
        // The duplicate guard returns before the title lists are inspected.
        let list: This = std::ptr::dangling();
        assert_eq!(plan(&[list, list]).bounds, [0, 2]);
        let null: This = std::ptr::null();
        assert!(!has_duplicates(&[null, null, list]));
        assert!(has_duplicates(&[list, null, list]));
        // Exercise the >16-element FastSet path as well.
        let unique: Vec<This> = (1usize..=20).map(|i| (i * 16) as This).collect();
        assert!(!has_duplicates(&unique));
        let mut with_dup = unique.clone();
        with_dup[19] = with_dup[3];
        assert!(has_duplicates(&with_dup));
    }

    #[test]
    fn rejects_a_cut_with_a_dependency_in_either_direction() {
        let mut prefix = Prefix::default();
        prefix.take(&[Summary {
            reads: vec![(1, 10, 20, K_REFRESH)],
            writes: vec![(1, 30, 40)],
            ..Summary::default()
        }]);
        assert_eq!(rest_reason(&prefix, &[Summary { run: true, ..Summary::default() }]), Some(CUT_RUN));
        let write = Summary { title_writes: vec![(19, 22)], ..Summary::default() };
        assert_eq!(rest_reason(&prefix, &[write]), Some(CUT_TITLE_WRITE));
        for (kind, reason) in [
            (K_REFRESH, CUT_READ_REFRESH),
            (K_FILL, CUT_READ_FILL),
            (K_HOST, CUT_READ_HOST),
            (K_COPY, CUT_READ_COPY),
        ] {
            let read = Summary { reads: vec![(2, 35, 45, kind)], ..Summary::default() };
            assert_eq!(rest_reason(&prefix, &[read]), Some(reason));
        }
        // Same-copy refresh over own write and non-overlapping read are closed.
        let read = Summary {
            reads: vec![(1, 35, 45, K_REFRESH), (0, 40, 50, K_HOST)],
            ..Summary::default()
        };
        assert_eq!(rest_reason(&prefix, &[read]), None);
    }

    #[test]
    fn owner_zero_writes_block_any_copy_refresh_in_later_groups() {
        let mut prefix = Prefix::default();
        prefix.take(&[Summary {
            writes: vec![(0, 100, 200)],
            ..Summary::default()
        }]);
        let refresh = Summary {
            reads: vec![(42, 150, 180, K_REFRESH)],
            ..Summary::default()
        };
        assert_eq!(rest_reason(&prefix, &[refresh]), Some(CUT_READ_REFRESH));
    }

    #[test]
    fn skips_hazard_boundaries_and_cuts_at_next_closed_boundary_preserving_order() {
        // 4 lists, total weight = 400 (>= MIN_WEIGHT 256).
        // Target for 2 groups: 200.
        // List 0 writes [100, 200); List 1 reads [100, 200) via fill -> boundary 1.. is NOT closed.
        // Boundary 2.. has List 2 & 3 touching disjoint [500, 600) -> closed!
        let sums = vec![
            Summary { weight: 100, writes: vec![(1, 100, 200)], ..Summary::default() },
            Summary { weight: 100, reads: vec![(0, 100, 200, K_FILL)], ..Summary::default() },
            Summary { weight: 100, reads: vec![(0, 500, 600, K_HOST)], ..Summary::default() },
            Summary { weight: 100, writes: vec![(2, 700, 800)], ..Summary::default() },
        ];
        // For 3 groups: targets are [100, 200].
        // j=1 (weight 100 >= 100): rest [1..] reads [100, 200) written by prefix [0..1] -> rejected (CUT_READ_FILL).
        // j=2 (weight 200 >= 100): rest [2..] is disjoint from prefix [0..2] -> cut at 2! Advances both targets (100, 200).
        let bounds = cut_bounds(&sums, 3);
        assert_eq!(bounds, vec![0, 2, 4]);
        // Strict monotonic partition covering [0, n].
        assert_eq!(bounds.first(), Some(&0));
        assert_eq!(bounds.last(), Some(&sums.len()));
        assert!(bounds.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn setup_sync_or_unknown_run_in_tail_keeps_whole_batch_in_first_group() {
        let sums = vec![
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 100, run: true, ..Summary::default() },
        ];
        // Every candidate cut leaves the `run: true` list in `rest`, so none is closed.
        assert_eq!(cut_bounds(&sums, 3), vec![0, 4]);
    }

    #[test]
    fn setup_sync_in_first_list_still_allows_splitting_closed_tail() {
        let sums = vec![
            Summary { weight: 128, run: true, ..Summary::default() },
            Summary { weight: 128, ..Summary::default() },
            Summary { weight: 256, ..Summary::default() },
        ];
        // List 0 (`run: true`) stays in the first group; rest [1..] and [2..] have no `run`.
        assert_eq!(cut_bounds(&sums, 3), vec![0, 1, 2, 3]);
    }

    #[test]
    fn cut_bounds_into_reuses_prefix_and_bounds_scratch_across_calls() {
        let mut scratch = PlanScratch::default();
        let sums = vec![
            Summary { weight: 100, writes: vec![(1, 10, 20)], ..Summary::default() },
            Summary { weight: 100, reads: vec![(0, 100, 200, K_HOST)], ..Summary::default() },
            Summary { weight: 200, writes: vec![(2, 300, 400)], ..Summary::default() },
        ];
        cut_bounds_into(&sums, 3, &mut scratch.prefix, &mut scratch.bounds);
        assert_eq!(scratch.bounds, vec![0, 1, 2, 3]);
        let bounds_ptr = scratch.bounds.as_ptr();
        let written_ptr = scratch.prefix.written.as_ptr();

        // Second call with equal or smaller data reuses allocations without reallocating.
        // Total weight = 400 (target for 2 groups = 200), so list 0 (200) triggers cut at j=1.
        let sums2 = vec![
            Summary { weight: 200, writes: vec![(1, 50, 60)], ..Summary::default() },
            Summary { weight: 200, reads: vec![(0, 500, 600, K_FILL)], ..Summary::default() },
        ];
        cut_bounds_into(&sums2, 2, &mut scratch.prefix, &mut scratch.bounds);
        assert_eq!(scratch.bounds, vec![0, 1, 2]);
        assert_eq!(scratch.bounds.as_ptr(), bounds_ptr);
        assert_eq!(scratch.prefix.written.as_ptr(), written_ptr);
    }

    #[test]
    fn plan_ahead_cuts_handles_guards_and_records_split_counters() {
        let null: This = std::ptr::null();
        let list: This = std::ptr::dangling();
        let mut out = [99usize; MAX_BOUNDS];

        // Empty and single-element batches return 0 (unsplit) and bump CALLS + SMALL.
        let calls_before = TOTAL[CALLS].load(Relaxed);
        let small_before = TOTAL[SMALL].load(Relaxed);
        assert_eq!(plan_ahead_cuts(&[], &mut out), 0);
        assert_eq!(plan_ahead_cuts(&[list], &mut out), 0);
        assert_eq!(plan_ahead_cuts(&[null, null], &mut out), 0);
        assert!(TOTAL[CALLS].load(Relaxed) >= calls_before + 3);
        assert!(TOTAL[SMALL].load(Relaxed) >= small_before + 3);

        // Duplicate non-null title lists return 0 without dereferencing and bump CUT_TWICE.
        let twice_before = TOTAL[CUT_TWICE].load(Relaxed);
        assert_eq!(plan_ahead_cuts(&[list, list], &mut out), 0);
        assert!(TOTAL[CUT_TWICE].load(Relaxed) >= twice_before + 1);

        // Multi-group cut bounds copy cleanly into `out` and update SPLIT / GROUPS / EARLY.
        let split_before = TOTAL[SPLIT].load(Relaxed);
        let groups_before = TOTAL[GROUPS].load(Relaxed);
        let early_before = TOTAL[EARLY].load(Relaxed);
        let sums = [
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 100, ..Summary::default() },
            Summary { weight: 200, ..Summary::default() },
        ];
        let mut scratch = PlanScratch::default();
        cut_bounds_into(&sums, 3, &mut scratch.prefix, &mut scratch.bounds);
        let len = copy_ahead_bounds(&scratch.bounds, &mut out);
        assert_eq!(len, 4);
        assert_eq!(&out[..len], &[0, 1, 2, 3]);
        record_ahead_split_stats(len);
        assert!(TOTAL[SPLIT].load(Relaxed) >= split_before + 1);
        assert!(TOTAL[GROUPS].load(Relaxed) >= groups_before + 3);
        assert!(TOTAL[EARLY].load(Relaxed) >= early_before + 2);
    }

    #[test]
    fn parse_min_weight_calibrates_for_rebar_direct_and_respects_overrides() {
        assert_eq!(parse_min_weight(None, true), MIN_WEIGHT_DIRECT);
        assert_eq!(parse_min_weight(None, false), MIN_WEIGHT_LEGACY);
        assert_eq!(parse_min_weight(Some(""), true), 64);
        assert_eq!(parse_min_weight(Some(""), false), 256);
        assert_eq!(parse_min_weight(Some("96"), false), 96);
        assert_eq!(parse_min_weight(Some(" 48 "), true), 48);
        assert_eq!(parse_min_weight(Some("0"), true), 1);
        assert_eq!(parse_min_weight(Some("invalid"), true), 64);
        assert_eq!(parse_min_weight(Some("invalid"), false), 256);
    }

    #[test]
    fn enriched_rebar_weight_counts_textures_uploads_barriers_and_active_title_lists() {
        // Skippable / non-title empty list carries only base weight 1.
        assert_eq!(host_base_weight(0, 0, 0, 0, false), 1);
        // Active non-skippable title list adds +2 even when ReBAR eliminates copies.
        assert_eq!(host_base_weight(0, 0, 0, 0, true), 3);
        // Textures, uploads, barrier layout entries, and copies all contribute.
        assert_eq!(host_base_weight(4, 3, 2, 7, true), 1 + 4 + 3 + 2 + 7 + 2);

        // Under ReBAR direct min_weight (64), a 3-list batch with total weight 64 splits cleanly.
        let mut prefix = Prefix::default();
        let mut bounds = Vec::new();
        let light_rebar = [15, 16, 32].map(|weight| Summary { weight, ..Summary::default() });
        cut_bounds_with_min_into(&light_rebar, 3, MIN_WEIGHT_DIRECT, &mut prefix, &mut bounds);
        assert_eq!(bounds, [0, 3]);
        let mut heavy_rebar = light_rebar;
        heavy_rebar[0].weight += 1;
        cut_bounds_with_min_into(&heavy_rebar, 3, MIN_WEIGHT_DIRECT, &mut prefix, &mut bounds);
        assert_eq!(bounds, [0, 1, 2, 3]);

        // Also verify `HostList::barrier_entries_len` + `accumulate_host_summary` on mock list.
        let mut list = crate::host::rect_test_support::mock_host_list();
        assert_eq!(list.barrier_entries_len(), 0);
        list.mark_title();
        list.noted_barrier(); // makes list non-skippable
        let mut sum = Summary::default();
        accumulate_host_summary(&mut sum, &list, None);
        assert_eq!(sum.weight, 3, "active non-skippable title list weighs 1 + 2");
    }
}
