//! Mesh pipeline first-draw JIT warming (`LARP_MESH_WARM`, from `dsvk/bandaid`
//! commit `a0dd1ec`).
//!
//! NVIDIA drivers defer final mesh-shader JIT compilation from
//! `CreatePipelineState` until the first `DispatchMesh` referencing the PSO,
//! which otherwise stalls a render thread for 0.8-2.9 s on first draw in play.
//! Recording a minimal `DispatchMesh(1, 1, 1)` into a throwaway, unexecuted
//! command list on the compile worker triggers driver JIT off the render thread.
//! The command list is closed and its allocator immediately reset without ever
//! submitting to any GPU queue.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, ID3D12CommandAllocator, ID3D12GraphicsCommandList,
    ID3D12GraphicsCommandList6,
};
use windows::core::Interface;

use super::super::host::HostPipeline;

/// Default ON; `0`, `off`, `false`, or `no` disables mesh PSO warming.
pub(super) fn parse_enabled(value: Option<&str>) -> bool {
    !value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_enabled(std::env::var("LARP_MESH_WARM").ok().as_deref());
        tracing::info!(
            on,
            "pipelines: mesh PSO first-draw JIT warming on compile workers (LARP_MESH_WARM=0 to disable)"
        );
        on
    })
}

/// Pure gate deciding whether a newly created PSO should be warmed now.
pub(super) fn should_warm(is_mesh: bool, enabled: bool, on_worker: bool, holding: bool) -> bool {
    is_mesh && enabled && on_worker && !holding
}

struct WarmSlot {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
}

thread_local! {
    /// Set on pipeline compile worker threads so title render threads never
    /// allocate throwaway warm lists.
    static WORKER_THREAD: Cell<bool> = const { Cell::new(false) };
    /// Per-worker throwaway direct command allocator + list, never executed.
    static WARM_SLOT: RefCell<Option<WarmSlot>> = const { RefCell::new(None) };
}

/// Marks the calling thread as a pipeline compile worker eligible for mesh
/// warming.
pub(super) fn set_worker_thread() {
    WORKER_THREAD.set(true);
}

/// Mesh pipelines warmed, and their cumulative microseconds.
static WARMED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Records a minimal unexecuted `DispatchMesh(1, 1, 1)` for `p` on the compile
/// worker when `p` is a kept mesh pipeline created after the menu hold.
pub(super) fn maybe_warm(p: &HostPipeline, holding: bool) {
    if !should_warm(p.mesh, enabled(), WORKER_THREAD.get(), holding) {
        return;
    }
    // Defensive null checks on underlying COM pointers.
    if p.root.as_raw().is_null() || p.pso.as_raw().is_null() {
        return;
    }
    let Some(host) = crate::host::host() else {
        return;
    };
    if host.device.as_raw().is_null() {
        return;
    }
    let began = Instant::now();
    let warmed = WARM_SLOT.with_borrow_mut(|slot| {
        let active = match slot.take() {
            Some(existing) => {
                // SAFETY: `existing.list` was closed and never submitted, and
                // `existing.allocator` was reset before storing.
                if unsafe { existing.list.Reset(&existing.allocator, None) }.is_ok() {
                    existing
                } else {
                    // Allocator/list unusable (e.g. device removed); drop cleanly.
                    return false;
                }
            }
            None => {
                // SAFETY: plain COM object creation on live host device.
                let Ok(allocator) =
                    (unsafe { host.device.CreateCommandAllocator::<ID3D12CommandAllocator>(D3D12_COMMAND_LIST_TYPE_DIRECT) })
                else {
                    return false;
                };
                // SAFETY: `allocator` is a freshly created direct allocator on `host.device`.
                let Ok(list) = (unsafe {
                    host.device.CreateCommandList::<_, _, ID3D12GraphicsCommandList>(
                        0,
                        D3D12_COMMAND_LIST_TYPE_DIRECT,
                        &allocator,
                        None,
                    )
                }) else {
                    return false;
                };
                WarmSlot { allocator, list }
            }
        };

        // SAFETY: `active.list` is open, `p.root` and `p.pso` are live non-null
        // COM interfaces, and the list is closed and never executed on any queue.
        let dispatched = unsafe {
            active.list.SetGraphicsRootSignature(&p.root);
            active.list.SetPipelineState(&p.pso);
            let did = if let Ok(l6) = active.list.cast::<ID3D12GraphicsCommandList6>() {
                l6.DispatchMesh(1, 1, 1);
                true
            } else {
                false
            };
            let closed = active.list.Close().is_ok();
            // Never executed on GPU, so the allocator can be reset immediately to
            // keep its footprint minimal.
            let reset_ok = closed && active.allocator.Reset().is_ok();
            if reset_ok {
                *slot = Some(active);
            }
            did && closed
        };
        dispatched
    });

    if warmed {
        let elapsed = began.elapsed();
        WARMED[0].fetch_add(1, Ordering::Relaxed);
        WARMED[1].fetch_add(elapsed.as_micros() as u64, Ordering::Relaxed);
        let n = WARMED[0].load(Ordering::Relaxed);
        if n <= 16 || n.is_power_of_two() {
            tracing::info!(
                warmed = n,
                ms_so_far = WARMED[1].load(Ordering::Relaxed) / 1000,
                this_ms = elapsed.as_millis() as u64,
                "pipelines: warmed mesh PSO via unexecuted DispatchMesh on compile worker (LARP_MESH_WARM)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_warm_defaults_on_and_respects_kill_switch() {
        assert!(parse_enabled(None));
        assert!(parse_enabled(Some("")));
        assert!(parse_enabled(Some("1")));
        assert!(parse_enabled(Some(" 1 ")));
        assert!(parse_enabled(Some("on")));
        assert!(parse_enabled(Some("true")));
        for off in ["0", " 0 ", "off", "OFF", "false", "False", "no", "NO"] {
            assert!(!parse_enabled(Some(off)), "{off:?} must disable LARP_MESH_WARM");
        }
    }

    #[test]
    fn should_warm_only_for_mesh_pipelines_on_workers_after_hold() {
        assert!(should_warm(true, true, true, false));
        assert!(!should_warm(false, true, true, false));
        assert!(!should_warm(true, false, true, false));
        assert!(!should_warm(true, true, false, false));
        assert!(!should_warm(true, true, true, true));
    }
}
