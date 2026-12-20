//! Always-on monotonic startup timing log and early startup-notification queue.
//!
//! Records launch milestones to stderr and `<config_dir>/startup.log` (keeping
//! the last 5 launches, with module/step names and millisecond timings only —
//! never paths or device names). Also buffers startup notifications emitted
//! before the webview calls `ui_ready` and replays them once listeners exist.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::Serialize;
use tauri::{AppHandle, Emitter};

const LOG_FILE: &str = "startup.log";
const LAUNCH_HEADER: &str = "=== launch ===";
const MAX_LAUNCHES: usize = 5;
const MAX_LOG_READ_BYTES: u64 = 512 * 1024;
const MAX_QUEUED_EVENTS: usize = 64;
const SLOW_STEP_MS: u128 = 50;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static FIRST_INVOKE: OnceLock<&'static str> = OnceLock::new();
static LOG_STATE: Mutex<LogState> = Mutex::new(LogState {
    path: None,
    pending_lines: Vec::new(),
});

static UI_READY: AtomicBool = AtomicBool::new(false);
static PENDING_EVENTS: Mutex<Vec<(String, serde_json::Value)>> = Mutex::new(Vec::new());

struct LogState {
    path: Option<PathBuf>,
    pending_lines: Vec<String>,
}

/// Record the monotonic process start instant (idempotent).
pub fn mark_process_start() {
    let first = PROCESS_START.get().is_none();
    let _ = PROCESS_START.get_or_init(Instant::now);
    if first {
        write_line("[startup] process_start ms=0");
    }
}

/// Milliseconds elapsed since `process_start`.
pub fn elapsed_ms() -> u128 {
    PROCESS_START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
}

/// Open `<config_dir>/startup.log`, keep only the last 5 launches, and flush
/// any early marks already recorded.
pub fn init_log(config_dir: &Path) {
    let _ = PROCESS_START.get_or_init(Instant::now);
    let path = config_dir.join(LOG_FILE);
    let prior = read_trimmed_launches(&path);
    let mut state = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let early = std::mem::take(&mut state.pending_lines);
    let mut content = String::new();
    for chunk in prior {
        content.push_str(&chunk);
        if !content.ends_with('\n') {
            content.push('\n');
        }
    }
    content.push_str(LAUNCH_HEADER);
    content.push('\n');
    for line in &early {
        content.push_str(line);
        content.push('\n');
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&path, &content).is_ok() {
        state.path = Some(path);
    }
}

fn read_trimmed_launches(path: &Path) -> Vec<String> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > MAX_LOG_READ_BYTES {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut launches = Vec::new();
    let mut current = String::new();
    for line in raw.lines() {
        if line == LAUNCH_HEADER {
            if !current.is_empty() {
                launches.push(std::mem::take(&mut current));
            }
            current.push_str(line);
            current.push('\n');
        } else if !current.is_empty() {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.is_empty() {
        launches.push(current);
    }
    let keep = MAX_LAUNCHES.saturating_sub(1);
    if launches.len() > keep {
        launches.split_off(launches.len() - keep)
    } else {
        launches
    }
}

fn write_line(line: &str) {
    eprintln!("{line}");
    let mut state = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = state.path.as_ref() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    } else if state.pending_lines.len() < 128 {
        state.pending_lines.push(line.to_string());
    }
}

/// Record a monotonic startup milestone (`setup_begin`, `state_managed`, `window_built`).
pub fn mark(name: &str) {
    write_line(&format!("[startup] {name} ms={}", elapsed_ms()));
}

/// Record a `setup` init step only when it took more than 50 ms.
pub fn mark_step_if_slow(name: &str, started: Instant) {
    let ms = started.elapsed().as_millis();
    if ms > SLOW_STEP_MS {
        write_line(&format!(
            "[startup] setup_step:{name} ms={ms} at={}",
            elapsed_ms()
        ));
    }
}

/// Record the first webview invoke command (once per launch).
pub fn mark_first_invoke(cmd: &'static str) {
    if FIRST_INVOKE.set(cmd).is_ok() {
        write_line(&format!("[startup] first_invoke:{cmd} ms={}", elapsed_ms()));
    }
}

/// Record `home_layout_served` duration and launch offset.
pub fn mark_home_layout(ms: u128) {
    write_line(&format!(
        "[startup] home_layout_served ms={ms} at={}",
        elapsed_ms()
    ));
}

/// Record `home_slot_served:<module>` duration and launch offset.
pub fn mark_home_slot(module: &str, ms: u128) {
    let clean: String = module
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    write_line(&format!(
        "[startup] home_slot_served:{clean} ms={ms} at={}",
        elapsed_ms()
    ));
}

/// Record a background warmer probe duration and timeout status.
pub fn mark_warmer_probe(probe: &str, ms: u128, timed_out: bool) {
    write_line(&format!(
        "[startup] warmer_probe:{probe} ms={ms} timed_out={timed_out} at={}",
        elapsed_ms()
    ));
}

/// Record a UI milestone reported via `ui_ready` or timing log.
pub fn mark_ui(name: &str, ui_ms: Option<u64>) {
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == ':')
        .take(64)
        .collect();
    match ui_ms {
        Some(ms) => write_line(&format!(
            "[startup] ui:{clean} ui_ms={ms} at={}",
            elapsed_ms()
        )),
        None => write_line(&format!("[startup] ui:{clean} at={}", elapsed_ms())),
    }
}

/// Emit `event` immediately if the webview has attached its listeners (`ui_ready`),
/// or queue it to be replayed once `ui_ready` runs.
pub fn emit_or_queue<T: Serialize>(app: &AppHandle, event: &str, payload: &T) {
    let Ok(value) = serde_json::to_value(payload) else {
        return;
    };
    if UI_READY.load(Ordering::Acquire) {
        let _ = app.emit(event, value);
        return;
    }
    let mut queue = PENDING_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    // Re-check inside lock so we never race with `mark_ui_ready`.
    if UI_READY.load(Ordering::Acquire) {
        drop(queue);
        let _ = app.emit(event, value);
        return;
    }
    if queue.len() >= MAX_QUEUED_EVENTS {
        queue.remove(0);
    }
    queue.push((event.to_string(), value));
}

/// Called by the webview once startup event listeners are attached; marks `ui_ready`
/// and replays any startup notifications emitted earlier.
pub fn mark_ui_ready(app: &AppHandle) {
    let pending = {
        let mut queue = PENDING_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        let first = !UI_READY.swap(true, Ordering::Release);
        if first {
            write_line(&format!("[startup] ui_ready ms={}", elapsed_ms()));
        }
        std::mem::take(&mut *queue)
    };
    for (event, payload) in pending {
        let _ = app.emit(&event, payload);
    }
}

/// Webview handshake once listeners are attached: replays queued startup
/// notifications and optionally logs a UI performance mark.
#[tauri::command]
pub async fn ui_ready(
    app: AppHandle,
    mark: Option<String>,
    ui_ms: Option<u64>,
) -> Result<(), String> {
    mark_ui_ready(&app);
    if let Some(name) = mark {
        mark_ui(&name, ui_ms);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_log_rotation_keeps_last_five_launches() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-startup-timing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOG_FILE);
        for i in 1..=7 {
            let prior = read_trimmed_launches(&path);
            let mut body = prior.join("");
            body.push_str(&format!("{LAUNCH_HEADER}\n[startup] launch={i}\n"));
            fs::write(&path, body).unwrap();
        }
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("launch=1\n"));
        assert!(!saved.contains("launch=2\n"));
        for i in 3..=7 {
            assert!(saved.contains(&format!("launch={i}")));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_ui_caps_long_names() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-startup-timing-cap-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOG_FILE);
        {
            let mut state = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
            let prev = state.path.replace(path.clone());
            drop(state);
            mark_ui(&"a".repeat(200), Some(12));
            let mut state = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
            state.path = prev;
        }
        let logged = fs::read_to_string(&path).unwrap();
        assert!(logged.contains(&format!("[startup] ui:{} ui_ms=12", "a".repeat(64))));
        assert!(!logged.contains(&"a".repeat(65)));
        let _ = fs::remove_dir_all(&dir);
    }
}
