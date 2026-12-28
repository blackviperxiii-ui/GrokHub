use super::*;
use crate::route::local_autoconfig::{load_tuned, KvType, Placement};
use nyx_core::local_profile::Backend;

/// A 26B mixture of experts, whole on the GPU, at 16k of context.
fn moe() -> LaunchArgs {
    LaunchArgs {
        backend: Backend::Vulkan,
        fit: false,
        placement: Placement::Gpu,
        ngl: 31,
        all_layers: 31,
        n_cpu_moe: None,
        experts_mb: Some(12_000),
        fallback_offload: None,
        ctx: 16_384,
        kv: KvType::Q8,
        threads: 4,
        cpu_threads: 4,
        threads_batch: None,
        batch: None,
        flash_attn: true,
        mlock: false,
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: false,
        run: Default::default(),
        projector: None,
    }
}

fn failure(launch: LaunchArgs) -> Failure {
    Failure {
        model: PathBuf::from("/home/user/models/my-app.gguf"),
        launch,
        key: "my-app.gguf:1|gpu|vulkan|-".into(),
        dir: PathBuf::new(),
        draft: None,
    }
}

fn fixes(f: &Failure, smaller: Option<&LocalModel>) -> Vec<MemoryFix> {
    f.offer(smaller)
        .map(|o| o.fixes.iter().map(|b| b.fix).collect())
        .unwrap_or_default()
}

#[test]
fn only_fixes_that_change_the_failed_launch_are_offered() {
    use MemoryFix::*;
    let small = nyx_core::local_setup::local_models()
        .iter()
        .find(|m| m.is_chat())
        .unwrap();
    assert_eq!(
        fixes(&failure(moe()), Some(small)),
        [LowerContext, MoreExpertsInRam, SmallerModel]
    );
    // A dense model has no experts to move.
    let dense = LaunchArgs {
        experts_mb: None,
        ..moe()
    };
    assert_eq!(fixes(&failure(dense.clone()), None), [LowerContext]);
    // At the shortest context with every expert in RAM nothing is left.
    let least = LaunchArgs {
        ctx: 4_096,
        n_cpu_moe: Some(30),
        ..moe()
    };
    assert_eq!(failure(least).offer(None), None);
    // On the CPU the experts are in RAM already.
    let cpu = LaunchArgs {
        cpu_only: true,
        ..moe()
    };
    assert_eq!(fixes(&failure(cpu), None), [LowerContext]);
    let drafting = Failure {
        draft: Some(("pair".into(), PathBuf::new())),
        ..failure(dense)
    };
    assert_eq!(fixes(&drafting, None), [DraftOff, LowerContext]);
    let offer = failure(moe()).offer(None).unwrap();
    assert_eq!(
        offer.line,
        "my-app ran out of memory. Pick a fix and it loads again."
    );
    assert_eq!(
        offer.fixes[0].label,
        "Shorten its memory of the chat to 8192 tokens"
    );
}

/// The one test that uses the process-wide last failure.
#[test]
fn a_fix_caps_the_next_launch_and_a_good_start_clears_the_offer() {
    let dir = std::env::temp_dir().join(format!("grokhub-oom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let f = failure(moe());
    let caps = || load_tuned(&dir).get(&f.key).cloned().expect("a saved cap");

    failed(&f.model, &f.launch, &f.key, &dir);
    assert_eq!(apply(&dir, MemoryFix::LowerContext), Ok(Next::Reload));
    assert_eq!(
        (caps().ctx, caps().ngl, caps().n_cpu_moe),
        (8_192, 31, None)
    );
    let next = autoconfig::apply_tuned(moe(), &caps());
    assert_eq!((next.ctx, next.n_cpu_moe), (8_192, None));
    // Used up: a second click has nothing to act on.
    assert_eq!(offer(&dir), None);
    assert!(apply(&dir, MemoryFix::LowerContext).is_err());

    failed(&f.model, &f.launch, &f.key, &dir);
    assert_eq!(apply(&dir, MemoryFix::MoreExpertsInRam), Ok(Next::Reload));
    let next = autoconfig::apply_tuned(moe(), &caps());
    assert_eq!((next.ctx, next.n_cpu_moe), (16_384, Some(7)));

    // The launch had no draft model, so there is none to turn off.
    failed(&f.model, &f.launch, &f.key, &dir);
    assert!(apply(&dir, MemoryFix::DraftOff).is_err());
    ran(Path::new("/home/user/models/other.gguf"));
    assert!(
        offer(&dir).is_some(),
        "another model's start clears nothing"
    );
    ran(&f.model);
    assert_eq!(offer(&dir), None);

    // Once another model is the pick, the old failure isn't offered.
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let engine = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    std::fs::write(dir.join("bin").join(engine), b"stub").unwrap();
    let pick = dir.join("models").join("other.gguf");
    std::fs::write(&pick, b"GGUF").unwrap();
    let paths = serde_json::json!({ "preferredModel": pick, "ownFiles": [pick] });
    std::fs::write(dir.join("local_ai.json"), paths.to_string()).unwrap();
    failed(&f.model, &f.launch, &f.key, &dir);
    assert_eq!(offer(&dir), None);
    failed(&pick, &f.launch, &f.key, &dir);
    // A stand-in that fails after the pick doesn't hide the pick's fixes.
    failed(&f.model, &f.launch, &f.key, &dir);
    let line = offer(&dir).expect("the pick's fixes").line;
    assert!(line.starts_with("other ran out of memory."), "{line}");
    ran(&f.model);
    ran(&pick);

    // A game's launch is on the processor: no fix is kept from it.
    autoconfig::set_gaming_test(true);
    failed(&pick, &autoconfig::gaming_launch(&moe()), &f.key, &dir);
    autoconfig::set_gaming_test(false);
    assert_eq!(offer(&dir), None);

    // Turning the draft model off keeps its pair off until the retest.
    failures().push(Failure {
        model: pick.clone(),
        draft: Some(("pair".into(), dir.clone())),
        ..f.clone()
    });
    assert_eq!(apply(&dir, MemoryFix::DraftOff), Ok(Next::Reload));
    let verdict = nyx_core::local_draft::load_verdicts(&dir)["pair"];
    assert!(!verdict.keep && verdict.retest_at.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn allocation_errors_from_every_backend_count_as_out_of_memory() {
    for line in [
        "ggml_vulkan: vk::Device::allocateMemory: ErrorOutOfHostMemory",
        "terminate called after throwing an instance of 'std::bad_alloc'",
        "llama_model_load: error loading model: bad allocation",
        "CUDA error: out of memory",
    ] {
        assert!(autoconfig::oom_in_log(line), "{line}");
    }
    assert!(!autoconfig::oom_in_log("unknown model architecture: 'x'"));
}
