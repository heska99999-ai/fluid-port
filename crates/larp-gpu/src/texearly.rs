//! `LARP_TEX_EARLY` (upstream `larpcity/larp` PR `#3092` `852b90639`):
//! creates mip-handle host textures ahead of their upload drain on a single
//! dedicated worker thread (`larp-mips-textures`) with strict count (256) and
//! VRAM byte (64 MiB) undrained caps.
//!
//! Funnelling pre-creation through one thread avoids 16-way D3D12MA allocator
//! lock contention across DirectStorage completion threads while keeping
//! `Host::mips_send` free of texture-creation stalls during streaming.
//! Default ON; set `LARP_TEX_EARLY=0` or `LARP_TEX_EARLY=off` to disable.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Textures that wait to be made early, or made early wait for their drain,
/// at most: bounds what making early puts on the card ahead of the drain.
pub(crate) const EARLY_MOST: u64 = 256;

/// Bytes of textures made early and waiting for their drain, at most:
/// caps early VRAM usage regardless of texture dimensions.
pub(crate) const EARLY_BYTES_MOST: u64 = 64 << 20;

/// Parses `LARP_TEX_EARLY`: default ON; `0` / `off` / `false` / `no`
/// (case-insensitive, trimmed) disable early creation.
pub(crate) fn enabled_from(value: Option<&OsStr>) -> bool {
    value.and_then(|v| v.to_str()).map(str::trim).is_none_or(|v| {
        !matches!(
            v.to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

/// Whether `LARP_TEX_EARLY` is enabled (default: on).
#[inline]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = enabled_from(std::env::var_os("LARP_TEX_EARLY").as_deref());
        tracing::info!(
            on,
            "perf: early single-thread mip texture creation (LARP_TEX_EARLY)"
        );
        on
    })
}

/// What [`Ahead::give`] did with an item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Given {
    /// Queued in FIFO order behind previously queued items.
    Queued,
    /// The bounded queue is full; left to the drain.
    Full,
    /// The worker thread is not running; left to the drain.
    Stopped,
}

/// Work given from any thread and executed on one dedicated thread in FIFO
/// order, with a strict bound on queued items.
pub(crate) struct Ahead<T> {
    to: std::sync::mpsc::SyncSender<T>,
    name: &'static str,
    stop_said: AtomicBool,
}

impl<T: Send + 'static> Ahead<T> {
    /// Spawns a dedicated worker thread named `name` running `work` on each
    /// queued item, with at most `most` waiting. Invokes `on_panic` if a job
    /// panics and continues serving subsequent items.
    pub(crate) fn start(
        name: &'static str,
        most: usize,
        work: impl Fn(T) + Send + 'static,
        on_panic: impl Fn() + Send + 'static,
    ) -> Option<Ahead<T>> {
        let (to, from) = std::sync::mpsc::sync_channel::<T>(most);
        let run = move || {
            larp_tracy::thread_name(name);
            let mut panics = 0u64;
            while let Ok(thing) = from.recv() {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(thing))).is_err() {
                    panics += 1;
                    if panics == 1 {
                        tracing::error!(
                            "{name}: its work panicked; it goes on with the next (said once; counted)"
                        );
                    }
                    on_panic();
                }
            }
        };
        match std::thread::Builder::new().name(name.into()).spawn(run) {
            Ok(_) => Some(Ahead {
                to,
                name,
                stop_said: AtomicBool::new(false),
            }),
            Err(e) => {
                tracing::warn!(error = %e, "{name}: no thread of its own: its work is left undone");
                None
            }
        }
    }

    /// Enqueues `thing` without blocking.
    pub(crate) fn give(&self, thing: T) -> Given {
        match self.to.try_send(thing) {
            Ok(()) => Given::Queued,
            Err(std::sync::mpsc::TrySendError::Full(_)) => Given::Full,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                if !self.stop_said.swap(true, Relaxed) {
                    let name = self.name;
                    tracing::error!(
                        "{name}: its thread stopped: its work is left undone from here on (said once)"
                    );
                }
                Given::Stopped
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Slot for a texture created ahead of the drain: locked while creation runs
/// so a drain asking concurrently waits for that creation instead of making a
/// duplicate. A failed early creation (`None`) is not cached, so the drain can
/// retry later.
pub(crate) struct Early<T>(Mutex<EarlyState<T>>);

enum EarlyState<T> {
    Open,
    Made(T),
    Closed,
}

impl<T> Early<T> {
    pub(crate) fn new() -> Self {
        Early(Mutex::new(EarlyState::Open))
    }

    /// Creates the item with `make` unless already made or closed. `None` is
    /// not cached, leaving the slot open for retry.
    pub(crate) fn make(&self, make: impl FnOnce() -> Option<T>) -> MadeEarly {
        let mut state = lock(&self.0);
        if !matches!(*state, EarlyState::Open) {
            return MadeEarly::Already;
        }
        match make() {
            Some(made) => {
                *state = EarlyState::Made(made);
                MadeEarly::Made
            }
            None => MadeEarly::NotMade,
        }
    }

    /// Takes any early-created item (waiting if creation is in progress) and
    /// closes the slot so no future early creation can run.
    pub(crate) fn close(&self) -> Option<T> {
        self.close_timed().0
    }

    /// Like [`Early::close`], also reporting how long the caller waited if
    /// early creation was actively running.
    pub(crate) fn close_timed(&self) -> (Option<T>, Option<std::time::Duration>) {
        let (mut state, waited) = match self.0.try_lock() {
            Ok(state) => (state, None),
            Err(std::sync::TryLockError::Poisoned(e)) => (e.into_inner(), None),
            Err(std::sync::TryLockError::WouldBlock) => {
                let _zone = larp_tracy::zone!("texture events: a drain waits for one made early");
                let started = std::time::Instant::now();
                let state = lock(&self.0);
                (state, Some(started.elapsed()))
            }
        };
        let made = match std::mem::replace(&mut *state, EarlyState::Closed) {
            EarlyState::Made(made) => Some(made),
            _ => None,
        };
        (made, waited)
    }
}

/// Outcome of an early creation attempt.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MadeEarly {
    /// Created and stored for the drain to claim.
    Made,
    /// Host allocation failed (not cached; drain retries).
    NotMade,
    /// Already created or closed by a drain.
    Already,
}

/// Counts and peak watermarks of textures made early and not yet drained.
#[derive(Default)]
pub(crate) struct Undrained {
    now: AtomicU64,
    most: AtomicU64,
    bytes: AtomicU64,
    bytes_most: AtomicU64,
}

/// Snapshot of [`Undrained`] counters.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct UndrainedNow {
    pub(crate) count: u64,
    pub(crate) count_most: u64,
    pub(crate) bytes: u64,
    pub(crate) bytes_most: u64,
}

impl Undrained {
    pub(crate) const fn new() -> Self {
        Undrained {
            now: AtomicU64::new(0),
            most: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            bytes_most: AtomicU64::new(0),
        }
    }

    pub(crate) fn get(&self) -> UndrainedNow {
        UndrainedNow {
            count: self.now.load(Relaxed),
            count_most: self.most.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            bytes_most: self.bytes_most.load(Relaxed),
        }
    }

    /// Whether adding one more item of `bytes` stays within `most` items and
    /// `bytes_most` total bytes.
    pub(crate) fn has_room(&self, bytes: u64, most: u64, bytes_most: u64) -> bool {
        let now = self.get();
        now.count < most && now.bytes.saturating_add(bytes) <= bytes_most
    }

    fn add(&self, bytes: u64) {
        let now = self.now.fetch_add(1, Relaxed) + 1;
        self.most.fetch_max(now, Relaxed);
        let bytes = self.bytes.fetch_add(bytes, Relaxed) + bytes;
        self.bytes_most.fetch_max(bytes, Relaxed);
    }

    fn take(&self, bytes: u64) {
        self.now.fetch_sub(1, Relaxed);
        self.bytes.fetch_sub(bytes, Relaxed);
    }
}

/// State machine tracking one `Hosted` texture through [`Undrained`]:
/// `0` (idle) -> `1` (`EARLY_GIVEN`) -> `2` (`EARLY_UNDRAINED`) -> `3` (`EARLY_DONE`).
#[derive(Default)]
pub(crate) struct EarlyTrack(AtomicU8, AtomicU64);

const EARLY_GIVEN: u8 = 1;
const EARLY_UNDRAINED: u8 = 2;
const EARLY_DONE: u8 = 3;

impl EarlyTrack {
    /// Marks the item as queued for early creation; returns `false` if already
    /// queued or dealt with.
    pub(crate) fn give(&self) -> bool {
        self.0.compare_exchange(0, EARLY_GIVEN, Relaxed, Relaxed).is_ok()
    }

    /// Reverts a queued item that was not made early (e.g. queue/cap full) so
    /// it may be queued again later.
    pub(crate) fn not_given(&self) {
        let _ = self.0.compare_exchange(EARLY_GIVEN, 0, Relaxed, Relaxed);
    }

    /// Counts an early-created texture of `bytes` in `undrained` under
    /// [`Early`]'s lock before any drain can take it.
    pub(crate) fn made(&self, undrained: &Undrained, bytes: u64) {
        self.1.store(bytes, Relaxed);
        if self
            .0
            .compare_exchange(EARLY_GIVEN, EARLY_UNDRAINED, Ordering::Release, Relaxed)
            .is_ok()
        {
            undrained.add(bytes);
        }
    }

    /// Marks an item that was processed by the maker thread as finished so it
    /// is not re-queued.
    pub(crate) fn dealt_with(&self) {
        let _ = self.0.compare_exchange(EARLY_GIVEN, EARLY_DONE, Relaxed, Relaxed);
    }

    /// Releases the item's count and bytes from `undrained` upon drain or drop.
    pub(crate) fn drained(&self, undrained: &Undrained) {
        if self
            .0
            .compare_exchange(EARLY_UNDRAINED, EARLY_DONE, Ordering::Acquire, Relaxed)
            .is_ok()
        {
            undrained.take(self.1.load(Relaxed));
        }
    }
}

/// Runs `make` under `early`'s lock and records its byte footprint in
/// `undrained` via `track` before releasing the lock, ensuring a concurrent
/// drain that claims and drains the item sees it already accounted for.
pub(crate) fn make_early_counted<T>(
    early: &Early<T>,
    track: &EarlyTrack,
    undrained: &Undrained,
    make: impl FnOnce() -> Option<T>,
    bytes: impl FnOnce(&T) -> u64,
) -> MadeEarly {
    early.make(|| {
        let made = make()?;
        track.made(undrained, bytes(&made));
        Some(made)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicU32;
    use std::sync::{Arc, Mutex, OnceLock, mpsc};
    use std::time::Duration;

    fn counts(u: &Undrained) -> (u64, u64) {
        let now = u.get();
        (now.count, now.count_most)
    }

    #[test]
    fn env_switch_defaults_on_and_honors_kill_switches() {
        assert!(enabled_from(None));
        for on in ["1", "on", "ON", "true", "yes", "", " 1 "] {
            assert!(enabled_from(Some(OsStr::new(on))), "{on:?}");
        }
        for off in ["0", "off", "OFF", "false", "no", " 0 ", "\toff\r\n"] {
            assert!(!enabled_from(Some(OsStr::new(off))), "{off:?}");
        }
    }

    #[test]
    fn work_given_from_many_threads_is_done_on_one_in_each_givers_order() {
        let done: Arc<Mutex<Vec<(std::thread::ThreadId, usize, usize)>>> = Arc::default();
        let (finished, all_done) = mpsc::channel();
        let ahead = {
            let done = done.clone();
            Ahead::start(
                "ahead-test",
                16 * 500,
                move |(giver, n): (usize, usize)| {
                    let mut done = done.lock().unwrap();
                    done.push((std::thread::current().id(), giver, n));
                    if done.len() == 16 * 500 {
                        finished.send(()).unwrap();
                    }
                },
                || {},
            )
            .expect("a thread")
        };
        let ahead = Arc::new(ahead);
        let givers: Vec<_> = (0..16)
            .map(|giver| {
                let ahead = ahead.clone();
                std::thread::spawn(move || {
                    for n in 0..500 {
                        assert_eq!(ahead.give((giver, n)), Given::Queued);
                    }
                    std::thread::current().id()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        all_done
            .recv_timeout(Duration::from_secs(10))
            .expect("all done");
        let done = done.lock().unwrap();
        assert_eq!(done.len(), 16 * 500);
        let worker = done[0].0;
        assert!(done.iter().all(|&(t, _, _)| t == worker), "all on one thread");
        assert!(
            !givers.contains(&worker) && worker != std::thread::current().id(),
            "not a giver's thread"
        );
        for giver in 0..16 {
            let order: Vec<usize> = done
                .iter()
                .filter(|d| d.1 == giver)
                .map(|d| d.2)
                .collect();
            assert_eq!(order, (0..500).collect::<Vec<_>>(), "giver {giver} in order");
        }
    }

    #[test]
    fn past_the_most_waiting_a_thing_is_not_taken() {
        let (go, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let (done, all_done) = mpsc::channel();
        let ahead = Ahead::start(
            "ahead-test-most",
            2,
            move |n: u32| {
                wait.lock().unwrap().recv().unwrap();
                done.send(n).unwrap();
            },
            || {},
        )
        .expect("a thread");
        let given: Vec<Given> = (0..8).map(|n| ahead.give(n)).collect();
        let queued = given.iter().filter(|&&g| g == Given::Queued).count();
        assert!((2..=3).contains(&queued), "{given:?}");
        assert!(given[queued..].iter().all(|&g| g == Given::Full), "{given:?}");
        for _ in 0..queued {
            go.send(()).unwrap();
        }
        let ten = Duration::from_secs(10);
        let got: Vec<u32> = (0..queued)
            .map(|_| all_done.recv_timeout(ten).unwrap())
            .collect();
        assert_eq!(got, (0..queued as u32).collect::<Vec<_>>());
    }

    #[test]
    fn a_panic_in_the_work_does_not_stop_the_thread() {
        let (done, all_done) = mpsc::channel();
        let panics = Arc::new(AtomicU32::new(0));
        let panics_cb = panics.clone();
        let ahead = Ahead::start(
            "ahead-test-panic",
            4,
            move |n: u32| {
                if n == 0 {
                    panic!("the work panics");
                }
                done.send(n).unwrap();
            },
            move || {
                panics_cb.fetch_add(1, Relaxed);
            },
        )
        .expect("a thread");
        assert_eq!(ahead.give(0), Given::Queued);
        assert_eq!(ahead.give(1), Given::Queued);
        assert_eq!(all_done.recv_timeout(Duration::from_secs(10)).unwrap(), 1);
        assert_eq!(panics.load(Relaxed), 1);
        assert_eq!(ahead.give(2), Given::Queued);
        assert_eq!(all_done.recv_timeout(Duration::from_secs(10)).unwrap(), 2);
    }

    #[test]
    fn a_failed_making_early_is_not_kept_and_the_drain_makes_it() {
        let early = Early::new();
        let made: OnceLock<Option<u32>> = OnceLock::new();
        assert_eq!(early.make(|| None), MadeEarly::NotMade);
        assert!(made.get().is_none(), "the failure is not kept");
        let drained = made.get_or_init(|| early.close().or(Some(7)));
        assert_eq!(*drained, Some(7));
        assert_eq!(
            early.make(|| Some(1)),
            MadeEarly::Already,
            "none made early once the drain took it"
        );
    }

    #[test]
    fn one_made_early_after_a_failure_is_what_the_drain_takes() {
        let early = Early::new();
        assert_eq!(early.make(|| None), MadeEarly::NotMade);
        assert_eq!(early.make(|| Some(3)), MadeEarly::Made);
        assert_eq!(early.make(|| Some(4)), MadeEarly::Already);
        assert_eq!(early.close(), Some(3));
        assert_eq!(early.close(), None);
    }

    #[test]
    fn a_drain_done_before_the_maker_says_so_leaves_none_counted() {
        let early = Arc::new(Early::new());
        let track = Arc::new(EarlyTrack::default());
        let undrained = Arc::new(Undrained::new());
        assert!(track.give());
        let (returned, has_returned) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let maker = {
            let (early, track, undrained) = (early.clone(), track.clone(), undrained.clone());
            std::thread::spawn(move || {
                let made = make_early_counted(&early, &track, &undrained, || Some(5u32), |_| 10);
                returned.send(made).unwrap();
                wait.recv().unwrap();
                track.dealt_with();
            })
        };
        assert_eq!(has_returned.recv().unwrap(), MadeEarly::Made);
        assert_eq!(counts(&undrained), (1, 1), "counted at its making");
        assert_eq!(undrained.get().bytes, 10);
        assert_eq!(early.close(), Some(5));
        track.drained(&undrained);
        assert_eq!(counts(&undrained).0, 0);
        assert_eq!(undrained.get().bytes, 0);
        go.send(()).unwrap();
        maker.join().unwrap();
        assert_eq!(counts(&undrained), (0, 1), "not counted again after its drain");
        assert_eq!(undrained.get().bytes, 0);
        assert!(!track.give(), "not given again");
        let (early, track) = (Early::new(), EarlyTrack::default());
        assert!(track.give());
        assert_eq!(
            make_early_counted(&early, &track, &undrained, || Some(6u32), |_| 20),
            MadeEarly::Made
        );
        track.dealt_with();
        assert_eq!(counts(&undrained).0, 1);
        assert_eq!(undrained.get().bytes, 20);
        assert_eq!(early.close(), Some(6));
        track.drained(&undrained);
        assert_eq!(counts(&undrained), (0, 1));
        assert_eq!((undrained.get().bytes, undrained.get().bytes_most), (0, 20));
    }

    #[test]
    fn only_one_made_early_is_counted() {
        let undrained = Undrained::new();
        let (early, track) = (Early::<u32>::new(), EarlyTrack::default());
        assert!(track.give());
        assert_eq!(
            make_early_counted(&early, &track, &undrained, || None, |_| 1),
            MadeEarly::NotMade
        );
        track.dealt_with();
        assert_eq!(early.close(), None);
        assert_eq!(
            make_early_counted(&early, &track, &undrained, || Some(1), |_| 1),
            MadeEarly::Already
        );
        track.drained(&undrained);
        assert_eq!(counts(&undrained), (0, 0));
        assert_eq!(undrained.get().bytes_most, 0);
    }

    #[test]
    fn the_bytes_made_early_stay_within_the_budget_whatever_their_sizes() {
        let undrained = Undrained::new();
        let sizes = [64 << 10, 1 << 20, 22 << 20, 256 << 10, 9 << 20];
        let mut waiting: VecDeque<(Early<u64>, EarlyTrack)> = Default::default();
        let (mut let_in, mut held) = (0, 0);
        for n in 0..600usize {
            let bytes = sizes[n % sizes.len()];
            let (early, track) = (Early::new(), EarlyTrack::default());
            assert!(track.give());
            if undrained.has_room(bytes, EARLY_MOST, EARLY_BYTES_MOST) {
                let made = make_early_counted(&early, &track, &undrained, || Some(bytes), |&b| b);
                assert_eq!(made, MadeEarly::Made);
                track.dealt_with();
                waiting.push_back((early, track));
                let_in += 1;
            } else {
                track.not_given();
                held += 1;
            }
            let now = undrained.get();
            assert!(now.bytes <= EARLY_BYTES_MOST, "{now:?} after {n}");
            assert!(now.count <= EARLY_MOST);
            if n % 3 == 0
                && let Some((early, track)) = waiting.pop_front()
            {
                assert!(early.close().is_some());
                track.drained(&undrained);
            }
        }
        assert!(let_in > 0 && held > 0, "{let_in} let in, {held} held");
        let most = undrained.get().bytes_most;
        assert!(most <= EARLY_BYTES_MOST && most > EARLY_BYTES_MOST / 2, "{most}");
        assert!(!Undrained::new().has_room(EARLY_BYTES_MOST + 1, EARLY_MOST, EARLY_BYTES_MOST));
        for (early, track) in waiting.drain(..) {
            assert!(early.close().is_some());
            track.drained(&undrained);
        }
        assert_eq!((undrained.get().count, undrained.get().bytes), (0, 0));
    }

    #[test]
    fn a_drain_asking_while_one_is_made_early_waits_for_it() {
        let early = Arc::new(Early::new());
        let makings = Arc::new(AtomicU32::new(0));
        let (started, has_started) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let maker = {
            let (early, makings) = (early.clone(), makings.clone());
            std::thread::spawn(move || {
                early.make(|| {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    makings.fetch_add(1, Relaxed);
                    Some(5)
                })
            })
        };
        has_started.recv().unwrap();
        let made: Arc<OnceLock<Option<u32>>> = Arc::default();
        let drain = {
            let (early, made, makings) = (early.clone(), made.clone(), makings.clone());
            std::thread::spawn(move || {
                let mut waited = None;
                let made = *made.get_or_init(|| {
                    let (early, w) = early.close_timed();
                    waited = w;
                    early.or_else(|| {
                        makings.fetch_add(1, Relaxed);
                        Some(9)
                    })
                });
                (made, waited)
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!drain.is_finished(), "the drain waits for the making early");
        go.send(()).unwrap();
        assert_eq!(maker.join().unwrap(), MadeEarly::Made);
        let (made, waited) = drain.join().unwrap();
        assert_eq!(made, Some(5), "the drain took the one made early");
        assert!(
            waited.is_some_and(|w| w >= Duration::from_millis(40)),
            "its wait is timed: {waited:?}"
        );
        assert_eq!(makings.load(Relaxed), 1, "made once");
    }
}
