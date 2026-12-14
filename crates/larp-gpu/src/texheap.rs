//! Host textures for the textures the title places, cut from heaps that
//! stay.
//!
//! A committed texture is an allocation of the graphics kernel's on
//! Microsoft's runtime, and the title places textures by the thousand a
//! second while it streams: a capture of a drive had 171,774 of them in
//! 150 s at 0.31 ms each on the title's render thread, 72% of the time of
//! its long frames. A texture placed in a heap that
//! is there already asks the kernel for nothing.
//!
//! The heaps and their pieces are D3D12 Memory Allocator's (`d3d12ma/`,
//! built by `build.rs`), behind the functions here: heaps of [`BLOCK`]
//! bytes in two pools of the layer's, by what they may hold
//! (`d3d12ma/shim.cpp` has why the pools are the layer's and their heaps of
//! one size), and a piece taken back when the host destroys the texture
//! placed in it (the piece is the texture's private data).
//!
//! Whether a heap may be made for a texture is the budget's word
//! (`crate::cardmem::may_grow`): while the card's use with one more heap is
//! at or under the target, it may; from there a texture takes free space of
//! the heaps there are, which `crate::mips` holds free by dropping kept
//! textures. A texture that finds no room there has a heap made all the
//! same, counted: it is one the title shows. A texture larger than a heap
//! has a heap of its own, counted.
//!
//! A texture that takes 128 KiB or less at the default 64 KiB is placed
//! on 4 KiB instead where the host allows it and it then takes less
//! (`d3d12ma/shim.cpp` `on_4k`): the title streams tens of thousands of
//! textures smaller than 64 KiB, and at the default each takes that. They
//! have heaps of their own, so that their coming and going leaves the
//! larger textures' heaps whole spaces.
//! Counted with the budget's line (`crate::cardmem`).
//!
//! What the device answers for a description is asked once and kept
//! (`d3d12ma/shim.cpp` `allocation_info`, 4096-slot shared cache behind the
//! lock-free TLS L1 cache), and a texture's bytes can be returned alongside it
//! ([`texture_with_bytes`]) rather than re-queried. The allocator's worst-case
//! TLSF search of a heap that cannot take a texture looks only where one could
//! fit (`d3d12ma/D3D12MemAlloc.cpp`, marked `larp:`, with the same result).
//!
//! The layer lets a texture go only once the submissions that name
//! it have finished, so a piece is not taken again while the card may use
//! it. A piece holds what the texture before it held: the levels a
//! placement shows are uploaded before they are read
//! (`crate::texevents`).

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, ID3D12Device, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{HRESULT, Interface};

unsafe extern "C" {
    fn larp_d3d12ma_create(
        device: *mut c_void,
        adapter: *mut c_void,
        block: u64,
        pack: i32,
        rt_priority: u32,
        uav_priority: u32,
        heaps: *mut *mut c_void,
    ) -> HRESULT;
    fn larp_d3d12ma_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
    ) -> HRESULT;
    fn larp_d3d12ma_bytes(heaps: *mut c_void, all: *mut u64, taken: *mut u64);
    fn larp_d3d12ma_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_heap_of(texture: *mut c_void) -> u64;
    fn larp_d3d12ma_heap_used(heaps: *mut c_void, heap: u64) -> u64;
    fn larp_d3d12ma_repromote_rt_heaps(heaps: *mut c_void, device: *mut c_void) -> u32;
    #[cfg(test)]
    fn larp_d3d12ma_selftest_heap_table() -> i32;
    #[cfg(test)]
    fn larp_d3d12ma_info_key_equal(a: *const D3D12_RESOURCE_DESC, b: *const D3D12_RESOURCE_DESC) -> i32;
}

/// Top-tier heap block sizes: 64 MiB on 16+ GB GPUs, 32 MiB compact mode on
/// <= 12 GB GPUs under `LARP_TEXHEAP_PACK` (with size-segregated 8/16/32 MiB
/// sub-pools and TLSF best-fit packing).
pub(crate) const BLOCK: u64 = 64 << 20;
const BLOCK_COMPACT: u64 = 32 << 20;

/// Parses `LARP_TEXHEAP_PACK`. Default ON; `0`/`off`/`false`/`no` disables.
fn parse_pack_on(value: Option<&str>) -> bool {
    let Some(v) = value.map(str::trim) else {
        return true;
    };
    !(v == "0"
        || v.eq_ignore_ascii_case("off")
        || v.eq_ignore_ascii_case("false")
        || v.eq_ignore_ascii_case("no"))
}

fn pack_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_pack_on(std::env::var("LARP_TEXHEAP_PACK").ok().as_deref());
        tracing::info!(
            on,
            "placed textures: size-segregated best-fit heap packing (LARP_TEXHEAP_PACK, default on; 0/off disables)"
        );
        on
    })
}

/// Selects the top-tier heap block size: honors bounded `LARP_TEX_BLOCK_MB`
/// (`8..=256` MiB), otherwise chooses 32 MiB when `pack && compact_budget`
/// (<= 12 GB GPUs) and 64 MiB otherwise.
fn select_block_size(override_mb: Option<&str>, pack: bool, compact_budget: bool) -> u64 {
    if let Some(raw) = override_mb
        && let Ok(mb) = raw.trim().parse::<u64>()
        && (8..=256).contains(&mb)
    {
        return mb << 20;
    }
    if pack && compact_budget { BLOCK_COMPACT } else { BLOCK }
}

/// Selects WDDM residency priorities for D3D12MA RT/DS pool `[1]` (plus
/// dedicated RT/DS heaps) and dedicated UAV texture heaps (`0` leaves WDDM
/// default `NORMAL`).
const fn texheap_priorities(residency_on: bool) -> (u32, u32) {
    if residency_on {
        (
            crate::residency::Priority::Critical.raw().0 as u32,
            crate::residency::Priority::Elevated.raw().0 as u32,
        )
    } else {
        (0, 0)
    }
}

/// The allocator and its pools (the shim's `Heaps`), kept for the run.
struct Allocator {
    raw: *mut c_void,
    block: u64,
}
// SAFETY: D3D12 Memory Allocator's allocator is made for use from any
// thread (its own locks).
unsafe impl Send for Allocator {}
// SAFETY: as above.
unsafe impl Sync for Allocator {}

static ALLOCATOR: OnceLock<Option<Allocator>> = OnceLock::new();

fn allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    if let Some(a) = ALLOCATOR.get() {
        return a.as_ref();
    }
    // Query budget before entering `OnceLock::get_or_init` to avoid any re-entrancy
    // through `cardmem::look() -> texheap::bytes()`.
    let pack = pack_on();
    let override_mb = std::env::var("LARP_TEX_BLOCK_MB").ok();
    let compact = if pack { crate::cardmem::compact_texheap_budget(host) } else { false };
    let block = select_block_size(override_mb.as_deref(), pack, compact);
    let (rt_priority, uav_priority) = texheap_priorities(crate::residency::enabled());
    ALLOCATOR
        .get_or_init(|| {
            // SAFETY: plain queries and object creation; the allocator
            // holds the device and the adapter it is given.
            let made = unsafe {
                (|| -> windows::core::Result<Allocator> {
                    let adapter: IDXGIAdapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?
                        .EnumAdapterByLuid(host.device.GetAdapterLuid())?;
                    let mut allocator = std::ptr::null_mut();
                    larp_d3d12ma_create(
                        host.device.as_raw(),
                        adapter.as_raw(),
                        block,
                        pack.into(),
                        rt_priority,
                        uav_priority,
                        &mut allocator,
                    )
                    .ok()?;
                    Ok(Allocator { raw: allocator, block })
                })()
            };
            match made {
                Ok(allocator) => {
                    if pack {
                        tracing::info!(
                            "placed textures: host textures cut from D3D12 Memory Allocator's size-segregated \
                             best-fit pools (top block {} MiB, compact={compact}), a heap made while the card's \
                             budget allows",
                            block >> 20
                        );
                    } else {
                        tracing::info!(
                            "placed textures: host textures cut from D3D12 Memory Allocator's heaps of {} MB in the \
                             layer's pools, a heap made while the card's budget allows",
                            block >> 20
                        );
                    }
                    Some(allocator)
                }
                Err(e) => {
                    tracing::error!(error = %e, "placed textures: no allocator for their host textures: none is made");
                    None
                }
            }
        })
        .as_ref()
}

/// A host texture of `desc` (the host's layout) in `state`, placed in a
/// piece of a heap of the allocator's (module comment: whether one may be
/// made for it), and the bytes it takes there: what the device answers for
/// the description it was placed with, as `GetResourceAllocationInfo` on
/// the texture's own description would. `None`, said once, if the
/// allocator or the host refuses it.
#[track_caller]
pub(crate) fn texture_with_bytes(
    host: &crate::host::Host,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<(ID3D12Resource, u64)> {
    let allocator = allocator(host)?;
    let mut texture = std::ptr::null_mut();
    let (mut bytes, mut how, mut saved) = (0u64, 0u32, 0u64);
    let grow = crate::cardmem::may_grow(allocator.block);
    // SAFETY: the allocator and the device are live; `desc` is a whole
    // description the caller holds; the out pointers are ours.
    let made = unsafe {
        larp_d3d12ma_texture(
            allocator.raw,
            host.device.as_raw(),
            desc,
            state.0,
            grow.into(),
            &mut texture,
            &mut bytes,
            &mut how,
            &mut saved,
        )
    };
    if made.is_err() || texture.is_null() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                error = %windows::core::Error::from(made),
                bytes,
                "placed textures: a host texture could not be placed in a heap: none is made (said once)"
            );
        });
        return None;
    }
    match how & 3 {
        1 => crate::cardmem::add(crate::cardmem::PAST_TARGET, 1),
        2 => crate::cardmem::add(crate::cardmem::OWN_HEAP, 1),
        _ => {}
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if how & 4 != 0 {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    crate::made::at("texture placed in a heap", bytes);
    // SAFETY: a reference the call gave us.
    Some((unsafe { ID3D12Resource::from_raw(texture) }, bytes))
}

/// The bytes of the heaps on the card and, of them, those in pieces taken
/// (the allocator's own counts); `None` before the first texture. A piece
/// given back is free space of its heap, for the next texture: the heap
/// itself goes back to the system only when it is empty, so letting
/// textures go lowers the second figure and, as a rule, not the card's
/// memory in use.
pub(crate) fn bytes() -> Option<[u64; 2]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut heaps, mut taken) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_bytes(allocator.raw, &mut heaps, &mut taken) };
    Some([heaps, taken])
}

/// The active top-tier block size of the pools, or [`BLOCK`] before init.
pub(crate) fn block_size() -> u64 {
    ALLOCATOR.get().and_then(Option::as_ref).map_or(BLOCK, |a| a.block)
}

/// The D3D12MA heap identifier of `texture` (non-zero `ID3D12Heap*` address),
/// or `None` if `texture` was not placed through this allocator.
pub(crate) fn heap_of(texture: &ID3D12Resource) -> Option<u64> {
    // SAFETY: `texture` is a live D3D12 resource pointer.
    let id = unsafe { larp_d3d12ma_heap_of(texture.as_raw()) };
    (id != 0).then_some(id)
}

/// Total live allocation bytes currently placed in `heap`, or `0` if the
/// allocator is not initialized or `heap` has no tracked live allocations.
pub(crate) fn heap_used(heap: u64) -> u64 {
    let Some(allocator) = ALLOCATOR.get().and_then(Option::as_ref) else {
        return 0;
    };
    // SAFETY: the allocator is live for the run.
    unsafe { larp_d3d12ma_heap_used(allocator.raw, heap) }
}

/// Refreshes WDDM residency priority and synchronously repromotes all live
/// RT/DS D3D12MA heaps back into local VRAM after a transient pressure event
/// (`#4684`). Returns the number of heaps repromoted.
pub(crate) fn repromote_rt_heaps(device: &ID3D12Device) -> u32 {
    if !crate::residency::repromote_enabled() {
        return 0;
    }
    let Some(allocator) = ALLOCATOR.get().and_then(Option::as_ref) else {
        return 0;
    };
    // SAFETY: `allocator` and `device` are live; `shim.cpp` balances
    // `MakeResident`/`Evict` and releases temporary `ID3D12Heap` COM refs.
    let moved = unsafe { larp_d3d12ma_repromote_rt_heaps(allocator.raw, device.as_raw()) };
    if moved > 0 {
        tracing::debug!(
            heaps = moved,
            "placed textures: repromoted D3D12MA RT/DS heaps to local VRAM after pressure"
        );
    }
    moved
}

/// The pools' heaps, their count and bytes, and the bytes of all the
/// allocator's heaps (the rest are heaps of one texture); `None` before
/// the first texture. A pass over the heaps: for a line, not a frame.
pub(crate) fn blocks() -> Option<[u64; 3]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut pooled, mut all, mut taken) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe {
        larp_d3d12ma_blocks(allocator.raw, &mut count, &mut pooled);
        larp_d3d12ma_bytes(allocator.raw, &mut all, &mut taken);
    }
    Some([count, pooled, all])
}

#[cfg(test)]
mod tests {
    use super::{
        BLOCK, BLOCK_COMPACT, larp_d3d12ma_info_key_equal, larp_d3d12ma_selftest_heap_table,
        parse_pack_on, select_block_size, texheap_priorities,
    };
    use crate::residency::Priority;

    #[test]
    fn texheap_pack_defaults_on_and_parses_kill_switches() {
        assert!(parse_pack_on(None));
        assert!(parse_pack_on(Some("")));
        assert!(parse_pack_on(Some("1")));
        assert!(parse_pack_on(Some("on")));
        assert!(parse_pack_on(Some("true")));
        for off in ["0", " 0 ", "off", "OFF", "false", "FALSE", "no", "NO "] {
            assert!(!parse_pack_on(Some(off)), "{off:?} must disable LARP_TEXHEAP_PACK");
        }
    }

    #[test]
    fn heap_block_size_uses_compact_on_tight_pack_and_bounds_override() {
        assert_eq!(select_block_size(None, true, true), BLOCK_COMPACT);
        assert_eq!(select_block_size(None, true, false), BLOCK);
        assert_eq!(select_block_size(None, false, true), BLOCK);
        assert_eq!(select_block_size(None, false, false), BLOCK);
        assert_eq!(select_block_size(Some(" 8 "), false, false), 8 << 20);
        assert_eq!(select_block_size(Some("32"), false, false), 32 << 20);
        assert_eq!(select_block_size(Some("256"), true, true), 256 << 20);
        assert_eq!(select_block_size(Some("7"), true, true), BLOCK_COMPACT);
        assert_eq!(select_block_size(Some("257"), true, false), BLOCK);
        assert_eq!(select_block_size(Some("invalid"), true, true), BLOCK_COMPACT);
    }

    #[test]
    fn texheap_residency_priorities_follow_residency_flag() {
        assert_eq!(
            texheap_priorities(true),
            (Priority::Critical.raw().0 as u32, Priority::Elevated.raw().0 as u32)
        );
        assert_eq!(texheap_priorities(false), (0, 0));
    }

    #[test]
    fn d3d12ma_lock_free_heap_table_selftest() {
        // SAFETY: pure CPU self-test on an isolated `HeapTable` (no D3D12 objects).
        let rc = unsafe { larp_d3d12ma_selftest_heap_table() };
        assert_eq!(rc, 0, "HeapTable C++ self-test failed with code {rc}");
    }

    /// The kept answers' key holds every field of a description: two that
    /// differ in any one are two keys. (The shim is built for Windows only.)
    #[cfg(windows)]
    #[test]
    fn every_field_of_a_description_is_in_its_key() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_BC7_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
        };
        let base = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 512,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 10,
            Format: DXGI_FORMAT_BC7_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };
        let equal = |a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC| {
            // SAFETY: two whole descriptions, read only.
            unsafe { larp_d3d12ma_info_key_equal(a, b) == 1 }
        };
        assert!(equal(&base, &base.clone()));
        let changes: [fn(&mut D3D12_RESOURCE_DESC); 11] = [
            |d| d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            |d| d.Alignment = 4096,
            |d| d.Width = 1024,
            |d| d.Height = 512,
            |d| d.DepthOrArraySize = 6,
            |d| d.MipLevels = 9,
            |d| d.Format = DXGI_FORMAT_R8G8B8A8_UNORM,
            |d| d.SampleDesc.Count = 4,
            |d| d.SampleDesc.Quality = 1,
            |d| d.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE,
            |d| d.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut other = base;
            change(&mut other);
            assert!(!equal(&base, &other), "field {i}");
        }
    }
}
