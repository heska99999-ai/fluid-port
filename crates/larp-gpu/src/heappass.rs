//! Fast heap buffer-view pass (`LARP_FAST_HEAP_PASS`, `LARP_HEAP_HELD_SNAP`):
//! sharded copy-on-write snapshot of GPU-owned (`only_held`) copies tracked by
//! `draw::State::heap_buffers` so the once-per-frame pass holds ~6,000+ owned
//! copies with a single `Arc<HeapHeldSet>` clone instead of inserting, hashing,
//! cloning, and dropping thousands of `FastMap` entries on every frame.

use std::ffi::OsStr;
use std::sync::{Arc, OnceLock};

use crate::host::{FastMap, FastSet};

/// Number of sharded buckets in [`HeapHeldSet`] so adding/removing a single
/// span in `draw::Picks` only rebuilds ~1/64 of the tracked owned copies while
/// the remaining 63 buckets stay shared via `Arc::clone`.
pub(crate) const HEAP_HELD_BUCKETS: usize = 64;

/// Maps a host-copy pointer key (`Arc::as_ptr(shadow) as usize`) to one of
/// [`HEAP_HELD_BUCKETS`] shards.
#[inline]
pub(crate) fn heap_held_bucket(key: usize) -> usize {
    (((key >> 6).wrapping_mul(0x9e37_79b9_7f4a_7c15usize)) >> (usize::BITS - 6))
        & (HEAP_HELD_BUCKETS - 1)
}

/// Parses a default-ON boolean env var (`0` / `off` / `false` / `no` disable,
/// case-insensitive, trimmed).
pub(crate) fn flag_on_default_true(value: Option<&OsStr>) -> bool {
    value.and_then(|v| v.to_str()).map(str::trim).is_none_or(|v| {
        !matches!(
            v.to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

/// `LARP_FAST_HEAP_PASS=0`/`off` disables batched `HostList::refresh_heap_spans`
/// (and `LARP_HEAP_HELD_SNAP`), falling back to per-span `Shadow::refresh`
/// calls (default: on).
#[inline]
pub(crate) fn fast_heap_pass() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on_default_true(std::env::var_os("LARP_FAST_HEAP_PASS").as_deref());
        tracing::info!(on, "perf: batched heap buffer-view pass (LARP_FAST_HEAP_PASS)");
        on
    })
}

/// `LARP_HEAP_HELD_SNAP=0`/`off` disables the sharded copy-on-write
/// `HeapHeldSet` snapshot path in release builds, keeping batched
/// `HostList::refresh_heap_spans` when `LARP_FAST_HEAP_PASS` is on
/// (default: on).
#[inline]
#[cfg(not(feature = "diagnostics"))]
pub(crate) fn heap_held_snap() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on_default_true(std::env::var_os("LARP_HEAP_HELD_SNAP").as_deref());
        tracing::info!(
            on,
            "perf: sharded copy-on-write heap held snapshot (LARP_HEAP_HELD_SNAP)"
        );
        on
    })
}

/// Projection of a span copy needed by [`HeldTracker`] to partition owned
/// copies from mirrored copies and track uploaded buffer objects.
pub(crate) trait HeapSpanCopy {
    fn is_only_held(&self) -> bool;
    fn uploaded_object(&self) -> Option<&Arc<crate::bufobj::Object>>;
}

impl HeapSpanCopy for crate::shadow::Shadow {
    #[inline]
    fn is_only_held(&self) -> bool {
        self.only_held()
    }

    #[inline]
    fn uploaded_object(&self) -> Option<&Arc<crate::bufobj::Object>> {
        self.uploaded_object()
    }
}

#[cfg(test)]
impl HeapSpanCopy for u32 {
    fn is_only_held(&self) -> bool {
        false
    }

    fn uploaded_object(&self) -> Option<&Arc<crate::bufobj::Object>> {
        None
    }
}

/// One bucket of an immutable [`HeapHeldSet`] snapshot.
pub(crate) struct HeapHeldBucket<T = crate::shadow::Shadow> {
    pub(crate) shadows: Vec<Arc<T>>,
    pub(crate) keys: FastSet<usize>,
    pub(crate) uploaded: Vec<Arc<crate::bufobj::Object>>,
}

impl<T> Default for HeapHeldBucket<T> {
    fn default() -> Self {
        Self {
            shadows: Vec::new(),
            keys: FastSet::default(),
            uploaded: Vec::new(),
        }
    }
}

/// Shared copy-on-write snapshot of all `only_held` (GPU-owned / fed /
/// uploaded) copies tracked by `draw::Picks`, plus any non-owned spans that
/// require `Step::Refresh`.
pub(crate) struct HeapHeldSet<T = crate::shadow::Shadow> {
    pub(crate) buckets: [Arc<HeapHeldBucket<T>>; HEAP_HELD_BUCKETS],
    pub(crate) non_owned: Vec<(Arc<T>, u64, u64)>,
    /// Bitmask of buckets whose `uploaded` list is non-empty, so
    /// `HostList::refresh_heap_held` inspects only buckets with buffer objects.
    pub(crate) uploaded_buckets: u64,
    pub(crate) total_owned: usize,
}

impl<T> HeapHeldSet<T> {
    #[inline]
    pub(crate) fn contains(&self, key: usize) -> bool {
        self.buckets[heap_held_bucket(key)].keys.contains(&key)
    }

    /// Whether `self` and `other` share at least one owned copy key.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        if std::ptr::eq(self, other) {
            return self.total_owned > 0;
        }
        if self.total_owned == 0 || other.total_owned == 0 {
            return false;
        }
        for i in 0..HEAP_HELD_BUCKETS {
            let a = &self.buckets[i];
            let b = &other.buckets[i];
            if a.keys.is_empty() || b.keys.is_empty() {
                continue;
            }
            if Arc::ptr_eq(a, b) {
                return true;
            }
            let (small, big) = if a.keys.len() <= b.keys.len() {
                (&a.keys, &b.keys)
            } else {
                (&b.keys, &a.keys)
            };
            if small.iter().any(|k| big.contains(k)) {
                return true;
            }
        }
        false
    }

    pub(crate) fn iter_keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.buckets.iter().flat_map(|b| b.keys.iter().copied())
    }
}

/// Incremental sharded builder for [`HeapHeldSet`] maintained alongside
/// `draw::Picks::spans`.
///
/// Mutating bucket `b` immediately drops `cached_buckets[b]` and `snap` so
/// removed `Arc<T>` copies are released promptly while all untouched buckets
/// remain cached and are shared via `Arc::clone` on the next [`Self::snapshot`].
pub(crate) struct HeldTracker<T = crate::shadow::Shadow> {
    owned_buckets: [FastMap<usize, Arc<T>>; HEAP_HELD_BUCKETS],
    cached_buckets: [Option<Arc<HeapHeldBucket<T>>>; HEAP_HELD_BUCKETS],
    non_owned: FastMap<usize, (Arc<T>, u64, u64)>,
    cached_non_owned: Option<Vec<(Arc<T>, u64, u64)>>,
    snap: Option<Arc<HeapHeldSet<T>>>,
}

impl<T> Default for HeldTracker<T> {
    fn default() -> Self {
        Self {
            owned_buckets: std::array::from_fn(|_| FastMap::default()),
            cached_buckets: std::array::from_fn(|_| None),
            non_owned: FastMap::default(),
            cached_non_owned: None,
            snap: None,
        }
    }
}

impl<T: HeapSpanCopy> HeldTracker<T> {
    /// Records a newly added copy span in `Picks::spans`.
    pub(crate) fn insert_copy(&mut self, key: usize, copy: &Arc<T>, from: u64, to: u64) {
        if copy.is_only_held() {
            let b = heap_held_bucket(key);
            self.owned_buckets[b].insert(key, Arc::clone(copy));
            self.cached_buckets[b] = None;
            self.snap = None;
        } else {
            self.non_owned.insert(key, (Arc::clone(copy), from, to));
            self.cached_non_owned = None;
            self.snap = None;
        }
    }

    /// Updates the outer bounds of an existing copy span; a no-op for owned
    /// copies (whose snapshot membership does not depend on byte range).
    pub(crate) fn update_bounds(&mut self, key: usize, copy: &T, from: u64, to: u64) {
        if copy.is_only_held() {
            return;
        }
        if let Some(entry) = self.non_owned.get_mut(&key)
            && (entry.1 != from || entry.2 != to)
        {
            entry.1 = from;
            entry.2 = to;
            self.cached_non_owned = None;
            self.snap = None;
        }
    }

    /// Removes a copy whose last view slot left `Picks::spans`.
    pub(crate) fn remove_copy(&mut self, key: usize, copy: &T) {
        if copy.is_only_held() {
            let b = heap_held_bucket(key);
            if self.owned_buckets[b].remove(&key).is_some() {
                self.cached_buckets[b] = None;
                self.snap = None;
            }
        } else if self.non_owned.remove(&key).is_some() {
            self.cached_non_owned = None;
            self.snap = None;
        }
    }

    /// Returns an immutable [`HeapHeldSet`] snapshot, rebuilding only buckets
    /// mutated since the previous snapshot.
    pub(crate) fn snapshot(&mut self) -> Arc<HeapHeldSet<T>> {
        if let Some(snap) = &self.snap {
            return Arc::clone(snap);
        }
        for b in 0..HEAP_HELD_BUCKETS {
            if self.cached_buckets[b].is_none() {
                let src = &self.owned_buckets[b];
                let mut bucket = HeapHeldBucket {
                    shadows: Vec::with_capacity(src.len()),
                    keys: FastSet::with_capacity_and_hasher(src.len(), Default::default()),
                    uploaded: Vec::new(),
                };
                for (&k, copy) in src {
                    bucket.keys.insert(k);
                    bucket.shadows.push(Arc::clone(copy));
                    if let Some(obj) = copy.uploaded_object() {
                        bucket.uploaded.push(Arc::clone(obj));
                    }
                }
                self.cached_buckets[b] = Some(Arc::new(bucket));
            }
        }
        let non_owned = self
            .cached_non_owned
            .get_or_insert_with(|| self.non_owned.values().cloned().collect())
            .clone();
        let buckets: [Arc<HeapHeldBucket<T>>; HEAP_HELD_BUCKETS] = std::array::from_fn(|b| {
            Arc::clone(self.cached_buckets[b].as_ref().expect("populated above"))
        });
        let mut uploaded_buckets = 0u64;
        let mut total_owned = 0usize;
        for (b, bucket) in buckets.iter().enumerate() {
            total_owned += bucket.keys.len();
            if !bucket.uploaded.is_empty() {
                uploaded_buckets |= 1u64 << b;
            }
        }
        let snap = Arc::new(HeapHeldSet {
            buckets,
            non_owned,
            uploaded_buckets,
            total_owned,
        });
        self.snap = Some(Arc::clone(&snap));
        snap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCopy {
        id: u32,
        owned: bool,
    }

    impl HeapSpanCopy for MockCopy {
        fn is_only_held(&self) -> bool {
            self.owned
        }

        fn uploaded_object(&self) -> Option<&Arc<crate::bufobj::Object>> {
            None
        }
    }

    #[test]
    fn flag_on_default_true_parses_default_and_kill_switches() {
        assert!(flag_on_default_true(None));
        for on in ["1", "on", "ON", "true", "yes", "", " 1 "] {
            assert!(
                flag_on_default_true(Some(OsStr::new(on))),
                "{on:?} should stay on"
            );
        }
        for off in ["0", "off", "OFF", "false", "FALSE", "no", " 0 ", "\toff\r\n"] {
            assert!(
                !flag_on_default_true(Some(OsStr::new(off))),
                "{off:?} should turn off"
            );
        }
    }

    #[test]
    fn held_tracker_reuses_untouched_buckets_and_releases_removed_arcs() {
        let mut tracker = HeldTracker::<MockCopy>::default();
        let owned_a = Arc::new(MockCopy { id: 1, owned: true });
        let owned_b = Arc::new(MockCopy { id: 2, owned: true });
        let mirrored = Arc::new(MockCopy { id: 3, owned: false });

        let key_a = Arc::as_ptr(&owned_a) as usize;
        let key_b = Arc::as_ptr(&owned_b) as usize;
        let key_m = Arc::as_ptr(&mirrored) as usize;

        tracker.insert_copy(key_a, &owned_a, 0, 100);
        tracker.insert_copy(key_b, &owned_b, 0, 200);
        tracker.insert_copy(key_m, &mirrored, 10, 50);

        let snap1 = tracker.snapshot();
        assert_eq!(snap1.total_owned, 2);
        assert!(snap1.contains(key_a));
        assert!(snap1.contains(key_b));
        assert!(!snap1.contains(key_m));
        assert_eq!(snap1.non_owned.len(), 1);
        assert_eq!((snap1.non_owned[0].0.id, snap1.non_owned[0].1, snap1.non_owned[0].2), (3, 10, 50));

        // Unchanged snapshot returns the exact same Arc (O(1) fast path).
        let snap2 = tracker.snapshot();
        assert!(Arc::ptr_eq(&snap1, &snap2));

        // Updating bounds on an owned copy does not invalidate the snapshot.
        tracker.update_bounds(key_a, &owned_a, 0, 500);
        assert!(Arc::ptr_eq(&snap1, &tracker.snapshot()));

        // Updating bounds on a mirrored copy updates non_owned while sharing all 64 owned buckets.
        tracker.update_bounds(key_m, &mirrored, 10, 80);
        let snap3 = tracker.snapshot();
        assert!(!Arc::ptr_eq(&snap1, &snap3));
        assert_eq!(snap3.non_owned[0].2, 80);
        for b in 0..HEAP_HELD_BUCKETS {
            assert!(Arc::ptr_eq(&snap1.buckets[b], &snap3.buckets[b]));
        }

        // Removing owned_b rebuilds only its bucket and releases its Arc once old snapshots drop.
        let weak_b = Arc::downgrade(&owned_b);
        let bucket_b = heap_held_bucket(key_b);
        tracker.remove_copy(key_b, &owned_b);
        drop(owned_b);
        drop(snap1);
        drop(snap2);
        drop(snap3);
        assert_eq!(
            weak_b.strong_count(),
            0,
            "removed owned copy must not be retained by stale cached bucket or snapshot"
        );

        let snap4 = tracker.snapshot();
        assert_eq!(snap4.total_owned, 1);
        assert!(snap4.contains(key_a));
        assert!(!snap4.contains(key_b));
        let _ = bucket_b;
    }

    #[test]
    fn heap_held_set_overlaps_handles_self_disjoint_and_shared_buckets() {
        let mut t1 = HeldTracker::<MockCopy>::default();
        let mut t2 = HeldTracker::<MockCopy>::default();
        let empty = t1.snapshot();
        assert!(!empty.overlaps(&empty));

        let a = Arc::new(MockCopy { id: 1, owned: true });
        let b = Arc::new(MockCopy { id: 2, owned: true });
        let key_a = Arc::as_ptr(&a) as usize;
        let key_b = Arc::as_ptr(&b) as usize;

        t1.insert_copy(key_a, &a, 0, 64);
        t2.insert_copy(key_b, &b, 0, 64);
        let s1 = t1.snapshot();
        let s2 = t2.snapshot();
        assert!(s1.overlaps(&s1));
        assert!(!s1.overlaps(&s2));

        t2.insert_copy(key_a, &a, 0, 64);
        let s3 = t2.snapshot();
        assert!(s1.overlaps(&s3));
        assert!(s3.overlaps(&s1));
    }
}
