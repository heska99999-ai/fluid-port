//! Process runner for `larp.exe` with live stdout/stderr streaming to the UI.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::config::LauncherConfig;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize)]
pub struct RunStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub preload_mode: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    pub stream: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandPreview {
    pub command_line: String,
    pub working_dir: String,
    pub env_count: usize,
    pub env_lines: Vec<String>,
}

type EventCallback = Arc<dyn Fn(RunnerEvent) + Send + Sync>;

#[derive(Debug, Clone)]
pub enum RunnerEvent {
    Log(LogLine),
    Status(RunStatus),
}

struct ActiveChild {
    child: Arc<Mutex<Child>>,
    pid: u32,
    preload_mode: bool,
}

#[derive(Clone)]
pub struct ProcessRunner {
    active: Arc<Mutex<Option<ActiveChild>>>,
    emit: EventCallback,
}

impl ProcessRunner {
    pub fn new(emit: EventCallback) -> Self {
        Self {
            active: Arc::new(Mutex::new(None)),
            emit,
        }
    }

    pub fn is_running(&self) -> bool {
        self.active.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn current_status(&self) -> RunStatus {
        let guard = self.active.lock().ok();
        match guard.as_deref().and_then(Option::as_ref) {
            Some(a) => RunStatus {
                running: true,
                pid: Some(a.pid),
                exit_code: None,
                preload_mode: a.preload_mode,
            },
            None => RunStatus {
                running: false,
                pid: None,
                exit_code: None,
                preload_mode: false,
            },
        }
    }

    pub fn preview(&self, cfg: &LauncherConfig, preload_mode: bool) -> CommandPreview {
        let larp_exe = if cfg.larp_exe.trim().is_empty() {
            "larp.exe".to_owned()
        } else {
            cfg.larp_exe.trim().to_owned()
        };
        let game_exe = cfg
            .resolve_game_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "<game.exe>".to_owned());
        let args = cfg.build_cli_args(Path::new(&game_exe));
        let formatted_args = args
            .iter()
            .map(|a| {
                if a.contains(' ') {
                    format!("\"{a}\"")
                } else {
                    a.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let cmd_line = if larp_exe.contains(' ') {
            format!("\"{larp_exe}\" {formatted_args}")
        } else {
            format!("{larp_exe} {formatted_args}")
        };
        let env = cfg.build_env_map(preload_mode);
        let env_lines = env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>();
        CommandPreview {
            command_line: cmd_line,
            working_dir: cfg.larp_root_dir().to_string_lossy().into_owned(),
            env_count: env_lines.len(),
            env_lines,
        }
    }

    pub fn launch(&self, cfg: &LauncherConfig, preload_mode: bool) -> Result<RunStatus, String> {
        if self.is_running() {
            return Err("larp.exe is already running".to_owned());
        }

        let larp_exe = Path::new(cfg.larp_exe.trim());
        if !larp_exe.is_file() {
            return Err(format!(
                "larp.exe not found at '{}'. Set a valid path in Dashboard & Paths.",
                larp_exe.display()
            ));
        }

        let game_exe = cfg.resolve_game_exe().ok_or_else(|| {
            "Title executable not found. Select your game folder or executable in Dashboard & Paths."
                .to_owned()
        })?;

        let work_dir = cfg.larp_root_dir();
        let args = cfg.build_cli_args(&game_exe);
        let env_map = cfg.build_env_map(preload_mode);

        let mut cmd = Command::new(larp_exe);
        cmd.args(&args)
            .current_dir(&work_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        // Clear inherited LARP_* variables to avoid stale shell state (same as launch.ps1).
        for (k, _) in std::env::vars() {
            if k.starts_with("LARP_") {
                cmd.env_remove(&k);
            }
        }
        for (k, v) in &env_map {
            cmd.env(k, v);
        }

        let log_file = open_play_log(&cfg.effective_logs_dir());
        let log_note = log_file
            .as_ref()
            .map(|(p, _)| format!(", log: {}", p.display()))
            .unwrap_or_default();
        let launch_line = format!(
            "Launching: \"{}\" {} (cwd: {}, {} env vars{})",
            larp_exe.display(),
            args.join(" "),
            work_dir.display(),
            env_map.len(),
            log_note
        );
        write_log_line(log_file.as_ref().map(|(_, f)| f), &launch_line);
        (self.emit)(RunnerEvent::Log(LogLine {
            stream: "sys".to_owned(),
            text: launch_line,
        }));

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn {}: {e}", larp_exe.display()))?;
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let child_arc = Arc::new(Mutex::new(child));
        {
            let mut slot = self.active.lock().map_err(|_| "runner lock poisoned")?;
            *slot = Some(ActiveChild {
                child: Arc::clone(&child_arc),
                pid,
                preload_mode,
            });
        }

        let status = RunStatus {
            running: true,
            pid: Some(pid),
            exit_code: None,
            preload_mode,
        };
        (self.emit)(RunnerEvent::Status(status.clone()));

        let log_handle = log_file.map(|(_, f)| f);

        if let Some(out) = stdout {
            let emit = Arc::clone(&self.emit);
            let tee = log_handle.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    let clean = strip_ansi(&line);
                    write_log_line(tee.as_ref(), &clean);
                    emit(RunnerEvent::Log(LogLine {
                        stream: "stdout".to_owned(),
                        text: clean,
                    }));
                }
            });
        }

        if let Some(err) = stderr {
            let emit = Arc::clone(&self.emit);
            let tee = log_handle.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    let clean = strip_ansi(&line);
                    write_log_line(tee.as_ref(), &clean);
                    emit(RunnerEvent::Log(LogLine {
                        stream: "stderr".to_owned(),
                        text: clean,
                    }));
                }
            });
        }

        // Monitor thread waits for process exit and clears active slot.
        let active_ref = Arc::clone(&self.active);
        let emit = Arc::clone(&self.emit);
        let tee_exit = log_handle;
        std::thread::spawn(move || {
            let exit_code = loop {
                std::thread::sleep(std::time::Duration::from_millis(200));
                let poll = {
                    let Ok(mut guard) = child_arc.lock() else {
                        break None;
                    };
                    guard.try_wait()
                };
                match poll {
                    Ok(Some(st)) => break st.code(),
                    Ok(None) => continue,
                    Err(_) => break None,
                }
            };

            if let Ok(mut slot) = active_ref.lock() {
                if slot.as_ref().is_some_and(|a| a.pid == pid) {
                    *slot = None;
                }
            }

            let code_label = exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "terminated".to_owned());
            let exit_line = format!("larp.exe (PID {pid}) exited with code {code_label}.");
            write_log_line(tee_exit.as_ref(), &exit_line);
            emit(RunnerEvent::Log(LogLine {
                stream: "sys".to_owned(),
                text: exit_line,
            }));
            emit(RunnerEvent::Status(RunStatus {
                running: false,
                pid: None,
                exit_code,
                preload_mode,
            }));
        });

        Ok(status)
    }

    pub fn stop(&self) -> Result<(), String> {
        let child_opt = {
            let slot = self.active.lock().map_err(|_| "runner lock poisoned")?;
            slot.as_ref().map(|a| (Arc::clone(&a.child), a.pid))
        };
        let Some((child_arc, pid)) = child_opt else {
            return Err("No running larp.exe process".to_owned());
        };
        (self.emit)(RunnerEvent::Log(LogLine {
            stream: "sys".to_owned(),
            text: format!("Stopping larp.exe (PID {pid})..."),
        }));
        let mut child = child_arc.lock().map_err(|_| "child lock poisoned")?;
        child
            .kill()
            .map_err(|e| format!("Failed to terminate PID {pid}: {e}"))?;
        Ok(())
    }
}

/// Strips ANSI CSI (`\x1b[...m`) and OSC (`\x1b]...`) escape sequences so live
/// console lines and `play.log` stay readable plain text.
pub fn strip_ansi(input: &str) -> String {
    if !input.as_bytes().contains(&0x1b) {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    // CSI sequence: parameters/intermediates 0x20..=0x3F, final 0x40..=0x7E
                    i += 1;
                    while i < bytes.len() {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                }
                b']' => {
                    // OSC sequence terminated by BEL (\x07) or ST (\x1b\\)
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    // 2-byte escape sequence
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Opens `<logs_dir>/play.log` for live teeing, creating `<logs_dir>` if needed
/// and rotating any non-empty previous `play.log` to `play.prev.log`.
fn open_play_log(logs_dir: &Path) -> Option<(PathBuf, Arc<Mutex<File>>)> {
    std::fs::create_dir_all(logs_dir).ok()?;
    let play_log = logs_dir.join("play.log");
    let prev_log = logs_dir.join("play.prev.log");
    if play_log
        .metadata()
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
    {
        let _ = std::fs::copy(&play_log, &prev_log);
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&play_log)
        .ok()?;
    Some((play_log, Arc::new(Mutex::new(file))))
}

fn write_log_line(file: Option<&Arc<Mutex<File>>>, line: &str) {
    if let Some(f) = file {
        if let Ok(mut guard) = f.lock() {
            let _ = writeln!(guard, "{line}");
            let _ = guard.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{open_play_log, strip_ansi, write_log_line};

    #[test]
    fn strip_ansi_cleans_tracing_color_escapes() {
        let raw = "\x1b[2m2026-12-10T13:20:00Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mlarp_gpu::pager\x1b[0m\x1b[2m:\x1b[0m keep_mb=256";
        assert_eq!(strip_ansi(raw), "2026-12-10T13:20:00Z  INFO larp_gpu::pager: keep_mb=256");
        assert_eq!(strip_ansi("plain text"), "plain text");
        assert_eq!(strip_ansi("tail\x1b["), "tail");
    }

    #[test]
    fn open_play_log_rotates_non_empty_previous_log() {
        let unique = format!(
            "fluid_launcher_log_rot_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let logs = std::env::temp_dir().join(unique);
        let (path1, f1) = open_play_log(&logs).expect("first play.log");
        write_log_line(Some(&f1), "session one");
        drop(f1);

        let (path2, f2) = open_play_log(&logs).expect("second play.log");
        assert_eq!(path1, path2);
        write_log_line(Some(&f2), "session two");
        drop(f2);

        let prev = std::fs::read_to_string(logs.join("play.prev.log")).unwrap();
        let curr = std::fs::read_to_string(logs.join("play.log")).unwrap();
        assert!(prev.contains("session one"));
        assert!(curr.contains("session two") && !curr.contains("session one"));

        let _ = std::fs::remove_dir_all(&logs);
    }
}
