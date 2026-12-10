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
    Warn,
    Fail,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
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

/// Runs all 7 PC readiness checks against the current machine and configuration.
pub fn run_pc_check(cfg: &LauncherConfig) -> PcCheckReport {
    let mut checks = Vec::with_capacity(7);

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
        CheckStatus::Ok => (String::new(), String::new()),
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
        CheckStatus::Ok => (String::new(), String::new()),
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
        CheckStatus::Ok => (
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
            dedicated_vram: 24 * GIB,
        };
        let rtx5070 = GpuInfo {
            name: "NVIDIA GeForce RTX 5070".to_owned(),
            vendor: GpuVendor::Nvidia,
            dedicated_vram: 11_700 * MIB,
        };
        let rtx3070 = GpuInfo {
            name: "NVIDIA GeForce RTX 3070".to_owned(),
            vendor: GpuVendor::Nvidia,
            dedicated_vram: 8 * GIB,
        };
        let low_gpu = GpuInfo {
            name: "Old 4GB GPU".to_owned(),
            vendor: GpuVendor::Amd,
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
    }

    #[test]
    fn run_pc_check_smoke_test_succeeds_without_panicking() {
        let cfg = LauncherConfig::default();
        let report = run_pc_check(&cfg);
        assert_eq!(report.checks.len(), 7);
        assert_eq!(report.ok_count + report.warn_count + report.fail_count, 7);
        assert!(matches!(
            report.verdict.as_str(),
            "ready" | "warnings" | "issues"
        ));
    }
}
