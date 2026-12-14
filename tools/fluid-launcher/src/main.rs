//! Fluid Port Launcher — Original standalone Windows WebView2 desktop launcher.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bar;
mod config;
mod maintenance;
mod runner;
mod syscheck;
mod ui;

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Theme, WindowBuilder};
use wry::WebViewBuilder;

use crate::config::LauncherConfig;
use crate::runner::{ProcessRunner, RunnerEvent};

#[derive(Debug)]
enum UserEvent {
    PushJson(String),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum IpcCommand {
    Init,
    SaveConfig {
        config: LauncherConfig,
    },
    ApplyPreset {
        preset: String,
        config: LauncherConfig,
    },
    AutoDetect {
        config: LauncherConfig,
    },
    PickFile {
        field: String,
        title: String,
    },
    PickFolder {
        field: String,
        title: String,
    },
    Launch {
        config: LauncherConfig,
        preload: bool,
    },
    Stop,
    CheckNvProfile {
        config: LauncherConfig,
    },
    ApplyNvProfile {
        config: LauncherConfig,
        mb: u32,
        isolate_dxcache: bool,
        remove: bool,
    },
    ScanMaintenance {
        config: LauncherConfig,
    },
    BackupSaves {
        config: LauncherConfig,
    },
    ZipLogs {
        config: LauncherConfig,
    },
    OpenFolder {
        config: LauncherConfig,
        target: String,
    },
    RunPcCheck {
        config: LauncherConfig,
    },
}

fn push_event(proxy: &EventLoopProxy<UserEvent>, value: Value) {
    if let Ok(json_str) = serde_json::to_string(&value) {
        let _ = proxy.send_event(UserEvent::PushJson(json_str));
    }
}

/// Applies Windows 11 obsidian titlebar & border tinting (`#060913` caption, `#111724` border)
/// via DWM so the OS frame blends seamlessly into the Liquid-Glass WebView2 canvas while
/// preserving native Windows 11 Snap Layouts. Best-effort: errors on older Windows builds are ignored.
#[cfg(windows)]
fn apply_dwm_obsidian_frame(window: &tao::window::Window) {
    use std::ffi::c_void;
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };

    let hwnd = window.hwnd() as HWND;
    if hwnd.is_null() {
        return;
    }

    let dark_mode: u32 = 1;
    let caption_color_bgr: u32 = 0x0013_0906; // COLORREF BGR for #060913
    let border_color_bgr: u32 = 0x0024_1711; // COLORREF BGR for #111724

    for (attr, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE as u32, dark_mode),
        (DWMWA_CAPTION_COLOR as u32, caption_color_bgr),
        (DWMWA_BORDER_COLOR as u32, border_color_bgr),
    ] {
        // SAFETY: `hwnd` is a live top-level window handle and `value` is a 4-byte DWORD attribute.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attr,
                (&raw const value).cast::<c_void>(),
                size_of::<u32>() as u32,
            )
        };
    }
}

#[cfg(not(windows))]
fn apply_dwm_obsidian_frame(_window: &tao::window::Window) {}

fn main() {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Fluid Port Launcher")
        .with_inner_size(LogicalSize::new(1240.0, 820.0))
        .with_min_inner_size(LogicalSize::new(960.0, 640.0))
        .with_theme(Some(Theme::Dark))
        .build(&event_loop)
        .expect("Failed to create launcher window");

    apply_dwm_obsidian_frame(&window);

    let shared_cfg = Arc::new(Mutex::new(LauncherConfig::load_or_detect()));

    let runner_proxy = proxy.clone();
    let runner = ProcessRunner::new(Arc::new(move |evt| match evt {
        RunnerEvent::Log(line) => push_event(
            &runner_proxy,
            json!({ "event": "log_line", "line": line }),
        ),
        RunnerEvent::Status(status) => push_event(
            &runner_proxy,
            json!({ "event": "run_status", "status": status }),
        ),
    }));

    let ipc_proxy = proxy.clone();
    let ipc_cfg = Arc::clone(&shared_cfg);
    let ipc_runner = runner.clone();

    let html = ui::render_html();

    let webview = WebViewBuilder::new()
        .with_html(html)
        .with_background_color((6, 9, 19, 255))
        .with_devtools(cfg!(debug_assertions))
        .with_ipc_handler(move |req| {
            let body = req.body();
            let parsed: Result<IpcCommand, _> = serde_json::from_str(body);
            let cmd = match parsed {
                Ok(c) => c,
                Err(err) => {
                    push_event(
                        &ipc_proxy,
                        json!({ "event": "error", "message": format!("Invalid IPC message: {err}") }),
                    );
                    return;
                }
            };
            handle_ipc(cmd, &ipc_proxy, &ipc_cfg, &ipc_runner);
        })
        .build(&window)
        .expect("Failed to initialize WebView2. Ensure Microsoft Edge WebView2 Runtime is installed.");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::PushJson(payload)) => {
                let js = format!("window.__fluidReceive && window.__fluidReceive({payload});");
                let _ = webview.evaluate_script(&js);
            }
            _ => {}
        }
    });
}

fn handle_ipc(
    cmd: IpcCommand,
    proxy: &EventLoopProxy<UserEvent>,
    shared_cfg: &Arc<Mutex<LauncherConfig>>,
    runner: &ProcessRunner,
) {
    match cmd {
        IpcCommand::Init => {
            let cfg = shared_cfg
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| LauncherConfig::default());
            let preview = runner.preview(&cfg, false);
            let status = runner.current_status();
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let nv_status = maintenance::check_nv_profile(&cfg);
                let maint = maintenance::scan_maintenance(&cfg);
                push_event(
                    &proxy,
                    json!({
                        "event": "init_data",
                        "config": cfg,
                        "preview": preview,
                        "status": status,
                        "nv_status": nv_status,
                        "maintenance": maint
                    }),
                );
            });
        }
        IpcCommand::SaveConfig { config } => {
            if let Ok(mut guard) = shared_cfg.lock() {
                *guard = config.clone();
            }
            match config.save() {
                Ok(_) => {
                    let preview = runner.preview(&config, false);
                    push_event(
                        proxy,
                        json!({ "event": "config_saved", "preview": preview }),
                    );
                }
                Err(err) => {
                    push_event(proxy, json!({ "event": "error", "message": err }));
                }
            }
        }
        IpcCommand::ApplyPreset { preset, mut config } => {
            config.apply_preset(&preset);
            if let Ok(mut guard) = shared_cfg.lock() {
                *guard = config.clone();
            }
            let _ = config.save();
            let preview = runner.preview(&config, false);
            push_event(
                proxy,
                json!({
                    "event": "preset_applied",
                    "config": config,
                    "preview": preview
                }),
            );
        }
        IpcCommand::AutoDetect { mut config } => {
            let report = config.auto_detect(true);
            if let Ok(mut guard) = shared_cfg.lock() {
                *guard = config.clone();
            }
            let _ = config.save();
            let preview = runner.preview(&config, false);
            push_event(
                proxy,
                json!({
                    "event": "auto_detected",
                    "config": config,
                    "preview": preview,
                    "report": report
                }),
            );
        }
        IpcCommand::PickFile { field, title } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let dialog = rfd::FileDialog::new()
                    .set_title(format!("Select {title}"))
                    .add_filter("Executable", &["exe"])
                    .add_filter("All files", &["*"]);
                if let Some(path) = dialog.pick_file() {
                    let parent_dir = if field == "game_exe" {
                        path.parent().map(|p| p.to_string_lossy().into_owned())
                    } else {
                        None
                    };
                    push_event(
                        &proxy,
                        json!({
                            "event": "path_picked",
                            "field": field,
                            "path": path.to_string_lossy(),
                            "auto_game_dir": parent_dir
                        }),
                    );
                }
            });
        }
        IpcCommand::PickFolder { field, title } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let dialog = rfd::FileDialog::new().set_title(format!("Select {title}"));
                if let Some(path) = dialog.pick_folder() {
                    let auto_exe = if field == "game_dir" {
                        crate::config::detect_game_exe(&path)
                            .map(|p| p.to_string_lossy().into_owned())
                    } else {
                        None
                    };
                    push_event(
                        &proxy,
                        json!({
                            "event": "path_picked",
                            "field": field,
                            "path": path.to_string_lossy(),
                            "auto_game_exe": auto_exe
                        }),
                    );
                }
            });
        }
        IpcCommand::Launch { config, preload } => {
            if let Ok(mut guard) = shared_cfg.lock() {
                *guard = config.clone();
            }
            let _ = config.save();
            if let Err(err) = runner.launch(&config, preload) {
                push_event(proxy, json!({ "event": "error", "message": err }));
            }
        }
        IpcCommand::Stop => {
            if let Err(err) = runner.stop() {
                push_event(proxy, json!({ "event": "error", "message": err }));
            }
        }
        IpcCommand::CheckNvProfile { config } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let nv_status = maintenance::check_nv_profile(&config);
                push_event(&proxy, json!({ "event": "nv_status", "nv_status": nv_status }));
            });
        }
        IpcCommand::ApplyNvProfile {
            config,
            mb,
            isolate_dxcache,
            remove,
        } => {
            let mb = if !remove && mb == 0 {
                config.recommended_nv_profile_mb()
            } else {
                mb
            };
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                match maintenance::apply_nv_profile(&config, mb, isolate_dxcache, remove) {
                    Ok((summary, nv_status)) => {
                        push_event(
                            &proxy,
                            json!({
                                "event": "nv_applied",
                                "summary": summary,
                                "nv_status": nv_status
                            }),
                        );
                    }
                    Err(err) => {
                        push_event(&proxy, json!({ "event": "error", "message": err }));
                    }
                }
            });
        }
        IpcCommand::ScanMaintenance { config } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let maint = maintenance::scan_maintenance(&config);
                push_event(
                    &proxy,
                    json!({ "event": "maintenance_summary", "maintenance": maint }),
                );
            });
        }
        IpcCommand::BackupSaves { config } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || match maintenance::backup_saves(&config) {
                Ok(result) => {
                    let maint = maintenance::scan_maintenance(&config);
                    push_event(
                        &proxy,
                        json!({
                            "event": "backup_done",
                            "result": result,
                            "maintenance": maint
                        }),
                    );
                }
                Err(err) => {
                    push_event(&proxy, json!({ "event": "error", "message": err }));
                }
            });
        }
        IpcCommand::ZipLogs { config } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || match maintenance::run_zip_logs(&config) {
                Ok(message) => {
                    push_event(&proxy, json!({ "event": "zip_logs_done", "message": message }));
                }
                Err(err) => {
                    push_event(&proxy, json!({ "event": "error", "message": err }));
                }
            });
        }
        IpcCommand::OpenFolder { config, target } => {
            let res = match target.as_str() {
                "game" => {
                    if config.game_dir.trim().is_empty() {
                        Err("Game directory is not set.".to_owned())
                    } else {
                        maintenance::open_folder(Path::new(config.game_dir.trim()), false)
                    }
                }
                "logs" => maintenance::open_folder(&config.effective_logs_dir(), true),
                "data" => maintenance::open_folder(&config.effective_data_dir(), true),
                "backups" => maintenance::open_folder(&config.effective_backups_dir(), true),
                other => Err(format!("Unknown folder target: {other}")),
            };
            if let Err(err) = res {
                push_event(proxy, json!({ "event": "error", "message": err }));
            }
        }
        IpcCommand::RunPcCheck { config } => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let report = syscheck::run_pc_check(&config);
                push_event(
                    &proxy,
                    json!({ "event": "pc_check_result", "report": report }),
                );
            });
        }
    }
}
