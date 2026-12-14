//! What a hardware monitor shows beside the frame rate, for the performance panel at its medium
//! size: the processor's load (all of it, its busiest logical processor, the game's share) and
//! clock, and the graphics card's load, clock, memory clock, temperature, fan and power draw.
//!
//! Read twice a second on a thread of its own, and only while the panel shows at that size, from
//! the system alone, with no vendor library (and disabled under Wine):
//! - the performance counters (`pdh.dll`), named in English so that they are found whatever the
//!   system's language: the logical processors' load, the processor's clock, and the load of each
//!   engine of the card by process, summed by engine (the card's load is its busiest engine's, as
//!   the Task Manager counts it);
//! - the graphics kernel's figures of the adapter and of its first engine
//!   (`D3DKMTQueryAdapterInfo`, resolved dynamically from `gdi32.dll`): clocks, temperature, fan,
//!   power. The driver fills what it has; a figure it leaves at zero is not shown (the fan's is,
//!   at zero, where the driver gives the fan's top speed: a fan that stops at low load);
//! - the game's processor time (`GetProcessTimes`).
//!
//! The panel takes the latest reading without waiting for the thread ([`latest`]). Hidden, or at
//! the small size, the thread releases its PDH and WDDM handles and sleeps with zero work on the
//! present path.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One reading. A figure the system did not give is `None`.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Reading {
    /// The load of all the logical processors, in percent.
    pub cpu: Option<f32>,
    /// The busiest logical processor's load, in percent.
    pub cpu_core: Option<f32>,
    /// The game's share of all the logical processors, in percent.
    pub cpu_game: Option<f32>,
    /// The processor's clock, in MHz.
    pub cpu_mhz: Option<f32>,
    /// The card's load (its busiest engine, every process), in percent.
    pub gpu: Option<f32>,
    /// The card's first engine's clock, in MHz.
    pub gpu_mhz: Option<f32>,
    /// The card's memory clock, in MHz.
    pub vram_mhz: Option<f32>,
    /// The card's temperature, in degrees Celsius.
    pub gpu_celsius: Option<f32>,
    /// Whether the temperature is at or above the card's warning point.
    pub gpu_hot: bool,
    /// The card's fan, in turns a minute.
    pub fan_rpm: Option<u32>,
    /// The card's power draw as a share of its limit, in percent.
    pub power: Option<f32>,
}

/// The processor's and the card's names, short (`i5-13600KF`, `RTX 5070`), for the panel's
/// hardware line: the processor's from the registry (`ProcessorNameString` of the first
/// processor), the card's from its driver. Asked once; empty under Wine.
pub(super) fn hardware() -> (String, String) {
    if crate::host::on_wine() {
        return (String::new(), String::new());
    }
    static NAMES: OnceLock<(String, String)> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let gpu = crate::host::host_if_initialized()
                .and_then(|h| h.adapter_name())
                .map(|n| short_gpu(&n))
                .unwrap_or_default();
            (cpu_name().map(|n| short_cpu(&n)).unwrap_or_default(), gpu)
        })
        .clone()
}

fn cpu_name() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (key, value) = (wide(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"), wide("ProcessorNameString"));
    let mut buf = [0u16; 128];
    let mut size = size_of_val(&buf) as u32;
    // SAFETY: terminated names, a buffer of `size` bytes.
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    } == 0;
    ok.then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]))
}

/// Words a processor's or a card's name carries that the panel leaves out.
fn without(name: &str, words: &[&str]) -> String {
    let mut s = name.replace("(R)", "").replace("(TM)", "").replace("(tm)", "").replace("(r)", "");
    if let Some(at) = s.find(" @ ") {
        s.truncate(at);
    }
    let kept: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !words.iter().any(|x| x.eq_ignore_ascii_case(w)))
        .filter(|w| !(w.ends_with("-Core") || w.ends_with("th") && w[..w.len() - 2].parse::<u32>().is_ok()))
        .collect();
    kept.join(" ")
}

fn short_cpu(name: &str) -> String {
    let s = without(name, &["Intel", "AMD", "Core", "Gen", "CPU", "Processor", "with", "Radeon", "Graphics"]);
    if s.is_empty() { name.trim().to_owned() } else { s }
}

fn short_gpu(name: &str) -> String {
    let s = without(name, &["AMD", "NVIDIA", "GeForce", "Radeon", "Intel", "GPU", "Graphics"]);
    if s.is_empty() { name.trim().to_owned() } else { s }
}

/// How often a reading is made while the panel shows at the medium size.
const EVERY: Duration = Duration::from_millis(500);
/// How often the counters are made anew, so that the card's engines of processes started since
/// are counted.
const COUNTERS_FOR: Duration = Duration::from_secs(20);

static LATEST: Mutex<Option<Reading>> = Mutex::new(None);

/// Whether the background sampler should hold handles and collect readings.
fn should_sample(size: super::perf::Size, on_wine: bool) -> bool {
    !on_wine && size == super::perf::Size::Medium
}

/// The latest reading, if there is one; starts the reading thread the first time.
/// Returns `None` under Wine without starting any background thread.
pub(super) fn latest() -> Option<Reading> {
    if crate::host::on_wine() {
        return None;
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("larp-sensors".into()).spawn(run);
    });
    LATEST.try_lock().ok().and_then(|r| *r)
}

/// Lifecycle state for the sensor thread: acquires handles lazily when active and
/// releases them immediately when the extended panel closes or switches to compact mode.
struct SamplerState<C, D> {
    active: bool,
    counters: Option<(C, Instant)>,
    card: Option<D>,
    card_tried: bool,
}

impl<C, D> Default for SamplerState<C, D> {
    fn default() -> Self {
        Self { active: false, counters: None, card: None, card_tried: false }
    }
}

impl<C, D> SamplerState<C, D> {
    /// Transitions to idle, releasing any held handles. Returns `true` if previously active.
    fn deactivate(&mut self) -> bool {
        if !self.active {
            return false;
        }
        self.active = false;
        self.counters = None;
        self.card = None;
        self.card_tried = false;
        true
    }

    /// Runs one tick of the sampler state machine.
    fn tick(
        &mut self,
        want: bool,
        now: Instant,
        mut open_card: impl FnMut() -> Option<D>,
        mut open_counters: impl FnMut() -> Option<C>,
        mut sample: impl FnMut(Option<&C>, Option<&D>) -> Reading,
    ) -> Option<Option<Reading>> {
        if !want {
            return self.deactivate().then_some(None);
        }
        self.active = true;
        if !self.card_tried {
            if let Some(c) = open_card() {
                self.card = Some(c);
                self.card_tried = true;
            } else if crate::host::host_if_initialized().is_some() {
                self.card_tried = true;
            }
        }
        let reading = sample(self.counters.as_ref().map(|(c, _)| c), self.card.as_ref());
        if self.counters.as_ref().is_none_or(|(_, made)| now.saturating_duration_since(*made) >= COUNTERS_FOR) {
            // A new set, read once now so that its rates have a start; it is read from the next
            // reading on, the old one until then.
            self.counters = open_counters().map(|c| (c, now));
        }
        Some(Some(reading))
    }
}

fn run() {
    let mut state: SamplerState<Counters, Card> = SamplerState::default();
    let mut game = GameTimes::default();
    loop {
        std::thread::sleep(EVERY);
        let want = should_sample(super::perf::size(), crate::host::on_wine());
        let update = state.tick(
            want,
            Instant::now(),
            || crate::host::host_if_initialized().and_then(|h| h.adapter_luid()).and_then(Card::open),
            Counters::new,
            |counters, card| {
                let luid = card.map(|c| c.luid);
                let mut reading = Reading::default();
                if let Some(c) = counters {
                    c.read(luid, &mut reading);
                }
                reading.cpu_game = game.share();
                if let Some(card) = card {
                    card.read(&mut reading);
                }
                reading
            },
        );
        if let Some(next) = update {
            if next.is_none() {
                game = GameTimes::default();
            }
            *LATEST.lock().unwrap_or_else(|e| e.into_inner()) = next;
        }
    }
}

/// The game's processor time between readings, as a share of every logical processor's.
#[derive(Default)]
struct GameTimes {
    last: Option<(Instant, u64)>,
}

impl GameTimes {
    fn share(&mut self) -> Option<f32> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{
            ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, GetProcessTimes,
        };
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        // SAFETY: our own process; four writable FILETIMEs.
        let ok = unsafe {
            GetProcessTimes(GetCurrentProcess(), &mut t[0], &mut t[1], &mut t[2], &mut t[3]) != 0
        };
        if !ok {
            return None;
        }
        let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        // Kernel and user time, in 100 ns ticks.
        let busy = ticks(t[2]) + ticks(t[3]);
        let now = Instant::now();
        let last = self.last.replace((now, busy));
        // SAFETY: a plain query.
        let processors = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
        let (then, before) = last?;
        let wall = now.duration_since(then).as_nanos() as f64 / 100.0;
        (wall > 0.0).then(|| {
            (busy.saturating_sub(before) as f64 / (wall * f64::from(processors)) * 100.0).clamp(0.0, 100.0) as f32
        })
    }
}

/// `PDH_FMT_NOCAP100`: a percentage may go over 100 (the clock's share above its nominal, an
/// engine's load summed over processes).
const NOCAP100: u32 = 0x8000;

/// The performance counters of a reading.
struct Counters {
    query: windows_sys::Win32::System::Performance::PDH_HQUERY,
    /// Each logical processor's load, and `_Total`.
    processors: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
    /// The processor's clock as a share of its nominal clock, and the nominal clock (MHz).
    performance: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
    nominal: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
    /// Each engine of each card, by process.
    engines: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
}

// SAFETY: the handles are only used by the reading thread, one call at a time.
unsafe impl Send for Counters {}

impl Counters {
    fn new() -> Option<Counters> {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW};
        let mut query = std::ptr::null_mut();
        // SAFETY: a query of our own on this machine.
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: &str| {
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let mut counter = std::ptr::null_mut();
            // SAFETY: an open query, a terminated path.
            (unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &mut counter) } == 0).then_some(counter)
        };
        let null = std::ptr::null_mut;
        let counters = Counters {
            query,
            processors: add(r"\Processor(*)\% Processor Time").unwrap_or_else(null),
            performance: add(r"\Processor Information(_Total)\% Processor Performance").unwrap_or_else(null),
            nominal: add(r"\Processor Information(_Total)\Processor Frequency").unwrap_or_else(null),
            engines: add(r"\GPU Engine(*)\Utilization Percentage").unwrap_or_else(null),
        };
        // SAFETY: an open query; the first collection is the rates' start.
        unsafe { PdhCollectQueryData(query) };
        Some(counters)
    }

    fn read(&self, luid: Option<(u32, i32)>, reading: &mut Reading) {
        use windows_sys::Win32::System::Performance::PdhCollectQueryData;
        // SAFETY: an open query.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return;
        }
        let processors = array(self.processors);
        reading.cpu = processors.iter().find(|(n, _)| n == "_Total").map(|p| p.1 as f32);
        reading.cpu_core = processors
            .iter()
            .filter(|(n, _)| n != "_Total")
            .map(|p| p.1 as f32)
            .fold(None, |m: Option<f32>, v| Some(m.map_or(v, |m| m.max(v))));
        if let (Some(share), Some(mhz)) = (value(self.performance), value(self.nominal)) {
            reading.cpu_mhz = (mhz > 0.0).then(|| (share * mhz / 100.0) as f32);
        }
        reading.gpu = card_load(&array(self.engines), luid).map(|v| v.min(100.0) as f32);
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        // SAFETY: our open query, closed once; its counters go with it.
        unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query) };
    }
}

/// A counter's one value, as a double.
fn value(counter: windows_sys::Win32::System::Performance::PDH_HCOUNTER) -> Option<f64> {
    use windows_sys::Win32::System::Performance::{PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhGetFormattedCounterValue};
    if counter.is_null() {
        return None;
    }
    let mut v = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: a counter of an open, collected query; a writable value.
    let ok = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE | NOCAP100, std::ptr::null_mut(), &mut v) } == 0;
    // SAFETY: asked as a double (any bits are a double).
    (ok && v.CStatus == 0).then_some(unsafe { v.Anonymous.doubleValue })
}

/// A wildcard counter's values by instance, as doubles (an instance without a valid value left
/// out).
fn array(counter: windows_sys::Win32::System::Performance::PDH_HCOUNTER) -> Vec<(String, f64)> {
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA, PdhGetFormattedCounterArrayW,
    };
    if counter.is_null() {
        return Vec::new();
    }
    let (mut bytes, mut count) = (0u32, 0u32);
    // SAFETY: the size asked first, with no buffer.
    let first = unsafe {
        PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE | NOCAP100, &mut bytes, &mut count, std::ptr::null_mut())
    };
    if first != PDH_MORE_DATA || bytes == 0 {
        return Vec::new();
    }
    // The items, then the names they point to, in one buffer of the size asked (as u64s, for the
    // items' alignment).
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
    let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    // SAFETY: a buffer of at least `bytes` bytes, aligned for the items.
    let ok = unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE | NOCAP100, &mut bytes, &mut count, items) } == 0;
    if !ok {
        return Vec::new();
    }
    (0..count as usize)
        .filter_map(|i| {
            // SAFETY: `count` items filled in the buffer; each name a terminated string in it.
            unsafe {
                let item = &*items.add(i);
                if item.FmtValue.CStatus != 0 || item.szName.is_null() {
                    return None;
                }
                let len = (0..).take_while(|&k| *item.szName.add(k) != 0).count();
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len));
                Some((name, item.FmtValue.Anonymous.doubleValue))
            }
        })
        .collect()
}

/// The card's load from the engines' loads by process (instances named
/// `pid_<n>_luid_0x<high>_0x<low>_phys_<n>_eng_<n>_engtype_<kind>`): each engine's summed over
/// the processes, and the busiest engine's. Only the engines of the card with `luid` (low, high)
/// where it is known.
fn card_load(engines: &[(String, f64)], luid: Option<(u32, i32)>) -> Option<f64> {
    let ours = luid.map(|(low, high)| format!("luid_0x{:08x}_0x{:08x}_", high as u32, low));
    let mut by_engine: std::collections::HashMap<&str, f64> = std::collections::HashMap::new();
    for (name, load) in engines {
        let Some(at) = name.find("luid_") else { continue };
        let engine = &name[at..];
        if let Some(ours) = &ours
            && !engine.to_ascii_lowercase().starts_with(ours.as_str())
        {
            continue;
        }
        *by_engine.entry(engine).or_default() += load;
    }
    by_engine.into_values().reduce(f64::max)
}

// WDDM D3DKMT ABI (d3dkmthk.h), resolved dynamically from `gdi32.dll` so no WDK
// import-library feature or extra crate dependency is required.
const KMTQAITYPE_NODEPERFDATA: i32 = 61;
const KMTQAITYPE_ADAPTERPERFDATA: i32 = 62;
const KMTQAITYPE_ADAPTERPERFDATA_CAPS: i32 = 63;

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_snake_case, dead_code)]
struct D3dkmtOpenAdapterFromLuid {
    AdapterLuid: windows_sys::Win32::Foundation::LUID,
    hAdapter: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_snake_case, dead_code)]
struct D3dkmtCloseAdapter {
    hAdapter: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_snake_case, dead_code)]
struct D3dkmtQueryAdapterInfo {
    hAdapter: u32,
    Type: i32,
    pPrivateDriverData: *mut std::ffi::c_void,
    PrivateDriverDataSize: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_snake_case, dead_code)]
struct D3dkmtAdapterPerfDataCaps {
    PhysicalAdapterIndex: u32,
    MaxMemoryBandwidth: u64,
    MaxPCIEBandwidth: u64,
    MaxFanRPM: u32,
    TemperatureMax: u32,
    TemperatureWarning: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_snake_case, dead_code)]
struct D3dkmtAdapterPerfData {
    PhysicalAdapterIndex: u32,
    MemoryFrequency: u64,
    MaxMemoryFrequency: u64,
    MaxMemoryFrequencyOC: u64,
    MemoryBandwidth: u64,
    PCIEBandwidth: u64,
    FanRPM: u32,
    Power: u32,
    Temperature: u32,
    PowerStateOverride: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_snake_case, dead_code)]
struct D3dkmtNodePerfData {
    NodeOrdinal: u32,
    PhysicalAdapterIndex: u32,
    Frequency: u64,
    MaxFrequency: u64,
    MaxFrequencyOC: u64,
    Voltage: u32,
    VoltageMax: u32,
    VoltageMaxOC: u32,
    MaxTransitionLatency: u64,
}

struct D3dkmt {
    open_adapter_from_luid: unsafe extern "system" fn(*mut D3dkmtOpenAdapterFromLuid) -> i32,
    query_adapter_info: unsafe extern "system" fn(*mut D3dkmtQueryAdapterInfo) -> i32,
    close_adapter: unsafe extern "system" fn(*const D3dkmtCloseAdapter) -> i32,
}

fn d3dkmt() -> Option<&'static D3dkmt> {
    static API: OnceLock<Option<D3dkmt>> = OnceLock::new();
    API.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{
            GetModuleHandleA, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExA,
        };
        // SAFETY: `gdi32.dll` is a standard Windows system library; symbol names are NUL-terminated.
        unsafe {
            let mut gdi32 = GetModuleHandleA(c"gdi32.dll".as_ptr().cast());
            if gdi32.is_null() {
                gdi32 = LoadLibraryExA(c"gdi32.dll".as_ptr().cast(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            }
            if gdi32.is_null() {
                return None;
            }
            let open = GetProcAddress(gdi32, c"D3DKMTOpenAdapterFromLuid".as_ptr().cast())?;
            let query = GetProcAddress(gdi32, c"D3DKMTQueryAdapterInfo".as_ptr().cast())?;
            let close = GetProcAddress(gdi32, c"D3DKMTCloseAdapter".as_ptr().cast())?;
            Some(D3dkmt {
                open_adapter_from_luid: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn(*mut D3dkmtOpenAdapterFromLuid) -> i32,
                >(open),
                query_adapter_info: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn(*mut D3dkmtQueryAdapterInfo) -> i32,
                >(query),
                close_adapter: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn(*const D3dkmtCloseAdapter) -> i32,
                >(close),
            })
        }
    })
    .as_ref()
}

/// The card as the graphics kernel names it, for its adapter's and engine's figures.
struct Card {
    api: &'static D3dkmt,
    adapter: u32,
    /// The adapter's LUID (low part, high part).
    luid: (u32, i32),
    /// The fan's top speed and the warning temperature (tenths of a degree), 0 where not given.
    max_fan: u32,
    warning: u32,
}

impl Card {
    fn open(luid: (u32, i32)) -> Option<Card> {
        let api = d3dkmt()?;
        let mut open = D3dkmtOpenAdapterFromLuid::default();
        open.AdapterLuid.LowPart = luid.0;
        open.AdapterLuid.HighPart = luid.1;
        // SAFETY: a writable request for `D3DKMTOpenAdapterFromLuid`.
        if unsafe { (api.open_adapter_from_luid)(&mut open) } != 0 {
            return None;
        }
        let mut card = Card { api, adapter: open.hAdapter, luid, max_fan: 0, warning: 0 };
        let mut caps = D3dkmtAdapterPerfDataCaps::default();
        if card.query(KMTQAITYPE_ADAPTERPERFDATA_CAPS, &mut caps) {
            card.max_fan = caps.MaxFanRPM;
            card.warning = caps.TemperatureWarning;
        }
        Some(card)
    }

    /// Asks the adapter for `what` into `into`.
    fn query<T>(&self, what: i32, into: &mut T) -> bool {
        let mut ask = D3dkmtQueryAdapterInfo {
            hAdapter: self.adapter,
            Type: what,
            pPrivateDriverData: std::ptr::from_mut(into).cast(),
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        // SAFETY: an open adapter; `into` is the structure `what` fills, of its size.
        unsafe { (self.api.query_adapter_info)(&mut ask) == 0 }
    }

    fn read(&self, reading: &mut Reading) {
        let mut adapter = D3dkmtAdapterPerfData::default();
        if self.query(KMTQAITYPE_ADAPTERPERFDATA, &mut adapter) {
            let some = |v: u64| (v > 0).then_some(v);
            reading.vram_mhz = some(adapter.MemoryFrequency).map(|hz| hz as f32 / 1e6);
            reading.gpu_celsius = some(u64::from(adapter.Temperature)).map(|t| t as f32 / 10.0);
            reading.gpu_hot = self.warning > 0 && adapter.Temperature >= self.warning;
            reading.fan_rpm = (adapter.FanRPM > 0 || self.max_fan > 0).then_some(adapter.FanRPM);
            reading.power = some(u64::from(adapter.Power)).map(|p| p as f32 / 10.0);
        }
        let mut node = D3dkmtNodePerfData::default();
        if self.query(KMTQAITYPE_NODEPERFDATA, &mut node) && node.Frequency > 0 {
            reading.gpu_mhz = Some(node.Frequency as f32 / 1e6);
        }
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        // SAFETY: our open adapter, closed once.
        unsafe { (self.api.close_adapter)(&D3dkmtCloseAdapter { hAdapter: self.adapter }) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::perf::Size;

    #[test]
    fn hardware_names_are_short() {
        assert_eq!(short_cpu("13th Gen Intel(R) Core(TM) i5-13600KF"), "i5-13600KF");
        assert_eq!(short_cpu("AMD Ryzen 7 5700X 8-Core Processor"), "Ryzen 7 5700X");
        assert_eq!(short_cpu("AMD Ryzen 5 5600G with Radeon Graphics"), "Ryzen 5 5600G");
        assert_eq!(short_cpu("Intel(R) Core(TM) i7-8700K CPU @ 3.70GHz"), "i7-8700K");
        assert_eq!(short_gpu("AMD Radeon RX 7800 XT"), "RX 7800 XT");
        assert_eq!(short_gpu("NVIDIA GeForce RTX 5070"), "RTX 5070");
        assert_eq!(short_gpu("NVIDIA GeForce RTX 3060 Laptop GPU"), "RTX 3060 Laptop");
        assert_eq!(short_gpu("Intel(R) Arc(TM) A770 Graphics"), "Arc A770");
        assert_eq!(short_gpu("Microsoft Basic Render Driver"), "Microsoft Basic Render Driver");
    }

    fn engines() -> Vec<(String, f64)> {
        [
            ("pid_10_luid_0x00000000_0x0000D1A2_phys_0_eng_0_engtype_3D", 60.0),
            ("pid_20_luid_0x00000000_0x0000D1A2_phys_0_eng_0_engtype_3D", 25.0),
            ("pid_10_luid_0x00000000_0x0000D1A2_phys_0_eng_1_engtype_Compute_0", 40.0),
            ("pid_30_luid_0x00000000_0x0000BEEF_phys_0_eng_0_engtype_3D", 99.0),
        ]
        .into_iter()
        .map(|(n, v)| (n.to_owned(), v))
        .collect()
    }

    #[test]
    fn the_card_load_is_its_busiest_engine_summed_over_processes() {
        assert_eq!(card_load(&engines(), Some((0xD1A2, 0))), Some(85.0));
        assert_eq!(card_load(&engines(), Some((0xBEEF, 0))), Some(99.0));
        assert_eq!(card_load(&engines(), Some((0x1234, 0))), None);
        // Without the card's LUID, every card's engines, each on its own.
        assert_eq!(card_load(&engines(), None), Some(99.0));
        assert_eq!(card_load(&[], None), None);
    }

    #[test]
    fn sampling_runs_only_for_medium_panel_on_native_windows() {
        assert!(!should_sample(Size::Off, false));
        assert!(!should_sample(Size::Small, false));
        assert!(should_sample(Size::Medium, false));
        assert!(!should_sample(Size::Medium, true));
    }

    #[test]
    fn sampler_state_acquires_on_medium_and_releases_handles_when_hidden_or_compact() {
        let mut state: SamplerState<u32, u32> = SamplerState::default();
        let t0 = Instant::now();
        let mut card_opens = 0u32;
        let mut counter_opens = 0u32;

        // While hidden, no handles are opened and no reading update is emitted.
        assert!(state.tick(false, t0, || { card_opens += 1; Some(1) }, || { counter_opens += 1; Some(1) }, |_, _| Reading::default()).is_none());
        assert_eq!((card_opens, counter_opens), (0, 0));

        // First active tick opens card and counters.
        let r1 = state.tick(true, t0, || { card_opens += 1; Some(card_opens) }, || { counter_opens += 1; Some(counter_opens) }, |c, d| {
            assert!(c.is_none(), "counters are created after first warm tick");
            assert_eq!(d, Some(&1));
            Reading { cpu: Some(10.0), ..Default::default() }
        });
        assert_eq!(r1, Some(Some(Reading { cpu: Some(10.0), ..Default::default() })));
        assert_eq!((card_opens, counter_opens), (1, 1));

        // Second active tick within COUNTERS_FOR reuses both handles.
        let r2 = state.tick(true, t0 + Duration::from_secs(5), || { card_opens += 1; Some(card_opens) }, || { counter_opens += 1; Some(counter_opens) }, |c, d| {
            assert_eq!(c, Some(&1));
            assert_eq!(d, Some(&1));
            Reading { cpu: Some(25.0), ..Default::default() }
        });
        assert_eq!(r2, Some(Some(Reading { cpu: Some(25.0), ..Default::default() })));
        assert_eq!((card_opens, counter_opens), (1, 1));

        // Tick past COUNTERS_FOR refreshes counters while keeping the same card handle.
        let _ = state.tick(true, t0 + COUNTERS_FOR + Duration::from_secs(1), || { card_opens += 1; Some(card_opens) }, || { counter_opens += 1; Some(counter_opens) }, |c, d| {
            assert_eq!(c, Some(&1));
            assert_eq!(d, Some(&1));
            Reading::default()
        });
        assert_eq!((card_opens, counter_opens), (1, 2));

        // Switching to Off or Small releases both handles and clears the cached reading once.
        assert_eq!(
            state.tick(false, t0 + COUNTERS_FOR + Duration::from_secs(2), || { card_opens += 1; Some(card_opens) }, || { counter_opens += 1; Some(counter_opens) }, |_, _| Reading::default()),
            Some(None)
        );
        assert!(state.counters.is_none() && state.card.is_none() && !state.card_tried && !state.active);

        // Subsequent hidden ticks are silent no-ops.
        assert!(
            state.tick(false, t0 + COUNTERS_FOR + Duration::from_secs(3), || { card_opens += 1; Some(card_opens) }, || { counter_opens += 1; Some(counter_opens) }, |_, _| Reading::default()).is_none()
        );
    }

    #[test]
    fn d3dkmt_abi_struct_sizes_match_wdk_x64() {
        assert_eq!(size_of::<D3dkmtCloseAdapter>(), 4);
        assert_eq!(size_of::<D3dkmtOpenAdapterFromLuid>(), 12);
        assert_eq!(size_of::<D3dkmtQueryAdapterInfo>(), 24);
        assert_eq!(size_of::<D3dkmtAdapterPerfDataCaps>(), 40);
        assert_eq!(size_of::<D3dkmtAdapterPerfData>(), 64);
        assert_eq!(size_of::<D3dkmtNodePerfData>(), 56);
    }
}
