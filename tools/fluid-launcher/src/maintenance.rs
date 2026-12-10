//! NVIDIA driver profile management (status + UAC-elevated apply/remove),
//! cache/save footprint inspection, 1-click `data\` save backup, `zip-logs`,
//! and folder shortcuts.

use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::config::LauncherConfig;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize)]
pub struct NvProfileStatus {
    pub available: bool,
    pub shader_heap_ok: bool,
    pub shader_heap_label: String,
    pub dxcache_supported: bool,
    pub dxcache_isolated: bool,
    pub dxcache_dir: Option<String>,
    pub dxcache_label: String,
    pub raw_output: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StorageEntry {
    pub path: String,
    pub exists: bool,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupItem {
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MaintenanceSummary {
    pub cache_total: StorageEntry,
    pub pipeline_cache: StorageEntry,
    pub data_saves: StorageEntry,
    pub logs_dir: StorageEntry,
    pub backups_dir: String,
    pub backups: Vec<BackupItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupResult {
    pub destination: String,
    pub files_copied: u64,
    pub bytes_copied: u64,
}

/// Checks whether the installed `larp.exe` supports `--isolate-dxcache` (`#4660`).
pub fn supports_dxcache_isolation(larp_exe: &Path) -> bool {
    let mut cmd = Command::new(larp_exe);
    cmd.args(["nv-profile", "--help"]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let Ok(out) = cmd.output() else {
        return false;
    };
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    combined.to_ascii_lowercase().contains("isolate-dxcache")
        || combined.to_ascii_lowercase().contains("dxcache")
}

/// Queries live NVIDIA driver profile status via `larp.exe nv-profile` (no Admin needed).
pub fn check_nv_profile(cfg: &LauncherConfig) -> NvProfileStatus {
    let larp_exe = Path::new(cfg.larp_exe.trim());
    if !larp_exe.is_file() {
        return NvProfileStatus {
            available: false,
            shader_heap_ok: false,
            shader_heap_label: "larp.exe not configured".to_owned(),
            dxcache_supported: false,
            dxcache_isolated: false,
            dxcache_dir: None,
            dxcache_label: "unknown".to_owned(),
            raw_output: String::new(),
            error: Some(format!("larp.exe not found at '{}'", larp_exe.display())),
        };
    }

    let dxcache_supported = supports_dxcache_isolation(larp_exe);

    let run_query = |args: &[&str]| -> Result<std::process::Output, String> {
        let mut cmd = Command::new(larp_exe);
        cmd.args(args).current_dir(cfg.larp_root_dir());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.output()
            .map_err(|e| format!("Failed to execute larp.exe nv-profile: {e}"))
    };

    let output = match run_query(&["nv-profile"]) {
        Ok(out) if out.status.success() => out,
        Ok(first_out) => {
            // Fallback in case a future build expects an explicit `status` subcommand.
            match run_query(&["nv-profile", "status"]) {
                Ok(second) if second.status.success() => second,
                _ => first_out,
            }
        }
        Err(err) => {
            return NvProfileStatus {
                available: false,
                shader_heap_ok: false,
                shader_heap_label: "error".to_owned(),
                dxcache_supported,
                dxcache_isolated: false,
                dxcache_dir: None,
                dxcache_label: "unknown".to_owned(),
                raw_output: String::new(),
                error: Some(err),
            };
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let raw = if stdout.is_empty() {
        stderr.clone()
    } else if stderr.is_empty() {
        stdout.clone()
    } else {
        format!("{stdout}\n{stderr}")
    };

    parse_nv_profile_output(&raw, output.status.success(), dxcache_supported, &stderr)
}

/// Parses exact `larp.exe nv-profile` stdout/stderr (see `apps/larp/src/nvprofile.rs`):
/// - Unset: `dxcache dir not set (driver default)`
/// - Isolated: `dxcache dir "<path>", dxcache cap <cap>`
pub fn parse_nv_profile_output(
    raw: &str,
    success: bool,
    dxcache_supported: bool,
    stderr: &str,
) -> NvProfileStatus {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("nvapi64.dll is not on this pc") || lower.contains("no nvidia driver") {
        return NvProfileStatus {
            available: false,
            shader_heap_ok: false,
            shader_heap_label: "No NVIDIA GPU / Driver".to_owned(),
            dxcache_supported,
            dxcache_isolated: false,
            dxcache_dir: None,
            dxcache_label: "N/A".to_owned(),
            raw_output: raw.to_owned(),
            error: None,
        };
    }

    let (shader_heap_ok, shader_heap_label) = if lower.contains("2048 mib") {
        (true, "2048 MiB (Optimal)".to_owned())
    } else if lower.contains("1024 mib") {
        (true, "1024 MiB".to_owned())
    } else if lower.contains("shader heap not set") || lower.contains("512 mib") {
        (false, "512 MiB (Driver Default)".to_owned())
    } else if success && !raw.is_empty() {
        (false, "Custom / Check details".to_owned())
    } else {
        (false, "Unknown".to_owned())
    };

    let dxcache_dir = extract_quoted_after(raw, "dxcache dir ");
    let dxcache_isolated = dxcache_dir.is_some();

    let dxcache_label = if !dxcache_supported && !dxcache_isolated {
        "Not in current larp.exe (Pack 12 #4660)".to_owned()
    } else if let Some(ref dir) = dxcache_dir {
        format!("Isolated (#4660): {dir}")
    } else {
        "Shared / Driver Default".to_owned()
    };

    NvProfileStatus {
        available: success,
        shader_heap_ok,
        shader_heap_label,
        dxcache_supported: dxcache_supported || dxcache_isolated,
        dxcache_isolated,
        dxcache_dir,
        dxcache_label,
        raw_output: raw.to_owned(),
        error: if success {
            None
        } else {
            Some(if stderr.is_empty() {
                "larp.exe nv-profile returned a non-zero exit code".to_owned()
            } else {
                stderr.to_owned()
            })
        },
    }
}

/// Extracts the quoted string immediately following `marker` (case-insensitive)
/// in `raw`, preserving the original casing of the extracted value.
fn extract_quoted_after(raw: &str, marker: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let needle = format!("{}\"", marker.to_ascii_lowercase());
    let start = lower.find(&needle)? + needle.len();
    let rest = &raw[start..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    (!val.is_empty()).then(|| val.to_owned())
}

/// Applies or removes the NVIDIA driver profile using native UAC elevation (`ShellExecuteExW` `"runas"`).
pub fn apply_nv_profile(
    cfg: &LauncherConfig,
    mb: u32,
    isolate_dxcache: bool,
    remove: bool,
) -> Result<(String, NvProfileStatus), String> {
    let larp_exe = Path::new(cfg.larp_exe.trim());
    if !larp_exe.is_file() {
        return Err(format!("larp.exe not found at '{}'", larp_exe.display()));
    }

    let supports_dx = supports_dxcache_isolation(larp_exe);
    let mut target_dx_dir: Option<std::path::PathBuf> = None;
    let params = if remove {
        "nv-profile --remove".to_owned()
    } else {
        let mut p = format!("nv-profile --mb {mb}");
        if isolate_dxcache && supports_dx {
            let dx_dir = cfg.effective_cache_dir().join("nv-dxcache");
            let _ = std::fs::create_dir_all(&dx_dir);
            let dir_str = dx_dir.to_string_lossy().replace('"', "");
            p.push_str(&format!(" --dxcache-dir \"{dir_str}\" --dxcache-mb unlimited"));
            target_dx_dir = Some(dx_dir);
        }
        p
    };

    run_elevated(larp_exe, &params, &cfg.larp_root_dir())?;
    let refreshed = check_nv_profile(cfg);
    if remove {
        return Ok(("Profilo NVIDIA rimosso / NVIDIA profile removed.".to_owned(), refreshed));
    }

    if isolate_dxcache && supports_dx && !refreshed.dxcache_isolated {
        return Err(format!(
            "Shader Heap applicato ({}), ma isolamento DXCache non risulta attivo. Verifica l'output: {}",
            refreshed.shader_heap_label, refreshed.raw_output
        ));
    }

    let summary = if let Some(ref dir) = refreshed.dxcache_dir {
        format!(
            "OK — Shader Heap: {} · Isolamento DXCache attivo: {dir}",
            refreshed.shader_heap_label
        )
    } else if isolate_dxcache && !supports_dx {
        format!(
            "Shader Heap: {} (--dxcache-dir non supportato da questo larp.exe)",
            refreshed.shader_heap_label
        )
    } else if let Some(expected) = target_dx_dir {
        format!(
            "Shader Heap: {} · DXCache: {}",
            refreshed.shader_heap_label,
            expected.display()
        )
    } else {
        format!("OK — Shader Heap: {}", refreshed.shader_heap_label)
    };
    Ok((summary, refreshed))
}

/// Runs `larp.exe zip-logs` to bundle anonymized logs into `logs\larp-logs-*.zip`.
pub fn run_zip_logs(cfg: &LauncherConfig) -> Result<String, String> {
    let larp_exe = Path::new(cfg.larp_exe.trim());
    if !larp_exe.is_file() {
        return Err(format!("larp.exe not found at '{}'", larp_exe.display()));
    }
    let mut cmd = Command::new(larp_exe);
    cmd.arg("zip-logs").current_dir(cfg.larp_root_dir());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let cache = cfg.effective_cache_dir();
    let data = cfg.effective_data_dir();
    if !crate::config::is_inside_larp_repo(&cache) {
        cmd.env("LARP_CACHE_DIR", &cache);
    }
    if !crate::config::is_inside_larp_repo(&data) {
        cmd.env("LARP_DATA_DIR", &data);
    }

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run larp.exe zip-logs: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if out.status.success() {
        Ok(if stdout.is_empty() {
            "Logs bundled successfully.".to_owned()
        } else {
            stdout
        })
    } else {
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// Computes cache/data/logs sizes and enumerates existing backups.
pub fn scan_maintenance(cfg: &LauncherConfig) -> MaintenanceSummary {
    let cache_dir = cfg.effective_cache_dir();
    let pipeline_dir = cache_dir.join("pipelines");
    let data_dir = cfg.effective_data_dir();
    let logs_dir = cfg.effective_logs_dir();
    let backups_dir = cfg.effective_backups_dir();

    let mut backups = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&backups_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let (bytes, files) = dir_size(&p);
                backups.push(BackupItem {
                    name,
                    path: p.to_string_lossy().into_owned(),
                    bytes,
                    files,
                });
            }
        }
    }
    backups.sort_by(|a, b| b.name.cmp(&a.name));

    MaintenanceSummary {
        cache_total: storage_entry(&cache_dir),
        pipeline_cache: storage_entry(&pipeline_dir),
        data_saves: storage_entry(&data_dir),
        logs_dir: storage_entry(&logs_dir),
        backups_dir: backups_dir.to_string_lossy().into_owned(),
        backups,
    }
}

/// 1-click backup of `data\` into `<backups_dir>\save-YYYYMMDD-HHMMSS\`.
pub fn backup_saves(cfg: &LauncherConfig) -> Result<BackupResult, String> {
    let src = cfg.effective_data_dir();
    if !src.is_dir() {
        return Err(format!(
            "Data/saves folder does not exist yet: {}",
            src.display()
        ));
    }

    let backups_root = cfg.effective_backups_dir();
    std::fs::create_dir_all(&backups_root)
        .map_err(|e| format!("Failed to create backups folder {}: {e}", backups_root.display()))?;

    let stamp = local_timestamp();
    let dest = backups_root.join(format!("save-{stamp}"));
    std::fs::create_dir_all(&dest)
        .map_err(|e| format!("Failed to create backup folder {}: {e}", dest.display()))?;

    let mut files_copied = 0u64;
    let mut bytes_copied = 0u64;
    copy_dir_recursive(&src, &dest, &mut files_copied, &mut bytes_copied)?;

    Ok(BackupResult {
        destination: dest.to_string_lossy().into_owned(),
        files_copied,
        bytes_copied,
    })
}

/// Opens a folder in Windows Explorer (creating it first only when `create_if_missing` is true).
pub fn open_folder(path: &Path, create_if_missing: bool) -> Result<(), String> {
    if !path.exists() {
        if create_if_missing {
            std::fs::create_dir_all(path)
                .map_err(|e| format!("Failed to create {}: {e}", path.display()))?;
        } else {
            return Err(format!("Folder does not exist: {}", path.display()));
        }
    }
    #[cfg(windows)]
    {
        Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(format!("Unsupported platform for opening {}", path.display()))
    }
}

fn storage_entry(path: &Path) -> StorageEntry {
    let exists = path.is_dir();
    let (bytes, files) = if exists { dir_size(path) } else { (0, 0) };
    StorageEntry {
        path: path.to_string_lossy().into_owned(),
        exists,
        bytes,
        files,
    }
}

fn dir_size(root: &Path) -> (u64, u64) {
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                total_files += 1;
                if let Ok(meta) = entry.metadata() {
                    total_bytes = total_bytes.saturating_add(meta.len());
                }
            }
        }
    }
    (total_bytes, total_files)
}

fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    files_copied: &mut u64,
    bytes_copied: &mut u64,
) -> Result<(), String> {
    let entries = std::fs::read_dir(src)
        .map_err(|e| format!("Failed to read {}: {e}", src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Directory iteration error: {e}"))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ft = entry
            .file_type()
            .map_err(|e| format!("Failed to inspect {}: {e}", src_path.display()))?;
        if ft.is_dir() {
            std::fs::create_dir_all(&dst_path)
                .map_err(|e| format!("Failed to create {}: {e}", dst_path.display()))?;
            copy_dir_recursive(&src_path, &dst_path, files_copied, bytes_copied)?;
        } else if ft.is_file() {
            let copied = std::fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed to copy {} to {}: {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
            *files_copied += 1;
            *bytes_copied = bytes_copied.saturating_add(copied);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn local_timestamp() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

#[cfg(not(windows))]
fn local_timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn run_elevated(exe: &Path, params: &str, work_dir: &Path) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let verb = to_wide_null("runas");
    let file = to_wide_null(&exe.to_string_lossy());
    let args = to_wide_null(params);
    let dir = to_wide_null(&work_dir.to_string_lossy());

    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = args.as_ptr();
    sei.lpDirectory = dir.as_ptr();
    sei.nShow = SW_HIDE;

    let ok = unsafe { ShellExecuteExW(&mut sei) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            return Err("UAC elevation was cancelled by user.".to_owned());
        }
        return Err(format!("ShellExecuteExW(runas) failed (Win32 error {code})"));
    }

    if !sei.hProcess.is_null() {
        unsafe {
            WaitForSingleObject(sei.hProcess, 30_000);
            let mut exit_code: u32 = 0;
            let got = GetExitCodeProcess(sei.hProcess, &mut exit_code);
            CloseHandle(sei.hProcess);
            if got != 0 && exit_code != 0 {
                return Err(format!(
                    "Elevated larp.exe exited with code {exit_code}. Check NVIDIA driver availability."
                ));
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn run_elevated(_exe: &Path, _params: &str, _work_dir: &Path) -> Result<(), String> {
    Err("UAC elevation is only supported on Windows.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::parse_nv_profile_output;

    #[test]
    fn parse_nv_profile_detects_unset_and_isolated_dxcache_dir() {
        let unset = "global NVIDIA shader disk cache: cap Unlimited (0xFFFFFFFF)\n\
            larp.exe: in no profile, shader heap not set (the driver's 512 MiB), dxcache dir not set (driver default); lookup \"D:\\Larp\\bin\\larp.exe\"";
        let st_unset = parse_nv_profile_output(unset, true, true, "");
        assert!(st_unset.available);
        assert!(!st_unset.shader_heap_ok);
        assert!(!st_unset.dxcache_isolated);
        assert_eq!(st_unset.dxcache_dir, None);

        let isolated = "global NVIDIA shader disk cache: cap Unlimited (0xFFFFFFFF)\n\
            larp.exe: profile \"Larp (shader heap)\", matched application \"larp.exe\" (lookup \"C:\\Users\\Example\\Desktop\\Fluid Port\\bin\\larp.exe\"), shader heap 2048 MiB (0x80000000), dxcache dir \"C:\\FluidPort\\cache\\nv-dxcache\", dxcache cap Unlimited (0xFFFFFFFF)";
        let st_iso = parse_nv_profile_output(isolated, true, true, "");
        assert!(st_iso.available);
        assert!(st_iso.shader_heap_ok);
        assert!(st_iso.dxcache_isolated);
        assert_eq!(
            st_iso.dxcache_dir.as_deref(),
            Some(r"C:\FluidPort\cache\nv-dxcache")
        );
        assert!(st_iso.dxcache_label.contains(r"C:\FluidPort\cache\nv-dxcache"));

        let heap_only = "larp.exe: profile \"Larp (shader heap)\", matched application \"larp.exe\", shader heap 2048 MiB (0x80000000), dxcache dir not set (driver default), dxcache cap not set (inherits global)";
        let st_heap = parse_nv_profile_output(heap_only, true, true, "");
        assert!(st_heap.shader_heap_ok);
        assert!(!st_heap.dxcache_isolated);
        assert_eq!(st_heap.dxcache_dir, None);
    }
}
