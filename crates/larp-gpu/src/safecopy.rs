//! Reads of title memory in place, without a call into the system (x86_64
//! builds), where we know the pages are readable before touching them.
//!
//! A refresh reads title memory through the kernel
//! (`crate::host::copy_mapped`, `ReadProcessMemory` of our own process) so
//! that a page that is not there (the runtime remapping it, a streamed
//! texture's missing mips) makes the read fail instead of faulting. That is
//! a system call per range: 19,592 a frame in the refresh phase of one run,
//! 75.9 ms with their bytes, and under Wine each one also takes the lock
//! over the process's memory map.
//!
//! Here the bytes are copied by one `rep movsb`, only where the source is
//! known readable from our own notes, decided before the copy
//! (`crate::watch::read_only_why`): every 64 KiB block of the range is
//! view memory we made read-only ourselves and the runtime has not remapped
//! since, and the copy runs while the runtime cannot remap it
//! (`crate::watch::title_memory_reading_now`). Only into memory of ours
//! (`crate::host::read_to`). Anything else (write-watched heaps, whose
//! protection is the title's; blocks open for writing; memory that is no
//! title memory, such as the thread stack beside title memory that one run
//! read through its guard page) goes through the kernel, as before.
//!
//! Two kinds of memory are read in place with the guards not asked:
//! - a range that lies whole in one of the title's heaps committed at their
//!   reservation, the write-combined heap and the coherent heaps
//!   (`crate::regions::in_committed_heap`), with nothing asked at all: the
//!   title makes each with one call that reserves and commits it readable
//!   and writable, the runtime answers the call with plain committed memory
//!   and maps no view into it (`larp_hle`, `XMemVirtualAlloc`), the
//!   title has no call that changes a protection, and it frees them only as
//!   it ends. Buffer objects' and taken buffers' bytes are read from them
//!   at every close of a lock;
//! - a range that views the runtime mapped show whole
//!   (`crate::titleviews::shown`), asked while the mapping holds still, for
//!   every reader ([`read`] says why such a view is readable).
//!
//! A vectored handler stays as a backstop: an access violation or in-page
//! error at the routine's one copy instruction sends the thread to the
//! failure return, and the kernel then reads the range. The reads above
//! expect none; one reader relies on it ([`copy_known`] of memory that
//! may be gone). Guard pages and stack overflows are not taken.

#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".section .text,\"xr\"",
    ".p2align 4",
    ".globl larp_read_in_place",
    ".def larp_read_in_place; .scl 2; .type 32; .endef",
    ".seh_proc larp_read_in_place",
    "larp_read_in_place:",
    "push rdi",
    ".seh_pushreg rdi",
    "push rsi",
    ".seh_pushreg rsi",
    ".seh_endprologue",
    "mov rdi, rcx",
    "mov rsi, rdx",
    "test r9d, r9d",
    "jz 4f",
    "cmp r8, 128",
    "jb 4f",
    ".globl larp_read_in_place_copy_start",
    "larp_read_in_place_copy_start:",
    "1:",
    "vmovdqu ymm0, ymmword ptr [rsi]",
    "vmovdqu ymm1, ymmword ptr [rsi + 32]",
    "vmovdqu ymm2, ymmword ptr [rsi + 64]",
    "vmovdqu ymm3, ymmword ptr [rsi + 96]",
    "vmovdqu ymmword ptr [rdi], ymm0",
    "vmovdqu ymmword ptr [rdi + 32], ymm1",
    "vmovdqu ymmword ptr [rdi + 64], ymm2",
    "vmovdqu ymmword ptr [rdi + 96], ymm3",
    "add rsi, 128",
    "add rdi, 128",
    "sub r8, 128",
    "cmp r8, 128",
    "jae 1b",
    "cmp r8, 32",
    "jb 3f",
    "2:",
    "vmovdqu ymm0, ymmword ptr [rsi]",
    "vmovdqu ymmword ptr [rdi], ymm0",
    "add rsi, 32",
    "add rdi, 32",
    "sub r8, 32",
    "cmp r8, 32",
    "jae 2b",
    "3:",
    "mov rcx, r8",
    "rep movsb",
    "vzeroupper",
    "xor eax, eax",
    "pop rsi",
    "pop rdi",
    "ret",
    "4:",
    "mov rcx, r8",
    "rep movsb",
    ".globl larp_read_in_place_copy_end",
    "larp_read_in_place_copy_end:",
    "xor eax, eax",
    "pop rsi",
    "pop rdi",
    "ret",
    ".globl larp_read_in_place_fault",
    "larp_read_in_place_fault:",
    "test r9d, r9d",
    "jz 5f",
    "vzeroupper",
    "5:",
    "mov eax, 1",
    "pop rsi",
    "pop rdi",
    "ret",
    ".seh_endproc",
);

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    /// Copies `len` bytes from `src` to `dst` (using AVX2 128 B / 32 B unrolled
    /// `vmovdqu` when `use_avx2 != 0` and `len >= 128`, else `rep movsb`); 0 if
    /// done, 1 if a page faulted (part of `dst` may be written).
    fn larp_read_in_place(dst: *mut u8, src: *const u8, len: usize, use_avx2: u32) -> u32;
    /// Half-open instruction range `[copy_start, copy_end)` covering every
    /// memory-accessing copy instruction in `larp_read_in_place`, and the fault
    /// recovery return label.
    static larp_read_in_place_copy_start: u8;
    static larp_read_in_place_copy_end: u8;
    static larp_read_in_place_fault: u8;
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn avx2_flag() -> u32 {
    static FLAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);
    let cached = FLAG.load(std::sync::atomic::Ordering::Relaxed);
    if cached != u8::MAX {
        return u32::from(cached);
    }
    let has = u8::from(std::arch::is_x86_feature_detected!("avx2"));
    FLAG.store(has, std::sync::atomic::Ordering::Relaxed);
    u32::from(has)
}

#[cfg(target_arch = "x86_64")]
fn install() -> bool {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    };
    unsafe extern "system" fn on_fault(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes the exception being dispatched and the
        // faulting thread's context.
        unsafe {
            let r = &*(*info).ExceptionRecord;
            let code = r.ExceptionCode;
            if code != EXCEPTION_ACCESS_VIOLATION as NTSTATUS && code != EXCEPTION_IN_PAGE_ERROR as NTSTATUS {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let context = &mut *(*info).ContextRecord;
            let rip = context.Rip as usize;
            let start = std::ptr::addr_of!(larp_read_in_place_copy_start) as usize;
            let end = std::ptr::addr_of!(larp_read_in_place_copy_end) as usize;
            if !(start..end).contains(&rip) {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            // Not expected (the source is known readable, the destination
            // is ours): the kernel reads the range, as it would have.
            context.Rip = std::ptr::addr_of!(larp_read_in_place_fault) as u64;
            EXCEPTION_CONTINUE_EXECUTION
        }
    }
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: the handler reads the exception and moves only a thread that
    // faulted inside our copy instruction range to that routine's failure return.
    *INSTALLED.get_or_init(|| unsafe { !AddVectoredExceptionHandler(1, Some(on_fault)).is_null() })
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
unsafe extern "C" {
    fn larp_c_copy_wc_nt(dst: *mut u8, src: *const u8, len: usize);
    fn larp_c_first_diff(a: *const u8, b: *const u8, len: usize) -> usize;
    fn larp_c_last_diff(a: *const u8, b: *const u8, len: usize) -> usize;
    fn larp_c_decode_table_run(src: *const u32, dst: *mut u32, n: usize, class_bits: u32) -> u32;
    fn larp_c_bufobj_dirty_spans(
        prev: *const u8,
        cur: *const u8,
        len: usize,
        out_pairs: *mut usize,
        out_cap: usize,
    ) -> usize;
    fn larp_c_met_in_slice(
        triples: *const u64,
        n: usize,
        stamp: u64,
        start: u64,
        end: u64,
    ) -> i32;
}

/// Whether the native C + AVX2 hot-path kernels (`d3d12ma/simd_hot.c`) are
/// enabled (`LARP_C_SIMD=0` disables for A/B; default ON when AVX2 is present).
#[inline]
pub(crate) fn c_simd_enabled() -> bool {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        static ENABLED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);
        let cached = ENABLED.load(std::sync::atomic::Ordering::Relaxed);
        if cached != u8::MAX {
            return cached != 0;
        }
        let env_on = !matches!(
            std::env::var("LARP_C_SIMD")
                .ok()
                .as_deref()
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("0" | "false" | "off" | "no")
        );
        let on = env_on && avx2_flag() != 0;
        ENABLED.store(u8::from(on), std::sync::atomic::Ordering::Relaxed);
        if on {
            tracing::info!("perf: native C/AVX2 GPU hot paths (LARP_C_SIMD=0 to disable)");
        }
        on
    }
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    {
        false
    }
}

/// Native C/AVX2 forward byte-difference scan (`None` if identical).
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[inline]
pub(crate) fn c_first_diff(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    // SAFETY: both slices have at least `len` valid bytes and AVX2 was checked.
    let idx = unsafe { larp_c_first_diff(a.as_ptr(), b.as_ptr(), len) };
    (idx < len).then_some(idx)
}

/// Native C/AVX2 reverse byte-difference scan (`None` if identical).
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[inline]
pub(crate) fn c_last_diff(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    // SAFETY: both slices have at least `len` valid bytes and AVX2 was checked.
    let idx = unsafe { larp_c_last_diff(a.as_ptr(), b.as_ptr(), len) };
    (idx < len).then_some(idx)
}

/// Native C/AVX2 8-wide descriptor-table run decoder; returns max decoded index.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[inline]
pub(crate) unsafe fn c_decode_table_run(src: *const u32, dst: *mut u32, n: usize, class_bits: u32) -> u32 {
    // SAFETY: caller guarantees `src` is readable for `n` u32s and `dst` is writable for `n` u32s.
    unsafe { larp_c_decode_table_run(src, dst, n, class_bits) }
}

/// Native C/AVX2 256-byte block dirty-span scanner with prefetch; returns
/// `true` if spans fit in stack scratch and were appended into `out`.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[inline]
pub(crate) fn c_bufobj_dirty_spans(prev: &[u8], cur: &[u8], out: &mut Vec<(usize, usize)>) -> bool {
    const STACK_CAP: usize = 128;
    let mut pairs = [0usize; STACK_CAP * 2];
    let len = prev.len().min(cur.len());
    // SAFETY: `prev` and `cur` are valid for `len` bytes; `pairs` holds `STACK_CAP` pairs.
    let count = unsafe { larp_c_bufobj_dirty_spans(prev.as_ptr(), cur.as_ptr(), len, pairs.as_mut_ptr(), STACK_CAP) };
    if count == usize::MAX {
        return false;
    }
    out.reserve(count);
    for i in 0..count {
        out.push((pairs[2 * i], pairs[2 * i + 1]));
    }
    true
}

/// Native C/AVX2 backward interval-overlap scan over monotonic `(seq, start, end)`
/// triples: returns `1` on match, `2` if stopped at `seq <= stamp`, `0` otherwise.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[inline]
pub(crate) fn c_met_in_slice(slice: &[(u64, u64, u64)], stamp: u64, start: u64, end: u64) -> i32 {
    const {
        assert!(std::mem::size_of::<(u64, u64, u64)>() == 24);
        assert!(std::mem::offset_of!((u64, u64, u64), 0) == 0);
        assert!(std::mem::offset_of!((u64, u64, u64), 1) == 8);
        assert!(std::mem::offset_of!((u64, u64, u64), 2) == 16);
    }
    // SAFETY: compile-time layout assertions above guarantee contiguous `[seq, start, end]` u64 triples.
    unsafe { larp_c_met_in_slice(slice.as_ptr().cast::<u64>(), slice.len(), stamp, start, end) }
}

/// Fast sequential copy from readable RAM (`src`) into write-combined staging
/// memory (`dst`), using native C/AVX2 non-temporal streaming stores
/// (`_mm256_stream_si256` + `_mm_sfence` for `>= 4 KiB`) when `LARP_C_SIMD` is
/// active, falling back to Rust AVX2 `vmovdqu` or slice copy.
#[inline]
pub(crate) fn copy_wc(src: &[u8], dst: &mut [u8]) {
    debug_assert_eq!(src.len(), dst.len());
    let len = src.len().min(dst.len());
    if len == 0 {
        return;
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        if len >= 128 && c_simd_enabled() {
            // SAFETY: AVX2 checked by `c_simd_enabled()`; `src`/`dst` valid for `len` bytes.
            unsafe { larp_c_copy_wc_nt(dst.as_mut_ptr(), src.as_ptr(), len) };
            return;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if len >= 128 && avx2_flag() != 0 {
            // SAFETY: runtime AVX2 check succeeded and `src`/`dst` have at least `len` bytes.
            unsafe { copy_wc_avx2(src.as_ptr(), dst.as_mut_ptr(), len) };
            return;
        }
    }
    dst[..len].copy_from_slice(&src[..len]);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_wc_avx2(mut src: *const u8, mut dst: *mut u8, mut len: usize) {
    use std::arch::x86_64::{__m256i, _mm256_loadu_si256, _mm256_storeu_si256};

    while len >= 128 {
        // SAFETY: `len >= 128`, unaligned load/store instructions accept any alignment.
        unsafe {
            let v0 = _mm256_loadu_si256(src as *const __m256i);
            let v1 = _mm256_loadu_si256(src.add(32) as *const __m256i);
            let v2 = _mm256_loadu_si256(src.add(64) as *const __m256i);
            let v3 = _mm256_loadu_si256(src.add(96) as *const __m256i);
            _mm256_storeu_si256(dst as *mut __m256i, v0);
            _mm256_storeu_si256(dst.add(32) as *mut __m256i, v1);
            _mm256_storeu_si256(dst.add(64) as *mut __m256i, v2);
            _mm256_storeu_si256(dst.add(96) as *mut __m256i, v3);
            src = src.add(128);
            dst = dst.add(128);
        }
        len -= 128;
    }
    while len >= 32 {
        // SAFETY: `len >= 32`.
        unsafe {
            let v = _mm256_loadu_si256(src as *const __m256i);
            _mm256_storeu_si256(dst as *mut __m256i, v);
            src = src.add(32);
            dst = dst.add(32);
        }
        len -= 32;
    }
    if len > 0 {
        // SAFETY: `len` remaining bytes valid in both `src` and `dst`.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
    }
}

/// Since the last frame-rate line, reads of title memory that went through
/// the kernel, by why, as (reads, bytes): 0 into title memory (a title
/// buffer copy), 1 unused, 2 the runtime was changing the
/// range's mapping, 3 the guards' lock was held, 4 view memory the guards
/// know but do not hold read-only now, 5 memory the guards do not keep.
pub(crate) static NOT_IN_PLACE: [[std::sync::atomic::AtomicU64; 2]; 6] =
    [const { [const { std::sync::atomic::AtomicU64::new(0) }; 2] }; 6];

/// Counts a read the kernel does, `why` as in [`NOT_IN_PLACE`].
pub(crate) fn not_in_place(why: usize, len: usize) {
    NOT_IN_PLACE[why][0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    NOT_IN_PLACE[why][1].fetch_add(len as u64, std::sync::atomic::Ordering::Relaxed);
}

/// How a copy or fill step's first read of title memory went
/// ([`step`]); the index of a row of [`STEPS`].
pub(crate) mod how {
    /// In place: views the runtime mapped show every byte ([`super::read`]).
    pub(crate) const VIEWS: u8 = 0;
    /// In place by the guards' rule (blocks read-only by our hand).
    pub(crate) const GUARDS: u8 = 1;
    /// Done on the card (`host::copy_late`, `host::fill_late`): no
    /// read on the CPU.
    #[cfg(feature = "diagnostics")]
    pub(crate) const CARD: u8 = 2;
    /// Through the kernel: the destination is title memory (a title buffer
    /// copy on the CPU), which is only written through it.
    pub(crate) const TITLE_DST: u8 = 3;
    /// Through the kernel: views do not show every byte and the guards'
    /// rule says no.
    pub(crate) const NOT_SHOWN: u8 = 4;
    /// Through the kernel: the runtime was changing the range's mapping.
    pub(crate) const CHANGING: u8 = 5;
    /// Through the kernel: the copy in place faulted (expected never).
    pub(crate) const FAULTED: u8 = 6;
    /// In place: the source lies whole in a heap of the title's committed
    /// at its reservation, for the run ([`super::read`]).
    pub(crate) const HEAPS: u8 = 7;
    /// No read of title memory (nothing to copy, or a diagnostics copy
    /// mode).
    pub(crate) const NONE: u8 = 8;
    #[cfg(feature = "diagnostics")]
    pub(crate) const N: usize = 9;
}

/// Outside a step.
const NOT_STEP: u8 = u8::MAX;

thread_local! {
    /// In a copy or fill step: [`how::NONE`] until its first read says how
    /// it went; [`NOT_STEP`] outside one.
    static STEP: std::cell::Cell<u8> = const { std::cell::Cell::new(NOT_STEP) };
}

/// While it lives, reads of title memory on this thread are a copy or
/// fill step's ([`step`]).
pub(crate) struct Step(());

impl Step {
    /// How the step's first read went ([`how`]).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn how(&self) -> u8 {
        STEP.with(|s| s.get())
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        STEP.with(|s| s.set(NOT_STEP));
    }
}

/// Reads of title memory on this thread are a copy or fill step's until
/// what it returns is dropped.
pub(crate) fn step() -> Step {
    STEP.with(|s| s.set(how::NONE));
    Step(())
}

/// Notes how a read went, if it is a step's first.
pub(crate) fn step_read(how: u8) {
    STEP.with(|s| {
        if s.get() == how::NONE {
            s.set(how);
        }
    });
}

/// Diagnostics: copy and fill steps since the last line, by producer
/// (`crate::host::StepFrom`) and [`how`] their first read went, as
/// (steps, bytes).
#[cfg(feature = "diagnostics")]
static STEPS: [[[std::sync::atomic::AtomicU64; 2]; how::N]; crate::host::StepFrom::N] =
    [const { [const { [const { std::sync::atomic::AtomicU64::new(0) }; 2] }; how::N] }; crate::host::StepFrom::N];

/// Diagnostics: counts a step of `from` of `len` bytes that went `how`.
#[cfg(feature = "diagnostics")]
pub(crate) fn count_step(from: crate::host::StepFrom, how: u8, len: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let row = &STEPS[from as usize][usize::from(how).min(how::N - 1)];
    row[0].fetch_add(1, Relaxed);
    row[1].fetch_add(len as u64, Relaxed);
}

/// Diagnostics: the steps' lines, one per producer that made steps, per
/// frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn steps_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    for from in crate::host::StepFrom::ALL {
        let r: Vec<[f64; 2]> = STEPS[from as usize]
            .iter()
            .map(|r| [r[0].swap(0, Relaxed) as f64 / frames, r[1].swap(0, Relaxed) as f64 / 1e6 / frames])
            .collect();
        let (steps, mb) = r.iter().fold((0.0, 0.0), |(n, b), r| (n + r[0], b + r[1]));
        if steps == 0.0 {
            continue;
        }
        let kernel: f64 = [how::TITLE_DST, how::NOT_SHOWN, how::CHANGING, how::FAULTED]
            .iter()
            .map(|&h| r[usize::from(h)][0])
            .sum();
        let f = |h: u8| {
            let r = r[usize::from(h)];
            format!("{:.0} ({:.2} MB)", r[0], r[1])
        };
        tracing::debug!(
            "  copy and fill steps per frame, {}: {steps:.0} steps, {mb:.2} MB; in place by the runtime's views {}, \
             by the guards' rule {}, in a heap committed at its reservation {}; on the card {}; through the kernel {kernel:.0}: the destination title memory {}, \
             views not showing every byte {}, the runtime changing the mapping {}, the copy in place faulted {}; \
             no read {}",
            from.name(),
            f(how::VIEWS),
            f(how::GUARDS),
            f(how::HEAPS),
            f(how::CARD),
            f(how::TITLE_DST),
            f(how::NOT_SHOWN),
            f(how::CHANGING),
            f(how::FAULTED),
            f(how::NONE),
        );
    }
}

/// Copies `len` bytes of title memory at `src` to `dst` with the routine's
/// one instruction and nothing asked first: for a source the caller knows
/// committed (the fed heap's memory, `crate::heapfeed`, shown whole by the
/// runtime's views when its card buffer was made, and reserved for the
/// run), or for one that may be gone, where a failed read is the answer
/// (a piece's system copy in the streaming allocator's arena, read by the
/// rectangle expansion or packed-index scan). BVH/RT also reads the
/// main image's registered data sections. False if a page
/// faulted (the vectored handler's backstop; part of `dst` may be
/// written): the caller then reads through the kernel or gives up. `dst`
/// is mapped writable memory of ours of `len` bytes.
pub(crate) fn copy_known(src: *const u8, dst: *mut u8, len: usize) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        if !install() {
            return false;
        }
        // SAFETY: `dst` is the caller's mapped writable memory of `len`
        // bytes; a fault reading the source goes to the failure return.
        unsafe { larp_read_in_place(dst, src, len, avx2_flag()) == 0 }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (src, dst, len);
        false
    }
}

/// Copies `len` bytes of title memory at `src` to `dst` in place; false if
/// it did not (the source is not known readable, the runtime is changing
/// the range's mapping, or reads in place are off): the caller then reads
/// through the kernel. `dst` is mapped writable memory of ours of `len`
/// bytes.
///
/// A source that views the runtime mapped show whole is read in place,
/// whoever reads it. The guards' rule
/// ([`crate::watch::read_only_why`]) knows readable only what they made
/// read-only themselves; memory nothing guards would go to the kernel. A
/// view the runtime mapped and told of (`crate::titleviews::title_memory_view`) is
/// committed (`xmem` commits a reserved section's pages before it tells;
/// under Wine the section is committed whole) and read-write, or read-only
/// by the guards' hand; it stays so until the runtime changes the mapping,
/// which it does only under [`crate::watch::title_memory_remapping`] and
/// after taking the view out of the table
/// ([`crate::watch::title_memory_remapped`]). The read holds
/// [`crate::watch::title_memory_reading_now`] across the question and the
/// copy, so a view found there stays mapped until the bytes are read.
///
/// What it assumes, as the guards do: the title changes view memory's
/// mapping and protection only through the runtime. If not, the copy
/// faults, the vectored handler sends it to the failure return, and the
/// kernel reads the range (counted as "the copy faulted").
pub(crate) fn read(src: *const u8, dst: *mut u8, len: usize) -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        if !install() {
            return false;
        }
        // A heap the title committed at its reservation: no view of the
        // runtime's, so nothing there is remapped or guarded and neither is
        // asked.
        if crate::regions::in_committed_heap(src as usize, len) {
            // SAFETY: `dst` is the caller's mapped writable memory of `len`
            // bytes; the source is committed readable memory of the
            // title's for the run (a fault goes to the failure return).
            let done = crate::vmcalls::timed(
                || unsafe { larp_read_in_place(dst, src, len, avx2_flag()) } == 0,
                |_| crate::vmcalls::Vm::ReadInPlace,
            );
            step_read(if done { how::HEAPS } else { how::FAULTED });
            return done;
        }
        // While the runtime cannot change what the range shows; if it is
        // changing it now, the kernel reads it (and waits for it there).
        let Some(_held) = crate::watch::title_memory_reading_now(src as usize, len) else {
            not_in_place(2, len);
            step_read(how::CHANGING);
            return false;
        };
        // A source that views the runtime mapped show whole, asked while
        // the mapping holds still: a step's or any other reader's.
        let shown = crate::titleviews::shown(src as usize, len);
        let taken = if shown {
            how::VIEWS
        } else {
            // Known readable, asked while the mapping holds still.
            let why = crate::watch::read_only_why(src as usize, len);
            if why != 0 {
                not_in_place(2 + usize::from(why), len);
                step_read(how::NOT_SHOWN);
                return false;
            }
            how::GUARDS
        };
        // SAFETY: `dst` is the caller's mapped writable memory of `len`
        // bytes; the source's pages are committed and read-only by our
        // hand, or shown by views the runtime mapped committed, and stay
        // committed while `_held` is held.
        let done = crate::vmcalls::timed(
            || unsafe { larp_read_in_place(dst, src, len, avx2_flag()) } == 0,
            |_| crate::vmcalls::Vm::ReadInPlace,
        );
        step_read(if done { taken } else { how::FAULTED });
        done
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (src, dst, len);
        false
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::{copy_known, copy_wc};

    #[test]
    fn copy_known_and_copy_wc_match_across_small_unaligned_and_large_sizes() {
        let mut src_buf = vec![0u8; 16_384 + 64];
        for (i, b) in src_buf.iter_mut().enumerate() {
            *b = ((i * 131 + 17) & 0xff) as u8;
        }
        let sizes = [0usize, 1, 7, 15, 31, 32, 33, 63, 127, 128, 129, 160, 163, 255, 256, 257, 1024, 4096, 8197, 16_384];
        for &src_off in &[0usize, 1, 3, 15, 31] {
            for &dst_off in &[0usize, 1, 5, 16] {
                for &len in &sizes {
                    let mut dst_buf = vec![0xA5u8; dst_off + len + 16];
                    let ok = copy_known(
                        unsafe { src_buf.as_ptr().add(src_off) },
                        unsafe { dst_buf.as_mut_ptr().add(dst_off) },
                        len,
                    );
                    assert!(ok, "copy_known failed for len={len}, src_off={src_off}, dst_off={dst_off}");
                    assert_eq!(&dst_buf[dst_off..dst_off + len], &src_buf[src_off..src_off + len]);
                    assert!(dst_buf[..dst_off].iter().all(|&b| b == 0xA5));
                    assert!(dst_buf[dst_off + len..].iter().all(|&b| b == 0xA5));

                    let mut wc_buf = vec![0x5Au8; dst_off + len + 16];
                    copy_wc(&src_buf[src_off..src_off + len], &mut wc_buf[dst_off..dst_off + len]);
                    assert_eq!(&wc_buf[dst_off..dst_off + len], &src_buf[src_off..src_off + len]);
                    assert!(wc_buf[..dst_off].iter().all(|&b| b == 0x5A));
                    assert!(wc_buf[dst_off + len..].iter().all(|&b| b == 0x5A));
                }
            }
        }
    }

    #[test]
    fn copy_known_recovers_from_faults_in_both_small_and_avx2_paths() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
            VirtualProtect,
        };

        // Small (< 128 B) fault on null source.
        let mut small_dst = [0u8; 64];
        assert!(!copy_known(std::ptr::null(), small_dst.as_mut_ptr(), small_dst.len()));

        // Large (>= 128 B) fault on null source (hits AVX2 loop immediately).
        let mut large_dst = vec![0u8; 512];
        assert!(!copy_known(std::ptr::null(), large_dst.as_mut_ptr(), large_dst.len()));

        // Reserve 2 pages: first page readable, second page PAGE_NOACCESS, so the
        // AVX2 128 B loop copies valid bytes then faults mid-loop on page 2.
        const PAGE: usize = 4096;
        // SAFETY: reserving two private pages for the duration of this test.
        let base = unsafe { VirtualAlloc(std::ptr::null(), PAGE * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!base.is_null());
        unsafe {
            std::ptr::write_bytes(base.cast::<u8>(), 0x3C, PAGE);
            let mut old = 0u32;
            let ok = VirtualProtect(base.cast::<u8>().add(PAGE).cast(), PAGE, PAGE_NOACCESS, &mut old);
            assert_ne!(ok, 0);
        }

        let mut dst = vec![0u8; PAGE * 2];
        // Straddling valid page into PAGE_NOACCESS faults in the AVX2 loop and recovers cleanly.
        assert!(!copy_known(base.cast::<u8>(), dst.as_mut_ptr(), PAGE * 2));
        // Reading strictly the valid first page succeeds via AVX2.
        assert!(copy_known(base.cast::<u8>(), dst.as_mut_ptr(), PAGE));
        assert!(dst[..PAGE].iter().all(|&b| b == 0x3C));

        // SAFETY: freeing the test pages allocated above.
        unsafe {
            let _ = VirtualFree(base, 0, MEM_RELEASE);
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    fn c_simd_hot_kernels_match_scalar_bit_for_bit() {
        use super::{c_bufobj_dirty_spans, c_decode_table_run, c_first_diff, c_last_diff, c_simd_enabled, copy_wc};
        if !c_simd_enabled() {
            return;
        }
        // 1. copy_wc_nt across small, medium, NT-threshold, unaligned src/dst, and 64 KiB.
        for &len in &[0usize, 1, 31, 32, 127, 128, 129, 255, 4095, 4096, 4097, 8199, 65536] {
            for &dst_off in &[0usize, 1, 13, 31] {
                let src: Vec<u8> = (0..len + 17).map(|i| ((i * 73 + 19) & 0xFF) as u8).collect();
                let mut dst = vec![0xAAu8; len + dst_off + 16];
                copy_wc(&src[3..3 + len], &mut dst[dst_off..dst_off + len]);
                assert_eq!(&dst[dst_off..dst_off + len], &src[3..3 + len], "copy_wc mismatch len={len} off={dst_off}");
                assert!(dst[..dst_off].iter().all(|&b| b == 0xAA));
                assert!(dst[dst_off + len..].iter().all(|&b| b == 0xAA));
            }
        }

        // 2. first_diff & last_diff across edge lengths and every single-byte position.
        for &len in &[0usize, 1, 31, 32, 33, 127, 128, 129, 256, 300] {
            let a: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(37) ^ 0x5A) as u8).collect();
            let mut b = a.clone();
            assert_eq!(c_first_diff(&a, &b), None);
            assert_eq!(c_last_diff(&a, &b), None);
            for pos in 0..len {
                b[pos] ^= 0x01;
                assert_eq!(c_first_diff(&a, &b), Some(pos), "first_diff len={len} pos={pos}");
                assert_eq!(c_last_diff(&a, &b), Some(pos), "last_diff len={len} pos={pos}");
                b[pos] ^= 0x01;
            }
            if len >= 2 {
                b[0] ^= 0x80;
                b[len - 1] ^= 0x40;
                assert_eq!(c_first_diff(&a, &b), Some(0));
                assert_eq!(c_last_diff(&a, &b), Some(len - 1));
            }
        }

        // 3. decode_table_run across 0..73 entries.
        for n in [0usize, 1, 7, 8, 9, 15, 16, 23, 64, 73] {
            let words: Vec<u32> = (0..n)
                .map(|i| (((i * 19 + 3) as u32 & 0x3FF) << 16) | 0xBEEF)
                .collect();
            let class_bits = 2u32 << 16;
            let mut out = vec![0u32; n];
            let max_c = unsafe { c_decode_table_run(words.as_ptr(), out.as_mut_ptr(), n, class_bits) };
            let mut expected = Vec::with_capacity(n);
            let mut max_ref = 0u32;
            for &w in &words {
                let idx = (w >> 16) & 0x3FF;
                max_ref = max_ref.max(idx);
                expected.push(idx | class_bits);
            }
            assert_eq!(max_c, max_ref, "decode_table_run max mismatch n={n}");
            assert_eq!(out, expected, "decode_table_run out mismatch n={n}");
        }

        // 4. bufobj_dirty_spans matches scalar across sparse, coalesced, and tail diffs.
        let len = 4096 + 77;
        let prev = vec![0x11u8; len];
        let mut cur = prev.clone();
        let mut got = Vec::new();
        assert!(c_bufobj_dirty_spans(&prev, &cur, &mut got));
        assert!(got.is_empty());

        cur[10] ^= 1;
        cur[512 + 3] ^= 1; // 1-block gap -> coalesces with [0, 256) into [0, 768)
        cur[2048 + 5] ^= 1;
        cur[len - 1] ^= 1; // tail block
        got.clear();
        assert!(c_bufobj_dirty_spans(&prev, &cur, &mut got));
        assert_eq!(got, vec![(0, 768), (2048, 2304), (4096, len)]);
    }
}
