//! AC-1–AC-5: non-catalog GGUFs reach [`super::local::LocalSource::fetch`].

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nyx_core::model_registry::CatalogSource;
use serde_json::json;

use super::local::{self, ForceOn, LocalRuntime, LocalSource};

struct FakeRt;

impl LocalRuntime for FakeRt {
    fn classify(&self, _text: &str, labels: &[&str]) -> Result<serde_json::Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _text: &str, _max_words: u32) -> Result<serde_json::Value, String> {
        Ok(json!({ "summary": "ok" }))
    }
    fn difficulty(&self, _text: &str) -> Result<serde_json::Value, String> {
        Ok(json!({ "d": 0.4 }))
    }
}

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn pin(pairs: &[(&'static str, &Path)]) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut prev = Vec::new();
        for &(key, path) in pairs {
            prev.push((key, std::env::var_os(key)));
            unsafe { std::env::set_var(key, path) };
        }
        Self { _lock: lock, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, val) in self.prev.drain(..) {
            match val {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

fn tmp(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "grokhub-detect-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|t| t.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn put(path: &Path, body: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

/// Minimal GGUF with architecture + context length (and related ints).
fn gguf_with_ctx(arch: &str, ctx: u32) -> Vec<u8> {
    let mut kv = Vec::new();
    let key = |kv: &mut Vec<u8>, k: &str, t: u32| {
        kv.extend((k.len() as u64).to_le_bytes());
        kv.extend(k.as_bytes());
        kv.extend(t.to_le_bytes());
    };
    key(&mut kv, "general.architecture", 8);
    kv.extend((arch.len() as u64).to_le_bytes());
    kv.extend(arch.as_bytes());
    for (k, v) in [
        (format!("{arch}.block_count"), 16u32),
        (format!("{arch}.context_length"), ctx),
        (format!("{arch}.embedding_length"), 2_048),
        (format!("{arch}.attention.head_count"), 32),
        (format!("{arch}.attention.head_count_kv"), 8),
    ] {
        key(&mut kv, &k, 4);
        kv.extend(v.to_le_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(6u64.to_le_bytes());
    out.extend(kv);
    out
}

fn digest(body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Fixtures {
    home: PathBuf,
    config: PathBuf,
    lm: PathBuf,
    ollama_blob: PathBuf,
    folder: PathBuf,
    added: PathBuf,
    catalog: PathBuf,
    drafter: PathBuf,
    mmproj: PathBuf,
    blocked: PathBuf,
    bodies: Vec<(PathBuf, Vec<u8>)>,
}

impl Fixtures {
    fn build() -> Self {
        let home = tmp("home");
        let config = tmp("config");
        fs::create_dir_all(config.join("models")).unwrap();

        let lm_body = gguf_with_ctx("llama", 8_192);
        let lm = home.join(".lmstudio/models/someone/Custom-7B-GGUF/custom-7b-q4_k_m.gguf");
        put(&lm, &lm_body);

        let ollama_body = gguf_with_ctx("llama", 16_384);
        let hex = digest(&ollama_body);
        let ollama_blob = home.join(format!(".ollama/models/blobs/sha256-{hex}"));
        put(&ollama_blob, &ollama_body);
        let manifest = format!(
            r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{hex}"}}]}}"#
        );
        put(
            &home.join(".ollama/models/manifests/registry.ollama.ai/library/custom/7b"),
            manifest.as_bytes(),
        );

        let folder_body = gguf_with_ctx("llama", 4_096);
        let folder = config.join("models/picked-custom.gguf");
        put(&folder, &folder_body);

        let added_body = gguf_with_ctx("llama", 32_768);
        let added = tmp("added").join("user-added-9b.gguf");
        put(&added, &added_body);
        fs::write(
            config.join("local_ai.json"),
            serde_json::to_string(&json!({
                "ownFiles": [added.to_string_lossy()],
            }))
            .unwrap(),
        )
        .unwrap();

        let catalog_body = gguf_with_ctx("gemma4", 8_192);
        let catalog =
            config.join("models/Huihui-gemma-4-E2B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf");
        put(&catalog, &catalog_body);

        let drafter_body = gguf_with_ctx("gemma4", 8_192);
        let drafter = config.join("models/Huihui-gemma-4-E2B-it-abliterated-MTP-BF16.gguf");
        put(&drafter, &drafter_body);

        let mmproj_body = gguf_with_ctx("clip", 8_192);
        let mmproj = config.join("models/mmproj-Huihui-gemma-4-E2B-it-abliterated-BF16.gguf");
        put(&mmproj, &mmproj_body);

        let mut blocked_body = gguf_with_ctx("llama", 8_192);
        blocked_body.extend_from_slice(&[0xEF; 28]);
        let blocked = config.join("models/evil-custom.gguf");
        put(&blocked, &blocked_body);

        let bodies = vec![
            (lm.clone(), lm_body),
            (ollama_blob.clone(), ollama_body),
            (folder.clone(), folder_body),
            (added.clone(), added_body),
            (catalog.clone(), catalog_body),
            (drafter.clone(), drafter_body),
            (mmproj.clone(), mmproj_body),
            (blocked.clone(), blocked_body),
        ];

        Self {
            home,
            config,
            lm,
            ollama_blob,
            folder,
            added,
            catalog,
            drafter,
            mmproj,
            blocked,
            bodies,
        }
    }
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
        let _ = fs::remove_dir_all(&self.config);
        if let Some(p) = self.added.parent() {
            let _ = fs::remove_dir_all(p);
        }
    }
}

#[test]
fn ac1_lm_studio_ollama_and_folder_ggufs_appear_once_with_context() {
    let fx = Fixtures::build();
    let _env = EnvGuard::pin(&[
        ("HOME", &fx.home),
        ("USERPROFILE", &fx.home),
        ("GROKHUB_CONFIG", &fx.config),
        ("NYX_CONFIG", &fx.config),
    ]);
    let _cfg = crate::perm::ConfigGuard::set(&fx.config);
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));

    let listing = LocalSource.fetch().expect("local on");
    let ids: Vec<&str> = listing.models.iter().map(|m| m.id.as_str()).collect();

    let custom: Vec<_> = listing
        .models
        .iter()
        .filter(|m| m.card.roles.iter().any(|r| r == "starter"))
        .collect();
    assert!(
        custom.len() >= 3,
        "expected LM Studio + Ollama + folder (+ added): ids={ids:?}"
    );

    let by_stem = |stem: &str| {
        custom
            .iter()
            .find(|m| m.id.contains(stem))
            .unwrap_or_else(|| panic!("missing {stem} in {ids:?}"))
    };
    assert_eq!(by_stem("custom-7b-q4_k_m").context_length, Some(8_192));
    // Ollama blob id uses the digest prefix; name comes from the blob path.
    assert!(
        custom.iter().any(|m| m.context_length == Some(16_384)),
        "ollama ctx missing: {ids:?}"
    );
    assert_eq!(by_stem("picked-custom").context_length, Some(4_096));
    assert_eq!(by_stem("user-added-9b").context_length, Some(32_768));

    // Each appears once.
    for stem in ["custom-7b-q4_k_m", "picked-custom", "user-added-9b"] {
        let n = listing
            .models
            .iter()
            .filter(|m| m.id.contains(stem))
            .count();
        assert_eq!(n, 1, "{stem} duplicated in {ids:?}");
    }
}

#[test]
fn ac2_blocked_drafter_mmproj_absent_and_catalog_not_duplicated() {
    let fx = Fixtures::build();
    let _env = EnvGuard::pin(&[
        ("HOME", &fx.home),
        ("USERPROFILE", &fx.home),
        ("GROKHUB_CONFIG", &fx.config),
        ("NYX_CONFIG", &fx.config),
    ]);
    let _cfg = crate::perm::ConfigGuard::set(&fx.config);
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));

    let listing = LocalSource.fetch().expect("local on");
    let ids: Vec<&str> = listing.models.iter().map(|m| m.id.as_str()).collect();

    assert!(
        !ids.iter().any(|id| id.contains("evil-custom")),
        "blocked listed: {ids:?}"
    );
    assert!(
        !ids.iter()
            .any(|id| id.contains("mtp") || id.contains("MTP")),
        "drafter listed: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("mmproj")),
        "mmproj listed: {ids:?}"
    );
    // Catalog chat file may appear once via on_disk; discovery must not add a
    // second starter row for the same file.
    let catalog_id = "gemma-4-e2b-it-abliterated-q4_k";
    let catalog_rows = listing.models.iter().filter(|m| m.id == catalog_id).count();
    assert!(catalog_rows <= 1, "catalog id duplicated: {ids:?}");
    assert!(
        !listing.models.iter().any(|m| {
            m.card.roles.iter().any(|r| r == "starter")
                && m.id.contains("huihui-gemma-4-e2b-it-qat")
        }),
        "catalog file also registered as starter: {ids:?}"
    );

    let _ = (
        &fx.lm,
        &fx.ollama_blob,
        &fx.folder,
        &fx.catalog,
        &fx.drafter,
        &fx.mmproj,
        &fx.blocked,
    );
}

#[test]
fn ac3_starter_caps_follow_size_table_and_are_provisional() {
    // Pure table: bigger bucket never scores lower (also covered in nyx-core).
    use nyx_core::local_setup::UseCase;
    use nyx_core::local_starter::{raw_skills, SizeBucket};
    let xs = raw_skills(SizeBucket::Xs);
    let xl = raw_skills(SizeBucket::Xl);
    assert!(xl.quality >= xs.quality);
    assert!(xl.chat >= xs.chat);
    assert!(xl.code >= xs.code);

    let card_s = local::starter_card(2_000, UseCase::GeneralChat);
    let card_l = local::starter_card(10_000, UseCase::GeneralChat);
    assert!(card_l.intelligence >= card_s.intelligence);
    assert!(card_s.probation);
    assert!(card_s.roles.iter().any(|r| r == "starter"));
    assert!(card_l.probation);
    assert_eq!(card_s.caps.search, None);

    // A coder the user added starts above a general model its size on code.
    let code_of = |name: &str| {
        local::discovered_model_meta(Path::new(name), None, 20_000 * 1_024 * 1_024)
            .and_then(|m| m.card.caps.code)
    };
    assert_eq!(code_of("StarCoder2-33B-Q4_K_M.gguf"), Some(70));
    assert_eq!(code_of("Devstral-Small-2-24B-custom.gguf"), Some(70));
    assert_eq!(code_of("Some-General-34B-Q4_K_M.gguf"), Some(58));
    assert_eq!(code_of("Qwen3-32B-Q4_K_M.gguf"), Some(58));

    let fx = Fixtures::build();
    let _env = EnvGuard::pin(&[
        ("HOME", &fx.home),
        ("USERPROFILE", &fx.home),
        ("GROKHUB_CONFIG", &fx.config),
        ("NYX_CONFIG", &fx.config),
    ]);
    let _cfg = crate::perm::ConfigGuard::set(&fx.config);
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    let listing = LocalSource.fetch().expect("local on");
    for m in listing
        .models
        .iter()
        .filter(|m| m.card.roles.iter().any(|r| r == "starter"))
    {
        assert!(m.card.probation, "{}", m.id);
        assert!(m.card.intelligence.is_some(), "{}", m.id);
        assert!(m.card.caps.chat.is_some(), "{}", m.id);
    }
}

#[test]
fn ac4_discovery_leaves_fixture_bytes_identical() {
    let fx = Fixtures::build();
    let before: Vec<_> = fx
        .bodies
        .iter()
        .map(|(p, b)| (p.clone(), b.clone(), digest(b)))
        .collect();

    let _env = EnvGuard::pin(&[
        ("HOME", &fx.home),
        ("USERPROFILE", &fx.home),
        ("GROKHUB_CONFIG", &fx.config),
        ("NYX_CONFIG", &fx.config),
    ]);
    let _cfg = crate::perm::ConfigGuard::set(&fx.config);
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    let _ = LocalSource.fetch().expect("local on");

    for (path, body, hash) in before {
        let now = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        assert_eq!(now, body, "bytes changed: {}", path.display());
        assert_eq!(digest(&now), hash, "hash changed: {}", path.display());
    }
}

#[test]
fn ac5_local_ai_off_lists_nothing() {
    let fx = Fixtures::build();
    let _env = EnvGuard::pin(&[
        ("HOME", &fx.home),
        ("USERPROFILE", &fx.home),
        ("GROKHUB_CONFIG", &fx.config),
        ("NYX_CONFIG", &fx.config),
    ]);
    let _cfg = crate::perm::ConfigGuard::set(&fx.config);
    // No ForceOn: Local AI stays off.
    assert!(!local::available());
    assert!(
        LocalSource.fetch().is_err(),
        "off must list nothing (err), as today"
    );
}

#[test]
fn a_general_model_a_coder_shares_its_family_with_is_not_a_coder() {
    for general in ["local:qwen3:4b", "local:qwen3:30b"] {
        assert!(!local::is_coding_local_id(general), "{general}");
    }
    for coder in [
        "local:qwen3-coder:30b",
        "local:qwen2.5-coder:14b",
        "local:devstral",
        "qwen3-coder-30b-a3b-instruct-q4_k_m",
    ] {
        assert!(local::is_coding_local_id(coder), "{coder}");
    }
}
