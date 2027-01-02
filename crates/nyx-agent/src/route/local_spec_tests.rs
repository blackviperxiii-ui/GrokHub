use std::io::{Read, Write};
use std::net::TcpListener;

use super::*;
use crate::route::local_autoconfig::{autoconfig, KvType, Overrides, Placement};
use nyx_core::local_draft::Verdict;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{Backend, CpuInfo, Gpu, GpuVendor, PowerInfo, Thermal};

/// Lines of llama.cpp b11602's `llama-server --help` (pinned before b12017).
const B11602_HELP: &str = "\
--spec-draft-n-max N                    number of tokens to draft for speculative decoding (default: 3)
--spec-draft-ngl, -ngld, --gpu-layers-draft, --n-gpu-layers-draft N
--spec-draft-model, -md, --model-draft FNAME
--spec-type none,draft-simple,draft-eagle3,draft-mtp,draft-dflash
--draft, --draft-n, --draft-max N       the argument has been removed. use --spec-draft-n-max or
";

/// The whole `llama-server --help` of llama.cpp b12017 (pinned before b12963).
const B12017_HELP: &str =
    include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b12017.txt");

/// The whole `llama-server --help` of llama.cpp b12963 (pinned before b13368 /
/// v1.2.0; b12977 printed the same text).
const B12963_HELP: &str =
    include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b12963.txt");
/// The pinned engine's `llama-server --help` (b13368 / llama.cpp v1.2.0).
const B13368_HELP: &str =
    include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13368.txt");

fn nvidia(vram_mb: u64, free: u64) -> Gpu {
    Gpu {
        vendor: GpuVendor::Nvidia,
        name: "NVIDIA GeForce RTX".into(),
        vram_mb,
        free_vram_mb: Some(free),
        integrated: false,
        unified: false,
        driver: "580.95.05".into(),
        device_id: None,
        gfx: None,
    }
}

fn machine(gpus: Vec<Gpu>, ram_mb: u64, free_ram_mb: u64) -> LocalProfile {
    LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus,
        cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb,
        free_ram_mb: Some(free_ram_mb),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: nyx_core::local_profile::DiskKind::Unknown,
        ram_speed_mhz: None,
    }
}

/// Gemma-4-12B-shaped, with a vocabulary hash.
fn gemma_12b(tokenizer: Option<String>) -> GgufMeta {
    GgufMeta {
        arch: "gemma4".into(),
        block_count: 48,
        context_length: 131_072,
        embedding_length: 3_840,
        head_count: 16,
        head_count_kv: 8,
        key_length: 256,
        value_length: 256,
        expert_count: 0,
        expert_bytes: 0,
        file_mb: 7_039,
        tokenizer,
        nextn_layers: 0,
        sliding_window: 0,
        swa_pattern: vec![],
        kv_heads: vec![],
        key_length_swa: 0,
        value_length_swa: 0,
        full_attention_interval: 0,
        ..GgufMeta::default()
    }
}

/// Gemma-4-E2B-shaped: the drafter, with its own KV cache.
fn gemma_e2b() -> GgufMeta {
    GgufMeta {
        arch: "gemma4".into(),
        block_count: 35,
        context_length: 131_072,
        embedding_length: 1_536,
        head_count: 8,
        head_count_kv: 1,
        key_length: 256,
        value_length: 256,
        expert_count: 0,
        expert_bytes: 0,
        file_mb: 3_100,
        tokenizer: None,
        nextn_layers: 0,
        sliding_window: 0,
        swa_pattern: vec![],
        kv_heads: vec![],
        key_length_swa: 0,
        value_length_swa: 0,
        full_attention_interval: 0,
        ..GgufMeta::default()
    }
}

fn args(p: &LocalProfile, meta: &GgufMeta, backend: Backend, state: GovState) -> LaunchArgs {
    autoconfig(p, meta, backend, state, &Overrides::default(), None)
}

#[test]
fn draft_flags_go_out_in_the_engines_own_names() {
    let f = ld::parse_help(B11602_HELP);
    let simple = DraftArgs {
        kind: DraftKind::Simple,
        model: Some(PathBuf::from("/m/drafters/gemma-4-E2B-it-Q4_K_M.gguf")),
        on_gpu: true,
        flags: f.clone(),
    };
    assert_eq!(
        simple.to_args().join(" "),
        "--spec-type draft-simple --spec-draft-model /m/drafters/gemma-4-E2B-it-Q4_K_M.gguf --spec-draft-ngl all --spec-draft-n-max 16"
    );
    let dflash = DraftArgs {
        kind: DraftKind::Dflash,
        model: Some(PathBuf::from("/m/drafters/dflash.gguf")),
        on_gpu: false,
        flags: f.clone(),
    };
    assert_eq!(
        dflash.to_args().join(" "),
        "--spec-type draft-dflash --spec-draft-model /m/drafters/dflash.gguf --spec-draft-ngl 0"
    );
    let mtp = DraftArgs {
        kind: DraftKind::Mtp,
        model: None,
        on_gpu: true,
        flags: f,
    };
    assert_eq!(mtp.to_args().join(" "), "--spec-type draft-mtp");
    let old = ld::parse_help(
        "-md,   --model-draft FNAME   draft model\n-ngld, --gpu-layers-draft N\n--draft-max, --draft, --draft-n N   tokens to draft\n",
    );
    let legacy = DraftArgs {
        kind: DraftKind::Simple,
        model: Some(PathBuf::from("d.gguf")),
        on_gpu: false,
        flags: old,
    };
    assert_eq!(
        legacy.to_args().join(" "),
        "--model-draft d.gguf --gpu-layers-draft 0 --draft-max 16"
    );
    // The draft flags sit just before `--cache-prompt` in the launch.
    let p = machine(vec![nvidia(24_576, 23_000)], 65_536, 48_000);
    let mut a = args(&p, &gemma_12b(None), Backend::Cuda, GovState::Normal);
    a.draft = Some(Box::new(simple));
    let line = a.to_args().join(" ");
    assert!(
        line.ends_with("--spec-draft-ngl all --spec-draft-n-max 16 --cache-prompt"),
        "{line}"
    );
}

#[test]
fn a_drafter_fits_only_beside_a_whole_model_or_on_the_cpu() {
    let meta = gemma_12b(None);
    let e2b = gemma_e2b();
    // 24 GB card: the 12B fits whole at 32k with room for E2B and its cache.
    let big = machine(vec![nvidia(24_576, 24_576)], 65_536, 48_000);
    let a = args(&big, &meta, Backend::Cuda, GovState::Normal);
    assert_eq!((a.ngl, a.ctx, a.kv), (49, 32_768, KvType::Q8));
    assert_eq!(autoconfig::kv_mb(&e2b, a.ctx, a.kv), 595);
    assert_eq!(fits(&big, &meta, &a, GovState::Normal, &e2b), Some(true));
    // At 24,000 MB free both fit, but not with 512 MB to spare.
    let close = machine(vec![nvidia(24_576, 24_000)], 65_536, 48_000);
    let c = args(&close, &meta, Backend::Cuda, GovState::Normal);
    assert_eq!((c.ngl, c.ctx), (49, 32_768));
    assert_eq!(fits(&close, &meta, &c, GovState::Normal, &e2b), None);
    // With less free, E2B's own 595 MB cache tips it over.
    let busy = machine(vec![nvidia(24_576, 23_000)], 65_536, 48_000);
    let b = args(&busy, &meta, Backend::Cuda, GovState::Normal);
    assert_eq!((b.ngl, b.ctx), (49, 32_768));
    assert_eq!(fits(&busy, &meta, &b, GovState::Normal, &e2b), None);
    // Throttle halves the budget: no room for both.
    let t = args(&big, &meta, Backend::Cuda, GovState::Throttle);
    assert_eq!(fits(&big, &meta, &t, GovState::Throttle, &e2b), None);
    // 12 GB laptop card: the 12B alone takes it.
    let laptop = machine(vec![nvidia(12_282, 11_500)], 32_768, 24_000);
    let l = args(&laptop, &meta, Backend::Cuda, GovState::Normal);
    assert_eq!(fits(&laptop, &meta, &l, GovState::Normal, &e2b), None);
    // 6 GB card: part of the model runs on the CPU, so nothing to spare.
    let small = machine(vec![nvidia(6_144, 5_800)], 32_768, 24_000);
    let s = args(&small, &meta, Backend::Cuda, GovState::Normal);
    assert!(s.ngl < s.all_layers, "{s:?}");
    assert_eq!(fits(&small, &meta, &s, GovState::Normal, &e2b), None);
    // CPU only with 64 GB: the drafter sits in RAM too.
    let cpu = machine(vec![], 65_536, 48_000);
    let c = args(&cpu, &meta, Backend::Cpu, GovState::Normal);
    assert_eq!(fits(&cpu, &meta, &c, GovState::Normal, &e2b), Some(false));
    // 8 GB, CPU only: no.
    let low = machine(vec![], 8_192, 5_000);
    let lo = args(&low, &meta, Backend::Cpu, GovState::Normal);
    assert_eq!(fits(&low, &meta, &lo, GovState::Normal, &e2b), None);
}

/// A mixture of experts that keeps some layers' experts in RAM still drafts
/// on the GPU when the launch left the drafter its room.
#[test]
fn a_drafter_fits_beside_a_moe_with_experts_in_ram() {
    let moe = GgufMeta {
        block_count: 30,
        context_length: 262_144,
        expert_count: 128,
        file_mb: 16_018,
        ..gemma_12b(None)
    };
    let e2b = gemma_e2b();
    let card = machine(vec![nvidia(16_384, 15_800)], 65_536, 48_000);
    let pair = autoconfig(
        &card,
        &moe,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        Some(&e2b),
    );
    assert!(pair.fit);
    assert_eq!(
        (
            pair.ngl,
            pair.all_layers,
            pair.n_cpu_moe,
            pair.fallback_offload,
            pair.ctx
        ),
        (31, 31, None, Some((31, Some(25))), 16_384)
    );
    assert_eq!(fits(&card, &moe, &pair, GovState::Normal, &e2b), Some(true));
    // The experts held in RAM must fit there too.
    let tight = machine(vec![nvidia(16_384, 15_800)], 16_384, 6_000);
    let t = autoconfig(
        &tight,
        &moe,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        Some(&e2b),
    );
    assert_eq!(fits(&tight, &moe, &t, GovState::Normal, &e2b), None);
}

/// A GGUF header with a vocabulary, written to `path`.
fn write_gguf(path: &Path, arch: &str, tokens: &[&str], nextn: u32) {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut kv = Vec::new();
    s(&mut kv, "general.architecture");
    kv.extend(8u32.to_le_bytes());
    s(&mut kv, arch);
    s(&mut kv, "tokenizer.ggml.model");
    kv.extend(8u32.to_le_bytes());
    s(&mut kv, "gemma4");
    s(&mut kv, "tokenizer.ggml.tokens");
    kv.extend(9u32.to_le_bytes());
    kv.extend(8u32.to_le_bytes());
    kv.extend((tokens.len() as u64).to_le_bytes());
    for t in tokens {
        s(&mut kv, t);
    }
    s(&mut kv, &format!("{arch}.nextn_predict_layers"));
    kv.extend(4u32.to_le_bytes());
    kv.extend(nextn.to_le_bytes());
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(4u64.to_le_bytes());
    out.extend(kv);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, out).unwrap();
}

const VOCAB: &[&str] = &["<pad>", "<eos>", "<bos>", "hello", "world"];

fn tmp(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("grokhub-spec-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct HomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_home: Option<std::ffi::OsString>,
    prev_profile: Option<std::ffi::OsString>,
}

impl HomeGuard {
    fn set(home: &Path) -> Self {
        let lock = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("HOME");
        let prev_profile = std::env::var_os("USERPROFILE");
        unsafe { std::env::set_var("HOME", home) };
        unsafe { std::env::set_var("USERPROFILE", home) };
        Self {
            _lock: lock,
            prev_home,
            prev_profile,
        }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        for (name, prev) in [
            ("HOME", self.prev_home.take()),
            ("USERPROFILE", self.prev_profile.take()),
        ] {
            match prev {
                Some(v) => unsafe { std::env::set_var(name, v) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
    }
}

struct Rig {
    _home: HomeGuard,
    dir: PathBuf,
    model: PathBuf,
    meta: GgufMeta,
    p: LocalProfile,
    a: LaunchArgs,
    flags: DraftFlags,
}

impl Rig {
    fn new(label: &str, model_file: &str, drafter: Option<(&str, &[&str])>) -> Self {
        let dir = tmp(label);
        let home = HomeGuard::set(&dir);
        let model = dir.join(model_file);
        write_gguf(&model, "gemma4", VOCAB, 0);
        if let Some((file, vocab)) = drafter {
            write_gguf(&dir.join("drafters").join(file), "gemma4", vocab, 0);
        }
        let real = gguf::read_meta(&model).unwrap();
        let meta = gemma_12b(real.tokenizer);
        let p = machine(vec![nvidia(24_576, 23_000)], 65_536, 48_000);
        let a = args(&p, &meta, Backend::Cuda, GovState::Normal);
        Rig {
            _home: home,
            dir,
            model,
            meta,
            p,
            a,
            flags: ld::parse_help(B12963_HELP),
        }
    }

    fn plan(&self, state: GovState) -> Plan {
        plan(&Launch {
            flags: &self.flags,
            model: &self.model,
            meta: &self.meta,
            profile: &self.p,
            state,
            args: &self.a,
            tune_dir: &self.dir,
            device: "NVIDIA GeForce RTX",
        })
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const G12B_FILE: &str = "Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-Q4_K.gguf";
const G12B_MTP: &str = "Huihui-gemma-4-E4B-it-abliterated-MTP-BF16.gguf";

#[test]
fn a_matching_catalog_drafter_loads_only_after_the_speed_test_kept_it() {
    let rig = Rig::new("pair", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let key = format!(
        "{}|{G12B_FILE}|{G12B_MTP}",
        verdict_device("NVIDIA GeForce RTX", &rig.dir)
    );
    let key = key.as_str();
    let heads = DraftArgs {
        kind: DraftKind::Mtp,
        model: Some(rig.dir.join("drafters").join(G12B_MTP)),
        on_gpu: true,
        flags: rig.flags.clone(),
    };
    // Untested, the model starts alone; the speed test runs later.
    let first = rig.plan(GovState::Normal);
    assert_eq!(first.decision, Decision::NeedsTest);
    assert_eq!(first.draft, None);
    assert_eq!(first.key.as_deref(), Some(key));
    assert_eq!(first.name.as_deref(), Some("Gemma 4 E4B draft model"));
    let keep = Verdict {
        keep: true,
        acceptance: 0.6,
        gain: 1.3,
        retest_at: None,
        plain_tok_s: None,
    };
    ld::save_verdict(&rig.dir, key, keep).unwrap();
    let on = rig.plan(GovState::Normal);
    assert_eq!(on.decision, Decision::On);
    assert_eq!(on.draft, Some(heads));
    // The heads file loads as the draft model and drafts four ahead.
    let args = on.draft.unwrap().to_args();
    assert!(args.windows(2).any(|w| w[1] == "draft-mtp"), "{args:?}");
    assert!(
        args.windows(2).any(|w| w[1].ends_with(G12B_MTP)),
        "{args:?}"
    );
    assert!(args.windows(2).any(|w| w[1] == "4"), "{args:?}");
    assert_eq!(rig.plan(GovState::RampUp).decision, Decision::On);
    // Throttle's halved budget leaves no room for the pair: the drafter is
    // off and the model starts alone.
    let throttled = rig.plan(GovState::Throttle);
    assert_eq!(
        (throttled.decision, throttled.draft),
        (
            Decision::Off("the draft model doesn't fit beside the model on this computer"),
            None
        )
    );
    // A speed test forcing the drafter on can't make room for it either.
    set_force(Some(true));
    let forced = rig.plan(GovState::Throttle);
    set_force(None);
    assert_eq!((forced.decision, forced.draft), (throttled.decision, None));
    ld::save_verdict(
        &rig.dir,
        key,
        Verdict {
            keep: false,
            ..keep
        },
    )
    .unwrap();
    assert_eq!(
        rig.plan(GovState::Normal).decision,
        Decision::Off("the speed test found the draft model didn't help")
    );
}

#[test]
fn mtp_heads_skip_the_tokenizer_check_a_separate_drafter_needs() {
    // The heads carry no vocabulary of their own; they're trained for the
    // one model, so a different (or missing) one doesn't refuse them.
    let rig = Rig::new(
        "vocab",
        G12B_FILE,
        Some((G12B_MTP, &["<pad>", "<eos>", "<bos>", "hello", "world!"])),
    );
    assert_eq!(rig.plan(GovState::Normal).decision, Decision::NeedsTest);
}

#[test]
fn a_catalog_drafter_with_an_unreadable_header_is_not_used() {
    let rig = Rig::new("broken", G12B_FILE, None);
    let drafters = rig.dir.join("drafters");
    std::fs::create_dir_all(&drafters).unwrap();
    // Not the catalog's size either, so it isn't a heads file to trust.
    std::fs::write(drafters.join(G12B_MTP), b"not a gguf").unwrap();
    let p = rig.plan(GovState::Normal);
    assert_eq!(p.decision, Decision::Off("no draft model is installed"));
    assert_eq!(p.draft, None);
}

#[test]
fn no_drafter_on_disk_is_never_downloaded_for_you() {
    let rig = Rig::new("none", G12B_FILE, None);
    assert_eq!(
        rig.plan(GovState::Normal).decision,
        Decision::Off("no draft model is installed")
    );
    assert!(!rig.dir.join("drafters").exists());
}

#[test]
fn a_community_model_pairs_with_any_drafter_that_tokenizes_the_same() {
    let rig = Rig::new(
        "community",
        "my-gemma-finetune.Q5_K_M.gguf",
        Some(("someone-e2b.gguf", VOCAB)),
    );
    // An unrelated drafter with another vocabulary sorts first and is skipped.
    write_gguf(
        &rig.dir.join("drafters").join("a-llama-drafter.gguf"),
        "llama",
        &["x"],
        0,
    );
    let p = rig.plan(GovState::Normal);
    assert_eq!(p.decision, Decision::NeedsTest);
    assert_eq!(p.name.as_deref(), Some("someone-e2b.gguf"));
    assert_eq!(
        p.key.as_deref(),
        Some(format!(
            "{}|my-gemma-finetune.Q5_K_M.gguf|someone-e2b.gguf",
            verdict_device("NVIDIA GeForce RTX", &rig.dir)
        ))
        .as_deref()
    );
}

#[test]
fn mtp_heads_draft_without_a_second_file() {
    let mut rig = Rig::new("mtp", G12B_FILE, None);
    rig.meta.nextn_layers = 1;
    let p = rig.plan(GovState::Normal);
    assert_eq!(p.decision, Decision::NeedsTest);
    assert_eq!(p.name.as_deref(), Some("the model's own prediction heads"));
    assert_eq!(
        p.key.as_deref(),
        Some(format!(
            "{}|{G12B_FILE}|mtp",
            verdict_device("NVIDIA GeForce RTX", &rig.dir)
        ))
        .as_deref()
    );
    // An engine without draft-mtp can't use them.
    rig.flags.kinds.retain(|k| k != "draft-mtp");
    assert_eq!(
        rig.plan(GovState::Normal).decision,
        Decision::Off("no draft model is installed")
    );
}

/// A server that answers each request with `body`, `n` times.
fn fake_server(body: &'static str, n: usize) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in l.incoming().take(n) {
            let mut s = stream.unwrap();
            let mut buf = [0u8; 8192];
            let mut got = Vec::new();
            // Read the headers and the JSON body.
            while !String::from_utf8_lossy(&got).contains("\"stream\"") {
                let k = s.read(&mut buf).unwrap();
                if k == 0 {
                    break;
                }
                got.extend(&buf[..k]);
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(reply.as_bytes()).unwrap();
        }
    });
    url
}

#[test]
fn the_speed_test_reads_speed_and_acceptance_from_the_server() {
    let url = fake_server(
        r#"{"choices":[{"message":{"content":"The sky"}}],"timings":{"predicted_n":128,"predicted_per_second":42.5,"draft_n":120,"draft_n_accepted":78}}"#,
        1,
    );
    assert_eq!(
        measure(&url, "sk-abcdefghijklmnopqrstuv"),
        Ok(Timing {
            tok_s: 42.5,
            drafted: 120,
            accepted: 78,
            reply_tokens: 128,
            context_tokens: 0,
        })
    );
    let bare = fake_server(r#"{"choices":[{"message":{"content":"The sky"}}]}"#, 1);
    assert_eq!(
        measure(&bare, "sk-abcdefghijklmnopqrstuv"),
        Err("the server didn't report its speed".into())
    );
}

/// The flags in `args` that `help` doesn't list as live: unknown, removed or
/// deprecated. A value (a number, a path, `all`) is not a flag.
fn not_live(help: &str, args: &[String]) -> Vec<String> {
    let known = ld::help_flags(help);
    args.iter()
        .filter(|a| {
            a.starts_with('-') && a[1..].starts_with(|c: char| c == '-' || c.is_ascii_alphabetic())
        })
        .filter(|a| known.get(a.as_str()) != Some(&false))
        .cloned()
        .collect()
}

#[test]
fn every_launch_flag_is_live_in_the_pinned_engine() {
    for help in [B13368_HELP, B12963_HELP, B12017_HELP] {
        every_launch_flag_is_live_in(help);
    }
}

fn every_launch_flag_is_live_in(help: &str) {
    let flags = ld::parse_help(help);
    let draft = |kind, model: Option<&str>| DraftArgs {
        kind,
        model: model.map(PathBuf::from),
        on_gpu: true,
        flags: flags.clone(),
    };
    let simple = draft(DraftKind::Simple, Some("/m/drafters/e2b.gguf"));
    assert_eq!(
        simple.to_args().join(" "),
        "--spec-type draft-simple --spec-draft-model /m/drafters/e2b.gguf --spec-draft-ngl all --spec-draft-n-max 16"
    );
    // Every optional flag on: MoE offload, batch threads, mlock, a GPU split
    // and each kind of draft.
    let full = |d: DraftArgs| LaunchArgs {
        backend: Backend::Vulkan,
        fit: false,
        placement: Placement::Split,
        ngl: 49,
        all_layers: 49,
        n_cpu_moe: Some(4),
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: 16_384,
        kv: KvType::Q8,
        threads: 8,
        cpu_threads: 8,
        threads_batch: Some(16),
        flash_attn: true,
        load: crate::route::local_load::LoadMode::Locked,
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: Some(vec![3, 1]),
        draft: Some(Box::new(d)),
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    };
    let launches = [
        full(simple),
        full(draft(DraftKind::Dflash, Some("/m/drafters/dflash.gguf"))),
        full(draft(DraftKind::Mtp, None)),
    ];
    let model = Path::new("/m/model.gguf");
    for a in &launches {
        let line = crate::route::local_sidecar::llama_args_with_launch(model, "127.0.0.1", 4711, a);
        assert_eq!(not_live(help, &line), Vec::<String>::new(), "{line:?}");
    }
    assert_eq!(
        crate::route::local_sidecar::llama_args_with_launch(model, "127.0.0.1", 4711, &launches[0])
            .join(" "),
        "-m /m/model.gguf --host 127.0.0.1 --port 4711 --reasoning-format deepseek --jinja -ngl 49 -c 16384 --threads 8 \
--cache-type-k q8_0 --cache-type-v q8_0 --flash-attn on --n-cpu-moe 4 --threads-batch 16 \
--load-mode mmap+mlock --split-mode layer --tensor-split 3,1 --spec-type draft-simple \
--spec-draft-model /m/drafters/e2b.gguf --spec-draft-ngl all --spec-draft-n-max 16 --cache-prompt"
    );
    // The one-shot defaults, with every optional flag on.
    let perf = crate::route::local_perf::RuntimeDefaults {
        n_gpu_layers: 99,
        threads: 8,
        ctx: 8_192,
        flash_attn: true,
        kv_cache_q8: true,
        idle_unload_secs: 600,
    };
    let line = crate::route::local_sidecar::llama_args_with_perf(model, "127.0.0.1", 4711, &perf);
    assert_eq!(
        line.join(" "),
        "-m /m/model.gguf --host 127.0.0.1 --port 4711 --reasoning-format deepseek --jinja -ngl auto --threads 8 -c 8192 \
--flash-attn on --cache-type-k q8_0 --cache-type-v q8_0 --cache-prompt"
    );
    assert_eq!(not_live(help, &line), Vec::<String>::new());
}

#[test]
fn the_flags_b12017_removed_never_go_out() {
    // An older engine's names would still be built for an older engine...
    let old = ld::parse_help(
        "-md,   --model-draft FNAME   draft model\n--draft-max, --draft, --draft-n N   tokens to draft\n",
    );
    let legacy = DraftArgs {
        kind: DraftKind::Simple,
        model: Some(PathBuf::from("d.gguf")),
        on_gpu: false,
        flags: old,
    };
    // ...and b12017 would refuse the draft length (`--model-draft` is still
    // an alias there).
    assert_eq!(not_live(B12017_HELP, &legacy.to_args()), ["--draft-max"]);
    // So would b12963 and the pinned b13368.
    assert_eq!(not_live(B12963_HELP, &legacy.to_args()), ["--draft-max"]);
    assert_eq!(not_live(B13368_HELP, &legacy.to_args()), ["--draft-max"]);
    // The names read from each build's own help are all live there.
    for help in [B12017_HELP, B12963_HELP, B13368_HELP] {
        let pinned = DraftArgs {
            flags: ld::parse_help(help),
            ..legacy.clone()
        };
        assert_eq!(
            pinned.to_args().join(" "),
            "--spec-type draft-simple --spec-draft-model d.gguf --spec-draft-ngl 0 --spec-draft-n-max 16"
        );
    }
}

#[test]
fn a_drafter_in_another_download_folder_still_pairs() {
    // The model sits in another app's folder; the drafter landed in the
    // desktop app's older `{config}/models/drafters`. The plan finds it.
    let mut rig = Rig::new("legacy-folder", G12B_FILE, None);
    let elsewhere = rig.dir.join("lmstudio").join(G12B_FILE);
    write_gguf(&elsewhere, "gemma4", VOCAB, 0);
    rig.model = elsewhere;
    write_gguf(
        &rig.dir.join("models").join("drafters").join(G12B_MTP),
        "gemma4",
        VOCAB,
        0,
    );
    let p = rig.plan(GovState::Normal);
    assert_eq!(p.decision, Decision::NeedsTest);
    assert_eq!(p.name.as_deref(), Some("Gemma 4 E4B draft model"));
}

#[test]
fn live_replies_that_keep_few_guesses_turn_the_drafter_off_until_a_retest() {
    let rig = Rig::new("live", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let key = format!(
        "{}|{G12B_FILE}|{G12B_MTP}",
        verdict_device("NVIDIA GeForce RTX", &rig.dir)
    );
    let key = key.as_str();
    let keep = Verdict {
        keep: true,
        acceptance: 0.6,
        gain: 1.3,
        retest_at: None,
        plain_tok_s: None,
    };
    ld::save_verdict(&rig.dir, key, keep).unwrap();
    let on = rig.plan(GovState::Normal);
    assert_eq!(on.decision, Decision::On);
    launched(&on, &rig.dir);
    assert_eq!(
        draft_status(),
        Some(("Gemma 4 E4B draft model".to_string(), Decision::On))
    );
    let poor = Timing {
        tok_s: 30.0,
        drafted: 40,
        accepted: 8,
        ..Default::default()
    };
    let now = now_secs();
    for _ in 1..ld::LIVE_REPLIES {
        assert_eq!(live_verdict(&poor, now), None);
    }
    let (dir, k, v) = live_verdict(&poor, now).expect("off after the window");
    assert_eq!((dir.as_path(), k.as_str()), (rig.dir.as_path(), key));
    assert_eq!(v.retest_at, Some(now + ld::RETEST_SECS));
    assert_eq!(live_verdict(&poor, now), None, "said once");
    assert_eq!(draft_status().map(|s| s.1), Some(Decision::Off(LIVE_OFF)));
    ld::save_verdict(&rig.dir, key, v).unwrap();
    assert_eq!(rig.plan(GovState::Normal).decision, Decision::Off(LIVE_OFF));
    // Once the retest is due the speed test runs again.
    ld::save_verdict(
        &rig.dir,
        key,
        Verdict {
            retest_at: Some(1),
            ..v
        },
    )
    .unwrap();
    assert_eq!(rig.plan(GovState::Normal).decision, Decision::NeedsTest);
    forget_running();
    assert_eq!(draft_status(), None);
}

#[test]
fn a_refused_pick_times_the_model_that_started_in_its_place_even_once_it_unloaded() {
    use super::super::local_swap::{Hold, Refusals};
    let pick = PathBuf::from("/home/user/models/my-app-12b.gguf");
    let stand_in = PathBuf::from("/home/user/models/my-app-4b.gguf");
    let paths = super::super::local_sidecar::SidecarPaths {
        binary: PathBuf::from("/home/user/bin/llama-server"),
        model: pick.clone(),
    };
    let note = super::super::local_sidecar::note_pick_refused;
    note(&pick, &pick, &Refusals::default());
    assert_eq!(timed_model(&paths), pick);
    // The walk refused the pick and the 4B started; nothing is loaded now
    // (it idle-unloaded), and the 4B is still the one timed.
    let refused = Refusals {
        models: vec![(pick.clone(), Hold::UntilUnload)],
        since_ms: 0,
    };
    note(&pick, &stand_in, &refused);
    assert_eq!(timed_model(&paths), stand_in);
    // The pick loading clears it.
    note(&pick, &pick, &Refusals::default());
    assert_eq!(timed_model(&paths), pick);
    assert_eq!(
        start_line(
            "refusal check",
            "local model file missing: /home/user/m.gguf"
        ),
        "The refusal check couldn't start the model: local model file missing: /home/user/m.gguf"
    );
}

#[test]
fn the_refusal_check_reads_the_reply_not_the_reasoning() {
    let j = r#"{"choices":[{"message":{"role":"assistant","content":"  Use kill -9.  ","reasoning_content":"I can't..."}}]}"#;
    assert_eq!(reply_text(j).as_deref(), Some("Use kill -9."));
    let empty = r#"{"choices":[{"message":{"role":"assistant","content":"","reasoning_content":"thinking"}}]}"#;
    assert_eq!(reply_text(empty), None, "an empty reply counts neither way");
    assert_eq!(reply_text("not json"), None);
}

#[test]
fn a_game_runs_the_pair_on_the_cpu_and_keeps_its_own_speed_test() {
    let rig = Rig::new("gaming", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let cpu = crate::route::local_autoconfig::gaming_launch(&rig.a);
    let at = |device: &str| {
        plan(&Launch {
            flags: &rig.flags,
            model: &rig.model,
            meta: &rig.meta,
            profile: &rig.p,
            state: GovState::Throttle,
            args: &cpu,
            tune_dir: &rig.dir,
            device,
        })
    };
    // A pair that would share the processor with the model waits for its
    // own speed test instead of loading untested.
    const SHARES_CPU: &str = "it would share the processor with the model";
    let throttled = at("cpu");
    assert_eq!(throttled.decision, Decision::Held(SHARES_CPU));
    assert_eq!(throttled.draft, None);
    let first = at(GAMING_DEVICE);
    assert_eq!(first.decision, Decision::Held(SHARES_CPU));
    assert_eq!(first.draft, None, "no gaming verdict yet");
    set_force(Some(true));
    let timed = at(GAMING_DEVICE);
    set_force(None);
    assert_eq!(
        timed.decision,
        Decision::On,
        "the speed test loads the pair"
    );
    assert_eq!(
        timed.draft.map(|d| d.on_gpu),
        Some(false),
        "the untested pair is timed together, off the GPU"
    );
    let key = first.key.expect("verdict key");
    assert!(key.starts_with("cpu-gaming|"), "{key}");
    let keep = Verdict {
        keep: true,
        acceptance: 0.6,
        gain: 1.4,
        retest_at: None,
        plain_tok_s: None,
    };
    ld::save_verdict(&rig.dir, &key, keep).unwrap();
    let on = at(GAMING_DEVICE);
    assert_eq!(on.decision, Decision::On);
    assert_eq!(
        on.draft.map(|d| d.on_gpu),
        Some(false),
        "the drafter stays off the GPU"
    );
    ld::save_verdict(
        &rig.dir,
        &key,
        Verdict {
            keep: false,
            ..keep
        },
    )
    .unwrap();
    let lost = at(GAMING_DEVICE);
    assert_eq!(
        (lost.decision, lost.draft),
        (
            Decision::Off("the speed test found the draft model didn't help"),
            None
        ),
        "a lost test turns it off and the model runs alone"
    );
}

#[test]
fn fits_counts_vision_projector_vram_on_gpu() {
    let p = machine(vec![nvidia(16_384, 12_640)], 32_768, 24_000);
    let meta = gemma_12b(None);
    let drafter = GgufMeta {
        block_count: 1,
        file_mb: 822,
        ..gemma_12b(None)
    };
    let mut args = autoconfig(
        &p,
        &meta,
        Backend::Cuda,
        GovState::Normal,
        &Overrides::default(),
        Some(&drafter),
    );
    assert_eq!(
        fits(&p, &meta, &args, GovState::Normal, &drafter),
        Some(true)
    );
    args.projector = Some(Box::new(crate::route::local_autoconfig::ProjectorArgs {
        file: std::path::PathBuf::from("mmproj.gguf"),
        mb: 3_000,
        off_gpu_flag: true,
    }));
    assert_eq!(fits(&p, &meta, &args, GovState::Normal, &drafter), None);
}

#[test]
fn forget_on_drop_clears_running_status_on_early_exit() {
    let rig = Rig::new("forget-drop", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let p = rig.plan(GovState::Normal);
    {
        let _guard = ForgetOnDrop;
        launched(&p, &rig.dir);
        assert!(draft_status().is_some());
    }
    assert_eq!(draft_status(), None);
}

#[test]
fn an_untested_pair_waits_for_its_speed_test_and_says_when_it_likely_wont_help() {
    let mut rig = Rig::new("held", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let gpu = rig.plan(GovState::Normal);
    assert_eq!(gpu.decision, Decision::NeedsTest, "64 GB and the GPU");
    assert_eq!(gpu.draft, None);
    rig.p.ram_mb = LOW_RAM_MB;
    let small = rig.plan(GovState::Normal);
    assert_eq!(
        small.decision,
        Decision::Held("this computer has little memory")
    );
    assert_eq!(small.draft, None);
    let key = small.key.clone().expect("the test still has its key");
    let keep = Verdict {
        keep: true,
        acceptance: 0.6,
        gain: 1.3,
        retest_at: None,
        plain_tok_s: None,
    };
    ld::save_verdict(&rig.dir, &key, keep).unwrap();
    let tested = rig.plan(GovState::Normal);
    assert_eq!(tested.decision, Decision::On);
    assert!(
        tested.draft.is_some(),
        "a passed test drafts on a small machine"
    );
}

/// The rig with a pair its speed test kept, at 45.14 tok/s alone.
fn kept_rig(label: &str) -> (Rig, String) {
    let rig = Rig::new(label, G12B_FILE, Some((G12B_MTP, VOCAB)));
    let key = rig.plan(GovState::Normal).key.expect("verdict key");
    let keep = Verdict {
        keep: true,
        acceptance: 0.77,
        gain: 1.2,
        retest_at: None,
        plain_tok_s: Some(45.14),
    };
    ld::save_verdict(&rig.dir, &key, keep).unwrap();
    let on = rig.plan(GovState::Normal);
    assert_eq!(on.decision, Decision::On);
    assert!(on.draft.is_some());
    (rig, key)
}

#[test]
fn a_measured_regression_disables_the_pair_from_the_test_and_from_live_replies() {
    let (rig, key) = kept_rig("regress");
    launched(&rig.plan(GovState::Normal), &rig.dir);
    let slow = Timing {
        tok_s: 37.48,
        drafted: 100,
        accepted: 77,
        reply_tokens: 200,
        context_tokens: 500,
    };
    let now = now_secs();
    for _ in 1..ld::SPEED_REPLIES {
        assert_eq!(live_verdict(&slow, now), None);
    }
    let (_, k, v) = live_verdict(&slow, now).expect("off at the tenth");
    assert_eq!(k, key);
    assert_eq!(
        draft_status().map(|s| s.1),
        Some(Decision::Off(REGRESSION_OFF))
    );
    ld::save_verdict(&rig.dir, &key, v).unwrap();
    let off = rig.plan(GovState::Normal);
    assert_eq!(
        (off.decision, off.draft),
        (Decision::Off(REGRESSION_OFF), None)
    );
    // The speed test's own verdict says the same.
    let plain = Timing {
        tok_s: 45.14,
        ..slow
    };
    ld::save_verdict(&rig.dir, &key, ld::judge(&plain, &slow)).unwrap();
    let off = rig.plan(GovState::Normal);
    assert_eq!(
        (off.decision, off.draft),
        (Decision::Off(REGRESSION_OFF), None)
    );
    forget_running();
}

#[test]
fn tool_use_turns_a_kept_pair_off_for_a_week_and_outlives_the_app() {
    let (rig, key) = kept_rig("tools");
    let now = now_secs();
    note_tools_in(&rig.dir, now);
    let off = rig.plan(GovState::Normal);
    assert_eq!(
        (off.decision, off.draft, off.key.as_deref()),
        (Decision::Off(TOOLS_OFF), None, Some(key.as_str()))
    );
    // The speed test still measures the pair.
    set_force(Some(true));
    let timed = rig.plan(GovState::Normal);
    set_force(None);
    assert_eq!(timed.decision, Decision::On);
    // The benchmark plans the model alone, with no room kept for a drafter,
    // even while a speed test is on its drafted run.
    set_force(Some(true));
    let held = PlainRuns::hold();
    let paired = || {
        let device = "NVIDIA GeForce RTX";
        pairing(&rig.flags, &rig.model, &rig.meta, &rig.dir, device)
    };
    let alone = paired();
    assert!(alone.reserve().is_none());
    assert!(matches!(alone, Pairing::Unpaired(_)));
    drop(held);
    assert!(paired().reserve().is_some());
    set_force(None);
    // A new process reads the record back.
    tools_seen_cache().lock().unwrap().remove(&rig.dir);
    assert!(tools_seen_within(&rig.dir, now, TOOLS_SECS));
    assert!(!tools_seen_within(&rig.dir, now + TOOLS_SECS, TOOLS_SECS));
    // A record from over a week ago no longer counts.
    std::fs::write(rig.dir.join(TOOLS_FILE), (now - TOOLS_SECS - 1).to_string()).unwrap();
    tools_seen_cache().lock().unwrap().remove(&rig.dir);
    assert_eq!(rig.plan(GovState::Normal).decision, Decision::On);
}

#[test]
fn a_verdict_from_another_engine_build_is_not_trusted() {
    let rig = Rig::new("build", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let other = format!("NVIDIA GeForce RTX|b1|{G12B_FILE}|{G12B_MTP}");
    let keep = Verdict {
        keep: false,
        acceptance: 0.1,
        gain: 0.8,
        retest_at: None,
        plain_tok_s: None,
    };
    ld::save_verdict(&rig.dir, &other, keep).unwrap();
    assert_eq!(rig.plan(GovState::Normal).decision, Decision::NeedsTest);
    assert!(verdict_device("NVIDIA GeForce RTX", &rig.dir).starts_with("NVIDIA GeForce RTX|b"));
}

#[test]
fn mtp_gpu_headroom_counts_f16_cache_even_when_target_uses_quantized_kv() {
    // A dedicated GPU launch must reserve the drafter's actual default F16
    // cache, not the smaller cache of the target model.
    let mut rig = Rig::new("mtp-dedicated-budget", G12B_FILE, Some((G12B_MTP, VOCAB)));
    let drafter = GgufMeta {
        block_count: 1,
        file_mb: 816,
        ..gemma_12b(None)
    };
    rig.a.ctx = 4096;
    rig.a.kv = KvType::Q4;
    rig.a.run = autoconfig::run_with_slots(1);
    let f16 = mtp_need_mb(&rig.meta, Some(&drafter), 4096, 1);
    assert_eq!(f16, 816 + 32 + autoconfig::overhead_mb(4096));
    let quantized = own_need_mb(&drafter, &rig.a);
    assert!(quantized < f16);
    let on_gpu = autoconfig::launch_need_mb(&rig.meta, &rig.a).0;
    let make = |p: &LocalProfile, a: &LaunchArgs| {
        mtp_fits(
            &Launch {
                flags: &rig.flags,
                model: &rig.model,
                meta: &rig.meta,
                profile: p,
                state: GovState::Normal,
                args: a,
                tune_dir: &rig.dir,
                device: "gpu",
            },
            Some(&drafter),
        )
    };
    // Actual OS headroom falls between the underestimated Q4 and F16 costs.
    let mid = on_gpu + quantized + (f16 - quantized) / 2 + ld::ROOM_MARGIN_MB;
    let mut p = rig.p.clone();
    p.gpus[0].free_vram_mb = Some(mid * 100 / 80);
    assert_eq!(
        fits(&p, &rig.meta, &rig.a, GovState::Normal, &drafter),
        Some(true)
    );
    assert_eq!(make(&p, &rig.a), None);
    p.gpus[0].free_vram_mb = Some((on_gpu + f16 + 512).div_ceil(4) * 5);
    assert_eq!(make(&p, &rig.a), Some(true));
    // A missing dedicated reading is not a guarantee; CPU-only remains legal.
    p.gpus[0].free_vram_mb = None;
    assert_eq!(make(&p, &rig.a), None);
    let cpu = autoconfig::on_cpu(&rig.a);
    assert_eq!(make(&p, &cpu), Some(false));
    p.free_ram_mb = Some(1_000);
    assert_eq!(make(&p, &cpu), None);
}

#[test]
fn mtp_embedded_heads_need_gpu_room_and_cannot_be_forced_on_a_split_target() {
    let mut rig = Rig::new("mtp-embedded-room", G12B_FILE, None);
    rig.meta.nextn_layers = 1;
    rig.a.ctx = 4096;
    rig.a.kv = KvType::Q8;
    rig.a.run = autoconfig::run_with_slots(1);
    let need = autoconfig::launch_need_mb(&rig.meta, &rig.a).0;
    // Leave room for the target but not the extra MTP cache and buffer.
    rig.p.gpus[0].free_vram_mb = Some(need.div_ceil(4) * 5);
    set_force(Some(true));
    let blocked = rig.plan(GovState::Normal);
    set_force(None);
    assert_eq!(blocked.decision, Decision::Off(DRAFT_NO_ROOM));
    assert!(blocked.draft.is_none());
    rig.p.gpus[0].free_vram_mb = Some(23_000);
    assert_eq!(rig.plan(GovState::Normal).decision, Decision::NeedsTest);
    rig.a.ngl -= 1;
    rig.a.placement = Placement::Split;
    assert_eq!(
        rig.plan(GovState::Normal).decision,
        Decision::Off(DRAFT_NO_ROOM)
    );
}

#[test]
fn tool_use_keeps_only_a_pair_that_passed_the_tool_check() {
    let (rig, key) = kept_rig("tools-checked");
    note_tools_in(&rig.dir, now_secs());
    save_tool_check(&rig.dir, "another pair", true).unwrap();
    assert_eq!(
        rig.plan(GovState::Normal).decision,
        Decision::Off(TOOLS_OFF)
    );
    save_tool_check(&rig.dir, &key, true).unwrap();
    let on = rig.plan(GovState::Normal);
    assert_eq!(on.decision, Decision::On);
    assert!(tools_verified(&on, &rig.dir));
    save_tool_check(&rig.dir, &key, false).unwrap();
    assert_eq!(
        rig.plan(GovState::Normal).decision,
        Decision::Off(TOOLS_OFF)
    );
}

#[test]
fn the_tool_check_reads_streamed_calls_and_json() {
    let call = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"set_timer","arguments":"{\"label\":\"Tea\","}}]}}]}

data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"minutes\":5}"}}]}}]}

data: [DONE]
"#;
    let url = fake_server(call, 5);
    assert_eq!(
        failed_probes(&url, "sk-abcdefghijklmnopqrstuv", &[0, 1, 2, 3, 4]),
        Some(vec![1, 2, 3, 4])
    );
    let json = r#"data: {"choices":[{"delta":{"content":"{\"capital\":"}}]}
data: {"choices":[{"delta":{"content":"\"Paris\"}"}}]}
"#;
    let url = fake_server(json, 2);
    assert_eq!(
        failed_probes(&url, "sk-abcdefghijklmnopqrstuv", &[3, 4]),
        Some(vec![3])
    );
    let probes = tool_probes();
    let cut = r#"data: {"choices":[{"delta":{"content":"{\"capital\":\"Paris"}}]}"#;
    assert!(!probe_passed(cut, &probes[4].1));
    assert!(!probe_passed(
        &format!("{json}data: {{\"error\":{{}}}}\n"),
        &probes[4].1
    ));
}

#[test]
fn the_tool_check_blames_the_drafter_only_for_what_the_model_alone_answers() {
    assert_eq!(judge_tools(vec![], |_| None), Some(true));
    assert_eq!(judge_tools(vec![0, 1, 2, 3, 4], |_| None), Some(false));
    assert_eq!(judge_tools(vec![1], |_| Some(vec![1])), Some(true));
    assert_eq!(judge_tools(vec![1, 2], |_| Some(vec![1])), Some(false));
    assert_eq!(judge_tools(vec![1], |_| None), None);
}
