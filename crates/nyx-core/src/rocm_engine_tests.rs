use super::*;

const LINUX: &str = "linux-x86_64";

fn card(gfx: Option<&str>) -> Gpu {
    Gpu {
        vendor: GpuVendor::Amd,
        name: "AMD Radeon GPU".into(),
        vram_mb: 16_304,
        free_vram_mb: None,
        integrated: false,
        unified: false,
        driver: "amdgpu (kernel)".into(),
        device_id: Some("0x7550".into()),
        gfx: gfx.map(String::from),
    }
}

fn igpu() -> Gpu {
    Gpu {
        integrated: true,
        device_id: Some("0x164e".into()),
        ..card(None)
    }
}

fn all_libs(_: &str) -> bool {
    true
}

fn ready(gpus: &[Gpu]) -> Candidate {
    match check(LINUX, gpus, &all_libs, &all_libs) {
        Check::Ready(c) => *c,
        other => panic!("{other:?}"),
    }
}

fn speed(decode: f64, prefill: Option<f64>) -> Speed {
    Speed {
        decode_tok_s: decode,
        prefill_tok_s: prefill,
    }
}

fn blocked(why: &str) -> Check {
    Check::Blocked(why.into())
}

#[test]
fn every_supported_architecture_gets_the_pinned_build_without_an_override() {
    for gfx in [
        "gfx90a", "gfx1030", "gfx1031", "gfx1102", "gfx1200", "gfx1201",
    ] {
        let c = ready(&[card(Some(gfx))]);
        assert_eq!(c.manifest.version, "b13468", "{gfx}");
        assert_eq!(c.manifest.variant.as_deref(), Some("rocm"), "{gfx}");
        assert_eq!(c.gfx_override, None, "{gfx}");
    }
}

#[test]
fn an_unsupported_or_unknown_architecture_stays_on_vulkan() {
    assert_eq!(
        check(LINUX, &[card(Some("gfx906"))], &all_libs, &all_libs),
        blocked("the ROCm engine doesn't support gfx906")
    );
    assert_eq!(
        check(LINUX, &[card(None)], &all_libs, &all_libs),
        blocked("the architecture of AMD Radeon GPU is unknown")
    );
    // One card it can't use is enough: a model may be split over both.
    assert_eq!(
        check(
            LINUX,
            &[card(Some("gfx1100")), card(Some("gfx906"))],
            &all_libs,
            &all_libs
        ),
        blocked("the ROCm engine doesn't support gfx906")
    );
}

#[test]
fn only_the_discrete_cards_decide() {
    assert_eq!(ready(&[igpu(), card(Some("gfx1201"))]).gfx_override, None);
    assert_eq!(
        check(LINUX, &[igpu()], &all_libs, &all_libs),
        Check::NotForThisComputer
    );
    let nvidia = Gpu {
        vendor: GpuVendor::Nvidia,
        gfx: None,
        ..card(None)
    };
    assert_eq!(
        check(
            LINUX,
            &[card(Some("gfx1100")), nvidia],
            &all_libs,
            &all_libs
        ),
        Check::NotForThisComputer
    );
    assert_eq!(
        check(LINUX, &[], &all_libs, &all_libs),
        Check::NotForThisComputer
    );
}

#[test]
fn a_missing_rocm_library_is_named() {
    let no_blas = |n: &str| n != "librocblas.so.5";
    assert_eq!(
        check(LINUX, &[card(Some("gfx1201"))], &no_blas, &all_libs),
        blocked("ROCm isn't installed (missing librocblas.so.5)")
    );
}

#[test]
fn a_rocm_install_without_the_cards_kernels_is_not_used() {
    let only_1100 = |gfx: &str| gfx == "gfx1100";
    assert_eq!(
        check(
            LINUX,
            &[card(Some("gfx1100")), card(Some("gfx1201"))],
            &all_libs,
            &only_1100
        ),
        blocked("the installed ROCm has no kernels for gfx1201")
    );
}

#[test]
fn a_card_the_installed_rocm_lacks_runs_as_its_allow_listed_one() {
    let only_1030 = |gfx: &str| gfx == "gfx1030";
    let run_as = |gfx| match check(LINUX, &[card(Some(gfx))], &all_libs, &only_1030) {
        Check::Ready(c) => Ok(c.gfx_override),
        Check::Blocked(why) => Err(why),
        Check::NotForThisComputer => panic!("{gfx}"),
    };
    assert_eq!(run_as("gfx1030"), Ok(None));
    assert_eq!(run_as("gfx1031"), Ok(Some("10.3.0".into())));
    // What it would run as is missing too.
    assert_eq!(
        run_as("gfx1101"),
        Err("the installed ROCm has no kernels for gfx1101".into())
    );
}

#[test]
fn platforms_without_a_measured_rocm_build_have_nothing_to_compare() {
    for key in ["windows-x86_64", "linux-aarch64", "macos-aarch64"] {
        assert_eq!(
            check(key, &[card(Some("gfx1201"))], &all_libs, &all_libs),
            Check::NotForThisComputer,
            "{key}"
        );
    }
}

#[test]
fn every_allow_listed_override_names_an_architecture_the_build_has() {
    let cards = rd::variant_gpus(LINUX, "rocm").unwrap();
    let got: Vec<(&str, String)> = cards
        .gfx_override
        .iter()
        .map(|(gfx, v)| (gfx.as_str(), override_target(v).unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            ("gfx1031", "gfx1030".to_string()),
            ("gfx1032", "gfx1030".to_string()),
            ("gfx1034", "gfx1030".to_string()),
            ("gfx1101", "gfx1100".to_string()),
            ("gfx1102", "gfx1100".to_string()),
        ]
    );
    assert!(got.iter().all(|(_, target)| cards.gfx.contains(target)));
    assert_eq!(override_target("11.0"), None);
}

#[test]
fn an_override_is_used_only_from_the_allow_list_and_for_every_card() {
    let build = rd::VariantGpus {
        gfx: vec!["gfx1030".into(), "gfx1100".into()],
        gfx_override: [("gfx1031", "10.3.0"), ("gfx1201", "12.0.0")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .into(),
        measure_first: true,
    };
    let get = |cards: &[&str]| {
        let gpus: Vec<Gpu> = cards.iter().map(|g| card(Some(g))).collect();
        gfx_override(&build, &gpus.iter().collect::<Vec<_>>(), &all_libs)
    };
    assert_eq!(get(&["gfx1030"]), Ok(None));
    assert_eq!(get(&["gfx1031"]), Ok(Some("10.3.0".into())));
    assert_eq!(get(&["gfx1031", "gfx1031"]), Ok(Some("10.3.0".into())));
    // Not on the list.
    assert_eq!(
        get(&["gfx1032"]),
        Err("the ROCm engine doesn't support gfx1032".into())
    );
    // On the list, but the build lacks what it would run as.
    assert_eq!(
        get(&["gfx1201"]),
        Err("the ROCm engine doesn't support gfx1201".into())
    );
    // The override would break the card that doesn't need it.
    assert_eq!(
        get(&["gfx1031", "gfx1100"]),
        Err("these cards need different ROCm settings".into())
    );
}

#[test]
fn rocm_must_be_clearly_faster_over_a_whole_turn() {
    // 1000/1000 + 256/50 = 6.12 s against 1000/2000 + 256/50 = 5.62 s.
    assert!(rocm_wins(
        speed(50.0, Some(1_000.0)),
        speed(50.0, Some(2_000.0))
    ));
    // 4% faster is noise.
    assert!(!rocm_wins(speed(50.0, None), speed(52.0, None)));
    assert!(rocm_wins(speed(50.0, None), speed(53.0, None)));
    // Writes faster, but reads the prompt so slowly that the turn is longer.
    assert!(!rocm_wins(
        speed(50.0, Some(2_000.0)),
        speed(60.0, Some(300.0))
    ));
    // A reading speed only one engine reported isn't compared.
    assert!(!rocm_wins(speed(50.0, Some(10.0)), speed(50.0, None)));
    for bad in [0.0, f64::NAN, f64::INFINITY] {
        assert!(!rocm_wins(speed(50.0, None), speed(bad, None)), "{bad}");
    }
}

#[test]
fn the_median_run_counts() {
    let runs = vec![speed(90.0, None), speed(10.0, None), speed(40.0, None)];
    assert_eq!(median(runs), Some(speed(40.0, None)));
    assert_eq!(
        median(vec![speed(9.0, None), speed(7.0, None)]),
        Some(speed(7.0, None))
    );
    assert_eq!(median(vec![]), None);
}

fn comparison(setup: &str, rocm: Option<Speed>, problem: Option<&str>) -> Comparison {
    Comparison {
        setup: setup.into(),
        model: "model.gguf".into(),
        at_ms: 1,
        vulkan: speed(50.4, None),
        rocm,
        problem: problem.map(String::from),
    }
}

#[test]
fn the_result_line_names_the_engine_in_use() {
    assert_eq!(
        comparison("s", Some(speed(70.0, None)), None).line(),
        "Using ROCm: 70 tokens/s, Vulkan 50 tokens/s."
    );
    assert_eq!(
        comparison("s", Some(speed(51.0, None)), None).line(),
        "Using Vulkan: 50 tokens/s, ROCm 51 tokens/s."
    );
    assert_eq!(
        comparison("s", None, Some("it ran on the CPU.")).line(),
        "Using Vulkan: 50 tokens/s. ROCm didn't work: it ran on the CPU."
    );
}

#[test]
fn a_launch_uses_rocm_only_after_it_won_on_this_same_setup() {
    let config = std::env::temp_dir().join(format!("rocm-choice-{}", std::process::id()));
    let _ = fs::remove_dir_all(&config);
    let bin = rd::bin_dir(&rocm_dir(&config));
    fs::create_dir_all(&bin).unwrap();
    let server = rd::server_path(&rocm_dir(&config));
    fs::write(&server, "engine").unwrap();
    fs::write(
        bin.join("engine.json"),
        r#"{"version":"b13468","variant":"rocm"}"#,
    )
    .unwrap();
    let check = check(LINUX, &[card(Some("gfx1201"))], &all_libs, &all_libs);

    // Installed but never compared.
    assert_eq!(chosen(&config, &check, "here", 0), None);
    // Compared, and Vulkan stayed ahead.
    save(&config, &comparison("here", Some(speed(51.0, None)), None)).unwrap();
    assert_eq!(chosen(&config, &check, "here", 0), None);
    // ROCm won.
    save(&config, &comparison("here", Some(speed(70.0, None)), None)).unwrap();
    assert_eq!(chosen(&config, &check, "here", 13_468), Some(server));
    // A model that needs a newer engine.
    assert_eq!(chosen(&config, &check, "here", 13_469), None);
    // Another card, driver or engine since.
    assert_eq!(chosen(&config, &check, "there", 0), None);
    // ROCm was uninstalled.
    assert_eq!(
        chosen(&config, &blocked("ROCm isn't installed"), "here", 0),
        None
    );
    // An engine from another build in the folder.
    fs::write(
        bin.join("engine.json"),
        r#"{"version":"b13000","variant":"rocm"}"#,
    )
    .unwrap();
    assert_eq!(chosen(&config, &check, "here", 0), None);
    let _ = fs::remove_dir_all(&config);
}

#[test]
fn a_new_card_or_engine_changes_the_setup_and_an_igpu_does_not() {
    let rocm = ready(&[card(Some("gfx1201"))]).manifest;
    let key = |gpus: &[Gpu], build| setup_key(gpus, Some(build), &rocm);
    let one = [card(Some("gfx1201"))];
    let base = key(&one, 13_695);
    assert!(
        base.starts_with("0x7550/gfx1201/amdgpu (kernel)|vulkan b13695|rocm b13468|"),
        "{base}"
    );
    assert_eq!(key(&[igpu(), card(Some("gfx1201"))], 13_695), base);
    assert_ne!(key(&one, 13_700), base);
    assert_ne!(key(&[card(Some("gfx1100"))], 13_695), base);
}
