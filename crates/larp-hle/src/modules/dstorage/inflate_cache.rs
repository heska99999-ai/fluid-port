//! Decoded plain zlib requests kept in RAM for a while. Aiming in and out
//! (and other camera changes) asks for the same compressed blocks again and
//! again, and each was inflated again even with the file data in the OS
//! cache. BCPack requests have the persistent store instead (`super::store`).
//!
//! Sixteen shards, each a second-chance (clock) list within its share of a
//! budget set by the PC's memory ([`budget_mb`], capped at 256 MiB by default
//! and overridable with `LARP_INFLATE_CACHE_MB`): a scan of unrelated world
//! data evicts entries not asked for again before those that were.

use super::{File, Instance, MEMORY_SOURCE, Request, ZLIB};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

const SHARDS: usize = 16;
const MIB: usize = 1 << 20;
/// Entries a shard holds at most, whatever their bytes.
const MAX_ENTRIES: usize = 4096;
/// Upper bound accepted from `LARP_INFLATE_CACHE_MB` (MiB).
const MAX_OVERRIDE_MB: usize = 4096;
/// The destination sizes kept: smaller requests are cheap to inflate again,
/// larger ones would take a shard's budget for one entry.
const SIZES: std::ops::RangeInclusive<u32> = 4096..=4 * 1024 * 1024;

/// Where a request's compressed bytes come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    /// A range of a file object: its bytes cannot change while it is open
    /// (opened read-only, sharing reads only), and each open has a
    /// generation of its own (`File::generation`), even at the same path or
    /// object address.
    File { generation: u64, offset: u64, bytes: u32 },
    /// Title memory, which may be written between reads: known by a hash of
    /// its bytes.
    Memory([u8; 32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    source: Source,
    size: u32,
}

#[derive(Default)]
struct Shard {
    used: usize,
    /// One entry per key held, oldest first.
    order: VecDeque<Key>,
    /// The decoded bytes, and whether they were asked for since the clock
    /// last passed them.
    data: HashMap<Key, (Arc<Vec<u8>>, bool)>,
}

impl Shard {
    fn get(&mut self, key: &Key) -> Option<Arc<Vec<u8>>> {
        let (value, used) = self.data.get_mut(key)?;
        *used = true;
        Some(value.clone())
    }

    /// Keeps `value` within `budget` bytes, evicting the oldest entries not
    /// asked for since the clock last passed them. A key held already keeps
    /// its value (two misses of one key at once charge it once).
    fn insert(&mut self, key: Key, value: Arc<Vec<u8>>, budget: usize) {
        let cost = value.capacity();
        if cost > budget || self.data.contains_key(&key) {
            return;
        }
        while self.used + cost > budget || self.order.len() >= MAX_ENTRIES {
            let Some(old) = self.order.pop_front() else {
                return;
            };
            if let Some((_, referenced)) = self.data.get_mut(&old)
                && std::mem::take(referenced)
            {
                self.order.push_back(old);
                continue;
            }
            if let Some((old, _)) = self.data.remove(&old) {
                self.used -= old.capacity();
            }
        }
        self.order.push_back(key);
        self.used += cost;
        self.data.insert(key, (value, false));
    }
}

/// The cache's default size for a PC of `ram` GiB (none under 15 GiB, where it
/// would compete with pipeline compilation and the title; capped at 256 MiB by
/// default to keep RAM headroom generous on 32 GB systems).
fn budget_mb(ram: Option<u64>) -> usize {
    match ram {
        Some(24..) => 256,
        Some(15..) => 192,
        _ => 0,
    }
}

/// Resolves the cache budget in MiB from an optional `LARP_INFLATE_CACHE_MB`
/// override and detected system RAM.
fn resolve_budget_mb(override_raw: Option<&str>, ram: Option<u64>) -> usize {
    if let Some(raw) = override_raw.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(mb) = raw.parse::<usize>() {
            return mb.min(MAX_OVERRIDE_MB);
        }
        tracing::warn!(
            value = raw,
            "dstorage: ignoring invalid LARP_INFLATE_CACHE_MB; using default"
        );
    }
    budget_mb(ram)
}

/// A shard's share of the budget, in bytes.
fn budget() -> usize {
    static BYTES: OnceLock<usize> = OnceLock::new();
    *BYTES.get_or_init(|| {
        let raw = std::env::var("LARP_INFLATE_CACHE_MB").ok();
        let mb = resolve_budget_mb(raw.as_deref(), super::total_ram_gib());
        tracing::info!(mb, "dstorage: decoded zlib requests kept in RAM");
        mb * MIB / SHARDS
    })
}

fn shard(key: &Key) -> &'static Mutex<Shard> {
    static CACHE: OnceLock<[Mutex<Shard>; SHARDS]> = OnceLock::new();
    let shards = CACHE.get_or_init(|| std::array::from_fn(|_| Mutex::default()));
    let seed = match key.source {
        Source::File { generation, offset, .. } => {
            offset ^ generation.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        }
        Source::Memory(hash) => u64::from_le_bytes([
            hash[0], hash[1], hash[2], hash[3], hash[4], hash[5], hash[6], hash[7],
        ]),
    };
    &shards[(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 60) as usize]
}

/// A plain zlib request's place in the cache; `None` for a request the
/// cache does not take (BCPack, a size out of [`SIZES`], no budget).
pub(super) struct Entry {
    key: Key,
    limit: usize,
}

impl Entry {
    /// The bytes a decode of this request wrote, if they are kept.
    pub(super) fn get(&self) -> Option<Arc<Vec<u8>>> {
        shard(&self.key)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.key)
    }

    /// Keeps the bytes a whole decode of this request wrote (`super::unpack`'s
    /// output, ending where the stream ends).
    pub(super) fn keep(self, decoded: Vec<u8>) {
        shard(&self.key)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.key, Arc::new(decoded), self.limit);
    }
}

pub(super) fn entry(request: &Request) -> Option<Entry> {
    entry_with_limit(request, budget())
}

fn entry_with_limit(request: &Request, limit: usize) -> Option<Entry> {
    if request.options != ZLIB && request.options != (ZLIB | MEMORY_SOURCE) {
        return None;
    }
    let size = request.destination_size;
    if !SIZES.contains(&size)
        || size as usize > limit
        || request.source_size == 0
        || request.source.is_null()
    {
        return None;
    }
    let source = if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `source_size` bytes until the
        // request completes (as `super::read_source` reads it).
        let bytes = unsafe {
            std::slice::from_raw_parts(request.source.cast::<u8>(), request.source_size as usize)
        };
        Source::Memory(*blake3::hash(bytes).as_bytes())
    } else {
        // SAFETY: a file object we created; `QueuedRequest` holds a
        // reference on it until the request finishes.
        let file = unsafe { &*request.source.cast::<Instance<File>>() };
        Source::File {
            generation: file.state.generation,
            offset: request.offset,
            bytes: request.source_size,
        }
    };
    Some(Entry {
        key: Key { source, size },
        limit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: u64) -> Key {
        Key {
            source: Source::File {
                generation: i,
                offset: 0,
                bytes: 4,
            },
            size: 8,
        }
    }

    #[test]
    fn clock_keeps_hot_entries_and_active_copies_survive_eviction() {
        let mut cache = Shard::default();
        for i in 0..2 {
            cache.insert(key(i), Arc::new(vec![i as u8; 8]), 16);
        }
        let hold = cache.get(&key(0)).unwrap();
        cache.insert(key(2), Arc::new(vec![2; 8]), 16);
        assert!(
            cache.get(&key(1)).is_none(),
            "the entry not asked for again goes first"
        );
        assert!(cache.get(&key(0)).is_some());
        for i in 3..9 {
            cache.insert(key(i), Arc::new(vec![i as u8; 8]), 16);
        }
        assert_eq!(
            hold.as_slice(),
            &[0; 8],
            "a copy handed out outlives its eviction"
        );
        assert_eq!(cache.used, 16);
    }

    #[test]
    fn concurrent_misses_cannot_double_charge_or_override_a_value() {
        let mut cache = Shard::default();
        for _ in 0..4 {
            cache.insert(key(1), Arc::new(vec![3; 8]), 8);
        }
        assert_eq!((cache.used, cache.order.len()), (8, 1));
        assert!(cache.get(&key(2)).is_none());
        assert!(cache.get(&Key { size: 7, ..key(1) }).is_none());
        cache.insert(key(3), Arc::new(vec![0; 9]), 8);
        assert!(
            cache.get(&key(1)).is_some(),
            "a value over the budget is not kept and evicts nothing"
        );
        assert_eq!(budget_mb(Some(8)), 0);
        assert_eq!(budget_mb(Some(16)), 192);
        assert_eq!(budget_mb(Some(32)), 256);
        assert_eq!(budget_mb(Some(64)), 256);
        assert_eq!(resolve_budget_mb(Some("0"), Some(32)), 0);
        assert_eq!(resolve_budget_mb(Some("512"), Some(32)), 512);
        assert_eq!(resolve_budget_mb(Some("99999"), Some(32)), MAX_OVERRIDE_MB);
        assert_eq!(resolve_budget_mb(Some("bad"), Some(32)), 256);
        assert_eq!(resolve_budget_mb(None, Some(32)), 256);
    }

    #[test]
    fn kept_bytes_are_found_by_source_and_never_for_a_rewritten_memory_source() {
        let mut src = [7u8; 28];
        let mut req = Request {
            options: ZLIB | MEMORY_SOURCE,
            source: src.as_ptr().cast(),
            offset: 0,
            source_size: src.len() as u32,
            destination_size: 8192,
            intermediate_size: 0,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        assert!(entry_with_limit(&req, 0).is_none(), "no budget: served as before");
        let first = entry_with_limit(&req, MIB).unwrap();
        assert!(first.get().is_none(), "nothing kept before a decode");
        first.keep(vec![0x41; 4096]);
        let kept = entry_with_limit(&req, MIB).unwrap().get().unwrap();
        assert_eq!(
            kept.as_slice(),
            &[0x41; 4096],
            "the second ask finds the bytes the decode wrote"
        );
        src[27] = 8;
        req.source = src.as_ptr().cast();
        assert!(
            entry_with_limit(&req, MIB).unwrap().get().is_none(),
            "new bytes at the same address are decoded again"
        );
        req.destination_size = 4095;
        assert!(
            entry_with_limit(&req, MIB).is_none(),
            "a destination under 4 KiB is not kept"
        );
        req.destination_size = 8192;
        req.options |= super::super::BCPACK;
        assert!(
            entry_with_limit(&req, MIB).is_none(),
            "BCPack is the store's"
        );
    }

    #[test]
    fn source_ranges_and_output_limits_distinguish_entries() {
        let original = key(1);
        let mut other = original;
        if let Source::File { ref mut offset, .. } = other.source {
            *offset = 65536;
        }
        assert_ne!(original, other);
        if let Source::File {
            ref mut offset,
            ref mut bytes,
            ..
        } = other.source
        {
            *offset = 0;
            *bytes += 1;
        }
        assert_ne!(original, other);
        assert_ne!(original, key(2));
        assert_ne!(original, Key { size: 9, ..original });
    }
}
