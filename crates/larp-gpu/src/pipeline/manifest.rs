//! The warm manifest: for each title pipeline made in an earlier run of the
//! same build, the name of its blob on disk (`super::blobs::name`), so that a
//! start after the first passes over a pipeline made only for its blob
//! (`super::make`, `Pending::make`) without translating its shaders or
//! describing its host pipeline (`HostPipeline::new`) to learn that name.
//!
//! A blob's name is a hash of the host description, which follows from the
//! title pipeline's key only for one build of everything between them: the
//! translator and pipeline sources ([`PIPELINE_SOURCES`]), the translation's
//! settings ([`translation_settings`]), the
//! shader replacements, the driver, the static samplers' places
//! (`super::samplers`), the host's D3D12 runtime and the environment's
//! switches. The file holds a hash of all of them ([`Parts`]); a file of
//! another identity is not read, and the next save writes it anew. A name
//! with this run's own sampler places is never kept ([`note`]). A pipeline
//! passed over by the manifest still has its blob checked on disk
//! (`super::blobs::on_disk`), so a missing or deleted blob is made as before.
//!
//! The file, `warm-manifest-v1.bin` beside the blobs: [`MAGIC`], the
//! identity (32 bytes), then records of 32 bytes: the title pipeline's key
//! and its blob's name, 16 bytes each (both are 32 hex digits). A torn last
//! record is ignored; of two records of one key the later wins. It is written
//! whole, to a temporary name renamed over it, by whoever saves the list of
//! creations (`super::blobs::save_created`), when something changed.
//!
//! `LARP_WARM_MANIFEST` (read as `larp_core::switch::word_in` reads a word):
//! unset, empty, `1`, `on`, `true` or `yes` on; `0`, `off`, `false` or `no`
//! off; `verify` makes each pipeline the manifest would pass over anyway and
//! warns of an entry whose name differs. Any other value warns and is on. Off
//! with the blobs off (`LARP_PIPELINE_BLOBS=0`) or kept in process.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const FILE: &str = "warm-manifest-v1.bin";
const MAGIC: &[u8; 8] = b"VICMAN01";
/// The first of the identity's parts: a change of the format or of what a
/// name follows from changes it.
const VERSION: &[u8] = b"warm-manifest-v1";
const IDENTITY: usize = 32;
const HEADER: usize = MAGIC.len() + IDENTITY;
const RECORD: usize = 32;

/// Variables of these names change nothing a blob's name follows from:
/// runtime knobs, launcher/display/memory switches, logging, and this switch itself.
const RUNTIME_ONLY: &[&str] = &[
    "LARP_PRELOAD",
    "LARP_KEEP_GRAPHICS_PIPELINES",
    "LARP_KEEP_DRAWN_PIPELINES",
    "LARP_KEEP_WORLD_LOAD",
    "LARP_QUAD_PREWARM",
    "LARP_QUAD_VARIANT_WAIT",
    "LARP_MESH_WARM",
    "LARP_PIPELINE_WAIT_MS",
    "LARP_PIPELINE_HOLD_PRIORITY",
    "LARP_PIPELINE_BLOBS_MEMORY_MB",
    "LARP_PIPELINE_WORKERS",
    "LARP_PIPELINE_SEH",
    "LARP_WORKER_STACK_MB",
    "LARP_LOG",
    "LARP_CARD_TIMES",
    "LARP_WARM_MANIFEST",
    "LARP_CATALOG_MMAP",
    // Launcher paths & runtime knobs (adapted from Neo common/0006).
    "LARP_GAME_DIR",
    "LARP_CACHE_DIR",
    "LARP_DATA_DIR",
    "LARP_DLSS_PATH",
    "LARP_FSR_PATH",
    "LARP_DITTOSR_PATH",
    "LARP_SDL_PATH",
    "LARP_RESOLUTION",
    "LARP_DISPLAY_MODE",
    "LARP_FRAME_RATE",
    "LARP_UPSCALER",
    "LARP_UPSCALER_SCALE",
    "LARP_UPSCALER_AUTO_EXPOSURE",
    "LARP_DLSS_PRESET",
    "LARP_DLSS_AUTO_EXPOSURE",
    "LARP_DLSS_JITTER",
    "LARP_DLSS_LOG",
    "LARP_FSR_AUTO_EXPOSURE",
    "LARP_FSR_PRE_EXPOSURE",
    "LARP_FSR_PROXY",
    "LARP_FSR_PROXY_UI",
    "LARP_WATER_MASK",
    "LARP_RR",
    "LARP_RR_PRESET",
    "LARP_RR_CAMERA",
    "LARP_RR_GBUFFER",
    "LARP_RR_HIT",
    "LARP_RR_TRANSLATION",
    "LARP_RR_PREWARM_SR",
    "LARP_FRAME_GENERATION",
    "LARP_FRAME_GENERATOR",
    "LARP_FG_BACKEND",
    "LARP_FG_MIDFRAME",
    "LARP_FG_HUDLESS",
    "LARP_FG_PACE_MADE",
    "LARP_SLFG_NO_CAMERA",
    "LARP_SL_BUFFERS",
    "LARP_STREAMLINE_DIR",
    "LARP_STREAMLINE_LOG",
    "LARP_STREAMLINE_VERIFY",
    "LARP_MFG_UNLOCKER",
    "LARP_MFG_UNLOCKER_DLL",
    "LARP_MVFG_OFF",
    "LARP_REFLEX",
    "LARP_REFLEX_SLEEP",
    "LARP_SHARPENING",
    "LARP_PLANE_FILTER",
    "LARP_TURN_LIMIT",
    "LARP_HDR",
    "LARP_HDR_MAX_NITS",
    "LARP_HDR_PAPER_WHITE",
    "LARP_SWAPCHAIN_BUFFERS",
    "LARP_MAX_FRAME_LATENCY",
    "LARP_NO_TEARING",
    "LARP_BORDERLESS_COMPOSED",
    "LARP_BORDERLESS_EXACT",
    "LARP_STRETCH",
    "LARP_NATIVE_OUTPUT",
    "LARP_NATIVE_SIZE",
    "LARP_HUD_PLACEMENT",
    "LARP_HUD_SCALE",
    "LARP_EXPOSURE",
    "LARP_CVV",
    "LARP_FIRST_PERSON",
    "LARP_TEXTURE_DETAIL",
    "LARP_EXPERIMENTAL_VIRTUAL_HUD",
    "LARP_SKIP_INTRO",
    "LARP_SKIP_BINK",
    "LARP_PERF_OVERLAY",
    "LARP_PROMPTS",
    "LARP_LANGUAGE",
    // GPU memory, residency, recording & runtime execution knobs.
    "LARP_SEND_AS_PREPARED",
    "LARP_SEND_AS_PREPARED_PARTS",
    "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
    "LARP_COALESCE_SENDS",
    "LARP_DRIVER_CACHE_TRIM",
    "LARP_CARD_RESERVE",
    "LARP_CARD_TRIM",
    "LARP_CARD_HEAP_MB",
    "LARP_SHARE_POOL",
    "LARP_ALIAS_SHARE",
    "LARP_ALIAS_TILED",
    "LARP_ALIAS_OVERLAP_LIMIT",
    "LARP_UPLOAD_TRIM",
    "LARP_UPLOAD_PRERESERVE",
    "LARP_SNAPSHOT_POOL_CAP",
    "LARP_KEPT_MIPS_MB",
    "LARP_TEXHEAP_PACK",
    "LARP_TEXHEAP_FAST",
    "LARP_TEX_EARLY",
    "LARP_TEX_BLOCK_MB",
    "LARP_TEXTURE_AT_CACHE",
    "LARP_KEPT_BY_HEAP",
    "LARP_COMMITTED_RT_PLACED_TEST",
    "LARP_RT_FAST_TRACE",
    "LARP_RT_WHOLE",
    "LARP_RT_POSITIONS_MB",
    "LARP_WINE_NO_SPARSE",
    "LARP_RESIDENCY_PRIORITY",
    "LARP_RESIDENCY_ALIAS_POOL",
    "LARP_RESIDENCY_REPROMOTE",
    "LARP_ALIAS_DIRECT",
    "LARP_ARENA_KEEP",
    "LARP_STREAM_SMALL_RESERVE",
    "LARP_PAGER_BACKOFF",
    "LARP_HOST_RAM_FLOOR_MB",
    "LARP_CULL_FIRST",
    "LARP_DEFER_LISTS",
    "LARP_THIN_THREADS",
    "LARP_THIN_PRIORITY",
    "LARP_THIN_CORES",
    "LARP_THIN_LARGEST_FIRST",
    "LARP_THIN_EARLY_PRIORITY",
    "LARP_THIN_TRACE_MS",
    "LARP_BYTE_VIEWS",
    "LARP_DIRECT_TABLES",
    "LARP_FAST_HEAP_PASS",
    "LARP_FAST_HEAP_TABLES",
    "LARP_HEAP_HELD_SNAP",
    "LARP_DESCRIPTOR_STRIPES",
    "LARP_COPY_MEMO",
    "LARP_COLD_SKIP",
    "LARP_OWNERLESS_VIEWS",
    "LARP_PIECES",
    "LARP_PIECES_TAKE",
    "LARP_ONE_QUEUE",
    "LARP_ASYNC_COMPUTE",
    "LARP_ASYNC_DEP_SCHED",
    "LARP_BARRIER_MERGE",
    "LARP_TRANSITION_RUNS",
    "LARP_ANISOTROPY",
    "LARP_MIP_BIAS",
    "LARP_SETTLE_AT_PRESENT",
    "LARP_STALL_S",
    "LARP_ASYNC_PIPELINES",
    "LARP_SUBMIT_AHEAD",
    "LARP_HEAP_DIRECT",
    "LARP_OBJECT_DIRECT",
    // CPU, audio, controls & HLE runtime knobs.
    "LARP_CONTROLS",
    "LARP_CONTROLS_INI",
    "LARP_DUALSENSE",
    "LARP_HAPTICS_GAIN_DB",
    "LARP_HAPTICS_LOG",
    "LARP_MOUSE_CAMERA",
    "LARP_MOUSE_CAMERA_SENS",
    "LARP_MOUSE_INVERT_Y",
    "LARP_MOUSE_SENS",
    "LARP_MOUSE_RAW_THREAD",
    "LARP_MAP_DRAG_INVERT",
    "LARP_MAP_DRAG_SENS",
    "LARP_MAP_MOUSE",
    "LARP_MAP_WHEEL_INVERT",
    "LARP_ADS_SENS",
    "LARP_WALK_KEY",
    "LARP_WALK_SCALE",
    "LARP_WHEEL_SCROLL_INVERT",
    "LARP_WHEEL_SENS",
    "LARP_VEHICLE_AUTO_CENTER",
    "LARP_KEYBOARD_DRIVING",
    "LARP_SMOOTH_STEERING",
    "LARP_LMB_MELEE",
    "LARP_FLIGHT_MOUSE",
    "LARP_STICK_DRAG_RANGE",
    "LARP_AUDIO_ASYNC",
    "LARP_AUDIO_LOCK",
    "LARP_AUDIO_PRIORITY",
    "LARP_DSP_REVERB",
    "LARP_XMA_PRIORITY",
    "LARP_ZLIB_BACKEND",
    "LARP_INFLATE_CACHE_MB",
    "LARP_BCPACK_OLD_BC7",
    "LARP_BCPACK_BC7",
    "LARP_BCPACK_SCALAR",
    "LARP_CORES",
    "LARP_BG_ECORES",
    "LARP_PRIORITY_BOOST",
    "LARP_WAIT_SPIN_US",
    "LARP_SUBRENDER_WORKERS",
    "LARP_RECORD_ORDER",
    "LARP_GI_ULTRA_FIX",
    "LARP_HAIR_TILE_SHADOWS",
    "LARP_WRITEBACK_SKIP",
    "LARP_TITLE_MEMORY",
    "LARP_TITLE_WATCHDOG",
    "LARP_PATCH_INSERTQ",
    "LARP_PATCH_WAITS",
    "LARP_ZERO_LOOPS",
    "LARP_CRASH_DUMP",
    "LARP_RECORD_SET_GUARD",
    "LARP_NO_ADVISOR",
    "LARP_NO_MODS",
    "LARP_DARK_TITLE",
    "LARP_IME_DETACH",
    "LARP_DENORMALS",
    "LARP_SHORT_SPIN",
    "LARP_WEATHER_FIX",
    "LARP_C_SIMD",
    "LARP_C_DSP",
    "LARP_C_DETILE",
    "LARP_TRACY_FINE",
    "LARP_TRACY_WAIT",
    "LARP_SESSION_WATCH",
    "LARP_METRICS",
    "LARP_AB",
    "LARP_LATEWARP_PATH",
];
/// Nor do those with these prefixes.
const RUNTIME_ONLY_PREFIXES: &[&str] = &[
    "LARP_PRELOAD_",
    "LARP_LOG_",
    "LARP_NEO_",
    "LARP_OPT_",
    "LARP_DSTORAGE_",
    "LARP_STAGE_",
    "LARP_DS_",
    "LARP_PANEL_",
    "LARP_FRAME_WARP",
];

/// `LARP_WARM_MANIFEST`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    On,
    Verify,
}

/// The words `LARP_WARM_MANIFEST` takes.
const WORDS: [&str; 9] = ["0", "off", "false", "no", "1", "on", "true", "yes", "verify"];

/// `LARP_WARM_MANIFEST`'s mode: on unless an off word or `verify`; a value
/// that is none of [`WORDS`] warns (`larp_core::switch::word_in`) and is on.
fn parse_mode(value: Option<&OsStr>) -> Mode {
    match larp_core::switch::word_in("LARP_WARM_MANIFEST", value, &WORDS) {
        Some("0" | "off" | "false" | "no") => Mode::Off,
        Some("verify") => Mode::Verify,
        _ => Mode::On,
    }
}

/// What `Pending::make` does with a pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Warm {
    /// Describes and makes it as without a manifest (`blobs::unless_on_disk`).
    Normal,
    /// Passes it over: its blob is on disk under the name the manifest has.
    Skip,
    /// Describes it as without a manifest and checks the name against it.
    Verify,
}

/// What `Pending::make` does with a pipeline made only for its blob
/// (`warming`), given whether the manifest has a name for it (`listed`) and
/// whether a blob of that name is on disk.
pub(crate) fn warm_decision(mode: Mode, warming: bool, listed: bool, on_disk: bool) -> Warm {
    if !warming || !listed || !on_disk {
        return Warm::Normal;
    }
    match mode {
        Mode::Off => Warm::Normal,
        Mode::On => Warm::Skip,
        Mode::Verify => Warm::Verify,
    }
}

/// Pipelines passed over by the manifest, and entries `verify` found wrong.
pub(crate) static SKIPPED: AtomicU64 = AtomicU64::new(0);
pub(crate) static MISMATCHED: AtomicU64 = AtomicU64::new(0);

type Entries = HashMap<[u8; 16], [u8; 16]>;

struct Loaded {
    mode: Mode,
    path: PathBuf,
    identity: [u8; IDENTITY],
    state: Mutex<State>,
}

struct State {
    entries: Entries,
    /// Changed since the file was read or written.
    dirty: bool,
}

static MANIFEST: OnceLock<Loaded> = OnceLock::new();
/// One save at a time, in the order their contents were taken.
static FLUSHING: Mutex<()> = Mutex::new(());

fn state(loaded: &Loaded) -> std::sync::MutexGuard<'_, State> {
    loaded.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads the manifest of this build beside the blobs, when on (`make::listed`, before
/// the first pipeline is made; `LARP_WARM_MANIFEST`).
///
/// Nothing else waits on disk I/O until it reads the manifest first (by the time a device is
/// created, this load runs on the calling thread).
pub(crate) fn load() {
    if MANIFEST.get().is_some() {
        return;
    }
    let mode = parse_mode(std::env::var_os("LARP_WARM_MANIFEST").as_deref());
    if mode == Mode::Off {
        tracing::info!("pipeline warm manifest: off (LARP_WARM_MANIFEST)");
        return;
    }
    let Some(dir) = super::blobs::entries_dir() else {
        tracing::debug!("pipeline warm manifest: off, the pipelines' blobs are not kept on disk");
        return;
    };
    let began = std::time::Instant::now();
    let identity = identity_now(dir);
    let path = dir.join(FILE);
    let (entries, found) = match std::fs::read(&path) {
        Ok(bytes) => match decode(&bytes, &identity) {
            Some(entries) => (entries, "this build's"),
            None => (Entries::new(), "another build's, replaced at the next save"),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Entries::new(), "none"),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "pipeline warm manifest: not read, written anew");
            (Entries::new(), "unreadable")
        }
    };
    let count = entries.len();
    let loaded = Loaded { mode, path, identity, state: Mutex::new(State { entries, dirty: false }) };
    if MANIFEST.set(loaded).is_err() {
        return;
    }
    let ms = began.elapsed().as_millis() as u64;
    if count > 0 {
        tracing::info!(entries = count, ?mode, ms, "pipeline warm manifest: loaded, pipelines with a blob on disk are passed over undescribed");
    } else {
        tracing::debug!(file = found, ?mode, ms, "pipeline warm manifest: no entries");
    }
}

/// The mode of a loaded manifest; [`Mode::Off`] without one.
pub(crate) fn mode() -> Mode {
    MANIFEST.get().map_or(Mode::Off, |loaded| loaded.mode)
}

/// The blob's name the manifest has for the title pipeline with `key`.
pub(crate) fn expected(key: &str) -> Option<String> {
    let loaded = MANIFEST.get()?;
    let key = hex16(key)?;
    let name = *state(loaded).entries.get(&key)?;
    Some(to_hex(&name))
}

/// The title pipeline with `key` was made, loaded or passed over under the
/// blob's name `name` (`blobs::take_last_name`). A key or name that is not
/// 32 lower-case hex digits is not kept. A name that holds this run's own
/// static sampler places (`run_own`, `super::samplers::take_run_own`) is not
/// kept either, and drops the key's entry: a later run never reads that blob,
/// and would pass the pipeline over for an older one of another name.
pub(crate) fn note(key: &str, name: Option<String>, run_own: bool) {
    let Some(loaded) = MANIFEST.get() else { return };
    let mut state = state(loaded);
    if described_into(&mut state.entries, key, name.as_deref(), run_own) {
        state.dirty = true;
    }
}

/// [`note`] in `entries`; whether that changed them.
fn described_into(entries: &mut Entries, key: &str, name: Option<&str>, run_own: bool) -> bool {
    if run_own {
        return hex16(key).is_some_and(|key| entries.remove(&key).is_some());
    }
    name.is_some_and(|name| note_into(entries, key, name))
}

/// Puts `key`'s `name` in `entries`; whether that changed them.
fn note_into(entries: &mut Entries, key: &str, name: &str) -> bool {
    let (Some(key), Some(name)) = (hex16(key), hex16(name)) else { return false };
    entries.insert(key, name) != Some(name)
}

/// Drops the entry of the title pipeline with `key`.
pub(crate) fn forget(key: &str) {
    let (Some(loaded), Some(key)) = (MANIFEST.get(), hex16(key)) else { return };
    let mut state = state(loaded);
    if state.entries.remove(&key).is_some() {
        state.dirty = true;
    }
}

/// `verify`: whether the name the pipeline with `key` was described under
/// (`actual`) is the one the manifest has; a mismatch is counted and said.
pub(crate) fn verified(key: &str, expected: &str, actual: Option<&str>) -> bool {
    if actual == Some(expected) {
        return true;
    }
    let n = MISMATCHED.fetch_add(1, Ordering::Relaxed);
    if n < 16 {
        tracing::warn!(
            pipeline = key,
            expected,
            actual = actual.unwrap_or("none"),
            "pipeline warm manifest: an entry names another blob than the pipeline's (LARP_WARM_MANIFEST=verify), it is replaced"
        );
    }
    false
}

/// Writes the manifest if it changed (`blobs::save_created`): the number of
/// entries written, `None` without a manifest or a change. A failed write
/// is tried again at the next save.
pub(crate) fn flush() -> Option<io::Result<usize>> {
    let loaded = MANIFEST.get()?;
    let _one = FLUSHING.lock().unwrap_or_else(|e| e.into_inner());
    let entries: Vec<([u8; 16], [u8; 16])> = {
        let mut state = state(loaded);
        if !state.dirty {
            return None;
        }
        state.dirty = false;
        state.entries.iter().map(|(k, v)| (*k, *v)).collect()
    };
    let count = entries.len();
    let bytes = encode(&loaded.identity, entries);
    match write_whole(&loaded.path, &bytes) {
        Ok(()) => {
            tracing::debug!(
                entries = count,
                skipped = SKIPPED.load(Ordering::Relaxed),
                mismatched = MISMATCHED.load(Ordering::Relaxed),
                "pipeline warm manifest: written"
            );
            Some(Ok(count))
        }
        Err(e) => {
            state(loaded).dirty = true;
            Some(Err(e))
        }
    }
}

/// The file's entries, if it is a manifest of `identity`.
fn decode(bytes: &[u8], identity: &[u8; IDENTITY]) -> Option<Entries> {
    if bytes.len() < HEADER || &bytes[..MAGIC.len()] != MAGIC || bytes[MAGIC.len()..HEADER] != identity[..] {
        return None;
    }
    let mut entries = Entries::new();
    // `chunks_exact` leaves a torn last record out.
    for record in bytes[HEADER..].chunks_exact(RECORD) {
        let (key, name) = record.split_at(16);
        if let (Ok(key), Ok(name)) = (key.try_into(), name.try_into()) {
            entries.insert(key, name);
        }
    }
    Some(entries)
}

/// The file of `entries` (in sorted order, so that one content is one file).
fn encode(identity: &[u8; IDENTITY], mut entries: Vec<([u8; 16], [u8; 16])>) -> Vec<u8> {
    entries.sort_unstable();
    let mut bytes = Vec::with_capacity(HEADER + entries.len() * RECORD);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(identity);
    for (key, name) in entries {
        bytes.extend_from_slice(&key);
        bytes.extend_from_slice(&name);
    }
    bytes
}

/// Writes `bytes` to a temporary name beside `path`, renamed over it when
/// whole: the file under `path` is always a whole one.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_file_name(format!("warm-manifest-v1.{}.tmp", std::process::id()));
    let written = File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_data()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// 32 lower-case hex digits as 16 bytes; `None` for anything else.
fn hex16(text: &str) -> Option<[u8; 16]> {
    let digits = text.as_bytes();
    if digits.len() != 32 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut bytes = [0u8; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(bytes)
}

fn to_hex(bytes: &[u8; 16]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(32), |mut text, b| {
        let _ = write!(text, "{b:02x}");
        text
    })
}

/// The `larp-gpu` source files that determine pipeline descriptions, root
/// signatures, descriptor/sampler heap limits, shader replacement/caching, and
/// blob names. Tested in `tests/pipeline_sources.rs` against `pipeline/` and
/// `descriptor/` files and `crate::` imports.
pub(crate) const PIPELINE_SOURCES: &[(&str, &str)] = &[
    ("bvh.rs", include_str!("../bvh.rs")),
    ("byteviews.rs", include_str!("../byteviews.rs")),
    ("descriptor.rs", include_str!("../descriptor.rs")),
    ("descriptor/host.rs", include_str!("../descriptor/host.rs")),
    ("descriptor/host/stripes.rs", include_str!("../descriptor/host/stripes.rs")),
    ("descriptor/stage.rs", include_str!("../descriptor/stage.rs")),
    ("draw.rs", include_str!("../draw.rs")),
    ("formatviews.rs", include_str!("../formatviews.rs")),
    ("halves.rs", include_str!("../halves.rs")),
    ("indirect.rs", include_str!("../indirect.rs")),
    ("nullviews.rs", include_str!("../nullviews.rs")),
    ("pipeline.rs", include_str!("../pipeline.rs")),
    ("pipeline/blobs.rs", include_str!("blobs.rs")),
    ("pipeline/catalog.rs", include_str!("catalog.rs")),
    ("pipeline/created.rs", include_str!("created.rs")),
    ("pipeline/host.rs", include_str!("host.rs")),
    ("pipeline/known.rs", include_str!("known.rs")),
    ("pipeline/make.rs", include_str!("make.rs")),
    ("pipeline/make/meshwarm.rs", include_str!("make/meshwarm.rs")),
    ("pipeline/manifest.rs", include_str!("manifest.rs")),
    ("pipeline/samplers.rs", include_str!("samplers.rs")),
    ("primitive.rs", include_str!("../primitive.rs")),
    ("resource.rs", include_str!("../resource.rs")),
    ("root.rs", include_str!("../root.rs")),
    ("rootsize.rs", include_str!("../rootsize.rs")),
    ("rt.rs", include_str!("../rt.rs")),
    ("sampler.rs", include_str!("../sampler.rs")),
    ("shader_cache.rs", include_str!("../shader_cache.rs")),
    ("shader_replace.rs", include_str!("../shader_replace.rs")),
    ("signature.rs", include_str!("../signature.rs")),
];

/// What a blob's name follows from, beyond the title pipeline's key.
#[derive(Clone)]
struct Parts {
    /// The blobs' folder (adapter, driver and PIX mode, or vkd3d-proton's host).
    dir: Vec<u8>,
    /// Digest of `larp-shader` translator/data sources, `PIPELINE_SOURCES`,
    /// dependency records in `Cargo.lock` and the `rustc` version.
    sources: [u8; 32],
    /// The build's configuration (`LARP_BUILD_CONFIG`, from `build.rs`): the
    /// active features, target and target features, profile, opt-level and a
    /// digest of the `rustc` flags. The same sources built another way can
    /// lay pipelines out otherwise.
    build_config: &'static str,
    /// The translation's settings ([`translation_settings`]); its sources
    /// are in [`Parts::sources`].
    translation: [u8; 32],
    diagnostics: bool,
    sites_counted: bool,
    /// The shader replacements (`crate::shader_replace::identity`).
    replacements: [u8; 32],
    /// The NVIDIA driver's version and whether the GPU is a Blackwell
    /// (they choose a replacement's variant).
    driver: Option<u32>,
    blackwell: bool,
    /// Host GPU capabilities read by pipeline creation (`pipeline/host.rs`,
    /// `pipeline/make.rs`) that alter PSO descriptions or pipeline selection.
    mesh_shaders: bool,
    depth_bounds: bool,
    is_amd: bool,
    /// What the static samplers' places in a name are this run
    /// (`super::samplers::identity`): the list's, none, or this run's own.
    samplers: &'static [u8],
    /// The loaded D3D12 runtime's modules: path, size and time.
    modules: [Vec<u8>; 2],
    /// The `LARP_` and `VKD3D_` variables that may change a description.
    env: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Parts {
    fn identity(&self) -> [u8; IDENTITY] {
        let mut hash = blake3::Hasher::new();
        let mut part = |bytes: &[u8]| {
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        part(VERSION);
        part(&self.dir);
        part(&self.sources);
        part(self.build_config.as_bytes());
        part(&self.translation);
        part(&[u8::from(self.diagnostics)]);
        part(&[u8::from(self.sites_counted)]);
        part(&self.replacements);
        let mut driver = vec![u8::from(self.driver.is_some())];
        driver.extend_from_slice(&self.driver.unwrap_or(0).to_le_bytes());
        driver.push(u8::from(self.blackwell));
        part(&driver);
        part(&[u8::from(self.mesh_shaders)]);
        part(&[u8::from(self.depth_bounds)]);
        part(&[u8::from(self.is_amd)]);
        part(self.samplers);
        for module in &self.modules {
            part(module);
        }
        part(&(self.env.len() as u64).to_le_bytes());
        for (key, value) in &self.env {
            part(key);
            part(value);
        }
        *hash.finalize().as_bytes()
    }
}

/// This run's identity.
fn identity_now(dir: &Path) -> [u8; IDENTITY] {
    let host = crate::host::host();
    let parts = Parts {
        dir: dir.as_os_str().as_encoded_bytes().to_vec(),
        sources: *source_digest(),
        build_config: env!("LARP_BUILD_CONFIG"),
        translation: translation_settings(),
        diagnostics: cfg!(feature = "diagnostics"),
        sites_counted: larp_shader::emit::sites::counted(),
        replacements: crate::shader_replace::identity(),
        driver: host.and_then(|h| h.nvidia_driver_version()),
        blackwell: host.is_some_and(|h| h.is_nvidia_blackwell()),
        mesh_shaders: host.is_some_and(|h| h.mesh_shaders()),
        depth_bounds: host.is_some_and(|h| h.depth_bounds()),
        is_amd: host.is_some_and(|h| h.is_amd()),
        // After the host is made: its device primes the samplers.
        samplers: super::samplers::identity(),
        modules: [module("d3d12.dll"), module("D3D12Core.dll")],
        env: blob_env(std::env::vars_os()),
    };
    parts.identity()
}

/// The effective translation settings shared with the shader cache.
fn translation_settings() -> [u8; 32] {
    crate::shader_cache::settings_digest()
}

fn feed_bytes(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn feed_normalized_lf(hash: &mut blake3::Hasher, bytes: &[u8]) {
    let crlf = bytes.windows(2).filter(|w| w == b"\r\n").count();
    hash.update(&((bytes.len() - crlf) as u64).to_le_bytes());
    let mut i = 0;
    let mut seg_start = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\r' && bytes[i + 1] == b'\n' {
            if i > seg_start {
                hash.update(&bytes[seg_start..i]);
            }
            seg_start = i + 1;
        }
        i += 1;
    }
    if seg_start < bytes.len() {
        hash.update(&bytes[seg_start..]);
    }
}

/// Hash Cargo's generated records, ignoring only the release version of our
/// unsourced workspace packages. Keep dependency edges, registry versions,
/// checksums and source fields, including those of a registry package named larp.
fn feed_lock(hash: &mut blake3::Hasher, cargo_lock: &str) {
    let normalized = cargo_lock.replace("\r\n", "\n");
    let mut records = normalized.split("\n[[package]]\n");
    feed_bytes(hash, records.next().unwrap_or_default().as_bytes());
    for record in records {
        let local = record.split_once('\n').and_then(|(name, rest)| {
            let package = name.strip_prefix("name = \"")?.strip_suffix('"')?;
            let (version, fields) = rest.split_once('\n').unwrap_or((rest, ""));
            let workspace = package == "larp" || package.starts_with("larp-");
            let sourced = fields.lines().any(|line| {
                line.split_once('=').is_some_and(|(key, _)| key.trim() == "source")
            });
            (workspace && !sourced && version.starts_with("version = \"") && version.ends_with('"'))
                .then_some((name, fields))
        });
        if let Some((name, fields)) = local {
            hash.update(&[1]);
            feed_bytes(hash, name.as_bytes());
            feed_bytes(hash, fields.as_bytes());
        } else {
            hash.update(&[0]);
            feed_bytes(hash, record.as_bytes());
        }
    }
}

fn source_digest_from(
    rustc_version: &str,
    cargo_lock: &str,
    shader_sources: &[&str],
    pipeline_sources: &[(&str, &str)],
) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    feed_bytes(&mut hash, b"larp-warm-manifest-sources-v2");
    feed_bytes(&mut hash, rustc_version.as_bytes());
    feed_lock(&mut hash, cargo_lock);
    hash.update(&(shader_sources.len() as u64).to_le_bytes());
    for src in shader_sources {
        feed_normalized_lf(&mut hash, src.as_bytes());
    }
    hash.update(&(pipeline_sources.len() as u64).to_le_bytes());
    for (path, text) in pipeline_sources {
        feed_bytes(&mut hash, path.as_bytes());
        feed_normalized_lf(&mut hash, text.as_bytes());
    }
    *hash.finalize().as_bytes()
}

fn source_digest() -> &'static [u8; 32] {
    static DIGEST: OnceLock<[u8; 32]> = OnceLock::new();
    DIGEST.get_or_init(|| {
        source_digest_from(
            env!("LARP_RUSTC_VERSION"),
            include_str!("../../../../Cargo.lock"),
            larp_shader::manifest_sources(),
            PIPELINE_SOURCES,
        )
    })
}

/// The loaded module `name`: its path, size and modification time, or that
/// it is not loaded.
fn module(name: &str) -> Vec<u8> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    const ROOM: usize = 32_768;
    let mut out = name.as_bytes().to_vec();
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated name; no reference is taken.
    let handle = unsafe { GetModuleHandleW(wide.as_ptr()) };
    if handle.is_null() {
        out.extend_from_slice(b": not loaded");
        return out;
    }
    let mut path = vec![0u16; ROOM];
    // SAFETY: a module's handle and a buffer of the length given.
    let length = unsafe { GetModuleFileNameW(handle, path.as_mut_ptr(), ROOM as u32) } as usize;
    // The whole buffer: a path cut short.
    let Some(path) = path.get(..length).filter(|p| !p.is_empty() && p.len() < ROOM) else {
        out.extend_from_slice(b": no path");
        return out;
    };
    let path = PathBuf::from(OsString::from_wide(path));
    out.extend_from_slice(b": ");
    out.extend_from_slice(path.as_os_str().as_encoded_bytes());
    match std::fs::metadata(&path) {
        Ok(meta) => {
            out.extend_from_slice(&meta.len().to_le_bytes());
            let time = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            out.extend_from_slice(&time.map_or(0, |t| t.as_nanos()).to_le_bytes());
        }
        Err(e) => out.extend_from_slice(format!(" unreadable {:?}", e.kind()).as_bytes()),
    }
    out
}

/// Whether the variable `key` may change what a pipeline is described as.
fn affects_blobs(key: &OsStr) -> bool {
    let key = key.to_string_lossy().to_ascii_uppercase();
    (key.starts_with("LARP_") || key.starts_with("VKD3D_"))
        && !RUNTIME_ONLY.contains(&key.as_str())
        && !RUNTIME_ONLY_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

/// Blob-affecting variables outside the shared translation digest, sorted
/// by name and value. The translation digest already owns the shader switches.
fn blob_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut env: Vec<_> = vars
        .filter(|(key, _)| {
            affects_blobs(key)
                && !larp_shader::SWITCHES.iter().any(|&name| key.eq_ignore_ascii_case(name))
        })
        .map(|(key, value)| (key.as_encoded_bytes().to_vec(), value.as_encoded_bytes().to_vec()))
        .collect();
    env.sort();
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts() -> Parts {
        Parts {
            dir: b"C:/cache/pipelines/blobs-windows-v1-x".to_vec(),
            sources: [1; 32],
            build_config: "features=;target=x86_64-pc-windows-msvc;profile=release",
            translation: [2; 32],
            diagnostics: false,
            sites_counted: false,
            replacements: [3; 32],
            driver: Some(61664),
            blackwell: false,
            mesh_shaders: false,
            depth_bounds: false,
            is_amd: false,
            samplers: b"title places",
            modules: [b"d3d12.dll: C:/w/d3d12.dll".to_vec(), b"D3D12Core.dll: not loaded".to_vec()],
            env: vec![(b"LARP_X".to_vec(), b"1".to_vec())],
        }
    }

    #[test]
    fn every_part_changes_the_identity() {
        type Flip = fn(&mut Parts);
        let flips: [(&str, Flip); 20] = [
            ("dir", |p| p.dir.push(b'2')),
            ("sources", |p| p.sources[31] ^= 1),
            ("build config", |p| p.build_config = "features=diagnostics;profile=release"),
            ("translation settings", |p| p.translation[0] ^= 1),
            ("diagnostics", |p| p.diagnostics = true),
            ("sites counted", |p| p.sites_counted = true),
            ("replacements", |p| p.replacements[5] ^= 1),
            ("driver version", |p| p.driver = Some(61665)),
            ("driver unknown", |p| p.driver = None),
            ("blackwell", |p| p.blackwell = true),
            ("mesh shaders", |p| p.mesh_shaders = true),
            ("depth bounds", |p| p.depth_bounds = true),
            ("is amd", |p| p.is_amd = true),
            // The static samplers' places: a refused list, or no order kept.
            ("samplers refused", |p| p.samplers = b"this run's places"),
            ("samplers unordered", |p| p.samplers = b"unordered"),
            ("d3d12", |p| p.modules[0].push(b'!')),
            ("d3d12core", |p| p.modules[1] = b"D3D12Core.dll: C:/w/D3D12Core.dll".to_vec()),
            ("env value", |p| p.env[0].1 = b"2".to_vec()),
            ("env added", |p| p.env.push((b"VKD3D_CONFIG".to_vec(), b"fault".to_vec()))),
            // Length prefixes: moving a byte between parts is a change.
            ("env split", |p| p.env[0] = (b"LARP_X1".to_vec(), Vec::new())),
        ];
        let base = parts().identity();
        assert_eq!(base, parts().identity(), "deterministic");
        let mut seen = std::collections::HashSet::from([base]);
        for (name, flip) in flips {
            let mut p = parts();
            flip(&mut p);
            assert!(seen.insert(p.identity()), "{name} did not change the identity");
        }
    }

    #[test]
    fn the_environment_leaves_out_runtime_knobs() {
        let vars = [
            "LARP_PRELOAD", "LARP_PRELOAD_FLUSH_S", "LARP_KEEP_GRAPHICS_PIPELINES", "LARP_KEEP_DRAWN_PIPELINES",
            "LARP_KEEP_WORLD_LOAD", "LARP_QUAD_PREWARM", "LARP_QUAD_VARIANT_WAIT", "LARP_PIPELINE_BLOBS_MEMORY_MB",
            "LARP_PIPELINE_WAIT_MS", "LARP_PIPELINE_HOLD_PRIORITY", "LARP_WORKER_STACK_MB", "LARP_LOG",
            "LARP_LOG_FILE", "LARP_CARD_TIMES", "LARP_WARM_MANIFEST", "larp_log", "PATH", "LARPX",
            "LARP_SHADER_REPLACE", "VKD3D_CONFIG", "LARP_PRELOADX", "Larp_Pipeline_Blobs",
        ];
        let env = blob_env(vars.iter().rev().map(|k| (OsString::from(k), OsString::from("v"))));
        let names: Vec<&[u8]> = env.iter().map(|(k, _)| k.as_slice()).collect();
        assert_eq!(names, [&b"LARP_PRELOADX"[..], b"LARP_SHADER_REPLACE", b"Larp_Pipeline_Blobs", b"VKD3D_CONFIG"]);
    }

    /// No runtime knob, by name or prefix, leaves out of the identity a
    /// variable a blob's name follows from: the translator's switches, the
    /// shader replacements, pipeline-affecting overrides, or the blobs' own switch.
    #[test]
    fn runtime_knobs_never_name_a_description_input() {
        let inputs = larp_shader::SWITCHES.iter().copied().chain([
            "LARP_SHADER_REPLACE",
            "LARP_NVIDIA_SHADOW_REPLACE",
            "LARP_BLACKWELL_OD",
            "LARP_PIPELINE_BLOBS",
            "LARP_PIPELINE_CACHE_DIR",
            "LARP_AMD_GLASS_PREPASS",
            "LARP_LEAVE_OUT",
            "LARP_SKIP_PIPELINES",
            "LARP_SHADER_SAVE",
            "LARP_D3D12_DEBUG",
            "LARP_D3D12_GBV",
            "LARP_D3D12_DRED",
            "LARP_PIX",
            "LARP_WARP",
            "LARP_VIEW_LIMIT",
            "LARP_VIEW_HEAP_SIZE",
            "LARP_HOST_MAX_WAVE",
            "LARP_HOST_NATIVE_F16",
        ]);
        for input in inputs {
            assert!(affects_blobs(OsStr::new(input)), "{input} is left out of the identity");
            assert!(!RUNTIME_ONLY.contains(&input), "{input} is listed as runtime-only");
        }
        for knob in RUNTIME_ONLY {
            assert!(!affects_blobs(OsStr::new(knob)), "{knob}");
        }
    }

    #[test]
    fn toggling_runtime_only_vars_preserves_warm_manifest_identity() {
        let with_env = |pairs: &[(&str, &str)]| {
            let mut p = parts();
            p.env = blob_env(
                pairs
                    .iter()
                    .map(|(k, v)| (OsString::from(k), OsString::from(v))),
            );
            p.identity()
        };

        let baseline = with_env(&[]);

        // Toggling launcher / Pack 21.1 strictly runtime-only switches must NOT change the identity.
        let runtime_toggles = [
            ("LARP_COMMITTED_RT_PLACED_TEST", "0"),
            ("LARP_COMMITTED_RT_PLACED_TEST", "1"),
            ("LARP_CULL_FIRST", "0"),
            ("LARP_CULL_FIRST", "1"),
            ("LARP_CONTROLS", "pad"),
            ("LARP_CONTROLS", "mnk"),
            ("LARP_DEFER_LISTS", "0"),
            ("LARP_DEFER_LISTS", "auto"),
            ("LARP_LATEWARP_PATH", "C:\\dlss"),
            ("LARP_FRAME_WARP", "0"),
            ("LARP_FRAME_WARP", "1"),
            ("LARP_FRAME_WARP_WITH_FG", "1"),
            ("LARP_FRAME_WARP_MAX_DEG", "1.9"),
            ("LARP_RESIDENCY_REPROMOTE", "0"),
            ("LARP_RESIDENCY_REPROMOTE", "1"),
            ("LARP_BYTE_VIEWS", "0"),
            ("LARP_BYTE_VIEWS", "1"),
            ("LARP_PAGER_BACKOFF", "0"),
            ("LARP_HOST_RAM_FLOOR_MB", "1024"),
            ("LARP_TEXHEAP_FAST", "0"),
            ("LARP_RR", "1"),
            ("LARP_RR_PRESET", "D"),
            ("LARP_MESH_WARM", "0"),
            ("LARP_DS_TRIGGERS", "off"),
            ("LARP_PANEL_CORNER", "top-right"),
            ("LARP_CATALOG_MMAP", "0"),
            ("LARP_CATALOG_MMAP", "1"),
            ("LARP_ALIAS_TILED", "0"),
            ("LARP_ALIAS_TILED", "1"),
            ("LARP_INFLATE_CACHE_MB", "0"),
            ("LARP_INFLATE_CACHE_MB", "256"),
            ("LARP_FSR_PROXY", "0"),
            ("LARP_FSR_PROXY", "1"),
            ("LARP_FSR_PROXY_UI", "0"),
            ("LARP_FSR_PROXY_UI", "1"),
            ("LARP_SMOOTH_STEERING", "0"),
            ("LARP_SMOOTH_STEERING", "1"),
            ("LARP_PATCH_WAITS", "0"),
            ("LARP_PATCH_WAITS", "1"),
            ("LARP_CRASH_DUMP", "0"),
            ("LARP_CRASH_DUMP", "1"),
            ("LARP_RECORD_SET_GUARD", "0"),
            ("LARP_RECORD_SET_GUARD", "1"),
        ];
        for (key, value) in runtime_toggles {
            assert_eq!(
                with_env(&[(key, value)]),
                baseline,
                "toggling runtime-only {key}={value} must not invalidate warm-manifest identity"
            );
        }
        assert_eq!(
            with_env(&runtime_toggles),
            baseline,
            "combining runtime-only toggles must not invalidate warm-manifest identity"
        );

        // Non-translator PSO-affecting switches MUST still invalidate the warm-manifest identity via `blob_env`.
        // (Translator switches in `larp_shader::SWITCHES` are owned by `shader_cache::settings_digest()`.)
        for (key, value) in [
            ("LARP_AMD_GLASS_PREPASS", "1"),
            ("LARP_BLACKWELL_OD", "0"),
            ("LARP_NVIDIA_SHADOW_REPLACE", "od"),
            ("LARP_SHADER_REPLACE", "0"),
        ] {
            assert_ne!(
                with_env(&[(key, value)]),
                baseline,
                "toggling shader/PSO-affecting {key}={value} must invalidate warm-manifest identity"
            );
        }
    }

    fn name(n: u8) -> [u8; 16] {
        [n; 16]
    }

    #[test]
    fn the_file_round_trips_and_reads_safely() {
        let identity = [7u8; IDENTITY];
        let entries = vec![(name(1), name(2)), (name(3), name(4)), (name(5), name(6))];
        let bytes = encode(&identity, entries.clone());
        assert_eq!(bytes.len(), HEADER + 3 * RECORD);
        let expected: Entries = entries.iter().copied().collect();
        assert_eq!(decode(&bytes, &identity), Some(expected.clone()));
        // Sorted: one content is one file.
        assert_eq!(bytes, encode(&identity, entries.iter().rev().copied().collect()));

        // A torn last record is left out.
        let mut torn = bytes.clone();
        torn.extend_from_slice(&[9; RECORD - 1]);
        assert_eq!(decode(&torn, &identity), Some(expected.clone()));

        // Another build's, another format's, or no manifest at all.
        assert_eq!(decode(&bytes, &[8u8; IDENTITY]), None);
        let mut magic = bytes.clone();
        magic[0] ^= 1;
        assert_eq!(decode(&magic, &identity), None);
        assert_eq!(decode(&bytes[..HEADER - 1], &identity), None);
        assert_eq!(decode(&bytes[..HEADER], &identity), Some(Entries::new()));

        // Of two records of one key, the later wins.
        let mut twice = bytes.clone();
        twice.extend_from_slice(&name(3));
        twice.extend_from_slice(&name(9));
        assert_eq!(decode(&twice, &identity).unwrap().get(&name(3)), Some(&name(9)));

        // Written whole and read back.
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("larp-manifest-test-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        write_whole(&path, &bytes).unwrap();
        write_whole(&path, &twice).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), twice);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_32_hex_digit_keys_and_names_are_kept() {
        let key = "0123456789abcdef0123456789abcdef";
        let name = "fedcba9876543210fedcba9876543210";
        assert_eq!(hex16(key).map(|b| to_hex(&b)).as_deref(), Some(key));
        let mut entries = Entries::new();
        assert!(note_into(&mut entries, key, name));
        assert!(!note_into(&mut entries, key, name), "the same entry is no change");
        for bad in [
            "",
            "abc",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdeg",
            "0123456789abcdef0123456789abcdé",
        ] {
            assert_eq!(hex16(bad), None, "{bad:?}");
            assert!(!note_into(&mut entries, bad, name));
            assert!(!note_into(&mut entries, key, bad));
        }
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.get(&hex16(key).unwrap()).map(to_hex).as_deref(), Some(name));
    }

    /// A name with this run's own static sampler places (`super::samplers`)
    /// is never kept: the next run would find this run's blob on disk under
    /// it and pass over a pipeline whose name by then is another.
    #[test]
    fn a_name_of_this_runs_own_is_never_kept_and_drops_the_entry() {
        let key = "0123456789abcdef0123456789abcdef";
        let name = "fedcba9876543210fedcba9876543210";
        let later = "00112233445566778899aabbccddeeff";
        let mut entries = Entries::new();
        assert!(!described_into(&mut entries, key, Some(name), true), "nothing to drop");
        assert!(entries.is_empty());
        assert!(described_into(&mut entries, key, Some(name), false));
        assert!(!described_into(&mut entries, key, None, false), "no name leaves the entry");
        assert_eq!(entries.get(&hex16(key).unwrap()).map(to_hex).as_deref(), Some(name));
        // Described again under this run's own name: the older entry goes.
        assert!(described_into(&mut entries, key, Some(later), true));
        assert!(entries.is_empty());
        assert!(!described_into(&mut entries, key, None, true));
        assert!(!described_into(&mut entries, "not a key", Some(name), true));
    }

    #[test]
    fn the_decision_passes_over_only_a_listed_blob_only_pipeline_on_disk() {
        for mode in [Mode::Off, Mode::On, Mode::Verify] {
            for warming in [false, true] {
                for listed in [false, true] {
                    for on_disk in [false, true] {
                        let expected = match (mode, warming && listed && on_disk) {
                            (Mode::On, true) => Warm::Skip,
                            (Mode::Verify, true) => Warm::Verify,
                            _ => Warm::Normal,
                        };
                        assert_eq!(
                            warm_decision(mode, warming, listed, on_disk),
                            expected,
                            "{mode:?} warming={warming} listed={listed} on_disk={on_disk}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_switch_reads_off_verify_and_on() {
        let mode = |value: Option<&str>| parse_mode(value.map(OsStr::new));
        for off in ["0", "off", "OFF", " false ", "no", "No", "0\r"] {
            assert_eq!(mode(Some(off)), Mode::Off, "{off:?}");
        }
        assert_eq!(mode(Some("verify")), Mode::Verify);
        assert_eq!(mode(Some(" Verify")), Mode::Verify);
        for on in [None, Some("1"), Some(""), Some(" "), Some("on"), Some("TRUE"), Some("yes")] {
            assert_eq!(mode(on), Mode::On, "{on:?}");
        }
        // Not one of the words: warned of, and on.
        assert_eq!(mode(Some("1")), Mode::On);
        for bogus in ["2", "disabled", "verify-all", "\"0\""] {
            assert_eq!(mode(Some(bogus)), Mode::On, "{bogus:?}");
        }
    }

    #[test]
    fn source_digest_is_deterministic_and_non_zero() {
        let a = *source_digest();
        let b = *source_digest();
        assert_eq!(a, b);
        assert_ne!(a, [0; 32]);
    }

    #[test]
    fn source_digest_normalizes_crlf_to_lf() {
        let mut h_lf = blake3::Hasher::new();
        let mut h_crlf = blake3::Hasher::new();
        feed_normalized_lf(&mut h_lf, b"fn f() {\n    let x = 1;\n}\n");
        feed_normalized_lf(&mut h_crlf, b"fn f() {\r\n    let x = 1;\r\n}\r\n");
        assert_eq!(h_lf.finalize().as_bytes(), h_crlf.finalize().as_bytes());
    }

    #[test]
    fn build_config_changes_the_identity() {
        // Same sources, `Cargo.lock` and `rustc`, built another way: no file of
        // one build is read by the other.
        let configs = [
            "features=;target=x86_64-pc-windows-msvc;profile=release;opt-level=3;target-features=;rustflags=0",
            "features=diagnostics;target=x86_64-pc-windows-msvc;profile=release;opt-level=3;target-features=;rustflags=0",
            "features=;target=x86_64-unknown-linux-gnu;profile=release;opt-level=3;target-features=;rustflags=0",
            "features=;target=x86_64-pc-windows-msvc;profile=debug;opt-level=0;target-features=;rustflags=0",
            "features=;target=x86_64-pc-windows-msvc;profile=release;opt-level=3;target-features=avx2;rustflags=0",
            "features=;target=x86_64-pc-windows-msvc;profile=release;opt-level=3;target-features=;rustflags=1",
        ];
        let mut seen = std::collections::HashSet::new();
        for config in configs {
            let mut p = parts();
            p.build_config = config;
            assert!(seen.insert(p.identity()), "{config} shares an identity");
        }
        // This build's own configuration names each input.
        let own = env!("LARP_BUILD_CONFIG");
        for key in ["features=", ";target=", ";profile=", ";opt-level=", ";target-features=", ";rustflags="] {
            assert!(own.contains(key), "`LARP_BUILD_CONFIG` lacks {key}: {own}");
        }
        assert!(!own.contains(";target=;"), "`LARP_BUILD_CONFIG` has no target: {own}");
        assert_eq!(
            own.contains("diagnostics"),
            cfg!(feature = "diagnostics"),
            "`LARP_BUILD_CONFIG` features follow the build's: {own}"
        );
    }

    #[test]
    fn rustc_version_is_captured() {
        let ver = env!("LARP_RUSTC_VERSION");
        assert!(!ver.is_empty());
        assert_ne!(ver, "unknown");
    }

    const KEY_PROBE: &str = "TEST_LARP_TRANSLATION_KEY_PROBE";
    const KEY_PROBE_WAVE: &str = "TEST_LARP_TRANSLATION_KEY_WAVE";

    #[test]
    #[ignore = "started by translation_keys_switch_and_host_matrix in a fresh process"]
    fn translation_key_probe() {
        let Some(path) = std::env::var_os(KEY_PROBE) else { return };
        let lanes = std::env::var(KEY_PROBE_WAVE).unwrap().parse().unwrap();
        // Run the once-per-process probes first so `set_host_max_wave(lanes)`
        // below is not overwritten by device init inside `with_current_settings`.
        crate::descriptor::host::probe_view_limit();
        crate::maxmin::probe();
        larp_shader::emit::set_host_max_wave(lanes);
        let mut current = parts();
        current.sources = *source_digest();
        current.build_config = env!("LARP_BUILD_CONFIG");
        current.translation = translation_settings();
        current.env = blob_env(std::env::vars_os());
        let keys = [current.identity(), crate::shader_cache::tests::live_key()];
        std::fs::write(path, keys.concat()).unwrap();
    }

    #[test]
    fn translation_keys_switch_and_host_matrix() {
        let path = std::env::temp_dir().join(format!("larp-key-matrix-{}", std::process::id()));
        let probe = |switch: Option<(&str, &str)>, lanes: &str| {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "pipeline::manifest::tests::translation_key_probe", "--ignored"])
                .env(KEY_PROBE, &path)
                .env(KEY_PROBE_WAVE, lanes);
            for name in larp_shader::SWITCHES {
                cmd.env_remove(name);
            }
            if let Some((name, value)) = switch {
                cmd.env(name, value);
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{:?}: {}", switch, String::from_utf8_lossy(&output.stdout));
            let bytes = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let [manifest, shader]: [[u8; 32]; 2] = [bytes[..32].try_into().unwrap(), bytes[32..].try_into().unwrap()];
            (manifest, shader)
        };
        let (manifest, shader) = probe(None, "64");
        let recorded = encode(&manifest, vec![(name(1), name(2))]);
        let check = |label, (candidate_manifest, candidate_shader), reuse| {
            assert_eq!(decode(&recorded, &candidate_manifest).is_some(), reuse, "{label}");
            assert_eq!(candidate_shader == shader, reuse, "{label}");
            crate::shader_cache::tests::assert_key_reuse(&shader, &candidate_shader, reuse);
        };
        check("host wave capability", probe(None, "32"), false);
        for (key, value, changes) in [
            ("LARP_SHADER_OPT", "0", true),
            ("LARP_MESH_EDGE_FLAGS", "1", true),
            ("LARP_MESH_EDGE_FLAGS", "0", false),
            ("LARP_SHADER_LOOP_LIMIT", "16", larp_shader::emit::sites::counted()),
            ("LARP_LOOP_REPORT", "1", larp_shader::emit::sites::counted()),
            ("LARP_LOOP_REPORT", "0", false),
        ] {
            check(key, probe(Some((key, value)), "64"), !changes);
        }
        assert_eq!(
            probe(Some(("LARP_MESH_EDGE_FLAGS", "1 ")), "64"),
            probe(Some(("LARP_MESH_EDGE_FLAGS", "1")), "64"),
            "cmd padding must leave both identities unchanged",
        );
    }

    #[test]
    fn translation_keys_invalidate_after_a_shader_source_edit() {
        let core = larp_shader::sources();
        let sources = larp_shader::manifest_sources();
        let original = core.iter().find(|source| sources.contains(source)).unwrap();
        let edited = format!("{original}\n// changed shader source");
        let replace = |inputs: &[&'static str]| {
            inputs.iter().map(|&s| if s == *original { &edited } else { s }).collect::<Vec<_>>()
        };
        let shader = crate::shader_cache::tests::key_for_sources(core);
        let edited_shader = crate::shader_cache::tests::key_for_sources(&replace(core));
        let mut manifest = parts();
        manifest.sources = *source_digest();
        let recorded = encode(&manifest.identity(), vec![(name(1), name(2))]);
        manifest.sources = source_digest_from(
            env!("LARP_RUSTC_VERSION"),
            include_str!("../../../../Cargo.lock"),
            &replace(sources),
            PIPELINE_SOURCES,
        );
        assert!(decode(&recorded, &manifest.identity()).is_none());
        crate::shader_cache::tests::assert_key_reuse(&shader, &edited_shader, false);
    }

    #[test]
    fn translation_keys_do_not_repeat_raw_shader_switches() {
        for &name in larp_shader::SWITCHES {
            for key in [name.to_owned(), name.to_ascii_lowercase()] {
                assert!(blob_env([(key.into(), "1".into())].into_iter()).is_empty(), "{name}");
            }
            let unrelated = format!("{name}_OTHER");
            assert_eq!(blob_env([(unrelated.into(), "1".into())].into_iter()).len(), 1);
        }
    }

    #[test]
    fn translation_keys_keep_the_manifest_after_a_workspace_version_bump() {
        let old_lock = "version = 4\n\n[[package]]\nname = \"larp-gpu\"\nversion = \"0.1.0\"\n";
        let new_lock = old_lock.replace("0.1.0", "0.1.1");
        let make_parts = |lock: &str| {
            let mut identity = parts();
            identity.sources = source_digest_from("rustc", lock, &[], &[]);
            identity
        };
        let old = make_parts(old_lock);
        let new = make_parts(&new_lock);
        let stored = encode(&old.identity(), vec![(name(1), name(2))]);
        assert_eq!(decode(&stored, &new.identity()).and_then(|entries| entries.get(&name(1)).copied()), Some(name(2)));
        assert_eq!(make_parts(&new_lock.replace('\n', "\r\n")).identity(), old.identity());

        let registry = format!("{old_lock}source = \"registry+https://example.invalid\"\n");
        let registry_upgrade = registry.replace("0.1.0", "0.1.1");
        assert_ne!(make_parts(&registry).identity(), make_parts(&registry_upgrade).identity());
    }

    #[test]
    fn source_digest_boundary_preserves_unrelated_rebuilds_and_invalidates_included_inputs() {
        // (a) `source_digest()` hashes the exact live build inputs through `source_digest_from`.
        let live_digest = source_digest_from(
            env!("LARP_RUSTC_VERSION"),
            include_str!("../../../../Cargo.lock"),
            larp_shader::manifest_sources(),
            PIPELINE_SOURCES,
        );
        assert_eq!(live_digest, *source_digest());

        // `PIPELINE_SOURCES` only tracks `larp-gpu` modules, never `larp-hle` or other crates.
        for &(path, _) in PIPELINE_SOURCES {
            assert!(!path.contains("larp-hle"), "unexpected non-gpu path: {path}");
            assert!(!path.starts_with("../"), "unexpected out-of-crate path: {path}");
            assert!(path.ends_with(".rs"), "expected rust source path: {path}");
        }

        // (b) An unrelated rebuild (e.g. an HLE/audio/input-only change) leaves all
        // included digest inputs untouched, keeping `Parts::identity()` and the manifest.
        let rustc_version = "rustc 1.85.0 (000000000 2025-01-01)";
        let cargo_lock = "version = 4\n[[package]]\nname = \"larp-gpu\"\nversion = \"0.1.0\"\n";
        let shader_sources = ["fn emit_a() {}\n", "fn emit_b() {}\n"];
        let pipeline_sources = [
            ("pipeline/host.rs", "fn host() {}\n"),
            ("pipeline/make.rs", "fn make() {}\n"),
        ];

        let base_digest = source_digest_from(
            rustc_version,
            cargo_lock,
            &shader_sources,
            &pipeline_sources,
        );
        let mut base = parts();
        base.sources = base_digest;
        let bytes = encode(&base.identity(), vec![(name(1), name(2)), (name(3), name(4))]);

        let rebuilt_digest = source_digest_from(
            rustc_version,
            cargo_lock,
            &shader_sources,
            &pipeline_sources,
        );
        assert_eq!(rebuilt_digest, base_digest);
        let mut rebuilt = base.clone();
        rebuilt.sources = rebuilt_digest;
        assert_eq!(rebuilt.identity(), base.identity());
        let decoded = decode(&bytes, &rebuilt.identity())
            .expect("unrelated rebuild invalidated the warm manifest");
        assert_eq!(decoded.get(&name(1)), Some(&name(2)));
        assert_eq!(decoded.get(&name(3)), Some(&name(4)));

        // (c) Mutating any included input changes both the digest and `Parts::identity()`
        // and invalidates the encoded warm manifest.
        let cases: [(&str, [u8; 32]); 9] = [
            (
                "rustc_version",
                source_digest_from(
                    "rustc 1.86.0 (111111111 2025-02-01)",
                    cargo_lock,
                    &shader_sources,
                    &pipeline_sources,
                ),
            ),
            (
                "cargo_lock",
                source_digest_from(
                    rustc_version,
                    "version = 4\n[[package]]\nname = \"larp-gpu\"\nversion = \"0.1.0\"\ndependencies = [\n \"blake3\",\n]\n",
                    &shader_sources,
                    &pipeline_sources,
                ),
            ),
            (
                "shader_sources content",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &["fn emit_a() { let _ = 1; }\n", "fn emit_b() {}\n"],
                    &pipeline_sources,
                ),
            ),
            (
                "shader_sources added",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &["fn emit_a() {}\n", "fn emit_b() {}\n", "fn emit_c() {}\n"],
                    &pipeline_sources,
                ),
            ),
            (
                "shader_sources removed",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &["fn emit_a() {}\n"],
                    &pipeline_sources,
                ),
            ),
            (
                "pipeline_sources path",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &shader_sources,
                    &[
                        ("pipeline/host_alt.rs", "fn host() {}\n"),
                        ("pipeline/make.rs", "fn make() {}\n"),
                    ],
                ),
            ),
            (
                "pipeline_sources content",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &shader_sources,
                    &[
                        ("pipeline/host.rs", "fn host() {}\n"),
                        ("pipeline/make.rs", "fn make() { let _ = 1; }\n"),
                    ],
                ),
            ),
            (
                "pipeline_sources added",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &shader_sources,
                    &[
                        ("pipeline/host.rs", "fn host() {}\n"),
                        ("pipeline/make.rs", "fn make() {}\n"),
                        ("pipeline/extra.rs", "fn extra() {}\n"),
                    ],
                ),
            ),
            (
                "pipeline_sources removed",
                source_digest_from(
                    rustc_version,
                    cargo_lock,
                    &shader_sources,
                    &[("pipeline/host.rs", "fn host() {}\n")],
                ),
            ),
        ];

        let mut seen_digests = std::collections::HashSet::from([base_digest]);
        let mut seen_identities = std::collections::HashSet::from([base.identity()]);
        for (label, changed_digest) in cases {
            assert_ne!(changed_digest, base_digest, "{label} did not change source_digest_from");
            assert!(seen_digests.insert(changed_digest), "{label} collided on source_digest_from");
            let mut changed = base.clone();
            changed.sources = changed_digest;
            let changed_identity = changed.identity();
            assert_ne!(changed_identity, base.identity(), "{label} did not change identity");
            assert!(seen_identities.insert(changed_identity), "{label} collided on identity");
            assert!(
                decode(&bytes, &changed_identity).is_none(),
                "{label} failed to invalidate the warm manifest"
            );
        }
    }

    #[test]
    fn thin_list_runtime_knobs_are_excluded_from_manifest_identity() {
        for var in [
            "LARP_DEFER_LISTS",
            "LARP_THIN_THREADS",
            "LARP_THIN_PRIORITY",
            "LARP_THIN_CORES",
            "LARP_THIN_LARGEST_FIRST",
            "LARP_THIN_EARLY_PRIORITY",
            "LARP_THIN_TRACE_MS",
            "LARP_ASYNC_COMPUTE",
            "LARP_ASYNC_DEP_SCHED",
            "LARP_BARRIER_MERGE",
            "LARP_TRANSITION_RUNS",
            "LARP_RECORD_ORDER",
            "LARP_GI_ULTRA_FIX",
            "LARP_HAIR_TILE_SHADOWS",
            "LARP_BCPACK_BC7",
            "LARP_ANISOTROPY",
            "LARP_MIP_BIAS",
            "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
        ] {
            assert!(
                RUNTIME_ONLY.contains(&var),
                "{var} must be registered in RUNTIME_ONLY"
            );
        }
    }
}
