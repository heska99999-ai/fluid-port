//! WDDM video-memory residency priorities (`ID3D12Device1::SetResidencyPriority`).
//!
//! By default every D3D12 heap and committed resource receives
//! `D3D12_RESIDENCY_PRIORITY_NORMAL`. On 6–12 GiB GPUs under memory pressure,
//! WDDM's video memory manager (`VidMm`) treats render targets, depth-stencil
//! buffers, frame-generation surfaces, and GPU work heaps the same as cold
//! streamed textures or system-memory staging buffers, causing eviction stalls
//! when hot frame resources are paged out across PCIe.
//!
//! This module assigns a four-tier priority hierarchy strictly within D3D12's
//! guaranteed non-privileged range (`LOW`..=`HIGH`; `MAXIMUM` is avoided per
//! Microsoft's D3D12 guidance because it is not guaranteed on all systems):
//!
//! - [`Priority::Critical`] (`D3D12_RESIDENCY_PRIORITY_HIGH`, `0xA001_0000`):
//!   committed render targets, depth-stencil textures and depth twins, frame
//!   generation and sharpening surfaces, and card-local buffer heaps (`heaps::Kind::Card`).
//! - [`Priority::Elevated`] (`0x9000_0000`, midpoint between `NORMAL` and `HIGH`):
//!   committed unordered-access textures, shader-writable card buffers, and
//!   CPU-visible VRAM (`GPU_UPLOAD` / NVAPI CVV) allocations.
//! - *(Untouched WDDM default `NORMAL`, `0x7800_0000`)*: read-only streamed and
//!   sampled textures, so WDDM trims cold streamed textures before hot targets.
//! - [`Priority::Low`] (`D3D12_RESIDENCY_PRIORITY_LOW`, `0x5000_0000`):
//!   system-memory upload, read-back, and shared staging heaps/buffers.
//!
//! Note: D3D12 requires `SetResidencyPriority` to be called on committed
//! resources or on the owning `ID3D12Heap` (never on placed resources).
//!
//! Enabled by default; set `LARP_RESIDENCY_PRIORITY=0` (or `off`/`false`/`no`)
//! to disable for A/B testing.

use std::sync::{Condvar, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESIDENCY_PRIORITY, D3D12_RESIDENCY_PRIORITY_HIGH, D3D12_RESIDENCY_PRIORITY_LOW,
    ID3D12Device, ID3D12Device1, ID3D12Heap, ID3D12Pageable, ID3D12Resource,
};
use windows::core::Interface;

/// Midpoint between `D3D12_RESIDENCY_PRIORITY_NORMAL` (`0x7800_0000`) and
/// `D3D12_RESIDENCY_PRIORITY_HIGH` (`0xA001_0000`).
const PRIORITY_ELEVATED: D3D12_RESIDENCY_PRIORITY = D3D12_RESIDENCY_PRIORITY(0x9000_0000_u32 as i32);

/// Residency tier for a committed resource or `ID3D12Heap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priority {
    /// Render targets, depth-stencil buffers, frame-gen/sharpening surfaces,
    /// and card-local buffer heaps (`D3D12_RESIDENCY_PRIORITY_HIGH`).
    Critical,
    /// Shader-writable UAV textures, card UAV buffers, and CPU-visible VRAM
    /// buffers (strictly above WDDM `NORMAL`, below `Critical`).
    Elevated,
    /// System-memory upload, read-back, and shared staging allocations
    /// (`D3D12_RESIDENCY_PRIORITY_LOW`).
    Low,
}

impl Priority {
    #[inline]
    pub(crate) const fn raw(self) -> D3D12_RESIDENCY_PRIORITY {
        match self {
            Self::Critical => D3D12_RESIDENCY_PRIORITY_HIGH,
            Self::Elevated => PRIORITY_ELEVATED,
            Self::Low => D3D12_RESIDENCY_PRIORITY_LOW,
        }
    }

    #[inline]
    const fn bucket(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::Elevated => 1,
            Self::Low => 2,
        }
    }
}

/// Applied residency priority calls by tier (`[Critical, Elevated, Low]`) plus failures.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Successful auto-repromotion batches (`#4684`).
static REPROMOTED: AtomicU64 = AtomicU64::new(0);

/// Cleared once if the runtime reports `ID3D12Device1` / `SetResidencyPriority` unsupported.
static SUPPORTED: AtomicBool = AtomicBool::new(true);

/// Headroom below the WDDM local-VRAM budget that must be free before
/// auto-repromoting heaps back into local VRAM (`#4684`).
const REPROMOTE_HEADROOM: u64 = 128 << 20;

/// Minimum interval between auto-repromotion passes (`#4684`).
const REPROMOTE_COOLDOWN: Duration = Duration::from_secs(10);

fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| {
            v != "0"
                && !v.eq_ignore_ascii_case("off")
                && !v.eq_ignore_ascii_case("false")
                && !v.eq_ignore_ascii_case("no")
        })
}

/// Whether WDDM residency priority tagging is active (`LARP_RESIDENCY_PRIORITY`, default on).
#[inline]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = flag_on(std::env::var_os("LARP_RESIDENCY_PRIORITY").as_deref());
        tracing::info!(on, "residency: WDDM tiered residency priorities (LARP_RESIDENCY_PRIORITY)");
        on
    })
}

/// Whether the shared alias pool's heaps (`crate::poolheap`, on the cards
/// `crate::cardmem::share_pool` names) receive elevated/critical WDDM residency
/// priority (`LARP_RESIDENCY_ALIAS_POOL`, default on when `LARP_RESIDENCY_PRIORITY`
/// is on; `#4650`).
#[inline]
pub(crate) fn alias_pool_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled()
        && *ON.get_or_init(|| {
            let on = flag_on(std::env::var_os("LARP_RESIDENCY_ALIAS_POOL").as_deref());
            tracing::info!(on, "residency: alias-pool heap residency priority (LARP_RESIDENCY_ALIAS_POOL)");
            on
        })
}

/// Whether post-pressure auto-repromotion of demoted GPU heaps is active
/// (`LARP_RESIDENCY_REPROMOTE`, default on when `LARP_RESIDENCY_PRIORITY` is on; `#4684`).
#[inline]
pub(crate) fn repromote_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled()
        && *ON.get_or_init(|| {
            let on = flag_on(std::env::var_os("LARP_RESIDENCY_REPROMOTE").as_deref());
            tracing::info!(on, "residency: WDDM heap auto-repromotion after pressure (LARP_RESIDENCY_REPROMOTE)");
            on
        })
}

/// Classifies a committed texture's `D3D12_RESOURCE_FLAGS` bitmask into a
/// residency tier, or `None` to leave read-only/streamed textures at WDDM's
/// default `NORMAL` priority.
///
/// Bit definitions match `D3D12_RESOURCE_FLAGS`:
/// `0x1` = `ALLOW_RENDER_TARGET`, `0x2` = `ALLOW_DEPTH_STENCIL`,
/// `0x4` = `ALLOW_UNORDERED_ACCESS`.
#[inline]
pub(crate) const fn for_texture_flags(flags: u32) -> Option<Priority> {
    const ALLOW_RENDER_TARGET: u32 = 1;
    const ALLOW_DEPTH_STENCIL: u32 = 2;
    const ALLOW_UNORDERED_ACCESS: u32 = 4;
    if flags & (ALLOW_RENDER_TARGET | ALLOW_DEPTH_STENCIL) != 0 {
        Some(Priority::Critical)
    } else if flags & ALLOW_UNORDERED_ACCESS != 0 {
        Some(Priority::Elevated)
    } else {
        None
    }
}

/// Sets the WDDM residency priority of a **committed** `ID3D12Resource`.
///
/// Must not be called on placed resources (call [`set_heap`] on their owning
/// `ID3D12Heap` instead).
pub(crate) fn set_resource(device: &ID3D12Device, resource: &ID3D12Resource, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(pageable) = resource.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority);
    }
}

/// Sets the WDDM residency priority of an `ID3D12Heap` (covering all resources
/// placed inside it).
pub(crate) fn set_heap(device: &ID3D12Device, heap: &ID3D12Heap, priority: Priority) {
    if !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(pageable) = heap.cast::<ID3D12Pageable>() {
        set_pageable(device, &pageable, priority);
    }
}

/// Sets the WDDM residency priority of a batch of `ID3D12Heap`s in a single
/// `SetResidencyPriority` call.
pub(crate) fn set_heaps(device: &ID3D12Device, heaps: &[ID3D12Heap], priority: Priority) {
    if heaps.is_empty() || !enabled() || !SUPPORTED.load(Ordering::Relaxed) {
        return;
    }
    let Ok(device1) = device.cast::<ID3D12Device1>() else {
        if SUPPORTED.swap(false, Ordering::Relaxed) {
            tracing::info!("residency: ID3D12Device1 unavailable; leaving default residency priorities");
        }
        return;
    };
    let objects: Vec<Option<ID3D12Pageable>> =
        heaps.iter().filter_map(|h| h.cast::<ID3D12Pageable>().ok().map(Some)).collect();
    if objects.is_empty() {
        return;
    }
    let priorities = vec![priority.raw(); objects.len()];
    // SAFETY: `objects` and `priorities` are equal-length live slices backed by live heaps.
    let result = unsafe {
        device1.SetResidencyPriority(objects.len() as u32, objects.as_ptr(), priorities.as_ptr())
    };
    match result {
        Ok(()) => {
            COUNTS[priority.bucket()].fetch_add(objects.len() as u64, Ordering::Relaxed);
        }
        Err(e) if e.code() == E_NOTIMPL || e.code() == E_NOINTERFACE => {
            if SUPPORTED.swap(false, Ordering::Relaxed) {
                tracing::info!(error = %e, "residency: SetResidencyPriority unsupported; leaving default priorities");
            }
        }
        Err(e) => {
            COUNTS[3].fetch_add(1, Ordering::Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %e, ?priority, count = objects.len(), "residency: batch SetResidencyPriority failed (said once)");
            }
        }
    }
}

/// Synchronously promotes `heaps` back into local VRAM after a transient WDDM
/// demotion (`#4684`).
///
/// Every `ID3D12Heap` starts with residency refcount `1` on creation. Calling
/// `MakeResident` increments refcount `1 -> 2` (forcing VidMm to page any
/// demoted heap back to local VRAM), and immediately calling `Evict` on
/// success restores refcount `2 -> 1` so there is zero refcount leak and the
/// heaps remain resident.
pub(crate) fn make_resident(device: &ID3D12Device, heaps: &[ID3D12Heap]) -> bool {
    if heaps.is_empty() || !repromote_enabled() {
        return false;
    }
    let objects: Vec<Option<ID3D12Pageable>> =
        heaps.iter().filter_map(|h| h.cast::<ID3D12Pageable>().ok().map(Some)).collect();
    if objects.is_empty() {
        return false;
    }
    // SAFETY: `objects` holds live `ID3D12Pageable` references for the duration of both calls.
    match unsafe { device.MakeResident(&objects) } {
        Ok(()) => {
            // Balance the residency refcount (`2 -> 1`); the heap stays resident at refcount 1.
            // SAFETY: every object in `objects` just succeeded `MakeResident`.
            let _ = unsafe { device.Evict(&objects) };
            REPROMOTED.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(e) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %e, count = objects.len(), "residency: MakeResident repromotion failed (said once)");
            }
            false
        }
    }
}

/// Refreshes WDDM residency priority and synchronously repromotes `heaps` back
/// into local VRAM (`#4684`).
pub(crate) fn repromote_heaps(device: &ID3D12Device, heaps: &[ID3D12Heap], priority: Priority) -> bool {
    if heaps.is_empty() || !repromote_enabled() {
        return false;
    }
    set_heaps(device, heaps, priority);
    make_resident(device, heaps)
}

/// Hysteresis gate for post-pressure WDDM auto-repromotion (`#4684`).
///
/// Arms when VRAM usage enters the pressure zone (`used >= budget - headroom`)
/// and fires once after usage drops back below `budget - headroom` and the
/// cooldown has elapsed, preventing repromotion loops while VRAM is still full.
#[derive(Default)]
struct RepromoteGate {
    pressured: bool,
    last: Option<Instant>,
}

impl RepromoteGate {
    fn check(&mut self, used: u64, budget: u64, now: Instant) -> bool {
        if budget == 0 {
            return false;
        }
        let threshold = budget.saturating_sub(REPROMOTE_HEADROOM);
        if used >= threshold {
            self.pressured = true;
            return false;
        }
        if !self.pressured {
            return false;
        }
        if self.last.is_some_and(|t| now.saturating_duration_since(t) < REPROMOTE_COOLDOWN) {
            return false;
        }
        self.pressured = false;
        self.last = Some(now);
        true
    }
}

static REPROMOTE_GATE: Mutex<RepromoteGate> = Mutex::new(RepromoteGate { pressured: false, last: None });

/// Pending wake flag for the background repromotion worker (`Pack 21A #7a`).
static REPROMOTE_PENDING: Mutex<bool> = Mutex::new(false);
static REPROMOTE_WAKE: Condvar = Condvar::new();

/// Schedules a non-blocking background repromotion pass covering D3D12MA RT/DS
/// heaps, alias-pool heaps, and card-local buffer heaps (`#4684`, `Pack 21A #7a`),
/// eliminating synchronous `20-100 ms` `MakeResident` hitches on the submit
/// thread. Repeated triggers coalesce into a single pending flag.
pub(crate) fn schedule_repromote() -> bool {
    static WORKER: OnceLock<bool> = OnceLock::new();
    let running = crate::workers::running(&WORKER, "larp-residency-repromote", || {
        loop {
            {
                let mut pending = REPROMOTE_PENDING.lock().unwrap_or_else(|e| e.into_inner());
                while !*pending {
                    pending = REPROMOTE_WAKE.wait(pending).unwrap_or_else(|e| e.into_inner());
                }
                *pending = false;
            }
            let Some(host) = crate::host::host() else {
                continue;
            };
            if crate::texheap::repromote_rt_heaps(&host.device) > 0 {
                REPROMOTED.fetch_add(1, Ordering::Relaxed);
            }
            crate::poolheap::repromote_heaps(&host.device);
            crate::heaps::repromote_card_heaps(&host.device);
        }
    });
    if !running {
        return false;
    }
    *REPROMOTE_PENDING.lock().unwrap_or_else(|e| e.into_inner()) = true;
    REPROMOTE_WAKE.notify_one();
    true
}

/// Returns `true` when VRAM usage has recovered with at least
/// [`REPROMOTE_HEADROOM`] below `budget` after a prior pressure event and the
/// cooldown has elapsed (`#4684`), scheduling asynchronous background
/// repromotion off the submit thread (`Pack 21A #7a`).
pub(crate) fn repromote_due(used: u64, budget: u64) -> bool {
    if !repromote_enabled() {
        return false;
    }
    let due = REPROMOTE_GATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .check(used, budget, Instant::now());
    if due {
        let _ = schedule_repromote();
    }
    due
}

fn set_pageable(device: &ID3D12Device, pageable: &ID3D12Pageable, priority: Priority) {
    let Ok(device1) = device.cast::<ID3D12Device1>() else {
        if SUPPORTED.swap(false, Ordering::Relaxed) {
            tracing::info!("residency: ID3D12Device1 unavailable; leaving default residency priorities");
        }
        return;
    };
    let objects = [Some(pageable.clone())];
    let priorities = [priority.raw()];
    // SAFETY: `objects` and `priorities` are valid 1-element arrays backed by a live pageable.
    let result = unsafe { device1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
    match result {
        Ok(()) => {
            COUNTS[priority.bucket()].fetch_add(1, Ordering::Relaxed);
        }
        Err(e) if e.code() == E_NOTIMPL || e.code() == E_NOINTERFACE => {
            if SUPPORTED.swap(false, Ordering::Relaxed) {
                tracing::info!(error = %e, "residency: SetResidencyPriority unsupported; leaving default priorities");
            }
        }
        Err(e) => {
            COUNTS[3].fetch_add(1, Ordering::Relaxed);
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::debug!(error = %e, ?priority, "residency: SetResidencyPriority failed (said once)");
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn counts() -> [u64; 4] {
    [
        COUNTS[0].load(Ordering::Relaxed),
        COUNTS[1].load(Ordering::Relaxed),
        COUNTS[2].load(Ordering::Relaxed),
        COUNTS[3].load(Ordering::Relaxed),
    ]
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::time::{Duration, Instant};

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESIDENCY_PRIORITY_HIGH,
        D3D12_RESIDENCY_PRIORITY_LOW, D3D12_RESIDENCY_PRIORITY_MAXIMUM, D3D12_RESIDENCY_PRIORITY_MINIMUM,
        D3D12_RESIDENCY_PRIORITY_NORMAL, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12Device,
        ID3D12Heap, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    use super::{
        Priority, REPROMOTE_COOLDOWN, REPROMOTE_HEADROOM, RepromoteGate, counts, flag_on, for_texture_flags,
        set_heap, set_resource,
    };

    #[test]
    fn env_flag_defaults_on_and_respects_disable_values() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new(""))));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new("true"))));
        for off in ["0", "off", "OFF", "false", "FALSE", "no", "NO", " 0 ", "off\r\n", "\tfalse "] {
            assert!(!flag_on(Some(OsStr::new(off))), "{off:?} should disable residency priorities");
        }
    }

    #[test]
    fn priority_ordering_stays_within_d3d12_guaranteed_range() {
        let min = D3D12_RESIDENCY_PRIORITY_MINIMUM.0 as u32;
        let low = Priority::Low.raw().0 as u32;
        let normal = D3D12_RESIDENCY_PRIORITY_NORMAL.0 as u32;
        let elevated = Priority::Elevated.raw().0 as u32;
        let critical = Priority::Critical.raw().0 as u32;
        let max = D3D12_RESIDENCY_PRIORITY_MAXIMUM.0 as u32;

        assert_eq!(low, D3D12_RESIDENCY_PRIORITY_LOW.0 as u32);
        assert_eq!(critical, D3D12_RESIDENCY_PRIORITY_HIGH.0 as u32);
        assert!(min < low);
        assert!(low < normal);
        assert!(normal < elevated);
        assert!(elevated < critical);
        assert!(critical < max);
    }

    #[test]
    fn texture_flags_classify_targets_uavs_and_read_only_textures() {
        // Plain read-only / streamed texture -> untouched WDDM NORMAL.
        assert_eq!(for_texture_flags(0), None);
        // Deny-shader-resource (0x8) without RT/DS/UAV -> untouched NORMAL.
        assert_eq!(for_texture_flags(0x8), None);
        // Render target, depth-stencil, or combined with UAV -> Critical.
        assert_eq!(for_texture_flags(0x1), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x1 | 0x4), Some(Priority::Critical));
        assert_eq!(for_texture_flags(0x2 | 0x4), Some(Priority::Critical));
        // Compute UAV-only texture -> Elevated.
        assert_eq!(for_texture_flags(0x4), Some(Priority::Elevated));
    }

    #[test]
    fn repromote_gate_arms_under_pressure_fires_after_recovery_and_respects_cooldown() {
        let mut gate = RepromoteGate::default();
        let budget = 10u64 << 30;
        let t0 = Instant::now();

        // No pressure seen yet -> never fires.
        assert!(!gate.check(budget - 2 * REPROMOTE_HEADROOM, budget, t0));
        // Zero budget -> never fires.
        assert!(!gate.check(0, 0, t0));

        // Enter pressure zone (`used >= budget - headroom`): arms, does not fire while pressured.
        assert!(!gate.check(budget - REPROMOTE_HEADROOM, budget, t0 + Duration::from_secs(1)));
        assert!(!gate.check(budget + (64 << 20), budget, t0 + Duration::from_secs(2)));

        // Drops below `budget - headroom` -> fires once and disarms.
        let t_fire = t0 + Duration::from_secs(3);
        assert!(gate.check(budget - REPROMOTE_HEADROOM - 1, budget, t_fire));
        assert!(!gate.check(budget - 2 * REPROMOTE_HEADROOM, budget, t_fire + Duration::from_secs(1)));

        // Re-arms on next pressure spike, but respects cooldown.
        assert!(!gate.check(budget, budget, t_fire + Duration::from_secs(2)));
        assert!(!gate.check(
            budget - 2 * REPROMOTE_HEADROOM,
            budget,
            t_fire + REPROMOTE_COOLDOWN - Duration::from_secs(1)
        ));
        // Once cooldown elapses, fires again.
        assert!(gate.check(
            budget - 2 * REPROMOTE_HEADROOM,
            budget,
            t_fire + REPROMOTE_COOLDOWN
        ));
    }

    #[test]
    #[ignore = "requires a D3D12 device"]
    fn set_residency_priority_succeeds_for_all_tiers_on_hardware() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .expect("D3D12CreateDevice failed");
        let device = device.expect("D3D12 device missing");

        let before = counts();

        // 1. Committed DEFAULT UAV buffer -> Elevated.
        let default_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let uav_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 65536,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut uav_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &default_heap,
                D3D12_HEAP_FLAG_NONE,
                &uav_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut uav_buf,
            )
        }
        .expect("CreateCommittedResource (default) failed");
        set_resource(&device, uav_buf.as_ref().unwrap(), Priority::Elevated);

        // 2. Committed UPLOAD buffer -> Low.
        let upload_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let upload_desc = D3D12_RESOURCE_DESC { Flags: Default::default(), ..uav_desc };
        let mut upload_buf: Option<ID3D12Resource> = None;
        // SAFETY: plain committed upload buffer creation.
        unsafe {
            device.CreateCommittedResource(
                &upload_heap,
                D3D12_HEAP_FLAG_NONE,
                &upload_desc,
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload_buf,
            )
        }
        .expect("CreateCommittedResource (upload) failed");
        set_resource(&device, upload_buf.as_ref().unwrap(), Priority::Low);

        // 3. Card ID3D12Heap -> Critical.
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: 65536,
            Properties: default_heap,
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut card_heap: Option<ID3D12Heap> = None;
        // SAFETY: plain heap creation.
        unsafe { device.CreateHeap(&heap_desc, &mut card_heap) }.expect("CreateHeap failed");
        set_heap(&device, card_heap.as_ref().unwrap(), Priority::Critical);

        let after = counts();
        assert_eq!(after[0] - before[0], 1, "Critical heap priority should succeed");
        assert_eq!(after[1] - before[1], 1, "Elevated resource priority should succeed");
        assert_eq!(after[2] - before[2], 1, "Low resource priority should succeed");
        assert_eq!(after[3] - before[3], 0, "no SetResidencyPriority errors expected");
    }
}
