use super::*;

fn gpu(name: &str, vram_mb: u64) -> Gpu {
    Gpu {
        vendor: lp::GpuVendor::Nvidia,
        name: name.into(),
        vram_mb,
        free_vram_mb: None,
        integrated: false,
        unified: false,
        driver: String::new(),
        device_id: None,
        gfx: None,
    }
}

fn machine(gpus: Vec<Gpu>, ram_mb: u64) -> Machine {
    Machine {
        reader: if gpus.is_empty() {
            GpuReader::None
        } else {
            GpuReader::NvidiaSmi
        },
        gpus,
        unified: false,
        ram_mb: Some(ram_mb),
        free_disk_mb: Some(500_000),
        simd: CpuSimd::Avx2,
        llama_build: Some(11_602),
        disk_kind: lp::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

fn apple(ram_mb: u64) -> Machine {
    Machine {
        unified: true,
        simd: CpuSimd::Neon,
        ..machine(Vec::new(), ram_mb)
    }
}

/// (name, bucket) in page order, the pre-selected id, and the reason of one model.
fn page(m: &Machine) -> (Vec<(String, &'static str)>, String, Picker) {
    let p = m.profile();
    let picker = picker(&p, &BenchCache::new(), &[], &LocalAiConfig::default());
    // The default rows; the optional makers have their own test.
    let order = picker
        .models
        .iter()
        .filter(|r| !r.optional)
        .map(|r| (r.name.clone(), r.bucket))
        .collect();
    (order, picker.selected.clone(), picker)
}

fn why(picker: &Picker, name: &str) -> String {
    picker
        .models
        .iter()
        .find(|r| r.name == name)
        .map(|r| r.reason.clone())
        .unwrap_or_default()
}

fn named<'a>(order: &'a [(String, &'static str)]) -> Vec<(&'a str, &'static str)> {
    order.iter().map(|(n, b)| (n.as_str(), *b)).collect()
}

#[test]
fn a_t1_laptop_preselects_e2b_and_hides_what_cant_run() {
    let (order, selected, picker) = page(&machine(Vec::new(), 8_192));
    assert_eq!(
        named(&order),
        [
            ("Gemma 4 E2B", "ok"),
            ("Gemma 4 E4B", "slow"),
            ("Gemma 4 26B-A4B", "wontFit"),
        ]
    );
    assert_eq!(selected, "gemma-4-e2b-it-abliterated-q4_k");
    assert_eq!(
        why(&picker, "Gemma 4 E4B"),
        "Needs 6 GB of spare RAM; this PC has 4 GB, so it may be slow."
    );
    assert_eq!(
        why(&picker, "Gemma 4 26B-A4B"),
        "Needs 17 GB of memory; this PC has 6 GB."
    );
    let e2b = picker
        .models
        .iter()
        .find(|r| r.id == "gemma-4-e2b-it-abliterated-q4_k")
        .expect("the E2B row is listed");
    assert_eq!(
        (e2b.size.as_str(), e2b.quant.as_str(), e2b.tok_s.as_str()),
        ("3.2 GB", "Q4_K", "about 7 tok/s")
    );
}

#[test]
fn an_8_gb_gpu_preselects_e4b() {
    let (order, selected, picker) = page(&machine(vec![gpu("RTX 4060", 8_192)], 16_384));
    assert_eq!(
        named(&order),
        [
            ("Gemma 4 E4B", "fast"),
            ("Gemma 4 E2B", "fast"),
            ("Gemma 4 26B-A4B", "slow"),
        ]
    );
    assert_eq!(selected, "gemma-4-e4b-it-abliterated-q4_k");
    assert_eq!(
        why(&picker, "Gemma 4 26B-A4B"),
        "Needs 15 GB of GPU memory; this PC has 8 GB, so part of it runs on the CPU and it may be slow."
    );
}

#[test]
fn a_16_gb_gpu_preselects_the_e4b() {
    let (order, selected, picker) = page(&machine(vec![gpu("RX 9070 XT", 16_304)], 59_392));
    assert_eq!(
        named(&order),
        [
            ("Gemma 4 26B-A4B", "fast"),
            ("Gemma 4 E4B", "fast"),
            ("Gemma 4 E2B", "fast"),
        ]
    );
    assert_eq!(selected, "gemma-4-e4b-it-abliterated-q4_k");
    assert_eq!(
        why(&picker, "Gemma 4 26B-A4B"),
        "Fits in 15.9 GB of GPU memory, about 60 tok/s."
    );
}

#[test]
fn a_24_gb_gpu_recommends_every_model_and_preselects_the_fast_e4b() {
    let (order, selected, picker) = page(&machine(vec![gpu("RTX 4090", 24_576)], 65_536));
    assert!(order.iter().all(|(_, b)| *b == "fast"), "{order:?}");
    assert_eq!(selected, "gemma-4-e4b-it-abliterated-q4_k");
    assert_eq!(
        named(&order),
        [
            ("Gemma 4 26B-A4B", "fast"),
            ("Gemma 4 E4B", "fast"),
            ("Gemma 4 E2B", "fast"),
        ]
    );
    assert!(
        order.len() < picker.models.len(),
        "the optional makers show too"
    );
    assert_eq!(
        why(&picker, "Gemma 4 26B-A4B"),
        "Fits in 24 GB of GPU memory, about 60 tok/s."
    );
}

#[test]
fn an_apple_16_gb_mac_preselects_e4b_on_unified_memory() {
    let m = apple(16_384);
    let (order, selected, picker) = page(&m);
    assert_eq!(
        named(&order),
        [
            ("Gemma 4 E4B", "fast"),
            ("Gemma 4 E2B", "fast"),
            ("Gemma 4 26B-A4B", "wontFit"),
        ]
    );
    assert_eq!(selected, "gemma-4-e4b-it-abliterated-q4_k");
    assert_eq!(
        why(&picker, "Gemma 4 26B-A4B"),
        "Needs 17 GB of memory; this PC has 14 GB."
    );
    let s = status(
        &m.profile(),
        &picker,
        &BenchCache::new(),
        true,
        true,
        Level::Normal,
        "normal use",
    );
    assert_eq!(
        s,
        Status {
            tier: "T2".into(),
            model: "Gemma 4 E4B".into(),
            state: "Normal".into(),
            reason: "normal use".into(),
            tok_s: "about 30 tok/s".into(),
            memory: "11.2 GB of unified memory".into(),
        }
    );
    assert_eq!(tray_label(&s), "Local AI: Normal");
}

#[test]
fn status_names_the_model_picked_for_this_pc_and_says_when_nothing_is_set_up() {
    let m = machine(vec![gpu("RTX 4090", 24_576)], 65_536);
    let p = m.profile();
    let picker = picker(&p, &BenchCache::new(), &[], &LocalAiConfig::default());
    assert_eq!(picker.selected, "gemma-4-e4b-it-abliterated-q4_k");
    let s = status(
        &p,
        &picker,
        &BenchCache::new(),
        true,
        false,
        Level::Normal,
        "x",
    );
    assert_eq!(
        (s.model.as_str(), s.state.as_str(), s.reason.as_str()),
        (
            "Gemma 4 E4B",
            "Not set up",
            "No local engine or model is installed yet."
        )
    );
    let paused = status(
        &p,
        &picker,
        &BenchCache::new(),
        true,
        true,
        Level::Unload,
        "a game is running",
    );
    assert_eq!(tray_label(&paused), "Local AI: Paused");
    for set_up in [true, false] {
        let off = status(
            &p,
            &picker,
            &BenchCache::new(),
            false,
            set_up,
            Level::Normal,
            "normal use",
        );
        assert_eq!(
            (off.state.as_str(), off.reason.as_str()),
            ("Off", "Use Local AI on this computer is off.")
        );
        assert_eq!(tray_label(&off), "Local AI: Off");
    }
}

#[test]
fn values_are_clamped_and_idle_unload_follows_never_unload() {
    let wild = LocalAiConfig {
        own_files: vec![" /m/a.gguf ".into(), "/m/a.gguf".into(), "".into()],
        manual: Manual {
            ngl: Some(5_000),
            ctx: Some(100),
            threads: Some(64),
            kv: "q4".into(),
            idle_minutes: 0,
            never_unload: true,
            allow_apps: vec![" vlc.exe ".into(), "VLC.exe".into(), "".into()],
            deny_apps: vec!["blender".into()],
            threads_batch: None,
            n_cpu_moe: None,
            split_gpus: false,
            numa: "Distribute".into(),
        },
        ..LocalAiConfig::default()
    }
    .clamped(16);
    let m = &wild.manual;
    assert_eq!(m.kv.as_str(), "q4");
    assert_eq!(
        (m.ngl, m.ctx, m.threads),
        (Some(999), Some(2_048), Some(16))
    );
    assert_eq!(m.idle_minutes, 1);
    assert_eq!(wild.idle_unload_secs(), u64::MAX);
    assert_eq!(m.allow_apps, ["vlc.exe"]);
    assert_eq!(
        wild.overrides(),
        local_autoconfig::Overrides {
            ngl: Some(999),
            ctx: Some(2_048),
            threads: Some(16),
            kv: Some(local_autoconfig::KvType::Q4),
            threads_batch: None,
            n_cpu_moe: None,
            one_gpu: true,
            numa: Some(nyx_agent::route::local_load::Numa::Distribute),
        }
    );
    assert_eq!(wild.own_files, ["/m/a.gguf"]);
}

#[test]
fn saving_applies_idle_minutes_and_never_unload() {
    let dir = std::env::temp_dir().join(format!("grokhub-local-ai-idle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut config = LocalAiConfig {
        manual: Manual {
            idle_minutes: 3,
            ..Manual::default()
        },
        ..LocalAiConfig::default()
    };
    save(&dir, &config).unwrap();
    assert_eq!(local_perf::current_defaults().idle_unload_secs, 180);
    assert_eq!(config.idle_unload_secs(), 180);

    config.manual.never_unload = true;
    save(&dir, &config).unwrap();
    assert_eq!(local_perf::current_defaults().idle_unload_secs, u64::MAX);
    assert_eq!(config.idle_unload_secs(), u64::MAX);

    local_perf::set_idle_unload_secs(None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn saving_writes_the_added_files_and_the_governors_rules() {
    let dir = std::env::temp_dir().join(format!("grokhub-local-ai-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(load(&dir), LocalAiConfig::default());
    let config = LocalAiConfig {
        pause_for_games: false,
        use_idle_time: false,
        throttle_on_battery: false,
        own_files: vec!["/models/x.gguf".into()],
        manual: Manual {
            deny_apps: vec!["blender".into()],
            ..Manual::default()
        },
        ..LocalAiConfig::default()
    };
    save(&dir, &config).unwrap();
    assert_eq!(load(&dir), config);
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(FILE)).unwrap()).unwrap();
    assert_eq!(raw["ownFiles"], serde_json::json!(["/models/x.gguf"]));
    assert_eq!(raw.get("mode"), None);
    assert_eq!(raw.get("localModel"), None);
    let rules = Rules::from_json(
        &std::fs::read_to_string(dir.join("local").join("governor.json")).unwrap(),
    );
    assert_eq!(
        rules,
        Rules {
            allow: Vec::new(),
            deny: vec!["blender".into()],
            throttle_on_battery: false,
            pause_for_games: false,
            unload_for_games: true,
            use_idle_time: false,
        }
    );
    std::fs::write(dir.join(FILE), "{broken").unwrap();
    assert_eq!(load(&dir), LocalAiConfig::default());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_third_party_or_abliterated_file_needs_the_notice_once() {
    let seen = vec!["/m/Llama-3-8B-abliterated.Q4_K_M.gguf".to_string()];
    // The catalog's own abliterated builds carry the badge and ask once too.
    let catalog_path = "/m/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
    let catalog = file_row(
        Path::new(catalog_path),
        5 * 1_024 * 1_024 * 1_024,
        "Nyx Agent models",
        &[],
    );
    assert_eq!(
        (
            catalog.third_party,
            catalog.abliterated,
            catalog.needs_notice
        ),
        (false, true, true)
    );
    assert_eq!(catalog.size, "5 GB");
    let catalog_read = file_row(
        Path::new(catalog_path),
        0,
        "GrokHub models",
        &[catalog_path.to_string()],
    );
    assert_eq!(
        (catalog_read.abliterated, catalog_read.needs_notice),
        (true, false)
    );
    // A stock Gemma 4 file from the older catalog is a third-party file now.
    let stock = file_row(
        Path::new("/m/gemma-4-E4B-it-Q4_K_M.gguf"),
        0,
        "LM Studio",
        &[],
    );
    assert_eq!(
        (stock.third_party, stock.abliterated, stock.needs_notice),
        (true, false, true)
    );
    let other = file_row(Path::new("/m/qwen3-8b-q4.gguf"), 0, "Ollama", &[]);
    assert_eq!(
        (other.third_party, other.abliterated, other.needs_notice),
        (true, false, true)
    );
    let ablit = file_row(
        Path::new("/m/Llama-3-8B-abliterated.Q4_K_M.gguf"),
        0,
        "Model file",
        &[],
    );
    assert_eq!((ablit.abliterated, ablit.needs_notice), (true, true));
    let read = file_row(
        Path::new("/m/Llama-3-8B-abliterated.Q4_K_M.gguf"),
        0,
        "Model file",
        &seen,
    );
    assert!(!read.needs_notice);
}

#[test]
fn files_on_this_pc_are_listed_but_never_preselected() {
    let m = machine(Vec::new(), 8_192);
    let found = [FoundModel {
        name: "uncensored-7b.gguf".into(),
        path: PathBuf::from("/m/uncensored-7b.gguf"),
        bytes: 0,
        source: Source::Ollama,
        sha256: None,
        blocked: None,
        vision: false,
    }];
    let picker = picker(
        &m.profile(),
        &BenchCache::new(),
        &found,
        &LocalAiConfig::default(),
    );
    assert_eq!(picker.selected, "gemma-4-e2b-it-abliterated-q4_k");
    assert_eq!(picker.on_this_pc.len(), 1);
    let f = &picker.on_this_pc[0];
    assert_eq!(
        (f.name.as_str(), f.source, f.abliterated, f.needs_notice),
        ("uncensored-7b.gguf", "Ollama", true, true)
    );
}

#[test]
fn a_model_file_must_be_a_gguf_that_exists() {
    assert_eq!(
        model_file("/m/notes.txt", &[]),
        Err("Pick a .gguf model file.".into())
    );
    let missing = std::env::temp_dir().join("grokhub-no-such-model.gguf");
    assert_eq!(
        model_file(&missing.display().to_string(), &[]),
        Err(format!("{} isn't there.", missing.display()))
    );
    let dir = std::env::temp_dir().join(format!("grokhub-model-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Mistral-abliterated.Q4_K_M.gguf");
    let mut gguf = Vec::new();
    gguf.extend_from_slice(b"GGUF");
    gguf.extend_from_slice(&3u32.to_le_bytes());
    gguf.extend_from_slice(&0u64.to_le_bytes());
    gguf.extend_from_slice(&1u64.to_le_bytes());
    gguf.extend_from_slice(&("general.architecture".len() as u64).to_le_bytes());
    gguf.extend_from_slice(b"general.architecture");
    gguf.extend_from_slice(&8u32.to_le_bytes());
    gguf.extend_from_slice(&("llama".len() as u64).to_le_bytes());
    gguf.extend_from_slice(b"llama");
    std::fs::write(&file, &gguf).unwrap();
    let row = model_file(&format!(" {} ", file.display()), &[]).unwrap();
    assert_eq!(
        (row.source, row.third_party, row.needs_notice, row.blocked),
        ("Model file", true, true, None)
    );
    let mut hostile = gguf;
    // Header ends at 69 bytes (mod 32 = 5); alignment padding allows 27.
    hostile.extend_from_slice(&[0xCC; 28]);
    let bad = dir.join("Hostile.gguf");
    std::fs::write(&bad, &hostile).unwrap();
    assert_eq!(
        model_file(&bad.display().to_string(), &[]),
        Err("Blocked: 28 bytes sit after the last tensor.".into())
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn limited_detection_is_named() {
    let none = |_: &str| None;
    assert_eq!(
        limits(
            &machine(vec![gpu("RTX 4090", 24_576)], 65_536),
            "linux",
            &none
        ),
        Vec::<String>::new()
    );
    let blind = Machine {
        reader: GpuReader::Vulkan,
        gpus: vec![gpu("NVIDIA GeForce RTX 4060", 0)],
        ram_mb: None,
        free_disk_mb: None,
        ..machine(Vec::new(), 0)
    };
    assert_eq!(
        limits(&blind, "windows", &none),
        [
            "Vulkan found NVIDIA GeForce RTX 4060 but can't read its memory, so models are sized for RAM.",
            "RAM couldn't be read, so every model is sized as if there were none.",
            "Free disk space couldn't be read, so models aren't checked against it.",
        ]
    );
    let wayland = |k: &str| (k == "XDG_SESSION_TYPE").then(|| "wayland".to_string());
    assert_eq!(
        limits(&machine(Vec::new(), 8_192), "linux", &wayland),
        [
            "No GPU reader found (nvidia-smi, the OS display list, or vulkaninfo), so models are sized for RAM.",
            "On Wayland Nyx Agent can't see which app is fullscreen, so Pause while gaming only sees games it can detect.",
        ]
    );
    let hypr = |k: &str| match k {
        "XDG_SESSION_TYPE" => Some("wayland".to_string()),
        "HYPRLAND_INSTANCE_SIGNATURE" => Some("abc".to_string()),
        _ => None,
    };
    assert_eq!(limits(&apple(16_384), "macos", &none), Vec::<String>::new());
    assert_eq!(
        limits(
            &machine(vec![gpu("RTX 4090", 24_576)], 65_536),
            "linux",
            &hypr
        ),
        Vec::<String>::new()
    );
}

#[test]
fn saving_keeps_the_cabins_unload_choice() {
    let dir = std::env::temp_dir().join(format!("grokhub-local-ai-unload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let gov = dir.join("local").join("governor.json");
    std::fs::create_dir_all(gov.parent().unwrap()).unwrap();
    std::fs::write(&gov, r#"{"unloadForGames": false}"#).unwrap();
    save(&dir, &LocalAiConfig::default()).unwrap();
    let rules = Rules::from_json(&std::fs::read_to_string(&gov).unwrap());
    assert!(!rules.unload_for_games);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_settings_file_from_before_the_draft_choice_went_away_still_loads() {
    // Old Device / draft / caps keys are ignored; idle still loads.
    let old = r#"{"backend":"cuda","draft":"on","idleMinutes":5,"caps":{"rampUp":90}}"#;
    let m: Manual = serde_json::from_str(old).unwrap();
    assert_eq!(m.idle_minutes, 5);
    assert!(!m.never_unload);
}

#[test]
fn the_running_rows_offer_keep_loaded_and_say_when_nothing_runs() {
    let dir = std::env::temp_dir().join(format!("gh-shell-running-{}", std::process::id()));
    let r = running(&dir, true);
    assert!(r.lines[0].starts_with("Running now: "), "{:?}", r.lines);
    assert_eq!(r.kept_loaded, local_sidecar::keep_loaded());
}

#[test]
fn the_running_rows_say_nothing_loads_while_local_ai_is_off() {
    let dir = std::env::temp_dir().join(format!("gh-shell-running-off-{}", std::process::id()));
    assert_eq!(
        running(&dir, false).lines,
        vec!["Running now: nothing. Local AI is off, so no model loads.".to_string()]
    );
    assert_ne!(running(&dir, true).lines, running(&dir, false).lines);
}

#[test]
fn optional_makers_follow_the_defaults_and_are_never_preselected() {
    let expected_optional = ls::local_models()
        .iter()
        .filter(|m| m.is_chat() && m.optional)
        .count();
    assert!(expected_optional > 0);
    for m in [
        machine(Vec::new(), 8_192),
        machine(vec![gpu("RTX 4090", 24_576)], 65_536),
        apple(16_384),
    ] {
        let (_, selected, picker) = page(&m);
        assert_eq!(
            picker.models.iter().filter(|r| r.optional).count(),
            expected_optional
        );
        assert!(!picker.models.iter().any(|r| r.optional && r.preselected));
        assert!(!ls::model_by_id(&selected).is_some_and(|x| x.optional));
        // Within a bucket, no optional row sits above a default one.
        for w in picker.models.windows(2) {
            if w[0].bucket == w[1].bucket {
                assert!(
                    !(w[0].optional && !w[1].optional),
                    "{} before {}",
                    w[0].name,
                    w[1].name
                );
            }
        }
    }
}

#[test]
fn the_speed_test_waits_while_local_ai_is_switched_off() {
    let d = std::env::temp_dir().join(format!(
        "grokhub-shell-speed-off-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("app.json"), r#"{"localModel":false}"#).unwrap();
    nyx_agent::route::host::sync(&d);
    assert_eq!(
        speed_test(&d),
        Err("Turn on Use Local AI on this computer first, then run the speed test.".to_string())
    );
    assert!(
        !nyx_agent::route::local::switched_on(),
        "the router's local route stays off"
    );
    std::fs::write(d.join("app.json"), "{}").unwrap();
    assert_eq!(
        speed_test(&d),
        Err("Set up a local engine and model first, then run the speed test.".to_string())
    );
}

#[test]
fn an_old_manual_pick_becomes_an_added_file_and_old_auto_drops_its_tuning() {
    let dir = std::env::temp_dir().join(format!("grokhub-local-ai-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let manual = r#"{"mode":"manual","localModel":{"selected":"/models/mine.gguf"},
        "manual":{"ngl":20,"ctx":8192,"kv":"q8","denyApps":["blender"]}}"#;
    std::fs::write(dir.join(FILE), manual).unwrap();
    let c = load(&dir);
    assert_eq!(c.own_files, ["/models/mine.gguf"]);
    assert_eq!(
        (c.manual.ngl, c.manual.ctx, c.manual.kv.as_str()),
        (Some(20), Some(8_192), "q8")
    );
    assert_eq!(c.manual.deny_apps, ["blender"]);
    // Auto never applied the tuning, so it must not start applying now; a
    // catalog id is no file and is dropped.
    let auto = r#"{"mode":"auto","localModel":{"selected":"gemma-4-e4b-it-abliterated-q4_k"},
        "manual":{"ngl":20,"ctx":8192,"kv":"q8","denyApps":["blender"]}}"#;
    std::fs::write(dir.join(FILE), auto).unwrap();
    let c = load(&dir);
    assert_eq!(c.own_files, Vec::<String>::new());
    assert_eq!(
        (
            c.manual.ngl,
            c.manual.ctx,
            c.manual.threads,
            c.manual.kv.as_str()
        ),
        (None, None, None, "auto")
    );
    assert_eq!(c.manual.deny_apps, ["blender"]);
    assert_eq!(c.overrides(), local_autoconfig::Overrides::default());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn saving_the_local_ai_page_keeps_a_file_the_library_just_added_to_auto() {
    let dir = std::env::temp_dir().join(format!("grokhub-local-ai-merge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mine = "/models/mine.gguf".to_string();
    let pulled = "/models/library/qwen3-8b-q4_k_m.gguf".to_string();
    save(
        &dir,
        &LocalAiConfig {
            own_files: vec![mine.clone()],
            ..LocalAiConfig::default()
        },
    )
    .unwrap();
    // The page opens and reads one added file.
    let page = view_isolated(&dir).config;
    assert_eq!(page.own_files, std::slice::from_ref(&mine));
    // While it is open, a library download adds its file to Auto.
    let mut now = load(&dir);
    now.own_files.push(pulled.clone());
    save(&dir, &now).unwrap();
    // The page saves an unrelated switch with the list it read.
    let saved = save_view_isolated(
        &dir,
        LocalAiConfig {
            pause_for_games: false,
            ..page
        },
    )
    .unwrap();
    assert_eq!(load(&dir).own_files, [mine.clone(), pulled.clone()]);
    assert_eq!(saved.config.own_files, [mine.clone(), pulled.clone()]);
    assert!(!load(&dir).pause_for_games);
    // A file the page showed and the user removed stays removed.
    let after = save_view_isolated(
        &dir,
        LocalAiConfig {
            own_files: vec![pulled.clone()],
            ..saved.config
        },
    )
    .unwrap();
    assert_eq!(after.config.own_files, [pulled]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn concurrent_saves_stay_consistent_and_preserve_case_distinct_notices() {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-local-ai-concurrent-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let clamped = LocalAiConfig {
        notice_seen: vec![
            " /Models/A.gguf ".into(),
            "/models/a.gguf".into(),
            "/models/a.gguf".into(),
        ],
        ..LocalAiConfig::default()
    }
    .clamped(8);
    assert_eq!(clamped.notice_seen, ["/Models/A.gguf", "/models/a.gguf"]);

    std::thread::scope(|s| {
        for i in 0..8u32 {
            let d = dir.clone();
            s.spawn(move || {
                for j in 0..10u32 {
                    let cfg = LocalAiConfig {
                        pause_for_games: (i + j).is_multiple_of(2),
                        own_files: vec![format!("/models/m-{i}-{j}.gguf")],
                        ..LocalAiConfig::default()
                    };
                    save(&d, &cfg).expect("concurrent save");
                }
            });
        }
    });

    let loaded = load(&dir);
    let rules = Rules::from_json(
        &std::fs::read_to_string(dir.join("local").join("governor.json")).unwrap(),
    );
    assert_eq!(loaded.pause_for_games, rules.pause_for_games);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn auto_switch_too_slow_defaults_off_and_applies_to_sidecar() {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-local-ai-auto-switch-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let defaults = load(&dir);
    assert!(!defaults.auto_switch_too_slow);
    apply(&defaults);
    assert!(!local_sidecar::auto_switch_too_slow());

    let enabled = LocalAiConfig {
        auto_switch_too_slow: true,
        ..LocalAiConfig::default()
    };
    save(&dir, &enabled).unwrap();
    assert!(load(&dir).auto_switch_too_slow);
    apply(&enabled);
    assert!(local_sidecar::auto_switch_too_slow());

    apply(&LocalAiConfig::default());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn preferred_model_persists_empty_is_auto_and_failed_load_keeps_the_choice() {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-local-ai-preferred-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    assert_eq!(load(&dir).preferred_model, "");
    assert!(!local_sidecar::preferred_set(&dir));

    save(
        &dir,
        &LocalAiConfig {
            preferred_model: "gemma-4-e4b-it-abliterated-q4_k".into(),
            ..LocalAiConfig::default()
        },
    )
    .unwrap();
    assert_eq!(
        load(&dir).preferred_model,
        "gemma-4-e4b-it-abliterated-q4_k"
    );
    assert!(local_sidecar::preferred_set(&dir));
    assert!(local_sidecar::home_forced(&dir));

    // No engine/model on this temp dir: force-load fails, choice stays.
    let view = set_preferred(&dir, "gemma-4-e4b-it-abliterated-q4_k").expect("set");
    assert_eq!(
        view.config.preferred_model,
        "gemma-4-e4b-it-abliterated-q4_k"
    );
    assert!(
        view.load_error.is_some(),
        "failed load must surface an error: {:?}",
        view.load_error
    );
    assert_eq!(
        load(&dir).preferred_model,
        "gemma-4-e4b-it-abliterated-q4_k",
        "failed load must not clear the choice"
    );

    let auto = set_preferred(&dir, "").expect("auto");
    assert_eq!(auto.config.preferred_model, "");
    assert!(auto.load_error.is_none());
    assert!(!local_sidecar::preferred_set(&dir));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_machine_reading_files_bench_speeds_under_the_key_the_engine_uses() {
    let gpus = vec![gpu("NVIDIA GeForce RTX 4070", 12_282)];
    let m = machine(gpus.clone(), 32_768);
    let live = lp::LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus,
        cpu: lp::CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        power: lp::PowerInfo::default(),
        thermal: lp::Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: lp::DiskKind::Unknown,
        ram_speed_mhz: None,
    };
    let key = "NVIDIA GeForce RTX 4070:12282:32768:Unknown|loaded-backend-v1=Unknown";
    assert_eq!(bench_key_from(&m, None), key);
    assert_eq!(bench_key_from(&m, Some(&live)), key);
    assert_eq!(
        bench_key_from(&machine(Vec::new(), 8_192), None),
        "cpu:0:8192:Unknown|loaded-backend-v1=CPU"
    );
}

fn test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-local-ai-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn cached_machine_does_not_call_scanner_when_cache_is_fresh() {
    let dir = test_dir("hw-cache-fresh");
    let expected = machine(vec![gpu("NVIDIA GeForce RTX 4070", 12_282)], 32_768);
    let now = 1_700_000_000_000u64;
    let mut scans = 0usize;
    let mut bg_scheduled = 0usize;

    let first = cached_machine_with(
        &dir,
        now,
        || {
            scans += 1;
            expected.clone()
        },
        || bg_scheduled += 1,
    );
    assert_eq!(scans, 1);
    assert_eq!(bg_scheduled, 0);
    assert_eq!(first, expected);
    assert!(hardware_cache_path(&dir).is_file());

    // Subsequent open reads from memory cache: 0 scanner calls.
    let second = cached_machine_with(
        &dir,
        now + 60_000,
        || {
            scans += 1;
            expected.clone()
        },
        || bg_scheduled += 1,
    );
    assert_eq!(scans, 1);
    assert_eq!(bg_scheduled, 0);
    assert_eq!(second, expected);

    // Simulate fresh process by dropping in-memory entry; still hits disk cache with 0 scans.
    mem_cache().lock().unwrap().remove(&dir);
    let third = cached_machine_with(
        &dir,
        now + 120_000,
        || {
            scans += 1;
            expected.clone()
        },
        || bg_scheduled += 1,
    );
    assert_eq!(scans, 1);
    assert_eq!(bg_scheduled, 0);
    assert_eq!(third, expected);

    invalidate_hardware_cache(&dir);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn fingerprint_change_triggers_rescan() {
    let dir = test_dir("hw-cache-fp");
    let now = 1_700_000_000_000u64;
    let mut g_old = gpu("NVIDIA GeForce RTX 4070", 12_282);
    g_old.driver = "550.54".into();
    let m_old = machine(vec![g_old], 32_768);

    let mut scans = 0usize;
    cached_machine_with(
        &dir,
        now,
        || {
            scans += 1;
            m_old.clone()
        },
        || {},
    );
    assert_eq!(scans, 1);

    // Same fingerprint: skips full scan.
    let same = check_fingerprint_with(
        &dir,
        now + 5_000,
        || HardwareFingerprint::from_machine(&m_old),
        || {
            scans += 1;
            m_old.clone()
        },
    );
    assert!(!same);
    assert_eq!(scans, 1);

    // Driver version changed: triggers rescan and updates disk cache.
    let mut g_new = gpu("NVIDIA GeForce RTX 4070", 12_282);
    g_new.driver = "560.94".into();
    let m_new = machine(vec![g_new], 32_768);
    let changed = check_fingerprint_with(
        &dir,
        now + 10_000,
        || HardwareFingerprint::from_machine(&m_new),
        || {
            scans += 1;
            m_new.clone()
        },
    );
    assert!(changed);
    assert_eq!(scans, 2);
    assert_eq!(
        cached_machine_with(
            &dir,
            now + 15_000,
            || panic!("should use updated cache"),
            || {}
        ),
        m_new
    );

    invalidate_hardware_cache(&dir);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn weekly_ttl_returns_cached_immediately_and_schedules_background_rescan() {
    let dir = test_dir("hw-cache-ttl");
    let now = 1_700_000_000_000u64;
    let m = machine(vec![gpu("NVIDIA GeForce RTX 4070", 12_282)], 32_768);
    cached_machine_with(&dir, now, || m.clone(), || {});

    let mut bg = 0usize;
    let mut fg_scans = 0usize;
    let out = cached_machine_with(
        &dir,
        now + HARDWARE_CACHE_TTL_MS + 1,
        || {
            fg_scans += 1;
            m.clone()
        },
        || bg += 1,
    );
    assert_eq!(out, m);
    assert_eq!(
        fg_scans, 0,
        "stale weekly cache must return immediately without blocking"
    );
    assert_eq!(bg, 1, "background rescan should be scheduled once");

    // Second open while background rescan is in flight must not duplicate the background job.
    cached_machine_with(
        &dir,
        now + HARDWARE_CACHE_TTL_MS + 2,
        || m.clone(),
        || bg += 1,
    );
    assert_eq!(bg, 1);

    bg_rescans().lock().unwrap().remove(&dir);
    invalidate_hardware_cache(&dir);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn vram_or_model_load_error_invalidates_cache() {
    let dir = test_dir("hw-cache-vram-err");
    let now = 1_700_000_000_000u64;
    let m = machine(vec![gpu("NVIDIA GeForce RTX 4070", 12_282)], 32_768);
    cached_machine_with(&dir, now, || m.clone(), || {});
    assert!(hardware_cache_path(&dir).is_file());

    assert!(!maybe_invalidate_on_load_error(&dir, "Network timeout"));
    assert!(hardware_cache_path(&dir).is_file());

    assert!(maybe_invalidate_on_load_error(
        &dir,
        "cudaMalloc failed: out of memory allocating VRAM"
    ));
    assert!(!hardware_cache_path(&dir).exists());

    let mut scans = 0usize;
    cached_machine_with(
        &dir,
        now + 1000,
        || {
            scans += 1;
            m.clone()
        },
        || {},
    );
    assert_eq!(scans, 1, "cache miss after invalidation must rescan");

    invalidate_hardware_cache(&dir);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn measure_hardware_cache_before_after_timings() {
    let dir = test_dir("hw-cache-timing");
    let uncached_start = std::time::Instant::now();
    let scanned = force_rescan_machine(&dir);
    let uncached_elapsed = uncached_start.elapsed();

    let cached_start = std::time::Instant::now();
    let hit = cached_machine(&dir);
    let cached_elapsed = cached_start.elapsed();

    assert_eq!(scanned.gpus.len(), hit.gpus.len());
    eprintln!(
        "TIMING_HW_CACHE: uncached_scan_ms={:.3}, cached_hit_ms={:.3}",
        uncached_elapsed.as_secs_f64() * 1000.0,
        cached_elapsed.as_secs_f64() * 1000.0
    );

    invalidate_hardware_cache(&dir);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn local_ai_view_reports_active_fleet_host_gpu_badge_when_eligible() {
    let _guard = nyx_agent::route::fleet_compute::client_registry_test_lock();
    nyx_agent::route::fleet_compute::clear_fleet_gpu_peers();
    nyx_agent::route::local::set_device(nyx_agent::route::local::Device {
        battery_low: false,
        low_end: true,
    });

    let dir = test_dir("fleet-host-gpu-badge");
    let v_none = view_isolated(&dir);
    assert_eq!(v_none.host_gpu, None);

    nyx_agent::route::fleet_compute::set_fleet_gpu_peers(vec![
        nyx_agent::route::fleet_compute::FleetGpuPeer {
            hub_id: "hub-desk".into(),
            hub_name: "Desk GPU".into(),
            base_url: "https://192.168.1.40:18766".into(),
            token: "tok-1".into(),
            cert_fingerprint: Some("ab".repeat(32)),
            cf_access: None,
            status: nyx_core::fleet::ComputeStatus {
                tier: "T3".into(),
                models: vec!["gemma-4-26b".into()],
                available_slots: 1,
                busy: false,
                paused_for_game: false,
            },
            seen_at_ms: nyx_core::now_ms(),
        },
    ]);

    let v_some = view_isolated(&dir);
    let badge = v_some.host_gpu.expect("host_gpu should be populated");
    assert_eq!(badge.hub_id, "hub-desk");
    assert_eq!(badge.hub_name, "Desk GPU");
    assert_eq!(badge.tier, "T3");
    assert_eq!(badge.model, "gemma-4-26b");

    nyx_agent::route::fleet_compute::clear_fleet_gpu_peers();
    nyx_agent::route::local::set_device(nyx_agent::route::local::Device::default());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn status_and_view_pin_loaded_or_forced_model_instead_of_picker_selected_when_dynamic() {
    let m = machine(vec![gpu("RTX 4070", 12_282)], 32_768);
    let p = m.profile();
    let cfg = LocalAiConfig {
        preferred_model: "qwen3.8-flash-next.gguf".into(),
        ..LocalAiConfig::default()
    };
    let pick = picker(&p, &BenchCache::new(), &[], &cfg);
    assert_ne!(pick.selected, "qwen3.8-flash-next.gguf");

    let s = status_for(
        &p,
        &pick,
        &BenchCache::new(),
        true,
        true,
        Level::Normal,
        "normal use",
        Some(("Qwen3.8-Flash-Next", None)),
    );
    assert_eq!(s.model, "Qwen3.8-Flash-Next");

    nyx_agent::route::local_sidecar::stop_global();
    let dir = test_dir("consistent-header-forced-dynamic");
    let custom = dir.join("models").join("qwen3.8-flash-next.gguf");
    std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
    std::fs::write(&custom, b"GGUF").unwrap();
    nyx_agent::route::local_task::set_dynamic(&dir, true).unwrap();
    save(
        &dir,
        &LocalAiConfig {
            preferred_model: custom.to_string_lossy().into_owned(),
            own_files: vec![custom.to_string_lossy().into_owned()],
            ..LocalAiConfig::default()
        },
    )
    .unwrap();
    nyx_agent::route::local_sidecar::clear_paths_cache();

    let v = view_isolated(&dir);
    assert!(v.running.dynamic);
    assert_eq!(v.forced_label.as_deref(), Some("qwen3.8-flash-next.gguf"));
    assert_eq!(v.status.model, "qwen3.8-flash-next.gguf");
    assert_ne!(v.picker.selected, "qwen3.8-flash-next.gguf");

    nyx_agent::route::local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn set_preferred_clears_error_when_deferred_on_busy_reply_and_surfaces_mismatch() {
    let dir = test_dir("preferred-deferred-busy");
    let custom = dir.join("models").join("qwen3.8-flash-next.gguf");
    std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
    std::fs::write(&custom, b"GGUF").unwrap();
    let pick = custom.to_string_lossy().into_owned();
    save(
        &dir,
        &LocalAiConfig {
            own_files: vec![pick.clone()],
            ..LocalAiConfig::default()
        },
    )
    .unwrap();

    set_manual_load_error(Some("stale load failure".into()));
    let deferred = set_preferred_with(
        &dir,
        &pick,
        |_| Ok(local_sidecar::PreferredEnsure::DeferredBusy),
        view_isolated,
    )
    .expect("deferred preferred switch succeeds");
    assert_eq!(deferred.config.preferred_model, pick);
    assert_eq!(deferred.load_error, None);

    let mismatch = set_preferred_with(
        &dir,
        &pick,
        |_| Ok(local_sidecar::PreferredEnsure::Mismatch),
        view_isolated,
    )
    .expect("mismatch still returns view with error");
    assert_eq!(
        mismatch.load_error.as_deref(),
        Some(
            "Could not load qwen3.8-flash-next.gguf; the active server is not running that model."
        )
    );

    set_manual_load_error(None);
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn picking_a_model_turns_dynamic_off_and_auto_turns_it_on_across_a_relaunch() {
    let dir = test_dir("preferred-sets-dynamic");
    let other = test_dir("preferred-sets-dynamic-other");
    let routing = |d: &Path| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(d.join("local_routing.json")).unwrap())
            .unwrap()
    };
    // Reading another folder drops the cached value, as a relaunch does.
    let relaunched = |d: &Path| {
        nyx_agent::route::local_task::dynamic(&other);
        nyx_agent::route::local_task::dynamic(d)
    };
    let loaded = |_: &Path| Ok(local_sidecar::PreferredEnsure::Loaded);

    let picked = set_preferred_with(&dir, "qwen3.8-flash-next", loaded, view_isolated)
        .expect("pick by hand");
    assert!(!picked.running.dynamic);
    assert_eq!(routing(&dir), serde_json::json!({ "dynamic": false }));
    assert!(!relaunched(&dir));

    let auto = set_preferred_with(&dir, "", loaded, view_isolated).expect("auto");
    assert!(auto.running.dynamic);
    assert_eq!(routing(&dir), serde_json::json!({ "dynamic": true }));
    assert!(relaunched(&dir));

    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(other);
}

#[test]
fn enabling_dynamic_with_a_pin_restores_auto_without_loading() {
    let dir = test_dir("dynamic-restores-auto");
    let other = test_dir("dynamic-restores-auto-relaunch");
    let pick = "qwen3.8-flash-next";
    save(
        &dir,
        &LocalAiConfig {
            preferred_model: pick.into(),
            ..LocalAiConfig::default()
        },
    )
    .unwrap();
    local_task::set_dynamic(&dir, false).unwrap();

    let no_load = |_: &Path| panic!("changing Dynamic must not load a model");
    let off = set_dynamic_with(&dir, false, no_load, view_isolated).unwrap();
    assert_eq!(off.config.preferred_model, pick);
    assert_eq!(load(&dir).preferred_model, pick);
    assert!(!off.running.dynamic);

    set_manual_load_error(Some("stale load failure".into()));
    let auto = set_dynamic_with(&dir, true, no_load, view_isolated).unwrap();
    assert!(auto.config.preferred_model.is_empty());
    assert!(load(&dir).preferred_model.is_empty());
    assert!(auto.running.dynamic);
    assert_eq!(auto.load_error, None);
    assert_eq!(take_manual_load_error(), None);
    let persisted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("local_routing.json")).unwrap())
            .unwrap();
    assert_eq!(persisted, serde_json::json!({ "dynamic": true }));
    local_task::dynamic(&other);
    assert!(local_task::dynamic(&dir));

    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(other);
}

#[test]
fn dynamic_without_a_pin_only_changes_the_routing_flag() {
    let dir = test_dir("dynamic-no-pin");
    save(&dir, &LocalAiConfig::default()).unwrap();
    let path = dir.join(FILE);
    let original = std::fs::read(&path).unwrap();
    let no_load = |_: &Path| panic!("changing Dynamic must not load a model");

    for on in [true, false] {
        let v = set_dynamic_with(&dir, on, no_load, view_isolated).unwrap();
        assert!(v.config.preferred_model.is_empty());
        assert_eq!(v.running.dynamic, on);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(local_task::dynamic(&dir), on);
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_measured_speed_shows_one_decimal() {
    let p = machine(vec![gpu("RTX 4090", 24_576)], 65_536).profile();
    let m = ls::local_models().iter().find(|m| m.is_chat()).unwrap();
    let mut bench = BenchCache::new();
    bench.insert(m.id.to_string(), 6.11616933660476);
    assert_eq!(speed(&p, m, &bench), "6.1 tok/s measured");
}

#[test]
fn default_idle_timeout_is_twenty_minutes() {
    let cfg = LocalAiConfig::default();
    assert_eq!(cfg.manual.idle_minutes, 20);
    assert_eq!(cfg.idle_unload_secs(), local_perf::IDLE_UNLOAD_SECS);
    assert_eq!(cfg.idle_unload_secs(), 1_200);
}

#[test]
fn leaving_a_pin_releases_keep_loaded_and_spares_the_users_own_choice() {
    let dir = test_dir("pin-releases-keep-loaded");
    let pick = "qwen3.8-flash-next";
    let loaded = |_: &Path| Ok(local_sidecar::PreferredEnsure::Loaded);

    let pinned = set_preferred_with(&dir, pick, loaded, view_isolated).unwrap();
    assert!(pinned.running.kept_loaded);
    let auto = set_preferred_with(&dir, "", loaded, view_isolated).unwrap();
    assert!(!local_sidecar::keep_loaded());
    assert!(!auto.running.kept_loaded);

    set_preferred_with(&dir, pick, loaded, view_isolated).unwrap();
    assert!(local_sidecar::keep_loaded());
    set_dynamic_with(&dir, true, loaded, view_isolated).unwrap();
    assert!(!local_sidecar::keep_loaded());

    // Chosen by hand in Auto: asking for Auto again leaves it on.
    local_sidecar::set_keep_loaded(true);
    let again = set_preferred_with(&dir, "", loaded, view_isolated).unwrap();
    assert!(again.running.kept_loaded);

    local_sidecar::set_keep_loaded(false);
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn saving_the_page_never_changes_the_stored_pin() {
    let dir = test_dir("save-keeps-pin");
    let pick = "qwen3.8-flash-next";
    let loaded = |_: &Path| Ok(local_sidecar::PreferredEnsure::Loaded);

    let stale = set_preferred_with(&dir, pick, loaded, view_isolated)
        .unwrap()
        .config;
    set_dynamic_with(&dir, true, loaded, view_isolated).unwrap();
    let mut edited = stale.clone();
    edited.manual.idle_minutes = 7;
    let saved = save_view_isolated(&dir, edited).unwrap();
    assert_eq!(saved.config.preferred_model, "");
    assert_eq!(load(&dir).preferred_model, "");
    assert_eq!(load(&dir).manual.idle_minutes, 7);

    // A page read before the pin was set doesn't drop it either.
    set_preferred_with(&dir, pick, loaded, view_isolated).unwrap();
    let saved = save_view_isolated(&dir, saved.config).unwrap();
    assert_eq!(saved.config.preferred_model, pick);

    set_preferred_with(&dir, "", loaded, view_isolated).unwrap();
    local_sidecar::set_keep_loaded(false);
    let _ = std::fs::remove_dir_all(dir);
}

/// A local engine that records each start and fails with a GPU reset until
/// `dir/fixed` exists, then serves `/health`.
#[cfg(unix)]
fn flaky_engine(dir: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let script = r#"#!/usr/bin/env python3
import http.server, json, os, sys
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if "--version" in sys.argv:
    print("version: 12963 (fake000)")
    sys.exit(0)
if "--help" in sys.argv:
    print("usage: llama-server --host HOST --port PORT -m MODEL -c N -ngl N")
    sys.exit(0)
if "--port" not in sys.argv:
    sys.exit(0)
with open(os.path.join(here, "starts.log"), "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")
if not os.path.exists(os.path.join(here, "fixed")):
    print("ggml_vulkan: VK_ERROR_DEVICE_LOST", file=sys.stderr)
    sys.exit(1)
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def do_GET(self):
        body = json.dumps({"status": "ok", "default_generation_settings": {"n_ctx": 8192}, "total_slots": 1}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_POST(self):
        self.send_response(404)
        self.end_headers()
port = int(sys.argv[sys.argv.index("--port") + 1])
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
    let binary = dir.join("bin").join("llama-server");
    std::fs::write(&binary, script).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut gguf = b"GGUF".to_vec();
    gguf.extend_from_slice(&3u32.to_le_bytes());
    gguf.extend_from_slice(&0u64.to_le_bytes());
    gguf.extend_from_slice(&1u64.to_le_bytes());
    gguf.extend_from_slice(&20u64.to_le_bytes());
    gguf.extend_from_slice(b"general.architecture");
    gguf.extend_from_slice(&8u32.to_le_bytes());
    gguf.extend_from_slice(&5u64.to_le_bytes());
    gguf.extend_from_slice(b"llama");
    let model = dir.join("models").join("test-local.gguf");
    std::fs::write(&model, gguf).unwrap();
    std::fs::write(dir.join("app.json"), r#"{"localModel":true}"#).unwrap();
    local_sidecar::clear_paths_cache();
    nyx_agent::route::host::sync(dir);
    model.to_string_lossy().into_owned()
}

#[cfg(unix)]
#[test]
fn an_auto_start_failure_shows_crash_advice() {
    use nyx_agent::route::local_crash::{CrashActionKind, CrashKind};
    let dir = test_dir("auto-start-failure");
    flaky_engine(&dir);
    assert_eq!(view_isolated(&dir).load_error, None);

    let err = local_sidecar::ensure_global(&dir).expect_err("the engine fails");
    let view = view_isolated(&dir);
    assert_eq!(view.load_error, Some(err));
    let advice = view.crash_advice.expect("advice for Auto");
    assert_eq!(advice.kind, CrashKind::GpuDriverReset);
    assert_eq!(
        advice.actions.iter().map(|a| a.kind).collect::<Vec<_>>(),
        [
            CrashActionKind::LowerContext,
            CrashActionKind::RunOnCpu,
            CrashActionKind::RetryStart,
        ]
    );

    // With Local AI off there is nothing to fix.
    std::fs::write(dir.join("app.json"), r#"{"localModel":false}"#).unwrap();
    assert_eq!(view_isolated(&dir).load_error, None);

    local_sidecar::stop_global();
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_crash_fix_saves_then_reloads_the_pinned_model() {
    let dir = test_dir("crash-fix-pinned");
    let custom = dir.join("models").join("my-app.gguf");
    std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
    std::fs::write(&custom, b"GGUF").unwrap();
    let pick = custom.to_string_lossy().into_owned();
    let own = LocalAiConfig {
        own_files: vec![pick.clone()],
        ..LocalAiConfig::default()
    };
    save(&dir, &own).unwrap();
    let failed =
        set_preferred_with(&dir, &pick, |_| Err("GPU hang".into()), view_isolated).unwrap();
    assert_eq!(failed.load_error.as_deref(), Some("GPU hang"));

    let mut fix = failed.config;
    fix.manual.ngl = Some(0);
    let no_auto = |_: &Path| panic!("a pinned model reloads as the pin");
    let fixed = save_and_reload_with(
        &dir,
        fix,
        |d| {
            assert_eq!(load(d).manual.ngl, Some(0));
            Ok(local_sidecar::PreferredEnsure::Loaded)
        },
        no_auto,
        view_isolated,
    )
    .unwrap();
    assert_eq!(fixed.config.preferred_model, pick);
    assert_eq!(fixed.load_error, None);
    assert_eq!(fixed.crash_advice, None);

    set_preferred_with(&dir, "", |_| unreachable!(), view_isolated).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_crash_fix_in_auto_reloads_and_leaves_routing_alone() {
    let dir = test_dir("crash-fix-auto");
    flaky_engine(&dir);
    local_task::set_dynamic(&dir, false).unwrap();
    let starts = || std::fs::read_to_string(dir.join("starts.log")).unwrap();
    let reload = |config: LocalAiConfig| {
        save_and_reload_with(
            &dir,
            config,
            local_sidecar::ensure_preferred,
            local_sidecar::ensure_global,
            view_isolated,
        )
        .unwrap()
    };
    local_sidecar::ensure_global(&dir).expect_err("the engine fails");
    let mut fix = view_isolated(&dir).config;
    fix.manual.ctx = Some(4096);

    let again = reload(fix.clone());
    assert!(again.crash_advice.is_some());
    assert!(!again.running.loaded);

    std::fs::write(dir.join("fixed"), "").unwrap();
    // Automatic starts are paused by now; the user's own try still runs.
    for _ in 0..3 {
        local_gov::start_failed(nyx_core::now_ms());
    }
    assert!(local_gov::may_start(nyx_core::now_ms()).is_err());
    let before = starts().lines().count();
    let fixed = reload(fix);
    assert_eq!(fixed.load_error, None);
    assert!(fixed.running.loaded);
    assert_eq!(starts().lines().count(), before + 1);
    assert_eq!(fixed.config.preferred_model, "");
    assert!(!fixed.running.dynamic);

    local_sidecar::stop_global();
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn engine_selection_reads_only_a_fresh_gpu_cache() {
    let dir = test_dir("cached-gpus");
    assert_eq!(cached_gpus(&dir), None);
    let gpus = vec![gpu("RTX 4090", 24_576)];
    let store = |scanned_at_ms| {
        let machine = machine(gpus.clone(), 32_768);
        write_cache(
            &dir,
            &CachedHardware {
                version: HARDWARE_CACHE_VERSION,
                scanned_at_ms,
                fingerprint: HardwareFingerprint::from_machine(&machine),
                machine,
            },
        );
    };
    store(nyx_core::now_ms());
    assert_eq!(cached_gpus(&dir), Some(gpus.clone()));
    store(nyx_core::now_ms() - HARDWARE_CACHE_TTL_MS);
    assert_eq!(cached_gpus(&dir), None);
    invalidate_hardware_cache(&dir);
    let _ = std::fs::remove_dir_all(dir);
}
