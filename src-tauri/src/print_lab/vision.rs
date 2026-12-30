//! Per-printer sessions for the optional local vision failure guard.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use nyx_core::creality::Target;
use nyx_core::print_alerts::vision::{VisionConfig, VisionGuard, VisionJob, VisionStatus};
use tauri::State;

use super::notice::PrintNotice;
use super::require_print_lab;
use crate::ShellState;

struct Session {
    dir: PathBuf,
    printer: String,
    target: Target,
    guard: Mutex<VisionGuard>,
    stopped: AtomicBool,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);

const ENDED: &str = "The vision failure guard is off.";

fn start(dir: &Path, name: &str, config: VisionConfig) -> Result<String, String> {
    if !config.enabled {
        return Err(ENDED.into());
    }
    let guard = VisionGuard::new(config)?;
    let (printer, target, _) = super::camera::printer(dir, name)?;
    let id = format!("vision-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|_, s| {
        let replace = s.dir == dir && s.printer.eq_ignore_ascii_case(&printer);
        if replace {
            s.stopped.store(true, Ordering::SeqCst);
        }
        !replace
    });
    sessions.insert(
        id.clone(),
        Arc::new(Session {
            dir: dir.to_path_buf(),
            printer,
            target,
            guard: Mutex::new(guard),
            stopped: AtomicBool::new(false),
        }),
    );
    Ok(id)
}

fn session(dir: &Path, id: &str) -> Result<Arc<Session>, String> {
    SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .filter(|s| s.dir == dir)
        .cloned()
        .ok_or_else(|| ENDED.to_string())
}

fn stop(dir: &Path, id: &str) {
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    if sessions.get(id).is_some_and(|s| s.dir == dir) {
        if let Some(s) = sessions.remove(id) {
            s.stopped.store(true, Ordering::SeqCst);
        }
    }
}

fn frame(
    dir: &Path,
    id: &str,
    job: VisionJob,
    jpeg: Option<String>,
    capture_failed: bool,
) -> Result<VisionStatus, String> {
    let s = session(dir, id)?;
    let current = super::camera::printer(dir, &s.printer);
    if !current.is_ok_and(|(_, target, _)| target == s.target) {
        stop(dir, id);
        return Err("The saved printer changed. Turn the vision failure guard on again.".into());
    }
    let mut guard = s.guard.lock().unwrap_or_else(|e| e.into_inner());
    if s.stopped.load(Ordering::SeqCst) {
        return Err(ENDED.into());
    }
    let printing = guard.observe(&job);
    let result = if !printing {
        Ok(guard.status())
    } else if capture_failed {
        guard.interrupt();
        Ok(guard.status())
    } else if let Some(jpeg) = jpeg {
        match super::camera::validate(&jpeg) {
            Ok(_) => guard.frame(&jpeg),
            Err(e) => {
                guard.interrupt();
                Err(e)
            }
        }
    } else {
        Ok(guard.status())
    };
    if s.stopped.load(Ordering::SeqCst) {
        return Err(ENDED.into());
    }
    result
}

#[tauri::command]
pub(crate) async fn print_lab_vision_start(
    state: State<'_, ShellState>,
    name: String,
    config: VisionConfig,
) -> Result<String, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || start(&dir, &name, config))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_vision_frame(
    state: State<'_, ShellState>,
    session: String,
    job: VisionJob,
    jpeg: Option<String>,
    capture_failed: bool,
) -> Result<VisionStatus, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || frame(&dir, &session, job, jpeg, capture_failed))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_vision_dismiss(
    state: State<'_, ShellState>,
    session: String,
) -> Result<VisionStatus, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let s = self::session(&dir, &session)?;
        let mut guard = s.guard.lock().unwrap_or_else(|e| e.into_inner());
        guard.dismiss();
        Ok(guard.status())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The alert `id`'s session is showing now, as a notice for the bell, the
/// toasts and the desktop notification. An ended session or a dismissed
/// alert has nothing to announce.
fn alert_notice(dir: &Path, id: &str) -> Result<Option<PrintNotice>, String> {
    let s = session(dir, id)?;
    let guard = s.guard.lock().unwrap_or_else(|e| e.into_inner());
    Ok(guard
        .status()
        .alert
        .map(|alert| PrintNotice::vision(&s.printer, id, alert.id)))
}

/// The page saw a new vision alert: announce it like every other Print Lab
/// alert. The session decides what is announced, never the caller.
#[tauri::command]
pub(crate) async fn print_lab_vision_notice(
    app: tauri::AppHandle,
    state: State<'_, ShellState>,
    session: String,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let notice = tauri::async_runtime::spawn_blocking(move || alert_notice(&dir, &session))
        .await
        .map_err(|e| e.to_string())??;
    if let Some(notice) = notice {
        #[cfg(desktop)]
        crate::os_extras::print_notice(&app, &notice);
        #[cfg(mobile)]
        {
            use tauri::Emitter as _;
            let _ = app.emit(super::notice::PRINT_NOTICE_EVENT, &notice);
        }
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn print_lab_vision_stop(
    state: State<'_, ShellState>,
    session: String,
) -> Result<(), String> {
    stop(&state.config_dir, &session);
    Ok(())
}

#[cfg(test)]
#[path = "vision_tests.rs"]
mod tests;
