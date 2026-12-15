use std::io::Write;

use super::fake_server::FakeServer;
use super::tests::idle_child_sidecar;
use super::*;

/// The pinned model: a catalog chat model split in three shards.
fn split_model() -> &'static LocalModel {
    let m = nyx_core::local_setup::model_by_id("qwen3.8-flash-next-abliterated-iq4_xs")
        .expect("catalog row");
    assert_eq!(m.shards.len(), 3);
    m
}

/// A shard of exactly `bytes` that passes today's safety scan: one int8
/// tensor runs to the last byte. Sparse, so it takes no disk.
fn passing_shard(path: &Path, bytes: u64) {
    let mut h = Vec::new();
    h.extend(b"GGUF");
    h.extend(3u32.to_le_bytes());
    h.extend(1u64.to_le_bytes());
    h.extend(1u64.to_le_bytes());
    h.extend(20u64.to_le_bytes());
    h.extend(b"general.architecture");
    h.extend(8u32.to_le_bytes());
    h.extend(5u64.to_le_bytes());
    h.extend(b"llama");
    h.extend(1u64.to_le_bytes());
    h.extend(b"t");
    h.extend(1u32.to_le_bytes());
    let data_at = (h.len() as u64 + 8 + 4 + 8).next_multiple_of(32);
    h.extend((bytes - data_at).to_le_bytes());
    h.extend(24u32.to_le_bytes());
    h.extend(0u64.to_le_bytes());
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&h).unwrap();
    f.set_len(bytes).unwrap();
}

fn sized(path: &Path, bytes: u64) {
    std::fs::File::create(path).unwrap().set_len(bytes).unwrap();
}

/// A config folder with an engine, the model pinned in Settings, and its
/// shards 2 and 3 in the models folder.
fn pinned_dir(label: &str) -> (PathBuf, PathBuf) {
    let dir = crate::harness::test_dir(label);
    let models = dir.join("models");
    std::fs::create_dir_all(models.join("quarantine")).unwrap();
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin").join(llama_server_name()), b"stub").unwrap();
    let m = split_model();
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({ "preferredModel": m.id }).to_string(),
    )
    .unwrap();
    for s in &m.shards[1..] {
        sized(&models.join(s.file), s.bytes);
    }
    clear_paths_cache();
    (dir, models)
}

/// The runtime, the chat's offline line and Settings' chip all say the same.
fn assert_says(dir: &Path, problem: &str) {
    let name = split_model().name;
    assert_eq!(pin_state(dir).problem().as_deref(), Some(problem));
    assert_eq!(no_model_reason(dir), problem);
    assert_eq!(runtime(dir), Runtime::NoModel);
    assert_eq!(resolve_paths(dir), None, "no loose shard stands in");
    assert_eq!(
        preferred_label(dir),
        Some(format!("Pinned model not fully on disk: {name}"))
    );
    assert!(model_choices(dir).is_empty());
}

#[test]
fn a_missing_or_wrong_size_shard_is_named_and_everything_agrees() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, models) = pinned_dir("pin-missing-shard");
    let m = split_model();
    let name = m.name;
    assert_says(&dir, &format!("shard 1 of 3 of {name} is missing"));

    passing_shard(&models.join(m.shards[0].file), m.shards[0].bytes);
    sized(&models.join(m.shards[1].file), m.shards[1].bytes - 1);
    clear_paths_cache();
    assert_says(
        &dir,
        &format!(
            "shard 2 of 3 of {name} isn't the right size, so it's still downloading or damaged"
        ),
    );

    // A pin that names nothing on disk says so instead of "no model".
    for s in m.shards {
        let _ = std::fs::remove_file(models.join(s.file));
    }
    clear_paths_cache();
    assert_eq!(
        no_model_reason(&dir),
        format!("the pinned model {name} isn't on disk")
    );
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_quarantined_shard_that_fails_todays_scan_stays_there_and_is_named() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, models) = pinned_dir("pin-bad-quarantine");
    let m = split_model();
    let held = models.join("quarantine").join(m.shards[0].file);
    sized(&held, m.shards[0].bytes);
    assert_says(
        &dir,
        &format!("shard 1 of 3 of {} is in quarantine", m.name),
    );
    let pass = restore_quarantined(&dir);
    assert!(pass.back.is_empty());
    assert_eq!(pass.kept.len(), 1);
    assert_eq!(pass.kept[0].0, held);
    assert!(held.is_file(), "a file that fails today's scan stays put");
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pinned_split_model_comes_back_from_quarantine_loads_and_answers() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    stop_global();
    local_gov::reset_for_test();
    super::super::local_scale::clear_room();
    let (dir, models) = pinned_dir("pin-restore-answers");
    let m = split_model();
    passing_shard(
        &models.join("quarantine").join(m.shards[0].file),
        m.shards[0].bytes,
    );
    clear_refusals();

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

    // An offline turn asks for the model: the shard goes back and it loads.
    let busy = acquire(&dir).expect("the pinned model loads");
    let shard1 = models.join(m.shards[0].file);
    assert!(shard1.is_file(), "shard 1 is back beside the others");
    assert!(!models.join("quarantine").join(m.shards[0].file).exists());
    assert_eq!(loaded().expect("loaded").model, shard1);
    let rt = super::super::local_http::from_global_sidecar(busy).expect("runtime");
    let mut deltas = String::new();
    let reply = rt
        .chat_stream(
            &[super::super::local::ChatMessage {
                role: "user".into(),
                content: "hi".into(),
            }],
            &mut |d| deltas.push_str(d),
        )
        .expect("the model answers");
    assert_eq!(
        (reply.as_str(), deltas.as_str()),
        ("hello from local", "hello from local")
    );

    assert_eq!(pin_state(&dir), PinState::Ready(shard1.clone()));
    assert_eq!(preferred_label(&dir).as_deref(), Some(m.name));
    assert_eq!(resolve_preferred_file(&dir), Some(shard1));
    assert!(matches!(runtime(&dir), Runtime::Running | Runtime::Ready));

    drop(rt);
    stop_global();
    clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rescan_puts_back_every_quarantined_file_that_passes() {
    let _one = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::harness::test_dir("pin-rescan-restore");
    let models = dir.join("models");
    std::fs::create_dir_all(models.join("quarantine")).unwrap();
    let own_dir = dir.join("mine");
    std::fs::create_dir_all(&own_dir).unwrap();
    let own = own_dir.join("my-model.gguf");
    std::fs::write(
        dir.join("local_ai.json"),
        serde_json::json!({ "ownFiles": [own.to_string_lossy()] }).to_string(),
    )
    .unwrap();
    passing_shard(&models.join("quarantine").join("my-model.gguf"), 4_096);
    passing_shard(&models.join("quarantine").join("loose.gguf"), 4_096);
    sized(&models.join("quarantine").join("broken.gguf"), 4_096);

    let pass = restore_quarantined(&dir);
    let mut back = pass.back.clone();
    back.sort();
    let mut want = vec![own.clone(), models.join("loose.gguf")];
    want.sort();
    assert_eq!(back, want, "an added file goes back where it was added");
    assert_eq!(pass.kept.len(), 1);
    assert_eq!(
        pass.kept[0].0,
        models.join("quarantine").join("broken.gguf")
    );
    assert_eq!(
        restore_quarantined(&dir).kept,
        pass.kept,
        "same answer again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
