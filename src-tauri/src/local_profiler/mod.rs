//! Bench and tune the local model from Settings → Local AI.

use std::path::Path;

use nyx_agent::route::local_profiler::{self, Mode, View};
use tauri::State;

use crate::{capabilities, local_ai, local_use, off_main, ShellState};

pub const LOCAL_OFF: &str = "Turn on Use Local AI on this computer first, then measure the model.";

fn run(config_dir: &Path, mode: Mode) -> Result<View, String> {
    if !local_use::is_on(config_dir) {
        return Err(LOCAL_OFF.into());
    }
    let result = local_profiler::run(config_dir, mode);
    if let Err(err) = &result {
        local_ai::maybe_invalidate_on_load_error(config_dir, err);
    }
    result
}

#[tauri::command]
pub(crate) async fn get_local_profiler(state: State<'_, ShellState>) -> Result<View, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_profiler::view(&dir)).await
}

#[tauri::command]
pub(crate) async fn run_local_profiler(
    state: State<'_, ShellState>,
    mode: Mode,
) -> Result<View, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || run(&dir, mode)).await?
}

#[tauri::command]
pub(crate) async fn stop_local_profiler() -> Result<(), String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    off_main(local_profiler::cancel).await
}

#[tauri::command]
pub(crate) async fn reset_local_profiler(state: State<'_, ShellState>) -> Result<View, String> {
    capabilities::needs(capabilities::current().local_ai, "Local AI")?;
    let dir = state.config_dir.clone();
    off_main(move || local_profiler::reset(&dir)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measuring_waits_for_local_ai_to_be_on() {
        let dir = std::env::temp_dir().join(format!("nyx-profiler-cmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.json"), r#"{"localModel":false}"#).unwrap();
        assert_eq!(run(&dir, Mode::Tune), Err(LOCAL_OFF.to_string()));
        let view = serde_json::to_value(local_profiler::view(&dir)).unwrap();
        assert_eq!(view["crashesPer10Min"], 0);
        assert_eq!(view["history"], serde_json::json!([]));
        assert_eq!(view["saved"], serde_json::Value::Null);
        let _ = std::fs::remove_dir_all(dir);
    }
}
