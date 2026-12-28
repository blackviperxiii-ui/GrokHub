use super::*;
use crate::route::local_autoconfig::{load_tuned, KvType, Placement};
use fallback::{Candidate, Quant};
use nyx_core::local_profile::Backend;
use nyx_core::local_setup::LocalModel;

/// A 26B mixture of experts, whole on the GPU, at 16k of context.
fn moe() -> LaunchArgs {
    LaunchArgs {
        backend: Backend::Vulkan,
        fit: false,
        placement: Placement::Gpu,
        ngl: 31,
        all_layers: 31,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: Some(12_000),
        fallback_offload: None,
        ctx: 16_384,
        kv: KvType::Q8,
        threads: 4,
        cpu_threads: 4,
        threads_batch: None,
        batch: None,
        flash_attn: true,
        load: Default::default(),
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
        launch: Some(launch),
        key: "my-app.gguf:1|gpu|vulkan|-".into(),
        dir: PathBuf::new(),
        draft: None,
        host: false,
    }
}

fn failed(model: &Path, launch: &LaunchArgs, key: &str, dir: &Path) {
    failed_after(model, launch, key, dir, false, false);
}

fn only(smaller: Option<&'static LocalModel>) -> Fallbacks {
    Fallbacks {
        quants: Vec::new(),
        models: smaller
            .map(|m| Candidate::of(&Path::new("/home/user/models").join(m.file)))
            .into_iter()
            .collect(),
    }
}

fn fixes(f: &Failure, smaller: Option<&'static LocalModel>) -> Vec<MemoryFix> {
    f.offer(&only(smaller))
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
        expert_part: None,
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
    assert_eq!(failure(least).offer(&only(None)), None);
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
    let offer = failure(moe()).offer(&only(None)).unwrap();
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
    let launch = moe();
    let caps = || load_tuned(&dir).get(&f.key).cloned().expect("a saved cap");

    failed(&f.model, &launch, &f.key, &dir);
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

    failed(&f.model, &launch, &f.key, &dir);
    assert_eq!(apply(&dir, MemoryFix::MoreExpertsInRam), Ok(Next::Reload));
    let next = autoconfig::apply_tuned(moe(), &caps());
    assert_eq!((next.ctx, next.n_cpu_moe), (16_384, Some(7)));

    // The launch had no draft model, so there is none to turn off.
    failed(&f.model, &launch, &f.key, &dir);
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
    failed(&f.model, &launch, &f.key, &dir);
    assert_eq!(offer(&dir), None);
    failed(&pick, &launch, &f.key, &dir);
    // A stand-in that fails after the pick doesn't hide the pick's fixes.
    failed(&f.model, &launch, &f.key, &dir);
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

    // A smaller quant of the pick, and a chain on to a smaller model.
    let file = |name: &str, len: usize| {
        let p = dir.join("models").join(name);
        std::fs::write(&p, vec![0u8; len]).unwrap();
        p
    };
    let q5 = file("my-app-Q5_K_M.gguf", 50);
    let q4 = file("my-app-Q4_K_M.gguf", 40);
    let q3 = file("my-app-Q3_K_M.gguf", 30);
    let tiny = file("tiny.gguf", 10);
    let paths = serde_json::json!({ "preferredModel": q5, "ownFiles": [q5, q4, tiny] });
    std::fs::write(dir.join("local_ai.json"), paths.to_string()).unwrap();
    super::super::local_sidecar::clear_paths_cache();
    let id = |p: &Path| p.to_string_lossy().into_owned();
    too_big(&q5);
    let shown = offer(&dir).expect("the fallbacks");
    assert_eq!(
        shown
            .fixes
            .iter()
            .map(|b| b.label.as_str())
            .collect::<Vec<_>>(),
        [
            "Use its smaller Q4_K_M version",
            "Use tiny instead",
            "Try smaller ones until one fits",
        ]
    );
    assert_eq!(shown.chain, ["my-app-Q4_K_M", "my-app-Q3_K_M", "tiny"]);
    assert!(apply(&dir, MemoryFix::LowerContext).is_err());
    assert_eq!(
        apply(&dir, MemoryFix::SmallerQuant),
        Ok(Next::Pick(id(&q4)))
    );
    too_big(&q5);
    assert_eq!(
        apply(&dir, MemoryFix::SmallerModel),
        Ok(Next::Pick(id(&tiny)))
    );
    too_big(&q5);
    assert_eq!(
        apply(&dir, MemoryFix::FallbackChain),
        Ok(Next::Chain(id(&q4)))
    );
    assert!(walk_chain(&tiny, |_| Ok(())).is_none());
    let mut tried = Vec::new();
    let walked = walk_chain(&q4, |p| {
        tried.push(p.to_path_buf());
        if p == q4 {
            Err("the local model ran out of memory even with fewer GPU layers.".into())
        } else {
            Ok(7)
        }
    });
    assert_eq!(walked, Some((Ok(7), q3.clone())));
    assert_eq!(tried, [q4.clone(), q3.clone()]);
    // A start made again goes on from where the chain was.
    assert_eq!(walk_chain(&q4, |_| Ok(8)), Some((Ok(8), q3.clone())));
    assert_eq!(chain_end(), Some(id(&q3)));
    assert_eq!(chain_end(), None);

    // Any other error ends the chain where it is.
    too_big(&q5);
    assert_eq!(
        apply(&dir, MemoryFix::FallbackChain),
        Ok(Next::Chain(id(&q4)))
    );
    let walked = walk_chain(&q4, |_| Err::<(), _>("port taken".to_string()));
    assert_eq!(walked, Some((Err("port taken".to_string()), q4.clone())));
    assert_eq!(chain_end(), Some(id(&q4)));
    super::super::local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn allocation_errors_from_every_backend_count_as_out_of_memory() {
    for line in [
        "ggml_vulkan: vk::Device::allocateMemory: ErrorOutOfHostMemory",
        "terminate called after throwing an instance of 'std::bad_alloc'",
        "llama_model_load: error loading model: bad allocation",
        "CUDA error: out of memory",
        "HIP error: hipErrorOutOfMemory",
        "vkAllocateMemory: VK_ERROR_OUT_OF_DEVICE_MEMORY",
        "cudaErrorMemoryAllocation",
        "mmap failed: Cannot allocate memory",
    ] {
        assert!(autoconfig::oom_in_log(line), "{line}");
    }
    assert!(!autoconfig::oom_in_log("unknown model architecture: 'x'"));
}

#[test]
fn a_refused_memory_lock_is_not_out_of_memory() {
    let linux =
        "W warning: failed to mlock 147456-byte buffer (after previously locking 0 bytes): \
                 Cannot allocate memory\nTry increasing RLIMIT_MEMLOCK ('ulimit -l' as root).\n";
    let windows = "warning: failed to VirtualLock 147456-byte buffer (after previously locking 0 \
                   bytes): Not enough memory resources are available to process this command.\n";
    for refused in [linux, windows] {
        assert!(!autoconfig::oom_in_log(refused), "{refused}");
        assert_eq!(
            super::OomReport::parse(refused),
            super::OomReport {
                mb: None,
                host: false
            }
        );
        let died = format!("{refused}mmap failed: Cannot allocate memory\n");
        assert!(autoconfig::oom_in_log(&died), "{died}");
    }
}

#[test]
fn the_failed_allocation_is_read_from_each_engines_log() {
    let report = |mb, host| OomReport { mb, host };
    let cases = [
        (
            "ggml_backend_cuda_buffer_type_alloc_buffer: allocating 9000.50 MiB on device 0: cudaMalloc failed: out of memory",
            report(Some(9_001), false),
        ),
        (
            "ggml_vulkan: Device memory allocation of size 1073741824 failed.\nggml_vulkan: vk::Device::allocateMemory: ErrorOutOfDeviceMemory",
            report(Some(1_024), false),
        ),
        (
            "alloc_tensor_range: failed to allocate ROCm0 buffer of size 2097152000\nllama_model_load: error loading model: unable to allocate ROCm0 buffer",
            report(Some(2_000), false),
        ),
        (
            "ggml_metal_buffer_type_alloc_buffer: error: failed to allocate buffer, size = 312.00 MiB",
            report(Some(312), false),
        ),
        // The GPU's failure ends in a C++ exception: still the GPU's.
        (
            "failed to allocate SYCL0 buffer of size 1048576\nterminate called after throwing an instance of 'std::bad_alloc'",
            report(Some(1), false),
        ),
        (
            "ggml_backend_cpu_buffer_type_alloc_buffer: failed to allocate buffer of size 734003200\nalloc_tensor_range: failed to allocate CPU buffer of size 734003200",
            report(Some(700), true),
        ),
        // The lines after it that name no memory don't make it the GPU's.
        (
            "ggml_backend_cpu_buffer_type_alloc_buffer: failed to allocate buffer of size 734003200\nfailed to initialize the context: failed to allocate buffer for kv cache",
            report(Some(700), true),
        ),
        (
            "alloc_tensor_range: failed to allocate CUDA_Host buffer of size 734003200",
            report(Some(700), true),
        ),
        ("vk::Device::allocateMemory: ErrorOutOfHostMemory", report(None, true)),
        ("terminate called: std::bad_alloc", report(None, true)),
        ("failed to allocate buffer for kv cache", report(None, false)),
        ("CUDA error: out of memory", report(None, false)),
        ("main: allocating 512.00 MiB for the cache", report(None, false)),
    ];
    for (log, want) in cases {
        assert_eq!(OomReport::parse(log), want, "{log}");
    }
}

#[test]
fn a_failure_moves_the_layers_it_asked_for_between_a_tenth_and_a_quarter() {
    let layers = |mb, experts| OomReport { mb, host: false }.expert_layers(experts, 40);
    // 12,000 MB over 40 layers: 300 each.
    assert_eq!(layers(None, Some(12_000)), 4);
    assert_eq!(layers(Some(100), Some(12_000)), 4);
    assert_eq!(layers(Some(2_000), Some(12_000)), 7);
    assert_eq!(layers(Some(9_000), Some(12_000)), 10);
    assert_eq!(layers(Some(9_000), None), 4);
}

fn candidate(name: &str, bytes: u64) -> Candidate {
    Candidate {
        path: Path::new("/home/user/models").join(name),
        catalog: None,
        bytes,
    }
}

#[test]
fn a_quant_is_read_from_the_end_of_the_file_name() {
    let read = |n: &str| Quant::in_file_name(n).map(|q| (q.family, q.label, q.bits));
    let want = |f: &str, l: &str, b| Some((f.to_string(), l.to_string(), b));
    assert_eq!(read("My-App-Q5_K_M.gguf"), want("my-app", "Q5_K_M", 5));
    assert_eq!(read("my-app-UD-IQ3_S.gguf"), want("my-app", "IQ3_S", 3));
    assert_eq!(
        read("my-app-Q4_0-00001-of-00002.gguf"),
        want("my-app", "Q4_0", 4)
    );
    assert_eq!(
        read("my-app-qat-q4_0-unquantized-Q8_0.gguf"),
        want("my-app-qat-q4_0-unquantized", "Q8_0", 8)
    );
    assert_eq!(read("my-app.gguf"), None);
    assert_eq!(read("Q4_K_M.gguf"), None);
}

#[test]
fn quants_step_down_one_width_at_a_time_before_other_models() {
    let q5 = candidate("my-app-Q5_K_M.gguf", 50);
    let known = [
        q5.clone(),
        candidate("my-app-Q6_K.gguf", 60),
        candidate("my-app-Q5_K_S.gguf", 48),
        candidate("my-app-Q3_K_M.gguf", 30),
        candidate("my-app-Q4_K_M.gguf", 40),
        candidate("my-app-IQ4_XS.gguf", 36),
        candidate("small.gguf", 10),
        candidate("medium.gguf", 20),
        candidate("large.gguf", 90),
    ];
    let beside = [candidate("stranger.gguf", 5)];
    let f = Fallbacks::among(&q5, &known, &beside);
    let quants: Vec<&str> = f.quants.iter().map(|(_, q)| q.as_str()).collect();
    assert_eq!(quants, ["Q4_K_M", "IQ4_XS", "Q3_K_M"]);
    let f_same = Fallbacks::among(&q5, &known[..3], &[]);
    assert_eq!(f_same.quants[0].1, "Q5_K_S");
    let models: Vec<String> = f.models.iter().map(Candidate::name).collect();
    assert_eq!(models, ["medium", "small"]);
    assert_eq!(f.chain().len(), 4);

    // The next failure steps down again.
    let q4 = candidate("my-app-Q4_K_M.gguf", 40);
    let f = Fallbacks::among(&q4, &known, &[]);
    assert_eq!(f.quants[0].1, "Q3_K_M");
}

#[test]
fn catalog_quants_of_one_model_are_found() {
    let row = |id: &str| {
        let m = nyx_core::local_setup::model_by_id(id).unwrap();
        Candidate {
            path: Path::new("/home/user/models").join(m.file),
            catalog: Some(m),
            bytes: 4,
        }
    };
    let big = row("qwen3.6-35b-a3b-cad-ud-q4_k_m");
    let small = row("qwen3.6-35b-a3b-cad-ud-iq3_s");
    let f = Fallbacks::among(&big, &[big.clone(), small], &[]);
    assert_eq!(f.quants.len(), 1);
    assert_eq!(f.quants[0].0.pick(), "qwen3.6-35b-a3b-cad-ud-iq3_s");
    assert_eq!(f.quants[0].1, "UD-IQ3_S");
    assert_eq!(f.models, []);
}

#[test]
fn running_out_of_ram_or_a_shed_draft_keeps_experts_where_they_are() {
    let host = Failure {
        host: true,
        ..failure(moe())
    };
    assert_eq!(fixes(&host, None), [MemoryFix::LowerContext]);
    let shed = Failure {
        draft: Some(("pair".into(), PathBuf::new())),
        ..failure(moe())
    };
    assert_eq!(
        fixes(&shed, None),
        [MemoryFix::DraftOff, MemoryFix::LowerContext]
    );
}
