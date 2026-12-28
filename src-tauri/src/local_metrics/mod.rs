//! Live speed, time to first token and memory use of the loaded local model,
//! its speed history, and the local diagnostics and bench exports.

use std::path::{Path, PathBuf};

use nyx_agent::route::local_metrics::{self, Snapshot};
use nyx_agent::route::{local_diag, local_history};
use tauri::State;

use crate::{capabilities, export, off_main, ShellState};

/// `None` when no local model is loaded. The backend reads at most once a second.
#[tauri::command]
pub(crate) async fn get_local_metrics() -> Result<Option<Snapshot>, String> {
    if !capabilities::current().local_ai {
        return Ok(None);
    }
    off_main(local_metrics::snapshot).await
}

#[tauri::command]
pub(crate) async fn get_local_history(
    state: State<'_, ShellState>,
) -> Result<local_history::History, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_history::load(&dir)).await
}

async fn save(
    state: State<'_, ShellState>,
    write: fn(&Path) -> Result<PathBuf, String>,
) -> Result<export::Saved, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    let path = off_main(move || write(&dir)).await??;
    Ok(export::saved(&state.saves, path))
}

fn diagnostics_zip(dir: &Path) -> Result<PathBuf, String> {
    local_diag::export_zip(dir, env!("CARGO_PKG_VERSION"))
}

#[tauri::command]
pub(crate) async fn export_local_diagnostics(
    state: State<'_, ShellState>,
) -> Result<export::Saved, String> {
    save(state, diagnostics_zip).await
}

#[tauri::command]
pub(crate) async fn export_local_benches(
    state: State<'_, ShellState>,
) -> Result<export::Saved, String> {
    save(state, local_diag::export_csv).await
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    #[test]
    fn the_diagnostics_zip_opens_with_every_part() {
        let root = std::env::temp_dir().join(format!("shell-local-diag-{}", std::process::id()));
        let config = root.join("config");
        let files = root.join("files");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("folders.json"),
            serde_json::json!({ "files_root": files.to_string_lossy() }).to_string(),
        )
        .unwrap();
        let saves = crate::export::Saves::default();
        let saved = crate::export::saved(&saves, super::diagnostics_zip(&config).unwrap());
        let path = saves.path(&saved.token).unwrap();
        assert!(path.starts_with(&files));

        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        for name in [
            "argv.json",
            "env.txt",
            "doctor.txt",
            "doctor.json",
            "llama-server.log",
        ] {
            assert!(zip.by_name(name).is_ok(), "{name} missing");
        }
        let mut versions = String::new();
        zip.by_name("versions.json")
            .unwrap()
            .read_to_string(&mut versions)
            .unwrap();
        let versions: serde_json::Value = serde_json::from_str(&versions).unwrap();
        assert_eq!(versions["app"], env!("CARGO_PKG_VERSION"));
        drop(zip);
        let _ = std::fs::remove_dir_all(root);
    }
}
