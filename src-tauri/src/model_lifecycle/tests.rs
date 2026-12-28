use super::*;

#[test]
fn the_models_folders_end_with_the_default_one_under_the_config_folder() {
    let cfg = std::env::temp_dir().join("grokhub-lifecycle-app-dirs");
    let d = dirs(&cfg);
    assert_eq!(d.models.last(), Some(&cfg.join("models")));
    assert_eq!(
        d.models
            .iter()
            .filter(|p| **p == cfg.join("models"))
            .count(),
        1
    );
    assert!(d.of(Folder::Voice).iter().all(|p| p.ends_with("voice")));
}

#[test]
fn nothing_listed_means_nothing_runs_and_no_notice() {
    let cfg = std::env::temp_dir().join(format!("grokhub-lifecycle-app-{}", nyx_core::new_token()));
    std::fs::create_dir_all(&cfg).unwrap();
    assert_eq!(run(&cfg, 1_000), Vec::<String>::new());
    assert_eq!(notices(&cfg, 1_000), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&cfg);
}

#[test]
fn release_checks_model_drafter_mmproj_and_starting() {
    use nyx_agent::route::local_autoconfig::{KvType, LaunchArgs, Placement, ProjectorArgs};
    use nyx_agent::route::local_flags::RunFlags;
    use nyx_agent::route::local_sidecar::{ChatResident, Resident};
    use nyx_agent::route::local_spec::DraftArgs;
    use nyx_core::local_draft::{DraftFlags, DraftKind};
    use nyx_core::local_profile::Backend;

    let model = PathBuf::from("/models/chat.gguf");
    let drafter = PathBuf::from("/models/drafters/draft.gguf");
    let mmproj = PathBuf::from("/models/mmproj-chat.gguf");
    let unrelated = PathBuf::from("/models/other.gguf");

    let launch = LaunchArgs {
        backend: Backend::Cpu,
        fit: false,
        placement: Placement::Cpu,
        ngl: 0,
        all_layers: 32,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 4096,
        kv: KvType::Q8,
        threads: 4,
        cpu_threads: 4,
        threads_batch: None,
        flash_attn: false,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: Some(Box::new(DraftArgs {
            kind: DraftKind::Simple,
            model: Some(drafter.clone()),
            on_gpu: false,
            flags: DraftFlags::default(),
        })),
        cpu_only: true,
        run: RunFlags::default(),
        projector: Some(Box::new(ProjectorArgs {
            file: mmproj.clone(),
            mb: 512,
            off_gpu_flag: true,
        })),
        batch: None,
    };

    let resident = Resident {
        chat: Some(ChatResident {
            model: model.clone(),
            launch: Some(launch),
            bare_cpu: false,
            last_used_secs: 0,
            pinned: false,
        }),
        starting: false,
    };

    // Unrelated file: no unload needed.
    let mut unloaded = Vec::new();
    assert!(release_with(&resident, &[unrelated], |m| {
        unloaded.push(m.to_path_buf());
        true
    }));
    assert!(unloaded.is_empty());

    // Main model, drafter, or mmproj path triggers unload of the main model.
    for path in [&model, &drafter, &mmproj] {
        let mut unloaded = Vec::new();
        assert!(release_with(&resident, std::slice::from_ref(path), |m| {
            unloaded.push(m.to_path_buf());
            true
        }));
        assert_eq!(unloaded, vec![model.clone()], "for {}", path.display());
    }

    // While a server is starting, release refuses without calling unload.
    let starting = Resident {
        chat: None,
        starting: true,
    };
    let mut called = false;
    assert!(!release_with(&starting, &[model], |_| {
        called = true;
        true
    }));
    assert!(!called);
}
