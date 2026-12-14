//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! **Tiled.** A placed resource is one range of its heap, so the packing
//! above held 476-499 MB for 272 MB of the title's pages. Where the host
//! has one heap for any resource and tiled resources of the second tier,
//! the copies are reserved instead and their 64 KiB tiles mapped to the
//! heap's tiles as the title maps its pages ([`tile_layout`], [`map`]):
//! a heap tile for each of the title's pages, each copy's tiles over its
//! pages in address order. The restriction holds tile by tile: a heap tile
//! holds only members that share a page with each other. A copy larger
//! than the title's (a depth and stencil format of 8 bytes for the
//! console's 5) takes tiles past its pages wherever every member there
//! shares with it; what the host refuses to reserve (depth and stencil) is
//! placed whole in the same heap, over the pages of its own. The mappings
//! go to the graphics queue ahead of the next submission's lists
//! ([`send`]). A drive as a Series S: 389 MB for the 644 resources.
//!
//! A placed resource holds its heap (private data), so a layout whose
//! reservation the title freed is dropped here and its heap goes with the
//! last resource in it.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`); with room, nothing here is used.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_DIMENSION_TEXTURE3D, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_HEAP_TIER_2, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE, D3D12_TILE_MAPPING_FLAG_NONE,
    D3D12_TILE_REGION_SIZE, D3D12_TILED_RESOURCE_COORDINATE, D3D12_TILED_RESOURCES_TIER_2, D3D12_TILED_RESOURCES_TIER_3,
    ID3D12Device, ID3D12Heap, ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
    /// In a layout of tiles: the heap tile of each of its tiles.
    tiles: Option<Arc<[u32]>>,
}

/// Where a host copy goes ([`texture`], [`buffer`]): placed in a heap at an
/// offset, or reserved with its tiles mapped to the heap's tiles named
/// ([`map`]).
pub(crate) enum Where {
    Placed(ID3D12Heap, u64),
    Tiled(ID3D12Heap, Arc<[u32]>),
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    /// Residency priority assigned to each heap in [`Self::heaps`] (`#4650` / `#4684`).
    priorities: Vec<crate::residency::Priority>,
    places: HashMap<usize, Place>,
}

/// A layout the title replaced: it placed the pool again, or freed the
/// reservation. Nothing is placed in its heaps any more.
struct Replaced {
    placement: u64,
    /// Held here so that a resource placed in one is known by it
    /// ([`heap_of`]): no other heap has its address meanwhile.
    heaps: Vec<ID3D12Heap>,
    /// The view slots that let go of a resource in them, the looks made
    /// for such slots, and when the next is due (`crate::host::now_ms`).
    slots: usize,
    looks: u64,
    due: u64,
}

/// A replaced layout's end here ([`State::ended`], [`State::looked`]).
struct Ended {
    layout: Replaced,
    /// How many resources are still placed in its heaps.
    left: usize,
}

/// The looks made for the slots of a replaced layout: tight retries on the
/// first two looks (`50 ms`, `150 ms`) so replaced alias-pool heaps are freed
/// promptly once the reaper drains retired resources, then backing off linearly
/// (`LOOK_AGAIN_MS * (looks - 1)`); the last is 35.2 seconds after the first.
const LOOKS: u64 = 10;
const LOOK_AGAIN_MS: u64 = 1000;

fn retry_delay_ms(looks: u64) -> u64 {
    match looks {
        0 | 1 => 50,
        2 => 150,
        _ => LOOK_AGAIN_MS * (looks - 1),
    }
}

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    replaced: Vec<Replaced>,
    /// Reservations (with their placement) whose members each have memory
    /// of their own: no heap could be made, or the card has room. Not tried
    /// again.
    refused: Vec<(usize, usize, u64)>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

impl State {
    /// The layouts of placements before `placement`, and of reservations
    /// not in `live`, are replaced.
    fn replace(&mut self, placement: u64, live: &[(usize, usize)]) {
        for l in self.layouts.extract_if(.., |l| l.placement < placement || !live.contains(&l.range)) {
            self.replaced.push(Replaced { placement: l.placement, heaps: l.heaps, slots: 0, looks: 0, due: 0 });
        }
    }

    /// Takes the replaced layouts with nothing placed in their heaps
    /// (`left`: how many resources are).
    fn ended(&mut self, left: impl Fn(&Replaced) -> usize) -> Vec<Ended> {
        self.replaced.extract_if(.., |r| left(r) == 0).map(|layout| Ended { layout, left: 0 }).collect()
    }

    /// The slots of replaced layouts were looked for at time `now`, and
    /// `slots` of them let go of resources in a layout's heaps (`None`: that
    /// layout was not looked for). Takes the ones with nothing placed in
    /// their heaps now, and those looked for [`LOOKS`] times.
    fn looked(
        &mut self,
        now: u64,
        slots: impl Fn(&Replaced) -> Option<usize>,
        left: impl Fn(&Replaced) -> usize,
    ) -> Vec<Ended> {
        for r in &mut self.replaced {
            if let Some(slots) = slots(r) {
                r.slots += slots;
                r.looks += 1;
                r.due = now + retry_delay_ms(r.looks);
            }
        }
        let mut ended = self.ended(&left);
        ended.extend(self.replaced.extract_if(.., |r| r.looks >= LOOKS).map(|layout| Ended { left: left(&layout), layout }));
        ended
    }

    /// Tells [`replaced_due`] what there is to look at.
    fn publish(&self) {
        OLDEST.store(self.layouts.iter().map(|l| l.placement).min().unwrap_or(u64::MAX), Relaxed);
        DUE.store(self.replaced.iter().map(|r| r.due).min().unwrap_or(u64::MAX), Relaxed);
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The earliest placement a layout stands for, and when the next look for
/// the slots of a replaced one is due (`u64::MAX`: none): what
/// [`replaced_due`] goes by without the lock.
static OLDEST: AtomicU64 = AtomicU64::new(u64::MAX);
static DUE: AtomicU64 = AtomicU64::new(u64::MAX);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
/// A reserved copy with more tiles than laid out (or that could not hold
/// its heap): made on its own.
const MORE_TILES: usize = 8;
const COUNTS: usize = 9;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    state().get_or_insert_with(State::default).members.insert(address, Member { object, end, desc, casts });
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap and the offset. `None`: it is made with
/// memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<Where> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<Where> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// The private data under which a placed resource holds its heap ([`hold`]).
// {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);

/// Whether host resource `resource` was placed in a pool's heap ([`hold`]):
/// its memory is other members' too, so what it held before the title took
/// it into use again is not what it was left with.
pub(crate) fn pooled(resource: &ID3D12Resource) -> bool {
    let mut size = 0u32;
    // SAFETY: a plain query on a live object; no data is asked for, only its size.
    let asked = unsafe { resource.GetPrivateData(&KEY, &mut size, None) };
    held(&asked, size)
}

/// The address of the heap `resource` was made to hold ([`hold`]), if any:
/// to compare with heaps held meanwhile ([`replaced_due`]).
pub(crate) fn heap_of(resource: &ID3D12Resource) -> Option<usize> {
    let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut size = size_of_val(&raw) as u32;
    // SAFETY: a plain query on a live object, into a place of the size given
    // for the one pointer `hold` keeps there.
    unsafe { resource.GetPrivateData(&KEY, &mut size, Some((&raw mut raw).cast())) }.ok()?;
    if raw.is_null() {
        return None;
    }
    // SAFETY: the host took a reference for the caller with the pointer it
    // gave; it ends here.
    drop(unsafe { <ID3D12Heap as windows::core::Interface>::from_raw(raw) });
    Some(raw as usize)
}

/// The heaps, by address, of the layouts the title has replaced whose slots
/// are to be looked for at time `now` ([`Replaced`]); `None`, at the cost of
/// three loads, while there are none. They stay until [`replaced_looked`]:
/// both are called under the submission lock alone.
pub(crate) fn replaced_due(now: u64) -> Option<Vec<usize>> {
    // A placement of the pool is seen here before anything is placed in it:
    // the old heaps can go before the new ones are made.
    let placement = crate::regions::pool_placements();
    if OLDEST.load(Relaxed) >= placement && DUE.load(Relaxed) > now {
        return None;
    }
    let (ended, heaps) = {
        let mut g = state();
        let s = g.as_mut()?;
        s.replace(placement, &crate::regions::pool_ranges());
        let ended = s.ended(left);
        s.publish();
        (ended, s.replaced.iter().filter(|r| r.due <= now).flat_map(|r| r.heaps.iter().map(raw)).collect::<Vec<_>>())
    };
    ended.into_iter().for_each(Ended::say);
    (!heaps.is_empty()).then_some(heaps)
}

/// The slots that showed resources in `heaps` ([`replaced_due`]'s at `now`)
/// were looked for, and as many as `slots` has for each let go of them. A
/// layout's heaps are let go here with the last resource in them, or after
/// [`LOOKS`] looks: what is placed in them then holds them, as before.
pub(crate) fn replaced_looked(now: u64, heaps: &[usize], slots: &[usize]) {
    let of = |r: &Replaced| {
        let theirs = |heap: usize| r.heaps.iter().any(|own| raw(own) == heap);
        heaps.iter().zip(slots).filter(|&(&heap, _)| theirs(heap)).map(|(_, &n)| n).reduce(|a, b| a + b)
    };
    let ended = {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        let ended = s.looked(now, of, left);
        s.publish();
        ended
    };
    ended.into_iter().for_each(Ended::say);
}

fn raw(heap: &ID3D12Heap) -> usize {
    windows::core::Interface::as_raw(heap) as usize
}

/// How many resources are placed in the heaps of `layout`: each holds its
/// heap once ([`hold`]), beside the reference the layout has. (A heap
/// [`place`] gave for a resource not made yet counts as one too.)
fn left(layout: &Replaced) -> usize {
    layout.heaps.iter().map(|heap| crate::host::references(heap).saturating_sub(1) as usize).sum()
}

impl Ended {
    /// Lets the layout's heaps go and says so: the line that tells whether
    /// view slots were what kept them.
    fn say(self) {
        let Replaced { placement, heaps, slots, looks, .. } = self.layout;
        // SAFETY: plain queries of live heaps.
        let bytes: u64 = heaps.iter().map(|heap| unsafe { heap.GetDesc() }.SizeInBytes).sum();
        drop(heaps);
        tracing::info!(
            "alias pool: the title replaced its placement {placement}, {} MB shared: {slots} view slots let go of what they \
             showed there in {looks} look(s), {} resources are still placed in it: {}",
            bytes >> 20,
            self.left,
            if self.left == 0 { "freed" } else { "not freed, they hold it; not looked at again" },
        );
    }
}

/// Whether a size query of private data ([`pooled`]) found some: the runtime
/// answers it with S_OK and the size; an answer of DXGI_ERROR_MORE_DATA (the
/// contract of a buffer too small) with a size is taken as found too, so the
/// answer does not hang on which of the two a runtime gives.
fn held(asked: &windows::core::Result<()>, size: u32) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_MORE_DATA;
    size != 0 && asked.as_ref().map_or_else(|e| e.code() == DXGI_ERROR_MORE_DATA, |()| true)
}

#[cfg(test)]
mod held_tests {
    use super::held;
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_MORE_DATA, DXGI_ERROR_NOT_FOUND};

    /// A size query that found data says so by either answer, with a size; none
    /// found (DXGI_ERROR_NOT_FOUND, or no size) is not held.
    #[test]
    fn found_by_either_answer_with_a_size() {
        assert!(held(&Ok(()), 8));
        assert!(held(&Err(DXGI_ERROR_MORE_DATA.into()), 8));
        assert!(!held(&Ok(()), 0));
        assert!(!held(&Err(DXGI_ERROR_MORE_DATA.into()), 0));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), 0));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), 8));
    }
}

#[cfg(test)]
mod replaced_tests {
    use super::*;

    const POOL: (usize, usize) = (0x1000_0000, 0x2000_0000);
    const ELSEWHERE: (usize, usize) = (0x5000_0000, 0x6000_0000);

    /// A state with a layout per (range, placement); no heaps.
    fn laid_out(layouts: &[((usize, usize), u64)]) -> State {
        let layout = |&(range, placement): &_| Layout {
            range,
            placement,
            heaps: Vec::new(),
            priorities: Vec::new(),
            places: HashMap::new(),
        };
        State { layouts: layouts.iter().map(layout).collect(), ..Default::default() }
    }

    fn placements(s: &State) -> (Vec<u64>, Vec<u64>) {
        (s.layouts.iter().map(|l| l.placement).collect(), s.replaced.iter().map(|r| r.placement).collect())
    }

    /// The same range placed again replaces the layout it had; a thread
    /// that comes late with the placement before does not replace the new one.
    #[test]
    fn a_placement_of_the_same_range_replaces_the_layout_before_it() {
        let mut s = laid_out(&[(POOL, 1)]);
        s.replace(1, &[POOL]);
        assert_eq!(placements(&s), (vec![1], vec![]));
        s.replace(2, &[POOL]);
        assert_eq!(placements(&s), (vec![], vec![1]));

        let mut s = laid_out(&[(POOL, 2)]);
        s.replace(1, &[POOL]);
        assert_eq!(placements(&s), (vec![2], vec![]));
        // A reservation the title freed.
        s.replace(2, &[ELSEWHERE]);
        assert_eq!(placements(&s), (vec![], vec![2]));
    }

    /// A replaced layout stays until nothing is placed in its heaps,
    /// whatever becomes of another.
    #[test]
    fn a_replaced_layout_stays_until_nothing_is_placed_in_it() {
        let mut s = laid_out(&[(POOL, 1), (POOL, 2)]);
        s.replace(3, &[POOL]);
        let held = |r: &Replaced| if r.placement == 1 { 3 } else { 0 };
        let ended = s.ended(held);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.left)).collect::<Vec<_>>(), [(2, 0)]);
        assert_eq!(placements(&s).1, [1]);

        // Its slots let go of two resources; the third is still there.
        assert!(s.looked(500, |_| Some(2), |_| 1).is_empty());
        assert_eq!((s.replaced[0].slots, s.replaced[0].looks, s.replaced[0].due), (2, 1, 500 + retry_delay_ms(1)));
        let ended = s.looked(550, |_| Some(1), |_| 0);
        assert_eq!(ended.iter().map(|e| (e.left, e.layout.slots, e.layout.looks)).collect::<Vec<_>>(), [(0, 3, 2)]);
        assert_eq!(placements(&s).1, []);
    }

    /// What goes on holding a heap is looked for a number of times, ever
    /// further apart, and the layout is then let go with it; a look for
    /// another layout's slots does not count.
    #[test]
    fn looks_for_a_layout_still_in_use_end() {
        let mut s = laid_out(&[(POOL, 1), (POOL, 2)]);
        s.replace(3, &[POOL]);
        let of_first = |r: &Replaced| (r.placement == 1).then_some(0);
        let mut now = 0;
        for look in 1..LOOKS {
            assert!(s.looked(now, of_first, |_| 1).is_empty(), "look {look}");
            assert_eq!(s.replaced[0].due, now + retry_delay_ms(look));
            now = s.replaced[0].due;
        }
        assert_eq!(now, 35_200);
        let ended = s.looked(now, of_first, |_| 1);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.layout.looks, e.left)).collect::<Vec<_>>(), [(1, LOOKS, 1)]);
        assert_eq!(placements(&s).1, [2]);
        assert_eq!((s.replaced[0].looks, s.replaced[0].due), (0, 0));
    }

    #[test]
    fn fast_retry_checks_tightly_on_first_two_looks_and_releases_when_empty() {
        assert_eq!(retry_delay_ms(1), 50);
        assert_eq!(retry_delay_ms(2), 150);
        assert_eq!(retry_delay_ms(3), 2 * LOOK_AGAIN_MS);
        assert_eq!(retry_delay_ms(9), 8 * LOOK_AGAIN_MS);

        let mut s = laid_out(&[(POOL, 1)]);
        s.replace(2, &[POOL]);
        // Look 1 at t=1000: still held, retries in 50 ms.
        assert!(s.looked(1000, |_| Some(4), |_| 2).is_empty());
        assert_eq!((s.replaced[0].looks, s.replaced[0].due), (1, 1050));
        // Look 2 at t=1050: still held, retries in 150 ms.
        assert!(s.looked(1050, |_| Some(1), |_| 1).is_empty());
        assert_eq!((s.replaced[0].looks, s.replaced[0].due), (2, 1200));
        // Look 3 at t=1200: still held, backs off to LOOK_AGAIN_MS * (3 - 1) = 2000 ms.
        assert!(s.looked(1200, |_| Some(0), |_| 1).is_empty());
        assert_eq!((s.replaced[0].looks, s.replaced[0].due), (3, 3200));
        // Look 4 at t=3200: reaper drained remaining resource (`left == 0`) -> immediate release.
        let ended = s.looked(3200, |_| Some(0), |_| 0);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.layout.looks, e.layout.slots, e.left)).collect::<Vec<_>>(), [(1, 4, 5, 0)]);
        assert!(s.replaced.is_empty());
    }
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<Where> {
    let range = crate::regions::pool_range_of(address)?;
    if !crate::cardmem::share_pool() && !crate::cardmem::may_share_by_need() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    let mut g = state();
    let s = g.as_mut()?;
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one, and of reservations the
        // title freed, are replaced: a submission has their heaps let go.
        let live = crate::regions::pool_ranges();
        s.replace(placement, &live);
        s.publish();
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        match lay_out(&s.members, range, placement) {
            Ok(layout) => {
                s.layouts.push(layout);
                s.publish();
            }
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(why @ (Why::NoHeap | Why::Room)) => {
                COUNT[NO_HEAP].fetch_add(u64::from(matches!(why, Why::NoHeap)), Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    let heap = layout.heaps[place.heap].clone();
    Some(match &place.tiles {
        Some(tiles) => Where::Tiled(heap, tiles.clone()),
        None => Where::Placed(heap, place.offset),
    })
}

/// The bytes a reserved texture of `desc` takes in tiles (as the host lays
/// it out in 64 KiB tiles of undefined swizzle).
fn tiled_size(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC) -> Option<u64> {
    let desc = reserved_desc(desc);
    // SAFETY: a plain query on a live device.
    let info = unsafe { host.device.GetResourceAllocationInfo(0, &[desc]) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some(info.SizeInBytes)
}

/// `desc` as a reserved resource is made: a texture in 64 KiB tiles.
pub(crate) fn reserved_desc(desc: &D3D12_RESOURCE_DESC) -> D3D12_RESOURCE_DESC {
    let mut desc = *desc;
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER {
        desc.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE;
    }
    desc.Alignment = 0;
    desc
}

/// Mappings to send ahead of the next submission's lists ([`send`]): each
/// resource, its heap, the heap's tile ranges (first, count) its tiles go
/// to in order, and its tiles.
struct Mapping {
    resource: ID3D12Resource,
    heap: ID3D12Heap,
    ranges: Vec<(u32, u32)>,
    tiles: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Mapping {}

static MAPPINGS: Mutex<Vec<Mapping>> = Mutex::new(Vec::new());
static MAPPINGS_DUE: AtomicBool = AtomicBool::new(false);

/// The heap tiles `tiles` names, as ranges of tiles next to each other.
fn ranges(tiles: &[u32]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &t in tiles {
        match out.last_mut() {
            Some((first, count)) if *first + *count == t => *count += 1,
            _ => out.push((t, 1)),
        }
    }
    out
}

/// Reserved `resource` ([`Where::Tiled`]) gets its tiles mapped to `heap`'s
/// tiles `tiles` names, on the graphics queue ahead of the next
/// submission's lists ([`send`]), and holds the heap ([`hold`]). `false`
/// where it has more tiles than laid out, or cannot hold the heap: the
/// caller lets it go and makes the copy on its own.
pub(crate) fn map(resource: &ID3D12Resource, heap: &ID3D12Heap, tiles: &[u32]) -> bool {
    let Some(host) = crate::host::host() else { return false };
    let mut count = 0u32;
    // SAFETY: a plain query on a live reserved resource; only the count is
    // asked for.
    unsafe { host.device.GetResourceTiling(resource, Some(&mut count), None, None, None, 0, std::ptr::null_mut()) };
    if count == 0 || count as usize > tiles.len() || !hold(resource, heap) {
        COUNT[MORE_TILES].fetch_add(1, Relaxed);
        return false;
    }
    let mapping = Mapping { resource: resource.clone(), heap: heap.clone(), ranges: ranges(&tiles[..count as usize]), tiles: count };
    MAPPINGS.lock().unwrap_or_else(|e| e.into_inner()).push(mapping);
    MAPPINGS_DUE.store(true, Release);
    true
}

/// The mappings made since the last submission ([`map`]), on the graphics
/// queue ahead of this one's lists (`Host::submit`, as `crate::sparse`'s):
/// new mappings, which nothing sent before reaches.
pub(crate) fn send(host: &crate::host::Host) {
    if !MAPPINGS_DUE.swap(false, Acquire) {
        return;
    }
    let mappings = std::mem::take(&mut *MAPPINGS.lock().unwrap_or_else(|e| e.into_inner()));
    if mappings.is_empty() {
        return;
    }
    host.tiles_send(false, |queue| {
        for m in &mappings {
            let first = [D3D12_TILED_RESOURCE_COORDINATE::default()];
            let size = [D3D12_TILE_REGION_SIZE { NumTiles: m.tiles, UseBox: false.into(), ..Default::default() }];
            let starts: Vec<u32> = m.ranges.iter().map(|r| r.0).collect();
            let counts: Vec<u32> = m.ranges.iter().map(|r| r.1).collect();
            // SAFETY: our queue, a live reserved resource and heap; one
            // region of every tile of the resource, from its first, in the
            // resource's tile order; ranges as many as their arrays, inside
            // the heap (laid out so).
            unsafe {
                queue.UpdateTileMappings(
                    &m.resource,
                    1,
                    Some(first.as_ptr()),
                    Some(size.as_ptr()),
                    &m.heap,
                    starts.len() as u32,
                    None,
                    Some(starts.as_ptr()),
                    Some(counts.as_ptr()),
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
            }
        }
    });
    // Signal `tiles_fence` on the graphics queue after all alias-pool tile
    // mappings so the copy queue (`Host::copies_behind_tiles` in `small_send`)
    // waits for both the tile mappings and any earlier graphics flights using
    // those physical tiles before copying into a newly mapped tiled buffer.
    host.geometry_tiles_sent();
}

enum Why {
    Busy,
    NoHeap,
    /// The card has room for a host copy each.
    Room,
}

/// Whether the alias pool uses 64 KiB reserved/tiled resources (`#5693`) on
/// supported GPUs (`LARP_ALIAS_TILED`: default on; `0` falls back to placed).
fn alias_tiled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::switch::default_on("LARP_ALIAS_TILED");
        if !on {
            tracing::info!("alias pool: tiled layout disabled (LARP_ALIAS_TILED=0); using placed heaps");
        }
        on
    })
}

/// Residency priority for an alias-pool heap (`#4650`, Pack 13 M1).
///
/// All alias-pool heaps (both tier-2 unified heaps and tier-1 split RT/DS,
/// texture, and buffer heaps) receive `Critical` (`HIGH`) so WDDM protects the
/// shared alias pool on 12 GB cards at the same priority as render targets and
/// depth buffers and evicts cold streamed textures first.
const fn heap_priority(_one_heap: bool, _heap_index: usize) -> crate::residency::Priority {
    crate::residency::Priority::Critical
}

/// Refreshes residency priority and synchronously repromotes all live
/// alias-pool heaps back into local VRAM after a transient WDDM pressure event
/// (`#4684`).
pub(crate) fn repromote_heaps(device: &ID3D12Device) {
    if !crate::residency::alias_pool_enabled() {
        return;
    }
    let (mut critical, mut elevated) = (Vec::new(), Vec::new());
    {
        let g = state();
        if let Some(s) = g.as_ref() {
            for layout in &s.layouts {
                for (heap, &priority) in layout.heaps.iter().zip(&layout.priorities) {
                    match priority {
                        crate::residency::Priority::Critical => critical.push(heap.clone()),
                        crate::residency::Priority::Elevated | crate::residency::Priority::Low => {
                            elevated.push(heap.clone());
                        }
                    }
                }
            }
        }
    }
    let mut moved = 0usize;
    if crate::residency::repromote_heaps(device, &critical, crate::residency::Priority::Critical) {
        moved += critical.len();
    }
    if crate::residency::repromote_heaps(device, &elevated, crate::residency::Priority::Elevated) {
        moved += elevated.len();
    }
    if moved > 0 {
        tracing::debug!(heaps = moved, "alias pool: repromoted heaps to local VRAM after pressure");
    }
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
fn lay_out(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).map(|p| p.1)
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
        /// Console byte span and per-page sub-ranges (`larpcity/larp#1816`).
        bytes: u64,
        spans: Vec<([usize; 2], usize, usize)>,
    }
    static HEAP_CAPS: std::sync::OnceLock<(bool, i32)> = std::sync::OnceLock::new();
    let (one_heap, tier) = *HEAP_CAPS.get_or_init(|| {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        // SAFETY: a plain query into a structure of the size given.
        let ok = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS,
                (&raw mut options).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
            )
        }
        .is_ok();
        (
            ok && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0,
            if ok { options.TiledResourcesTier.0 } else { 0 },
        )
    });
    // Tiles (module comment, "Tiled"): one heap of any resource, every tile
    // of a reserved texture mapped (3D textures need the third tier).
    // (Measured on Windows NVIDIA only: AMD and Wine keep the placed layout
    // until they are tried, CONTRIBUTING.md Rule 2.)
    let tiled = alias_tiled() && one_heap && tier >= D3D12_TILED_RESOURCES_TIER_2.0 && !host.is_amd() && !crate::host::on_wine();
    let device12: Option<windows::Win32::Graphics::Direct3D12::ID3D12Device12> =
        windows::core::Interface::cast(&host.device).ok();
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    // Each member's pages, in address order, each once.
    let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut its: Vec<[usize; 2]> = Vec::new();
        for page in under(address, m.end) {
            if !its.contains(&page) {
                its.push(page);
            }
        }
        if its.is_empty() {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that; and laid out in tiles, where tiles are used.
            let castable = castable_info(device12.as_ref(), &m.desc, &m.casts);
            let in_tiles = tiled.then(|| tiled_size(host, &m.desc)).flatten();
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)).max(in_tiles.unwrap_or(0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        for &page in &its {
            by_page.entry(page).or_default().push(ones.len());
        }
        let first = pages.partition_point(|p| p.0 < address & !(PAGE - 1));
        let spans: Vec<([usize; 2], usize, usize)> = pages[first..]
            .iter()
            .take_while(|p| p.0 < m.end)
            .map(|p| (p.1, address.max(p.0) - p.0, m.end.min(p.0 + PAGE) - p.0))
            .collect();
        pages_of.push(its);
        ones.push(One {
            address,
            desc: m.desc,
            size,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
            bytes: m.end.saturating_sub(address) as u64,
            spans,
        });
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    // The figure [`crate::cardmem::share_pool_of`] goes by, for every run:
    // read once, so the line states the budget the decision was made on.
    let budget = crate::cardmem::figures().map(|f| f.budget);
    let said = format!(
        "alias pool: {} members, {} MB with memory of their own each ({}% of the card's budget of {} MB)",
        ones.len(),
        own >> 20,
        (u128::from(own) * 100).checked_div(u128::from(budget.unwrap_or(0))).unwrap_or(0),
        budget.unwrap_or(0) >> 20,
    );
    let Some(why) = crate::cardmem::share_pool_of(own, budget) else {
        tracing::info!("{said}: not shared, the card has room for it");
        return Err(Why::Room);
    };
    let n = ones.len();
    let stride = n.div_ceil(64).max(1);
    let mut shares = vec![0u64; n * stride];
    for there in by_page.values() {
        for &i in there {
            let row = i * stride;
            for &j in there {
                if i != j {
                    shares[row + (j >> 6)] |= 1u64 << (j & 63);
                }
            }
        }
    }
    // Issue #215 / larpcity #1816 (hasmangreg, ivorycrayon): two alias-pool members
    // that share a console physical page usually overlap on only part of their bytes,
    // and the title reads retained bytes from the non-overlapping part even across an
    // UNDEFINED barrier. Allowing arbitrary host overlap overwrote those bytes and
    // produced bright red/blue/purple outlines along water edges and silhouettes over
    // water. Limit host overlap to each pair's common console bytes scaled to host size.
    let allow: Option<Vec<u64>> = alias_overlap_limit().then(|| {
        let mut on_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
        for (i, one) in ones.iter().enumerate() {
            for &(page, lo, hi) in &one.spans {
                on_page.entry(page).or_default().push((i, lo, hi));
            }
        }
        let mut common = vec![0u64; n * n];
        for there in on_page.values() {
            for &(i, a0, a1) in there {
                let row = i * n;
                for &(j, b0, b1) in there {
                    if i != j && a1.min(b1) > a0.max(b0) {
                        common[row + j] += (a1.min(b1) - a0.max(b0)) as u64;
                    }
                }
            }
        }
        let mut limits = vec![0u64; n * n];
        for i in 0..n {
            let row = i * n;
            for j in 0..n {
                if i != j && shares_bit(&shares, stride, i, j) {
                    limits[row + j] =
                        allowed_overlap(common[row + j], ones[i].bytes, ones[i].size, ones[j].bytes, ones[j].size);
                }
            }
        }
        limits
    });
    let heaps_n = if one_heap { 1 } else { 3 };
    let mut tile_maps: Vec<Option<Arc<[u32]>>> = vec![None; ones.len()];
    let (offsets, placed) = if tiled {
        // Tiles (module comment, "Tiled"): what cannot be reserved (depth
        // and stencil, which the host refuses in tiles; a 3D texture under
        // the third tier) is placed whole in the same heap.
        let whole: Vec<bool> = ones
            .iter()
            .map(|o| {
                (o.desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL).0 != 0
                    || (o.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D && tier < D3D12_TILED_RESOURCES_TIER_3.0)
            })
            .collect();
        let sizes: Vec<(u64, u64)> = ones.iter().map(|o| (o.size, o.alignment)).collect();
        let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares, stride, allow.as_deref());
        let mut placed: Vec<(u64, u64, usize)> =
            (0..ones.len()).filter(|&i| whole[i]).map(|i| (offsets[i], offsets[i] + ones[i].size, i)).collect();
        for (i, map) in maps.into_iter().enumerate() {
            tile_maps[i] = map.map(Into::into);
        }
        placed.push((0, top * PAGE as u64, usize::MAX));
        (offsets, vec![placed])
    } else {
        let packed: Vec<Packed> = ones
            .iter()
            .map(|o| Packed { size: o.size, alignment: o.alignment, heap: o.heap, address: o.address })
            .collect();
        pack(&packed, &shares, stride, heaps_n, allow.as_deref())
    };
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut priorities: Vec<crate::residency::Priority> = Vec::new();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let top = there.iter().map(|p| p.1).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
        let alignment =
            there.iter().map(|p| ones.get(p.2).map_or(PAGE as u64, |o| o.alignment)).max().unwrap_or(PAGE as u64);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: top.next_multiple_of(alignment),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        let priority = heap_priority(one_heap, n);
        if crate::residency::alias_pool_enabled() {
            crate::residency::set_heap(&host.device, &heap, priority);
        }
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        held += desc.SizeInBytes;
        heaps.push(heap);
        priorities.push(priority);
    }
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    tracing::info!(
        "{said}: shared in {} MB of {} heap(s) of {} (the title's pages: {} MB), {why}",
        held >> 20,
        heaps.len(),
        if tiled { "tiles" } else { "placed resources" },
        (by_page.len() * PAGE) >> 20,
    );
    let places = ones
        .iter()
        .zip(tile_maps)
        .enumerate()
        .map(|(i, (o, tiles))| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc, tiles }))
        .collect();
    Ok(Layout { range, placement, heaps, priorities, places })
}

#[inline]
fn shares_bit(shares: &[u64], stride: usize, i: usize, j: usize) -> bool {
    (shares[i * stride + (j >> 6)] & (1u64 << (j & 63))) != 0
}

/// The layout of a heap of tiles for members of `sizes` (bytes, alignment),
/// the title's pages under each (`pages_of`, in address order, each once)
/// and which share a page (`shares` bitset, `stride` u64 words per row): each
/// member's offset (of one placed `whole`, else 0), each other one's heap
/// tile for each of its tiles, and the heap's tiles.
///
/// Every heap tile has the members on it, and a member goes on a tile only
/// if it shares a page with every member there: so two members overlap
/// only where the title has them share a page, as placed members do
/// ([`pack`]), tile by tile. A heap tile stands for each of the title's
/// pages, ordered first by the pages of the whole members, in address
/// order, so that one finds its own pages next to each other; a member in
/// tiles maps its tiles to its pages in address order. Then the whole
/// members, largest first, each at the lowest offset on its alignment
/// where every tile takes it; then the tiles a member has past its pages
/// (the host's copy larger than the title's), each at the first tile that
/// takes it, new tiles past the end where none does.
fn tile_layout(
    sizes: &[(u64, u64)],
    whole: &[bool],
    pages_of: &[Vec<[usize; 2]>],
    shares: &[u64],
    stride: usize,
    allow: Option<&[u64]>,
) -> (Vec<u64>, Vec<Option<Vec<u32>>>, u64) {
    let tile = PAGE as u64;
    let n = sizes.len();
    let tiles_of = |i: usize| sizes[i].0.div_ceil(tile) as usize;
    let max_tiles = |i: usize, j: usize| -> u32 {
        if i == j || !shares_bit(shares, stride, i, j) {
            return 0;
        }
        match allow {
            Some(a) => (a[i * n + j] / tile).min(u64::from(u32::MAX)) as u32,
            None => u32::MAX,
        }
    };
    let mut pair_shared: Vec<u32> = if allow.is_some() { vec![0u32; n * n] } else { Vec::new() };

    // Build tile-sharing groups for `!whole` members over their console pages.
    // With `allow` enabled (#1816), split members onto a separate tile whenever
    // co-mapping them on the page would exceed their pairwise tile overlap limit
    // (e.g. disjoint byte ranges inside one 64 KiB console page).
    let mut groups: Vec<([usize; 2], Vec<usize>)> = Vec::new();
    let mut page_primary: HashMap<[usize; 2], usize> = HashMap::new();
    let mut member_groups: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in (0..n).filter(|&i| !whole[i]) {
        for &page in pages_of[i].iter().take(tiles_of(i)) {
            if let Some(&g) = page_primary.get(&page) {
                let members = &groups[g].1;
                let can_join = !members.contains(&i)
                    && members.iter().all(|&j| {
                        shares_bit(shares, stride, i, j)
                            && (allow.is_none() || pair_shared[i * n + j] < max_tiles(i, j))
                    });
                if can_join {
                    if allow.is_some() {
                        for &j in members {
                            pair_shared[i * n + j] += 1;
                            pair_shared[j * n + i] += 1;
                        }
                    }
                    groups[g].1.push(i);
                    member_groups[i].push(g);
                    continue;
                }
            }
            let g = groups.len();
            groups.push((page, vec![i]));
            page_primary.entry(page).or_insert(g);
            member_groups[i].push(g);
        }
    }

    let mut group_tile: Vec<Option<u32>> = vec![None; groups.len()];
    let mut on: Vec<Vec<usize>> = Vec::new();
    let fits = |there: &[usize], i: usize| there.iter().all(|&j| j == i || shares_bit(shares, stride, i, j));
    // The whole members first, largest first, each at the lowest offset on
    // its alignment where every tile takes it; a page of its not given a
    // tile yet goes on the tile it lies on there (with the members over
    // it), so the members over its pages share its tiles (within `allow`).
    let mut offsets = vec![0u64; n];
    let mut wholes: Vec<usize> = (0..n).filter(|&i| whole[i]).collect();
    wholes.sort_by_key(|&i| (std::cmp::Reverse(sizes[i].0), i));
    let empty = Vec::new();
    for i in wholes {
        let (count, step) = (tiles_of(i), (sizes[i].1 / tile).max(1) as usize);
        let pages = &pages_of[i];
        let mut at = 0;
        let attached: Vec<(usize, usize)> = loop {
            if allow.is_none() {
                let ok = (0..count).all(|k| {
                    let there = on.get(at + k).unwrap_or(&empty);
                    let fresh = pages.get(k).and_then(|p| page_primary.get(p).copied()).filter(|&g| group_tile[g].is_none());
                    fits(there, i)
                        && fresh.is_none_or(|g| groups[g].1.iter().all(|&m| !there.contains(&m) && fits(there, m)))
                });
                if ok {
                    let att = (0..count)
                        .filter_map(|k| {
                            pages
                                .get(k)
                                .and_then(|p| page_primary.get(p).copied())
                                .filter(|&g| group_tile[g].is_none())
                                .map(|g| (k, g))
                        })
                        .collect();
                    break att;
                }
            } else {
                let mut delta: HashMap<(usize, usize), u32> = HashMap::new();
                let mut ok = true;
                for k in 0..count {
                    let there = on.get(at + k).unwrap_or(&empty);
                    for &j in there {
                        if j == i || !shares_bit(shares, stride, i, j) {
                            ok = false;
                            break;
                        }
                        let pair = (i.min(j), i.max(j));
                        let d = delta.entry(pair).or_insert(0);
                        *d += 1;
                        if pair_shared[i * n + j] + *d > max_tiles(i, j) {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        break;
                    }
                }
                if ok {
                    let mut att = Vec::new();
                    for k in 0..count {
                        let Some(g) = pages
                            .get(k)
                            .and_then(|p| page_primary.get(p).copied())
                            .filter(|&g| group_tile[g].is_none())
                        else {
                            continue;
                        };
                        let there = on.get(at + k).unwrap_or(&empty);
                        let members = &groups[g].1;
                        let mut g_ok = true;
                        for &m in members {
                            if there.contains(&m) || !shares_bit(shares, stride, i, m) {
                                g_ok = false;
                                break;
                            }
                            let pi = (i.min(m), i.max(m));
                            if pair_shared[i * n + m] + delta.get(&pi).copied().unwrap_or(0) + 1 > max_tiles(i, m) {
                                g_ok = false;
                                break;
                            }
                            for &j in there {
                                if !shares_bit(shares, stride, m, j) {
                                    g_ok = false;
                                    break;
                                }
                                let pm = (m.min(j), m.max(j));
                                if pair_shared[m * n + j] + delta.get(&pm).copied().unwrap_or(0) + 1 > max_tiles(m, j)
                                {
                                    g_ok = false;
                                    break;
                                }
                            }
                            if !g_ok {
                                break;
                            }
                        }
                        if g_ok {
                            for &m in members {
                                *delta.entry((i.min(m), i.max(m))).or_insert(0) += 1;
                                for &j in there {
                                    *delta.entry((m.min(j), m.max(j))).or_insert(0) += 1;
                                }
                            }
                            att.push((k, g));
                        }
                    }
                    break att;
                }
            }
            at += step;
        };
        if on.len() < at + count {
            on.resize(at + count, Vec::new());
        }
        for k in 0..count {
            if allow.is_some() {
                for &j in &on[at + k] {
                    pair_shared[i * n + j] += 1;
                    pair_shared[j * n + i] += 1;
                }
            }
            on[at + k].push(i);
        }
        for (k, g) in attached {
            group_tile[g] = Some((at + k) as u32);
            if allow.is_some() {
                for &m in &groups[g].1 {
                    for &j in &on[at + k] {
                        pair_shared[m * n + j] += 1;
                        pair_shared[j * n + m] += 1;
                    }
                }
            }
            on[at + k].extend(&groups[g].1);
        }
        offsets[i] = at as u64 * tile;
    }
    // Every other page group, in the order of their names, on the first tile
    // whose members all share a page with every member over it (and stay within
    // `allow`), else on a new tile.
    let mut rest: Vec<usize> = (0..groups.len()).filter(|&g| group_tile[g].is_none()).collect();
    rest.sort_unstable_by_key(|&g| (groups[g].0, g));
    let whole_tiles = on.len();
    for g in rest {
        let members = &groups[g].1;
        // (Never a tile a member over it is on already: two of its own
        // tiles would be one.)
        let at = (0..whole_tiles).find(|&t| {
            members.iter().all(|&m| {
                !on[t].contains(&m)
                    && on[t].iter().all(|&j| {
                        shares_bit(shares, stride, m, j)
                            && (allow.is_none() || pair_shared[m * n + j] < max_tiles(m, j))
                    })
            })
        });
        let at = match at {
            Some(t) => {
                if allow.is_some() {
                    for &m in members {
                        for &j in &on[t] {
                            pair_shared[m * n + j] += 1;
                            pair_shared[j * n + m] += 1;
                        }
                    }
                }
                on[t].extend(members);
                t
            }
            None => {
                on.push(members.clone());
                on.len() - 1
            }
        };
        group_tile[g] = Some(at as u32);
    }
    // The tiles of members in tiles over their pages.
    let mut maps: Vec<Option<Vec<u32>>> = vec![None; n];
    for i in (0..n).filter(|&i| !whole[i]) {
        maps[i] = Some(member_groups[i].iter().map(|&g| group_tile[g].expect("every group placed")).collect());
    }
    for i in 0..n {
        let Some(map) = maps[i].as_mut() else { continue };
        let mut t = 0;
        while map.len() < tiles_of(i) {
            if t == on.len() {
                on.push(Vec::new());
            }
            let can_place = !on[t].contains(&i)
                && on[t].iter().all(|&j| {
                    shares_bit(shares, stride, i, j)
                        && (allow.is_none() || pair_shared[i * n + j] < max_tiles(i, j))
                });
            if can_place {
                if allow.is_some() {
                    for &j in &on[t] {
                        pair_shared[i * n + j] += 1;
                        pair_shared[j * n + i] += 1;
                    }
                }
                on[t].push(i);
                map.push(t as u32);
            }
            t += 1;
        }
    }
    (offsets, maps, on.len() as u64)
}

/// A member (or its tiles of its own) as [`pack`] lays it out.
struct Packed {
    size: u64,
    alignment: u64,
    heap: usize,
    address: usize,
}

/// The offsets of `ones` in `heaps_n` heaps, and each heap's members (from,
/// to, member): largest first, each at the lowest aligned offset where
/// everything placed that it would overlap shares a page with it (`shares`),
/// by no more than `allow` (when enabled, `#1816`). Those of no bytes are
/// left at 0, in no heap.
fn pack(
    ones: &[Packed],
    shares: &[u64],
    stride: usize,
    heaps_n: usize,
    allow: Option<&[u64]>,
) -> (Vec<u64>, Vec<Vec<(u64, u64, usize)>>) {
    let mut order: Vec<usize> = (0..ones.len()).filter(|&i| ones[i].size > 0).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
    let specs: Vec<(u64, u64, usize)> = ones.iter().map(|o| (o.size, o.alignment, o.heap)).collect();
    let (placed, offsets) = pack_members(&specs, &order, shares, stride, heaps_n, allow);
    (offsets, placed)
}

/// Packs members in `order` into `heaps_n` heaps, placing each member `i` at
/// the lowest offset aligned to `alignment` that does not overlap any already-
/// placed member `j` in the same heap unless `shares` has bit `(i, j)` set
/// (and, when `allow` is `Some`, the overlap does not exceed `allow[i * n + j]`).
/// Keeping each heap's placed list sorted by `from` finds the exact lowest
/// valid offset in O(N) per member when unbounded, or with bounded restarts
/// when `allow` caps partial overlaps (`#1816`).
fn pack_members(
    specs: &[(u64, u64, usize)],
    order: &[usize],
    shares: &[u64],
    stride: usize,
    heaps_n: usize,
    allow: Option<&[u64]>,
) -> (Vec<Vec<(u64, u64, usize)>>, Vec<u64>) {
    let n = specs.len();
    let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
    let mut offsets = vec![0u64; n];
    for &i in order {
        let (size, alignment, heap) = specs[i];
        let row = &shares[i * stride..(i + 1) * stride];
        let allow_row = allow.map(|a| &a[i * n..(i + 1) * n]);
        let there = &mut placed[heap];
        let mut at = 0u64;
        match allow_row {
            None => {
                for &(from, to, j) in there.iter() {
                    if from >= at + size {
                        break;
                    }
                    if to <= at || (row[j >> 6] & (1u64 << (j & 63))) != 0 {
                        continue;
                    }
                    at = to.next_multiple_of(alignment);
                }
            }
            Some(allow_row) => loop {
                let mut bumped = false;
                for &(from, to, j) in there.iter() {
                    if from >= at + size {
                        break;
                    }
                    if to <= at {
                        continue;
                    }
                    let max_ov = if (row[j >> 6] & (1u64 << (j & 63))) != 0 { allow_row[j] } else { 0 };
                    let ov = to.min(at + size) - from.max(at);
                    if ov > max_ov {
                        at = to.saturating_sub(max_ov).next_multiple_of(alignment);
                        bumped = true;
                        break;
                    }
                }
                if !bumped {
                    break;
                }
            },
        }
        offsets[i] = at;
        let spot = there.partition_point(|&(from, _, _)| from < at);
        there.insert(spot, (at, at + size, i));
    }
    (placed, offsets)
}

/// Parses `LARP_ALIAS_OVERLAP_LIMIT` (default on; `0`/`off`/`false`/`no` disables).
fn parse_alias_overlap_limit(value: Option<&str>) -> bool {
    let Some(v) = value.map(str::trim) else {
        return true;
    };
    !(v == "0"
        || v.eq_ignore_ascii_case("off")
        || v.eq_ignore_ascii_case("false")
        || v.eq_ignore_ascii_case("no"))
}

/// Whether alias-pool host overlaps are bounded to each pair's common console bytes
/// (`LARP_ALIAS_OVERLAP_LIMIT`: unset or anything but `0`/`off`/`false`/`no` is on;
/// issue #215 / larpcity #1816).
fn alias_overlap_limit() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_alias_overlap_limit(std::env::var("LARP_ALIAS_OVERLAP_LIMIT").ok().as_deref());
        tracing::info!(on, "alias pool: common-byte overlap limit (LARP_ALIAS_OVERLAP_LIMIT)");
        on
    })
}

/// Maximum host byte overlap allowed between two alias-pool members that share `common`
/// console bytes, scaled to the smaller of each member's host size fraction (`#1816`).
fn allowed_overlap(common: u64, bytes_a: u64, size_a: u64, bytes_b: u64, size_b: u64) -> u64 {
    let scaled = |bytes: u64, size: u64| {
        (common.min(bytes) as u128 * size as u128 / bytes.max(1) as u128) as u64
    };
    scaled(bytes_a, size_a).min(scaled(bytes_b, size_b))
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
fn castable_info(
    device: Option<&windows::Win32::Graphics::Direct3D12::ID3D12Device12>,
    desc: &D3D12_RESOURCE_DESC,
    casts: &[u32],
) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    if casts.is_empty() {
        return None;
    }
    let device = device?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused, {} with more tiles than laid out (each \
         expected 0); layouts put off because the pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[MORE_TILES],
        c[BUSY],
        c[NO_HEAP],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::residency::Priority;

    fn to_shares_bits(mat: &[Vec<bool>]) -> (Vec<u64>, usize) {
        let n = mat.len();
        let stride = n.div_ceil(64).max(1);
        let mut bits = vec![0u64; n * stride];
        for i in 0..n {
            for j in 0..n {
                if mat[i][j] {
                    bits[i * stride + (j >> 6)] |= 1u64 << (j & 63);
                }
            }
        }
        (bits, stride)
    }

    #[test]
    fn alias_pool_heap_priority_protects_targets_and_unified_heaps() {
        // Tier 2 unified heap and all Tier 1 alias-pool heaps receive Critical (HIGH).
        assert_eq!(heap_priority(true, 0), Priority::Critical);
        assert_eq!(heap_priority(false, 0), Priority::Critical);
        assert_eq!(heap_priority(false, 1), Priority::Critical);
        assert_eq!(heap_priority(false, 2), Priority::Critical);
    }

    #[test]
    fn pack_members_matches_cubic_reference() {
        // Deterministic pseudo-random workload with varied sizes, alignments, and sharing.
        let mut seed = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let n = 128usize;
        let aligns = [64u64 << 10, 128 << 10, 256 << 10, 4 << 20];
        let specs: Vec<(u64, u64, usize)> = (0..n)
            .map(|_| {
                let align = aligns[(next() as usize) % aligns.len()];
                let size = ((next() % 64) + 1) * (64 << 10);
                (size, align, 0)
            })
            .collect();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(specs[i].0), i));

        let stride = n.div_ceil(64);
        let mut shares_bits = vec![0u64; n * stride];
        let mut shares_mat = vec![vec![false; n]; n];
        for i in 0..n {
            for j in (i + 1)..n {
                if next() % 3 == 0 {
                    shares_mat[i][j] = true;
                    shares_mat[j][i] = true;
                    shares_bits[i * stride + (j >> 6)] |= 1u64 << (j & 63);
                    shares_bits[j * stride + (i >> 6)] |= 1u64 << (i & 63);
                }
            }
        }

        // Reference O(N³) algorithm.
        let mut ref_placed: Vec<(u64, u64, usize)> = Vec::new();
        let mut ref_ends: Vec<u64> = vec![0];
        let mut ref_offsets = vec![0u64; n];
        for &i in &order {
            let (size, align, _) = specs[i];
            let at = ref_ends
                .iter()
                .map(|&end| end.next_multiple_of(align))
                .find(|&at| ref_placed.iter().all(|&(from, to, j)| to <= at || from >= at + size || shares_mat[i][j]))
                .unwrap_or(0);
            ref_offsets[i] = at;
            ref_placed.push((at, at + size, i));
            let end = at + size;
            if let Err(spot) = ref_ends.binary_search(&end) {
                ref_ends.insert(spot, end);
            }
        }

        let (_, fast_offsets) = pack_members(&specs, &order, &shares_bits, stride, 1, None);
        assert_eq!(fast_offsets, ref_offsets);
    }

    #[test]
    fn a_resources_tiles_go_to_the_heap_in_runs() {
        assert_eq!(ranges(&[4, 5, 6, 0, 1, 9]), vec![(4, 3), (0, 2), (9, 1)]);
        assert_eq!(ranges(&[]), vec![]);
        assert_eq!(ranges(&[7, 7]), vec![(7, 1), (7, 1)]);
    }

    #[test]
    fn members_overlap_only_where_they_share_a_page() {
        let one = |size: u64, address: usize| Packed { size, alignment: 1, heap: 0, address };
        // A (8) shares with C (4); B (6) with none; D has no bytes.
        let ones = [one(8, 0), one(6, 1), one(4, 2), one(0, 3)];
        let mut shares = vec![vec![false; 4]; 4];
        shares[0][2] = true;
        shares[2][0] = true;
        let (shares_bits, stride) = to_shares_bits(&shares);
        let (offsets, placed) = pack(&ones, &shares_bits, stride, 1, None);
        assert_eq!(offsets[..3], [0, 8, 0]);
        assert_eq!(placed[0].iter().map(|p| p.1).max(), Some(14));
        assert_eq!(placed[0].len(), 3);
    }

    #[test]
    fn a_heap_tile_holds_only_members_that_share_a_page() {
        const T: u64 = PAGE as u64;
        let page = |n: usize| [1, n];
        // 0: placed whole (depth), two tiles over pages 1 and 2. 1: three
        // tiles over page 1 alone; shares with 0. 2: one tile over page 3.
        let sizes = [(2 * T, T), (3 * T, T), (T, T)];
        let whole = [true, false, false];
        let pages_of = vec![vec![page(1), page(2)], vec![page(1)], vec![page(3)]];
        let mut shares = vec![vec![false; 3]; 3];
        shares[0][1] = true;
        shares[1][0] = true;
        let (shares_bits, stride) = to_shares_bits(&shares);
        let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares_bits, stride, None);
        // The whole one on its own pages; 1 over its page, then on 0's
        // second tile (they share), then a new tile (not 2's).
        assert_eq!(offsets[0], 0);
        assert!(maps[0].is_none());
        assert_eq!(maps[1].as_deref(), Some(&[0, 1, 3][..]));
        assert_eq!(maps[2].as_deref(), Some(&[2][..]));
        assert_eq!(top, 4);
        // Sound: no tile holds two members that do not share.
        let mut on = vec![Vec::new(); top as usize];
        for t in 0..2 {
            on[t].push(0);
        }
        for (i, map) in maps.iter().enumerate() {
            for &t in map.iter().flatten() {
                on[t as usize].push(i);
            }
        }
        assert!(on.iter().all(|there| there.iter().all(|&i| there.iter().all(|&j| i == j || shares[i][j]))));
    }

    #[test]
    fn random_pools_never_put_members_that_share_nothing_on_one_tile() {
        const T: u64 = PAGE as u64;
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..200 {
            let n = 2 + rnd(30) as usize;
            let pool = 4 + rnd(60) as usize;
            let mut sizes = Vec::new();
            let mut whole = Vec::new();
            let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
            for _ in 0..n {
                let count = 1 + rnd(8) as usize;
                let mut its: Vec<[usize; 2]> = Vec::new();
                for _ in 0..count {
                    let page = [0, rnd(pool as u64) as usize];
                    if !its.contains(&page) {
                        its.push(page);
                    }
                }
                // Host copies larger or smaller than the title's pages.
                let tiles = (its.len() as u64 + rnd(4)).saturating_sub(1).max(1);
                sizes.push((tiles * T, T << rnd(2)));
                whole.push(rnd(4) == 0);
                pages_of.push(its);
            }
            let mut shares = vec![vec![false; n]; n];
            for i in 0..n {
                for j in 0..n {
                    shares[i][j] = i != j && pages_of[i].iter().any(|p| pages_of[j].contains(p));
                }
            }
            let (shares_bits, stride) = to_shares_bits(&shares);
            let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares_bits, stride, None);
            let mut on: Vec<Vec<usize>> = vec![Vec::new(); top as usize];
            for i in 0..n {
                if whole[i] {
                    assert!(maps[i].is_none());
                    assert_eq!(offsets[i] % sizes[i].1, 0, "a whole one keeps its alignment");
                    for t in offsets[i] / T..(offsets[i] + sizes[i].0).div_ceil(T) {
                        on[t as usize].push(i);
                    }
                } else {
                    let map = maps[i].as_ref().unwrap();
                    assert_eq!(map.len() as u64, sizes[i].0 / T, "every tile mapped");
                    let mut seen = map.clone();
                    seen.sort_unstable();
                    seen.dedup();
                    assert_eq!(seen.len(), map.len(), "no two of a member's tiles on one heap tile");
                    for &t in map {
                        on[t as usize].push(i);
                    }
                }
            }
            for there in &on {
                for &i in there {
                    for &j in there {
                        assert!(i == j || shares[i][j], "members {i} and {j} share no page but a tile");
                    }
                }
            }
        }
    }

    #[test]
    fn a_reserved_texture_is_made_in_tiles_and_a_buffer_as_it_is() {
        let texture = D3D12_RESOURCE_DESC {
            Dimension: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 65536,
            ..Default::default()
        };
        assert_eq!(reserved_desc(&texture).Layout, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE);
        assert_eq!(reserved_desc(&texture).Alignment, 0);
        let buffer = buffer_desc(1 << 16);
        assert_eq!(reserved_desc(&buffer).Layout, buffer.Layout);
    }

    #[test]
    fn allowed_overlap_scales_common_console_bytes_to_host_size() {
        // 1 MiB shared out of a 4 MiB (host 4 MiB) and 2 MiB (host 3 MiB) member -> min(1 MiB, 1.5 MiB) = 1 MiB.
        assert_eq!(allowed_overlap(1 << 20, 4 << 20, 4 << 20, 2 << 20, 3 << 20), 1 << 20);
        // Zero common bytes allows zero host overlap even if pages touch.
        assert_eq!(allowed_overlap(0, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 0);
        // Full overlap caps at the smaller member's host size.
        assert_eq!(allowed_overlap(2 << 20, 4 << 20, 4 << 20, 2 << 20, 2 << 20), 2 << 20);
    }

    #[test]
    fn alias_overlap_limit_defaults_on_and_respects_kill_switches() {
        assert!(parse_alias_overlap_limit(None));
        assert!(parse_alias_overlap_limit(Some("")));
        assert!(parse_alias_overlap_limit(Some("1")));
        assert!(parse_alias_overlap_limit(Some("on")));
        for off in ["0", " 0 ", "off", "OFF", "false", "no"] {
            assert!(!parse_alias_overlap_limit(Some(off)), "{off:?} must disable LARP_ALIAS_OVERLAP_LIMIT");
        }
    }

    #[test]
    fn pack_members_respects_common_byte_overlap_limit() {
        const T: u64 = PAGE as u64;
        // Three members: 0 (4 tiles), 1 (4 tiles), 2 (4 tiles).
        // 0 and 1 share 1 tile; 0 and 2 share 0 bytes (even if sharing a page); 1 and 2 share 2 tiles.
        let ones = [
            Packed { size: 4 * T, alignment: T, heap: 0, address: 0 },
            Packed { size: 4 * T, alignment: T, heap: 0, address: 1 },
            Packed { size: 4 * T, alignment: T, heap: 0, address: 2 },
        ];
        let mut shares = vec![vec![true; 3]; 3];
        for i in 0..3 {
            shares[i][i] = false;
        }
        let (shares_bits, stride) = to_shares_bits(&shares);
        let allow = [
            0, T, 0,
            T, 0, 2 * T,
            0, 2 * T, 0,
        ];
        let (offsets, _) = pack(&ones, &shares_bits, stride, 1, Some(&allow));
        for i in 0..3 {
            for j in (i + 1)..3 {
                let ov = (offsets[i] + ones[i].size).min(offsets[j] + ones[j].size)
                    .saturating_sub(offsets[i].max(offsets[j]));
                assert!(
                    ov <= allow[i * 3 + j],
                    "pair ({i}, {j}) overlapped by {ov} > allowed {}",
                    allow[i * 3 + j]
                );
            }
        }
        // Member 1 overlaps member 0 by at most 1 tile (placed at 3*T, not 0).
        assert_eq!(offsets[0], 0);
        assert_eq!(offsets[1], 3 * T);
        // Member 2 cannot overlap member 0 at all, and overlaps member 1 by <= 2 tiles -> offset 5*T.
        assert_eq!(offsets[2], 5 * T);
    }

    #[test]
    fn tile_layout_respects_common_byte_overlap_limit_across_random_pools() {
        const T: u64 = PAGE as u64;
        let mut seed = 0x71e3_9b4d_10a5_c8f3u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..100 {
            let n = 2 + rnd(20) as usize;
            let pool = 4 + rnd(32) as usize;
            let mut sizes = Vec::new();
            let mut whole = Vec::new();
            let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
            for _ in 0..n {
                let count = 1 + rnd(6) as usize;
                let mut its: Vec<[usize; 2]> = Vec::new();
                for _ in 0..count {
                    let page = [0, rnd(pool as u64) as usize];
                    if !its.contains(&page) {
                        its.push(page);
                    }
                }
                let tiles = (its.len() as u64 + rnd(3)).saturating_sub(1).max(1);
                sizes.push((tiles * T, T << rnd(2)));
                whole.push(rnd(3) == 0);
                pages_of.push(its);
            }
            let mut shares = vec![vec![false; n]; n];
            let mut allow = vec![0u64; n * n];
            for i in 0..n {
                for j in (i + 1)..n {
                    let shared_pages = pages_of[i].iter().filter(|p| pages_of[j].contains(p)).count() as u64;
                    if shared_pages > 0 {
                        shares[i][j] = true;
                        shares[j][i] = true;
                        // Allow 0..=shared_pages tiles (testing both disjoint sub-page 0 and partial limits).
                        let lim = rnd(shared_pages + 1) * T;
                        allow[i * n + j] = lim;
                        allow[j * n + i] = lim;
                    }
                }
            }
            let (shares_bits, stride) = to_shares_bits(&shares);
            let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares_bits, stride, Some(&allow));
            let mut on: Vec<Vec<usize>> = vec![Vec::new(); top as usize];
            for i in 0..n {
                if whole[i] {
                    assert!(maps[i].is_none());
                    assert_eq!(offsets[i] % sizes[i].1, 0);
                    for t in offsets[i] / T..(offsets[i] + sizes[i].0).div_ceil(T) {
                        on[t as usize].push(i);
                    }
                } else {
                    let map = maps[i].as_ref().unwrap();
                    assert_eq!(map.len() as u64, sizes[i].0 / T);
                    let mut seen = map.clone();
                    seen.sort_unstable();
                    seen.dedup();
                    assert_eq!(seen.len(), map.len());
                    for &t in map {
                        on[t as usize].push(i);
                    }
                }
            }
            let mut actual = vec![0u64; n * n];
            for there in &on {
                for &i in there {
                    for &j in there {
                        if i != j {
                            assert!(shares[i][j]);
                            actual[i * n + j] += T;
                        }
                    }
                }
            }
            for i in 0..n {
                for j in (i + 1)..n {
                    assert!(
                        actual[i * n + j] <= allow[i * n + j],
                        "tiled pair ({i}, {j}) overlapped by {} > allowed {}",
                        actual[i * n + j],
                        allow[i * n + j]
                    );
                }
            }
        }
    }
}
