//! `LARP_HEAP_DIRECT` / `LARP_OBJECT_DIRECT` guard and submission cut state
//! (originally by Nipeno, `RicerBoy/DropItLikeItsHot#289`, GPL-3.0; native
//! Windows NVIDIA default guard from upstream `9a0676738b`).
//!
//! Default policy: ON on native Windows discrete NVIDIA GPUs with
//! `GPUUploadHeapSupported` (large BAR / Windows 11 24H2+), OFF on AMD/Intel
//! and Wine/Proton unless explicitly opted in (`=1`). Set `=0` (or `off`/`false`)
//! to force the copy queue anywhere.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Resolves `LARP_HEAP_DIRECT` / `LARP_OBJECT_DIRECT` given env value and
/// whether the host is a validated native Windows discrete NVIDIA GPU.
pub(crate) fn direct_from(value: Option<&str>, validated: bool) -> bool {
    match value.map(str::trim) {
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") => false,
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true") => true,
        _ => validated,
    }
}

/// `LARP_HEAP_DIRECT`: whether the fed heap is requested in CPU-mapped card
/// memory (`D3D12_HEAP_TYPE_GPU_UPLOAD`). On by default on native Windows
/// discrete NVIDIA; opt-in elsewhere; `=0` disables anywhere. Hosts without
/// GPU upload heaps fall back to the copy queue regardless.
pub(crate) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    let Some(host) = crate::host::host_if_initialized() else {
        return false;
    };
    let validated = host.is_discrete_nvidia() && !crate::host::on_wine();
    *ON.get_or_init(|| direct_from(std::env::var("LARP_HEAP_DIRECT").ok().as_deref(), validated))
}

/// Whether the fed heap may be made in CPU-mapped card memory: requires
/// D3D12 GPU upload heap support (`D3D12_FEATURE_D3D12_OPTIONS16::GPUUploadHeapSupported`).
pub(crate) fn mapped_heap_allowed(upload_heaps: bool) -> bool {
    upload_heaps
}

/// Whether a write in place is safe for a buffer object whose marks are `copy`
/// and `direct`, with submissions up to `cut` cut and up to `finished` done.
pub(crate) fn may_write(copy: u64, direct: u64, finished: u64, cut: u64) -> bool {
    let copy_landed = copy <= finished;
    let seen_in_flight = direct > finished && direct <= cut;
    copy_landed && !seen_in_flight
}

/// The newest host submission past its cut ([`cut_locked`]).
static CUT: AtomicU64 = AtomicU64::new(0);

/// Submission `number` is past its last take of buffer objects' uploads:
/// from here on a write in place is first seen by the next submission.
pub(super) fn cut_locked(number: u64) {
    CUT.fetch_max(number, Relaxed);
}

/// The newest host submission past its cut ([`cut_locked`]).
pub(super) fn cut_now() -> u64 {
    CUT.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::{direct_from, mapped_heap_allowed, may_write};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    const SPAN: usize = 64 << 10;
    const PENDING: u64 = u64::MAX;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Verdict {
        InPlace,
        CopyPending,
        InFlight,
    }

    struct Marks {
        copy: Box<[AtomicU64]>,
        direct: Box<[AtomicU64]>,
    }

    fn stripes_of(from: usize, to: usize) -> std::ops::RangeInclusive<usize> {
        from / SPAN..=(to - 1) / SPAN
    }

    impl Marks {
        fn new(heap_len: usize) -> Marks {
            let stripes = heap_len.div_ceil(SPAN);
            Marks {
                copy: (0..stripes).map(|_| AtomicU64::new(PENDING)).collect(),
                direct: (0..stripes).map(|_| AtomicU64::new(0)).collect(),
            }
        }

        fn check(&self, from: usize, to: usize, finished: u64, cut: u64) -> Verdict {
            let mut verdict = Verdict::InPlace;
            for s in stripes_of(from, to) {
                let (Some(c), Some(d)) = (self.copy.get(s), self.direct.get(s)) else { return Verdict::CopyPending };
                let (c, d) = (c.load(Relaxed), d.load(Relaxed));
                if !may_write(c, d, finished, cut) {
                    if c > finished {
                        return Verdict::CopyPending;
                    }
                    verdict = Verdict::InFlight;
                }
            }
            verdict
        }

        fn wrote(&self, from: usize, to: usize, cut: u64) {
            for s in stripes_of(from, to) {
                if let Some(d) = self.direct.get(s) {
                    d.fetch_max(cut + 1, Relaxed);
                }
            }
        }

        fn queued(&self, from: usize, to: usize) {
            for s in stripes_of(from, to) {
                if let Some(c) = self.copy.get(s) {
                    c.store(PENDING, Relaxed);
                }
            }
        }

        fn sent(&self, ranges: impl Iterator<Item = (u64, u64)>, number: u64) {
            for (at, len) in ranges.filter(|&(_, len)| len > 0) {
                for s in stripes_of(at as usize, (at + len) as usize) {
                    if let Some(c) = self.copy.get(s) {
                        c.store(number, Relaxed);
                    }
                }
            }
        }
    }

    #[test]
    fn direct_default_follows_native_windows_nvidia_guard() {
        assert!(direct_from(None, true));
        assert!(direct_from(Some("1"), true));
        assert!(direct_from(Some(""), true));
        assert!(!direct_from(Some("0"), true));
        assert!(!direct_from(Some("off"), true));
        assert!(!direct_from(Some("false"), true));
        assert!(!direct_from(None, false));
        assert!(!direct_from(Some(""), false));
        assert!(direct_from(Some("1"), false));
        assert!(direct_from(Some("on"), false));
        assert!(direct_from(Some("true"), false));
        assert!(!direct_from(Some("0"), false));
    }

    #[test]
    fn a_pending_copy_keeps_the_stripe_queued() {
        assert!(!may_write(10, 0, 9, 9));
        assert!(!may_write(10, 0, 9, 12));
        assert!(may_write(10, 0, 10, 12));
        assert!(!may_write(PENDING, 0, u64::MAX - 1, u64::MAX - 1));
    }

    #[test]
    fn a_submission_in_flight_that_sees_the_stripe_keeps_it_queued() {
        assert!(!may_write(0, 7, 6, 7));
        assert!(may_write(0, 7, 6, 6));
        assert!(may_write(0, 7, 7, 9));
    }

    #[test]
    fn untouched_stripes_are_written_in_place() {
        assert!(may_write(0, 0, 0, 0));
        assert!(may_write(3, 2, 5, 8));
    }

    #[test]
    fn a_copy_not_cut_yet_holds_past_finished_submissions() {
        let m = Marks::new(4 * SPAN);
        m.sent([(0, 4 * SPAN as u64)].into_iter(), 10);
        m.queued(SPAN + 5, SPAN + 9);
        assert_eq!(m.check(SPAN, SPAN + 16, 11, 11), Verdict::CopyPending);
        assert_eq!(m.check(0, 16, 11, 11), Verdict::InPlace);
        m.sent([((SPAN + 5) as u64, 4)].into_iter(), 12);
        assert_eq!(m.check(SPAN, SPAN + 16, 11, 12), Verdict::CopyPending);
        assert_eq!(m.check(SPAN, SPAN + 16, 12, 12), Verdict::InPlace);
        assert_eq!(m.check(SPAN - 4, SPAN + 4, 11, 12), Verdict::CopyPending);
    }

    #[test]
    fn the_first_fill_holds_every_stripe_until_it_has_run() {
        let m = Marks::new(3 * SPAN + 1);
        assert_eq!(m.check(0, 1, 50, 50), Verdict::CopyPending);
        assert_eq!(m.check(3 * SPAN, 3 * SPAN + 1, 50, 50), Verdict::CopyPending);
        m.sent([(0, (3 * SPAN + 1) as u64)].into_iter(), 51);
        assert_eq!(m.check(0, 3 * SPAN + 1, 50, 51), Verdict::CopyPending);
        assert_eq!(m.check(0, 3 * SPAN + 1, 51, 51), Verdict::InPlace);
        assert_eq!(m.check(4 * SPAN, 4 * SPAN + 1, 51, 51), Verdict::CopyPending);
    }

    #[test]
    fn a_write_in_place_holds_its_stripe_while_its_first_viewer_runs() {
        let m = Marks::new(2 * SPAN);
        m.sent([(0, 2 * SPAN as u64)].into_iter(), 1);
        m.wrote(10, 20, 7);
        assert_eq!(m.check(0, 30, 7, 7), Verdict::InPlace);
        assert_eq!(m.check(0, 30, 7, 8), Verdict::InFlight);
        assert_eq!(m.check(SPAN, SPAN + 30, 7, 8), Verdict::InPlace);
        assert_eq!(m.check(0, 30, 8, 9), Verdict::InPlace);
        m.wrote(10, 20, 9);
        m.queued(0, 4);
        assert_eq!(m.check(0, 30, 9, 10), Verdict::CopyPending);
    }

    #[test]
    fn no_upload_heaps_falls_back_to_the_copy_queue() {
        assert!(!mapped_heap_allowed(false));
        assert!(mapped_heap_allowed(true));
    }
}
