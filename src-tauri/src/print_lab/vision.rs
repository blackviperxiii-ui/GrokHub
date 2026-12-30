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
    VerdictKind, VisionAlert, VisionConfig, VisionGuard, VisionJob, VisionStatus,
};
use nyx_core::print_ledger::{self, Outcome};
use tauri::State;

use super::require_print_lab;
use crate::ShellState;

struct Session {
    dir: PathBuf,
    printer: String,
    target: Target,
    guard: Mutex<VisionGuard>,
    stopped: AtomicBool,
    /// The alert already put on the print's history.
    noted: Mutex<Option<u64>>,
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
            noted: Mutex::new(None),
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
    if let Ok(VisionStatus {
        alert: Some(alert), ..
    }) = &result
    {
        note(&s, alert);
    }
    result
}

/// Whether `text` says `word` without a "no" just before it.
fn mentions(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before: Vec<&str> = text[..at].split_whitespace().rev().take(3).collect();
        !before.iter().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
            matches!(w, "no" | "not" | "without" | "never") || w.ends_with("n't")
        })
    })
}

/// What an alert most likely shows, for the print's history. The detector
/// looks for loose strands, so that is the answer unless the vision model's
/// reason names a part that came off the bed or layers that moved sideways.
/// It is a suggestion: the person agrees with it or changes it in one click.
fn seen(alert: &VisionAlert) -> Outcome {
    let reason = alert
        .verdict
        .as_ref()
        .filter(|v| v.verdict != VerdictKind::Clear)
        .map(|v| v.reason.to_lowercase())
        .unwrap_or_default();
    let says = |words: &[&str]| words.iter().any(|w| mentions(&reason, w));
    if says(&["layer shift", "shifted", "misalign", "offset layer"]) {
        Outcome::LayerShift
    } else if says(&[
        "detach",
        "came off",
        "come off",
        "came loose",
        "come loose",
        "off the bed",
        "lifted",
        "unstuck",
        "knocked",
        "fell over",
        "fallen over",
        "adhesion",
    ]) {
        Outcome::Adhesion
    } else {
        Outcome::Spaghetti
    }
}

/// Put an alert on the running print's history, once, without holding up the
/// camera. Returns the thread that files it, when this alert is a new one.
fn note(s: &Arc<Session>, alert: &VisionAlert) -> Option<std::thread::JoinHandle<bool>> {
    let mut noted = s.noted.lock().unwrap_or_else(|e| e.into_inner());
    if noted.replace(alert.id) == Some(alert.id) {
        return None;
    }
    drop(noted);
    let (s, file, outcome) = (Arc::clone(s), alert.file.clone(), seen(alert));
    std::thread::Builder::new()
        .name("print-vision-ledger".into())
        .spawn(move || {
            let read =
                || print_ledger::sync(&s.dir, &s.printer, &s.target, nyx_core::now_ms()).map(drop);
            super::ledger::detected(&s.dir, &s.printer, file.as_deref(), outcome, read)
        })
        .ok()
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
