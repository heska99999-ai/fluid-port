use super::*;
use std::ffi::c_void;
use std::mem::size_of;

const VTBL_SLOTS: usize = size_of::<ID3D12GraphicsCommandList7_Vtbl>() / size_of::<*const ()>();
const SLOT_ADD_REF: usize = 1;
const SLOT_RELEASE: usize = 2;

#[repr(C)]
struct MockD3D12List {
    vtbl: *const [*const (); VTBL_SLOTS],
    refs: AtomicU32,
}

unsafe extern "system" fn mock_add_ref(this: *mut c_void) -> u32 {
    let obj = unsafe { &*this.cast::<MockD3D12List>() };
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn mock_release(this: *mut c_void) -> u32 {
    let obj = unsafe { &*this.cast::<MockD3D12List>() };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(unsafe { Box::from_raw(this.cast::<MockD3D12List>()) });
    }
    prev - 1
}

unsafe extern "system" fn mock_unexpected(_this: *mut c_void) -> usize {
    0
}

const fn build_mock_vtbl() -> [*const (); VTBL_SLOTS] {
    let mut t = [mock_unexpected as *const (); VTBL_SLOTS];
    t[SLOT_ADD_REF] = mock_add_ref as *const ();
    t[SLOT_RELEASE] = mock_release as *const ();
    t
}

#[repr(C)]
struct SyncVtbl([*const (); VTBL_SLOTS]);
unsafe impl Sync for SyncVtbl {}

static MOCK_VTBL: SyncVtbl = SyncVtbl(build_mock_vtbl());

pub(super) fn mock_host_list() -> HostList {
    let raw = Box::into_raw(Box::new(MockD3D12List {
        vtbl: &raw const MOCK_VTBL.0,
        refs: AtomicU32::new(2),
    }));
    let list = unsafe { ID3D12GraphicsCommandList::from_raw(raw.cast()) };
    let list7 = unsafe { ID3D12GraphicsCommandList7::from_raw(raw.cast()) };
    HostList {
        list,
        list7,
        compute: false,
        deferred: Mutex::default(),
        held_lately: Default::default(),
        scratch: Mutex::default(),
        named: Mutex::default(),
        entries: Mutex::default(),
        away: Mutex::default(),
        has_away: std::sync::atomic::AtomicBool::new(false),
        has_barrier: std::sync::atomic::AtomicBool::new(false),
        title: false,
        dirty: std::sync::atomic::AtomicBool::new(false),
        twins: Mutex::default(),
        pass_state: std::sync::atomic::AtomicBool::new(false),
        uses_changed: std::sync::atomic::AtomicU64::new(0),
        texture_writes: std::sync::atomic::AtomicU64::new(0),
        prelude: OnceLock::new(),
        behind: OnceLock::new(),
        leases: Mutex::new([None, None, None]),
        pipelines: Mutex::default(),
        budget: OnceLock::new(),
        card_budget: OnceLock::new(),
        indirect_args: Mutex::default(),
        card_constants: Mutex::default(),
        card_reads: Mutex::default(),
        rt_read: std::sync::atomic::AtomicBool::new(false),
        rt_write: std::sync::atomic::AtomicBool::new(false),
        repeat: std::sync::atomic::AtomicU8::new(0),
        hudless: std::sync::atomic::AtomicU64::new(0),
        card_fills: Mutex::default(),
        card_declared: Mutex::default(),
        card_closed: Mutex::default(),
        id: std::sync::atomic::AtomicU64::new(fresh_id()),
        refresh_epoch: std::sync::atomic::AtomicU64::new(0),
        bind_epoch: std::sync::atomic::AtomicU64::new(0),
        _alive: Counted::new(),
        queries: crate::query::OnList::default(),
        zones: crate::cardzones::OnList::default(),
        notes: Mutex::default(),
        #[cfg(feature = "diagnostics")]
        stamps: OnceLock::new(),
        #[cfg(feature = "diagnostics")]
        barrier_marks: Mutex::default(),
    }
}

#[test]
fn skippable_after_steps_guards_barriers_queries_and_preserves_untouched() {
    let mut host_list = mock_host_list();
    assert!(!host_list.is_title());
    assert!(host_list.untouched());
    assert!(host_list.skippable_after_steps());

    host_list.mark_title();
    assert!(host_list.is_title());

    // Buffer/global barriers guard `skippable_after_steps()` without altering
    // `untouched()` (so `list.rs` cut/end_at_write/taking keep main's semantics).
    host_list.noted_barrier();
    assert!(host_list.untouched());
    assert!(!host_list.skippable_after_steps());

    host_list.clear();
    assert!(host_list.skippable_after_steps());

    // Occlusion query activity guards `skippable_after_steps()` without altering
    // `untouched()`, and clears on query reset.
    host_list.queries().mark_touched_for_test();
    assert!(host_list.untouched());
    assert!(!host_list.skippable_after_steps());

    crate::query::reset(&host_list);
    assert!(host_list.skippable_after_steps());
}

#[test]
fn sent_objects_dedupes_reuses_handles_reentrancy_panic_and_reuse_bound() {
    // Unused guard never allocates or borrows TLS.
    {
        let _empty = super::SentObjects::new();
    }

    // Dedupe across multiple lists in one submission.
    let list_a = [0x1000usize, 0x2000, 0x1000];
    let list_b = [0x2000usize, 0x3000];
    let mut seen = Vec::new();
    {
        let mut sent = super::SentObjects::new();
        for &id in list_a.iter().chain(list_b.iter()) {
            if sent.insert(id) {
                seen.push(id);
            }
        }
    }
    assert_eq!(seen, vec![0x1000, 0x2000, 0x3000]);

    // Capacity is retained in TLS (zero realloc on steady-state reuse) and cleared.
    let tls_cap = super::SENT_OBJECTS.with(|c| {
        let s = c.borrow();
        assert!(s.is_empty());
        s.capacity()
    });
    assert!(tls_cap >= 3, "expected retained capacity across submissions, got {tls_cap}");

    // Re-entrancy inside callbacks never panics on RefCell borrow and isolates sets.
    {
        let mut outer = super::SentObjects::new();
        assert!(outer.insert(0x4000));
        {
            let mut inner = super::SentObjects::new();
            assert!(inner.insert(0x4000));
        }
        assert!(!outer.insert(0x4000));
    }

    // Panic while guard is live drops the dirty set instead of polluting TLS.
    let panicked = std::panic::catch_unwind(|| {
        let mut sent = super::SentObjects::new();
        assert!(sent.insert(0xDEAD));
        panic!("simulated callback panic");
    });
    assert!(panicked.is_err());
    {
        let mut sent = super::SentObjects::new();
        assert!(sent.insert(0xDEAD));
    }

    // Oversized capacity above KEEP_BYTES is dropped by `Reuse::reuse()`.
    let over_limit = (super::KEEP_BYTES / std::mem::size_of::<usize>()) + 1024;
    {
        let mut sent = super::SentObjects::new();
        assert!(sent.insert(0x1));
        sent.0.as_mut().unwrap().reserve(over_limit);
        assert!(sent.0.as_ref().unwrap().capacity() * std::mem::size_of::<usize>() > super::KEEP_BYTES);
    }
    let trimmed_cap = super::SENT_OBJECTS.with(|c| c.borrow().capacity());
    assert_eq!(trimmed_cap, 0, "expected Reuse::reuse() to drop allocation > KEEP_BYTES");
}

#[test]
fn sysmenu_filter_blocks_bare_alt_f10_and_preserves_chords() {
    const SC_CLOSE: usize = 0xF060;
    const VK_RETURN: usize = 0x0D;
    const VK_MENU: usize = 0x12;
    const VK_F10: usize = 0x79;

    // Bare Alt/F10 release opens Windows' modal menu loop (lparam == 0).
    assert!(should_swallow_sysmenu(WM_SYSCOMMAND, SC_KEYMENU as usize, 0));
    // Low 4 bits of wParam on WM_SYSCOMMAND are reserved by Windows.
    assert!(should_swallow_sysmenu(WM_SYSCOMMAND, (SC_KEYMENU as usize) | 0x000F, 0));
    assert!(should_swallow_sysmenu(WM_SYSKEYUP, VK_MENU, 0));
    assert!(should_swallow_sysmenu(WM_SYSKEYUP, VK_F10, 0));

    // Alt+Space / Alt+letter pass a nonzero character code in lparam.
    assert!(!should_swallow_sysmenu(WM_SYSCOMMAND, SC_KEYMENU as usize, b' ' as isize));
    assert!(!should_swallow_sysmenu(WM_SYSCOMMAND, SC_KEYMENU as usize, b'F' as isize));

    // Non-menu system commands (Alt+F4) and other syskeys (Alt+Enter) pass through.
    assert!(!should_swallow_sysmenu(WM_SYSCOMMAND, SC_CLOSE, 0));
    assert!(!should_swallow_sysmenu(WM_SYSKEYUP, VK_RETURN, 0));
}
