use std::fs;

use nyx_core::local_profile::{Backend, DiskKind};
use nyx_core::local_setup::model_by_id;
use nyx_core::model_download as md;
use nyx_core::model_lifecycle::{self as ml, Folder, Retired};

use super::super::local_bench;
use super::fake_server::FakeServer;
use super::tests::idle_child_sidecar;
use super::*;

const BIG: &str = "gemma-4-e4b-it-abliterated-q4_k";
const SMALL: &str = "gemma-4-e2b-it-abliterated-q4_k";

fn gguf() -> Vec<u8> {
    let mut v = b"GGUF".to_vec();
    v.extend(3u32.to_le_bytes());
    v.extend(0u64.to_le_bytes());
    v.extend(1u64.to_le_bytes());
    v.extend(20u64.to_le_bytes());
    v.extend(b"general.architecture");
    v.extend(8u32.to_le_bytes());
    v.extend(5u64.to_le_bytes());
    v.extend(b"llama");
    v
}

fn config(label: &str) -> (PathBuf, PathBuf) {
    let dir = crate::harness::test_dir(label);
    let models = dir.join("models");
    fs::create_dir_all(&models).unwrap();
    fs::create_dir_all(dir.join("bin")).unwrap();
    fs::write(dir.join("bin").join(llama_server_name()), b"stub").unwrap();
    clear_paths_cache();
    (dir, models)
}

fn settings(dir: &Path, v: serde_json::Value) {
    fs::write(dir.join("local_ai.json"), v.to_string()).unwrap();
    clear_paths_cache();
}

fn install(models: &Path, id: &str) -> PathBuf {
    let path = md::final_path(models, model_by_id(id).unwrap());
    fs::write(&path, gguf()).unwrap();
    clear_paths_cache();
    path
}

fn retire(dir: &Path, id: &str, file: &str, next: Option<&str>) {
    ml::record(
        dir,
        vec![Retired {
            id: id.into(),
            name: "Earlier Model".into(),
            folder: Folder::Models,
            files: vec![file.into()],
            replaced_by: next.map(String::from),
            told: false,
        }],
    );
}

/// An app with no network.
struct Offline;

impl md::Fetch for Offline {
    fn open(&self, _: &str, _: u64) -> Result<md::Opened, String> {
        Err("offline".into())
    }
    fn sha256(&self, _: &str, _: &str) -> Result<String, String> {
        Err("offline".into())
    }
}

impl ml::Env for Offline {
    fn fetch(&self) -> &dyn md::Fetch {
        self
    }
    fn lookup(&self, id: &str) -> Option<&'static LocalModel> {
        model_by_id(id)
    }
    fn keeps(&self, _: Folder, _: &str) -> bool {
        false
    }
    fn in_use(&self, _: &[PathBuf]) -> bool {
        false
    }
    fn release(&self, _: &[PathBuf]) -> bool {
        true
    }
    fn free_mb(&self, _: &Path) -> Option<u64> {
        None
    }
    fn engine_build(&self) -> Option<u32> {
        Some(u32::MAX)
    }
    fn online(&self) -> bool {
        false
    }
}

fn run_offline(dir: &Path, models: &Path) {
    let dirs = ml::Dirs {
        models: vec![models.to_path_buf()],
        drafters: models.join("drafters"),
    };
    ml::run(dir, &dirs, &Offline, 1_000);
    clear_paths_cache();
}

#[test]
fn a_pending_replacement_keeps_the_old_file_loadable() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, models) = config("select-pending");
    let old = models.join("earlier-build.gguf");
    fs::write(&old, gguf()).unwrap();
    retire(&dir, BIG, "earlier-build.gguf", Some(BIG));
    // Auto keeps scoring it as the model it stands in for.
    install(&models, SMALL);
    assert_eq!(find_model(&dir), Some(old.clone()));
    assert_eq!(
        model_choices(&dir)[1],
        ModelChoice {
            id: BIG.into(),
            name: "Gemma 4 E4B".into()
        }
    );

    settings(&dir, serde_json::json!({ "preferredModel": BIG }));
    run_offline(&dir, &models);
    assert_eq!(ml::pending(&dir).len(), 1);
    assert_eq!(pin_state(&dir), PinState::Ready(old.clone()));
    assert_eq!(find_model(&dir), Some(old));
    assert_eq!(preferred_label(&dir).as_deref(), Some("Gemma 4 E4B"));

    // Once the new build is here it takes over.
    let new = install(&models, BIG);
    assert_eq!(pin_state(&dir), PinState::Ready(new));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_pin_on_a_renamed_or_dropped_model_still_loads() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, models) = config("select-renamed");
    let old = models.join("earlier.gguf");
    fs::write(&old, gguf()).unwrap();
    install(&models, SMALL);
    settings(&dir, serde_json::json!({ "preferredModel": "earlier-q4" }));

    retire(&dir, "earlier-q4", "earlier.gguf", Some(BIG));
    assert_eq!(pin_state(&dir), PinState::Ready(old.clone()));
    assert_eq!(preferred_label(&dir).as_deref(), Some("Earlier Model"));

    retire(&dir, "earlier-q4", "earlier.gguf", None);
    run_offline(&dir, &models);
    assert!(old.is_file(), "a pinned model isn't cleaned up");
    assert_eq!(pin_state(&dir), PinState::Ready(old.clone()));
    assert_eq!(preferred_label(&dir).as_deref(), Some("Earlier Model"));

    // With the successor already here, the pin moves to it.
    let new = install(&models, BIG);
    retire(&dir, "earlier-q4", "earlier.gguf", Some(BIG));
    run_offline(&dir, &models);
    assert_eq!(preferred_model(&dir).as_deref(), Some(BIG));
    assert_eq!(pin_state(&dir), PinState::Ready(new));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_too_slow_switch_moves_auto_until_it_is_turned_off() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, models) = config("select-slow");
    let big = install(&models, BIG);
    let small = install(&models, SMALL);
    set_auto_switch_too_slow(true);
    assert_eq!(resolve_paths(&dir).unwrap().model, big);

    let switched = maybe_auto_switch_too_slow(&dir, &big, 1.5).unwrap();
    assert_eq!(switched.id, SMALL);
    assert_eq!(find_model(&dir), Some(small.clone()));
    assert_eq!(resolve_paths(&dir).unwrap().model, small);

    set_auto_switch_too_slow(false);
    assert_eq!(find_model(&dir), Some(big.clone()));
    assert_eq!(resolve_paths(&dir).unwrap().model, big);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_too_slow_switch_leaves_a_pinned_model_alone() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, models) = config("select-slow-pinned");
    let big = install(&models, BIG);
    install(&models, SMALL);
    settings(&dir, serde_json::json!({ "preferredModel": BIG }));
    set_auto_switch_too_slow(true);

    assert!(maybe_auto_switch_too_slow(&dir, &big, 1.5).is_none());
    assert_eq!(find_model(&dir), Some(big));
    assert_eq!(md::installed(&models), None);
    let log = fs::read_to_string(health::path(&dir)).unwrap_or_default();
    assert!(!log.contains("auto_switch_too_slow"), "{log}");
    set_auto_switch_too_slow(false);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn turning_the_switch_on_uses_an_earlier_measurement() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    let (dir, models) = config("select-slow-cached");
    fs::write(dir.join("bin/engine.json"), r#"{"version":"b13368"}"#).unwrap();
    let big = install(&models, BIG);
    let small = install(&models, SMALL);
    let key = |gpu: &str, backend| {
        local_bench::machine_key_for_backend(gpu, 8_192, 32_768, DiskKind::Ssd, backend)
    };
    local_bench::remember_speed(&dir, &key("GPU A", Some(Backend::Vulkan)), BIG, 1.2);
    let here = key("GPU A", None);

    set_auto_switch_too_slow(false);
    assert!(!local_bench::switch_if_measured_slow(&dir, &here));
    set_auto_switch_too_slow(true);
    assert!(!local_bench::switch_if_measured_slow(
        &dir,
        &key("GPU B", None)
    ));
    assert_eq!(find_model(&dir), Some(big));

    assert!(local_bench::switch_if_measured_slow(&dir, &here));
    assert_eq!(find_model(&dir), Some(small));
    set_auto_switch_too_slow(false);
    let _ = fs::remove_dir_all(dir);
}

fn ollama_blob(dir: &Path, body: &[u8]) -> PathBuf {
    let root = dir.join("ollama");
    let hex = "a".repeat(64);
    let blob = root.join("blobs").join(format!("sha256-{hex}"));
    let manifest = root.join("manifests/registry.ollama.ai/library/llama3");
    fs::create_dir_all(blob.parent().unwrap()).unwrap();
    fs::create_dir_all(&manifest).unwrap();
    fs::write(&blob, body).unwrap();
    fs::write(
        manifest.join("8b"),
        serde_json::json!({ "layers": [{
            "mediaType": "application/vnd.ollama.image.model",
            "digest": format!("sha256:{hex}"),
        }] })
        .to_string(),
    )
    .unwrap();
    blob
}

#[test]
fn an_added_ollama_model_loads_by_name() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();
    clear_refusals();
    let (dir, _) = config("select-ollama");
    let blob = ollama_blob(&dir, &gguf());
    let id = blob.to_string_lossy().into_owned();
    settings(&dir, serde_json::json!({ "ownFiles": [id] }));
    assert_eq!(own_files(&dir), vec![blob.clone()]);
    assert_eq!(find_model(&dir), Some(blob.clone()));
    assert_eq!(
        model_choices(&dir),
        vec![ModelChoice {
            id: id.clone(),
            name: "llama3:8b".into()
        }]
    );
    assert_eq!(verify_model_before_launch(&blob), Ok(()));

    settings(
        &dir,
        serde_json::json!({ "ownFiles": [id], "preferredModel": id }),
    );
    assert_eq!(pin_state(&dir), PinState::Ready(blob.clone()));
    assert_eq!(preferred_label(&dir).as_deref(), Some("llama3:8b"));

    let fake = FakeServer::start(None);
    let (host, port, token) = (fake.host.clone(), fake.port, fake.token.clone());
    let _hook = set_test_start_hook(Box::new(move |paths| {
        let mut s = idle_child_sidecar(600, unix_secs());
        s.binary = paths.binary.clone();
        s.model = paths.model.clone();
        s.host = host.clone();
        s.port = port;
        s.token = token.clone();
        Ok(s)
    }));
    assert!(matches!(
        ensure_preferred(&dir),
        Ok(PreferredEnsure::Loaded)
    ));
    assert_eq!(loaded().unwrap().model, blob);
    stop_global();
    clear_paths_cache();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn an_unsafe_ollama_blob_is_refused_and_left_in_place() {
    let dir = crate::harness::test_dir("select-ollama-unsafe");
    let mut body = gguf();
    body.extend([0xEF; 28]);
    let blob = ollama_blob(&dir, &body);
    assert_eq!(
        verify_model_before_launch(&blob),
        Err("Blocked: 28 bytes sit after the last tensor.".into())
    );
    assert_eq!(fs::read(&blob).unwrap(), body);
    let _ = fs::remove_dir_all(dir);
}
