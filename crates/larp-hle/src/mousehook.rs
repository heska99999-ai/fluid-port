//! Direct 1:1 mouse camera (`LARP_MOUSE_CAMERA=direct`, default on when MnK is
//! active), for build 1.0.2.1 (RVAs from the preferred base `0x140000000`). Set
//! `LARP_MOUSE_CAMERA=stick` (or `0`/`off`) to restore emulated right-stick
//! camera control (`gameinput::mouse`).
//!
//! Ported from Darner (`crates/darner-hle/src/mousehook.rs`, GPL-3.0,
//! TrustNo1, git.gtahub.st/trustno1/Darner): the look hook and the radial
//! wheel check.
//!
//! Hooks `look_pull` (`0x140e4e3d0`), the one consumer that fills the
//! `LookInputBlock` `(dHeading, dPitch)` radian deltas for both of the
//! title's look cameras. When it returns, the raw mouse motion since the last
//! call, times the sensitivity and the title's own zoom scale (`[block +
//! 0x30]`, `[block + 0x34]`), is added to the deltas `[block + 0x00]`
//! (heading) and `[block + 0x04]` (pitch): no stick, no dead zone, no
//! smoothing, no acceleration. While the weapon / radio wheel is open, or
//! the title has not asked for the camera lately (menus, the map), the mouse
//! goes to the right stick as before. Nothing is hooked unless the hook's
//! prologue matches that build's bytes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use larp_loader::callhook::{self, Regs};

use crate::modules::gameinput::mouse;

const PREFERRED: usize = 0x1_4000_0000;
const LOOK_PULL: usize = 0x00e4_e3d0;
const LOOK_PULL_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53];

const ENGINE_TIME_MS: usize = 0x0abb_ef40;
const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
const USER_PAUSE: usize = 0x0abb_e2e0;
const MENU_PAUSE: usize = 0x0abb_e2e1;
const SYS_PAUSE: usize = 0x0744_6278;
const LOCAL_PLAYER: usize = 0x0ab5_6e38;
const UI_HUD_MGR: usize = 0x0999_abd8;
const HUD_STD_STATE_VFN: usize = 0x04df_8430;

const HUD_QUICK_SELECT: u32 = 0x2c79_0e9c; // joaat("hud_quick_select"): weapon / equipment / radio wheel
const HUD_PAUSE_MENU: u32 = 0x01c4_6ad2; // joaat("pause_menu")
const HUD_SHOP_MENU: u32 = 0x4ce0_2008; // joaat("shop_menu")

/// Radians per mouse count at `sensitivity = 1.0` (Darner's default).
const DEFAULT_CAMERA_SENS: f32 = 0.0015;
/// Discard an inactive burst of mouse motion after 100 ms. This is an
/// input freshness limit, not a minimum camera frame rate.
const LIVE_US: u64 = 100_000;
/// If `look_pull` has not run for this long, the camera was inactive
/// (menus, cutscenes, locked minigame) and accumulated motion is dropped.
const MINIGAME_LOCK_US: u64 = 250_000;
/// Fallback blend window when `ENGINE_TIME_MS` is unavailable (`0`).
const BLEND_US: u64 = 1_500;
/// Upper bound on sharing a latched delta across two cameras in the same
/// `ENGINE_TIME_MS` tick (guards against a paused engine clock).
const SAME_TICK_MAX_US: u64 = 50_000;
/// Maximum age of the cached radial-wheel hint before falling back to a live HUD check.
const RADIAL_HINT_MAX_AGE_US: u64 = 50_000;

/// Two `i32` mouse counters packed into one `AtomicU64` so `(dx, dy)` are
/// always accumulated and drained as an indivisible pair without diagonal tearing.
struct AtomicPair(AtomicU64);

impl AtomicPair {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    #[inline]
    fn pack(dx: i32, dy: i32) -> u64 {
        u64::from(dx as u32) | (u64::from(dy as u32) << 32)
    }

    #[inline]
    fn unpack(bits: u64) -> (i32, i32) {
        (bits as u32 as i32, (bits >> 32) as u32 as i32)
    }

    fn add(&self, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let mut cur = self.0.load(Ordering::Relaxed);
        loop {
            let (cx, cy) = Self::unpack(cur);
            let next = Self::pack(cx.wrapping_add(dx), cy.wrapping_add(dy));
            match self
                .0
                .compare_exchange_weak(cur, next, Ordering::Release, Ordering::Relaxed)
            {
                Ok(_) => return,
                Err(actual) => cur = actual,
            }
        }
    }

    fn take(&self) -> (i32, i32) {
        Self::unpack(self.0.swap(0, Ordering::AcqRel))
    }

    fn clear(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// A slow render frame can outlast [`LIVE_US`] even with continuous raw input
/// (`#824`). Use the last motion packet timestamp to distinguish an active
/// hitch from an idle mouse while [`MINIGAME_LOCK_US`] bounds transitions.
struct LookMotion {
    counts: AtomicPair,
    last_motion_us: AtomicU64,
}

impl LookMotion {
    const fn new() -> Self {
        Self {
            counts: AtomicPair::new(),
            last_motion_us: AtomicU64::new(0),
        }
    }

    fn add(&self, dx: i32, dy: i32, now: u64) {
        if dx != 0 || dy != 0 {
            // Publish before the Release on `counts` so any drain that observes
            // this packet sees a timestamp at least as recent as the packet.
            self.last_motion_us.store(now, Ordering::Relaxed);
            self.counts.add(dx, dy);
        }
    }

    fn take(&self, last_look: u64, now: u64) -> Option<(i32, i32)> {
        let counts = self.counts.take();
        if last_look == 0 {
            return None;
        }
        let gap = now.saturating_sub(last_look);
        if gap >= MINIGAME_LOCK_US
            || (gap > LIVE_US
                && now.saturating_sub(self.last_motion_us.load(Ordering::Relaxed)) > LIVE_US)
        {
            return None;
        }
        Some(counts)
    }

    fn camera_is_live(&self, last_look: u64, now: u64) -> bool {
        if last_look == 0 {
            return false;
        }
        let gap = now.saturating_sub(last_look);
        gap < LIVE_US
            || (gap < MINIGAME_LOCK_US
                && now.saturating_sub(self.last_motion_us.load(Ordering::Relaxed)) <= LIVE_US)
    }

    fn clear(&self) {
        // A timestamp without counts cannot move the camera. Avoid erasing
        // the timestamp of a new packet racing this clear.
        self.counts.clear();
    }
}

/// The mapped title image once its build-1.0.2.1 prologue matched (0: not matched).
/// Populated whenever MnK is enabled so HUD/wheel queries work under both
/// `LARP_MOUSE_CAMERA=direct` and `LARP_MOUSE_CAMERA=stick`.
static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
/// The image, once the look hook is in (0: not hooked).
static BASE: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);
/// Cached radial-wheel flag refreshed on the 8 ms poll so `look_returned` avoids
/// walking the HUD table on the camera thread.
static RADIAL_WHEEL_CACHED: AtomicBool = AtomicBool::new(false);
static RADIAL_WHEEL_CACHED_US: AtomicU64 = AtomicU64::new(0);
/// Mouse counts not yet given to the camera, plus last non-zero motion timestamp.
static CAM_MOTION: LookMotion = LookMotion::new();
/// When the title last asked for the camera (µs since [`START`]; 0: never).
static LAST_LOOK_US: AtomicU64 = AtomicU64::new(0);
/// `(block, when_us, engine_ms, dx, dy)` of the last hand-out, for a second
/// blending camera in the same engine tick.
static BLEND_LATCH: Mutex<(usize, u64, u32, i32, i32)> = Mutex::new((0, 0, 0, 0, 0));
/// True when every `LookInputBlock` seen in the last tick had camera look disabled.
static LOOK_LOCKED_BY_BLOCK: AtomicBool = AtomicBool::new(false);
static TICK_LOCK: Mutex<TickLock> = Mutex::new(TickLock::NEW);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Tracks whether every `LookInputBlock` in the current engine tick has
/// disabled camera look. The first block of the next tick confirms a lock;
/// any live block cancels it immediately.
struct TickLock {
    start_us: u64,
    start_ms: u32,
    all_locked: bool,
    locked: bool,
}

impl TickLock {
    const NEW: Self = Self {
        start_us: 0,
        start_ms: 0,
        all_locked: false,
        locked: false,
    };

    fn record(&mut self, now: u64, engine_ms: u32, block_locked: bool) -> bool {
        if self.start_us == 0 || !same_tick(self.start_us, now, self.start_ms, engine_ms) {
            self.locked = self.all_locked;
            self.start_us = now;
            self.start_ms = engine_ms;
            self.all_locked = true;
        }
        self.all_locked &= block_locked;
        self.locked &= block_locked;
        self.locked
    }
}

fn parse_direct_camera(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()) {
        None => true,
        Some(v) if v.is_empty() => true,
        Some(v) => !matches!(v.as_str(), "0" | "off" | "false" | "no" | "stick" | "emulated"),
    }
}

/// Direct 1:1 mouse camera is on by default when mouse and keyboard are active,
/// unless opted out via `LARP_MOUSE_CAMERA=stick|0|off|false|emulated`.
static WANTED: LazyLock<bool> = LazyLock::new(|| {
    mouse::mnk_enabled() && parse_direct_camera(std::env::var("LARP_MOUSE_CAMERA").ok().as_deref())
});
/// Radians per count at `sensitivity = 1.0` (`LARP_MOUSE_CAMERA_SENS`).
static CAMERA_SENS: LazyLock<f32> = LazyLock::new(|| {
    std::env::var("LARP_MOUSE_CAMERA_SENS")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && (0.00005..=0.05).contains(v))
        .unwrap_or(DEFAULT_CAMERA_SENS)
});

thread_local! {
    /// Calls of `look_pull` under way on this thread: `(real_ret, block)`.
    static LOOK_CALLS: RefCell<Vec<(u64, u64)>> = const { RefCell::new(Vec::new()) };
}

fn now_us() -> u64 {
    START.elapsed().as_micros() as u64 + 1
}

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

/// The mapped image's size, from its headers.
fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers: `e_lfanew` at 0x3c, and the
    // 64-bit optional header's `SizeOfImage` at NT headers + 0x50.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

fn bytes(base: usize, rva: usize, n: usize) -> Vec<u8> {
    if rva.saturating_add(n) > image_size(base) {
        return Vec::new();
    }
    // SAFETY: inside the mapped image, whose headers gave its size.
    unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) }.to_vec()
}

/// Whether the direct 1:1 mouse camera hook is installed (`LARP_MOUSE_CAMERA=direct`).
pub fn active() -> bool {
    BASE.load(Ordering::Acquire) != 0
}

/// Refreshes the cached radial-wheel state from the 8 ms input poll thread.
pub fn refresh_radial_wheel_cache() -> bool {
    let open = is_radial_wheel_active();
    RADIAL_WHEEL_CACHED.store(open, Ordering::Relaxed);
    RADIAL_WHEEL_CACHED_US.store(now_us(), Ordering::Release);
    open
}

fn cached_radial_wheel_active() -> bool {
    let last = RADIAL_WHEEL_CACHED_US.load(Ordering::Acquire);
    if last != 0 && now_us().saturating_sub(last) <= RADIAL_HINT_MAX_AGE_US {
        RADIAL_WHEEL_CACHED.load(Ordering::Relaxed)
    } else {
        is_radial_wheel_active()
    }
}

/// Raw mouse motion (counts), from `WM_INPUT` while the mouse is captured.
pub fn add_motion(dx: i32, dy: i32) {
    if BASE.load(Ordering::Relaxed) != 0 {
        // Serialize the pair of writes with the drain in `take_motion` while
        // Frame Warp is active so raw counts never straddle the watermark.
        let _guard = larp_gpu::framewarp::active()
            .then(|| BLEND_LATCH.lock().unwrap_or_else(|e| e.into_inner()));
        CAM_MOTION.add(dx, dy, now_us());
        larp_gpu::framewarp::record_mouse_counts(dx, dy);
    }
}

/// Drops motion not yet given to the camera (the mouse was let go).
pub fn clear_motion() {
    let mut latch = BLEND_LATCH.lock().unwrap_or_else(|e| e.into_inner());
    *latch = (0, 0, 0, 0, 0);
    CAM_MOTION.clear();
    larp_gpu::framewarp::discard_mouse();
}

/// Whether the mouse turns the camera directly now: the hook is in, the
/// title asked for the camera lately (or is mid-hitch with active motion),
/// and no weapon / radio wheel is open. Otherwise the mouse goes to the right stick.
pub fn camera_live() -> bool {
    if BASE.load(Ordering::Relaxed) == 0 || mouse::right_stick_mouse_active() {
        return false;
    }
    let last = LAST_LOOK_US.load(Ordering::Relaxed);
    CAM_MOTION.camera_is_live(last, now_us()) && !cached_radial_wheel_active()
}

#[inline]
fn same_tick(last_us: u64, now: u64, last_ms: u32, engine_ms: u32) -> bool {
    let dt = now.saturating_sub(last_us);
    dt < BLEND_US || (engine_ms != 0 && engine_ms == last_ms && dt < SAME_TICK_MAX_US)
}

/// Decides whether a secondary camera block should reuse the latched delta from
/// the same engine tick (`ENGINE_TIME_MS`, capped at [`SAME_TICK_MAX_US`]),
/// or within [`BLEND_US`] when `engine_ms` is unavailable (`0`).
#[inline]
fn share_latched(
    last_block: usize,
    block: usize,
    last_us: u64,
    now: u64,
    last_ms: u32,
    engine_ms: u32,
) -> bool {
    if last_block == 0 || block == last_block {
        return false;
    }
    same_tick(last_us, now, last_ms, engine_ms)
}

/// The motion since the last hand-out; repeated for a second camera asking in
/// the same engine tick ([`share_latched`]). Motion gathered while the camera
/// was not asked for (menus, the map, locked minigames) is dropped, while slow
/// frames > 100 ms with continuous mouse movement keep their counts (`#824`).
fn take_motion(block: usize, engine_ms: u32, scale: [f32; 2]) -> (i32, i32) {
    let now = now_us();
    let last = LAST_LOOK_US.swap(now, Ordering::Relaxed);
    let mut latch = BLEND_LATCH.lock().unwrap_or_else(|e| e.into_inner());
    let (last_block, last_us, last_ms, last_dx, last_dy) = *latch;
    if share_latched(last_block, block, last_us, now, last_ms, engine_ms) {
        return (last_dx, last_dy);
    }
    let Some((dx, dy)) = CAM_MOTION.take(last, now) else {
        *latch = (0, 0, 0, 0, 0);
        larp_gpu::framewarp::discard_mouse();
        return (0, 0);
    };
    // Only a fresh drain advances the watermark. A second camera can reuse
    // this latch while new raw packets are already queued for the next tick.
    larp_gpu::framewarp::mark_input_consumed(scale);
    *latch = (block, now, engine_ms, dx, dy);
    (dx, dy)
}

unsafe extern "C" fn look_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let block = regs.rcx;
    if !ptr_ok(block) {
        return;
    }
    LOOK_CALLS.with(|c| c.borrow_mut().push((regs.ret, block)));
    regs.ret = AFTER.load(Ordering::Relaxed) as u64;
}

unsafe extern "C" fn look_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, block)) = LOOK_CALLS.with(|c| c.borrow_mut().pop()) else {
        crate::hook_return_lost("the mouse look hook (mousehook)");
    };
    // SAFETY: `after_code`'s return-address slot on the stack.
    unsafe { *slot = ret };

    if !mouse::mouse_captured() {
        clear_motion();
        LAST_LOOK_US.store(now_us(), Ordering::Relaxed);
        return;
    }
    if cached_radial_wheel_active() || mouse::right_stick_mouse_active() {
        clear_motion();
        return;
    }
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: `ENGINE_TIME_MS` lies inside mapped `.data` for the verified build when `base != 0`.
    let now_ms = if base != 0 {
        unsafe { ((base + ENGINE_TIME_MS) as *const u32).read_unaligned() }
    } else {
        0
    };
    // Check if the title's own `look_pull` disabled camera look on this block:
    // `0x140a050a6` zeroes heading/pitch when `[block + 0x34c] == 0`, and
    // `0x140e4e51a`/`0x140e4e52c` scale heading/pitch by `[block + 0x20..+0x28]`
    // and `[block + 0x30..+0x38]`.
    // SAFETY: `block` is the live `LookInputBlock` whose callee just filled it.
    let block_locked = unsafe {
        let count = (block as *const u8).add(0x34c).cast::<u32>().read_unaligned();
        let s20 = (block as *const u8).add(0x20).cast::<f32>().read_unaligned();
        let s24 = (block as *const u8).add(0x24).cast::<f32>().read_unaligned();
        let s30 = (block as *const u8).add(0x30).cast::<f32>().read_unaligned();
        let s34 = (block as *const u8).add(0x34).cast::<f32>().read_unaligned();
        count == 0 || (s20 == 0.0 && s24 == 0.0) || (s30 == 0.0 && s34 == 0.0)
    };
    let mut tick = TICK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let locked = tick.record(now_us(), now_ms, block_locked);
    let changed = LOOK_LOCKED_BY_BLOCK.swap(locked, Ordering::Relaxed) != locked;
    if changed {
        larp_gpu::framewarp::set_look_locked(locked);
    }
    drop(tick);
    if changed {
        tracing::info!(locked, "mouse camera: LookInputBlock camera-look lock state changed");
    }
    if block_locked {
        if locked {
            clear_motion();
        }
        return;
    }
    let sens = *CAMERA_SENS * mouse::camera_look_sensitivity();
    let invert_y = mouse::look_invert_y();
    // SAFETY: `block` is the live `LookInputBlock` whose callee just filled `+0x30..+0x38`.
    let (sx, sy) = unsafe {
        let zoom_x = (block as *const u8).add(0x30).cast::<f32>().read_unaligned();
        let zoom_y = (block as *const u8).add(0x34).cast::<f32>().read_unaligned();
        let sx = if zoom_x.is_finite() && (0.02..=2.0).contains(&zoom_x) { zoom_x } else { 1.0 };
        let sy = if zoom_y.is_finite() && (0.02..=2.0).contains(&zoom_y) { zoom_y } else { 1.0 };
        (sx, sy)
    };
    let scale = [sens * sx, if invert_y { sens * sy } else { -sens * sy }];
    let (dx, dy) = take_motion(block as usize, now_ms, scale);
    if dx == 0 && dy == 0 {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `block` is the live `LookInputBlock` whose callee just
        // filled `+0x00..+0x38`.
        unsafe {
            // Z up, right handed: the mouse right (+dx) turns clockwise
            // (-heading), the mouse up (-dy) raises the pitch.
            let dh = -(dx as f32) * sens * sx;
            let dp = if invert_y { dy as f32 } else { -(dy as f32) } * sens * sy;
            let heading_ptr = (block as *mut u8).cast::<f32>();
            let pitch_ptr = (block as *mut u8).add(0x04).cast::<f32>();
            let cur_h = heading_ptr.read_unaligned();
            let cur_p = pitch_ptr.read_unaligned();
            heading_ptr.write_unaligned(if cur_h.is_finite() { cur_h + dh } else { dh });
            pitch_ptr.write_unaligned(if cur_p.is_finite() { cur_p + dp } else { dp });
            // The block's "looked lately" fields, as a stick that moved.
            (block as *mut u8).add(0x8c).cast::<f32>().write_unaligned(1.0);
            (block as *mut u8).add(0x90).cast::<u32>().write_unaligned(now_ms);
            (block as *mut u8).add(0x94).write(1);
        }
    });
}

/// Whether the HUD component `hash` is shown, from the HUD manager's sorted
/// table (`count` entries at `entries`).
unsafe fn hud_comp_visible(base: usize, entries: u64, count: usize, hash: u32) -> bool {
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let entry = entries + (mid * 16) as u64;
        // SAFETY: the caller checked `entries` points at a table of `count` entries.
        let entry_hash = unsafe { (entry as *const u32).read_unaligned() };
        match entry_hash.cmp(&hash) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                // SAFETY: each pointer is checked before it is read through.
                unsafe {
                    let comp = ((entry + 8) as *const u64).read_unaligned();
                    if !ptr_ok(comp) {
                        return false;
                    }
                    let vtbl = (comp as *const u64).read_unaligned();
                    if !ptr_ok(vtbl)
                        || ((vtbl + 0x28) as *const u64).read_unaligned()
                            != (base + HUD_STD_STATE_VFN) as u64
                    {
                        return false;
                    }
                    if ((comp + 0x3a) as *const u8).read() != 2
                        || ((comp + 0x38) as *const u16).read_unaligned() != 0
                    {
                        return false;
                    }
                    let vis = ((comp + 0x34) as *const u32).read_unaligned();
                    return (vis & 2) != 0 || (vis & 1) == 0;
                }
            }
        }
    }
    false
}

/// The HUD table, when it is there: `(entries, count)`.
unsafe fn hud_table(base: usize) -> Option<(u64, usize)> {
    // SAFETY: `base + UI_HUD_MGR` lies in the known build's `.data`; the
    // manager is checked before it is read through.
    unsafe {
        let mgr = ((base + UI_HUD_MGR) as *const u64).read_unaligned();
        if !ptr_ok(mgr) {
            return None;
        }
        let entries = ((mgr + 0x20) as *const u64).read_unaligned();
        let count = ((mgr + 0x28) as *const u16).read_unaligned() as usize;
        ((1..=4096).contains(&count) && ptr_ok(entries)).then_some((entries, count))
    }
}

/// Returns the verified build-1.0.2.1 title image base for read-only HUD queries,
/// independent of whether the direct look hook (`BASE`) is installed.
fn hud_query_base() -> usize {
    IMAGE_BASE.load(Ordering::Acquire)
}

/// Whether the title shows its weapon / equipment / radio wheel
/// (`hud_quick_select`), and no pause or shop menu.
pub fn is_radial_wheel_active() -> bool {
    let base = hud_query_base();
    if base == 0 {
        return false;
    }
    // SAFETY: `IMAGE_BASE` is set only for the known build; the RVAs lie in its `.data`.
    unsafe {
        if *((base + UI_FRONTEND_ACTIVE) as *const u8) != 0
            || *((base + USER_PAUSE) as *const u8) != 0
            || *((base + MENU_PAUSE) as *const u8) != 0
            || *((base + SYS_PAUSE) as *const u8) != 0
            || ((base + LOCAL_PLAYER) as *const u64).read_unaligned() == 0
        {
            return false;
        }
        if let Some((entries, count)) = hud_table(base) {
            if hud_comp_visible(base, entries, count, HUD_PAUSE_MENU)
                || hud_comp_visible(base, entries, count, HUD_SHOP_MENU)
            {
                return false;
            }
            return hud_comp_visible(base, entries, count, HUD_QUICK_SELECT);
        }
    }
    false
}

/// Places the look hook when `LARP_MOUSE_CAMERA=direct` and the image is
/// build 1.0.2.1 (its hook's prologue matches).
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !mouse::mnk_enabled() {
        return;
    }
    #[cfg(windows)]
    mouse::start_raw_input_thread();
    let found = bytes(base, LOOK_PULL, LOOK_PULL_PROLOGUE.len());
    if found != LOOK_PULL_PROLOGUE {
        if *WANTED {
            tracing::warn!(
                ?found,
                "mouse camera: the title's look function differs (another build?): the mouse stays on the right stick"
            );
        }
        return;
    }
    IMAGE_BASE.store(base, Ordering::Release);
    if !*WANTED {
        return;
    }
    let stub = match callhook::after_stub(look_returned) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "mouse camera: no direct camera (after_stub failed)");
            return;
        }
    };
    AFTER.store(stub, Ordering::Relaxed);
    BASE.store(base, Ordering::Release);
    // SAFETY: the caller's promise; `hook_entry` checks the 8-byte prologue again.
    match unsafe { callhook::hook_entry(base + LOOK_PULL, &LOOK_PULL_PROLOGUE, look_entered) } {
        Ok(()) => tracing::info!(
            at = format_args!("{:#x}", PREFERRED + LOOK_PULL),
            radians_per_count = *CAMERA_SENS,
            "mouse camera: direct 1:1 camera hook installed (LARP_MOUSE_CAMERA=direct)"
        ),
        Err(e) => {
            BASE.store(0, Ordering::Release);
            tracing::warn!(error = %e, "mouse camera: hook not placed; the mouse stays on the right stick");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    use super::{
        AtomicPair, BASE, IMAGE_BASE, LookMotion, MINIGAME_LOCK_US, TickLock, active, camera_live,
        hud_query_base, parse_direct_camera, share_latched,
    };

    static TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn direct_camera_defaults_on_with_stick_opt_out() {
        assert!(parse_direct_camera(None));
        assert!(parse_direct_camera(Some("")));
        assert!(parse_direct_camera(Some("direct")));
        assert!(parse_direct_camera(Some("1")));
        assert!(parse_direct_camera(Some("native")));
        assert!(!parse_direct_camera(Some("stick")));
        assert!(!parse_direct_camera(Some("emulated")));
        assert!(!parse_direct_camera(Some("0")));
        assert!(!parse_direct_camera(Some("off")));
        assert!(!parse_direct_camera(Some("false")));
        assert!(!parse_direct_camera(Some(" OFF ")));
    }

    #[test]
    fn radial_wheel_hud_query_base_is_independent_of_direct_hook() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_base = BASE.swap(0, Ordering::AcqRel);
        let prev_img = IMAGE_BASE.swap(0x14000_0000, Ordering::AcqRel);
        assert_eq!(hud_query_base(), 0x14000_0000);
        assert!(
            !active(),
            "direct look hook must still report inactive when BASE == 0"
        );
        assert!(
            !camera_live(),
            "direct camera must remain inactive when BASE == 0"
        );
        IMAGE_BASE.store(prev_img, Ordering::Release);
        BASE.store(prev_base, Ordering::Release);
    }

    #[test]
    fn atomic_pair_accumulates_and_drains_signed_deltas_without_carry_leak() {
        let pair = AtomicPair::new();
        assert_eq!(pair.take(), (0, 0));
        // Negative dx must not borrow from dy, and negative dy must preserve sign.
        pair.add(-12, 7);
        pair.add(-3, -20);
        pair.add(5, 1);
        assert_eq!(pair.take(), (-10, -12));
        assert_eq!(pair.take(), (0, 0));
        pair.add(42, -99);
        pair.clear();
        assert_eq!(pair.take(), (0, 0));
    }

    #[test]
    fn slow_camera_ticks_still_receive_recent_motion() {
        let motion = LookMotion::new();
        let mut last = 1_000_000;
        // Frame intervals > 100 ms (#824), followed by an ordinary 30 fps frame.
        for interval in [103_700, 109_300, 105_700, 110_800, 131_200, 33_300] {
            let now = last + interval;
            motion.add(2, -3, last + 1_000);
            motion.add(-7, 9, now - 2_500);
            assert!(motion.camera_is_live(last, now));
            assert_eq!(motion.take(last, now), Some((-5, 6)));
            assert_eq!(motion.take(now, now + 1), Some((0, 0)));
            last = now;
        }
    }

    #[test]
    fn stale_motion_and_camera_transitions_do_not_jump() {
        let motion = LookMotion::new();
        // First call (`last_look == 0`) always drops accumulated pre-camera motion.
        motion.add(15, -8, 1_000);
        assert!(!motion.camera_is_live(0, 2_000));
        assert_eq!(motion.take(0, 2_000), None);

        // Idle burst > 100 ms is dropped; a button-only (0, 0) report cannot refresh motion.
        motion.add(10, 30, 1_000);
        motion.add(0, 0, 115_000);
        assert!(!motion.camera_is_live(500, 120_000));
        assert_eq!(motion.take(500, 120_000), None);
        motion.add(-1, 2, 130_000);
        assert_eq!(motion.take(120_000, 135_000), Some((-1, 2)));

        // Motion during a long cutscene / locked minigame (>= 250 ms) must not leak.
        let resume = 135_000 + MINIGAME_LOCK_US;
        motion.add(30, -7, resume - 1);
        assert!(!motion.camera_is_live(135_000, resume));
        assert_eq!(motion.take(135_000, resume), None);
        motion.add(5, 6, resume + 1);
        motion.clear();
        assert_eq!(motion.take(resume, resume + 40_000), Some((0, 0)));
    }

    #[test]
    fn share_latched_shares_across_blending_cameras_in_same_engine_tick() {
        // Same block never reuses latch (next frame of same camera drains fresh delta).
        assert!(!share_latched(0x1000, 0x1000, 10_000, 10_500, 500, 500));
        // Different block within 1.5 ms shares even without engine_ms.
        assert!(share_latched(0x1000, 0x2000, 10_000, 11_000, 0, 0));
        // Different block > 1.5 ms later in the SAME engine tick shares.
        assert!(share_latched(0x1000, 0x2000, 10_000, 18_000, 500, 500));
        // Different block in a NEW engine tick (> 1.5 ms later) drains fresh delta.
        assert!(!share_latched(0x1000, 0x2000, 10_000, 43_333, 500, 533));
        // Stale (> 50 ms) never shares even if engine clock paused.
        assert!(!share_latched(0x1000, 0x2000, 10_000, 70_000, 500, 500));
    }

    #[test]
    fn tick_lock_requires_all_blocks_locked_and_unlocks_immediately_on_live_block() {
        let mut lock = TickLock::NEW;
        // Tick 1: secondary block is locked, primary block is live -> never locked.
        assert!(!lock.record(10_000, 100, true));
        assert!(!lock.record(10_200, 100, false));
        // Tick 2: starts locked after mixed tick -> still unlocked until a full locked tick completes.
        assert!(!lock.record(26_000, 116, true));
        assert!(!lock.record(26_200, 116, true));
        // Tick 3: first block confirms all-locked previous tick -> locked!
        assert!(lock.record(42_000, 132, true));
        // Any live block immediately cancels the lock.
        assert!(!lock.record(42_200, 132, false));
        // Subsequent locked block in the same tick stays unlocked.
        assert!(!lock.record(42_400, 132, true));
    }
}
