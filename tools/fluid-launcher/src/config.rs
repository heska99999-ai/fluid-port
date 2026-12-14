//! Configuration model, hardware presets, auto-detection, persistence, and
//! `LARP_*` environment variable generation for Fluid Port Launcher.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_FILENAME: &str = "fluid-launcher.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct EnvEntry {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

impl Default for EnvEntry {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: String::new(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    // UI & active preset
    pub ui_lang: String,
    pub preset: String,

    // Paths
    pub larp_exe: String,
    pub game_dir: String,
    pub game_exe: String,
    pub cache_dir: String,
    pub data_dir: String,

    // CLI launch options
    pub console: String,
    pub stream_budget_mb: String,
    pub card_budget_mb: String,

    // Display & Upscaling
    pub resolution: String,
    pub display_mode: String,
    pub frame_rate: String,
    pub upscaler: String,
    pub upscaler_scale: String,
    pub dlss_preset: String,
    pub ray_reconstruction: String,
    pub rr_preset: String,
    pub anisotropy: String,
    pub mip_bias: String,
    pub frame_generation: String,
    pub frame_generator: String,
    pub fg_backend: String,
    pub reflex: String,
    pub reflex_sleep: bool,
    #[serde(default = "default_frame_warp")]
    pub frame_warp: String,
    pub sharpening: String,
    pub plane_filter: bool,
    pub turn_limit: bool,
    pub hdr: bool,
    pub skip_intro: bool,
    pub perf_overlay: String,

    // VRAM 8–24 GB & GPU (Pack 8–21.1)
    pub texheap_pack: bool,
    pub kept_by_heap: bool,
    pub card_reserve: String,
    pub card_trim: bool,
    pub upload_trim: bool,
    pub upload_prereserve: String,
    pub snapshot_pool_cap: String,
    pub kept_mips_mb: String,
    pub send_as_prepared: bool,
    pub driver_cache_trim: bool,
    pub rt_fast_trace: bool,
    pub residency_priority: bool,
    // Pack 12–21.1
    pub committed_rt_placed_test: bool,
    pub alias_direct: bool,
    pub arena_keep: bool,
    pub share_pool: bool,
    pub card_heap_mb: String,
    pub stream_small_reserve: bool,
    pub heap_direct: String,
    pub object_direct: String,

    // CPU, Audio & Gameplay
    pub record_priority: bool,
    pub audio_async: bool,
    pub audio_lock: bool,
    pub audio_priority: bool,
    pub denormals: bool,
    pub short_spin: bool,
    pub weather_fix: bool,
    pub cull_first: bool,
    pub async_pipelines: bool,
    pub submit_ahead: bool,
    pub stage_profile: bool,
    pub card_times: bool,
    pub lds_meet_all: bool,
    pub pipeline_wait_ms: String,
    pub preload_threads: String,
    pub dstorage_workers: String,
    pub dstorage_staging_mb: String,
    pub defer_lists: String,
    pub controls_mode: String,
    pub game_lang: String,

    // Custom KEY=VALUE overrides
    pub extra_env: Vec<EnvEntry>,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        let mut cfg = Self {
            ui_lang: "it".to_owned(),
            preset: "nvidia_12gb_lossless".to_owned(),
            larp_exe: String::new(),
            game_dir: String::new(),
            game_exe: String::new(),
            cache_dir: String::new(),
            data_dir: String::new(),
            console: "series-x".to_owned(),
            stream_budget_mb: "4200".to_owned(),
            card_budget_mb: String::new(),
            resolution: "default".to_owned(),
            display_mode: "borderless".to_owned(),
            frame_rate: "60".to_owned(),
            upscaler: "default".to_owned(),
            upscaler_scale: "default".to_owned(),
            dlss_preset: "K".to_owned(),
            ray_reconstruction: "default".to_owned(),
            rr_preset: "default".to_owned(),
            anisotropy: "16".to_owned(),
            mip_bias: "auto-soft".to_owned(),
            frame_generation: "default".to_owned(),
            frame_generator: "dlss".to_owned(),
            fg_backend: "default".to_owned(),
            reflex: "boost".to_owned(),
            reflex_sleep: true,
            frame_warp: default_frame_warp(),
            sharpening: "default".to_owned(),
            plane_filter: true,
            turn_limit: false,
            hdr: false,
            skip_intro: false,
            perf_overlay: "off".to_owned(),
            texheap_pack: true,
            kept_by_heap: true,
            card_reserve: "auto".to_owned(),
            card_trim: true,
            upload_trim: true,
            upload_prereserve: "on".to_owned(),
            snapshot_pool_cap: "64".to_owned(),
            kept_mips_mb: String::new(),
            send_as_prepared: true,
            driver_cache_trim: true,
            rt_fast_trace: true,
            residency_priority: true,
            committed_rt_placed_test: true,
            alias_direct: true,
            arena_keep: true,
            share_pool: true,
            card_heap_mb: "auto".to_owned(),
            stream_small_reserve: true,
            heap_direct: "auto".to_owned(),
            object_direct: "auto".to_owned(),
            record_priority: true,
            audio_async: true,
            audio_lock: true,
            audio_priority: true,
            denormals: true,
            short_spin: false,
            weather_fix: true,
            cull_first: true,
            async_pipelines: false,
            submit_ahead: true,
            stage_profile: false,
            card_times: false,
            lds_meet_all: false,
            pipeline_wait_ms: "8".to_owned(),
            preload_threads: "12".to_owned(),
            dstorage_workers: "4".to_owned(),
            dstorage_staging_mb: "128".to_owned(),
            defer_lists: "1".to_owned(),
            controls_mode: "auto".to_owned(),
            game_lang: "default".to_owned(),
            extra_env: Vec::new(),
        };
        cfg.apply_preset("nvidia_12gb_lossless");
        cfg
    }
}

impl LauncherConfig {
    /// Maps legacy preset IDs (`rtx5070_lossless`, `balanced_1440p`) onto the
    /// generalized Pack 15 NVIDIA VRAM-tier preset IDs for backwards compatibility.
    pub fn normalize_preset_id(name: &str) -> &str {
        match name.trim() {
            "rtx5070_lossless" | "nvidia_12gb_lossless" => "nvidia_12gb_lossless",
            "balanced_1440p" | "nvidia_8gb" => "nvidia_8gb",
            "nvidia_16_24gb_ultra" => "nvidia_16_24gb_ultra",
            "safe_diagnostic" => "safe_diagnostic",
            _ => "custom",
        }
    }

    /// Recommended NVIDIA Shader Heap size (MiB) for the active preset.
    pub fn recommended_nv_profile_mb(&self) -> u32 {
        match Self::normalize_preset_id(&self.preset) {
            "nvidia_8gb" => 1024,
            _ => 2048,
        }
    }

    /// Applies one of the built-in hardware presets without overwriting user paths,
    /// UI language, or custom extra environment pairs.
    pub fn apply_preset(&mut self, name: &str) {
        match Self::normalize_preset_id(name) {
            "nvidia_12gb_lossless" => {
                self.preset = "nvidia_12gb_lossless".to_owned();
                self.console = "series-x".to_owned();
                self.stream_budget_mb = "4200".to_owned();
                self.card_budget_mb.clear();

                self.resolution = "default".to_owned();
                self.display_mode = "borderless".to_owned();
                self.frame_rate = "default".to_owned();
                self.upscaler = "default".to_owned();
                self.upscaler_scale = "default".to_owned();
                self.dlss_preset = "K".to_owned();
                self.ray_reconstruction = "default".to_owned();
                self.rr_preset = "default".to_owned();
                self.anisotropy = "16".to_owned();
                self.mip_bias = "auto-soft".to_owned();
                self.frame_generation = "default".to_owned();
                self.frame_generator = "default".to_owned();
                self.fg_backend = "default".to_owned();
                self.reflex = "default".to_owned();
                self.reflex_sleep = true;
                self.frame_warp = "off".to_owned();
                self.sharpening = "default".to_owned();
                self.plane_filter = true;
                self.turn_limit = false;
                self.perf_overlay = "off".to_owned();

                self.texheap_pack = true;
                self.kept_by_heap = true;
                self.card_reserve = "auto".to_owned();
                self.card_trim = true;
                self.upload_trim = true;
                self.upload_prereserve = "on".to_owned();
                self.snapshot_pool_cap = "64".to_owned();
                self.kept_mips_mb.clear();
                self.send_as_prepared = true;
                self.driver_cache_trim = true;
                self.rt_fast_trace = true;
                self.residency_priority = true;
                self.committed_rt_placed_test = true;
                self.alias_direct = true;
                self.arena_keep = true;
                self.share_pool = true;
                self.card_heap_mb = "auto".to_owned();
                self.stream_small_reserve = true;
                self.heap_direct = "auto".to_owned();
                self.object_direct = "auto".to_owned();

                self.record_priority = true;
                self.audio_async = true;
                self.audio_lock = true;
                self.audio_priority = true;
                self.denormals = true;
                self.short_spin = false;
                self.weather_fix = true;
                self.cull_first = true;
                self.async_pipelines = false;
                self.submit_ahead = true;
                self.stage_profile = false;
                self.card_times = false;
                self.lds_meet_all = false;
                self.pipeline_wait_ms = "8".to_owned();
                self.preload_threads = "12".to_owned();
                self.dstorage_workers = "4".to_owned();
                self.dstorage_staging_mb = "128".to_owned();
                self.defer_lists = "1".to_owned();
                self.game_lang = "default".to_owned();
            }
            "nvidia_8gb" => {
                self.preset = "nvidia_8gb".to_owned();
                self.console = "series-x".to_owned();
                self.stream_budget_mb = "2800".to_owned();
                self.card_budget_mb.clear();

                self.resolution = "1920x1080".to_owned();
                self.display_mode = "borderless".to_owned();
                self.frame_rate = "default".to_owned();
                self.upscaler = "dlss".to_owned();
                self.upscaler_scale = "quality".to_owned();
                self.dlss_preset = "K".to_owned();
                self.ray_reconstruction = "default".to_owned();
                self.rr_preset = "default".to_owned();
                self.anisotropy = "8".to_owned();
                self.mip_bias = "auto-soft".to_owned();
                self.frame_generation = "default".to_owned();
                self.frame_generator = "default".to_owned();
                self.fg_backend = "default".to_owned();
                self.reflex = "default".to_owned();
                self.reflex_sleep = true;
                self.frame_warp = "off".to_owned();
                self.sharpening = "default".to_owned();
                self.plane_filter = true;
                self.turn_limit = false;
                self.perf_overlay = "off".to_owned();

                self.texheap_pack = true;
                self.kept_by_heap = true;
                self.card_reserve = "auto".to_owned();
                self.card_trim = true;
                self.upload_trim = true;
                self.upload_prereserve = "off".to_owned();
                self.snapshot_pool_cap = "64".to_owned();
                self.kept_mips_mb = "256".to_owned();
                self.send_as_prepared = true;
                self.driver_cache_trim = true;
                self.rt_fast_trace = true;
                self.residency_priority = true;
                self.committed_rt_placed_test = true;
                self.alias_direct = true;
                self.arena_keep = true;
                self.share_pool = true;
                self.card_heap_mb = "auto".to_owned();
                self.stream_small_reserve = true;
                self.heap_direct = "auto".to_owned();
                self.object_direct = "auto".to_owned();

                self.record_priority = true;
                self.audio_async = true;
                self.audio_lock = true;
                self.audio_priority = true;
                self.denormals = true;
                self.short_spin = false;
                self.weather_fix = true;
                self.cull_first = true;
                self.async_pipelines = false;
                self.submit_ahead = false;
                self.stage_profile = false;
                self.card_times = false;
                self.lds_meet_all = false;
                self.pipeline_wait_ms = "4".to_owned();
                self.preload_threads = "default".to_owned();
                self.dstorage_workers = "default".to_owned();
                self.dstorage_staging_mb = "64".to_owned();
                self.defer_lists = "0".to_owned();
                self.game_lang = "default".to_owned();
            }
            "nvidia_16_24gb_ultra" => {
                self.preset = "nvidia_16_24gb_ultra".to_owned();
                self.console = "series-x".to_owned();
                self.stream_budget_mb = "6000".to_owned();
                self.card_budget_mb.clear();

                self.resolution = "2560x1440".to_owned();
                self.display_mode = "borderless".to_owned();
                self.frame_rate = "default".to_owned();
                self.upscaler = "default".to_owned();
                self.upscaler_scale = "native".to_owned();
                self.dlss_preset = "K".to_owned();
                self.ray_reconstruction = "default".to_owned();
                self.rr_preset = "default".to_owned();
                self.anisotropy = "16".to_owned();
                self.mip_bias = "auto-soft".to_owned();
                self.frame_generation = "default".to_owned();
                self.frame_generator = "default".to_owned();
                self.fg_backend = "default".to_owned();
                self.reflex = "default".to_owned();
                self.reflex_sleep = true;
                self.frame_warp = "off".to_owned();
                self.sharpening = "default".to_owned();
                self.plane_filter = true;
                self.turn_limit = false;
                self.perf_overlay = "off".to_owned();

                self.texheap_pack = true;
                self.kept_by_heap = true;
                self.card_reserve = "auto".to_owned();
                self.card_trim = true;
                self.upload_trim = true;
                self.upload_prereserve = "on".to_owned();
                self.snapshot_pool_cap = "64".to_owned();
                self.kept_mips_mb.clear();
                self.send_as_prepared = true;
                self.driver_cache_trim = true;
                self.rt_fast_trace = true;
                self.residency_priority = true;
                self.committed_rt_placed_test = true;
                self.alias_direct = true;
                self.arena_keep = true;
                self.share_pool = true;
                self.card_heap_mb = "auto".to_owned();
                self.stream_small_reserve = true;
                self.heap_direct = "auto".to_owned();
                self.object_direct = "auto".to_owned();

                self.record_priority = true;
                self.audio_async = true;
                self.audio_lock = true;
                self.audio_priority = true;
                self.denormals = true;
                self.short_spin = false;
                self.weather_fix = true;
                self.cull_first = true;
                self.async_pipelines = false;
                self.submit_ahead = true;
                self.stage_profile = false;
                self.card_times = false;
                self.lds_meet_all = false;
                self.pipeline_wait_ms = "8".to_owned();
                self.preload_threads = "default".to_owned();
                self.dstorage_workers = "8".to_owned();
                self.dstorage_staging_mb = "128".to_owned();
                self.defer_lists = "1".to_owned();
                self.game_lang = "default".to_owned();
            }
            "safe_diagnostic" => {
                self.preset = "safe_diagnostic".to_owned();
                self.console = "series-x".to_owned();
                self.stream_budget_mb.clear();
                self.card_budget_mb.clear();

                self.resolution = "default".to_owned();
                self.display_mode = "windowed".to_owned();
                self.frame_rate = "60".to_owned();
                self.upscaler = "default".to_owned();
                self.upscaler_scale = "default".to_owned();
                self.dlss_preset = "default".to_owned();
                self.ray_reconstruction = "default".to_owned();
                self.rr_preset = "default".to_owned();
                self.anisotropy = "default".to_owned();
                self.mip_bias = "off".to_owned();
                self.frame_generation = "off".to_owned();
                self.frame_generator = "default".to_owned();
                self.fg_backend = "default".to_owned();
                self.reflex = "on".to_owned();
                self.reflex_sleep = true;
                self.frame_warp = "off".to_owned();
                self.sharpening = "off".to_owned();
                self.plane_filter = true;
                self.turn_limit = false;
                self.perf_overlay = "medium".to_owned();

                self.texheap_pack = true;
                self.kept_by_heap = true;
                self.card_reserve = "auto".to_owned();
                self.card_trim = true;
                self.upload_trim = true;
                self.upload_prereserve = "off".to_owned();
                self.snapshot_pool_cap = "64".to_owned();
                self.kept_mips_mb = "default".to_owned();
                self.send_as_prepared = false;
                self.driver_cache_trim = true;
                self.rt_fast_trace = true;
                self.residency_priority = true;
                self.committed_rt_placed_test = false;
                self.alias_direct = false;
                self.arena_keep = false;
                self.share_pool = false;
                self.card_heap_mb = "auto".to_owned();
                self.stream_small_reserve = true;
                self.heap_direct = "0".to_owned();
                self.object_direct = "0".to_owned();

                self.record_priority = true;
                self.audio_async = true;
                self.audio_lock = true;
                self.audio_priority = true;
                self.denormals = true;
                self.short_spin = false;
                self.weather_fix = false;
                self.cull_first = true;
                self.async_pipelines = false;
                self.submit_ahead = false;
                self.stage_profile = true;
                self.card_times = true;
                self.lds_meet_all = false;
                self.pipeline_wait_ms = "0".to_owned();
                self.preload_threads = "medium".to_owned();
                self.dstorage_workers = "default".to_owned();
                self.dstorage_staging_mb = "32".to_owned();
                self.defer_lists = "0".to_owned();
            }
            _ => {
                self.preset = "custom".to_owned();
            }
        }
    }

    /// Directory where `fluid-launcher.exe` lives (falls back to current dir).
    pub fn launcher_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn config_path() -> PathBuf {
        Self::launcher_dir().join(CONFIG_FILENAME)
    }

    pub fn load_or_detect() -> Self {
        let path = Self::config_path();
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<Self>(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        cfg.preset = Self::normalize_preset_id(&cfg.preset).to_owned();
        let larp_missing = cfg.larp_exe.trim().is_empty() || !Path::new(cfg.larp_exe.trim()).is_file();
        let dir_missing = cfg.game_dir.trim().is_empty() || !Path::new(cfg.game_dir.trim()).is_dir();
        let exe_missing = cfg.game_exe.trim().is_empty() || !Path::new(cfg.game_exe.trim()).is_file();
        if larp_missing || dir_missing || exe_missing {
            cfg.auto_detect(false);
        }
        cfg
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Self::config_path();
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize configuration: {e}"))?;
        std::fs::write(&path, body)
            .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
        Ok(path)
    }

    /// Auto-discovers `larp.exe`, `game_dir`, and `game_exe`.
    /// When `force` is true, existing values are refreshed if a valid candidate is found.
    pub fn auto_detect(&mut self, force: bool) -> AutoDetectReport {
        let base = Self::launcher_dir();
        let cwd = std::env::current_dir().unwrap_or_else(|_| base.clone());
        self.auto_detect_from(&base, &cwd, force)
    }

    fn auto_detect_from(&mut self, base: &Path, cwd: &Path, force: bool) -> AutoDetectReport {
        let mut report = AutoDetectReport::default();

        if force || self.larp_exe.trim().is_empty() || !Path::new(self.larp_exe.trim()).is_file() {
            if let Some(found) = detect_larp_exe(base, cwd) {
                self.larp_exe = found.to_string_lossy().into_owned();
                report.larp_found = true;
            }
        } else {
            report.larp_found = Path::new(self.larp_exe.trim()).is_file();
        }

        if force || self.game_dir.trim().is_empty() || !Path::new(self.game_dir.trim()).is_dir() {
            if let Some(dir) = detect_game_dir(&self.larp_exe, base, cwd) {
                self.game_dir = dir.to_string_lossy().into_owned();
                report.game_dir_found = true;
            }
        } else {
            report.game_dir_found = Path::new(self.game_dir.trim()).is_dir();
        }

        if (force || self.game_exe.trim().is_empty() || !Path::new(self.game_exe.trim()).is_file())
            && !self.game_dir.trim().is_empty()
        {
            if let Some(exe) = detect_game_exe(Path::new(self.game_dir.trim())) {
                self.game_exe = exe.to_string_lossy().into_owned();
                report.game_exe_found = true;
            }
        } else {
            report.game_exe_found = Path::new(self.game_exe.trim()).is_file();
        }

        report
    }

    /// Root installation folder of `larp.exe` (strips trailing `bin` folder if present).
    pub fn larp_root_dir(&self) -> PathBuf {
        let p = Path::new(self.larp_exe.trim());
        if let Some(parent) = p.parent() {
            let is_bin = parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
            if is_bin {
                if let Some(grand) = parent.parent() {
                    return grand.to_path_buf();
                }
            }
            if !parent.as_os_str().is_empty() {
                return parent.to_path_buf();
            }
        }
        Self::launcher_dir()
    }

    /// Effective cache directory (honors explicit override, portable `<larp_root>\cache`
    /// when outside the source repository, otherwise `%LOCALAPPDATA%\larp\cache`).
    pub fn effective_cache_dir(&self) -> PathBuf {
        if !self.cache_dir.trim().is_empty() {
            return PathBuf::from(self.cache_dir.trim());
        }
        let root = self.larp_root_dir();
        if !is_inside_larp_repo(&root) {
            return root.join("cache");
        }
        local_app_data().join("larp").join("cache")
    }

    /// Effective persistent data/saves directory.
    pub fn effective_data_dir(&self) -> PathBuf {
        if !self.data_dir.trim().is_empty() {
            return PathBuf::from(self.data_dir.trim());
        }
        let root = self.larp_root_dir();
        if !is_inside_larp_repo(&root) {
            return root.join("data");
        }
        local_app_data().join("larp").join("data")
    }

    /// Effective logs directory (`<larp_root>\logs` if outside repo, else `%LOCALAPPDATA%\larp\logs`).
    pub fn effective_logs_dir(&self) -> PathBuf {
        let root = self.larp_root_dir();
        if !is_inside_larp_repo(&root) {
            return root.join("logs");
        }
        local_app_data().join("larp").join("logs")
    }

    /// Backups folder placed beside the launcher (or `<larp_root>\backups` if portable).
    pub fn effective_backups_dir(&self) -> PathBuf {
        let base = Self::launcher_dir();
        if !is_inside_larp_repo(&base) {
            return base.join("backups");
        }
        let root = self.larp_root_dir();
        if !is_inside_larp_repo(&root) {
            return root.join("backups");
        }
        local_app_data().join("larp").join("backups")
    }

    /// Resolves the title executable to pass to `larp.exe run <exe> --execute`.
    pub fn resolve_game_exe(&self) -> Option<PathBuf> {
        let explicit = self.game_exe.trim();
        if !explicit.is_empty() {
            let p = PathBuf::from(explicit);
            if p.is_file() {
                return Some(p);
            }
            if !self.game_dir.trim().is_empty() {
                let joined = Path::new(self.game_dir.trim()).join(explicit);
                if joined.is_file() {
                    return Some(joined);
                }
            }
        }
        if !self.game_dir.trim().is_empty() {
            return detect_game_exe(Path::new(self.game_dir.trim()));
        }
        None
    }

    /// Builds the ordered `LARP_*` environment map for launching `larp.exe`.
    pub fn build_env_map(&self, preload_mode: bool) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();

        if !self.game_dir.trim().is_empty() {
            env.insert("LARP_GAME_DIR".to_owned(), self.game_dir.trim().to_owned());
        }
        let cache = self.effective_cache_dir();
        if !is_inside_larp_repo(&cache) {
            env.insert(
                "LARP_CACHE_DIR".to_owned(),
                cache.to_string_lossy().into_owned(),
            );
        }
        let data = self.effective_data_dir();
        if !is_inside_larp_repo(&data) {
            env.insert(
                "LARP_DATA_DIR".to_owned(),
                data.to_string_lossy().into_owned(),
            );
        }
        if let Some(larp_dir) = Path::new(self.larp_exe.trim()).parent() {
            let dlss_dir = larp_dir.join("dlss");
            if dlss_dir.is_dir() {
                env.insert(
                    "LARP_DLSS_PATH".to_owned(),
                    dlss_dir.to_string_lossy().into_owned(),
                );
            }
            let fsr_dir = larp_dir.join("fsr");
            if fsr_dir.is_dir() {
                env.insert(
                    "LARP_FSR_PATH".to_owned(),
                    fsr_dir.to_string_lossy().into_owned(),
                );
            }
        }

        // Display & Upscaling
        insert_non_default(&mut env, "LARP_RESOLUTION", &self.resolution);
        insert_non_default(&mut env, "LARP_DISPLAY_MODE", &self.display_mode);
        insert_non_default(&mut env, "LARP_FRAME_RATE", &self.frame_rate);
        insert_non_default(&mut env, "LARP_UPSCALER", &self.upscaler);
        insert_non_default(&mut env, "LARP_UPSCALER_SCALE", &self.upscaler_scale);
        insert_non_default(&mut env, "LARP_DLSS_PRESET", &self.dlss_preset);
        insert_non_default(&mut env, "LARP_RR", &self.ray_reconstruction);
        insert_non_default(&mut env, "LARP_RR_PRESET", &self.rr_preset);
        insert_non_default(&mut env, "LARP_ANISOTROPY", &self.anisotropy);
        insert_non_default(&mut env, "LARP_MIP_BIAS", &self.mip_bias);
        let fg = self.frame_generation.trim();
        if !fg.is_empty() && !fg.eq_ignore_ascii_case("default") {
            if !fg.eq_ignore_ascii_case("off") {
                env.insert("LARP_FRAME_GENERATION".to_owned(), fg.to_owned());
                insert_non_default(&mut env, "LARP_FRAME_GENERATOR", &self.frame_generator);
                insert_non_default(&mut env, "LARP_FG_BACKEND", &self.fg_backend);
            } else {
                env.insert("LARP_FRAME_GENERATION".to_owned(), "off".to_owned());
            }
        }
        insert_non_default(&mut env, "LARP_REFLEX", &self.reflex);
        env.insert(
            "LARP_REFLEX_SLEEP".to_owned(),
            bool_bit(self.reflex_sleep).to_owned(),
        );
        match self.frame_warp.trim().to_ascii_lowercase().as_str() {
            "on" | "1" | "true" => {
                env.insert("LARP_FRAME_WARP".to_owned(), "1".to_owned());
            }
            "with_fg" => {
                env.insert("LARP_FRAME_WARP".to_owned(), "1".to_owned());
                env.insert("LARP_FRAME_WARP_WITH_FG".to_owned(), "1".to_owned());
            }
            _ => {}
        }
        insert_non_default(&mut env, "LARP_SHARPENING", &self.sharpening);
        env.insert(
            "LARP_PLANE_FILTER".to_owned(),
            bool_bit(self.plane_filter).to_owned(),
        );
        env.insert(
            "LARP_TURN_LIMIT".to_owned(),
            bool_bit(self.turn_limit).to_owned(),
        );
        if self.hdr {
            env.insert("LARP_HDR".to_owned(), "1".to_owned());
        }
        if self.skip_intro {
            env.insert("LARP_SKIP_INTRO".to_owned(), "1".to_owned());
        }
        if self.perf_overlay != "off" && !self.perf_overlay.trim().is_empty() {
            env.insert(
                "LARP_PERF_OVERLAY".to_owned(),
                self.perf_overlay.trim().to_owned(),
            );
        }

        // VRAM 12 GB & GPU (Pack 8-12)
        env.insert(
            "LARP_TEXHEAP_PACK".to_owned(),
            bool_bit(self.texheap_pack).to_owned(),
        );
        env.insert(
            "LARP_KEPT_BY_HEAP".to_owned(),
            bool_bit(self.kept_by_heap).to_owned(),
        );
        let card_reserve = self.card_reserve.trim();
        if card_reserve.eq_ignore_ascii_case("off") || card_reserve == "0" {
            env.insert("LARP_CARD_RESERVE".to_owned(), "0".to_owned());
        } else if !card_reserve.is_empty() && !card_reserve.eq_ignore_ascii_case("auto") {
            env.insert("LARP_CARD_RESERVE".to_owned(), card_reserve.to_owned());
        }
        env.insert(
            "LARP_CARD_TRIM".to_owned(),
            bool_bit(self.card_trim).to_owned(),
        );
        env.insert(
            "LARP_UPLOAD_TRIM".to_owned(),
            bool_bit(self.upload_trim).to_owned(),
        );
        let up_pre = self.upload_prereserve.trim();
        if !up_pre.is_empty() && !up_pre.eq_ignore_ascii_case("off") {
            env.insert("LARP_UPLOAD_PRERESERVE".to_owned(), up_pre.to_owned());
        }
        insert_non_default(&mut env, "LARP_SNAPSHOT_POOL_CAP", &self.snapshot_pool_cap);
        insert_non_default(&mut env, "LARP_KEPT_MIPS_MB", &self.kept_mips_mb);
        env.insert(
            "LARP_SEND_AS_PREPARED".to_owned(),
            bool_bit(self.send_as_prepared).to_owned(),
        );
        env.insert(
            "LARP_DRIVER_CACHE_TRIM".to_owned(),
            bool_bit(self.driver_cache_trim).to_owned(),
        );
        env.insert(
            "LARP_RT_FAST_TRACE".to_owned(),
            bool_bit(self.rt_fast_trace).to_owned(),
        );
        env.insert(
            "LARP_RESIDENCY_PRIORITY".to_owned(),
            bool_bit(self.residency_priority).to_owned(),
        );

        // Pack 12–21.1 variables (always emit explicit "0" for default-ON / auto-ON switches)
        env.insert(
            "LARP_COMMITTED_RT_PLACED_TEST".to_owned(),
            bool_bit(self.committed_rt_placed_test).to_owned(),
        );
        env.insert(
            "LARP_ALIAS_DIRECT".to_owned(),
            bool_bit(self.alias_direct).to_owned(),
        );
        env.insert(
            "LARP_ARENA_KEEP".to_owned(),
            if self.arena_keep { "256" } else { "0" }.to_owned(),
        );
        env.insert(
            "LARP_SHARE_POOL".to_owned(),
            bool_bit(self.share_pool).to_owned(),
        );
        let card_heap = self.card_heap_mb.trim();
        if !card_heap.is_empty() && !card_heap.eq_ignore_ascii_case("auto") && !card_heap.eq_ignore_ascii_case("default") {
            env.insert("LARP_CARD_HEAP_MB".to_owned(), card_heap.to_owned());
        }
        env.insert(
            "LARP_STREAM_SMALL_RESERVE".to_owned(),
            bool_bit(self.stream_small_reserve).to_owned(),
        );
        insert_auto_switch(&mut env, "LARP_HEAP_DIRECT", &self.heap_direct);
        insert_auto_switch(&mut env, "LARP_OBJECT_DIRECT", &self.object_direct);

        // CPU, Audio & Gameplay
        env.insert(
            "LARP_OPT_RECORD_PRIORITY".to_owned(),
            bool_bit(self.record_priority).to_owned(),
        );
        env.insert(
            "LARP_AUDIO_ASYNC".to_owned(),
            bool_bit(self.audio_async).to_owned(),
        );
        env.insert(
            "LARP_AUDIO_LOCK".to_owned(),
            bool_bit(self.audio_lock).to_owned(),
        );
        env.insert(
            "LARP_AUDIO_PRIORITY".to_owned(),
            bool_bit(self.audio_priority).to_owned(),
        );
        env.insert(
            "LARP_DENORMALS".to_owned(),
            bool_bit(self.denormals).to_owned(),
        );
        env.insert(
            "LARP_SHORT_SPIN".to_owned(),
            bool_bit(self.short_spin).to_owned(),
        );
        env.insert(
            "LARP_WEATHER_FIX".to_owned(),
            bool_bit(self.weather_fix).to_owned(),
        );
        env.insert(
            "LARP_CULL_FIRST".to_owned(),
            bool_bit(self.cull_first).to_owned(),
        );
        if self.async_pipelines {
            env.insert("LARP_ASYNC_PIPELINES".to_owned(), "1".to_owned());
        }
        if self.submit_ahead {
            env.insert("LARP_SUBMIT_AHEAD".to_owned(), "1".to_owned());
        }
        if self.stage_profile {
            env.insert("LARP_STAGE_PROFILE".to_owned(), "1".to_owned());
        }
        if self.card_times {
            env.insert("LARP_CARD_TIMES".to_owned(), "1".to_owned());
        }
        if self.lds_meet_all {
            env.insert("LARP_LDS_MEET_ALL".to_owned(), "1".to_owned());
        }
        insert_non_empty(&mut env, "LARP_PIPELINE_WAIT_MS", &self.pipeline_wait_ms);
        insert_non_default(&mut env, "LARP_PRELOAD_THREADS", &self.preload_threads);
        insert_non_default(&mut env, "LARP_DSTORAGE_WORKERS", &self.dstorage_workers);
        insert_non_default(
            &mut env,
            "LARP_DSTORAGE_STAGING_MB",
            &self.dstorage_staging_mb,
        );
        insert_non_empty(&mut env, "LARP_DEFER_LISTS", &self.defer_lists);
        insert_non_default(&mut env, "LARP_CONTROLS", &self.controls_mode);
        insert_non_default(&mut env, "LARP_LANGUAGE", &self.game_lang);

        // Offline pre-cache mode override
        if preload_mode {
            env.insert("LARP_PRELOAD".to_owned(), "1".to_owned());
            env.insert("LARP_QUAD_PREWARM".to_owned(), "1".to_owned());
        }

        // Custom KEY=VALUE overrides win last
        for entry in &self.extra_env {
            let k = entry.key.trim();
            if entry.enabled && !k.is_empty() {
                env.insert(k.to_owned(), entry.value.trim().to_owned());
            }
        }

        env
    }

    /// Builds CLI argument list for `larp.exe`.
    pub fn build_cli_args(&self, resolved_game_exe: &Path) -> Vec<String> {
        let mut args = vec![
            "run".to_owned(),
            resolved_game_exe.to_string_lossy().into_owned(),
            "--execute".to_owned(),
        ];
        let console = self.console.trim();
        if console == "series-x" || console == "series-s" {
            args.push("--console".to_owned());
            args.push(console.to_owned());
        }
        if let Ok(mb) = self.stream_budget_mb.trim().parse::<u64>() {
            if mb > 0 {
                args.push("--stream-budget".to_owned());
                args.push(mb.to_string());
            }
        }
        if let Ok(mb) = self.card_budget_mb.trim().parse::<u64>() {
            if mb > 0 {
                args.push("--card-budget".to_owned());
                args.push(mb.to_string());
            }
        }
        if self.skip_intro {
            args.push("--".to_owned());
            args.push("-skipToIIS".to_owned());
        }
        args
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct AutoDetectReport {
    pub larp_found: bool,
    pub game_dir_found: bool,
    pub game_exe_found: bool,
}

fn default_frame_warp() -> String {
    "off".to_owned()
}

fn bool_bit(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

fn insert_non_empty(map: &mut BTreeMap<String, String>, key: &str, val: &str) {
    let trimmed = val.trim();
    if !trimmed.is_empty() {
        map.insert(key.to_owned(), trimmed.to_owned());
    }
}

fn insert_non_default(map: &mut BTreeMap<String, String>, key: &str, val: &str) {
    let trimmed = val.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("default") {
        map.insert(key.to_owned(), trimmed.to_owned());
    }
}

fn insert_auto_switch(map: &mut BTreeMap<String, String>, key: &str, val: &str) {
    let trimmed = val.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("default")
    {
        return;
    }
    if trimmed == "0"
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("no")
    {
        map.insert(key.to_owned(), "0".to_owned());
    } else if trimmed == "1"
        || trimmed.eq_ignore_ascii_case("on")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("yes")
    {
        map.insert(key.to_owned(), "1".to_owned());
    } else {
        map.insert(key.to_owned(), trimmed.to_owned());
    }
}

fn canonical_or_clean(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        resolved
    }
}

/// Discovers `larp.exe` preferring local/portable binaries and ancestor repo
/// `target/release/larp.exe` builds over debug builds and global `D:\Larp\bin\larp.exe`.
fn detect_larp_exe(base: &Path, cwd: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    // 1. Direct sibling / portable `bin\` beside the launcher.
    candidates.push(base.join("larp.exe"));
    candidates.push(base.join("bin").join("larp.exe"));

    // 2. Walk up to 6 ancestors from both launcher dir and cwd for release / bin / root `larp.exe`
    //    (covers `tools\fluid-launcher\target\release` -> repo root 4 levels up).
    for root in [base, cwd] {
        for anc in root.ancestors().take(6) {
            candidates.push(anc.join("target").join("release").join("larp.exe"));
            candidates.push(anc.join("bin").join("larp.exe"));
            candidates.push(anc.join("larp.exe"));
        }
    }

    // 3. Fallback to debug builds along ancestors.
    for root in [base, cwd] {
        for anc in root.ancestors().take(6) {
            candidates.push(anc.join("target").join("debug").join("larp.exe"));
        }
    }

    // 4. Standard system install fallbacks.
    candidates.push(PathBuf::from(r"D:\Larp\bin\larp.exe"));
    candidates.push(PathBuf::from(r"C:\Larp\bin\larp.exe"));

    for cand in candidates {
        if cand.is_file() {
            return Some(canonical_or_clean(&cand));
        }
    }
    None
}

fn detect_game_dir(larp_exe: &str, launcher_dir: &Path, cwd: &Path) -> Option<PathBuf> {
    let mut txt_candidates = Vec::new();
    if !larp_exe.trim().is_empty() {
        let p = Path::new(larp_exe.trim());
        for anc in p.ancestors().skip(1).take(6) {
            txt_candidates.push(anc.join("game-dir.txt"));
        }
    }
    for root in [launcher_dir, cwd] {
        for anc in root.ancestors().take(6) {
            txt_candidates.push(anc.join("game-dir.txt"));
        }
    }
    txt_candidates.push(PathBuf::from(r"D:\Larp\game-dir.txt"));

    for txt in txt_candidates {
        if let Ok(raw) = std::fs::read_to_string(&txt) {
            for line in raw.lines() {
                let trimmed = line.trim().trim_matches('"');
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    let cand = PathBuf::from(trimmed);
                    if cand.is_dir() {
                        return Some(cand);
                    }
                }
            }
        }
    }

    if let Ok(env_dir) = std::env::var("LARP_GAME_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            let cand = PathBuf::from(trimmed);
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }

    None
}

/// Scans `dir` up to depth 3 (skipping build/VCS/cache folders) for the primary
/// title `.exe`, picking the largest non-utility executable.
pub fn detect_game_exe(dir: &Path) -> Option<PathBuf> {
    const MAX_DEPTH: usize = 3;
    const SKIP_DIRS: &[&str] = &["target", ".git", "cache", "logs", "backups", "node_modules"];

    fn scan(folder: &Path, depth: usize, best: &mut Option<(u64, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    let skip = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| SKIP_DIRS.iter().any(|s| n.eq_ignore_ascii_case(s)));
                    if !skip {
                        subdirs.push(path);
                    }
                }
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !ext.eq_ignore_ascii_case("exe") {
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name == "larp.exe"
                || name == "fluid-launcher.exe"
                || name.starts_with("unins")
                || name.starts_with("crash")
                || name.starts_with("vcredist")
                || name.starts_with("vc_redist")
                || name.starts_with("dxsetup")
            {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if best.as_ref().is_none_or(|(best_sz, _)| size > *best_sz) {
                *best = Some((size, path));
            }
        }
        for sub in subdirs {
            scan(&sub, depth + 1, best);
        }
    }

    let mut best = None;
    scan(dir, 0, &mut best);
    best.map(|(_, p)| p)
}

/// Returns true if `path` (or any ancestor) contains `.larp-root` (the source repo marker).
pub fn is_inside_larp_repo(path: &Path) -> bool {
    let mut cur = Some(path);
    while let Some(dir) = cur {
        if dir.join(".larp-root").exists() {
            return true;
        }
        cur = dir.parent();
    }
    false
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\AppData\Local"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_vram_tier_presets_and_legacy_compat_work_cleanly() {
        let cfg = LauncherConfig::default();
        assert_eq!(cfg.preset, "nvidia_12gb_lossless");
        assert_eq!(cfg.stream_budget_mb, "4200");
        assert_eq!(cfg.recommended_nv_profile_mb(), 2048);
        assert!(cfg.submit_ahead);
        assert_eq!(cfg.dstorage_workers, "4");
        assert_eq!(cfg.defer_lists, "1");
        assert_eq!(cfg.anisotropy, "16");
        assert_eq!(cfg.mip_bias, "auto-soft");
        assert_eq!(cfg.frame_warp, "off");
        assert!(!cfg.lds_meet_all);

        // Legacy `rtx5070_lossless` maps seamlessly to `nvidia_12gb_lossless`.
        let mut legacy = LauncherConfig::default();
        legacy.apply_preset("rtx5070_lossless");
        assert_eq!(legacy.preset, "nvidia_12gb_lossless");
        assert_eq!(legacy.stream_budget_mb, "4200");
        assert!(legacy.committed_rt_placed_test);
        assert!(legacy.submit_ahead);
        assert_eq!(legacy.dstorage_workers, "4");
        assert_eq!(legacy.defer_lists, "1");
        assert!(!legacy.lds_meet_all);

        // NVIDIA 8 GB tier
        let mut p8 = LauncherConfig::default();
        p8.apply_preset("nvidia_8gb");
        assert_eq!(p8.preset, "nvidia_8gb");
        assert_eq!(p8.stream_budget_mb, "2800");
        assert_eq!(p8.recommended_nv_profile_mb(), 1024);
        assert_eq!(p8.defer_lists, "0");
        assert_eq!(p8.anisotropy, "8");
        assert_eq!(p8.mip_bias, "auto-soft");
        let env8 = p8.build_env_map(false);
        assert_eq!(env8.get("LARP_ANISOTROPY").map(String::as_str), Some("8"));
        assert_eq!(env8.get("LARP_MIP_BIAS").map(String::as_str), Some("auto-soft"));
        assert_eq!(env8.get("LARP_RESOLUTION").map(String::as_str), Some("1920x1080"));
        assert_eq!(env8.get("LARP_UPSCALER").map(String::as_str), Some("dlss"));
        assert_eq!(env8.get("LARP_UPSCALER_SCALE").map(String::as_str), Some("quality"));
        assert_eq!(env8.get("LARP_COMMITTED_RT_PLACED_TEST").map(String::as_str), Some("1"));
        assert_eq!(env8.get("LARP_SHARE_POOL").map(String::as_str), Some("1"));
        assert_eq!(env8.get("LARP_DEFER_LISTS").map(String::as_str), Some("0"));
        assert!(!env8.contains_key("LARP_CARD_HEAP_MB"));

        // NVIDIA 16–24 GB Ultra tier
        let mut p16 = LauncherConfig::default();
        p16.apply_preset("nvidia_16_24gb_ultra");
        assert_eq!(p16.preset, "nvidia_16_24gb_ultra");
        assert_eq!(p16.stream_budget_mb, "6000");
        assert_eq!(p16.recommended_nv_profile_mb(), 2048);
        assert!(p16.submit_ahead);
        assert_eq!(p16.dstorage_workers, "8");
        assert_eq!(p16.defer_lists, "1");
        assert_eq!(p16.anisotropy, "16");
        assert_eq!(p16.mip_bias, "auto-soft");
        assert!(!p16.lds_meet_all);
        let env16 = p16.build_env_map(false);
        assert_eq!(env16.get("LARP_ANISOTROPY").map(String::as_str), Some("16"));
        assert_eq!(env16.get("LARP_MIP_BIAS").map(String::as_str), Some("auto-soft"));
        assert_eq!(env16.get("LARP_RESOLUTION").map(String::as_str), Some("2560x1440"));
        assert_eq!(env16.get("LARP_UPSCALER_SCALE").map(String::as_str), Some("native"));
        assert_eq!(env16.get("LARP_SHARE_POOL").map(String::as_str), Some("1"));
        assert_eq!(env16.get("LARP_SUBMIT_AHEAD").map(String::as_str), Some("1"));
        assert_eq!(env16.get("LARP_DSTORAGE_WORKERS").map(String::as_str), Some("8"));
        assert_eq!(env16.get("LARP_DEFER_LISTS").map(String::as_str), Some("1"));
        assert!(!env16.contains_key("LARP_LDS_MEET_ALL"));
        assert!(!env16.contains_key("LARP_CARD_HEAP_MB"));
    }

    #[test]
    fn rtx5070_preset_matches_fluid_port_defaults() {
        let cfg = LauncherConfig::default();
        let env = cfg.build_env_map(false);
        // All F10-editable visual, FPS, Reflex, FG & language settings default to unset so settings.ini and live F10 stay 100% unlocked.
        assert!(!env.contains_key("LARP_RESOLUTION"));
        assert!(!env.contains_key("LARP_FRAME_RATE"));
        assert!(!env.contains_key("LARP_UPSCALER"));
        assert!(!env.contains_key("LARP_UPSCALER_SCALE"));
        assert!(!env.contains_key("LARP_LANGUAGE"));
        assert_eq!(env.get("LARP_DLSS_PRESET").map(String::as_str), Some("K"));
        assert!(!env.contains_key("LARP_FRAME_GENERATION"));
        assert!(!env.contains_key("LARP_FRAME_GENERATOR"));
        assert!(!env.contains_key("LARP_REFLEX"));
        assert_eq!(env.get("LARP_REFLEX_SLEEP").map(String::as_str), Some("1"));
        assert!(!env.contains_key("LARP_SHARPENING"));
        assert_eq!(env.get("LARP_TEXHEAP_PACK").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_KEPT_BY_HEAP").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_SNAPSHOT_POOL_CAP").map(String::as_str), Some("64"));
        assert!(!env.contains_key("LARP_KEPT_MIPS_MB"));
        assert_eq!(env.get("LARP_DSTORAGE_WORKERS").map(String::as_str), Some("4"));
        assert_eq!(env.get("LARP_SEND_AS_PREPARED").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_ALIAS_DIRECT").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_ARENA_KEEP").map(String::as_str), Some("256"));
        assert_eq!(env.get("LARP_COMMITTED_RT_PLACED_TEST").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_SHARE_POOL").map(String::as_str), Some("1"));
        assert!(!env.contains_key("LARP_CARD_HEAP_MB"));
        assert_eq!(env.get("LARP_STREAM_SMALL_RESERVE").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_OPT_RECORD_PRIORITY").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_SHORT_SPIN").map(String::as_str), Some("0"));
        assert!(!env.contains_key("LARP_RR"));
        assert!(!env.contains_key("LARP_RR_PRESET"));
        assert_eq!(env.get("LARP_ANISOTROPY").map(String::as_str), Some("16"));
        assert_eq!(env.get("LARP_MIP_BIAS").map(String::as_str), Some("auto-soft"));
        assert!(!env.contains_key("LARP_HEAP_DIRECT"));
        assert!(!env.contains_key("LARP_OBJECT_DIRECT"));
        assert!(!env.contains_key("LARP_ASYNC_PIPELINES"));
        assert_eq!(env.get("LARP_SUBMIT_AHEAD").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_DEFER_LISTS").map(String::as_str), Some("1"));
        assert!(!env.contains_key("LARP_STAGE_PROFILE"));
        assert!(!env.contains_key("LARP_CARD_TIMES"));
        assert!(!env.contains_key("LARP_LDS_MEET_ALL"));

        // Explicit overrides and off switches work cleanly.
        let mut def_cfg = cfg.clone();
        def_cfg.resolution = "2560x1440".to_owned();
        def_cfg.upscaler = "dlss".to_owned();
        def_cfg.upscaler_scale = "ultra quality".to_owned();
        def_cfg.game_lang = "it".to_owned();
        def_cfg.arena_keep = false;
        def_cfg.frame_generation = "3x".to_owned();
        def_cfg.frame_rate = "60".to_owned();
        def_cfg.reflex = "boost".to_owned();
        def_cfg.sharpening = "0.3".to_owned();
        def_cfg.skip_intro = true;
        let def_env = def_cfg.build_env_map(false);
        assert_eq!(def_env.get("LARP_RESOLUTION").map(String::as_str), Some("2560x1440"));
        assert_eq!(def_env.get("LARP_FRAME_RATE").map(String::as_str), Some("60"));
        assert_eq!(def_env.get("LARP_UPSCALER").map(String::as_str), Some("dlss"));
        assert_eq!(def_env.get("LARP_UPSCALER_SCALE").map(String::as_str), Some("ultra quality"));
        assert_eq!(def_env.get("LARP_LANGUAGE").map(String::as_str), Some("it"));
        assert_eq!(def_env.get("LARP_ARENA_KEEP").map(String::as_str), Some("0"));
        assert_eq!(def_env.get("LARP_FRAME_GENERATION").map(String::as_str), Some("3x"));
        assert_eq!(def_env.get("LARP_REFLEX").map(String::as_str), Some("boost"));
        assert_eq!(def_env.get("LARP_SHARPENING").map(String::as_str), Some("0.3"));
        let cli = def_cfg.build_cli_args(Path::new("title.exe"));
        assert!(cli.windows(2).any(|w| w == ["--", "-skipToIIS"]));
    }

    #[test]
    fn extra_env_overrides_configured_vars() {
        let mut cfg = LauncherConfig::default();
        cfg.extra_env.push(EnvEntry {
            key: "LARP_SHARPENING".to_owned(),
            value: "0.65".to_owned(),
            enabled: true,
        });
        cfg.extra_env.push(EnvEntry {
            key: "LARP_CUSTOM_TEST".to_owned(),
            value: "42".to_owned(),
            enabled: true,
        });
        cfg.extra_env.push(EnvEntry {
            key: "LARP_DISABLED".to_owned(),
            value: "1".to_owned(),
            enabled: false,
        });
        let env = cfg.build_env_map(false);
        assert_eq!(env.get("LARP_SHARPENING").map(String::as_str), Some("0.65"));
        assert_eq!(env.get("LARP_CUSTOM_TEST").map(String::as_str), Some("42"));
        assert!(!env.contains_key("LARP_DISABLED"));
    }

    #[test]
    fn committed_rt_placed_test_emits_explicit_zero_when_disabled() {
        let mut cfg = LauncherConfig::default();
        assert!(cfg.committed_rt_placed_test);
        assert_eq!(
            cfg.build_env_map(false)
                .get("LARP_COMMITTED_RT_PLACED_TEST")
                .map(String::as_str),
            Some("1")
        );

        // Unchecking must emit explicit "0" to override Pack 21A's default ON on <= 12 GiB GPUs.
        cfg.committed_rt_placed_test = false;
        assert_eq!(
            cfg.build_env_map(false)
                .get("LARP_COMMITTED_RT_PLACED_TEST")
                .map(String::as_str),
            Some("0")
        );
    }

    #[test]
    fn short_spin_defaults_off_across_all_presets_and_respects_explicit_opt_in() {
        for preset in [
            "nvidia_12gb_lossless",
            "nvidia_8gb",
            "nvidia_16_24gb_ultra",
            "safe_diagnostic",
        ] {
            let mut cfg = LauncherConfig::default();
            cfg.short_spin = true;
            cfg.apply_preset(preset);
            assert!(
                !cfg.short_spin,
                "preset {preset} must default short_spin to false (1500 us spin tail)"
            );
            let env = cfg.build_env_map(false);
            assert_eq!(
                env.get("LARP_SHORT_SPIN").map(String::as_str),
                Some("0"),
                "preset {preset} must emit LARP_SHORT_SPIN=0"
            );
        }

        // Explicit user opt-in emits "1".
        let mut opt_in = LauncherConfig::default();
        opt_in.short_spin = true;
        assert_eq!(
            opt_in.build_env_map(false).get("LARP_SHORT_SPIN").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn safe_diagnostic_explicitly_disables_default_on_optimizations() {
        let mut cfg = LauncherConfig::default();
        cfg.apply_preset("safe_diagnostic");
        let env = cfg.build_env_map(false);

        assert_eq!(env.get("LARP_COMMITTED_RT_PLACED_TEST").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_SHORT_SPIN").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_HEAP_DIRECT").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_OBJECT_DIRECT").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_SEND_AS_PREPARED").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_ALIAS_DIRECT").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_ARENA_KEEP").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_SHARE_POOL").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_WEATHER_FIX").map(String::as_str), Some("0"));
        assert_eq!(env.get("LARP_STAGE_PROFILE").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_CARD_TIMES").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_FRAME_GENERATION").map(String::as_str), Some("off"));
        assert_eq!(env.get("LARP_DEFER_LISTS").map(String::as_str), Some("0"));
        assert!(!env.contains_key("LARP_ANISOTROPY"));
        assert_eq!(env.get("LARP_MIP_BIAS").map(String::as_str), Some("off"));
        assert!(!env.contains_key("LARP_SUBMIT_AHEAD"));
    }

    #[test]
    fn pack21_1_toggles_and_legacy_json_deserialization_work_cleanly() {
        // Legacy Pack 15 saved config missing Pack 17–21.1 fields must deserialize cleanly via serde(default).
        let legacy_json = r#"{
            "ui_lang": "en",
            "preset": "rtx5070_lossless",
            "committed_rt_placed_test": false
        }"#;
        let parsed: LauncherConfig = serde_json::from_str(legacy_json).expect("legacy json parses");
        assert_eq!(parsed.ui_lang, "en");
        assert!(!parsed.committed_rt_placed_test);
        assert!(!parsed.short_spin);
        assert_eq!(parsed.ray_reconstruction, "default");
        assert_eq!(parsed.rr_preset, "default");
        assert_eq!(parsed.anisotropy, "16");
        assert_eq!(parsed.mip_bias, "auto-soft");
        assert_eq!(parsed.heap_direct, "auto");
        assert_eq!(parsed.object_direct, "auto");
        assert!(parsed.submit_ahead);
        assert_eq!(parsed.dstorage_workers, "4");
        assert_eq!(parsed.defer_lists, "1");
        assert!(!parsed.lds_meet_all);
        let env_legacy = parsed.build_env_map(false);
        assert_eq!(env_legacy.get("LARP_COMMITTED_RT_PLACED_TEST").map(String::as_str), Some("0"));
        assert_eq!(env_legacy.get("LARP_SHORT_SPIN").map(String::as_str), Some("0"));
        assert!(!env_legacy.contains_key("LARP_RR"));
        assert!(!env_legacy.contains_key("LARP_HEAP_DIRECT"));
        assert!(!env_legacy.contains_key("LARP_OBJECT_DIRECT"));
        assert_eq!(env_legacy.get("LARP_SUBMIT_AHEAD").map(String::as_str), Some("1"));
        assert_eq!(env_legacy.get("LARP_DSTORAGE_WORKERS").map(String::as_str), Some("4"));
        assert_eq!(env_legacy.get("LARP_DEFER_LISTS").map(String::as_str), Some("1"));
        assert_eq!(env_legacy.get("LARP_ANISOTROPY").map(String::as_str), Some("16"));
        assert_eq!(env_legacy.get("LARP_MIP_BIAS").map(String::as_str), Some("auto-soft"));
        assert!(!env_legacy.contains_key("LARP_LDS_MEET_ALL"));

        // Explicit Pack 17–21.1 overrides emit exact expected values.
        let mut cfg = LauncherConfig::default();
        cfg.ray_reconstruction = "on".to_owned();
        cfg.rr_preset = "K".to_owned();
        cfg.anisotropy = "default".to_owned();
        cfg.mip_bias = "-0.5".to_owned();
        cfg.heap_direct = "1".to_owned();
        cfg.object_direct = "off".to_owned();
        cfg.submit_ahead = false;
        let env = cfg.build_env_map(false);
        assert_eq!(env.get("LARP_RR").map(String::as_str), Some("on"));
        assert_eq!(env.get("LARP_RR_PRESET").map(String::as_str), Some("K"));
        assert!(!env.contains_key("LARP_ANISOTROPY"));
        assert_eq!(env.get("LARP_MIP_BIAS").map(String::as_str), Some("-0.5"));
        assert_eq!(env.get("LARP_HEAP_DIRECT").map(String::as_str), Some("1"));
        assert_eq!(env.get("LARP_OBJECT_DIRECT").map(String::as_str), Some("0"));
        assert!(!env.contains_key("LARP_SUBMIT_AHEAD"));
    }

    #[test]
    fn frame_warp_modes_presets_and_legacy_json_work_cleanly() {
        // Legacy JSON missing `frame_warp` defaults conservatively to `"off"`.
        let legacy: LauncherConfig =
            serde_json::from_str(r#"{"preset":"nvidia_12gb_lossless"}"#).expect("legacy json parses");
        assert_eq!(legacy.frame_warp, "off");
        let env_off = legacy.build_env_map(false);
        assert!(!env_off.contains_key("LARP_FRAME_WARP"));
        assert!(!env_off.contains_key("LARP_FRAME_WARP_WITH_FG"));

        // `"on"` emits only `LARP_FRAME_WARP=1`.
        let mut cfg_on = LauncherConfig::default();
        cfg_on.frame_warp = "on".to_owned();
        let env_on = cfg_on.build_env_map(false);
        assert_eq!(env_on.get("LARP_FRAME_WARP").map(String::as_str), Some("1"));
        assert!(!env_on.contains_key("LARP_FRAME_WARP_WITH_FG"));

        // `"with_fg"` emits both `LARP_FRAME_WARP=1` and `LARP_FRAME_WARP_WITH_FG=1`.
        let mut cfg_fg = LauncherConfig::default();
        cfg_fg.frame_warp = "with_fg".to_owned();
        let env_fg = cfg_fg.build_env_map(false);
        assert_eq!(env_fg.get("LARP_FRAME_WARP").map(String::as_str), Some("1"));
        assert_eq!(
            env_fg.get("LARP_FRAME_WARP_WITH_FG").map(String::as_str),
            Some("1")
        );

        // Every built-in preset resets `frame_warp` back to conservative `"off"`.
        for preset in [
            "nvidia_12gb_lossless",
            "nvidia_8gb",
            "nvidia_16_24gb_ultra",
            "safe_diagnostic",
        ] {
            let mut c = LauncherConfig::default();
            c.frame_warp = "with_fg".to_owned();
            c.apply_preset(preset);
            assert_eq!(c.frame_warp, "off", "preset {preset} must reset frame_warp to off");
        }
    }

    #[test]
    fn detect_larp_exe_climbs_from_nested_launcher_target_release() {
        let unique = format!(
            "fluid_launcher_test_anc_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let launcher_rel = root.join("tools").join("fluid-launcher").join("target").join("release");
        let repo_larp = root.join("target").join("release").join("larp.exe");
        let repo_debug_larp = root.join("target").join("debug").join("larp.exe");
        let game_dir = root.join("my_title");
        let nested_exe = game_dir.join("Content").join("Bin").join("Sub").join("TitleMain.exe");
        let skipped_exe = game_dir.join("target").join("HugeSkipped.exe");

        std::fs::create_dir_all(&launcher_rel).unwrap();
        std::fs::create_dir_all(repo_larp.parent().unwrap()).unwrap();
        std::fs::create_dir_all(repo_debug_larp.parent().unwrap()).unwrap();
        std::fs::create_dir_all(nested_exe.parent().unwrap()).unwrap();
        std::fs::create_dir_all(skipped_exe.parent().unwrap()).unwrap();

        std::fs::write(&repo_larp, b"release").unwrap();
        std::fs::write(&repo_debug_larp, b"debug").unwrap();
        std::fs::write(root.join("game-dir.txt"), game_dir.to_string_lossy().as_bytes()).unwrap();
        std::fs::write(&nested_exe, vec![0u8; 4096]).unwrap();
        std::fs::write(&skipped_exe, vec![0u8; 65536]).unwrap();

        // Must climb 4 levels from `tools/fluid-launcher/target/release` to find repo `target/release/larp.exe`
        let found_larp = detect_larp_exe(&launcher_rel, &launcher_rel).expect("larp.exe should be found");
        assert_eq!(found_larp, canonical_or_clean(&repo_larp));

        // Must discover `game-dir.txt` from ancestor and depth-3 title exe while skipping `target/`
        let found_dir = detect_game_dir(
            &found_larp.to_string_lossy(),
            &launcher_rel,
            &launcher_rel,
        )
        .expect("game_dir should be found");
        assert_eq!(found_dir, game_dir);

        let found_exe = detect_game_exe(&game_dir).expect("nested depth-3 game exe should be found");
        assert_eq!(found_exe, nested_exe);

        let mut cfg = LauncherConfig::default();
        let report = cfg.auto_detect_from(&launcher_rel, &launcher_rel, true);
        assert!(report.larp_found && report.game_dir_found && report.game_exe_found);
        assert_eq!(PathBuf::from(&cfg.larp_exe), canonical_or_clean(&repo_larp));
        assert_eq!(PathBuf::from(&cfg.game_exe), nested_exe);

        // When `dlss/` and `fsr/` exist beside `larp.exe`, LARP_DLSS_PATH / LARP_FSR_PATH are auto-populated.
        let dlss_dir = repo_larp.parent().unwrap().join("dlss");
        let fsr_dir = repo_larp.parent().unwrap().join("fsr");
        std::fs::create_dir_all(&dlss_dir).unwrap();
        std::fs::create_dir_all(&fsr_dir).unwrap();
        let env = cfg.build_env_map(false);
        assert_eq!(env.get("LARP_DLSS_PATH").map(PathBuf::from), Some(canonical_or_clean(&dlss_dir)));
        assert_eq!(env.get("LARP_FSR_PATH").map(PathBuf::from), Some(canonical_or_clean(&fsr_dir)));

        let _ = std::fs::remove_dir_all(&root);
    }
}
