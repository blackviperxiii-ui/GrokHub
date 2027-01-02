use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;

use super::*;
use crate::local_setup::ModelKind;
use crate::model_download::{sha256_hex, Opened};

const OLD_BODY: &[u8] = b"old model bytes";
const NEW_BODY: &[u8] = b"new model bytes, a little longer";

fn tmp(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("grokhub-lifecycle-{label}-{}", crate::new_token()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn leak(s: impl Into<String>) -> &'static str {
    Box::leak(s.into().into_boxed_str())
}

fn row(id: &str, name: &str, file: &str, quant: &str, body: &[u8]) -> LocalModel {
    LocalModel {
        id: leak(id),
        name: leak(name),
        repo: "acme/models-GGUF",
        revision: None,
        uploader: None,
        file: leak(file),
        remote_file: None,
        sha256: leak(sha256_hex(body)),
        download_mb: 1,
        bytes: None,
        quant: leak(quant),
        license: "Apache-2.0",
        license_url: None,
        badges: &[],
        tier: "T1",
        route: "local:tiny",
        ctx_default: 4_096,
        run_mb: 1,
        needs_avx2: false,
        min_llama_build: None,
        optional: false,
        offered: true,
        is_drafter: false,
        kind: ModelKind::Chat,
        pairs_with: None,
        abliterated: None,
        refusal_score: None,
        drafter: None,
        vocab: None,
        projector: None,
        min_budget: Default::default(),
        tok_s: Default::default(),
        parts: &[],
        skills: Default::default(),
        profile: Default::default(),
        best_for: &[],
        avoid_for: &[],
        speed_tier: None,
        cost_efficiency: None,
        tool_reliability: None,
        why: None,
        uncensored: false,
        template_file: None,
        template_sha256: None,
        evidence: Default::default(),
        mem_mb: None,
        disk_mb: None,
        shards: &[],
        added_after: None,
        fit: false,
    }
}

fn old_row() -> LocalModel {
    row("old-q4", "Old Model", "old.bin", "Q4_K_M", OLD_BODY)
}

fn new_row() -> LocalModel {
    row("new-q5", "New Model", "new.bin", "Q5_K_M", NEW_BODY)
}

/// A fake Hugging Face and app: serves `served` by file name, lists `listed`
/// as the publisher's hashes, and answers the in-use questions it is told to.
struct Fake {
    rows: Vec<&'static LocalModel>,
    kept: Vec<(Folder, &'static str)>,
    served: Mutex<HashMap<String, Vec<u8>>>,
    opened: Mutex<Vec<String>>,
    in_use: Mutex<bool>,
    free_mb: Option<u64>,
    engine_build: Option<u32>,
}

impl Fake {
    fn new(rows: &[LocalModel]) -> Self {
        Self {
            rows: rows.iter().map(|r| &*Box::leak(Box::new(*r))).collect(),
            kept: Vec::new(),
            served: Mutex::new(HashMap::new()),
            opened: Mutex::new(Vec::new()),
            in_use: Mutex::new(false),
            free_mb: None,
            engine_build: None,
        }
    }

    fn serve(&self, file: &str, body: &[u8]) {
        self.served
            .lock()
            .unwrap()
            .insert(file.into(), body.to_vec());
    }

    fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }
}

impl Fetch for Fake {
    fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
        let file = url.rsplit('/').next().unwrap().to_string();
        self.opened.lock().unwrap().push(file.clone());
        let body = self
            .served
            .lock()
            .unwrap()
            .get(&file)
            .cloned()
            .ok_or_else(|| format!("404 {file}"))?;
        let total = body.len() as u64;
        Ok((
            Box::new(Cursor::new(body[offset as usize..].to_vec())),
            offset,
            Some(total),
        ))
    }

    fn sha256(&self, _repo: &str, file: &str) -> Result<String, String> {
        self.rows
            .iter()
            .find(|r| r.file == file)
            .map(|r| r.sha256.to_string())
            .ok_or_else(|| format!("no listing for {file}"))
    }
}

impl Env for Fake {
    fn fetch(&self) -> &dyn Fetch {
        self
    }
    fn lookup(&self, id: &str) -> Option<&'static LocalModel> {
        self.rows.iter().copied().find(|r| r.id == id)
    }
    fn keeps(&self, folder: Folder, file: &str) -> bool {
        self.kept.iter().any(|(f, n)| *f == folder && *n == file)
    }
    fn in_use(&self, _files: &[PathBuf]) -> bool {
        *self.in_use.lock().unwrap()
    }
    fn release(&self, _files: &[PathBuf]) -> bool {
        true
    }
    fn free_mb(&self, _dir: &Path) -> Option<u64> {
        self.free_mb
    }
    fn engine_build(&self) -> Option<u32> {
        self.engine_build
    }
    fn online(&self) -> bool {
        true
    }
}

fn dirs(cfg: &Path) -> Dirs {
    Dirs {
        models: vec![cfg.join("models")],
        drafters: cfg.join("models").join("drafters"),
    }
}

/// An old model installed the way the app records one.
fn install_old(cfg: &Path) -> PathBuf {
    let dir = cfg.join("models");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("old.bin"), OLD_BODY).unwrap();
    md::activate(&dir, &old_row()).unwrap();
    dir
}

#[test]
fn an_installed_model_is_replaced_by_the_new_one_and_the_old_files_go() {
    let cfg = tmp("replace");
    let dir = install_old(&cfg);
    record(&cfg, retire(&[old_row()], &[new_row()]));
    let env = Fake::new(&[new_row()]);
    env.serve("new.bin", NEW_BODY);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(
        notices,
        vec!["Updated Old Model to New Model and removed the old files.".to_string()]
    );
    assert_eq!(env.opened(), vec!["new.bin".to_string()]);
    assert_eq!(fs::read(dir.join("new.bin")).unwrap(), NEW_BODY);
    assert!(!dir.join("old.bin").exists());
    assert!(!dir.join(STAGING).exists());
    assert_eq!(
        md::installed(&dir),
        Some(md::Installed {
            id: "new-q5".into(),
            file: "new.bin".into(),
            sha256: sha256_hex(NEW_BODY),
            bytes: NEW_BODY.len() as u64,
        })
    );
    assert_eq!(pending(&cfg), Vec::new());
    assert_eq!(
        recent_notices(&cfg, 2_000, 10_000, 5),
        vec!["Updated Old Model to New Model and removed the old files.".to_string()]
    );
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_same_id_row_with_a_new_file_is_replaced_in_place_under_the_same_name() {
    let cfg = tmp("same-id");
    let dir = install_old(&cfg);
    let old = old_row();
    let mut newer = row("old-q4", "Old Model", "old.bin", "Q4_K_M", NEW_BODY);
    newer.revision = Some("abc123");
    record(&cfg, retire(&[old], &[newer]));
    let env = Fake::new(&[newer]);
    env.serve("old.bin", NEW_BODY);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(
        notices,
        vec!["Updated Old Model to its newer build and removed the old files.".to_string()]
    );
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), NEW_BODY);
    assert_eq!(
        md::installed(&dir).map(|r| r.sha256),
        Some(sha256_hex(NEW_BODY))
    );
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_model_that_was_never_installed_is_not_downloaded() {
    let cfg = tmp("not-installed");
    let dir = cfg.join("models");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("old.bin.part"), b"half").unwrap();
    record(&cfg, retire(&[old_row()], &[new_row()]));
    let env = Fake::new(&[new_row()]);
    env.serve("new.bin", NEW_BODY);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(notices, Vec::<String>::new());
    assert_eq!(env.opened(), Vec::<String>::new());
    assert!(!dir.join("new.bin").exists());
    assert!(!dir.join("old.bin.part").exists());
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_failed_download_keeps_the_old_model_working_and_is_tried_again() {
    let cfg = tmp("failed");
    let dir = install_old(&cfg);
    record(&cfg, retire(&[old_row()], &[new_row()]));
    let env = Fake::new(&[new_row()]);
    env.serve("new.bin", b"corrupted bytes of the same listing");

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(
        notices,
        vec![
            "Couldn't update Old Model to New Model: the download didn't match its checksum. \
             The current model still works."
                .to_string()
        ]
    );
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), OLD_BODY);
    assert!(!dir.join("new.bin").exists());
    assert_eq!(
        md::installed(&dir).map(|r| r.id),
        Some("old-q4".to_string())
    );
    let left = pending(&cfg);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, "old-q4");
    assert!(left[0].told);

    // The same failure isn't reported twice; a good download then succeeds.
    assert_eq!(run(&cfg, &dirs(&cfg), &env, 2_000), Vec::<String>::new());
    env.serve("new.bin", NEW_BODY);
    assert_eq!(
        run(&cfg, &dirs(&cfg), &env, 3_000),
        vec!["Updated Old Model to New Model and removed the old files.".to_string()]
    );
    assert!(!dir.join("old.bin").exists());
    assert_eq!(fs::read(dir.join("new.bin")).unwrap(), NEW_BODY);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn lightning_stock_replaces_the_retired_heretic_only_after_verified_download() {
    let cfg = tmp("lightning-replacement");
    let dir = cfg.join("models");
    fs::create_dir_all(&dir).unwrap();
    let live =
        crate::local_setup::model_by_id("nvidia-nemotron3.5-lightning-30b-a3b-q4_0").unwrap();
    // Old display name is shared with the new row, but identity and file
    // differ. Use tiny deterministic payloads instead of network weights.
    let old = LocalModel {
        repo: "mlasli/Nemotron-3.5-Lightning-30B-A3B-Heretic-Uncensored-Q4_K_M-GGUF",
        ..row(
            "nvidia-nemotron3.5-lightning-30b-a3b-heretic-q4_k_m",
            "NVIDIA Nemotron 3.5 Lightning 30B-A3B",
            "old.bin",
            "Q4_K_M",
            OLD_BODY,
        )
    };
    // Small, valid GGUF header so the real download scanner and hash
    // verification both run; no fabricated model weights or live service.
    let mut body = b"GGUF".to_vec();
    body.extend(3u32.to_le_bytes());
    body.extend(0u64.to_le_bytes());
    body.extend(1u64.to_le_bytes());
    body.extend(20u64.to_le_bytes());
    body.extend(b"general.architecture");
    body.extend(8u32.to_le_bytes());
    body.extend(14u64.to_le_bytes());
    body.extend(b"nemotron_h_moe");
    let new = LocalModel {
        sha256: leak(sha256_hex(&body)),
        download_mb: 1,
        ..*live
    };
    fs::write(dir.join(old.file), OLD_BODY).unwrap();
    md::activate(&dir, &old).unwrap();
    let retired = retire(&[old], &[new]);
    assert_eq!(retired[0].replaced_by.as_deref(), Some(new.id));
    record(&cfg, retired);
    let mut env = Fake::new(&[new]);
    env.serve(new.file, b"corrupt");
    env.engine_build = Some(13_559);
    assert!(run(&cfg, &dirs(&cfg), &env, 500).is_empty());
    assert!(env.opened().is_empty());
    assert_eq!(fs::read(dir.join(old.file)).unwrap(), OLD_BODY);
    assert_eq!(md::installed(&dir).unwrap().id, old.id);
    assert_eq!(pending(&cfg).len(), 1);
    env.engine_build = Some(13_560);
    assert!(!run(&cfg, &dirs(&cfg), &env, 1_000).is_empty());
    assert_eq!(fs::read(dir.join(old.file)).unwrap(), OLD_BODY);
    assert_eq!(md::installed(&dir).unwrap().id, old.id);
    assert!(!dir.join(new.file).exists());
    assert_eq!(pending(&cfg).len(), 1);
    env.serve(new.file, &body);
    assert!(!run(&cfg, &dirs(&cfg), &env, 2_000).is_empty());
    assert!(!dir.join(old.file).exists());
    assert_eq!(fs::read(dir.join(new.file)).unwrap(), body);
    assert_eq!(md::installed(&dir).unwrap().id, new.id);
    assert!(pending(&cfg).is_empty());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn too_little_disk_space_keeps_the_old_model_and_downloads_nothing() {
    let cfg = tmp("space");
    let dir = install_old(&cfg);
    record(&cfg, retire(&[old_row()], &[new_row()]));
    let mut env = Fake::new(&[new_row()]);
    env.free_mb = Some(0);
    env.serve("new.bin", NEW_BODY);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(notices.len(), 1);
    assert!(notices[0].starts_with("Couldn't update Old Model to New Model: it needs "));
    assert_eq!(env.opened(), Vec::<String>::new());
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), OLD_BODY);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_dropped_model_nothing_uses_is_removed_with_everything_it_left() {
    let cfg = tmp("orphan");
    let dir = install_old(&cfg);
    fs::write(dir.join("old.bin.part"), b"stale partial").unwrap();
    fs::create_dir_all(staging_dir(&dir, "old-q4")).unwrap();
    fs::write(staging_dir(&dir, "old-q4").join("old.bin.part"), b"x").unwrap();
    fs::write(dir.join("other.bin"), b"someone else's file").unwrap();
    fs::write(
        cfg.join("autotune.json"),
        r#"{"old.bin:15|gpu0":{"ngl":99},"other.bin:19|gpu0":{"ngl":10}}"#,
    )
    .unwrap();
    fs::create_dir_all(cfg.join("local")).unwrap();
    fs::write(
        cfg.join("local").join("install_offers.json"),
        r#"{"models":{"old-q4":1,"other":2}}"#,
    )
    .unwrap();
    record(&cfg, retire(&[old_row()], &[]));
    let env = Fake::new(&[]);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(
        notices,
        vec![
            "Removed Old Model: it is no longer in the catalog and nothing was using it."
                .to_string()
        ]
    );
    assert!(!dir.join("old.bin").exists());
    assert!(!dir.join("old.bin.part").exists());
    assert!(!staging_dir(&dir, "old-q4").exists());
    assert!(!dir.join(md::INSTALLED_FILE).exists());
    assert_eq!(
        fs::read(dir.join("other.bin")).unwrap(),
        b"someone else's file"
    );
    assert_eq!(
        fs::read_to_string(cfg.join("autotune.json"))
            .unwrap()
            .replace([' ', '\n'], ""),
        r#"{"other.bin:19|gpu0":{"ngl":10}}"#
    );
    assert_eq!(
        fs::read_to_string(cfg.join("local").join("install_offers.json"))
            .unwrap()
            .replace([' ', '\n'], ""),
        r#"{"models":{"other":2}}"#
    );
    assert_eq!(env.opened(), Vec::<String>::new());
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_dropped_model_in_use_is_left_alone_until_it_is_free() {
    let cfg = tmp("in-use");
    let dir = install_old(&cfg);
    record(&cfg, retire(&[old_row()], &[]));
    let env = Fake::new(&[]);
    *env.in_use.lock().unwrap() = true;

    assert_eq!(run(&cfg, &dirs(&cfg), &env, 1_000), Vec::<String>::new());
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), OLD_BODY);
    assert_eq!(
        md::installed(&dir).map(|r| r.id),
        Some("old-q4".to_string())
    );
    assert_eq!(pending(&cfg).len(), 1);

    *env.in_use.lock().unwrap() = false;
    assert_eq!(
        run(&cfg, &dirs(&cfg), &env, 2_000),
        vec![
            "Removed Old Model: it is no longer in the catalog and nothing was using it."
                .to_string()
        ]
    );
    assert!(!dir.join("old.bin").exists());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_model_the_user_added_themselves_is_never_touched() {
    let cfg = tmp("custom");
    let dir = install_old(&cfg);
    // A custom file that shares a catalog row's name, and one that never did.
    let mine = dir.join("old.bin");
    fs::write(dir.join("mine.bin"), b"my own model").unwrap();
    fs::write(
        cfg.join("local_ai.json"),
        format!(
            r#"{{"ownFiles":["{}"]}}"#,
            mine.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    record(&cfg, retire(&[old_row()], &[]));
    let env = Fake::new(&[]);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(notices, Vec::<String>::new());
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), OLD_BODY);
    assert_eq!(fs::read(dir.join("mine.bin")).unwrap(), b"my own model");
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_file_a_live_catalog_row_still_uses_is_not_removed() {
    let cfg = tmp("kept");
    let dir = install_old(&cfg);
    record(&cfg, retire(&[old_row()], &[]));
    let mut env = Fake::new(&[]);
    env.kept.push((Folder::Models, "old.bin"));

    assert_eq!(run(&cfg, &dirs(&cfg), &env, 1_000), Vec::<String>::new());
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), OLD_BODY);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn retire_lists_changed_rows_and_names_their_successors() {
    let old = old_row();
    let same = row("same", "Same", "same.bin", "Q4_K_M", b"same");
    let dropped = row("gone", "Gone", "gone.bin", "Q4_K_M", b"gone");
    let mut other_repo = dropped;
    other_repo.repo = "someone/else-GGUF";
    other_repo.id = "unrelated";
    other_repo.name = "Unrelated";
    other_repo.file = "unrelated.bin";
    let mut rev = same;
    rev.revision = Some("v2");

    let got = retire(&[old, same, dropped], &[new_row(), rev, other_repo]);

    let summary: Vec<(&str, Option<&str>)> = got
        .iter()
        .map(|r| (r.id.as_str(), r.replaced_by.as_deref()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("old-q4", Some("new-q5")),
            ("same", Some("same")),
            ("gone", Some("new-q5")),
        ]
    );
    assert_eq!(got[0].files, vec!["old.bin".to_string()]);
    assert_eq!(got[0].folder, Folder::Models);
}

#[test]
fn retire_ignores_unchanged_rows_and_marks_an_unmatched_drop_final() {
    let same = row("same", "Same", "same.bin", "Q4_K_M", b"same");
    assert_eq!(retire(&[same], &[same]), Vec::new());

    let mut gone = row("gone", "Gone", "gone.bin", "Q4_K_M", b"gone");
    gone.repo = "acme/only-GGUF";
    let got = retire(&[gone, same], &[same, new_row()]);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "gone");
    assert_eq!(got[0].replaced_by, None);
}

#[test]
fn recent_notices_come_newest_first_and_expire() {
    let cfg = tmp("notices");
    push_notices(&cfg, 1_000, &["first".to_string()]);
    push_notices(&cfg, 5_000, &["second".to_string(), "third".to_string()]);
    assert_eq!(
        recent_notices(&cfg, 6_000, 10_000, 5),
        vec![
            "third".to_string(),
            "second".to_string(),
            "first".to_string()
        ]
    );
    assert_eq!(
        recent_notices(&cfg, 6_000, 2_000, 5),
        vec!["third".to_string(), "second".to_string()]
    );
    assert_eq!(
        recent_notices(&cfg, 6_000, 10_000, 1),
        vec!["third".to_string()]
    );
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn multi_hop_chain_upgrades_directly_to_live_successor_without_stranding() {
    let cfg = tmp("multi-hop");
    let dir = install_old(&cfg);
    let mid = row("mid-q4", "Mid Model", "new.bin", "Q4_K_M", b"mid bytes");
    let final_m = row("final-q5", "Final Model", "new.bin", "Q5_K_M", NEW_BODY);

    // Simulate v1 -> v2 (old -> mid) followed by v2 -> v3 (mid -> final),
    // both recorded before `run` executes, and sharing `new.bin` across mid/final.
    record(&cfg, retire(&[old_row()], &[mid]));
    record(&cfg, retire(&[mid], &[final_m]));
    let env = Fake::new(&[final_m]);
    env.serve("new.bin", NEW_BODY);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);

    assert_eq!(
        notices,
        vec!["Updated Old Model to Final Model and removed the old files.".to_string()]
    );
    assert_eq!(fs::read(dir.join("new.bin")).unwrap(), NEW_BODY);
    assert!(!dir.join("old.bin").exists());
    assert_eq!(md::installed(&dir).map(|r| r.id), Some("final-q5".into()));
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn multi_hop_chain_written_unflattened_and_dropped_successor_do_not_strand() {
    // Case 1: Pre-existing unflattened A -> B -> C on disk resolves in `run`.
    let cfg = tmp("unflattened-chain");
    let dir = install_old(&cfg);
    let mid = row("mid-q4", "Mid Model", "mid.bin", "Q4_K_M", b"mid bytes");
    let final_m = row("final-q5", "Final Model", "final.bin", "Q5_K_M", NEW_BODY);
    let raw = vec![
        Retired::of(&old_row(), Some(mid.id)),
        Retired::of(&mid, Some(final_m.id)),
    ];
    write(&cfg.join(LEDGER_FILE), &raw);
    let env = Fake::new(&[final_m]);
    env.serve("final.bin", NEW_BODY);

    let notices = run(&cfg, &dirs(&cfg), &env, 1_000);
    assert_eq!(
        notices,
        vec!["Updated Old Model to Final Model and removed the old files.".to_string()]
    );
    assert_eq!(fs::read(dir.join("final.bin")).unwrap(), NEW_BODY);
    assert!(!dir.join("old.bin").exists());
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);

    // Case 2: A -> B followed by B -> None (dropped) cleans up A instead of stranding.
    let cfg2 = tmp("chain-to-drop");
    let dir2 = install_old(&cfg2);
    record(&cfg2, retire(&[old_row()], &[mid]));
    record(&cfg2, retire(&[mid], &[]));
    let env2 = Fake::new(&[]);

    let notices2 = run(&cfg2, &dirs(&cfg2), &env2, 1_000);
    assert_eq!(
        notices2,
        vec![
            "Removed Old Model: it is no longer in the catalog and nothing was using it."
                .to_string()
        ]
    );
    assert!(!dir2.join("old.bin").exists());
    assert_eq!(pending(&cfg2), Vec::new());
    let _ = fs::remove_dir_all(&cfg2);
}

#[test]
fn cascade_replacement_keeps_qwen_until_download_is_verified() {
    let cfg = tmp("cascade-upgrade");
    let dir = cfg.join("models");
    fs::create_dir_all(&dir).unwrap();
    let mut old = row(
        "qwen3-coder-30b-a3b-q4_k_m",
        "Qwen",
        "old.bin",
        "Q4_K_M",
        OLD_BODY,
    );
    old.repo = "ggml-org/Qwen3-Coder-30B-A3B-Instruct-GGUF";
    let live =
        crate::local_setup::model_by_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m").unwrap();
    let mut body = b"GGUF".to_vec();
    body.extend(3u32.to_le_bytes());
    body.extend(0u64.to_le_bytes());
    body.extend(1u64.to_le_bytes());
    body.extend(20u64.to_le_bytes());
    body.extend(b"general.architecture");
    body.extend(8u32.to_le_bytes());
    body.extend(14u64.to_le_bytes());
    body.extend(b"nemotron_h_moe");
    let new = LocalModel {
        sha256: leak(sha256_hex(&body)),
        download_mb: 1,
        ..*live
    };
    fs::write(dir.join(old.file), OLD_BODY).unwrap();
    md::activate(&dir, &old).unwrap();
    let retired = retire(&[old], &[new]);
    assert_eq!(retired[0].replaced_by.as_deref(), Some(new.id));
    record(&cfg, retired);
    let mut env = Fake::new(&[new]);
    env.serve(new.file, b"wrong model bytes");
    env.engine_build = Some(13_559);
    run(&cfg, &dirs(&cfg), &env, 500);
    assert!(env.opened().is_empty());
    assert_eq!(fs::read(dir.join(old.file)).unwrap(), OLD_BODY);
    env.engine_build = Some(13_560);
    run(&cfg, &dirs(&cfg), &env, 1_000);
    assert_eq!(fs::read(dir.join(old.file)).unwrap(), OLD_BODY);
    assert!(!pending(&cfg).is_empty());
    env.serve(new.file, &body);
    run(&cfg, &dirs(&cfg), &env, 2_000);
    assert_eq!(fs::read(dir.join(new.file)).unwrap(), body);
    assert!(!dir.join(old.file).exists());
    assert!(pending(&cfg).is_empty());
    let _ = fs::remove_dir_all(&cfg);
}

fn pin(cfg: &Path, id: &str) {
    let v = serde_json::json!({ "preferredModel": id, "autoSwitchTooSlow": true });
    fs::write(cfg.join("local_ai.json"), v.to_string()).unwrap();
}

fn settings(cfg: &Path) -> serde_json::Value {
    read(&cfg.join("local_ai.json"))
}

#[test]
fn a_pin_follows_the_replacement() {
    let cfg = tmp("pin-follows");
    install_old(&cfg);
    pin(&cfg, "old-q4");
    record(&cfg, retire(&[old_row()], &[new_row()]));
    let env = Fake::new(&[new_row()]);

    // A failed download leaves the pin where it was.
    run(&cfg, &dirs(&cfg), &env, 1_000);
    assert_eq!(settings(&cfg)["preferredModel"], "old-q4");

    env.serve("new.bin", NEW_BODY);
    run(&cfg, &dirs(&cfg), &env, 2_000);
    assert_eq!(
        settings(&cfg),
        serde_json::json!({ "preferredModel": "new-q5", "autoSwitchTooSlow": true })
    );
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_pin_by_path_follows_and_another_pin_stays() {
    let cfg = tmp("pin-path");
    let dir = install_old(&cfg);
    let env = Fake::new(&[new_row()]);
    env.serve("new.bin", NEW_BODY);
    pin(&cfg, &dir.join("old.bin").to_string_lossy());
    record(&cfg, retire(&[old_row()], &[new_row()]));
    run(&cfg, &dirs(&cfg), &env, 1_000);
    assert_eq!(settings(&cfg)["preferredModel"], "new-q5");

    install_old(&cfg);
    pin(&cfg, "other-q4");
    record(&cfg, retire(&[old_row()], &[new_row()]));
    run(&cfg, &dirs(&cfg), &env, 2_000);
    assert_eq!(settings(&cfg)["preferredModel"], "other-q4");
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_pinned_model_dropped_for_good_stays_until_unpinned() {
    let cfg = tmp("pin-dropped");
    let dir = install_old(&cfg);
    pin(&cfg, "old-q4");
    record(&cfg, retire(&[old_row()], &[]));
    let env = Fake::new(&[]);

    assert_eq!(run(&cfg, &dirs(&cfg), &env, 1_000), Vec::<String>::new());
    assert_eq!(fs::read(dir.join("old.bin")).unwrap(), OLD_BODY);
    assert_eq!(pending(&cfg).len(), 1);

    pin(&cfg, "");
    assert_eq!(
        run(&cfg, &dirs(&cfg), &env, 2_000),
        vec!["Removed Old Model: it is no longer in the catalog and nothing was using it."]
    );
    assert!(!dir.join("old.bin").exists());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn a_newer_catalog_at_start_lists_what_changed() {
    let cfg = tmp("seen");
    let dir = install_old(&cfg);
    note_catalog(&cfg, 5, &[old_row()]);
    assert_eq!(pending(&cfg), Vec::new());

    note_catalog(&cfg, 6, &[new_row()]);
    assert_eq!(
        pending(&cfg),
        vec![Retired {
            id: "old-q4".into(),
            name: "Old Model".into(),
            folder: Folder::Models,
            files: vec!["old.bin".into()],
            replaced_by: Some("new-q5".into()),
            told: false,
        }]
    );
    let env = Fake::new(&[new_row()]);
    env.serve("new.bin", NEW_BODY);
    run(&cfg, &dirs(&cfg), &env, 1_000);
    assert_eq!(fs::read(dir.join("new.bin")).unwrap(), NEW_BODY);

    // The same catalog again, and an older one, list nothing.
    note_catalog(&cfg, 6, &[new_row()]);
    note_catalog(&cfg, 5, &[old_row()]);
    assert_eq!(pending(&cfg), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn starting_the_app_compares_with_the_catalog_seen_before() {
    let cfg = tmp("tidy-seen");
    note_catalog(&cfg, 0, &[old_row()]);
    crate::catalog_update::tidy(&cfg, "stable");
    let listed = pending(&cfg);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "old-q4");
    assert_eq!(listed[0].replaced_by, None);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn only_a_changed_saved_catalog_waits_for_a_restart() {
    assert!(!differs(&[old_row()], &[old_row()]));
    let newer = row("old-q4", "Old Model", "old-2.bin", "Q4_K_M", NEW_BODY);
    assert!(differs(&[old_row()], &[newer]));
    assert!(differs(&[old_row()], &[old_row(), new_row()]));
}

#[test]
fn a_waiting_replacement_stands_in_with_its_old_file() {
    let cfg = tmp("stand-in");
    let dir = install_old(&cfg);
    let newer = row("old-q4", "Old Model", "old-2.bin", "Q4_K_M", NEW_BODY);
    record(&cfg, retire(&[old_row()], &[newer]));
    let found = stand_ins(&cfg, std::slice::from_ref(&dir));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.id, "old-q4");
    assert_eq!(found[0].1, dir.join("old.bin"));
    fs::remove_file(dir.join("old.bin")).unwrap();
    assert_eq!(stand_ins(&cfg, &[dir]), Vec::new());
    let _ = fs::remove_dir_all(&cfg);
}
