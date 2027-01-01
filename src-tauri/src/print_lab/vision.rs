//! Per-printer sessions for the optional local vision failure guard.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use nyx_agent::route::{local_sidecar, local_vision};
use nyx_core::creality::Target;
use nyx_core::gguf::split_shard_paths;
use nyx_core::local_discover::{self, FoundModel, Source};
use nyx_core::print_alerts::vision::{
    probe_detector, VisionAlert, VisionConfig, VisionGuard, VisionJob, VisionStatus,
};
use nyx_core::print_ledger::{Outcome, VisionIngest};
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
    /// Alert still waiting for its active ledger job (missing sync).
    pending_alert: Mutex<Option<VisionAlert>>,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);

const ENDED: &str = "The vision failure guard is off.";

/// Map a confirmed Vision Guard alert to the closest ledger outcome.
fn classify_vision_outcome(alert: &VisionAlert) -> Outcome {
    let reason = alert
        .verdict
        .as_ref()
        .map(|v| v.reason.to_ascii_lowercase())
        .unwrap_or_default();
    if reason.contains("layer shift") || reason.contains("layershift") || reason.contains("shifted")
    {
        Outcome::LayerShift
    } else if reason.contains("detach")
        || reason.contains("came loose")
        || reason.contains("lifted")
        || reason.contains("adhesion")
        || reason.contains("unstuck")
        || reason.contains("unstick")
        || reason.contains("off the bed")
        || reason.contains("knocked over")
    {
        Outcome::Adhesion
    } else {
        Outcome::Spaghetti
    }
}

/// Record a Vision Guard critical alert on the matching active ledger job.
/// [`VisionIngest::Pending`] means retry once the job reaches the ledger;
/// [`VisionIngest::Skipped`] means a person already rated it.
fn ingest_vision_alert(
    dir: &Path,
    printer: &str,
    alert: &VisionAlert,
) -> Result<VisionIngest, String> {
    super::ledger::tag_vision_failure(
        dir,
        printer,
        alert.file.as_deref(),
        classify_vision_outcome(alert),
    )
}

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
            pending_alert: Mutex::new(None),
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
    let prev_alert_id = guard.status().alert.as_ref().map(|a| a.id);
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
    if let Ok(ref status) = result {
        let mut pending = s.pending_alert.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = status
            .alert
            .as_ref()
            .filter(|a| prev_alert_id != Some(a.id))
            .cloned();
        if let Some(alert) = fresh {
            *pending = Some(alert);
        }
        if let Some(alert) = pending.clone() {
            match ingest_vision_alert(dir, &s.printer, &alert) {
                Ok(VisionIngest::Recorded) | Ok(VisionIngest::Skipped) => {
                    *pending = None;
                }
                Ok(VisionIngest::Pending) => {
                    // Keep retrying on later frames until the active job syncs in.
                }
                Err(err) => {
                    eprintln!("vision guard: couldn't record alert to ledger: {err}");
                }
            }
        }
    }
    result
}

/// The name a model goes by: its Ollama tag, or its file name without `.gguf`
/// and the part number of a split model.
fn model_name(source: Source, name: &str) -> String {
    if source == Source::Ollama {
        return name.to_string();
    }
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = match file.char_indices().rev().nth(4) {
        Some((dot, _)) if file[dot..].eq_ignore_ascii_case(".gguf") => &file[..dot],
        _ => file,
    };
    if split_shard_paths(Path::new(file)).is_some() {
        // `-00001-of-00003`
        return stem[..stem.len() - 15].to_string();
    }
    stem.to_string()
}

/// The names of the models in `found` that can read pictures.
fn vision_names(found: &[FoundModel]) -> Vec<String> {
    let mut names: Vec<String> = found
        .iter()
        .filter(|f| f.blocked.is_none() && !local_sidecar::helper_gguf(&f.path))
        .filter(|f| {
            // A split model counts once, by its first part.
            split_shard_paths(&f.path).is_none_or(|all| all.first() == Some(&f.path))
        })
        .filter(|f| f.vision || local_vision::projector_for(&f.path).is_ok())
        .map(|f| model_name(f.source, &f.name))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The vision models installed on this computer: this app's downloads, files
/// added in Settings, LM Studio's and Ollama's. Reads the disk only.
fn installed_models(dir: &Path) -> Vec<String> {
    let dirs = crate::local_ai::model_dirs(dir);
    let ollama = std::env::var("OLLAMA_MODELS").ok();
    let mut found = match nyx_core::paths::user_home() {
        Some(home) => local_discover::discover(&home, ollama.as_deref(), &dirs),
        None => local_discover::scan_folders(&dirs, Source::Folder),
    };
    let own = local_sidecar::own_files(dir);
    found.extend(own.iter().filter_map(|p| local_discover::added_file(p)));
    vision_names(&found)
}

#[tauri::command]
pub(crate) async fn print_lab_vision_models(
    state: State<'_, ShellState>,
) -> Result<Vec<String>, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    crate::off_main(move || installed_models(&dir)).await
}

/// Short loopback probe so turning the guard on can warn before a print.
#[tauri::command]
pub(crate) async fn print_lab_vision_probe(port: u16) -> Result<(), String> {
    require_print_lab()?;
    tauri::async_runtime::spawn_blocking(move || probe_detector(port))
        .await
        .map_err(|e| e.to_string())?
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
