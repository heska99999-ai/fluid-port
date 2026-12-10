//! Trims cold NVIDIA DXCache mappings from the Windows working set.
//!
//! `nvwgf2umx.dll` / `nvgpucomp64.dll` map the driver shader cache
//! (`\NVIDIA\DXCache\*.nvph`) into the process address space, which can keep
//! gigabytes of cold pages resident in the working set after pipeline warm-up.
//! Calling `VirtualUnlock` on unlocked pages fails with `ERROR_NOT_LOCKED` and
//! hints Windows to move them to the standby list (100% lossless: pages stay
//! mapped and soft-fault back from standby RAM if ever touched again).

use std::sync::Once;
use std::time::{Duration, Instant};

/// Looks for views, then the thread ends.
const LOOKS: u32 = 5;
const PIECE: usize = 64 << 20;
const PAGE: usize = 4096;

/// Parses `LARP_DRIVER_CACHE_TRIM`: seconds between looks and whether views
/// are taken out; `None` turns trimming off.
fn parse_switch(value: Option<&str>) -> Option<(u64, bool)> {
    let raw = value.unwrap_or("1").trim();
    if raw.eq_ignore_ascii_case("report") {
        return Some((60, false));
    }
    if raw == "1" || raw.eq_ignore_ascii_case("on") || raw.eq_ignore_ascii_case("true") {
        return Some((60, true));
    }
    raw.parse::<u64>().ok().filter(|&n| n >= 2).map(|n| (n, true))
}

/// Seconds between looks and whether views are taken out; `None` off.
fn switch() -> Option<(u64, bool)> {
    parse_switch(std::env::var("LARP_DRIVER_CACHE_TRIM").ok().as_deref())
}

/// Whether a mapped file is the driver's shader cache, by its path as the
/// system gives it (`\Device\HarddiskVolumeN\...\NVIDIA\DXCache\x.nvph` or
/// an isolated `\...\nv-dxcache\x.nvph` / `\...\dxcache\x.nvph` folder).
fn is_driver_cache(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".nvph")
        && (lower.contains("\\nvidia\\dxcache\\")
            || lower.contains("\\nv-dxcache\\")
            || lower.contains("\\dxcache\\"))
}

/// Called from periodic host maintenance. Scans and trims on its own worker.
pub(crate) fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if crate::host::on_wine() {
            return;
        }
        let Some((every, trim)) = switch() else {
            return;
        };
        if let Err(error) = std::thread::Builder::new()
            .name("larp-driver-cache".into())
            .spawn(move || run(every, trim))
        {
            tracing::warn!(%error, "could not start the driver cache trimmer");
        }
    });
}

#[derive(Clone, PartialEq, Eq)]
struct CacheView {
    base: usize,
    len: usize,
    path: String,
}

fn run(every: u64, trim: bool) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: sets the priority of this worker only.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    let mut done: Vec<CacheView> = Vec::new();
    for look in 1..=LOOKS {
        std::thread::sleep(Duration::from_secs(every));
        let t0 = Instant::now();
        let views = find();
        done.retain(|view| views.contains(view));
        let mapped: u64 = views.iter().map(|v| v.len as u64).sum();
        // What came back in views taken out at earlier looks (still mapped).
        let back: u64 = done.iter().map(|v| resident(v.base, v.len)).sum();
        let fresh: Vec<_> = views.iter().filter(|v| !done.contains(v)).collect();
        let before: u64 = fresh.iter().map(|v| resident(v.base, v.len)).sum();
        let mut after = before;
        let mut skipped = 0;
        if trim && !fresh.is_empty() {
            for &view in &fresh {
                let missed = take_out(view);
                skipped += missed;
                if missed == 0 {
                    done.push(view.clone());
                }
            }
            after = fresh.iter().map(|v| resident(v.base, v.len)).sum();
        }
        let mb = |b: u64| b >> 20;
        tracing::info!(
            "driver shader cache (LARP_DRIVER_CACHE_TRIM), look {look} of {LOOKS}: {} views of {} MB mapped; new views {} \
             with {} MB in the working set{}; views taken out earlier back in the working set {} MB; pieces skipped as the range was no longer that view {} (must be 0); {} ms",
            views.len(),
            mb(mapped),
            fresh.len(),
            mb(before),
            if trim && !fresh.is_empty() {
                format!(
                    ", {} MB after taking them out ({} MB released)",
                    mb(after),
                    mb(before.saturating_sub(after))
                )
            } else if trim {
                String::new()
            } else {
                " (report: left in)".to_owned()
            },
            mb(back),
            skipped,
            t0.elapsed().as_millis(),
        );
    }
}

fn query(at: usize) -> Option<windows_sys::Win32::System::Memory::MEMORY_BASIC_INFORMATION> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    (unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } != 0).then_some(m)
}

fn mapped_path(at: usize) -> Option<String> {
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut name = [0u16; 1024];
    // SAFETY: queries a mapping in this process and writes at most name.len() words.
    let n = unsafe {
        K32GetMappedFileNameW(
            GetCurrentProcess(),
            at as *const _,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    (n > 0 && (n as usize) < name.len()).then(|| String::from_utf16_lossy(&name[..n as usize]))
}

/// The views of the driver's shader cache in the process.
fn find() -> Vec<CacheView> {
    use windows_sys::Win32::System::Memory::MEM_MAPPED;
    let mut views = Vec::new();
    let mut at = 0usize;
    while let Some(m) = query(at) {
        let base = m.BaseAddress as usize;
        // One entry per view: its first region (a view's regions share its allocation base).
        if m.Type == MEM_MAPPED
            && m.AllocationBase as usize == base
            && let Some(path) = mapped_path(base).filter(|p| is_driver_cache(p))
        {
            let len = view_len(base);
            if len > 0 {
                views.push(CacheView { base, len, path });
            }
        }
        match base.checked_add(m.RegionSize) {
            Some(next) if next > at => at = next,
            _ => break,
        }
    }
    views
}

/// The length of the view at `base`: its regions while they share it as
/// their allocation base.
fn view_len(base: usize) -> usize {
    let mut at = base;
    while let Some(m) = query(at) {
        if m.AllocationBase as usize != base {
            break;
        }
        match (m.BaseAddress as usize).checked_add(m.RegionSize) {
            Some(next) if next > at => at = next,
            _ => break,
        }
    }
    at.saturating_sub(base)
}

/// Whether `at` still lies in a mapped view whose allocation base is `base`.
fn still_view(base: usize, at: usize) -> bool {
    query(at).is_some_and(|m| {
        m.Type == windows_sys::Win32::System::Memory::MEM_MAPPED
            && m.AllocationBase as usize == base
    })
}

/// Bytes of `[base, base + len)` in the working set, by `QueryWorkingSetEx`
/// a piece at a time with a 1 ms pause between.
fn resident(base: usize, len: usize) -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const _: () = {
        assert!(size_of::<[usize; 2]>() == size_of::<PSAPI_WORKING_SET_EX_INFORMATION>());
        assert!(align_of::<[usize; 2]>() == align_of::<PSAPI_WORKING_SET_EX_INFORMATION>());
        assert!(
            std::mem::offset_of!(PSAPI_WORKING_SET_EX_INFORMATION, VirtualAttributes)
                == size_of::<usize>()
        );
    };
    let mut q: Vec<[usize; 2]> = Vec::with_capacity(PIECE / PAGE);
    let mut pages = 0u64;
    let mut at = base;
    let end = base.saturating_add(len);
    while at < end {
        let n = PIECE.min(end - at);
        q.clear();
        q.extend((0..n / PAGE).map(|i| [at + i * PAGE, 0]));
        // SAFETY: our own process; `q` holds `PSAPI_WORKING_SET_EX_INFORMATION`-sized
        // `(VirtualAddress, VirtualAttributes)` pairs, verified by compile-time assert.
        if !q.is_empty()
            && unsafe {
                K32QueryWorkingSetEx(
                    GetCurrentProcess(),
                    q.as_mut_ptr().cast(),
                    size_of_val(&q[..]) as u32,
                )
            } != 0
        {
            pages += q.iter().filter(|e| e[1] & 1 != 0).count() as u64;
        }
        at += n;
        std::thread::sleep(Duration::from_millis(1));
    }
    pages * PAGE as u64
}

/// Takes `[base, base + len)` out of the working set, [`PIECE`] bytes at a
/// time with 2 ms between, each piece only while the range is still that
/// view. Returns the pieces skipped (must be 0).
fn take_out(view: &CacheView) -> u64 {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    let mut at = view.base;
    let end = view.base.saturating_add(view.len);
    let mut skipped = 0;
    while at < end {
        let n = PIECE.min(end - at);
        if !still_view(view.base, at)
            || !still_view(view.base, at + n - 1)
            || mapped_path(at).as_deref() != Some(view.path.as_str())
        {
            skipped += (end - at).div_ceil(PIECE) as u64;
            break;
        }
        // SAFETY: a view of the process's own, checked just above; on memory
        // that is not locked the call fails with ERROR_NOT_LOCKED and has
        // taken the pages out of the working set.
        unsafe { VirtualUnlock(at as *const _, n) };
        at += n;
        std::thread::sleep(Duration::from_millis(2));
    }
    skipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_driver_cache() {
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\408da91c99a368bd.nvph"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DxCache\0002a91c.nvph"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\larp\cache\nv-dxcache\408da91c99a368bd.nvph"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\larp\cache\dxcache\0002a91c.nvph"
        ));
        assert!(!is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\larp\cache\nv-dxcache\408da91c99a368bd.toc"
        ));
        assert!(!is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\408da91c99a368bd.toc"
        ));
        assert!(!is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\408da91c99a368bd.bin"
        ));
        assert!(!is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\D3DSCache\31ef\a.dxcache-shm"
        ));
    }

    #[test]
    fn parses_driver_cache_trim_switch() {
        assert_eq!(parse_switch(None), Some((60, true)));
        assert_eq!(parse_switch(Some("1")), Some((60, true)));
        assert_eq!(parse_switch(Some("on")), Some((60, true)));
        assert_eq!(parse_switch(Some("report")), Some((60, false)));
        assert_eq!(parse_switch(Some("REPORT")), Some((60, false)));
        assert_eq!(parse_switch(Some(" 30 ")), Some((30, true)));
        assert_eq!(parse_switch(Some("2")), Some((2, true)));
        assert_eq!(parse_switch(Some("0")), None);
        assert_eq!(parse_switch(Some("off")), None);
        assert_eq!(parse_switch(Some("invalid")), None);
    }
}
