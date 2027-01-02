//! Launch ceilings, contexts grown by measured prefill, family flags,
//! projectors of added models and drafting on tool turns.

use super::*;
use crate::route::local_flags;

const HELP: &str = include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");

fn cores() -> CpuInfo {
    CpuInfo::new(16, 8, 0, CpuSimd::Avx2)
}

fn cpu_box() -> LocalProfile {
    machine(vec![], 32_768, Some(24_000), cores())
}

fn nvidia(mb: u64) -> LocalProfile {
    let g = gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX", mb, Some(mb - 500));
    machine(vec![g], 65_536, Some(50_000), cores())
}

fn mac() -> LocalProfile {
    LocalProfile {
        os: "macos",
        arch: "aarch64",
        gpus: vec![Gpu {
            unified: true,
            ..gpu(GpuVendor::Apple, "Apple M3 Pro", 22_937, None)
        }],
        ..machine(
            vec![],
            32_768,
            Some(20_000),
            CpuInfo::new(12, 12, 6, CpuSimd::Neon),
        )
    }
}

/// A model with a light KV cache, `file_mb` large.
fn light(file_mb: u64) -> GgufMeta {
    GgufMeta {
        file_mb,
        ..swa_12b()
    }
}

fn plan(p: &LocalProfile, m: &GgufMeta, b: Backend, beside: Beside<'_>) -> LaunchArgs {
    autoconfig_beside(p, m, b, GovState::Normal, &Overrides::default(), beside)
}

fn measured(prefill: u32) -> Beside<'static> {
    Beside {
        prefill: Some(prefill),
        ..Beside::default()
    }
}

#[test]
fn measured_prefill_grows_contexts_off_the_gpu_on_every_machine() {
    // (machine, backend, model MB, context unmeasured, at 150 and at 2,000 tok/s)
    let rows = [
        ("cpu", cpu_box(), Backend::Cpu, 3_000, 8_192, 16_384, 32_768),
        (
            "8 GB",
            nvidia(8_192),
            Backend::Cuda,
            10_000,
            16_384,
            16_384,
            32_768,
        ),
        (
            "16 GB",
            nvidia(16_384),
            Backend::Cuda,
            20_000,
            16_384,
            16_384,
            32_768,
        ),
        (
            "24 GB",
            nvidia(24_576),
            Backend::Cuda,
            28_000,
            16_384,
            16_384,
            32_768,
        ),
        (
            "unified",
            mac(),
            Backend::Metal,
            7_000,
            32_768,
            32_768,
            32_768,
        ),
    ];
    let mut got = Vec::new();
    let mut want = Vec::new();
    for (name, p, b, mb, base, mid, fast) in rows {
        let m = light(mb);
        let at = |beside| plan(&p, &m, b, beside).ctx;
        got.push((
            name,
            at(Beside::default()),
            at(measured(150)),
            at(measured(2_000)),
        ));
        want.push((name, base, mid, fast));
    }
    assert_eq!(got, want);
}

#[test]
fn growth_stops_at_the_tier_the_governor_and_the_users_own_limit() {
    let (p, m) = (cpu_box(), light(3_000));
    let tier = |prefill| Beside {
        tier_ctx: Some(8_192),
        prefill,
        ..Beside::default()
    };
    assert_eq!(plan(&p, &m, Backend::Cpu, tier(None)).ctx, 8_192);
    let grown = plan(&p, &m, Backend::Cpu, tier(Some(400)));
    assert_eq!((grown.ctx, grown.run.grown), (32_768, true));
    note_started(&grown);
    assert_eq!(grown_ctx_now(), 32_768);
    let slow = plan(&p, &m, Backend::Cpu, tier(Some(60)));
    assert_eq!((slow.ctx, slow.run.grown), (8_192, false));
    note_started(&slow);
    assert_eq!(grown_ctx_now(), 0);

    let o = Overrides::default();
    let throttled = autoconfig_beside(&p, &m, Backend::Cpu, GovState::Throttle, &o, measured(900));
    assert_eq!(throttled.ctx, 8_192);
    let pinned = Overrides {
        ctx: Some(16_384),
        ..Overrides::default()
    };
    let held = autoconfig_beside(
        &p,
        &m,
        Backend::Cpu,
        GovState::Normal,
        &pinned,
        measured(900),
    );
    assert_eq!(held.ctx, 16_384);
    // A coding model split across a card may reach 64K.
    let coding = Beside {
        coding: true,
        ..measured(2_000)
    };
    assert_eq!(
        plan(&nvidia(24_576), &light(28_000), Backend::Cuda, coding).ctx,
        65_536
    );
}

#[test]
fn long_output_families_take_more_context_only_when_it_is_free() {
    let long = || Beside {
        long_output: true,
        ..Beside::default()
    };
    let p = nvidia(24_576);
    assert_eq!(plan(&p, &light(7_000), Backend::Cuda, long()).ctx, 65_536);
    let tight = plan(&p, &dense_12b(), Backend::Cuda, Beside::default());
    let same = plan(&p, &dense_12b(), Backend::Cuda, long());
    assert_eq!((same.ctx, same.kv), (tight.ctx, tight.kv));
}

/// Every grown launch in the matrix stays inside the memory it was planned
/// for, so none adds an out-of-memory retry.
#[test]
fn grown_contexts_add_no_launches_past_their_memory() {
    let machines = [
        (cpu_box(), Backend::Cpu),
        (nvidia(8_192), Backend::Cuda),
        (nvidia(16_384), Backend::Cuda),
        (nvidia(24_576), Backend::Cuda),
        (mac(), Backend::Metal),
    ];
    let models = [
        light(3_000),
        light(12_000),
        light(28_000),
        dense_4b(),
        dense_12b(),
        dense_31b(),
        moe_26b(),
        coding_36l(18_000),
    ];
    let over = |p: &LocalProfile, m: &GgufMeta, b: Backend, a: &LaunchArgs| {
        let (gpu, ram) = budgets(p, b, GovState::Normal);
        let (on_gpu, _) = launch_need_mb(m, a);
        need_mb(m, a.ctx, a.kv, a.run.seqs()) > gpu + ram || on_gpu > gpu
    };
    let (mut before, mut after, mut grew) = (0, 0, 0);
    for (p, b) in &machines {
        for m in &models {
            for coding in [false, true] {
                let with = |prefill| {
                    let beside = Beside {
                        coding,
                        prefill,
                        ..Beside::default()
                    };
                    plan(p, m, *b, beside)
                };
                let base = with(None);
                for speed in [150, 400, 3_000] {
                    let next = with(Some(speed));
                    assert!(next.ctx >= base.ctx);
                    assert_eq!(next.kv, base.kv);
                    grew += usize::from(next.ctx > base.ctx);
                    before += usize::from(over(p, m, *b, &base));
                    after += usize::from(over(p, m, *b, &next));
                }
            }
        }
    }
    assert_eq!(grew, 56);
    // The 30 are models too large for their machine at any context.
    assert_eq!((before, after), (30, 30));
}

fn flags_of(key: &str, coding: bool, sees: bool) -> String {
    let p = nyx_core::local_facts::routing::current()
        .profile(key)
        .unwrap();
    local_flags::RunFlags {
        family: local_flags::family_flags(
            p,
            &local_flags::parse_options(HELP),
            32_768,
            coding,
            sees,
        ),
        ..Default::default()
    }
    .to_args()
    .join(" ")
}

#[test]
fn each_family_launches_with_its_own_flags() {
    assert_eq!(
        flags_of("gemma4", false, true),
        "--temp 1 --top-p 0.95 --top-k 64"
    );
    assert_eq!(
        flags_of("qwen3-coder", true, false),
        "--temp 0.7 --top-p 0.8 --top-k 20 --repeat-penalty 1.05"
    );
    assert_eq!(
        flags_of("qwen3.6", true, false),
        r#"--temp 0.6 --top-p 0.95 --top-k 20 --min-p 0 --repeat-penalty 1 --presence-penalty 0 --chat-template-kwargs {"preserve_thinking":true} --reasoning-preserve"#
    );
    assert_eq!(
        flags_of("hermes4", false, false),
        r#"--temp 0.6 --top-p 0.95 --top-k 20 --chat-template-kwargs {"keep_cots":true} --reasoning-preserve --reasoning-budget 8192"#
    );
    assert_eq!(
        flags_of("qwen3-vl", false, true),
        "--temp 1 --top-p 1 --top-k 40 --repeat-penalty 1 --presence-penalty 2 --image-max-tokens 1120"
    );
    assert_eq!(flags_of("devstral", true, false), "--temp 0.15");
    let facts = nyx_core::local_facts::routing::current();
    for help in [
        HELP,
        include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b12017.txt"),
        include_str!("../../../nyx-core/tests/fixtures/llama_server_help_b12963.txt"),
    ] {
        let known = nyx_core::local_draft::help_flags(help);
        let options = local_flags::parse_options(help);
        for (_, p) in facts.profiles() {
            for (flag, _) in local_flags::family_flags(p, &options, 8_192, true, true) {
                assert_eq!(known.get(flag), Some(&false), "{flag}");
            }
        }
    }
    let p = facts.profile("gemma4").unwrap();
    let old = local_flags::parse_options("--top-k N   top-k sampling\n");
    assert_eq!(
        local_flags::family_flags(p, &old, 8_192, false, false),
        vec![("--top-k", Some("64".to_string()))]
    );
}

#[cfg(unix)]
mod served {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use nyx_core::local_picker::BenchCache;
    use nyx_core::{model_download, runtime_download};
    use serde_json::{json, Value};

    use crate::client::{ContentPart, InputItem, ResponsesRequest};
    use crate::route::local_fit::{self, Vision};
    use crate::route::{local, local_sidecar, local_vision};

    const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    const E4B: &str = "gemma-4-e4b-it-abliterated-q4_k";

    /// A one-tensor GGUF of `arch` trained for 131,072 tokens.
    fn gguf_of(arch: &str) -> Vec<u8> {
        let text = |b: &mut Vec<u8>, s: &str| {
            b.extend((s.len() as u64).to_le_bytes());
            b.extend(s.as_bytes());
        };
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(1u64.to_le_bytes());
        out.extend(6u64.to_le_bytes());
        text(&mut out, "general.architecture");
        out.extend(8u32.to_le_bytes());
        text(&mut out, arch);
        for (k, v) in [
            ("block_count", 16u32),
            ("context_length", 131_072),
            ("embedding_length", 2_048),
            ("attention.head_count", 32),
            ("attention.head_count_kv", 4),
        ] {
            text(&mut out, &format!("{arch}.{k}"));
            out.extend(4u32.to_le_bytes());
            out.extend(v.to_le_bytes());
        }
        text(&mut out, "tok_embeddings.weight");
        out.extend(1u32.to_le_bytes());
        out.extend(4u64.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.resize(out.len().div_ceil(32) * 32 + 16, 0);
        out
    }

    struct Seen {
        ctx: u64,
        sees: bool,
        pictures: Arc<AtomicUsize>,
        _busy: Mutex<local_sidecar::Busy>,
    }

    impl local::LocalRuntime for Seen {
        fn classify(&self, _t: &str, _l: &[&str]) -> Result<Value, String> {
            Err("none".into())
        }
        fn summarize(&self, _t: &str, _m: u32) -> Result<Value, String> {
            Err("none".into())
        }
        fn difficulty(&self, _t: &str) -> Result<Value, String> {
            Err("none".into())
        }
        fn context_tokens(&self) -> Option<u64> {
            Some(self.ctx)
        }
        fn sees_pictures(&self) -> bool {
            self.sees
        }
        fn chat_tools(
            &self,
            req: &ResponsesRequest,
            _c: &crate::CancelToken,
        ) -> Result<crate::client::TurnOutput, String> {
            for i in &req.input {
                if let InputItem::Message { content, .. } = i {
                    let n = content
                        .iter()
                        .filter(|c| matches!(c, ContentPart::InputImage(_)))
                        .count();
                    self.pictures.fetch_add(n, Ordering::SeqCst);
                }
            }
            Ok(crate::client::TurnOutput {
                text: "Here is a full answer to what you asked about just now.".into(),
                ..Default::default()
            })
        }
    }

    /// A config folder with an engine that lists every flag, and stand-in
    /// servers started with the real planner's launch.
    struct Rig {
        dir: PathBuf,
        bin: PathBuf,
        starts: Arc<AtomicUsize>,
        pictures: Arc<AtomicUsize>,
        _on: local::ForceOn,
        _hooks: local_sidecar::replay::Armed,
        _cfg: crate::perm::ConfigGuard,
        _live: std::sync::MutexGuard<'static, ()>,
        _slot: std::sync::MutexGuard<'static, ()>,
    }

    impl Rig {
        fn new(label: &str, p: LocalProfile) -> Self {
            let slot = local_sidecar::test_lock();
            let live = LIVE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
            crate::route::local_gov::reset_for_test();
            crate::route::local_scale::clear_room();
            let dir = crate::harness::test_dir(label);
            std::fs::create_dir_all(dir.join("models/drafters")).unwrap();
            std::fs::create_dir_all(dir.join("local")).unwrap();
            std::fs::create_dir_all(runtime_download::bin_dir(&dir)).unwrap();
            let bin = runtime_download::server_path(&dir);
            std::fs::write(&bin, b"engine").unwrap();
            std::fs::write(bin.with_file_name("engine.json"), r#"{"version":"b13800"}"#).unwrap();
            std::fs::write(bin.with_file_name("libggml-cuda.so"), b"").unwrap();
            local_flags::seed_help_for_test(&bin, HELP);
            let cfg = crate::perm::ConfigGuard::set(&dir);
            let free = FreeNow {
                vram_free_mb: p.gpus.first().and_then(|g| g.free_vram_mb),
                ram_free_mb: p.free_ram_mb,
            };
            set_profile(p, dir.join("local"));
            set_free_probe(Arc::new(move || free));
            local_sidecar::set_quiet_hours(false);
            local_sidecar::set_keep_loaded(false);
            let starts = Arc::new(AtomicUsize::new(0));
            let pictures = Arc::new(AtomicUsize::new(0));
            let (b, n, seen) = (bin.clone(), starts.clone(), pictures.clone());
            let hooks = local_sidecar::replay::arm(
                1_800_000_000_000,
                Arc::new(move |file, vision| {
                    let planned = if vision {
                        vision_launch_with(&b, file, None)?
                    } else {
                        launch_for(&b, file)?
                    };
                    n.fetch_add(1, Ordering::SeqCst);
                    Ok(planned.expect("planned").0)
                }),
                Arc::new(move |busy| {
                    let l = local_sidecar::loaded().unwrap().launch.unwrap();
                    Arc::new(Seen {
                        ctx: u64::from(l.ctx),
                        sees: l.projector.is_some(),
                        pictures: seen.clone(),
                        _busy: Mutex::new(busy),
                    })
                }),
            );
            local::set_enabled(true);
            Rig {
                dir,
                bin,
                starts,
                pictures,
                _on: local::ForceOn::with(None),
                _hooks: hooks,
                _cfg: cfg,
                _live: live,
                _slot: slot,
            }
        }

        fn install(&self, id: &str) -> PathBuf {
            let m = local_setup::model_by_id(id).unwrap();
            let models = self.dir.join("models");
            let path = model_download::final_path(&models, m);
            std::fs::write(&path, gguf_of("llama")).unwrap();
            model_download::activate(&models, m).unwrap();
            self.rescan();
            path
        }

        fn add(&self, file: &str, arch: &str) -> PathBuf {
            let path = self.dir.join("models").join(file);
            std::fs::write(&path, gguf_of(arch)).unwrap();
            let prefs = json!({"preferredModel": path, "ownFiles": [path]});
            std::fs::write(self.dir.join("local_ai.json"), prefs.to_string()).unwrap();
            self.rescan();
            path
        }

        fn rescan(&self) {
            local_sidecar::clear_paths_cache();
            crate::route::local_ladder::records::refresh();
            local_fit::forget_launch_facts();
        }

        fn bench(&self, id: &str, backend: Backend, prefill: f64) {
            let p = launch_profile().unwrap();
            let hw = crate::route::local_bench::machine_key_for_backend(
                p.gpus.first().map_or("cpu", |g| g.name.as_str()),
                p.gpus.iter().map(|g| g.vram_mb).sum(),
                p.ram_mb,
                p.disk_kind,
                Some(backend),
            );
            let mut cache = BenchCache::new();
            let key = format!("exact-engine-v1:6:1|{hw}");
            cache.insert_measured(&key, id, Some(13_695), 20.0, Some(prefill));
            cache.save(&self.dir).unwrap();
            self.rescan();
        }

        fn ask(&self, picture: bool, tools: bool) {
            let mut content = vec![ContentPart::InputText("What is shown here?".into())];
            if picture {
                content.push(ContentPart::InputImage(PNG.into()));
            }
            let tool = json!({"type": "function", "name": "read_file", "description": "Read a file.",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}});
            let req = ResponsesRequest {
                model: local::PROVIDER_LOCAL.into(),
                effort: None,
                input: vec![InputItem::Message {
                    role: "user".into(),
                    content,
                }],
                conversation_id: "ceiling-chat".into(),
                tools: if tools { vec![tool] } else { vec![] },
                hosted_search: false,
                call_timeout: None,
                text_format: None,
            };
            local::serve_request("chat:default", &req, &crate::CancelToken::new()).unwrap();
        }

        fn running(&self) -> LaunchArgs {
            local_sidecar::loaded().unwrap().launch.unwrap()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            local_sidecar::replay::reset();
            local::set_enabled(false);
            local_spec::forget_running();
            reset_free_probe();
            forget_profile();
            local_fit::forget_launch_facts();
            crate::route::local_ladder::records::refresh();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_ceiling_the_router_sees_is_what_launches() {
        let rig = Rig::new("ceiling-seen", cpu_box());
        rig.install(E4B);
        let cold = local_fit::launch_facts(&rig.dir, E4B).unwrap();
        assert_eq!((cold.context(), cold.loaded), (8_192, false));
        assert_eq!(cold.prefill_secs(4_000), None);
        // A speed measured on another backend says nothing about this one.
        rig.bench(E4B, Backend::Cuda, 400.0);
        assert_eq!(local_fit::largest_context(&rig.dir), 8_192);
        rig.bench(E4B, Backend::Cpu, 400.0);
        let seen = local_fit::launch_facts(&rig.dir, E4B).unwrap();
        assert_eq!(seen.context(), 32_768);
        assert_eq!(seen.prefill_secs(4_000), Some(10.0));
        assert!(seen.holds(27_852) && !seen.holds(27_853));
        let record = crate::route::local_ladder::records::record_for(&rig.dir, E4B).unwrap();
        assert_eq!(record.usable_context, 32_768);

        rig.ask(false, false);
        let l = rig.running();
        assert_eq!(u64::from(l.ctx), seen.context());
        assert!(l
            .to_args()
            .join(" ")
            .contains("--temp 1 --top-p 0.95 --top-k 64"));
        assert!(on_cpu(&l).to_args().join(" ").contains("--top-k 64"));
        let warm = local_fit::launch_facts(&rig.dir, E4B).unwrap();
        assert_eq!((warm.context(), warm.loaded), (32_768, true));
        assert_eq!(local_fit::launch_facts(&rig.dir, "qwen3-4b-q4_k_m"), None);
    }

    #[test]
    fn an_image_ask_loads_an_installed_projector() {
        let rig = Rig::new("ceiling-image", nvidia(24_576));
        let model = rig.install(E4B);
        assert_eq!(local_fit::vision_models(&rig.dir), vec![]);
        let file = model.with_file_name("mmproj-Huihui-gemma-4-E4B-it-abliterated-BF16.gguf");
        std::fs::write(&file, b"").unwrap();
        local_vision::trust_projector(&file);
        rig.rescan();
        let seeing = local_fit::vision_models(&rig.dir);
        assert_eq!(seeing.len(), 1);
        assert_eq!(
            seeing[0].vision,
            Vision::Installed {
                projector: file.clone(),
                ctx: 32_768
            }
        );
        rig.ask(true, false);
        assert_eq!(rig.running().projector.unwrap().file, file);
        assert_eq!(rig.pictures.load(Ordering::SeqCst), 1);
        assert_eq!(
            local_fit::launch_facts(&rig.dir, E4B).unwrap().vision,
            Vision::Loaded
        );
    }

    #[test]
    fn an_added_model_reads_pictures_with_the_projector_that_names_it() {
        let rig = Rig::new("ceiling-added", nvidia(24_576));
        let model = rig.add("acme-vl-7b-Q4_K_M.gguf", "qwen3vl");
        let models = rig.dir.join("models");
        // Another model's projector, an unnamed one in a shared folder and a
        // file that isn't a projector are all left alone.
        std::fs::write(models.join("mmproj-other-3b-F16.gguf"), gguf_of("clip")).unwrap();
        std::fs::write(models.join("mmproj-F16.gguf"), gguf_of("clip")).unwrap();
        std::fs::write(models.join("mmproj-acme-vl-7b-F32.gguf"), gguf_of("llama")).unwrap();
        assert_eq!(
            local_vision::projector_for(&model),
            Err(ProjectorRefusal::NotPaired)
        );
        let file = models.join("mmproj-acme-vl-7b-F16.gguf");
        std::fs::write(&file, gguf_of("clip")).unwrap();
        rig.rescan();
        let seeing = local_fit::vision_models(&rig.dir);
        assert_eq!(seeing.iter().map(|f| &f.path).collect::<Vec<_>>(), [&model]);
        rig.ask(true, false);
        let l = rig.running();
        assert_eq!(l.projector.as_ref().unwrap().file, file);
        assert!(l.to_args().join(" ").contains("--image-max-tokens 1120"));
        assert_eq!(rig.pictures.load(Ordering::SeqCst), 1);

        // In a folder of its own an unnamed projector is the model's.
        let own = rig.dir.join("acme-vl-GGUF");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("acme-vl-Q4.gguf"), gguf_of("qwen3vl")).unwrap();
        std::fs::write(own.join("mmproj-F16.gguf"), gguf_of("clip")).unwrap();
        assert_eq!(
            local_vision::verify_projector(&own.join("acme-vl-Q4.gguf")),
            Ok(own.join("mmproj-F16.gguf"))
        );
    }

    #[test]
    fn a_tool_request_keeps_a_verified_drafter_running() {
        let rig = Rig::new("ceiling-draft", nvidia(24_576));
        std::fs::write(
            rig.dir.join("models/drafters").join(G12B_MTP),
            gguf_of("llama"),
        )
        .unwrap();
        let model = rig.install(E4B);
        keep_pair(&rig.bin, &model);
        let key = draft_plan(&rig.bin, &model).unwrap().key.unwrap();
        local_spec::save_tool_check(&rig.dir.join("local"), &key, true).unwrap();
        rig.ask(false, false);
        assert!(rig.running().draft.is_some());
        assert_eq!(rig.starts.load(Ordering::SeqCst), 1);
        rig.ask(false, true);
        assert!(local_spec::tools_in_use());
        assert_eq!(rig.starts.load(Ordering::SeqCst), 1);
        assert!(rig.running().draft.is_some());
        assert!(!local_sidecar::global_endpoint().unwrap().drafting);
    }

    #[test]
    fn a_tool_request_drops_a_drafter_that_failed_its_check() {
        let rig = Rig::new("ceiling-draft-failed", nvidia(24_576));
        std::fs::write(
            rig.dir.join("models/drafters").join(G12B_MTP),
            gguf_of("llama"),
        )
        .unwrap();
        let model = rig.install(E4B);
        keep_pair(&rig.bin, &model);
        let key = draft_plan(&rig.bin, &model).unwrap().key.unwrap();
        local_spec::save_tool_check(&rig.dir.join("local"), &key, false).unwrap();
        rig.ask(false, false);
        assert!(rig.running().draft.is_some());
        assert!(local_sidecar::global_endpoint().unwrap().drafting);
        rig.ask(false, true);
        assert_eq!(rig.starts.load(Ordering::SeqCst), 2);
        assert!(rig.running().draft.is_none());
    }
}
