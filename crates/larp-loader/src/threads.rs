//! Thread notices for title images. The prepared copies have no entry point
//! and no TLS callbacks, so the Windows loader tells them nothing when a
//! thread starts or ends. Our own TLS callback, which Windows calls on every
//! thread of the process whoever created it (title, host CRT or our
//! runtime), passes each notice on to every attached image: its TLS
//! callbacks, then a DLL's `DllMain`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{DLL_PROCESS_DETACH, LoadedImage};

const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

struct Mapped {
    image: Arc<LoadedImage>,
    /// Its `DLL_PROCESS_ATTACH` is done; only then does it get thread notices.
    attached: bool,
    /// `DisableThreadLibraryCalls`: no more `DllMain` thread notices.
    quiet: bool,
}

/// Every title image we mapped, in load order.
static IMAGES: Mutex<Vec<Mapped>> = Mutex::new(Vec::new());

fn images() -> std::sync::MutexGuard<'static, Vec<Mapped>> {
    IMAGES.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn mapped(image: &LoadedImage) {
    // SAFETY: reads our own static, so the linker keeps it (and its section).
    unsafe { std::ptr::from_ref(&ON_THREAD).read_volatile() };
    let image = Arc::new(image.clone());
    let mut images = images();
    images.retain(|m| m.image.base() != image.base());
    images.push(Mapped {
        image,
        attached: false,
        quiet: false,
    });
}

/// Its `DLL_PROCESS_ATTACH` is done. The list keeps attach order, which is
/// the Windows loader's initialisation order.
pub(crate) fn attached(base: usize) {
    let mut images = images();
    if let Some(i) = images.iter().position(|m| m.image.base() == base) {
        let mut m = images.remove(i);
        m.attached = true;
        images.push(m);
    }
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    // Registered before the title's own exit functions, so it runs after
    // them, as `ExitProcess` follows `exit`'s functions on Windows.
    // SAFETY: registers a function with the host CRT's exit table.
    AT_EXIT.call_once(|| unsafe {
        atexit(detach_all);
    });
}

pub(crate) fn detached(base: usize) {
    if let Some(m) = images().iter_mut().find(|m| m.image.base() == base) {
        m.attached = false;
    }
}

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> i32;
}

/// Set once the process is ending: no more thread notices.
static EXITING: AtomicBool = AtomicBool::new(false);

/// How long title images may take to detach before the process ends anyway
/// (a thread ended while holding a lock their detach code wants).
const DETACH_DEADLINE: Duration = Duration::from_secs(5);

/// Process exit (the CRT's `exit`, which titles call), in `ExitProcess`'s
/// order: the title's exit functions have run; every other thread ends
/// (title threads and ours); every attached image gets
/// `DLL_PROCESS_DETACH`, DLLs in reverse initialisation order, then the
/// exe's TLS callbacks; then the CRT ends the process.
extern "C" fn detach_all() {
    let attached: Vec<_> = images()
        .iter_mut()
        .filter(|m| m.attached)
        .map(|m| {
            m.attached = false;
            m.image.clone()
        })
        .collect();
    let (dlls, exes): (Vec<_>, Vec<_>) =
        attached.into_iter().rev().partition(|i| i.info().is_dll());
    tracing::info!(
        images = dlls.len() + exes.len(),
        "process exit: ending other threads, detaching title images"
    );
    EXITING.store(true, Ordering::SeqCst);
    // As on Windows, a lock a thread held when it ended stays taken; detach
    // code that waits for one would hang the exit. The watchdog runs before
    // the other threads end: a thread that ends can hold the heap lock or
    // the loader lock, and a new thread needs both to start. After the
    // deadline it only ends the process; it does not log, because logging
    // needs the heap and the log writer's lock.
    // Its thread id, set when it runs its own code; 0 until then.
    static WATCHDOG: AtomicU32 = AtomicU32::new(0);
    drop(std::thread::spawn(|| {
        // SAFETY: a plain query of the calling thread.
        let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        WATCHDOG.store(id, Ordering::SeqCst);
        std::thread::sleep(DETACH_DEADLINE);
        end_process();
    }));
    // Its start (loader notices, Rust's thread set-up) is done only when
    // it runs its own code. The loader notices need the loader lock. This
    // thread can hold it, or a thread that waits for this thread can hold
    // it. Then the watchdog does not start, so this wait has the same
    // deadline.
    let waiting = Instant::now();
    let watchdog = loop {
        match WATCHDOG.load(Ordering::SeqCst) {
            0 if waiting.elapsed() >= DETACH_DEADLINE => end_process(),
            0 => std::thread::yield_now(),
            id => break id,
        }
    };
    end_other_threads(&[watchdog]);
    for image in dlls.iter().chain(&exes) {
        // SAFETY: attached images are bound. A non-null third argument
        // tells the entry points the process is ending.
        unsafe {
            image.notify(
                DLL_PROCESS_DETACH,
                true,
                std::ptr::without_provenance_mut(1),
            )
        };
    }
}

/// Ends this process when the title images do not detach in time. It does
/// not use the heap or any lock: a thread that ended can hold them.
fn end_process() {
    // SAFETY: ends this process, which is exiting anyway.
    unsafe {
        windows_sys::Win32::System::Threading::TerminateProcess(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            1,
        )
    };
}

/// Maximum distinct thread IDs tracked on the stack by [`end_other_threads`].
const MAX_TRACKED_THREADS: usize = 2048;

/// Fixed-capacity stack set of thread IDs so [`end_other_threads`] performs
/// zero heap allocations or deallocations once thread termination has started
/// (a terminated thread may have held the process heap lock, `#5543`).
struct ThreadIdSet<const N: usize> {
    ids: [u32; N],
    len: usize,
}

impl<const N: usize> ThreadIdSet<N> {
    const fn new() -> Self {
        Self { ids: [0; N], len: 0 }
    }

    fn contains(&self, id: u32) -> bool {
        self.ids[..self.len].contains(&id)
    }

    fn insert(&mut self, id: u32) -> bool {
        if self.contains(id) || self.len == N {
            return false;
        }
        self.ids[self.len] = id;
        self.len += 1;
        true
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn as_slice(&self) -> &[u32] {
        &self.ids[..self.len]
    }
}

/// Reads the mapped `[base, base + SizeOfImage)` range of a PE image at `base`
/// without taking any locks or allocating.
///
/// # Safety
/// `base` must point to the start of a mapped PE image in this process.
unsafe fn pe_image_range(base: usize) -> Option<std::ops::Range<usize>> {
    // SAFETY: caller guarantees `base` is a mapped PE header.
    unsafe {
        let dos = base as *const u8;
        if dos.cast::<[u8; 2]>().read_unaligned() != *b"MZ" {
            return None;
        }
        let e_lfanew = dos.add(0x3c).cast::<u32>().read_unaligned() as usize;
        let nt = dos.add(e_lfanew);
        if nt.cast::<[u8; 4]>().read_unaligned() != *b"PE\0\0" {
            return None;
        }
        let magic = nt.add(4 + 20).cast::<u16>().read_unaligned();
        if magic != 0x020b && magic != 0x010b {
            return None;
        }
        // SizeOfImage sits at offset 0x38 of IMAGE_OPTIONAL_HEADER (PE32 and PE32+).
        let size = nt.add(4 + 20 + 0x38).cast::<u32>().read_unaligned() as usize;
        let end = base.checked_add(size)?;
        (size > 0).then_some(base..end)
    }
}

/// Resolves the virtual address range of `module` (empty: current executable).
/// Must be called before terminating any thread because `GetModuleHandleA`
/// may touch loader structures.
fn module_range(module: &std::ffi::CStr) -> Option<std::ops::Range<usize>> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;
    let name = if module.is_empty() {
        std::ptr::null()
    } else {
        module.as_ptr().cast()
    };
    // SAFETY: `name` is null or a NUL-terminated ASCII module name.
    let base = unsafe { GetModuleHandleA(name) } as usize;
    if base == 0 {
        return None;
    }
    // SAFETY: `base` is a loaded module in our process.
    unsafe { pe_image_range(base) }
}

/// Queries a thread's Win32 start address via a direct syscall (no heap or
/// loader lock).
fn thread_start_address(thread: windows_sys::Win32::Foundation::HANDLE) -> Option<usize> {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationThread, ThreadQuerySetWin32StartAddress,
    };
    let mut start = 0usize;
    // SAFETY: writes one pointer-sized start address.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadQuerySetWin32StartAddress,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    (status == 0).then_some(start)
}

/// Ends every thread of the process but this one and those in `keep` (and
/// the ones started while doing so), as `ExitProcess` does first; except
/// the system's thread-pool workers, which `TerminateThread` refuses (the
/// process fails fast) and which run no title code (no title image uses
/// that pool).
///
/// Heap-free and loader-lock-free once thread termination starts (`#5543`):
/// `ntdll.dll`'s address range is resolved up front and thread IDs are tracked
/// in fixed-size stack buffers so a terminated thread holding the heap lock or
/// loader lock cannot deadlock the remaining teardown loop.
fn end_other_threads(keep: &[u32]) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, THREAD_QUERY_INFORMATION,
        THREAD_TERMINATE, TerminateThread,
    };
    // Resolve `ntdll.dll`'s image range BEFORE terminating any thread so later
    // checks never call `GetModuleHandle*` / acquire the loader lock.
    let Some(ntdll) = module_range(c"ntdll.dll") else {
        return;
    };
    // SAFETY: plain queries of the calling process and thread.
    let (process, me) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
    let mut ended = ThreadIdSet::<MAX_TRACKED_THREADS>::new();
    let mut batch = ThreadIdSet::<MAX_TRACKED_THREADS>::new();
    loop {
        batch.clear();
        // SAFETY: a snapshot of every thread, walked with a sized entry.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                break;
            }
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..std::mem::zeroed()
            };
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                let id = entry.th32ThreadID;
                if entry.th32OwnerProcessID == process
                    && id != me
                    && !keep.contains(&id)
                    && ended.insert(id)
                {
                    batch.insert(id);
                }
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        if batch.is_empty() {
            break;
        }
        for &id in batch.as_slice() {
            // SAFETY: a thread of this process, which is exiting.
            unsafe {
                let thread = OpenThread(THREAD_TERMINATE | THREAD_QUERY_INFORMATION, 0, id);
                if !thread.is_null() {
                    let in_ntdll =
                        thread_start_address(thread).is_some_and(|start| ntdll.contains(&start));
                    if !in_ntdll {
                        TerminateThread(thread, 0);
                    }
                    CloseHandle(thread);
                }
            }
        }
    }
}

pub(crate) fn unmapped(base: usize) {
    images().retain(|m| m.image.base() != base);
}

/// `DisableThreadLibraryCalls` for a title image; `None` if `base` is not
/// one. Fails, as on Windows, for an image with static TLS.
pub fn disable_thread_calls(base: usize) -> Option<bool> {
    let mut images = images();
    let m = images.iter_mut().find(|m| m.image.base() == base)?;
    if m.image.info().tls.is_some() {
        return Some(false);
    }
    m.quiet = true;
    Some(true)
}

/// Windows calls every pointer between the CRT's markers `.CRT$XLA` and
/// `.CRT$XLZ`; `XLAV` sorts ahead of the usual `XLB`, so ours runs before
/// any other callback linked into the exe.
#[used]
#[unsafe(link_section = ".CRT$XLAV")]
static ON_THREAD: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) = on_thread;

unsafe extern "system" fn on_thread(_: *mut c_void, reason: u32, _: *mut c_void) {
    if reason != DLL_THREAD_ATTACH && reason != DLL_THREAD_DETACH {
        return;
    }
    if EXITING.load(Ordering::SeqCst) {
        return; // our exit watchdog, or threads ending with the process
    }
    // A snapshot: title code may map and attach another DLL from here.
    let notify: Vec<_> = images()
        .iter()
        .filter(|m| m.attached)
        .map(|m| (m.image.clone(), !m.quiet))
        .collect();
    if notify.is_empty() {
        return;
    }
    // Rust's std sets its threads up after this callback and aborts the
    // process if their per-thread state was touched first (the current
    // thread's id, which our logging asks for when title code calls us).
    // That state is put back as the thread started.
    let saved = (reason == DLL_THREAD_ATTACH && started_by_rust()).then(OwnTls::save);
    // Ahead of the title's notices, which may write the watched words.
    #[cfg(feature = "diagnostics")]
    if reason == DLL_THREAD_ATTACH {
        crate::tls_watch::arm_this_thread();
    }
    // Starts in load order, ends in reverse, as the Windows loader does.
    let notify_one = |(image, dll_main): &(Arc<LoadedImage>, bool)| {
        // SAFETY: attached images have their imports bound.
        unsafe { image.notify(reason, *dll_main, std::ptr::null_mut()) };
    };
    if reason == DLL_THREAD_ATTACH {
        notify.iter().for_each(notify_one);
    } else {
        notify.iter().rev().for_each(notify_one);
    }
    if let Some(saved) = saved {
        saved.restore();
    }
}

/// Our own image's static TLS block on this thread (Rust's std keeps its
/// per-thread state there), as copied before title code ran.
struct OwnTls {
    block: *mut u8,
    saved: Vec<u8>,
}

/// The TLS directory the linker emits for our image (the CRT's symbol).
#[repr(C)]
struct TlsDirectory {
    start: usize,
    end: usize,
    index: *const u32,
    callbacks: usize,
    zero_fill: u32,
    characteristics: u32,
}

unsafe extern "C" {
    static _tls_used: TlsDirectory;
}

impl OwnTls {
    fn save() -> OwnTls {
        let array: *const *mut u8;
        // SAFETY: reads TEB.ThreadLocalStoragePointer; the directory is our
        // image's, and Windows set up its block on this thread before
        // calling TLS callbacks.
        let (block, len) = unsafe {
            std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly));
            let dir = &raw const _tls_used;
            let block = *array.add((*dir).index.read() as usize);
            (block, (*dir).end - (*dir).start + (*dir).zero_fill as usize)
        };
        // SAFETY: the block is `len` bytes, live for the thread's life.
        let saved = unsafe { std::slice::from_raw_parts(block, len) }.to_vec();
        OwnTls { block, saved }
    }

    fn restore(self) {
        // SAFETY: the same block on the same thread, no reference to it held.
        unsafe { std::ptr::copy_nonoverlapping(self.saved.as_ptr(), self.block, self.saved.len()) };
    }
}

/// Whether Rust's std started this thread (its start routine is in our
/// exe): the title's main thread and our runtime's workers, which run
/// title callbacks.
fn started_by_rust() -> bool {
    // SAFETY: the calling thread's pseudo handle.
    starts_in(unsafe { windows_sys::Win32::System::Threading::GetCurrentThread() }, c"")
}

/// Whether `thread`'s start routine lies in the module named `module`
/// (empty: our exe).
fn starts_in(thread: windows_sys::Win32::Foundation::HANDLE, module: &std::ffi::CStr) -> bool {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationThread, ThreadQuerySetWin32StartAddress,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleHandleA, GetModuleHandleExW,
    };

    let mut start = 0usize;
    // SAFETY: writes one pointer-sized start address.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ThreadQuerySetWin32StartAddress,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        )
    };
    let mut found = std::ptr::null_mut();
    let name = if module.is_empty() {
        std::ptr::null()
    } else {
        module.as_ptr().cast()
    };
    // SAFETY: looks up the module containing an address, taking no reference.
    status == 0
        && unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                start as *const u16,
                &mut found,
            )
        } != 0
        // SAFETY: a module handle by name (or our exe's); no reference taken.
        && found == unsafe { GetModuleHandleA(name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_id_set_deduplicates_and_caps_without_heap() {
        let mut set = ThreadIdSet::<3>::new();
        assert!(set.is_empty());
        assert!(set.insert(10));
        assert!(!set.insert(10));
        assert!(set.insert(20));
        assert!(set.insert(30));
        assert!(!set.insert(40), "full set must reject new ids instead of allocating");
        assert_eq!(set.as_slice(), &[10, 20, 30]);
        assert!(set.contains(20) && !set.contains(40));
        set.clear();
        assert!(set.is_empty());
        assert!(set.insert(40));
        assert_eq!(set.as_slice(), &[40]);
    }

    #[test]
    fn ntdll_module_range_covers_ntdll_exports_without_loader_lock_at_query_time() {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        let range = module_range(c"ntdll.dll").expect("ntdll.dll must be mapped");
        assert!(range.end > range.start + 0x10_000);
        // SAFETY: ntdll is always loaded; `RtlUserThreadStart` is a standard export.
        let ntdll = unsafe { GetModuleHandleA(c"ntdll.dll".as_ptr().cast()) };
        let sym = unsafe { GetProcAddress(ntdll, c"RtlUserThreadStart".as_ptr().cast()) }
            .expect("RtlUserThreadStart export") as usize;
        assert!(range.contains(&sym), "ntdll range {range:#x?} must contain RtlUserThreadStart {sym:#x}");
        let local_fn = end_other_threads as *const () as usize;
        assert!(!range.contains(&local_fn), "ntdll range must not contain our own code");

        let exe_range = module_range(c"").expect("current executable must be mapped");
        assert!(exe_range.contains(&local_fn), "exe range {exe_range:#x?} must contain local function {local_fn:#x}");
    }
}
