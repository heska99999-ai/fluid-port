//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Every optimization defaults to ON; set `<FLAG>=0` or `<FLAG>=off` to
//! disable it for A/B testing without rebuilding.

use std::sync::OnceLock;

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = flag_on(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Whether a flag's value leaves its optimization on: unset, or anything but
/// `0` / `off`. The value is trimmed first: `set LARP_OPT_COPY_BATCH=0 ` in a
/// `.cmd` keeps the space, and the switch must still turn the path off.
fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_FAST_HEAP_TABLES", "fast heap table cache")
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

#[inline]
pub(crate) fn opt_skip_untouched_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_SKIP_UNTOUCHED_LISTS",
        "skip submitting untouched title command lists",
    )
}

/// `LARP_UPLOAD_PRERESERVE=N` (off by default): N heaps, 1 to 16 (`=1` is one heap, not "on"); a switch
/// word that is not a number (`on`, `true`) reads as 6. N heaps of upload memory are made when the
/// host starts, and `put_back` never releases one while that leaves fewer than N, so no `CreateHeap`
/// of 128 MiB (50 to 80 ms in the queue) falls in the middle of a scene.
#[inline]
pub(crate) fn upload_prereserve() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let v = std::env::var("LARP_UPLOAD_PRERESERVE").unwrap_or_default();
        match v.trim().parse::<usize>() {
            Ok(n) => n.min(16),
            Err(_) if larp_core::switch::on("LARP_UPLOAD_PRERESERVE") => 6,
            Err(_) => 0,
        }
    })
}

/// `LARP_OPT_RECORD_PRIORITY` (from upstream `#3751` / Neo `0207`):
/// raises the title's command-list recording threads from `NORMAL` to
/// `THREAD_PRIORITY_HIGHEST` so the title's 14 `HIGHEST` job threads do not
/// starve recording on `<=8`-core (`<=16` logical thread) CPUs.
///
/// Modes: `0` = off, `1` = on (default on `<=16` logical CPUs), `2` = `ab`
/// (alternates every 5 s frame-rate line for in-run A/B measurement).
static RECORD_PRIORITY: OnceLock<u8> = OnceLock::new();

fn record_priority_mode(value: Option<&str>, logical_cpus: usize) -> u8 {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => 1,
        Some("ab") => 2,
        Some("0" | "off" | "false" | "no") => 0,
        _ => u8::from(logical_cpus <= 16),
    }
}

#[inline]
pub(crate) fn opt_record_priority() -> u8 {
    *RECORD_PRIORITY.get_or_init(|| {
        let logical = std::thread::available_parallelism().map_or(16, usize::from);
        let mode = record_priority_mode(std::env::var("LARP_OPT_RECORD_PRIORITY").ok().as_deref(), logical);
        tracing::info!(
            mode,
            logical,
            "perf: title recording threads at HIGHEST priority (LARP_OPT_RECORD_PRIORITY; default on for <=16 logical CPUs, 0/off disables, ab alternates)"
        );
        mode
    })
}

#[inline]
pub(crate) fn record_priority_if_read() -> u8 {
    RECORD_PRIORITY.get().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{flag_on, record_priority_mode};
    use std::ffi::OsStr;

    #[test]
    fn record_priority_defaults_on_for_8_cores_and_honors_overrides() {
        assert_eq!(record_priority_mode(None, 16), 1);
        assert_eq!(record_priority_mode(None, 12), 1);
        assert_eq!(record_priority_mode(None, 24), 0);
        assert_eq!(record_priority_mode(Some("0"), 16), 0);
        assert_eq!(record_priority_mode(Some(" off "), 16), 0);
        assert_eq!(record_priority_mode(Some("1"), 24), 1);
        assert_eq!(record_priority_mode(Some("on"), 24), 1);
        assert_eq!(record_priority_mode(Some("AB"), 16), 2);
    }

    #[test]
    fn unset_or_other_values_leave_the_optimization_on() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new(""))));
    }

    #[test]
    fn zero_or_off_turn_it_off_even_with_spaces() {
        for v in ["0", "off", "OFF", "Off", "0 ", " 0", "off ", "\t0\r\n"] {
            assert!(
                !flag_on(Some(OsStr::new(v))),
                "{v:?} should turn the flag off"
            );
        }
    }
}
