use super::*;

const E2B: &str = "Huihui-gemma-4-E2B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
const G12B: &str = "Huihui-gemma-4-12B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
const G26B: &str = "Huihui-gemma-4-26B-A4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
const G26B_MTP: &str = "Huihui-gemma-4-26B-A4B-it-abliterated-MTP-BF16.gguf";

/// Lines of llama.cpp b11602's `llama-server --help` (pinned before b12017).
const B11602_HELP: &str = "\
--spec-draft-n-max N                    number of tokens to draft for speculative decoding (default: 3)
                                        (env: LLAMA_ARG_SPEC_DRAFT_N_MAX)
--spec-draft-ngl, -ngld, --gpu-layers-draft, --n-gpu-layers-draft N
                                        max. number of draft model layers to store in VRAM, either an exact
                                        number, 'auto', or 'all' (default: auto)
--spec-draft-model, -md, --model-draft FNAME
                                        draft model for speculative decoding (default: unused)
--spec-type none,draft-simple,draft-eagle3,draft-mtp,draft-dflash,draft-dspark,ngram-simple
                                        comma-separated list of types of speculative decoding to use (default:
                                        none)
--spec-ngram-map-k4v-min-hits N         minimum hits for ngram-map-k4v speculative decoding (default: 1)
--draft, --draft-n, --draft-max N       the argument has been removed. use --spec-draft-n-max or
                                        --spec-ngram-mod-n-max
--draft-min, --draft-n-min N            the argument has been removed. use --spec-draft-n-min or
";

/// The whole `llama-server --help` of llama.cpp b12017 (pinned before b12963).
const B12017_HELP: &str = include_str!("../tests/fixtures/llama_server_help_b12017.txt");

/// The whole `llama-server --help` of llama.cpp b12963 (pinned before b13368 /
/// v1.2.0; b12977 printed the same text).
const B12963_HELP: &str = include_str!("../tests/fixtures/llama_server_help_b12963.txt");
/// The pinned engine's `llama-server --help` (b13368 / llama.cpp v1.2.0).
const B13368_HELP: &str = include_str!("../tests/fixtures/llama_server_help_b13368.txt");

/// Captured from the managed b13695 Linux Vulkan binary (trailing whitespace trimmed).
const B13695_HELP: &str = include_str!("../tests/fixtures/llama_server_help_b13695.txt");

#[test]
fn b13695_prefers_live_spec_flags_for_mtp() {
    let f = parse_help(B13695_HELP);
    assert_eq!(f.model.as_deref(), Some("--spec-draft-model"));
    assert_eq!(f.ngl.as_deref(), Some("--spec-draft-ngl"));
    assert_eq!(f.max.as_deref(), Some("--spec-draft-n-max"));
    assert_eq!(f.spec_type.as_deref(), Some("--spec-type"));
    assert!(f.supports(DraftKind::Mtp) && f.supports(DraftKind::Simple));
    let flags = help_flags(B13695_HELP);
    assert_eq!(flags.get("--draft-max"), Some(&true));
    assert_eq!(flags.get("--spec-draft-n-max"), Some(&false));
}

/// An older engine, before `--spec-*`.
const OLD_HELP: &str = "\
-md,   --model-draft FNAME              draft model for speculative decoding (default: unused)
-ngld, --gpu-layers-draft, --n-gpu-layers-draft N
                                        number of layers to store in VRAM for the draft model
--draft-max, --draft, --draft-n N       number of tokens to draft for speculative decoding (default: 16)
";

#[test]
fn b11602_uses_the_spec_flags_and_skips_removed_ones() {
    let f = parse_help(B11602_HELP);
    assert_eq!(
        f,
        DraftFlags {
            model: Some("--spec-draft-model".into()),
            ngl: Some("--spec-draft-ngl".into()),
            max: Some("--spec-draft-n-max".into()),
            spec_type: Some("--spec-type".into()),
            kinds: [
                "none",
                "draft-simple",
                "draft-eagle3",
                "draft-mtp",
                "draft-dflash",
                "draft-dspark",
                "ngram-simple"
            ]
            .map(String::from)
            .to_vec(),
        }
    );
    assert!(f.supports(DraftKind::Simple));
    assert!(f.supports(DraftKind::Dflash));
    assert!(f.supports(DraftKind::Mtp));
}

#[test]
fn b12017_drafts_with_the_spec_flags_and_lists_every_kind() {
    let f = parse_help(B12017_HELP);
    assert_eq!(
        f,
        DraftFlags {
            model: Some("--spec-draft-model".into()),
            ngl: Some("--spec-draft-ngl".into()),
            max: Some("--spec-draft-n-max".into()),
            spec_type: Some("--spec-type".into()),
            kinds: [
                "none",
                "draft-simple",
                "draft-eagle3",
                "draft-mtp",
                "draft-dflash",
                "draft-dspark",
                "ngram-simple",
                "ngram-map-k",
                "ngram-map-k4v",
                "ngram-mod",
                "ngram-cache"
            ]
            .map(String::from)
            .to_vec(),
        }
    );
    assert!(f.supports(DraftKind::Simple));
    assert!(f.supports(DraftKind::Dflash));
    assert!(f.supports(DraftKind::Mtp));
}

#[test]
fn b12017_help_marks_the_removed_and_deprecated_flags() {
    let all = help_flags(B12017_HELP);
    let retired: Vec<&str> = all
        .iter()
        .filter(|(_, r)| **r)
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(
        retired,
        [
            "--defrag-thold",
            "--draft",
            "--draft-max",
            "--draft-min",
            "--draft-n",
            "--draft-n-min",
            "--spec-ngram-min-hits",
            "--spec-ngram-size-m",
            "--spec-ngram-size-n",
            "-dt"
        ]
    );
    // The flags the draft picks use are live; section rules name nothing.
    for live in [
        "--spec-draft-model",
        "--spec-draft-ngl",
        "--spec-draft-n-max",
        "--spec-type",
        "--reasoning-effort",
        "--api-key",
    ] {
        assert_eq!(all.get(live), Some(&false), "{live}");
    }
    assert!(!all.keys().any(|n| n.starts_with("---")));
    let f = parse_help(B12017_HELP);
    for picked in [&f.model, &f.ngl, &f.max, &f.spec_type] {
        let name = picked.as_deref().expect("picked");
        assert_eq!(all.get(name), Some(&false), "{name}");
    }
}

#[test]
fn b13368_drafts_with_the_spec_flags_and_lists_every_kind() {
    let f = parse_help(B13368_HELP);
    assert_eq!(
        f,
        DraftFlags {
            model: Some("--spec-draft-model".into()),
            ngl: Some("--spec-draft-ngl".into()),
            max: Some("--spec-draft-n-max".into()),
            spec_type: Some("--spec-type".into()),
            kinds: [
                "none",
                "draft-simple",
                "draft-eagle3",
                "draft-mtp",
                "draft-dflash",
                "draft-dspark",
                "draft-dflash2",
                "draft-lilicorr",
                "ngram-simple",
                "ngram-map-k",
                "ngram-map-k4v",
                "ngram-mod",
                "ngram-cache"
            ]
            .map(String::from)
            .to_vec(),
        }
    );
    assert!(f.supports(DraftKind::Simple));
    assert!(f.supports(DraftKind::Dflash));
    assert!(f.supports(DraftKind::Mtp));
}

#[test]
fn b12963_drafts_with_the_spec_flags_and_lists_every_kind() {
    let f = parse_help(B12963_HELP);
    assert_eq!(
        f,
        DraftFlags {
            model: Some("--spec-draft-model".into()),
            ngl: Some("--spec-draft-ngl".into()),
            max: Some("--spec-draft-n-max".into()),
            spec_type: Some("--spec-type".into()),
            kinds: [
                "none",
                "draft-simple",
                "draft-eagle3",
                "draft-mtp",
                "draft-dflash",
                "draft-dspark",
                "draft-dflash2",
                "draft-lilicorr",
                "ngram-simple",
                "ngram-map-k",
                "ngram-map-k4v",
                "ngram-mod",
                "ngram-cache"
            ]
            .map(String::from)
            .to_vec(),
        }
    );
    assert!(f.supports(DraftKind::Simple));
    assert!(f.supports(DraftKind::Dflash));
    assert!(f.supports(DraftKind::Mtp));
}

#[test]
fn b12963_help_lists_the_new_flags_live_and_the_removed_ones_retired() {
    let all = help_flags(B12963_HELP);
    for live in [
        "--lazy-mode",
        "--ple",
        "--fit",
        "--n-cpu-moe",
        "--moe-cache-mib",
        "--chat-template-file",
        "--spec-draft-model",
        "--spec-draft-ngl",
        "--spec-draft-n-max",
        "--spec-type",
        "--reasoning-effort",
        "--api-key",
    ] {
        assert_eq!(all.get(live), Some(&false), "{live}");
    }
    let retired: Vec<&str> = all
        .iter()
        .filter(|(_, r)| **r)
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(
        retired,
        [
            "--draft",
            "--draft-max",
            "--draft-min",
            "--draft-n",
            "--draft-n-min",
            "--spec-ngram-min-hits",
            "--spec-ngram-size-m",
            "--spec-ngram-size-n"
        ]
    );
    // b12963 dropped `--defrag-thold` outright.
    assert_eq!(all.get("--defrag-thold"), None);
    assert!(!all.keys().any(|n| n.starts_with("---")));
}

#[test]
fn a_notice_further_down_the_description_still_retires_the_flag() {
    let help = "\
--old-thing N                           what it did
                                        (env: LLAMA_ARG_OLD)
                                        the argument has been removed. use --new-thing
--new-thing N                           what it does
";
    assert_eq!(
        help_flags(help).into_iter().collect::<Vec<_>>(),
        [
            ("--new-thing".to_string(), false),
            ("--old-thing".to_string(), true)
        ]
    );
}

#[test]
fn an_older_engine_drafts_with_md_only() {
    let f = parse_help(OLD_HELP);
    assert_eq!(f.model.as_deref(), Some("--model-draft"));
    assert_eq!(f.ngl.as_deref(), Some("--gpu-layers-draft"));
    assert_eq!(f.max.as_deref(), Some("--draft-max"));
    assert_eq!(f.spec_type, None);
    assert!(f.supports(DraftKind::Simple));
    assert!(!f.supports(DraftKind::Dflash));
    assert!(!f.supports(DraftKind::Mtp));
    let none = parse_help("--threads N   threads\n");
    assert_eq!(none, DraftFlags::default());
    assert!(!none.supports(DraftKind::Simple));
}

#[test]
fn every_gemma_pairs_with_its_own_mtp_heads() {
    let got: Vec<(&str, &str, DraftKind)> = pairs()
        .iter()
        .filter(|p| p.target.id.starts_with("gemma-4-"))
        .map(|p| (p.target.id, p.drafter.id, p.kind))
        .collect();
    // The other makers' small same-tokenizer drafters are plain drafts.
    // Qwen3.6 drafts with its own MTP heads file.
    let others: Vec<(&str, DraftKind)> = pairs()
        .iter()
        .filter(|p| !p.target.id.starts_with("gemma-4-"))
        .map(|p| (p.target.id, p.kind))
        .collect();
    let simple: Vec<&str> = others
        .iter()
        .filter(|(_, k)| *k == DraftKind::Simple)
        .map(|(id, _)| *id)
        .collect();
    let mtp: Vec<(&str, &str)> = pairs()
        .iter()
        .filter(|p| p.target.id.starts_with("qwen3.6-"))
        .map(|p| (p.target.id, p.drafter.id))
        .collect();
    // Curated non-Gemma pairs: Simple same-vocab drafters, Qwen4 MTP, and
    // Muse Glimmer 1.5 DFlash and Lightning MTP. Cascade replaces the
    // old Qwen3-Coder slot but has no compatible draft heads.
    assert_eq!(others.len(), 8, "{others:?}");
    assert_eq!(simple.len(), 5, "{others:?}");
    assert!(
        others
            .iter()
            .any(|(id, k)| *id == "muse-glimmer-1.5-30b-q4_k" && *k == DraftKind::Dflash),
        "{others:?}"
    );
    let qwen4_mtp: Vec<(&str, &str)> = pairs()
        .iter()
        .filter(|p| p.target.id.starts_with("qwen4-35b-a3b-"))
        .map(|p| (p.target.id, p.drafter.id))
        .collect();
    assert_eq!(
        qwen4_mtp,
        vec![("qwen4-35b-a3b-uncensored-q4_k_m", "qwen4-35b-a3b-mtp")]
    );
    assert_eq!(mtp, Vec::<(&str, &str)>::new());
    let m = |id| local_setup::model_by_id(id).unwrap();
    let lightning = m("nvidia-nemotron3.5-lightning-30b-a3b-q4_0");
    let heads = m("nvidia-nemotron3.5-lightning-30b-a3b-mtp");
    assert_eq!(compatible(lightning, heads), Ok(()));
    assert_eq!(DraftKind::of(heads), DraftKind::Mtp);
    // Same tokenizer family does not authorize heads on another model.
    let other = LocalModel {
        id: "other-nemotron",
        ..*lightning
    };
    assert_eq!(compatible(&other, heads), Err(Mismatch::OtherModelsHeads));
    let want: Vec<(&str, &str, DraftKind)> = ["26b-a4b", "e4b", "e2b"]
        .iter()
        .map(|s| {
            let t = format!("gemma-4-{s}-it-abliterated-q4_k").leak() as &str;
            let d = format!("gemma-4-{s}-it-abliterated-mtp").leak() as &str;
            (t, d, DraftKind::Mtp)
        })
        .collect();
    assert_eq!(got, want);
    assert_eq!(pair_for_file(G12B), None);
    let e2b = pair_for_file(E2B).expect("even the smallest drafts");
    assert_eq!(
        pair_for_file(e2b.drafter.file),
        None,
        "a drafter has no drafter"
    );
    // A stock Gemma 4 file is not a catalog model, so it has no catalog pair.
    assert_eq!(pair_for_file("gemma-4-12B-it-Q4_K_M.gguf"), None);
    assert_eq!(pair_for_file("qwen2.5-7b-instruct-q4_k_m.gguf"), None);
    // A drafter row whose id says DFlash drafts as DFlash.
    let e2b = crate::local_setup::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
    let dflash = LocalModel {
        id: "test-dflash-drafter",
        ..*e2b
    };
    assert_eq!(DraftKind::of(e2b), DraftKind::Simple);
    assert_eq!(DraftKind::of(&dflash), DraftKind::Dflash);
    assert_eq!(DraftKind::Simple.spec_type(), "draft-simple");
    assert_eq!(DraftKind::Dflash.spec_type(), "draft-dflash");
    assert_eq!(DraftKind::Mtp.spec_type(), "draft-mtp");
}

#[test]
fn the_tokenizer_gate_needs_two_equal_hashes() {
    assert!(same_tokenizer(Some("ab"), Some("ab")));
    assert!(!same_tokenizer(Some("ab"), Some("cd")));
    assert!(!same_tokenizer(None, Some("ab")));
    assert!(!same_tokenizer(None, None));
}

#[test]
fn the_bench_keeps_a_drafter_at_40_percent_and_10_percent_faster() {
    let plain = Timing {
        tok_s: 20.0,
        drafted: 0,
        accepted: 0,
        ..Default::default()
    };
    let fast = Timing {
        tok_s: 28.0,
        drafted: 200,
        accepted: 124,
        ..Default::default()
    };
    let v = judge(&plain, &fast);
    assert!(v.keep);
    assert!((v.acceptance - 0.62).abs() < 1e-9);
    assert!((v.gain - 1.4).abs() < 1e-9);
    assert_eq!(
        verdict_line("Gemma 4 E2B", &v),
        "Gemma 4 E2B made replies 1.4× as fast (62% of its guesses were kept), so it stays on."
    );
    // Accepted often but barely faster.
    let flat = judge(
        &plain,
        &Timing {
            tok_s: 21.0,
            drafted: 200,
            accepted: 150,
            ..Default::default()
        },
    );
    assert!(!flat.keep);
    assert_eq!(
        verdict_line("Gemma 4 E2B", &flat),
        "Gemma 4 E2B made replies 1.1× as fast with 75% of its guesses kept, so Nyx Agent left it off."
    );
    // Faster, but under 40% accepted.
    let wild = judge(
        &plain,
        &Timing {
            tok_s: 30.0,
            drafted: 200,
            accepted: 70,
            ..Default::default()
        },
    );
    assert!(!wild.keep);
    // Exactly at both bars.
    let edge = judge(
        &plain,
        &Timing {
            tok_s: 22.0,
            drafted: 100,
            accepted: 40,
            ..Default::default()
        },
    );
    assert!(edge.keep, "{edge:?}");
    // Nothing drafted is nothing accepted.
    assert!(!judge(&plain, &plain).keep);
}

#[test]
fn timings_come_from_the_servers_reply() {
    let body = r#"{"choices":[{"message":{"content":"hi"}}],"timings":{"prompt_n":40,"cache_n":10,"predicted_n":128,"predicted_per_second":31.5,"draft_n":96,"draft_n_accepted":61}}"#;
    assert_eq!(
        parse_timings(body),
        Some(Timing {
            tok_s: 31.5,
            drafted: 96,
            accepted: 61,
            reply_tokens: 128,
            context_tokens: 50,
        })
    );
    assert_eq!(
        parse_timings(r#"{"timings":{"predicted_per_second":12.0}}"#),
        Some(Timing {
            tok_s: 12.0,
            drafted: 0,
            accepted: 0,
            ..Default::default()
        })
    );
    assert_eq!(parse_timings(r#"{"choices":[]}"#), None);
}

#[test]
fn verdicts_are_kept_per_device_and_pair() {
    let dir = std::env::temp_dir().join(format!("grokhub-draft-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(load_verdicts(&dir).is_empty());
    let key = verdict_key(
        "cuda:RTX 4070",
        "gemma-4-12B-it-Q4_K_M.gguf",
        "gemma-4-E2B-it-Q4_K_M.gguf",
    );
    assert_eq!(
        key,
        "cuda:RTX 4070|gemma-4-12B-it-Q4_K_M.gguf|gemma-4-E2B-it-Q4_K_M.gguf"
    );
    let v = Verdict {
        keep: true,
        acceptance: 0.6,
        gain: 1.3,
        retest_at: None,
        plain_tok_s: None,
    };
    save_verdict(&dir, &key, v).unwrap();
    save_verdict(&dir, "cpu|a|b", Verdict { keep: false, ..v }).unwrap();
    let all = load_verdicts(&dir);
    assert_eq!(all.get(&key), Some(&v));
    assert_eq!(all.get("cpu|a|b").map(|v| v.keep), Some(false));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn decide_checks_engine_then_tokenizer_then_the_verdict_then_room() {
    let ok = Check {
        engine_ok: true,
        tokenizer_ok: true,
        fits: true,
        verdict: Some(true),
    };
    assert_eq!(decide(ok), Decision::On);
    assert_eq!(
        decide(Check {
            verdict: None,
            ..ok
        }),
        Decision::NeedsTest
    );
    assert_eq!(
        decide(Check {
            verdict: Some(false),
            ..ok
        }),
        Decision::Off("the speed test found the draft model didn't help")
    );
    // A pair that doesn't fit refuses the model, tested or not.
    assert_eq!(decide(Check { fits: false, ..ok }), Decision::NoRoom);
    assert_eq!(
        decide(Check {
            fits: false,
            verdict: None,
            ..ok
        }),
        Decision::NoRoom
    );
    // A pair the speed test turned off needs no room: the model runs alone.
    assert_eq!(
        decide(Check {
            fits: false,
            verdict: Some(false),
            ..ok
        }),
        Decision::Off("the speed test found the draft model didn't help")
    );
    assert_eq!(
        decide(Check {
            tokenizer_ok: false,
            fits: false,
            ..ok
        }),
        Decision::Off("the draft model's tokenizer doesn't match the model")
    );
    assert_eq!(
        decide(Check {
            engine_ok: false,
            tokenizer_ok: false,
            ..ok
        }),
        Decision::Off("this engine can't run a draft model")
    );
}

#[test]
fn a_pair_needs_the_model_and_its_drafter_when_it_launches_with_it() {
    let m = |id: &str| local_setup::model_by_id(id).expect("catalog model");
    let g26 = m("gemma-4-26b-a4b-it-abliterated-q4_k");
    assert_eq!(pair_mb(g26, false), 17_400);
    assert_eq!(
        pair_mb(g26, true),
        17_400 + m("gemma-4-26b-a4b-it-abliterated-mtp").run_mb
    );
    let e4b = m("gemma-4-e4b-it-abliterated-q4_k");
    assert_eq!((pair_mb(e4b, false), pair_mb(e4b, true)), (5_868, 6_288));
    let e2b = m("gemma-4-e2b-it-abliterated-q4_k");
    assert_eq!((pair_mb(e2b, false), pair_mb(e2b, true)), (3_888, 4_307));
    // Qwen4 Uncensored's MTP heads add their run_mb.
    let q4u = m("qwen4-35b-a3b-uncensored-q4_k_m");
    assert_eq!(
        (pair_mb(q4u, false), pair_mb(q4u, true)),
        (q4u.run_mb, q4u.run_mb + m("qwen4-35b-a3b-mtp").run_mb)
    );
    // Lightning MTP uses separate memory, not folded into target run_mb.
    let solo = m("nvidia-nemotron3.5-lightning-30b-a3b-q4_0");
    assert_eq!(
        (pair_mb(solo, false), pair_mb(solo, true)),
        (19_200, 19_200 + 1_650)
    );
}

#[test]
fn a_drafter_is_offered_until_it_is_downloaded() {
    let dir = std::env::temp_dir().join(format!("grokhub-drafters-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        offer(G26B, &dir).map(|m| m.id),
        Some("gemma-4-26b-a4b-it-abliterated-mtp")
    );
    assert_eq!(offer(G26B_MTP, &dir), None, "a drafter isn't offered one");
    // A stock Gemma 4 file left from an older catalog is offered nothing.
    assert_eq!(offer("gemma-4-26B-A4B-it-Q4_K_M.gguf", &dir), None);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(G26B_MTP), b"x").unwrap();
    assert_eq!(offer(G26B, &dir), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn drafter_dirs_search_beside_then_shared_root_then_old_folder() {
    let model = Path::new("/home/v/LM Studio/gemma/G12.gguf");
    let dirs = drafter_dirs(
        model,
        Some(Path::new("/home/v/GrokHub/models")),
        Some(Path::new("/home/v/.config/GrokHub/models/drafters")),
    );
    assert_eq!(
        dirs,
        vec![
            PathBuf::from("/home/v/LM Studio/gemma/drafters"),
            PathBuf::from("/home/v/GrokHub/models/drafters"),
            PathBuf::from("/home/v/.config/GrokHub/models/drafters"),
        ]
    );
}

#[test]
fn drafter_dirs_drop_repeats_when_the_model_sits_in_the_root() {
    let model = Path::new("/home/v/GrokHub/models/G12.gguf");
    let dirs = drafter_dirs(model, Some(Path::new("/home/v/GrokHub/models")), None);
    assert_eq!(dirs, vec![PathBuf::from("/home/v/GrokHub/models/drafters")]);
}

#[test]
fn live_replies_turn_a_drafter_off_only_after_twenty_poor_ones() {
    let poor = Timing {
        tok_s: 30.0,
        drafted: 100,
        accepted: 30,
        ..Default::default()
    };
    let mut live = Live::default();
    // Replies that drafted nothing don't count.
    let plain = Timing {
        drafted: 0,
        accepted: 0,
        ..poor
    };
    assert_eq!(live.add(&plain, None, 0), None);
    for _ in 1..LIVE_REPLIES {
        assert_eq!(live.add(&poor, None, 0), None);
    }
    let v = live.add(&poor, None, 1_000).expect("off after twenty");
    assert!(!v.keep && (v.acceptance - 0.3).abs() < 1e-9);
    assert_eq!(v.retest_at, Some(1_000 + RETEST_SECS));
    assert!(!v.standing(1_000 + RETEST_SECS), "due for a new test");
    assert!(v.standing(1_000));
    // A good window stays on, and the count starts again.
    let good = Timing {
        accepted: 70,
        ..poor
    };
    for _ in 0..LIVE_REPLIES {
        assert_eq!(live.add(&good, None, 0), None);
    }
}

/// The measured MTP regression: 37.48 tok/s drafted, 45.14 alone.
#[test]
fn a_pair_17_percent_slower_is_a_regression_however_many_guesses_it_kept() {
    let at = |tok_s| Timing {
        tok_s,
        drafted: 100,
        accepted: 77,
        ..Default::default()
    };
    let v = judge(&at(45.14), &at(37.48));
    assert!(!v.keep && v.regressed(), "{v:?}");
    assert_eq!(v.plain_tok_s, Some(45.14));
    assert_eq!(
        verdict_line("Gemma 4 26B heads", &v),
        "Gemma 4 26B heads made replies 17% slower (77% of its guesses were kept), so Nyx Agent turned it off."
    );
    assert!(!judge(&at(100.0), &at(84.0)).regressed(), "16% slower");
    assert!(judge(&at(100.0), &at(83.0)).regressed(), "17% slower");
    // Off for a week, then tested again; other results stand.
    assert_eq!(v.with_retest(1_000).retest_at, Some(605_800));
    assert_eq!(
        judge(&at(45.0), &at(45.0)).with_retest(1_000).retest_at,
        None
    );
    // A pair that never ran has no speed to judge.
    let unmeasured = Verdict { gain: 0.0, ..v };
    assert!(!unmeasured.regressed());
}

#[test]
fn ten_slow_live_replies_turn_a_kept_pair_off_though_its_guesses_are_kept() {
    let slow = Timing {
        tok_s: 37.48,
        drafted: 100,
        accepted: 77,
        reply_tokens: 200,
        context_tokens: 500,
    };
    let mut live = Live::default();
    // Too short, or after a long chat: neither compares with the speed test.
    for other in [
        Timing {
            reply_tokens: 31,
            ..slow
        },
        Timing {
            context_tokens: 2_049,
            ..slow
        },
    ] {
        for _ in 0..9 {
            assert_eq!(live.add(&other, Some(45.14), 0), None);
        }
    }
    let mut live = Live::default();
    for _ in 0..9 {
        assert_eq!(live.add(&slow, Some(45.14), 0), None);
    }
    let v = live
        .add(&slow, Some(45.14), 1_000)
        .expect("off at the tenth");
    assert!(!v.keep && v.regressed(), "{v:?}");
    assert_eq!(v.retest_at, Some(1_000 + RETEST_SECS));
    // As fast as alone, or without a plain speed to compare with, it stays.
    let even = Timing {
        tok_s: 45.14,
        ..slow
    };
    for _ in 0..40 {
        assert_eq!(live.add(&even, Some(45.14), 0), None);
        assert_eq!(live.add(&slow, None, 0), None);
    }
}

#[test]
fn a_verdict_saved_before_retests_still_loads_and_stands() {
    let v: Verdict = serde_json::from_str(r#"{"keep":true,"acceptance":0.6,"gain":1.3}"#).unwrap();
    assert_eq!((v.retest_at, v.plain_tok_s), (None, None));
    assert!(v.standing(u64::MAX));
}

#[test]
fn the_unattended_speed_test_waits_for_a_quiet_machine() {
    let quiet = Quiet {
        calm: true,
        on_battery: false,
        game: false,
        user_idle_secs: Some(AUTO_TEST_IDLE_SECS),
        model_idle_secs: AUTO_TEST_IDLE_SECS,
        in_flight: 0,
        warm_wanted: false,
    };
    assert!(auto_test_due(&quiet, 100, 100));
    // An OS that can't tell input idle time still gets a test.
    assert!(auto_test_due(
        &Quiet {
            user_idle_secs: None,
            ..quiet
        },
        0,
        100
    ));
    for busy in [
        Quiet {
            calm: false,
            ..quiet
        },
        Quiet {
            on_battery: true,
            ..quiet
        },
        Quiet {
            game: true,
            ..quiet
        },
        Quiet {
            user_idle_secs: Some(30),
            ..quiet
        },
        Quiet {
            model_idle_secs: 30,
            ..quiet
        },
        Quiet {
            in_flight: 1,
            ..quiet
        },
        Quiet {
            warm_wanted: true,
            ..quiet
        },
    ] {
        assert!(!auto_test_due(&busy, 0, 100), "{busy:?}");
    }
    assert!(!auto_test_due(&quiet, 101, 100), "not before next_at");
}

#[test]
fn concurrent_verdict_saves_keep_all_entries() {
    let dir = std::env::temp_dir().join(format!("grokhub-draft-conc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let d = dir.clone();
            std::thread::spawn(move || {
                let v = Verdict {
                    keep: i % 2 == 0,
                    acceptance: 0.6,
                    gain: 1.3,
                    retest_at: None,
                    plain_tok_s: None,
                };
                save_verdict(&d, &format!("dev|m{i}|d{i}"), v).unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let all = load_verdicts(&dir);
    assert_eq!(all.len(), 8);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qwen4_pairs_use_their_own_mtp_heads_only_when_the_engine_runs_mtp() {
    let uncensored = local_setup::model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").unwrap();
    let pair = pair_for_file(uncensored.file).expect("uncensored names the pair");
    assert_eq!(
        (pair.drafter.id, pair.kind),
        ("qwen4-35b-a3b-mtp", DraftKind::Mtp)
    );
    assert_eq!(
        pair_mb(pair.target, true),
        pair.target.run_mb
            + local_setup::model_by_id("qwen4-35b-a3b-mtp")
                .unwrap()
                .run_mb
    );
    assert_eq!(pair_mb(pair.target, false), pair.target.run_mb);
    assert!(pair_for_file("Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf").is_none());
    assert!(
        pair_for_file("Qwen4-35B-A3B-VAL-APEX-MiniPlus-V3-Abliterated-00001-of-00002.gguf")
            .is_none()
    );
    let mtp_engine = parse_help(
        "-md,   --model-draft FNAME   draft model\n\
         --spec-type none,draft-simple,draft-mtp   speculative type\n",
    );
    assert!(mtp_engine.supports(DraftKind::Mtp));
    let old_engine = parse_help("-md,   --model-draft FNAME   draft model\n");
    assert!(!old_engine.supports(DraftKind::Mtp));
}

/// Every curated Chat-tab model (12 standard + 5 optional): its draft model, or why not.
const AUDIT: &[(&str, &str, Result<&str, &str>)] = &[
    (
        "qwen3-coder-next-80b-a3b-q4_k_m",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "qwen3-coder-next-80b-a3b-iq4_xs",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "qwen3-coder-next-80b-a3b-ud-iq4_xs",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "qwen4-35b-a3b-uncensored-q4_k_m",
        "qwen3.5",
        Ok("qwen4-35b-a3b-mtp"),
    ),
    (
        "nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m",
        "nemotron-cascade3",
        Err("no draft model shares its vocabulary"),
    ),
    (
        "qwen3.6-35b-a3b-cad-ud-q4_k_m",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "nanbeige4.3-33b-q4_k_m",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "hermes-4.3-36b-heretic-i1-iq4_xs",
        "qwen3",
        Ok("qwen3-0.6b-heretic-drafter-q4_k_m"),
    ),
    (
        "nanbeige4.3-33b-iq4_xs",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "qwen3-coder-30b-a3b-instruct-q4_k_m",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "nvidia-nemotron3.5-lightning-30b-a3b-q4_0",
        "nemotron3.5",
        Ok("nvidia-nemotron3.5-lightning-30b-a3b-mtp"),
    ),
    (
        "gemma-4-26b-a4b-it-abliterated-q4_k",
        "gemma4",
        Ok("gemma-4-26b-a4b-it-abliterated-mtp"),
    ),
    (
        "muse-glimmer-1.5-30b-q4_k",
        "muse-glimmer",
        Ok("muse-glimmer-1.5-30b-dflash"),
    ),
    (
        "devstral-small2-24b-q4_k_m",
        "mistral-tekken",
        Ok("mistral-ministral3-3b-heretic-drafter-q4_k_m"),
    ),
    (
        "qwen3.6-35b-a3b-cad-ud-iq3_s",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "qwen2.5-coder-14b-instruct-q4_k_m",
        "qwen2",
        Err("no draft model shares its vocabulary"),
    ),
    (
        "nous-hermes4-14b-abliterated-q4_k_m",
        "qwen3",
        Ok("qwen3-0.6b-heretic-drafter-q4_k_m"),
    ),
    (
        "mistral-ministral3-14b-reasoning-q4_k_m",
        "mistral-tekken",
        Ok("mistral-ministral3-3b-heretic-drafter-q4_k_m"),
    ),
    (
        "qwen3.5-9b-cad-q4_k_m",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "mistral-ministral3-8b-reasoning-q4_k_m",
        "mistral-tekken",
        Ok("mistral-ministral3-3b-heretic-drafter-q4_k_m"),
    ),
    (
        "qwen3-vl-8b-instruct-cad-q4_k_m",
        "",
        Err("its vocabulary isn't recorded"),
    ),
    (
        "gemma-4-e4b-it-abliterated-q4_k",
        "gemma4",
        Ok("gemma-4-e4b-it-abliterated-mtp"),
    ),
    (
        "qwen2.5-coder-7b-instruct-q4_k_m",
        "qwen2",
        Err("no draft model shares its vocabulary"),
    ),
    (
        "gemma-4-e2b-it-abliterated-q4_k",
        "gemma4",
        Ok("gemma-4-e2b-it-abliterated-mtp"),
    ),
    ("qwen3-4b-q4_k_m", "", Err("its vocabulary isn't recorded")),
    (
        "qwen2.5-coder-3b-instruct-q4_k_m",
        "qwen2",
        Err("no draft model shares its vocabulary"),
    ),
];

#[test]
fn every_chat_model_drafts_with_its_best_compatible_model_or_names_why_not() {
    let catalog = local_setup::local_models();
    let chat: Vec<&LocalModel> = catalog.iter().filter(|m| m.is_chat()).collect();
    assert_eq!(chat.len(), 26);
    let seen: Vec<(&str, &str, Result<&str, &str>)> = chat
        .iter()
        .map(|m| {
            let best = best_drafter(m, catalog)
                .map(|d| d.id)
                .map_err(NoDraft::reason);
            // The catalog's own column agrees with the rule, and every pair
            // written there is compatible.
            assert_eq!(m.drafter.ok_or(()), best.map_err(|_| ()), "{}", m.id);
            if let Some(d) = m.drafter {
                assert_eq!(
                    compatible(m, local_setup::model_by_id(d).unwrap()),
                    Ok(()),
                    "{}",
                    m.id
                );
            }
            (m.id, m.vocab.unwrap_or(""), best)
        })
        .collect();
    assert_eq!(seen, AUDIT);
    assert_eq!(pairs().len(), 11);
}

#[test]
fn a_drafter_of_another_vocabulary_or_size_or_model_is_refused_with_its_reason() {
    let m = |id| local_setup::model_by_id(id).unwrap();
    let coder = m("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m");
    let qwen3_06 = m("qwen3-0.6b-heretic-drafter-q4_k_m");
    assert_eq!(compatible(coder, qwen3_06), Err(Mismatch::OtherVocab));
    assert_eq!(Mismatch::OtherVocab.reason(), "it uses another vocabulary");
    assert_eq!(
        compatible(coder, m("gemma-4-e2b-it-abliterated-mtp")),
        Err(Mismatch::OtherVocab)
    );
    // The 3B drafter is not smaller than itself when paired as a chat.
    let tiny_draft = m("mistral-ministral3-3b-heretic-drafter-q4_k_m");
    let as_chat = LocalModel {
        kind: crate::local_setup::ModelKind::Chat,
        ..*tiny_draft
    };
    assert_eq!(compatible(&as_chat, tiny_draft), Err(Mismatch::NotSmaller));
    assert_eq!(
        compatible(m("devstral-small2-24b-q4_k_m"), tiny_draft),
        Ok(())
    );
    // MTP heads only fit the weights they were trained on.
    let q4u = m("qwen4-35b-a3b-uncensored-q4_k_m");
    assert_eq!(compatible(q4u, m("qwen4-35b-a3b-mtp")), Ok(()));
    assert_eq!(
        compatible(q4u, m("gemma-4-e2b-it-abliterated-mtp")),
        Err(Mismatch::OtherVocab)
    );
    // Shared Qwen3.5 Simple drafter was removed with Flash-Next; MTP remains.
    assert!(local_setup::model_by_id("qwen3.5-0.8b-heretic-drafter-q4_k_m").is_none());
}

#[test]
fn a_catalog_row_without_a_drafter_gets_the_best_compatible_one() {
    let mut rows: Vec<LocalModel> = local_setup::local_models().to_vec();
    let at = |rows: &[LocalModel], id: &str| rows.iter().position(|m| m.id == id).unwrap();
    let hermes = at(&rows, "nous-hermes4-14b-abliterated-q4_k_m");
    let uncensored = at(&rows, "qwen4-35b-a3b-uncensored-q4_k_m");
    let muse = at(&rows, "muse-glimmer-1.5-30b-q4_k");
    for i in [hermes, uncensored, muse] {
        rows[i].drafter = None;
    }
    auto_pair(&mut rows);
    assert_eq!(
        rows[hermes].drafter,
        Some("qwen3-0.6b-heretic-drafter-q4_k_m")
    );
    // Its own MTP heads are the only remaining Qwen3.5 drafter.
    assert_eq!(rows[uncensored].drafter, Some("qwen4-35b-a3b-mtp"));
    assert_eq!(rows[muse].drafter, Some("muse-glimmer-1.5-30b-dflash"));
    // A row with no vocabulary drafts with nothing.
    rows[hermes].vocab = None;
    assert_eq!(
        best_drafter(&rows[hermes], &rows).map(|d| d.id),
        Err(NoDraft::UnknownVocab)
    );
}
