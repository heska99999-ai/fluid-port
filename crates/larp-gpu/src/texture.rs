//! Host copies of the title's textures beside the statements that fill
//! them (`crate::texevents`, `crate::mips`): what the host GPU writes into
//! them by a copy or resolve ([`host_written`]), the copy that brings a
//! view the title placed in another format up to date with the texture the
//! host writes in its memory ([`alias`]), and the detiling the statements
//! use ([`detile_into`]).
//!
//! A texture the title fills gets its bytes only at a statement of the
//! title's or a copy on the card; until the first, its host copy holds
//! zeros. Nothing reads title memory at a use. Diagnostics count a use of
//! such a texture that neither has reached ([`used`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::host::{HostList, host};
use crate::object::This;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// One part of a [`Through`]: its layout in the written texture's format,
/// then in the read one's.
type AliasPart = (
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
);

/// The buffer a texture the host writes is copied through into the texture
/// of a view the title placed in its memory in another format
/// ([`alias`]): every level of every layer as each of the two formats lays
/// it out for a copy (the same bytes: the texels are as wide), the written
/// texture's layout first.
struct Through {
    buffer: ID3D12Resource,
    written: D3D12_RESOURCE_DESC,
    read: D3D12_RESOURCE_DESC,
    parts: Vec<AliasPart>,
}

impl Through {
    fn fits(&self, written: &D3D12_RESOURCE_DESC, read: &D3D12_RESOURCE_DESC) -> bool {
        through_fits(&self.written, &self.read, written, read)
    }
}

/// Levels times layers of a texture of `d` (a volume's slices are one part).
fn alias_parts(d: &D3D12_RESOURCE_DESC) -> u32 {
    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        1
    } else {
        u32::from(d.DepthOrArraySize)
    };
    u32::from(d.MipLevels) * layers
}

/// Whether the cached [`Through`] descriptions still match the current
/// source (`written`) and view (`read`) textures.
fn through_fits(
    cached_written: &D3D12_RESOURCE_DESC,
    cached_read: &D3D12_RESOURCE_DESC,
    written: &D3D12_RESOURCE_DESC,
    read: &D3D12_RESOURCE_DESC,
) -> bool {
    cached_written == written && cached_read == read
}

/// Since the start: alias layouts rebuilt because the textures they were made
/// for changed ([`through_fits`]).
static THROUGH_STALE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The most levels times layers [`alias`] copies (a cube of nine levels).
const ALIAS_PARTS: u32 = 54;

// SAFETY: a device-local buffer only lists record copies with.
unsafe impl Send for Through {}
// SAFETY: as above.
unsafe impl Sync for Through {}

/// Cached copy strategy for [`alias`] keyed by `placed`: either a direct
/// GPU-to-GPU `CopyResource` (`[VODKA V1]` `LARP_ALIAS_DIRECT`) when formats
/// share a D3D12 typeless family and geometry matches exactly, or a staging
/// `Through` buffer for cross-family reinterpretation (e.g. `R32_UINT` ->
/// `R9G9B9E5`). Each entry stores `from.as_raw() as usize` so recreating a
/// target at the same address recomputes the plan cleanly.
#[derive(Clone)]
enum AliasPlan {
    Direct(usize, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DESC),
    Through(usize, Arc<Through>),
}

/// The copy plans of [`alias`], by the placed view's texture.
static THROUGH: Mutex<Option<HashMap<usize, AliasPlan>>> = Mutex::new(None);

fn parse_alias_direct(raw: Option<&str>) -> bool {
    !raw.map(str::trim).is_some_and(|v| {
        v == "0"
            || v.eq_ignore_ascii_case("off")
            || v.eq_ignore_ascii_case("false")
            || v.eq_ignore_ascii_case("no")
    })
}

/// Whether compatible aliased textures use direct GPU-to-GPU `CopyResource`
/// instead of an intermediate `Through` buffer (`LARP_ALIAS_DIRECT`, default ON;
/// `[VODKA V1]`).
fn alias_direct_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_alias_direct(std::env::var("LARP_ALIAS_DIRECT").ok().as_deref());
        tracing::info!(
            on,
            "texture: direct GPU CopyResource fast path for compatible aliased textures (LARP_ALIAS_DIRECT)"
        );
        on
    })
}

/// Whether `from` and `to` satisfy D3D12's `CopyResource` compatibility rules
/// (same non-buffer dimension, identical extents/mips/layers/samples, neither
/// depth-stencil, and identical or same-typeless-family DXGI formats).
fn can_copy_direct(from: &D3D12_RESOURCE_DESC, to: &D3D12_RESOURCE_DESC) -> bool {
    if from.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER || from.Dimension != to.Dimension {
        return false;
    }
    if from.Width != to.Width
        || from.Height != to.Height
        || from.DepthOrArraySize != to.DepthOrArraySize
        || from.MipLevels != to.MipLevels
        || from.SampleDesc.Count != to.SampleDesc.Count
        || from.SampleDesc.Quality != to.SampleDesc.Quality
    {
        return false;
    }
    if ((from.Flags | to.Flags) & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL).0 != 0 {
        return false;
    }
    let (ff, tf) = (from.Format.0 as u32, to.Format.0 as u32);
    if ff == 0 || tf == 0 {
        return false;
    }
    // Reject typed depth formats and dual-plane depth-stencil typeless formats.
    let is_depth = |fmt: u32| {
        matches!(fmt, 19 | 20 | 40 | 44 | 45 | 55)
    };
    if is_depth(ff) || is_depth(tf) {
        return false;
    }
    ff == tf || crate::resource::family(ff) == crate::resource::family(tf)
}

/// Brings `placed`, the texture of a view the title placed in the memory
/// of `source` in another format (`crate::resource::alias_of`), up to date
/// with what the host wrote to `source`: the texels of every level and
/// layer are copied as they are, through a buffer (the host copies between
/// two formats of one texel width in no other way). Recorded the first time
/// the list reads the view
/// and again whenever the list used `source` in another way since (wrote
/// it).
/// False if the copy cannot be made: the view shows what `placed`'s own
/// host copy holds.
pub(crate) fn alias(list: &HostList, placed: This, source: This) -> bool {
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    let (Some(to), Some(from)) = (
        crate::resource::host_resource(placed),
        crate::resource::host_resource(source),
    ) else {
        return false;
    };
    let Some(host) = host() else { return false };
    let from_raw = from.as_raw() as usize;
    // SAFETY: live textures.
    let (of_from, of_to) = unsafe { (from.GetDesc(), to.GetDesc()) };
    let plan = {
        let mut map = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
        let map = map.get_or_insert_with(HashMap::new);
        let (cached, stale_through) = match map.get(&(placed as usize)) {
            Some(p @ AliasPlan::Direct(r, w, rd))
                if *r == from_raw && through_fits(w, rd, &of_from, &of_to) =>
            {
                (Some(p.clone()), None)
            }
            Some(p @ AliasPlan::Through(r, t)) if *r == from_raw && t.fits(&of_from, &of_to) => {
                (Some(p.clone()), None)
            }
            Some(_) => match map.remove(&(placed as usize)) {
                Some(AliasPlan::Through(_, t)) => (None, Some(t)),
                _ => (None, None),
            },
            None => (None, None),
        };
        if let Some(stale) = stale_through {
            let n = THROUGH_STALE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n <= 8 || n.is_power_of_two() {
                tracing::debug!(
                    times = n,
                    view = ?placed,
                    texture = ?source,
                    parts = stale.parts.len(),
                    made_for = ?(stale.written.Format.0, stale.read.Format.0),
                    formats_now = ?(of_from.Format.0, of_to.Format.0),
                    parts_now = ?(alias_parts(&of_from), alias_parts(&of_to)),
                    "alias copies: cached layouts no longer match source/view textures; rebuilding"
                );
            }
        }
        match cached {
            Some(plan) => plan,
            None => {
                if alias_direct_enabled()
                    && from_raw != to.as_raw() as usize
                    && can_copy_direct(&of_from, &of_to)
                {
                    tracing::debug!(
                        view = ?placed,
                        texture = ?source,
                        width = of_from.Width,
                        height = of_from.Height,
                        written_as = of_from.Format.0,
                        read_as = of_to.Format.0,
                        "alias copies: using direct CopyResource fast path (same typeless family)"
                    );
                    let plan = AliasPlan::Direct(from_raw, of_from, of_to);
                    map.insert(placed as usize, plan.clone());
                    plan
                } else {
                    let parts = alias_parts(&of_from);
                    if parts == 0 || parts > ALIAS_PARTS || parts != alias_parts(&of_to) {
                        return false;
                    }
                    let mut rows = [(); 2]
                        .map(|()| vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); parts as usize]);
                    let mut bytes = [0u64; 2];
                    // SAFETY: plain queries; the out pointers are ours and
                    // hold `parts` layouts each.
                    unsafe {
                        host.device.GetCopyableFootprints(
                            &of_from,
                            0,
                            parts,
                            0,
                            Some(rows[0].as_mut_ptr()),
                            None,
                            None,
                            Some(&mut bytes[0]),
                        );
                        host.device.GetCopyableFootprints(
                            &of_to,
                            0,
                            parts,
                            0,
                            Some(rows[1].as_mut_ptr()),
                            None,
                            None,
                            Some(&mut bytes[1]),
                        );
                    }
                    let alike = rows[0].iter().zip(&rows[1]).all(|(a, b)| {
                        let (fa, fb) = (a.Footprint, b.Footprint);
                        a.Offset == b.Offset
                            && (fa.Width, fa.Height, fa.Depth, fa.RowPitch)
                                == (fb.Width, fb.Height, fb.Depth, fb.RowPitch)
                    });
                    if bytes[0] == 0 || bytes[0] != bytes[1] || !alike {
                        return false;
                    }
                    let Some(buffer) = host.uav_buffer(crate::hostmem::Pool::Textures, bytes[0]) else {
                        return false;
                    };
                    crate::host::name(&buffer, || {
                        format!(
                            "alias copy {}x{} f{} to f{}",
                            of_from.Width, of_from.Height, of_from.Format.0, of_to.Format.0
                        )
                    });
                    tracing::debug!(
                        view = ?placed,
                        texture = ?source,
                        width = of_from.Width,
                        height = of_from.Height,
                        parts,
                        written_as = of_from.Format.0,
                        read_as = of_to.Format.0,
                        "alias copies: a view placed in the memory of a texture the host writes, in another format, is read from that texture by a copy on the host"
                    );
                    let [of_written, of_read] = rows;
                    let through = Arc::new(Through {
                        buffer,
                        written: of_from,
                        read: of_to,
                        parts: of_written.into_iter().zip(of_read).collect(),
                    });
                    let plan = AliasPlan::Through(from_raw, through);
                    map.insert(placed as usize, plan.clone());
                    plan
                }
            }
        }
    };
    let first = list.first_use(placed as usize);
    // Copied at the list's first use of the view and again after a write
    // of the source in the list (its last use is then another than this
    // read). The copy stands where the title reads the view: when the
    // source rests in SHADER_RESOURCE, `bracket_in_list` moves it to
    // COPY_SOURCE around the copy and back; the view's own texture is one
    // the title does not track, in the common layout, which holds the
    // copy's write.
    let source_copy = crate::resource::host_side(source).map(|(copy, _)| copy);
    let written = source_copy.as_ref().is_some_and(|copy| {
        const SHADER_READ: u32 = 0x40 | 0x80;
        list.uses(source, copy, if copy.rest().is_some() { COPY_SOURCE } else { SHADER_READ })
    });
    if !first && !written {
        return true;
    }
    crate::list::uses(list, placed, COPY_DEST);
    crate::formatviews::add(crate::formatviews::N::Copies, 1);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("alias copy of {source:?} into {placed:?}"));
    // Bracket `source` to `LAYOUT_COPY_SOURCE` around the copy read when its
    // current layout does not hold `COPY_SOURCE` (e.g. `LAYOUT_SHADER_RESOURCE`).
    let (to_copy, back_from_copy) = if let Some(copy) = &source_copy {
        crate::barriers::bracket_in_list(
            list,
            copy,
            crate::barriers::LAYOUT_SHADER_RESOURCE,
            crate::barriers::ACCESS_COPY_SOURCE,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    let through = match plan {
        AliasPlan::Direct(_, _, _) => {
            #[cfg(feature = "diagnostics")]
            if crate::host::timing_run()
                && let Some(key) = crate::copystat::where_wanted("alias copy")
            {
                let side = |t: &ID3D12Resource| {
                    // SAFETY: a live resource.
                    let d = unsafe { t.GetDesc() };
                    format!(
                        "{}x{}x{} mips {} f{} {}",
                        d.Width,
                        d.Height,
                        d.DepthOrArraySize,
                        d.MipLevels,
                        d.Format.0,
                        crate::host::heap_kind(t)
                    )
                };
                crate::copystat::where_note(
                    key,
                    format!(
                        "direct CopyResource from {source:?} ({}) into {placed:?} ({}), {}",
                        side(from),
                        side(to),
                        if first {
                            "the list's first read of the view"
                        } else {
                            "the source was used another way since the last copy"
                        }
                    ),
                );
            }
            // SAFETY: an open list and live compatible resources; `from` is
            // bracketed to COPY_SOURCE when needed and `to` rests in COMMON.
            unsafe {
                crate::barriers::record_textures7(&list.list7, &to_copy);
                list.list.CopyResource(to, from);
                crate::barriers::record_textures7(&list.list7, &back_from_copy);
            }
            return true;
        }
        AliasPlan::Through(_, through) => through,
    };
    let part = |texture: &ID3D12Resource, index: usize| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: index as u32,
        },
    };
    let rows = |row: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(&through.buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: *row,
        },
    };
    let (common, read, written) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    // The timing run's slowest programs: what this copy moves.
    #[cfg(feature = "diagnostics")]
    if crate::host::timing_run()
        && let Some(key) = crate::copystat::where_wanted("alias copy")
    {
        let side = |t: &ID3D12Resource| {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!(
                "{}x{}x{} mips {} f{} {}",
                d.Width,
                d.Height,
                d.DepthOrArraySize,
                d.MipLevels,
                d.Format.0,
                crate::host::heap_kind(t)
            )
        };
        // SAFETY: a live buffer.
        let bytes = unsafe { through.buffer.GetDesc() }.Width;
        crate::copystat::where_note(
            key,
            format!(
                "from {source:?} ({}) through a buffer of {bytes:#x} bytes ({}) into {placed:?} ({}): two texture copies \
                 of {} parts, {}",
                side(from),
                crate::host::heap_kind(&through.buffer),
                side(to),
                through.parts.len(),
                if first { "the list's first read of the view" } else { "the source was used another way since the last copy" }
            ),
        );
    }
    // SAFETY: an open list and live resources; the buffer is as big as
    // the footprints and rests in the common state between copies.
    unsafe {
        crate::barriers::record_textures7(&list.list7, &to_copy);
        list.list
            .ResourceBarrier(&[crate::host::transition(&through.buffer, common, written)]);
        for (index, (of_written, _)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&rows(of_written), 0, 0, 0, &part(from, index), None);
        }
        crate::barriers::record_textures7(&list.list7, &back_from_copy);
        list.list
            .ResourceBarrier(&[crate::host::transition(&through.buffer, written, read)]);
        for (index, (_, of_read)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&part(to, index), 0, 0, 0, &rows(of_read), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(&through.buffer, read, common)]);
    }
    list.keep(&through.buffer);
    true
}

/// A host copy or resolve writes `resource`: its contents are on the host,
/// not in title memory, which stays as it was (a flag on the resource,
/// `crate::resource::host_wrote`).
pub(crate) fn host_written(resource: This) {
    let new = crate::resource::note_host_written(resource);
    // Diagnostics: where its title memory is, for placed views
    // the title reads that memory through ([`placed_in_host_written`]).
    if new && let Some((at, desc)) = crate::resource::texture_memory(resource) {
        // SAFETY: 56 bytes in the description's layout.
        let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
        let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
        if !at.is_null() && bytes > 0 {
            HOST_WRITTEN_AT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(at as u64, (bytes, words[4], words[6], words[7], words[8], resource as usize));
        }
    }
}

/// The title memory of textures the host copied into, by address: bytes
/// and description words 4, 6, 7 and 8 (width, height, layers and levels,
/// format).
static HOST_WRITTEN_AT: Mutex<std::collections::BTreeMap<u64, (u64, u32, u32, u32, u32, usize)>> =
    Mutex::new(std::collections::BTreeMap::new());

/// A texture the title placed at `address` (description words `desc`) was
/// made: says so (the first 200) if it lies in the memory of a texture the host
/// copied into ([`host_written`]). Its own host copy is not where the copy
/// wrote: the copied texels are on the card in the other texture, and only
/// [`alias`] brings them to this view.
pub(crate) fn placed_in_host_written(address: u64, desc: &[u32; 14]) {
    let hit = {
        let map = HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner());
        map.range(..=address)
            .next_back()
            .filter(|(at, d)| address < **at + d.0)
            .map(|(at, d)| (*at, *d))
    };
    if let Some((at, (bytes, width, height, layers_levels, format, _))) = hit {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 200 {
            tracing::debug!(
                view_address = format_args!("{address:#x}"),
                view_offset = address - at,
                view_width = desc[4],
                view_height = desc[6],
                view_layers_levels = format_args!("{:#x}", desc[7]),
                view_format = desc[8],
                copied_address = format_args!("{at:#x}"),
                copied_bytes = bytes,
                copied_width = width,
                copied_height = height,
                copied_layers_levels = format_args!("{layers_levels:#x}"),
                copied_format = format,
                "placed textures: a view lies in the memory of a texture the host copied into: its own host copy holds none of what the copy wrote (the first 200)"
            );
        }
    }
}

/// Whether the host GPU wrote `resource` by a copy or resolve
/// ([`host_written`]): its host copy cannot be made again from title
/// memory. `resource` is a live resource.
pub(crate) fn host_wrote(resource: usize) -> bool {
    crate::resource::host_wrote(resource as This)
}

/// The title released a resource.
pub(crate) fn forget(resource: usize) {
    // Its memory may be given to other textures now (one run: most of the
    // lines of `placed_in_host_written` were views in memory a released
    // texture had held).
    HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, d| d.5 != resource);
    let mut through = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(through) = through.as_mut() {
        through.remove(&resource);
    }
}

/// Diagnostics, since the last line and since the start: uses of a texture
/// the title fills whose host copy no statement fed and no list wrote
/// ([`used`]).
#[cfg(feature = "diagnostics")]
static UNFED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Diagnostics: a use of title texture `resource`, one the title fills
/// ([`title_written`]): a table's read, a copy's source, the upscaler's
/// input (not the making of a slot). A host copy the title's events feed is
/// counted by them (`crate::texevents::serves`, with its check); one no
/// statement fed and no list wrote holds zeros, and is counted here and
/// named once per description (the first 64): what it is, how it came to
/// be and whether the title's events reach it
/// (`crate::resource::describe_at`). A kind named here in the world is a
/// kind of texture with no statement.
#[cfg(feature = "diagnostics")]
pub(crate) fn used(resource: This) {
    if crate::texevents::serves(resource) || crate::resource::host_wrote(resource) {
        return;
    }
    for n in &UNFED {
        n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let Some((memory, desc)) = crate::resource::texture_memory(resource) else { return };
    let (width, height, slices, levels, format) = desc.brief();
    let shape = format!("{width}x{height}x{slices}, {levels} levels, format {format}");
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() >= 64 || seen.contains(&shape) {
            return;
        }
        seen.push(shape.clone());
    }
    tracing::debug!(
        frame = crate::frame::current(),
        address = format_args!("{:#x}", memory as usize),
        texture = %crate::resource::describe_at(memory as u64, Some(resource)),
        "a texture used before any statement of the title's or copy on the card reached it, of a description not \
         named yet: {shape}"
    );
}

/// Diagnostics: the line of [`used`], per frame since the last.
#[cfg(feature = "diagnostics")]
pub(crate) fn unfed_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::debug!(
        "  textures used before any statement of the title's or copy on the card reached them (a table's read, a \
         copy's source, the upscaler's input; their host copies hold zeros) per frame: {:.2}, since the start {}",
        UNFED[0].swap(0, Relaxed) as f64 / frames,
        UNFED[1].load(Relaxed),
    );
}

/// Whether a host texture's contents are the title's to state (it fills
/// them itself): a texture the host GPU does not render to or write.
#[cfg(feature = "diagnostics")]
pub(crate) fn title_written(texture: &ID3D12Resource) -> bool {
    const TARGET_DEPTH_UNORDERED: i32 = 0x7;
    // SAFETY: a live resource.
    unsafe { texture.GetDesc() }.Flags.0 & TARGET_DEPTH_UNORDERED == 0
}

/// One subresource to detile into upload memory: the title's level and
/// array slice, and where its rows go (the footprint's offset is from
/// `data`) with their count.
pub(crate) struct Part {
    pub(crate) mip: u32,
    pub(crate) slice: u32,
    pub(crate) footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    pub(crate) rows: u32,
}

/// Detiles the subresources `parts` of a texture laid out as `layout` from
/// `tiled` (its memory from the start, at least as far as the levels named
/// reach) into upload memory at `data`. False if one could not be detiled
/// (said once).
pub(crate) fn detile_into(layout: &larp_formats::texture::Layout, tiled: &[u8], data: *mut u8, parts: &[Part]) -> bool {
    let _zone = larp_tracy::zone!("texture: detile");
    for p in parts {
        let f = p.footprint.Footprint;
        let pitch = f.RowPitch as usize;
        let len = pitch * p.rows as usize * f.Depth as usize;
        // SAFETY: the caller's upload memory holds every part's footprint.
        let linear = unsafe { std::slice::from_raw_parts_mut(data.add(p.footprint.Offset as usize), len) };
        if let Err(e) = layout.detile(tiled, p.mip, p.slice, linear, pitch, pitch * p.rows as usize) {
            once!(?e, mip = p.mip, slice = p.slice, desc = ?layout.desc, "texture of a title event not detiled");
            return false;
        }
    }
    true
}

/// Whether `[at, at + len)` is committed memory (streamed textures may be
/// unmapped until their pages arrive).
pub(crate) fn committed(at: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let (there, of) = readable(at as usize, len, true);
    there == of
}

// The two questions above and below are not put to `VirtualQuery`, which
// answers with the length of the run of pages in the same state, found by
// walking the page tables to the run's end: 8.8 ms for one question in the
// title's 1.1 GB block (round 6). Asked three or more times for each of
// 3,000 textures a frame, the walks took 208-264 ms a frame, and
// the submitting thread's write-watch askings waited behind them (one run:
// 8-22 askings a frame of 6-21 ms each, 46-172 ms).

/// Of the kernel's pages that hold `[at, at + len)` (`len > 0`): how many
/// can be read, and how many there are; with `all`, it stops at the first
/// that cannot. One question to the kernel for up to 256 pages at once
/// (`QueryWorkingSetEx`: the state of each page asked about, no walk); a
/// page not in the working set may still be there (never touched, or
/// trimmed), and a one-byte read through the kernel says.
/// A page that is committed and may not be read counts as not there, which
/// is what the callers ask for: they read or write the memory next.
fn readable(at: usize, len: usize, all: bool) -> (usize, usize) {
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const KERNEL_PAGE: usize = 4096;
    let (first, last) = (at / KERNEL_PAGE, at.saturating_add(len - 1) / KERNEL_PAGE);
    let of = last - first + 1;
    let mut there = 0;
    // SAFETY: plain data.
    let mut info: [PSAPI_WORKING_SET_EX_INFORMATION; 256] = unsafe { std::mem::zeroed() };
    let mut page = first;
    while page <= last {
        let n = (last - page + 1).min(info.len());
        for (i, entry) in info[..n].iter_mut().enumerate() {
            entry.VirtualAddress = ((page + i) * KERNEL_PAGE) as *mut _;
        }
        // SAFETY: `n` entries of the size given; our own process.
        let asked = unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                info.as_mut_ptr().cast(),
                (n * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
            )
        } != 0;
        for (i, entry) in info[..n].iter().enumerate() {
            // Bit 0 of the answer: the page is in the working set.
            // SAFETY: plain data the query filled in.
            let valid = asked && unsafe { entry.VirtualAttributes.Flags } & 1 != 0;
            let mut byte = [0u8];
            if valid || crate::host::read_into(((page + i) * KERNEL_PAGE) as *const u8, &mut byte) {
                there += 1;
            } else if all {
                return (there, of);
            }
        }
        page += n;
    }
    (there, of)
}

/// How many bytes of `[at, at + len)` are committed memory: all of a
/// texture that is there, some of one streaming in (its smaller mips lie
/// at the start of its memory, and their pages are mapped first), none of
/// one not there. With neither the first nor the last page committed the
/// answer is none without a look at the pages between (two queries).
#[cfg(feature = "diagnostics")]
pub(crate) fn mapped_bytes(at: *const u8, len: usize) -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if len == 0 {
        return 0;
    }
    let start = at as usize;
    let end = start.saturating_add(len);
    if !committed(at, 1) && !committed((end - 1) as *const u8, 1) {
        return 0;
    }
    // By 64 KiB block, one page asked of each: the title's memory is
    // mapped in blocks of that size (the console's page), and the
    // answer is a measure of how much of a texture has arrived, not a
    // promise that every byte can be read. By page, a texture half there
    // cost a failed kernel read for each of its missing pages at each
    // asking: 1,663 textures "uploaded in part", asked every frame, took
    // 90-160 ms a frame.
    const BLOCK: usize = 64 << 10;
    const KERNEL_PAGE: usize = 4096;
    let last_byte = start.saturating_add(len - 1);
    let (first, last) = (start / BLOCK, last_byte / BLOCK);
    // SAFETY: plain data.
    let mut info: [PSAPI_WORKING_SET_EX_INFORMATION; 256] = unsafe { std::mem::zeroed() };
    let mut there = 0u64;
    let mut block = first;
    while block <= last {
        let n = (last - block + 1).min(info.len());
        for (i, entry) in info[..n].iter_mut().enumerate() {
            let lo = ((block + i) * BLOCK).max(start);
            entry.VirtualAddress = (lo & !(KERNEL_PAGE - 1)) as *mut _;
        }
        // SAFETY: `n` entries of the size given; our own process.
        let asked = unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                info.as_mut_ptr().cast(),
                (n * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
            )
        } != 0;
        for (i, entry) in info[..n].iter().enumerate() {
            let base = (block + i) * BLOCK;
            let lo = base.max(start);
            let hi = base.saturating_add(BLOCK).min(end);
            let probe = (lo & !(KERNEL_PAGE - 1)) as *const u8;
            // SAFETY: plain data the query filled in.
            let valid = asked && unsafe { entry.VirtualAttributes.Flags } & 1 != 0;
            let mut byte = [0u8];
            if valid || crate::host::read_into(probe, &mut byte) {
                there += (hi - lo) as u64;
            }
        }
        block += n;
    }
    there
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        D3D12_RESOURCE_DIMENSION_TEXTURE3D, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_NONE,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

    use super::{can_copy_direct, parse_alias_direct};

    fn tex2d(format: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 4,
            Format: DXGI_FORMAT(format as i32),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        }
    }

    #[test]
    fn alias_direct_env_defaults_on_and_honors_disable_values() {
        assert!(parse_alias_direct(None));
        assert!(parse_alias_direct(Some("")));
        assert!(parse_alias_direct(Some("1")));
        assert!(parse_alias_direct(Some("on")));
        for off in ["0", "off", "OFF", "false", "no", " 0 "] {
            assert!(!parse_alias_direct(Some(off)), "{off:?} should disable");
        }
    }

    #[test]
    fn can_copy_direct_accepts_same_typeless_family_and_rejects_incompatible() {
        // Same format & same typeless family (R8G8B8A8_UNORM 28 -> TYPELESS 27 / SRGB 29).
        assert!(can_copy_direct(&tex2d(28), &tex2d(28)));
        assert!(can_copy_direct(&tex2d(28), &tex2d(27)));
        assert!(can_copy_direct(&tex2d(29), &tex2d(27)));
        // BGRA8_UNORM (87) -> BGRA8_TYPELESS (90) / SRGB (91).
        assert!(can_copy_direct(&tex2d(87), &tex2d(90)));
        assert!(can_copy_direct(&tex2d(87), &tex2d(91)));
        // R32_FLOAT (41) <-> R32_UINT (42) (same R32_TYPELESS family 39).
        assert!(can_copy_direct(&tex2d(41), &tex2d(42)));
        // Cross-family same bit-width (R32_UINT 42 vs R9G9B9E5 67) MUST fall back to Through buffer!
        assert!(!can_copy_direct(&tex2d(42), &tex2d(67)));
        // Depth-stencil flag or typed depth formats rejected.
        let mut rt = tex2d(28);
        rt.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        assert!(can_copy_direct(&rt, &tex2d(27)));
        let mut ds = tex2d(39);
        ds.Flags = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        assert!(!can_copy_direct(&ds, &tex2d(41)));
        assert!(!can_copy_direct(&tex2d(40), &tex2d(41)));
        assert!(!can_copy_direct(&tex2d(44), &tex2d(44)));
        // Dimension / extent / mip / sample mismatch rejected.
        let mut buf = tex2d(28);
        buf.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        assert!(!can_copy_direct(&buf, &buf));
        let mut tex3d = tex2d(28);
        tex3d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        assert!(!can_copy_direct(&tex2d(28), &tex3d));
        let mut smaller = tex2d(28);
        smaller.MipLevels = 3;
        assert!(!can_copy_direct(&tex2d(28), &smaller));
        let mut msaa = tex2d(28);
        msaa.SampleDesc.Count = 4;
        assert!(!can_copy_direct(&tex2d(28), &msaa));
    }
}

#[cfg(test)]
mod alias_layout_tests {
    use super::{alias_parts, through_fits};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(
        format: DXGI_FORMAT,
        levels: u16,
        layers: u16,
        width: u64,
        height: u32,
    ) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width,
            Height: height,
            DepthOrArraySize: layers,
            MipLevels: levels,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        }
    }

    #[test]
    fn alias_layouts_rebuild_when_source_or_view_changes() {
        let written = texture(DXGI_FORMAT_R32_UINT, 3, 1, 256, 256);
        let read = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 3, 1, 256, 256);
        assert!(through_fits(&written, &read, &written, &read));

        // Different format of the same texel width at the same address.
        let other_fmt = texture(DXGI_FORMAT_R16G16_FLOAT, 3, 1, 256, 256);
        assert!(!through_fits(&written, &read, &other_fmt, &read));

        // Different mip count on either side.
        let fewer_written = texture(DXGI_FORMAT_R32_UINT, 2, 1, 256, 256);
        assert!(!through_fits(&written, &read, &fewer_written, &read));
        let fewer_read = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 1, 1, 256, 256);
        assert!(!through_fits(&written, &read, &written, &fewer_read));

        // Different dimensions with the same format and mip count.
        let resized = texture(DXGI_FORMAT_R32_UINT, 3, 1, 128, 256);
        assert!(!through_fits(&written, &read, &resized, &read));

        // Different resource dimension, sample desc, or texture layout.
        let mut as_3d = written;
        as_3d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        assert!(!through_fits(&written, &read, &as_3d, &read));
        let mut msaa = written;
        msaa.SampleDesc.Count = 4;
        assert!(!through_fits(&written, &read, &msaa, &read));
        let mut row_major = read;
        row_major.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        assert!(!through_fits(&written, &read, &written, &row_major));
    }

    #[test]
    fn alias_layouts_reject_same_part_count_with_different_mip_layer_split() {
        // Both shapes have alias_parts() == 4 and identical mip-0 dimensions,
        // but 2 layers x 2 mips has 128x128 subresources while 4 layers x 1 mip
        // has four 256x256 slices.
        let written_2x2 = texture(DXGI_FORMAT_R32_UINT, 2, 2, 256, 256);
        let read_2x2 = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 2, 2, 256, 256);
        let written_4x1 = texture(DXGI_FORMAT_R32_UINT, 1, 4, 256, 256);
        let read_4x1 = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 1, 4, 256, 256);

        assert_eq!(alias_parts(&written_2x2), 4);
        assert_eq!(alias_parts(&written_4x1), 4);
        assert_eq!(alias_parts(&read_2x2), 4);
        assert_eq!(alias_parts(&read_4x1), 4);

        assert!(through_fits(&written_2x2, &read_2x2, &written_2x2, &read_2x2));
        assert!(!through_fits(&written_2x2, &read_2x2, &written_4x1, &read_4x1));
        assert!(!through_fits(&written_2x2, &read_2x2, &written_4x1, &read_2x2));
        assert!(!through_fits(&written_2x2, &read_2x2, &written_2x2, &read_4x1));
    }
}
