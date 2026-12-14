//! 1-click PC readiness diagnostic ("Controllo PC" / "PC System Check") for
//! Fluid Port Launcher. Checks CPU/AVX2, RAM/commit headroom, discrete GPU/VRAM,
//! Windows build & HAGS, NVIDIA Shader Heap/DXCache profile, runtime files, and
//! game path / cache disk free space.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::LauncherConfig;
use crate::maintenance::{self, NvProfileStatus};

const GIB: u64 = 1024 * 1024 * 1024;
#[cfg(test)]
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Info,
    Warn,
    Fail,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

impl GpuVendor {
    pub fn from_pci_id(vendor_id: u32) -> Self {
        match vendor_id {
            0x10DE => Self::Nvidia,
            0x1002 => Self::Amd,
            0x8086 => Self::Intel,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
            Self::Other => "GPU",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvidiaGen {
    Rtx50,
    Rtx40,
    Rtx30,
    Rtx20,
    Other,
}

impl NvidiaGen {
    pub fn from_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("rtx 50") || lower.contains("rtx pro 6000") || lower.contains("rtx pro 5000") || lower.contains("rtx pro 4000") {
            Self::Rtx50
        } else if lower.contains("rtx 40") {
            Self::Rtx40
        } else if lower.contains("rtx 30") {
            Self::Rtx30
        } else if lower.contains("rtx 20") {
            Self::Rtx20
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: GpuVendor,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram: u64,
}

impl GpuInfo {
    pub fn nvidia_gen(&self) -> Option<NvidiaGen> {
        (self.vendor == GpuVendor::Nvidia).then(|| NvidiaGen::from_name(&self.name))
    }

    pub fn recommended_nv_profile_mb(&self) -> u32 {
        if self.dedicated_vram < (95 * GIB) / 10 {
            1024
        } else {
            2048
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckItem {
    pub id: String,
    pub status: String,
    pub title_it: String,
    pub title_en: String,
    pub detail_it: String,
    pub detail_en: String,
    pub hint_it: String,
    pub hint_en: String,
    pub action: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PcCheckReport {
    pub verdict: String,
    pub recommended_preset: String,
    pub recommended_label_it: String,
    pub recommended_label_en: String,
    pub nv_recommended_mb: u32,
    pub ok_count: usize,
    pub warn_count: usize,
    pub fail_count: usize,
    pub checks: Vec<CheckItem>,
}

/// Runs all 11 PC readiness checks against the current machine and configuration.
pub fn run_pc_check(cfg: &LauncherConfig) -> PcCheckReport {
    let mut checks = Vec::with_capacity(11);

    // 1. CPU & AVX2 (x86-64-v3)
    let cpu_name = detect_cpu_name();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let (avx2, fma) = detect_cpu_simd();
    checks.push(eval_cpu(&cpu_name, threads, avx2, fma));

    // 2. RAM & Pagefile / Commit Headroom
    let (total_ram, avail_commit, total_commit) = detect_memory_status();
    checks.push(eval_ram(total_ram, avail_commit, total_commit));

    // 3. GPU & Dedicated VRAM
    let gpu = detect_primary_gpu();
    checks.push(eval_gpu(gpu.as_ref()));

    // 4. Windows Version & HAGS
    let (win_build, win_display, hags_mode) = detect_windows_and_hags();
    checks.push(eval_windows_hags(win_build, &win_display, hags_mode));

    // 5. NVIDIA Shader Heap & DXCache Isolation (nv-profile)
    let is_nvidia = gpu
        .as_ref()
        .is_some_and(|g| g.vendor == GpuVendor::Nvidia);
    let nv_recommended_mb = gpu
        .as_ref()
        .map_or_else(|| cfg.recommended_nv_profile_mb(), GpuInfo::recommended_nv_profile_mb);
    let larp_exists = Path::new(cfg.larp_exe.trim()).is_file();
    let nv_status = if is_nvidia && larp_exists {
        Some(maintenance::check_nv_profile(cfg))
    } else {
        None
    };
    checks.push(eval_nvidia_profile(
        is_nvidia,
        larp_exists,
        nv_status.as_ref(),
        nv_recommended_mb,
    ));

    // 6. Fluid Port Runtime Files (bin\)
    checks.push(eval_runtime_files(Path::new(cfg.larp_exe.trim())));

    // 7. Game Path & Cache Disk Space
    let game_dir_ok = !cfg.game_dir.trim().is_empty() && Path::new(cfg.game_dir.trim()).is_dir();
    let resolved_exe = cfg.resolve_game_exe();
    let cache_dir = cfg.effective_cache_dir();
    let free_bytes = disk_free_bytes(&cache_dir);
    checks.push(eval_game_and_disk(
        game_dir_ok,
        cfg.game_dir.trim(),
        resolved_exe.as_deref(),
        &cache_dir,
        free_bytes,
    ));

    // 8. RivaTuner Statistics Server (RTSS) / RTSSHooks64.dll overlay conflict check
    let (rtss_running, rtss_hook_loaded) = detect_rtss_overlay();
    checks.push(eval_rtss_overlay(rtss_running, rtss_hook_loaded));

    // 9. Resizable BAR / Smart Access Memory (via System32 vulkan-1.dll)
    let large_bar = gpu.as_ref().and_then(|g| {
        (!crate::bar::card_lacks_bar(g.vendor_id, g.device_id))
            .then(|| crate::bar::large_bar(g.vendor_id, g.device_id))
            .flatten()
    });
    checks.push(eval_rebar(gpu.as_ref(), large_bar));

    // 10. External Frame Generation Tools in bin\ (OptiScaler / MFG Unlocker via PE .rsrc)
    checks.push(eval_fg_tools(Path::new(cfg.larp_exe.trim())));

    // 11. Optional NVIDIA Reflex 2 Frame Warp DLL (nvngx_latewarp.dll)
    checks.push(eval_latewarp(Path::new(cfg.larp_exe.trim())));

    let ok_count = checks.iter().filter(|c| c.status == "ok").count();
    let warn_count = checks.iter().filter(|c| c.status == "warn").count();
    let fail_count = checks.iter().filter(|c| c.status == "fail").count();

    let verdict = if fail_count > 0 {
        "issues"
    } else if warn_count > 0 {
        "warnings"
    } else {
        "ready"
    };

    let (recommended_preset, recommended_label_it, recommended_label_en) =
        recommend_preset(gpu.as_ref(), threads, fail_count);

    PcCheckReport {
        verdict: verdict.to_owned(),
        recommended_preset: recommended_preset.to_owned(),
        recommended_label_it: recommended_label_it.to_owned(),
        recommended_label_en: recommended_label_en.to_owned(),
        nv_recommended_mb,
        ok_count,
        warn_count,
        fail_count,
        checks,
    }
}

pub fn eval_cpu(name: &str, threads: usize, avx2: bool, fma: bool) -> CheckItem {
    let status = if !avx2 {
        CheckStatus::Fail
    } else if threads < 8 || !fma {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };

    let lower = name.to_ascii_lowercase();
    let arch_note_it = if lower.contains("intel") {
        "Intel AVX2 (thunk SSE2 insertq nativo)"
    } else if lower.contains("amd") || lower.contains("ryzen") {
        "AMD Ryzen (SSE4a nativo)"
    } else {
        "x86-64-v3"
    };
    let arch_note_en = if lower.contains("intel") {
        "Intel AVX2 (native SSE2 insertq thunk)"
    } else if lower.contains("amd") || lower.contains("ryzen") {
        "AMD Ryzen (native SSE4a)"
    } else {
        "x86-64-v3"
    };

    let simd_label = match (avx2, fma) {
        (true, true) => "AVX2 + FMA OK",
        (true, false) => "AVX2 OK, FMA assente",
        (false, _) => "AVX2 NON supportato",
    };
    let simd_label_en = match (avx2, fma) {
        (true, true) => "AVX2 + FMA OK",
        (true, false) => "AVX2 OK, FMA missing",
        (false, _) => "AVX2 NOT supported",
    };

    let (hint_it, hint_en) = match status {
        CheckStatus::Ok | CheckStatus::Info => (String::new(), String::new()),
        CheckStatus::Warn => (
            "Fluid Port gira meglio su CPU con almeno 8 thread logici (baseline: Ryzen 7 5700X 8c/16t o equivalente Intel AVX2)."
                .to_owned(),
            "Fluid Port runs best on CPUs with at least 8 logical threads (reference baseline: Ryzen 7 5700X 8c/16t or Intel AVX2 equivalent)."
                .to_owned(),
        ),
        CheckStatus::Fail => (
            "La build x86-64-v3 di Fluid Port richiede una CPU con istruzioni AVX2.".to_owned(),
            "Fluid Port's x86-64-v3 build requires a CPU with AVX2 instruction support.".to_owned(),
        ),
    };

    CheckItem {
        id: "cpu_avx2".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "CPU & Istruzioni AVX2 (AMD Ryzen / Intel)".to_owned(),
        title_en: "CPU & AVX2 Support (AMD Ryzen / Intel)".to_owned(),
        detail_it: format!("{name} · {threads} thread · {simd_label} · {arch_note_it}"),
        detail_en: format!("{name} · {threads} threads · {simd_label_en} · {arch_note_en}"),
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_ram(total_ram: u64, avail_commit: u64, total_commit: u64) -> CheckItem {
    // Hardware-reserved RAM makes 16 GB PCs report ~15.5–15.9 GiB and 24/32 GB PCs ~23.5–31.9 GiB.
    let status = if total_ram < 15 * GIB {
        CheckStatus::Fail
    } else if total_ram < 23 * GIB || avail_commit < 8 * GIB {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };

    let ram_gb = format_gib(total_ram);
    let avail_gb = format_gib(avail_commit);
    let total_c_gb = format_gib(total_commit);

    let (hint_it, hint_en) = match status {
        CheckStatus::Ok | CheckStatus::Info => (String::new(), String::new()),
        CheckStatus::Warn if total_ram < 23 * GIB => (
            "Con 16 GB di RAM chiudi app pesanti in background e assicurati di avere un file di paging >= 16 GB su SSD."
                .to_owned(),
            "With 16 GB RAM, close heavy background apps and keep a >= 16 GB SSD pagefile enabled."
                .to_owned(),
        ),
        CheckStatus::Warn => (
            "Commit disponibile basso (< 8 GiB): aumenta il file di paging di Windows su SSD o chiudi browser/app pesanti."
                .to_owned(),
            "Low available commit headroom (< 8 GiB): increase the Windows SSD pagefile or close background apps."
                .to_owned(),
        ),
        CheckStatus::Fail => (
            "Servono almeno 16 GB di RAM fisica per evitare crash Out-Of-Memory durante il caricamento."
                .to_owned(),
            "At least 16 GB of physical RAM is required to avoid Out-Of-Memory crashes during world load."
                .to_owned(),
        ),
    };

    CheckItem {
        id: "ram_commit".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "RAM Fisica & Margine Commit / Pagefile".to_owned(),
        title_en: "Physical RAM & Commit / Pagefile Headroom".to_owned(),
        detail_it: format!(
            "RAM: {ram_gb} GiB · Commit disponibile: {avail_gb} GiB / {total_c_gb} GiB"
        ),
        detail_en: format!(
            "RAM: {ram_gb} GiB · Available commit: {avail_gb} GiB / {total_c_gb} GiB"
        ),
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_gpu(gpu: Option<&GpuInfo>) -> CheckItem {
    let Some(g) = gpu else {
        return CheckItem {
            id: "gpu_vram".to_owned(),
            status: CheckStatus::Fail.as_str().to_owned(),
            title_it: "GPU & VRAM Dedicata".to_owned(),
            title_en: "GPU & Dedicated VRAM".to_owned(),
            detail_it: "Nessuna GPU hardware DXGI rilevata".to_owned(),
            detail_en: "No hardware DXGI GPU adapter detected".to_owned(),
            hint_it: "Verifica che i driver GPU (NVIDIA/AMD) siano installati correttamente."
                .to_owned(),
            hint_en: "Verify that your GPU drivers (NVIDIA/AMD) are properly installed.".to_owned(),
            action: None,
        };
    };

    // 6 GB reports ~5.8 GiB, 10 GB ~9.7 GiB, 12 GB ~11.6–11.8 GiB.
    let status = if g.dedicated_vram < (55 * GIB) / 10 {
        CheckStatus::Fail
    } else if g.dedicated_vram < (95 * GIB) / 10 {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };

    let vram_gb = format_gib(g.dedicated_vram);
    let vendor = g.vendor.label();
    let (fg_tag_it, fg_tag_en, gen_hint_it, gen_hint_en) = match g.nvidia_gen() {
        Some(NvidiaGen::Rtx50) => (
            " · Blackwell (DLSS 4 + MFG 2x–4x)",
            " · Blackwell (DLSS 4 + MFG 2x–4x)",
            None,
            None,
        ),
        Some(NvidiaGen::Rtx40) => (
            " · Ada (DLSS 4 + DLSS FG 2x)",
            " · Ada (DLSS 4 + DLSS FG 2x)",
            None,
            None,
        ),
        Some(NvidiaGen::Rtx30) => (
            " · Ampere (DLSS SR; FG via FSR FG / MVFG)",
            " · Ampere (DLSS SR; FG via FSR FG / MVFG)",
            Some("Su RTX 30 DLSS Super Resolution funziona nativamente; per Frame Generation seleziona FSR FG o MVFG nel menu F10."),
            Some("On RTX 30, DLSS Super Resolution works natively; for Frame Generation choose FSR FG or MVFG in the F10 menu."),
        ),
        Some(NvidiaGen::Rtx20) => (
            " · Turing (DLSS SR; FG via FSR FG / MVFG)",
            " · Turing (DLSS SR; FG via FSR FG / MVFG)",
            Some("Su RTX 20 DLSS Super Resolution funziona nativamente; per Frame Generation usa FSR FG o MVFG nel menu F10."),
            Some("On RTX 20, DLSS Super Resolution works natively; for Frame Generation use FSR FG or MVFG in the F10 menu."),
        ),
        _ => ("", "", None, None),
    };

    let (hint_it, hint_en) = match status {
        CheckStatus::Ok | CheckStatus::Info => (
            gen_hint_it.unwrap_or("").to_owned(),
            gen_hint_en.unwrap_or("").to_owned(),
        ),
        CheckStatus::Warn => {
            let mut it = "GPU da 6–8 GB: usa il preset 'NVIDIA 8 GB' (1080p, DLSS Quality, stream budget 2800 MB, Placed RT/DS ON, nv-profile 1024 MB) per evitare eviction VRAM.".to_owned();
            let mut en = "6–8 GB GPU: use the 'NVIDIA 8 GB' preset (1080p, DLSS Quality, 2800 MB stream budget, Placed RT/DS ON, nv-profile 1024 MB) to avoid VRAM eviction.".to_owned();
            if let Some(extra) = gen_hint_it {
                it.push(' ');
                it.push_str(extra);
            }
            if let Some(extra) = gen_hint_en {
                en.push(' ');
                en.push_str(extra);
            }
            (it, en)
        }
        CheckStatus::Fail => (
            "VRAM dedicata inferiore a 6 GB: il titolo richiede almeno una GPU DXR 1.1 con 6–8 GB (12 GB consigliati)."
                .to_owned(),
            "Dedicated VRAM below 6 GB: a DXR 1.1 GPU with at least 6–8 GB VRAM (12 GB recommended) is required."
                .to_owned(),
        ),
    };

    CheckItem {
        id: "gpu_vram".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "GPU & VRAM Dedicata".to_owned(),
        title_en: "GPU & Dedicated VRAM".to_owned(),
        detail_it: format!("{} ({vendor}) · {vram_gb} GiB VRAM dedicata{fg_tag_it}", g.name),
        detail_en: format!("{} ({vendor}) · {vram_gb} GiB dedicated VRAM{fg_tag_en}", g.name),
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_windows_hags(build: u32, display_ver: &str, hags_mode: Option<u32>) -> CheckItem {
    let os_label = if build >= 22000 {
        "Windows 11"
    } else if build > 0 {
        "Windows 10"
    } else {
        "Windows"
    };
    let hags_on = hags_mode == Some(2);
    let status = if hags_on {
        CheckStatus::Ok
    } else {
        CheckStatus::Warn
    };

    let ver_suffix = if display_ver.is_empty() {
        format!("Build {build}")
    } else {
        format!("{display_ver} (Build {build})")
    };

    let (hags_it, hags_en) = if hags_on {
        ("HAGS: ATTIVO (HwSchMode=2)", "HAGS: ON (HwSchMode=2)")
    } else {
        ("HAGS: DISATTIVO", "HAGS: OFF")
    };

    let (hint_it, hint_en) = if hags_on {
        (String::new(), String::new())
    } else {
        (
            "Attiva 'Pianificazione GPU con accelerazione hardware' in Impostazioni → Sistema → Schermo → Grafica → Impostazioni grafiche predefinite (richiesto da DLSS Frame Generation) e riavvia il PC."
                .to_owned(),
            "Enable 'Hardware-accelerated GPU scheduling' in Settings → System → Display → Graphics → Default graphics settings (required for DLSS Frame Generation) and reboot."
                .to_owned(),
        )
    };

    CheckItem {
        id: "windows_hags".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "Windows & Pianificazione GPU (HAGS)".to_owned(),
        title_en: "Windows Version & GPU Scheduling (HAGS)".to_owned(),
        detail_it: format!("{os_label} {ver_suffix} · {hags_it}"),
        detail_en: format!("{os_label} {ver_suffix} · {hags_en}"),
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_nvidia_profile(
    is_nvidia: bool,
    larp_exists: bool,
    nv: Option<&NvProfileStatus>,
    recommended_mb: u32,
) -> CheckItem {
    if !is_nvidia {
        return CheckItem {
            id: "nvidia_profile".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "Profilo Driver NVIDIA (Shader Heap & DXCache)".to_owned(),
            title_en: "NVIDIA Driver Profile (Shader Heap & DXCache)".to_owned(),
            detail_it: "GPU non-NVIDIA rilevata: profilo NVIDIA non necessario".to_owned(),
            detail_en: "Non-NVIDIA GPU detected: NVIDIA driver profile not required".to_owned(),
            hint_it: String::new(),
            hint_en: String::new(),
            action: None,
        };
    }

    if !larp_exists {
        return CheckItem {
            id: "nvidia_profile".to_owned(),
            status: CheckStatus::Warn.as_str().to_owned(),
            title_it: "Profilo Driver NVIDIA (Shader Heap & DXCache)".to_owned(),
            title_en: "NVIDIA Driver Profile (Shader Heap & DXCache)".to_owned(),
            detail_it: "Impossibile verificare: percorso larp.exe non configurato".to_owned(),
            detail_en: "Cannot verify: larp.exe path is not configured".to_owned(),
            hint_it: "Imposta il percorso di larp.exe e ripeti il Controllo PC.".to_owned(),
            hint_en: "Configure larp.exe path and re-run PC System Check.".to_owned(),
            action: None,
        };
    }

    let Some(st) = nv else {
        return CheckItem {
            id: "nvidia_profile".to_owned(),
            status: CheckStatus::Warn.as_str().to_owned(),
            title_it: "Profilo Driver NVIDIA (Shader Heap & DXCache)".to_owned(),
            title_en: "NVIDIA Driver Profile (Shader Heap & DXCache)".to_owned(),
            detail_it: "Stato profilo NVIDIA non disponibile".to_owned(),
            detail_en: "NVIDIA profile status unavailable".to_owned(),
            hint_it: format!("Premi 'Applica nv-profile (UAC)' per configurare {recommended_mb} MiB + isolamento DXCache."),
            hint_en: format!("Click 'Apply nv-profile (UAC)' to configure {recommended_mb} MiB + DXCache isolation."),
            action: Some("apply_nv_profile".to_owned()),
        };
    };

    let lower = st.raw_output.to_ascii_lowercase();
    let has_2048 = lower.contains("2048 mib");
    let has_1024 = lower.contains("1024 mib");
    let heap_meets_target = if recommended_mb <= 1024 {
        has_1024 || has_2048
    } else {
        has_2048
    };

    if !heap_meets_target {
        return CheckItem {
            id: "nvidia_profile".to_owned(),
            status: CheckStatus::Warn.as_str().to_owned(),
            title_it: "Profilo Driver NVIDIA (Shader Heap & DXCache)".to_owned(),
            title_en: "NVIDIA Driver Profile (Shader Heap & DXCache)".to_owned(),
            detail_it: format!(
                "Shader Heap: {} · DXCache: {}",
                st.shader_heap_label, st.dxcache_label
            ),
            detail_en: format!(
                "Shader Heap: {} · DXCache: {}",
                st.shader_heap_label, st.dxcache_label
            ),
            hint_it: format!(
                "Shader Heap inferiore a {recommended_mb} MiB può causare crash 0x887A0005. Usa il pulsante qui sotto per applicare {recommended_mb} MiB + isolamento DXCache."
            ),
            hint_en: format!(
                "Shader Heap below {recommended_mb} MiB can trigger 0x887A0005 device removal. Click below to apply {recommended_mb} MiB + DXCache isolation."
            ),
            action: Some("apply_nv_profile".to_owned()),
        };
    }

    if st.dxcache_supported && !st.dxcache_isolated {
        return CheckItem {
            id: "nvidia_profile".to_owned(),
            status: CheckStatus::Warn.as_str().to_owned(),
            title_it: "Profilo Driver NVIDIA (Shader Heap & DXCache)".to_owned(),
            title_en: "NVIDIA Driver Profile (Shader Heap & DXCache)".to_owned(),
            detail_it: format!(
                "Shader Heap: {} OK · DXCache: {}",
                st.shader_heap_label, st.dxcache_label
            ),
            detail_en: format!(
                "Shader Heap: {} OK · DXCache: {}",
                st.shader_heap_label, st.dxcache_label
            ),
            hint_it: "Consigliato attivare l'isolamento DXCache (#4660) con il pulsante qui sotto per evitare eviction della cache NVIDIA."
                .to_owned(),
            hint_en: "Recommended: enable DXCache isolation (#4660) using the button below to prevent NVIDIA cache eviction."
                .to_owned(),
            action: Some("apply_nv_profile".to_owned()),
        };
    }

    CheckItem {
        id: "nvidia_profile".to_owned(),
        status: CheckStatus::Ok.as_str().to_owned(),
        title_it: "Profilo Driver NVIDIA (Shader Heap & DXCache)".to_owned(),
        title_en: "NVIDIA Driver Profile (Shader Heap & DXCache)".to_owned(),
        detail_it: format!(
            "Shader Heap: {} · DXCache: {}",
            st.shader_heap_label, st.dxcache_label
        ),
        detail_en: format!(
            "Shader Heap: {} · DXCache: {}",
            st.shader_heap_label, st.dxcache_label
        ),
        hint_it: String::new(),
        hint_en: String::new(),
        action: None,
    }
}

pub fn eval_runtime_files(larp_exe: &Path) -> CheckItem {
    if larp_exe.as_os_str().is_empty() || !larp_exe.is_file() {
        return CheckItem {
            id: "runtime_files".to_owned(),
            status: CheckStatus::Fail.as_str().to_owned(),
            title_it: "File Runtime Fluid Port (bin\\)".to_owned(),
            title_en: "Fluid Port Runtime Files (bin\\)".to_owned(),
            detail_it: "larp.exe non trovato".to_owned(),
            detail_en: "larp.exe not found".to_owned(),
            hint_it: "Premi 'Rileva Automaticamente' o seleziona bin\\larp.exe nella sezione Percorsi."
                .to_owned(),
            hint_en: "Click 'Auto-Detect Paths' or browse to bin\\larp.exe in Paths.".to_owned(),
            action: None,
        };
    }

    let bin = larp_exe.parent().unwrap_or_else(|| Path::new("."));
    let d3d12_ok = bin.join("D3D12").is_dir();
    let dlss_count = count_files_with_ext(&bin.join("dlss"), "dll");
    let fsr_count = count_files_with_ext(&bin.join("fsr"), "dll");
    let dxil_count = count_files_with_ext(&bin.join("shader-replace"), "dxil");
    let vc_ok = bin.join("vcruntime140.dll").is_file() && bin.join("msvcp140.dll").is_file();
    let sdl3_ok = bin.join("SDL3.dll").is_file();

    let mut missing_it = Vec::new();
    let mut missing_en = Vec::new();
    if !d3d12_ok {
        missing_it.push("D3D12\\");
        missing_en.push("D3D12\\");
    }
    if dlss_count == 0 && fsr_count == 0 {
        missing_it.push("dlss\\ o fsr\\");
        missing_en.push("dlss\\ or fsr\\");
    }
    if dxil_count == 0 {
        missing_it.push("shader-replace\\ (.dxil)");
        missing_en.push("shader-replace\\ (.dxil)");
    }
    if !vc_ok {
        missing_it.push("vcruntime140/msvcp140.dll");
        missing_en.push("vcruntime140/msvcp140.dll");
    }

    let status = if missing_it.is_empty() {
        CheckStatus::Ok
    } else {
        CheckStatus::Warn
    };

    let sdl_note_it = if sdl3_ok {
        "SDL3 OK"
    } else {
        "SDL3 opzionale (DualSense)"
    };
    let sdl_note_en = if sdl3_ok {
        "SDL3 OK"
    } else {
        "SDL3 optional (DualSense)"
    };

    let (hint_it, hint_en) = if missing_it.is_empty() {
        (String::new(), String::new())
    } else {
        (
            format!("Elementi mancanti in bin\\: {}.", missing_it.join(", ")),
            format!("Missing items in bin\\: {}.", missing_en.join(", ")),
        )
    };

    CheckItem {
        id: "runtime_files".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "File Runtime Fluid Port (bin\\)".to_owned(),
        title_en: "Fluid Port Runtime Files (bin\\)".to_owned(),
        detail_it: format!(
            "larp.exe OK · D3D12: {} · DLSS: {dlss_count} DLL · FSR: {fsr_count} DLL · shader-replace: {dxil_count} .dxil · {sdl_note_it}",
            if d3d12_ok { "OK" } else { "NO" }
        ),
        detail_en: format!(
            "larp.exe OK · D3D12: {} · DLSS: {dlss_count} DLL · FSR: {fsr_count} DLL · shader-replace: {dxil_count} .dxil · {sdl_note_en}",
            if d3d12_ok { "OK" } else { "NO" }
        ),
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_game_and_disk(
    game_dir_ok: bool,
    game_dir: &str,
    game_exe: Option<&Path>,
    cache_dir: &Path,
    free_bytes: Option<u64>,
) -> CheckItem {
    let exe_ok = game_exe.is_some_and(Path::is_file);
    let disk_status = match free_bytes {
        Some(b) if b < 10 * GIB => CheckStatus::Fail,
        Some(b) if b < 20 * GIB => CheckStatus::Warn,
        Some(_) => CheckStatus::Ok,
        None => CheckStatus::Warn,
    };

    let status = if !game_dir_ok || !exe_ok || disk_status == CheckStatus::Fail {
        CheckStatus::Fail
    } else if disk_status == CheckStatus::Warn {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };

    let exe_name = game_exe
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("non trovato");
    let exe_name_en = game_exe
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("not found");

    let disk_it = match free_bytes {
        Some(b) => format!("{} GiB liberi su cache ({})", format_gib(b), cache_dir.display()),
        None => format!("Spazio libero sconosciuto ({})", cache_dir.display()),
    };
    let disk_en = match free_bytes {
        Some(b) => format!("{} GiB free on cache drive ({})", format_gib(b), cache_dir.display()),
        None => format!("Unknown free space ({})", cache_dir.display()),
    };

    let (hint_it, hint_en) = if !game_dir_ok || !exe_ok {
        (
            "Seleziona la cartella del gioco e l'eseguibile del titolo nella sezione Percorsi."
                .to_owned(),
            "Select your title folder and executable in the Paths section.".to_owned(),
        )
    } else if disk_status == CheckStatus::Fail {
        (
            "Spazio libero inferiore a 10 GiB sul disco della cache: libera spazio (il guardiano #5356 blocca la scrittura sotto 10 GiB)."
                .to_owned(),
            "Less than 10 GiB free on the cache drive: free up space (#5356 stops writing below 10 GiB)."
                .to_owned(),
        )
    } else if disk_status == CheckStatus::Warn {
        (
            "Spazio libero sotto 20 GiB sul disco della cache: consigliati almeno 20 GiB per pipeline e cache DirectStorage."
                .to_owned(),
            "Under 20 GiB free on the cache drive: at least 20 GiB is recommended for pipeline and DirectStorage caches."
                .to_owned(),
        )
    } else {
        (String::new(), String::new())
    };

    let game_label_it = if game_dir_ok && exe_ok {
        format!("Gioco OK ({exe_name})")
    } else if game_dir_ok {
        format!("Cartella ok ({game_dir}), eseguibile mancante")
    } else {
        "Cartella gioco non configurata".to_owned()
    };
    let game_label_en = if game_dir_ok && exe_ok {
        format!("Title OK ({exe_name_en})")
    } else if game_dir_ok {
        format!("Folder ok ({game_dir}), executable missing")
    } else {
        "Title folder not configured".to_owned()
    };

    CheckItem {
        id: "game_and_disk".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "Percorso Gioco & Spazio Disco Cache".to_owned(),
        title_en: "Title Path & Cache Disk Space".to_owned(),
        detail_it: format!("{game_label_it} · {disk_it}"),
        detail_en: format!("{game_label_en} · {disk_en}"),
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_rtss_overlay(rtss_running: bool, hook_loaded: bool) -> CheckItem {
    let detected = rtss_running || hook_loaded;
    let status = if detected {
        CheckStatus::Warn
    } else {
        CheckStatus::Ok
    };

    let (detail_it, detail_en) = match (rtss_running, hook_loaded) {
        (true, true) => (
            "RivaTuner (RTSS) attivo e RTSSHooks64.dll iniettata".to_owned(),
            "RivaTuner (RTSS) running and RTSSHooks64.dll loaded".to_owned(),
        ),
        (true, false) => (
            "RivaTuner Statistics Server (RTSS) rilevato in esecuzione".to_owned(),
            "RivaTuner Statistics Server (RTSS) detected running".to_owned(),
        ),
        (false, true) => (
            "Modulo RTSSHooks64.dll rilevato nel processo".to_owned(),
            "RTSSHooks64.dll hook module detected in process".to_owned(),
        ),
        (false, false) => (
            "RivaTuner (RTSS) / RTSSHooks64.dll non rilevato".to_owned(),
            "RivaTuner (RTSS) / RTSSHooks64.dll not detected".to_owned(),
        ),
    };

    let (hint_it, hint_en) = if detected {
        (
            "RTSSHooks64.dll può causare crash 0xc0000005 sullo swapchain (specialmente con DLSS Frame Generation). Aggiungi larp.exe in RTSS con 'Application detection level = None' o chiudi RTSS prima di avviare."
                .to_owned(),
            "RTSSHooks64.dll can trigger 0xc0000005 crashes on swapchain Present (especially with DLSS Frame Generation). Add larp.exe in RTSS with 'Application detection level = None' or close RTSS before launching."
                .to_owned(),
        )
    } else {
        (String::new(), String::new())
    };

    CheckItem {
        id: "rtss_overlay".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "Conflitto Overlay RivaTuner (RTSS)".to_owned(),
        title_en: "RivaTuner Overlay Conflict (RTSS)".to_owned(),
        detail_it,
        detail_en,
        hint_it,
        hint_en,
        action: None,
    }
}

pub fn eval_rebar(gpu: Option<&GpuInfo>, large_bar: Option<bool>) -> CheckItem {
    let Some(g) = gpu else {
        return CheckItem {
            id: "rebar".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            title_en: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            detail_it: "Non verificabile (nessuna GPU DXGI rilevata)".to_owned(),
            detail_en: "Unavailable (no hardware DXGI GPU detected)".to_owned(),
            hint_it: String::new(),
            hint_en: String::new(),
            action: None,
        };
    };

    if crate::bar::card_lacks_bar(g.vendor_id, g.device_id) {
        return CheckItem {
            id: "rebar".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            title_en: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            detail_it: format!(
                "{}: GPU priva di supporto Resizable BAR hardware (normale su RTX 20 / GTX 16)",
                g.name
            ),
            detail_en: format!(
                "{}: GPU does not support hardware Resizable BAR (expected on RTX 20 / GTX 16)",
                g.name
            ),
            hint_it: String::new(),
            hint_en: String::new(),
            action: None,
        };
    }

    match large_bar {
        Some(true) => CheckItem {
            id: "rebar".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            title_en: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            detail_it: "Resizable BAR / SAM ATTIVO (VRAM mappabile CPU > 512 MiB)".to_owned(),
            detail_en: "Resizable BAR / SAM ENABLED (CPU-mappable VRAM > 512 MiB)".to_owned(),
            hint_it: String::new(),
            hint_en: String::new(),
            action: None,
        },
        Some(false) => CheckItem {
            id: "rebar".to_owned(),
            status: CheckStatus::Warn.as_str().to_owned(),
            title_it: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            title_en: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            detail_it: format!(
                "Resizable BAR / SAM DISATTIVO nel BIOS su {} (finestra BAR <= 512 MiB)",
                g.name
            ),
            detail_en: format!(
                "Resizable BAR / SAM DISABLED in BIOS on {} (BAR window <= 512 MiB)",
                g.name
            ),
            hint_it: "Attiva 'Above 4G Decoding' e 'Resizable BAR Support' (o Smart Access Memory) nel BIOS UEFI per velocizzare upload GPU e streaming."
                .to_owned(),
            hint_en: "Enable 'Above 4G Decoding' and 'Resizable BAR Support' (or Smart Access Memory) in motherboard UEFI BIOS for faster GPU uploads and streaming."
                .to_owned(),
            action: None,
        },
        None => CheckItem {
            id: "rebar".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            title_en: "Resizable BAR / Smart Access Memory (ReBAR / SAM)".to_owned(),
            detail_it: "Stato Resizable BAR non determinabile (vulkan-1.dll assente o GPU non enumerata)"
                .to_owned(),
            detail_en: "Resizable BAR status unavailable (vulkan-1.dll missing or adapter not enumerated)"
                .to_owned(),
            hint_it: String::new(),
            hint_en: String::new(),
            action: None,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FgToolKind {
    MfgUnlocker,
    OptiScaler,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OptiScalerIni {
    enabled: Option<bool>,
    input: Option<String>,
    output: Option<String>,
    dlss_preset: Option<u32>,
}

impl OptiScalerIni {
    fn through_streamline(&self) -> bool {
        self.enabled == Some(true)
            && matches!(self.input.as_deref(), Some("dlssg" | "nukems"))
            && self.output.as_deref().is_some_and(|o| o != "nofg")
    }
}

fn fg_u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn fg_u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn fg_rsrc_range(headers: &[u8]) -> Option<(u64, u64)> {
    if fg_u16_at(headers, 0)? != 0x5A4D {
        return None;
    }
    let nt = fg_u32_at(headers, 0x3C)? as usize;
    if fg_u32_at(headers, nt)? != 0x0000_4550 {
        return None;
    }
    let sections = usize::from(fg_u16_at(headers, nt.checked_add(6)?)?);
    let optional = usize::from(fg_u16_at(headers, nt.checked_add(20)?)?);
    let table = nt.checked_add(24)?.checked_add(optional)?;
    (0..sections).find_map(|n| {
        let at = table.checked_add(n.checked_mul(40)?)?;
        let name = headers.get(at..at.checked_add(8)?)?;
        if name != b".rsrc\0\0\0" {
            return None;
        }
        let size = fg_u32_at(headers, at + 16)?;
        let offset = fg_u32_at(headers, at + 20)?;
        (size != 0 && offset != 0).then_some((u64::from(offset), u64::from(size)))
    })
}

fn fg_version_string(rsrc: &[u8], key: &str) -> Option<String> {
    let needle: Vec<u8> = key
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut found = None;
    let mut from = 0;
    while let Some(at) = rsrc
        .get(from..)
        .and_then(|rest| rest.windows(needle.len()).position(|w| w == needle))
    {
        let mut start = from + at + needle.len();
        from = start;
        if fg_u16_at(rsrc, start) == Some(0) {
            start += 2;
        }
        let value: Vec<u16> = (0..128)
            .map_while(|n| fg_u16_at(rsrc, start + n * 2).filter(|&c| c != 0))
            .collect();
        if !value.is_empty() {
            found = Some(String::from_utf16_lossy(&value));
        }
    }
    found
}

fn identify_fg_tool(path: &Path) -> Option<FgToolKind> {
    use std::io::{Read, Seek, SeekFrom};
    const RSRC_LIMIT: u64 = 48 << 20;
    let mut file = std::fs::File::open(path).ok()?;
    let mut headers = Vec::new();
    file.by_ref().take(8192).read_to_end(&mut headers).ok()?;
    let (offset, size) = fg_rsrc_range(&headers)?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut rsrc = Vec::new();
    file.take(size.min(RSRC_LIMIT)).read_to_end(&mut rsrc).ok()?;
    let product = fg_version_string(&rsrc, "ProductName");
    let original = fg_version_string(&rsrc, "OriginalFilename");
    let is = |val: Option<&str>, name: &str| val.is_some_and(|v| v.trim().eq_ignore_ascii_case(name));
    if is(product.as_deref(), "MFG Unlocker") || is(original.as_deref(), "MFGUnlocker.dll") {
        Some(FgToolKind::MfgUnlocker)
    } else if is(product.as_deref(), "OptiScaler") || is(original.as_deref(), "OptiScaler.dll") {
        Some(FgToolKind::OptiScaler)
    } else {
        None
    }
}

fn parse_optiscaler_ini(text: &str) -> OptiScalerIni {
    let mut found = OptiScalerIni::default();
    let mut section = String::new();
    let mut preset_override = false;
    let mut preset = None;
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.split(']').next()) {
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        if value.is_empty() || value == "auto" {
            continue;
        }
        let truth = match value.as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        };
        match (section.as_str(), key.as_str()) {
            ("framegen", "enabled") => found.enabled = truth,
            ("framegen", "fginput") => found.input = Some(value),
            ("framegen", "fgoutput") => found.output = Some(value),
            ("dlss", "renderpresetoverride") => preset_override = truth == Some(true),
            ("dlss", "renderpresetforall") => preset = value.parse::<u32>().ok().filter(|&n| n != 0),
            _ => {}
        }
    }
    found.dlss_preset = preset.filter(|_| preset_override);
    found
}

/// Scans `bin\` beside `larp.exe` (read-only PE `.rsrc` + `OptiScaler.ini`) for
/// external OptiScaler / MFG Unlocker proxies and checks Streamline routing readiness.
pub fn eval_fg_tools(larp_exe: &Path) -> CheckItem {
    const OPTISCALER_NAMES: [&str; 9] = [
        "dxgi.dll",
        "winmm.dll",
        "version.dll",
        "dbghelp.dll",
        "d3d12.dll",
        "wininet.dll",
        "winhttp.dll",
        "OptiScaler.dll",
        "OptiScaler.asi",
    ];

    if larp_exe.as_os_str().is_empty() || !larp_exe.is_file() {
        return CheckItem {
            id: "fg_tools".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "Tool FG Esterni (OptiScaler / MFG Unlocker)".to_owned(),
            title_en: "External FG Tools (OptiScaler / MFG Unlocker)".to_owned(),
            detail_it: "Nessun tool FG esterno verificabile (larp.exe non configurato)".to_owned(),
            detail_en: "External FG tools not scanned (larp.exe not configured)".to_owned(),
            hint_it: String::new(),
            hint_en: String::new(),
            action: None,
        };
    }

    let bin = larp_exe.parent().unwrap_or_else(|| Path::new("."));
    let mut unlocker_places = vec![bin.join("mfg").join("winmm.dll"), bin.join("mfg").join("MFGUnlocker.dll")];
    if let Some(root) = bin.parent() {
        unlocker_places.push(root.join("mfg").join("winmm.dll"));
        unlocker_places.push(root.join("mfg").join("MFGUnlocker.dll"));
    }
    unlocker_places.push(bin.join("winmm.dll"));

    let unlocker = unlocker_places
        .into_iter()
        .find(|p| p.is_file() && identify_fg_tool(p) == Some(FgToolKind::MfgUnlocker));

    let optiscaler = OPTISCALER_NAMES
        .iter()
        .map(|n| bin.join(n))
        .find(|p| p.is_file() && identify_fg_tool(p) == Some(FgToolKind::OptiScaler))
        .map(|dll| {
            let ini = std::fs::read(bin.join("OptiScaler.ini"))
                .ok()
                .map(|b| parse_optiscaler_ini(&String::from_utf8_lossy(&b)));
            (dll, ini)
        });

    let has_streamline = bin.join("streamline").join("sl.interposer.dll").is_file()
        || bin.join("dlss").join("sl.interposer.dll").is_file();

    let mut parts_it = Vec::new();
    let mut parts_en = Vec::new();
    let mut hints_it = Vec::new();
    let mut hints_en = Vec::new();
    let mut status = CheckStatus::Ok;

    if let Some((dll, ini)) = &optiscaler {
        let name = dll.file_name().and_then(|n| n.to_str()).unwrap_or("OptiScaler");
        match ini {
            Some(cfg) if cfg.through_streamline() => {
                let out = cfg.output.as_deref().unwrap_or("auto");
                parts_it.push(format!("OptiScaler ({name}, Streamline -> {out})"));
                parts_en.push(format!("OptiScaler ({name}, Streamline -> {out})"));
                if !has_streamline {
                    status = CheckStatus::Warn;
                    hints_it.push("OptiScaler usa FGInput=dlssg/nukems ma sl.interposer.dll manca in bin\\streamline\\: copia i file Streamline per attivare il routing automatico.".to_owned());
                    hints_en.push("OptiScaler uses FGInput=dlssg/nukems but sl.interposer.dll is missing in bin\\streamline\\: place Streamline DLLs there for auto-routing.".to_owned());
                }
            }
            Some(_) => {
                parts_it.push(format!("OptiScaler ({name}, OptiScaler.ini rilevato)"));
                parts_en.push(format!("OptiScaler ({name}, OptiScaler.ini found)"));
            }
            None => {
                parts_it.push(format!("OptiScaler ({name}, senza OptiScaler.ini)"));
                parts_en.push(format!("OptiScaler ({name}, no OptiScaler.ini)"));
            }
        }
        if let Some(preset) = ini.as_ref().and_then(|c| c.dlss_preset) {
            status = CheckStatus::Warn;
            hints_it.push(format!(
                "OptiScaler.ini forza il preset DLSS {preset} (RenderPresetOverride=true): imposta RenderPresetOverride=auto se noti shimmer."
            ));
            hints_en.push(format!(
                "OptiScaler.ini forces DLSS preset {preset} (RenderPresetOverride=true): set RenderPresetOverride=auto if shimmering occurs."
            ));
        }
    }

    if let Some(dll) = &unlocker {
        let name = dll.file_name().and_then(|n| n.to_str()).unwrap_or("MFGUnlocker");
        parts_it.push(format!("MFG Unlocker ({name})"));
        parts_en.push(format!("MFG Unlocker ({name})"));
    }

    let (detail_it, detail_en) = if parts_it.is_empty() {
        (
            "Nessun proxy OptiScaler o MFG Unlocker rilevato in bin\\".to_owned(),
            "No OptiScaler or MFG Unlocker proxy detected in bin\\".to_owned(),
        )
    } else {
        (parts_it.join(" · "), parts_en.join(" · "))
    };

    CheckItem {
        id: "fg_tools".to_owned(),
        status: status.as_str().to_owned(),
        title_it: "Tool FG Esterni (OptiScaler / MFG Unlocker)".to_owned(),
        title_en: "External FG Tools (OptiScaler / MFG Unlocker)".to_owned(),
        detail_it,
        detail_en,
        hint_it: hints_it.join(" "),
        hint_en: hints_en.join(" "),
        action: None,
    }
}

/// Informational check scanning standard locations for NVIDIA Reflex 2 Frame Warp (`nvngx_latewarp.dll`).
/// Never warns or fails PC Check when absent.
pub fn eval_latewarp(larp_exe: &Path) -> CheckItem {
    let env_latewarp = std::env::var("LARP_LATEWARP_PATH").ok();
    let env_dlss = std::env::var("LARP_DLSS_PATH").ok();
    eval_latewarp_with(
        larp_exe,
        env_latewarp.as_deref(),
        env_dlss.as_deref(),
        Path::new(r"C:\ProgramData\NVIDIA\NGX\models\latewarp"),
    )
}

fn find_latewarp_in_dir(dir: &Path, depth: u8) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join("nvngx_latewarp.dll");
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_latewarp_in_dir(&p, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn eval_latewarp_with(
    larp_exe: &Path,
    env_latewarp: Option<&str>,
    env_dlss: Option<&str>,
    program_data_dir: &Path,
) -> CheckItem {
    let mut found: Option<PathBuf> = None;

    if let Some(raw) = env_latewarp.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(raw);
        if p.is_file() {
            found = Some(p.to_path_buf());
        } else if let Some(hit) = find_latewarp_in_dir(p, 1) {
            found = Some(hit);
        }
    }

    if found.is_none() {
        if let Some(raw) = env_dlss.map(str::trim).filter(|s| !s.is_empty()) {
            found = find_latewarp_in_dir(Path::new(raw), 0);
        }
    }

    if found.is_none() && !larp_exe.as_os_str().is_empty() {
        if let Some(bin) = larp_exe.parent() {
            for sub in ["dlss", "streamline"] {
                let candidate = bin.join(sub).join("nvngx_latewarp.dll");
                if candidate.is_file() {
                    found = Some(candidate);
                    break;
                }
            }
        }
    }

    if found.is_none() {
        found = find_latewarp_in_dir(program_data_dir, 3);
    }

    if let Some(dll_path) = found {
        CheckItem {
            id: "latewarp".to_owned(),
            status: CheckStatus::Ok.as_str().to_owned(),
            title_it: "NVIDIA Reflex 2 Frame Warp (nvngx_latewarp.dll)".to_owned(),
            title_en: "NVIDIA Reflex 2 Frame Warp (nvngx_latewarp.dll)".to_owned(),
            detail_it: format!("Rilevato: {}", dll_path.display()),
            detail_en: format!("Detected: {}", dll_path.display()),
            hint_it: "Puoi attivare Reflex 2 Frame Warp in Display & Upscaling (opzionale)."
                .to_owned(),
            hint_en: "You can enable Reflex 2 Frame Warp under Display & Upscaling (optional)."
                .to_owned(),
            action: None,
        }
    } else {
        CheckItem {
            id: "latewarp".to_owned(),
            status: CheckStatus::Info.as_str().to_owned(),
            title_it: "NVIDIA Reflex 2 Frame Warp (Opzionale)".to_owned(),
            title_en: "NVIDIA Reflex 2 Frame Warp (Optional)".to_owned(),
            detail_it: "nvngx_latewarp.dll non installata — modulo opzionale in standby".to_owned(),
            detail_en: "nvngx_latewarp.dll not installed — optional feature in standby".to_owned(),
            hint_it: "Opzionale: per usare Reflex 2 Frame Warp copia nvngx_latewarp.dll in bin\\dlss\\ (o bin\\streamline\\)."
                .to_owned(),
            hint_en: "Optional: to use Reflex 2 Frame Warp, place nvngx_latewarp.dll in bin\\dlss\\ (or bin\\streamline\\)."
                .to_owned(),
            action: None,
        }
    }
}

pub fn recommend_preset(
    gpu: Option<&GpuInfo>,
    threads: usize,
    fail_count: usize,
) -> (&'static str, &'static str, &'static str) {
    if fail_count > 0 {
        return (
            "safe_diagnostic",
            "Sicuro / Diagnostico",
            "Safe / Diagnostic",
        );
    }
    let low_cpu = threads > 0 && threads < 8;
    match gpu {
        Some(g) if g.dedicated_vram >= 15 * GIB && !low_cpu => (
            "nvidia_16_24gb_ultra",
            "NVIDIA 16–24 GB Ultra",
            "NVIDIA 16–24 GB Ultra",
        ),
        Some(g) if g.dedicated_vram >= (95 * GIB) / 10 => (
            "nvidia_12gb_lossless",
            "NVIDIA 12 GB Lossless",
            "NVIDIA 12 GB Lossless",
        ),
        _ => ("nvidia_8gb", "NVIDIA 8 GB", "NVIDIA 8 GB"),
    }
}

fn format_gib(bytes: u64) -> String {
    let gib = bytes as f64 / (GIB as f64);
    if gib >= 100.0 {
        format!("{gib:.0}")
    } else {
        format!("{gib:.1}")
    }
}

fn count_files_with_ext(dir: &Path, ext: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            let p = e.path();
            p.is_file()
                && p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case(ext))
        })
        .count()
}

fn detect_cpu_simd() -> (bool, bool) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        (
            std::arch::is_x86_feature_detected!("avx2"),
            std::arch::is_x86_feature_detected!("fma"),
        )
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        (false, false)
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn reg_read_string(subkey: &str, value_name: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    let sub = to_wide_null(subkey);
    let val = to_wide_null(value_name);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: valid wide null-terminated subkey path and out handle.
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return None;
    }

    let mut reg_type: u32 = 0;
    let mut byte_len: u32 = 0;
    // SAFETY: size query on open registry handle.
    let rc_sz = unsafe {
        RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if rc_sz != ERROR_SUCCESS || reg_type != REG_SZ || byte_len == 0 {
        unsafe { RegCloseKey(hkey) };
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut actual = (buf.len() * 2) as u32;
    // SAFETY: `buf` has room for `actual` bytes.
    let rc_val = unsafe {
        RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut actual,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if rc_val != ERROR_SUCCESS {
        return None;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]).trim().to_owned())
}

#[cfg(windows)]
fn reg_read_dword(subkey: &str, value_name: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    let sub = to_wide_null(subkey);
    let val = to_wide_null(value_name);
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: valid wide null-terminated subkey path and out handle.
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return None;
    }

    let mut reg_type: u32 = 0;
    let mut data: u32 = 0;
    let mut size: u32 = size_of::<u32>() as u32;
    // SAFETY: `data` is 4 bytes matching `size`.
    let rc_val = unsafe {
        RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            (&raw mut data).cast::<u8>(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(hkey) };
    (rc_val == ERROR_SUCCESS && reg_type == REG_DWORD && size == 4).then_some(data)
}

#[cfg(windows)]
fn detect_cpu_name() -> String {
    reg_read_string(
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    )
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "x86-64 CPU".to_owned())
}

#[cfg(not(windows))]
fn detect_cpu_name() -> String {
    "CPU".to_owned()
}

#[cfg(windows)]
fn detect_memory_status() -> (u64, u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: initialized `MEMORYSTATUSEX` with exact `dwLength`.
    let ok = unsafe { GlobalMemoryStatusEx(&mut ms) };
    if ok != 0 {
        (ms.ullTotalPhys, ms.ullAvailPageFile, ms.ullTotalPageFile)
    } else {
        (0, 0, 0)
    }
}

#[cfg(not(windows))]
fn detect_memory_status() -> (u64, u64, u64) {
    (0, 0, 0)
}

#[cfg(windows)]
fn detect_windows_and_hags() -> (u32, String, Option<u32>) {
    let build = reg_read_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )
    .and_then(|s| s.parse::<u32>().ok())
    .unwrap_or(0);
    let display = reg_read_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "DisplayVersion",
    )
    .unwrap_or_default();
    let hags = reg_read_dword(
        r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers",
        "HwSchMode",
    );
    (build, display, hags)
}

#[cfg(not(windows))]
fn detect_windows_and_hags() -> (u32, String, Option<u32>) {
    (0, String::new(), None)
}

#[cfg(windows)]
fn detect_primary_gpu() -> Option<GpuInfo> {
    use std::ffi::c_void;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: [u32; 2],
        flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
        fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *mut c_void;
        fn FreeLibrary(hLibModule: *mut c_void) -> i32;
    }

    type CreateDxgiFactory1Fn = unsafe extern "system" fn(*const Guid, *mut *mut c_void) -> i32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type EnumAdapters1Fn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDesc1Fn = unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32;

    const IID_IDXGIFACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };
    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    let dll_name = to_wide_null("dxgi.dll");
    // SAFETY: loading system `dxgi.dll` and invoking standard COM vtable entries.
    unsafe {
        let module = LoadLibraryW(dll_name.as_ptr());
        if module.is_null() {
            return None;
        }
        let proc = GetProcAddress(module, b"CreateDXGIFactory1\0".as_ptr());
        if proc.is_null() {
            FreeLibrary(module);
            return None;
        }
        let create_factory: CreateDxgiFactory1Fn = std::mem::transmute(proc);
        let mut factory: *mut c_void = std::ptr::null_mut();
        if create_factory(&IID_IDXGIFACTORY1, &mut factory) < 0 || factory.is_null() {
            FreeLibrary(module);
            return None;
        }

        let f_vtable = *(factory as *const *const *const c_void);
        let enum_adapters1: EnumAdapters1Fn = std::mem::transmute(*f_vtable.add(12));
        let f_release: ReleaseFn = std::mem::transmute(*f_vtable.add(2));

        let mut best: Option<GpuInfo> = None;
        for idx in 0..16u32 {
            let mut adapter: *mut c_void = std::ptr::null_mut();
            if enum_adapters1(factory, idx, &mut adapter) < 0 || adapter.is_null() {
                break;
            }
            let a_vtable = *(adapter as *const *const *const c_void);
            let get_desc1: GetDesc1Fn = std::mem::transmute(*a_vtable.add(10));
            let a_release: ReleaseFn = std::mem::transmute(*a_vtable.add(2));

            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            if get_desc1(adapter, &mut desc) >= 0 && (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) == 0 {
                let end = desc
                    .description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.description.len());
                let name = String::from_utf16_lossy(&desc.description[..end])
                    .trim()
                    .to_owned();
                let vram = desc.dedicated_video_memory as u64;
                if best.as_ref().is_none_or(|b| vram > b.dedicated_vram) {
                    best = Some(GpuInfo {
                        name,
                        vendor: GpuVendor::from_pci_id(desc.vendor_id),
                        vendor_id: desc.vendor_id,
                        device_id: desc.device_id,
                        dedicated_vram: vram,
                    });
                }
            }
            a_release(adapter);
        }

        f_release(factory);
        FreeLibrary(module);
        best
    }
}

#[cfg(not(windows))]
fn detect_primary_gpu() -> Option<GpuInfo> {
    None
}

#[cfg(windows)]
fn disk_free_bytes(path: &Path) -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
    }

    // Walk up to the nearest existing ancestor (or drive root) if `cache/` doesn't exist yet.
    let probe: PathBuf = path
        .ancestors()
        .find(|p| p.exists())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf());
    let wide = to_wide_null(&probe.to_string_lossy());
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    // SAFETY: valid null-terminated wide path and writable u64 outputs.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some(avail)
}

#[cfg(not(windows))]
fn disk_free_bytes(_path: &Path) -> Option<u64> {
    None
}

#[cfg(windows)]
fn detect_rtss_overlay() -> (bool, bool) {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenFileMappingW(dwDesiredAccess: u32, bInheritHandle: i32, lpName: *const u16) -> *mut c_void;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn GetModuleHandleW(lpModuleName: *const u16) -> *mut c_void;
    }

    const FILE_MAP_READ: u32 = 0x0004;
    let shm_name = to_wide_null("RTSSSharedMemoryV2");
    let dll_name = to_wide_null("RTSSHooks64.dll");
    // SAFETY: read-only probes for RTSS's well-known shared-memory section and injected hook DLL.
    unsafe {
        let shm = OpenFileMappingW(FILE_MAP_READ, 0, shm_name.as_ptr());
        let rtss_running = !shm.is_null();
        if rtss_running {
            CloseHandle(shm);
        }
        let hook_loaded = !GetModuleHandleW(dll_name.as_ptr()).is_null();
        (rtss_running, hook_loaded)
    }
}

#[cfg(not(windows))]
fn detect_rtss_overlay() -> (bool, bool) {
    (false, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_ram_gpu_hags_and_disk_thresholds_classify_accurately() {
        // CPU
        assert_eq!(eval_cpu("Test", 16, true, true).status, "ok");
        assert_eq!(eval_cpu("Test", 6, true, true).status, "warn");
        assert_eq!(eval_cpu("Test", 16, false, false).status, "fail");

        // RAM & commit
        assert_eq!(eval_ram(32 * GIB, 20 * GIB, 48 * GIB).status, "ok");
        assert_eq!(eval_ram(16 * GIB, 12 * GIB, 32 * GIB).status, "warn");
        assert_eq!(eval_ram(32 * GIB, 4 * GIB, 36 * GIB).status, "warn");
        assert_eq!(eval_ram(8 * GIB, 12 * GIB, 24 * GIB).status, "fail");

        // GPU VRAM & generation
        let rtx5090 = GpuInfo {
            name: "NVIDIA GeForce RTX 5090".to_owned(),
            vendor: GpuVendor::Nvidia,
            vendor_id: 0x10DE,
            device_id: 0x2B85,
            dedicated_vram: 24 * GIB,
        };
        let rtx5070 = GpuInfo {
            name: "NVIDIA GeForce RTX 5070".to_owned(),
            vendor: GpuVendor::Nvidia,
            vendor_id: 0x10DE,
            device_id: 0x2F04,
            dedicated_vram: 11_700 * MIB,
        };
        let rtx3070 = GpuInfo {
            name: "NVIDIA GeForce RTX 3070".to_owned(),
            vendor: GpuVendor::Nvidia,
            vendor_id: 0x10DE,
            device_id: 0x2484,
            dedicated_vram: 8 * GIB,
        };
        let rtx2060 = GpuInfo {
            name: "NVIDIA GeForce RTX 2060 SUPER".to_owned(),
            vendor: GpuVendor::Nvidia,
            vendor_id: 0x10DE,
            device_id: 0x1F06,
            dedicated_vram: 8 * GIB,
        };
        let low_gpu = GpuInfo {
            name: "Old 4GB GPU".to_owned(),
            vendor: GpuVendor::Amd,
            vendor_id: 0x1002,
            device_id: 0x67DF,
            dedicated_vram: 4 * GIB,
        };
        assert_eq!(eval_gpu(Some(&rtx5090)).status, "ok");
        assert_eq!(eval_gpu(Some(&rtx5070)).status, "ok");
        let rtx30_check = eval_gpu(Some(&rtx3070));
        assert_eq!(rtx30_check.status, "warn");
        assert!(rtx30_check.detail_en.contains("FSR FG / MVFG"));
        assert!(rtx30_check.hint_en.contains("FSR FG or MVFG"));
        assert_eq!(eval_gpu(Some(&low_gpu)).status, "fail");
        assert_eq!(eval_gpu(None).status, "fail");
        assert_eq!(rtx3070.recommended_nv_profile_mb(), 1024);
        assert_eq!(rtx5070.recommended_nv_profile_mb(), 2048);

        // HAGS
        assert_eq!(eval_windows_hags(26100, "24H2", Some(2)).status, "ok");
        assert_eq!(eval_windows_hags(26100, "24H2", Some(1)).status, "warn");
        assert_eq!(eval_windows_hags(19045, "22H2", None).status, "warn");

        // Disk free space (with valid game path)
        let exe_path = std::env::current_exe().unwrap();
        let cache = Path::new("D:\\Larp\\cache");
        assert_eq!(
            eval_game_and_disk(true, "D:\\Game", Some(&exe_path), cache, Some(50 * GIB)).status,
            "ok"
        );
        assert_eq!(
            eval_game_and_disk(true, "D:\\Game", Some(&exe_path), cache, Some(15 * GIB)).status,
            "warn"
        );
        assert_eq!(
            eval_game_and_disk(true, "D:\\Game", Some(&exe_path), cache, Some(5 * GIB)).status,
            "fail"
        );
        assert_eq!(
            eval_game_and_disk(false, "", None, cache, Some(50 * GIB)).status,
            "fail"
        );

        // Preset recommendation across VRAM tiers & CPU thread count
        assert_eq!(recommend_preset(Some(&rtx5090), 16, 0).0, "nvidia_16_24gb_ultra");
        assert_eq!(recommend_preset(Some(&rtx5090), 6, 0).0, "nvidia_12gb_lossless");
        assert_eq!(recommend_preset(Some(&rtx5070), 16, 0).0, "nvidia_12gb_lossless");
        assert_eq!(recommend_preset(Some(&rtx3070), 16, 0).0, "nvidia_8gb");
        assert_eq!(recommend_preset(Some(&rtx5070), 16, 1).0, "safe_diagnostic");
        // RTSS overlay conflict warning (non-blocking: warn when present, ok when absent)
        assert_eq!(eval_rtss_overlay(false, false).status, "ok");
        assert_eq!(eval_rtss_overlay(true, false).status, "warn");
        assert_eq!(eval_rtss_overlay(false, true).status, "warn");
        let rtss_both = eval_rtss_overlay(true, true);
        assert_eq!(rtss_both.status, "warn");
        assert!(rtss_both.hint_en.contains("larp.exe"));
        assert!(rtss_both.hint_it.contains("larp.exe"));

        // Resizable BAR / SAM classification
        assert_eq!(eval_rebar(Some(&rtx5070), Some(true)).status, "ok");
        let rebar_off = eval_rebar(Some(&rtx5070), Some(false));
        assert_eq!(rebar_off.status, "warn");
        assert!(rebar_off.hint_en.contains("Above 4G Decoding"));
        assert!(rebar_off.hint_it.contains("Above 4G Decoding"));
        assert_eq!(eval_rebar(Some(&rtx5070), None).status, "ok");
        // Pre-RTX 30 NVIDIA never warns even if large_bar is Some(false)
        assert_eq!(eval_rebar(Some(&rtx2060), Some(false)).status, "ok");
        assert_eq!(eval_rebar(None, None).status, "ok");
    }

    fn test_string_table(pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut out = vec![0u8; 6];
        for (key, value) in pairs {
            while out.len() % 4 != 2 {
                out.push(0);
            }
            out.extend([0u8; 6]);
            for text in [key, value] {
                out.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
                while !out.len().is_multiple_of(4) {
                    out.push(0);
                }
            }
        }
        out
    }

    fn test_pe_with_rsrc(rsrc: &[u8]) -> Vec<u8> {
        let mut pe = vec![0u8; 0x400];
        pe[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(&0x4550u32.to_le_bytes());
        pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        pe[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes());
        let table = 0x80 + 24 + 0xF0;
        pe[table..table + 8].copy_from_slice(b".rsrc\0\0\0");
        pe[table + 16..table + 20].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        pe[table + 20..table + 24].copy_from_slice(&0x400u32.to_le_bytes());
        pe.extend_from_slice(rsrc);
        pe
    }

    #[test]
    fn fg_tools_detects_optiscaler_proxy_and_streamline_readiness() {
        let root = std::env::temp_dir().join(format!("fluid-launcher-fgtools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake_larp = bin.join("larp.exe");
        std::fs::write(&fake_larp, b"MZ").unwrap();

        // Empty bin -> ok, nothing detected
        let clean = eval_fg_tools(&fake_larp);
        assert_eq!(clean.status, "ok");
        assert!(clean.detail_en.contains("No OptiScaler"));

        // Drop OptiScaler disguised as dxgi.dll + Streamline-routed OptiScaler.ini (missing Streamline -> warn)
        let opti_pe = test_pe_with_rsrc(&test_string_table(&[
            ("ProductName", "OptiScaler"),
            ("OriginalFilename", "OptiScaler.dll"),
        ]));
        std::fs::write(bin.join("dxgi.dll"), &opti_pe).unwrap();
        std::fs::write(
            bin.join("OptiScaler.ini"),
            "[FrameGen]\nEnabled=true\nFGInput=DLSSG\nFGOutput=XeFG\n",
        )
        .unwrap();
        let warn_sl = eval_fg_tools(&fake_larp);
        assert_eq!(warn_sl.status, "warn");
        assert!(warn_sl.detail_en.contains("OptiScaler (dxgi.dll"));
        assert!(warn_sl.hint_en.contains("sl.interposer.dll"));

        // Add streamline/sl.interposer.dll -> becomes ok
        std::fs::create_dir_all(bin.join("streamline")).unwrap();
        std::fs::write(bin.join("streamline").join("sl.interposer.dll"), b"MZ").unwrap();
        let ok_sl = eval_fg_tools(&fake_larp);
        assert_eq!(ok_sl.status, "ok");
        assert!(ok_sl.detail_en.contains("Streamline -> xefg"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn latewarp_check_reports_info_when_missing_and_ok_when_found() {
        let root = std::env::temp_dir().join(format!("fluid-launcher-latewarp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        let fake_pd = root.join("ngx_models");
        std::fs::create_dir_all(&bin).unwrap();
        let fake_larp = bin.join("larp.exe");
        std::fs::write(&fake_larp, b"MZ").unwrap();

        // Missing -> non-blocking "info"
        let missing = eval_latewarp_with(&fake_larp, None, None, &fake_pd);
        assert_eq!(missing.id, "latewarp");
        assert_eq!(missing.status, "info");
        assert!(missing.detail_en.contains("not installed"));

        // Present in bin\dlss\ -> "ok"
        std::fs::create_dir_all(bin.join("dlss")).unwrap();
        std::fs::write(bin.join("dlss").join("nvngx_latewarp.dll"), b"MZ").unwrap();
        let present = eval_latewarp_with(&fake_larp, None, None, &fake_pd);
        assert_eq!(present.id, "latewarp");
        assert_eq!(present.status, "ok");
        assert!(present.detail_en.contains("nvngx_latewarp.dll"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_pc_check_smoke_test_succeeds_without_panicking() {
        let cfg = LauncherConfig::default();
        let report = run_pc_check(&cfg);
        assert_eq!(report.checks.len(), 11);
        let info_count = report.checks.iter().filter(|c| c.status == "info").count();
        assert_eq!(
            report.ok_count + report.warn_count + report.fail_count + info_count,
            11
        );
        assert!(matches!(
            report.verdict.as_str(),
            "ready" | "warnings" | "issues"
        ));
    }
}
