//! A chat turn runs on a thread whose config folder is pinned (a
//! `ConfigGuard` on the app's own folder). The pinned model's files in the
//! home models folder (`~/NyxAgent/models`) must stay visible there, the same
//! as on Settings' unpinned thread; a pin on any other folder (a test's temp
//! folder) still keeps the host's models out.
//!
//! An integration test, so the library is built without `cfg(test)` like the
//! app. One test in the file: it sets the process environment.

use std::path::{Path, PathBuf};

use nyx_agent::perm::{app_config_dir, ConfigGuard};
use nyx_agent::route::local_sidecar::{find_model, no_model_reason, pin_state, PinState};

const SHARD_1: &str = "pin-home-00001-of-00002.gguf";
const SHARD_2: &str = "pin-home-00002-of-00002.gguf";

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nyx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn pin(config: &Path, preferred: &str) {
    std::fs::create_dir_all(config).unwrap();
    std::fs::write(
        config.join("local_ai.json"),
        format!(r#"{{"preferredModel":"{preferred}"}}"#),
    )
    .unwrap();
}

#[test]
fn pinned_model_in_home_models_resolves_on_a_chat_turn_thread() {
    let home = tmp("pin-home");
    // SAFETY: the only test in this binary; nothing else reads the env yet.
    unsafe {
        for var in [
            "NYX_CONFIG",
            "GROKHUB_CONFIG",
            "NYX_MODELS_DIR",
            "GROKHUB_MODELS_DIR",
            "NYX_LOCAL_MODEL",
            "GROKHUB_LOCAL_MODEL",
            "XDG_CONFIG_HOME",
            "APPDATA",
        ] {
            std::env::remove_var(var);
        }
        std::env::set_var("HOME", &home);
        std::env::set_var("USERPROFILE", &home);
    }
    let config = nyx_core::paths::config_dir();
    assert!(config.starts_with(&home), "{}", config.display());
    pin(&config, SHARD_1);
    let models = home.join("NyxAgent").join("models");
    std::fs::create_dir_all(&models).unwrap();
    for shard in [SHARD_1, SHARD_2] {
        std::fs::write(models.join(shard), b"GGUF").unwrap();
    }
    let want = models.join(SHARD_1);

    // Settings' thread: no pin.
    assert_eq!(pin_state(&app_config_dir()), PinState::Ready(want.clone()));

    // A chat turn's thread: pinned to the app's own folder.
    {
        let _turn = ConfigGuard::set(&config);
        let dir = app_config_dir();
        assert_eq!(dir, config);
        assert_eq!(pin_state(&dir), PinState::Ready(want.clone()));
        assert_eq!(find_model(&dir), Some(want.clone()));
        assert_eq!(no_model_reason(&dir), "no model downloaded");
    }

    // Pinned to another folder: the host's models stay out.
    let other = tmp("pin-other");
    pin(&other, SHARD_1);
    {
        let _test = ConfigGuard::set(&other);
        assert_eq!(app_config_dir(), other);
        assert_eq!(pin_state(&other), PinState::Unresolved(SHARD_1.to_string()));
        assert_eq!(find_model(&other), None);
    }

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&other);
}
