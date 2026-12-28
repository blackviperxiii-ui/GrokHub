use super::*;
use crate::route::local_flags::parse_options;

/// `--help` as llama.cpp b13695 prints it.
const NEW_HELP: &str = "\
-lm,   --load-mode MODE                 model loading mode (default: auto)
                                        - auto: mmap, unless a device does not support it
                                        - none: no special loading mode
                                        - mmap: memory-map model
                                        - mmap+mlock: mmap + force system to keep model in RAM
                                        - dio: use DirectIO if available
                                        (env: LLAMA_ARG_LOAD_MODE)
--numa TYPE                             attempt optimizations that help on some NUMA systems
";
/// `--help` as llama.cpp b6500 prints it.
const OLD_HELP: &str = "\
--mlock                                 force system to keep model in RAM
--no-mmap                               do not memory-map model
--numa TYPE                             attempt optimizations, unlike dio
";

fn base() -> LoadPlan {
    LoadPlan {
        windows: false,
        backend: Backend::Cpu,
        placement: Placement::Cpu,
        need_ram_mb: 6_000,
        lock_mb: 6_000,
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        shared: false,
    }
}

/// The flags `mode` becomes on an engine with this `help`.
fn argv(mode: LoadMode, help: &str) -> String {
    let mut args = vec!["-c".to_string(), "4096".to_string()];
    if let Some(value) = mode.value() {
        set_mode(&mut args, value);
    }
    args.push("--cache-prompt".to_string());
    fit_to_build(&mut args, &parse_options(help));
    args.join(" ")
}

#[test]
fn a_model_wholly_on_the_gpu_is_read_unmapped_on_windows_and_rocm() {
    let on = |windows, backend| {
        plan(LoadPlan {
            windows,
            backend,
            placement: Placement::Gpu,
            need_ram_mb: 512,
            ..base()
        })
    };
    assert_eq!(on(true, Backend::Cuda), LoadMode::NoMmap);
    assert_eq!(on(true, Backend::Vulkan), LoadMode::NoMmap);
    assert_eq!(on(true, Backend::Sycl), LoadMode::NoMmap);
    assert_eq!(on(true, Backend::Rocm), LoadMode::NoMmap);
    assert_eq!(on(false, Backend::Rocm), LoadMode::NoMmap);
    assert_eq!(on(false, Backend::Cuda), LoadMode::Auto);
    assert_eq!(on(false, Backend::Vulkan), LoadMode::Auto);
    assert_eq!(on(false, Backend::Sycl), LoadMode::Auto);
}

#[test]
fn weights_in_ram_are_locked_with_room_and_mapped_when_they_dont_fit() {
    // CPU, a GPU split, and Apple's shared memory all run from RAM.
    for (backend, placement) in [
        (Backend::Cpu, Placement::Cpu),
        (Backend::Cuda, Placement::Split),
        (Backend::Metal, Placement::Gpu),
    ] {
        let with = |need_ram_mb, free_ram_mb| {
            plan(LoadPlan {
                backend,
                placement,
                need_ram_mb,
                lock_mb: need_ram_mb,
                free_ram_mb,
                ..base()
            })
        };
        // 32 GB of RAM keeps 8,192 MB free beside a locked model.
        assert_eq!(with(6_000, Some(14_193)), LoadMode::Locked, "{backend:?}");
        assert_eq!(with(6_000, Some(14_192)), LoadMode::Auto, "{backend:?}");
        assert_eq!(with(6_000, Some(6_000)), LoadMode::Auto, "{backend:?}");
        assert_eq!(with(6_000, Some(5_999)), LoadMode::Mmap, "{backend:?}");
        assert_eq!(with(6_000, None), LoadMode::Auto, "{backend:?}");
    }
}

#[test]
fn a_split_model_needs_room_to_lock_the_whole_file() {
    let split = LoadPlan {
        backend: Backend::Cuda,
        placement: Placement::Split,
        need_ram_mb: 4_000,
        lock_mb: 20_000,
        ..base()
    };
    assert_eq!(plan(split), LoadMode::Auto, "24,000 MB free is too little");
    let roomy = LoadPlan {
        free_ram_mb: Some(28_193),
        ..split
    };
    assert_eq!(plan(roomy), LoadMode::Locked);
}

#[test]
fn small_or_shared_machines_never_lock() {
    let laptop = LoadPlan {
        ram_mb: 8_192,
        free_ram_mb: Some(7_000),
        need_ram_mb: 1_000,
        lock_mb: 1_000,
        ..base()
    };
    assert_eq!(plan(laptop), LoadMode::Auto);
    let enough = LoadPlan {
        ram_mb: LOCK_MIN_RAM_MB,
        ..laptop
    };
    assert_eq!(plan(enough), LoadMode::Locked);
    let gaming = LoadPlan {
        shared: true,
        ..enough
    };
    assert_eq!(plan(gaming), LoadMode::Auto);
}

#[test]
fn each_build_gets_the_flags_it_lists() {
    let new = |m| argv(m, NEW_HELP);
    assert_eq!(new(LoadMode::Auto), "-c 4096 --cache-prompt");
    assert_eq!(
        new(LoadMode::Mmap),
        "-c 4096 --load-mode mmap --cache-prompt"
    );
    assert_eq!(
        new(LoadMode::NoMmap),
        "-c 4096 --load-mode none --cache-prompt"
    );
    assert_eq!(
        new(LoadMode::Locked),
        "-c 4096 --load-mode mmap+mlock --cache-prompt"
    );
    let old = |m| argv(m, OLD_HELP);
    assert_eq!(old(LoadMode::Auto), "-c 4096 --cache-prompt");
    assert_eq!(old(LoadMode::Mmap), "-c 4096 --cache-prompt");
    assert_eq!(old(LoadMode::NoMmap), "-c 4096 --cache-prompt --no-mmap");
    assert_eq!(old(LoadMode::Locked), "-c 4096 --cache-prompt --mlock");
    assert_eq!(argv(LoadMode::Locked, ""), "-c 4096 --cache-prompt");
}

#[test]
fn a_mode_counts_only_when_the_load_mode_option_lists_it() {
    assert!(offers_mode(NEW_HELP, "dio"));
    assert!(offers_mode("--load-mode {mmap,dio}  how to load\n", "dio"));
    assert!(!offers_mode(NEW_HELP, "attempt"), "that's the next option");
    assert!(!offers_mode(OLD_HELP, "dio"));
}

#[test]
fn setting_the_mode_replaces_the_planned_one() {
    let mut args: Vec<String> = ["--load-mode", "none", "-c", "1"]
        .map(String::from)
        .to_vec();
    set_mode(&mut args, "dio");
    assert_eq!(args, ["-c", "1", "--load-mode", "dio"]);
}

#[test]
fn numa_needs_a_choice_several_nodes_and_an_engine_with_the_flag() {
    let has = parse_options(OLD_HELP);
    let pick = Numa::parse("distribute");
    assert_eq!(numa(pick, 2, &has), Some(Numa::Distribute));
    assert_eq!(numa(pick, 1, &has), None);
    assert_eq!(numa(pick, 2, &BTreeSet::new()), None);
    assert_eq!(numa(Numa::parse("auto"), 2, &has), None);
    assert_eq!(Numa::parse("isolate"), Some(Numa::Isolate));
}
