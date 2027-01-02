//! Route replay: labeled asks and scripted sessions through the real router
//! and the real serve-side model choice, with stand-in servers.
//!
//! `cargo test -p nyx-agent --lib route_replay -- --nocapture` prints the
//! report and writes `target/route-replay/report.json`.
//! `NYX_ROUTE_REPLAY_EVAL=<dir>` adds `live_eval` results for the task
//! success guard: run `--suite coding --out <dir>/coding.md` and
//! `--suite do-anything --out <dir>/do-anything.md`. The baseline lives in
//! `tests/fixtures/route_replay/task_success.json`.
//! `route_replay_shadow` runs the local-first policy over the same fixtures.
//! `NYX_ROUTE_REPLAY_BLESS=1` rewrites the no-local golden file.
//!
//! A `doc=<tokens>` turn carries its document the way an attached file
//! arrives: the ask names the file and a `read_file` result holds the text.
//! That result is already in the request when the turn is first routed, so
//! the router sees the full size before any per-turn lock is taken.

mod report;
mod sessions;
mod shadow;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use nyx_core::attach::{attach_send_line, AttachKind};
use nyx_core::hardware_tier::{self, MicroBench};
use nyx_core::local_facts::routing;
use nyx_core::local_governor::Level as GovLevel;
use nyx_core::local_picker::CpuSimd;
use nyx_core::local_profile::{
    Backend, CpuInfo, DiskKind, Gpu, GpuVendor, LocalProfile, PowerInfo, Thermal,
};
use nyx_core::local_setup::{Hardware, LocalModel};
use nyx_core::local_skills::record;
use nyx_core::model_registry::profile::{read_profiles, write_profile};
use nyx_core::model_registry::store::{load_registry, save_registry};
use nyx_core::model_registry::{Listing, ModelMeta, SourceKind};
use nyx_core::{model_download, runtime_download};
use serde_json::{json, Value};

use super::action_escalate::{self, SituationalCloud};
use super::chat_online_first_tests::{non_holdout_session, setup_env, CodeSessionGuard};
use super::connectivity::{self, NetState};
use super::contention::ForceContendedGuard;
use super::escalate::{self, StrikeTrigger};
use super::live::{self, Decision, RouteCall};
use super::local::{self, LocalRuntime};
use super::local_autoconfig::{self as autoconfig, FreeNow, KvType, LaunchArgs, Placement};
use super::local_sidecar::{self, replay as hooks, Busy};
use super::route_mode::{self, TurnOverride};
use super::{
    cost_aware, gaming, handoff, hardware_profiler, light_start, local_fit, local_gov, local_live,
    local_perf, local_scale, local_swap, local_vision, log, sticky, telemetry,
};
use crate::client::{
    ClientError, ContentPart, FunctionCall, InputItem, ModelClient, ResponsesRequest, StreamEvent,
    TurnOutput, Usage,
};
use crate::{code_guard, CancelToken};
use report::{MachineReport, Metrics, Pick, SessionReport, Turn};
use sessions::{Domain, Fault, Level, Machine, Scripted, Session};

const NOW: u64 = 1_800_000_000_000;
const CLASS: &str = live::DEFAULT_CLASS;
const ASK_MODEL: &str = "grok-4.3";
const ENGINE: &str = r#"{"version":"b13800"}"#;
const HELP: &str = include_str!("../../../../nyx-core/tests/fixtures/llama_server_help_b13695.txt");
const JOB: &str = "NYX_ROUTE_REPLAY_JOB";
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const REPLY: &str = "Here is what I found after looking at that carefully. The first part is settled, the second part needs one small change, and the steps below cover the rest in order.";
const ONLINE_MS: u64 = 4_000;
/// System prompt a real chat carries.
const BASE_TOKENS: u64 = 1_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn catalog(id: &str) -> &'static LocalModel {
    let bare = id.strip_prefix("local:").unwrap_or(id);
    nyx_core::local_setup::model_by_id(bare).unwrap_or_else(|| panic!("{id} not in catalog"))
}

fn id_of(file: &Path) -> &'static str {
    local_swap::catalog_for(file).expect("catalog file").id
}

/// The skill the capability record gives `m` in `domain`.
fn skill(m: &LocalModel, domain: Domain) -> u8 {
    let domain = routing::Domain::ALL[domain as usize];
    record::for_catalog(m, None, record::Memory::Gpu).skill(domain)
}

/// What the stand-in servers saw and should do in the current step.
#[derive(Default)]
struct Wire {
    fault: Fault,
    served: Option<(bool, String)>,
    call: Option<String>,
    load_ms: u64,
    reply_tokens: u64,
    prompt_tokens: u64,
}

impl Wire {
    fn answer(&mut self, local: bool, model: &str) -> TurnOutput {
        self.served = Some((local, model.to_string()));
        let usage = Usage {
            input_tokens: self.prompt_tokens,
            output_tokens: self.reply_tokens,
            ..Usage::default()
        };
        match &self.call {
            Some(id) => TurnOutput {
                calls: vec![FunctionCall {
                    call_id: id.clone(),
                    name: "read_file".into(),
                    arguments: r#"{"path":"notes.txt"}"#.into(),
                }],
                usage,
                ..TurnOutput::default()
            },
            None => TurnOutput {
                text: REPLY.into(),
                usage,
                ..TurnOutput::default()
            },
        }
    }
}

struct FakeLocal {
    wire: Arc<Mutex<Wire>>,
    model: &'static str,
    ctx: u64,
    sees: bool,
    _busy: Mutex<Busy>,
}

impl FakeLocal {
    fn reply(&self) -> Result<TurnOutput, String> {
        let mut wire = lock(&self.wire);
        match wire.fault {
            Fault::Once => {
                wire.fault = Fault::None;
                Err("connection reset by the local server".into())
            }
            Fault::All => Err("connection reset by the local server".into()),
            _ => Ok(wire.answer(true, self.model)),
        }
    }
}

impl LocalRuntime for FakeLocal {
    fn classify(&self, _t: &str, labels: &[&str]) -> Result<Value, String> {
        let label = labels.iter().find(|l| **l == "clean").unwrap_or(&labels[0]);
        Ok(json!({ "label": label, "score": 0.9 }))
    }
    fn summarize(&self, _t: &str, _m: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "A short summary." }))
    }
    fn difficulty(&self, _t: &str) -> Result<Value, String> {
        // No opinion, so the router's own estimate stands.
        Err("no estimate".into())
    }
    fn context_tokens(&self) -> Option<u64> {
        Some(self.ctx)
    }
    fn sees_pictures(&self) -> bool {
        self.sees
    }
    fn chat_stream(
        &self,
        _m: &[local::ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let out = self.reply()?;
        on_delta(&out.text);
        Ok(out.text)
    }
    fn chat_tools(&self, _req: &ResponsesRequest, _c: &CancelToken) -> Result<TurnOutput, String> {
        self.reply()
    }
}

/// The first decision the serve path made in the current step.
static DECIDED: Mutex<Option<Decision>> = Mutex::new(None);

pub(crate) fn note_decision(d: &Decision) {
    if hooks::clock().is_some() {
        lock(&DECIDED).get_or_insert_with(|| d.clone());
    }
}

struct FakeCloud(Arc<Mutex<Wire>>);

impl ModelClient for FakeCloud {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let out = lock(&self.0).answer(false, &req.model);
        if !out.text.is_empty() {
            sink(StreamEvent::TextDelta(out.text.clone()));
        }
        Ok(out)
    }
}

fn profile(m: &Machine) -> LocalProfile {
    let gpu = |vendor, integrated, unified| Gpu {
        vendor,
        name: "Replay GPU".into(),
        vram_mb: m.vram_mb,
        free_vram_mb: (m.vram_mb > 0).then_some(m.vram_mb),
        integrated,
        unified,
        driver: String::new(),
        device_id: None,
        gfx: None,
    };
    let mac = m.os == "macos";
    LocalProfile {
        os: if mac { "macos" } else { "linux" },
        arch: if mac { "aarch64" } else { "x86_64" },
        gpus: match m.gpu {
            sessions::Gpu::None => vec![],
            sessions::Gpu::Igpu => vec![gpu(GpuVendor::Intel, true, false)],
            sessions::Gpu::Discrete => vec![gpu(GpuVendor::Nvidia, false, false)],
            sessions::Gpu::Unified => vec![gpu(GpuVendor::Apple, false, true)],
        },
        cpu: CpuInfo::new(
            m.cores * 2,
            m.cores,
            0,
            if mac { CpuSimd::Neon } else { CpuSimd::Avx2 },
        ),
        ram_mb: m.ram_mb,
        free_ram_mb: Some(free_ram(m)),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: DiskKind::Nvme,
        ram_speed_mhz: None,
    }
}

fn free_ram(m: &Machine) -> u64 {
    m.ram_mb * 3 / 4
}

fn free_vram(m: &Machine) -> Option<u64> {
    (m.gpu == sessions::Gpu::Discrete).then_some(m.vram_mb * 15 / 16)
}

fn launch(m: &Machine, file: &Path, vision: bool) -> Result<LaunchArgs, String> {
    let model = catalog(id_of(file));
    let (backend, placement) = match m.gpu {
        sessions::Gpu::Discrete if model.run_mb > m.vram_mb => (Backend::Cuda, Placement::Split),
        sessions::Gpu::Discrete => (Backend::Cuda, Placement::Gpu),
        sessions::Gpu::Unified => (Backend::Metal, Placement::Gpu),
        _ => (Backend::Cpu, Placement::Cpu),
    };
    let projector = if vision {
        let file = local_vision::projector_for(file).map_err(|e| e.to_string())?;
        Some(Box::new(autoconfig::ProjectorArgs {
            file,
            mb: 1_000,
            off_gpu_flag: false,
        }))
    } else {
        None
    };
    let args = LaunchArgs {
        backend,
        fit: false,
        placement,
        ngl: match placement {
            Placement::Gpu => 99,
            Placement::Split => 24,
            Placement::Cpu => 0,
        },
        all_layers: 48,
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        fallback_offload: None,
        ctx: m.ctx.min(model.profile.ctx_max.unwrap_or(u32::MAX)),
        kv: KvType::Q8,
        threads: m.cores,
        cpu_threads: m.cores,
        threads_batch: None,
        batch: None,
        flash_attn: true,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: placement == Placement::Cpu,
        run: Default::default(),
        projector,
    };
    Ok(if local_gov::gpu_contended() {
        autoconfig::gaming_launch(&args)
    } else {
        args
    })
}

fn decode_tok_s(m: &Machine, model: &LocalModel) -> u64 {
    let listed = match m.gpu {
        sessions::Gpu::Discrete => model.tok_s.gpu,
        sessions::Gpu::Unified => model.tok_s.unified,
        _ => model.tok_s.cpu,
    };
    match u64::from(listed) {
        0 => m.decode_tok_s.max(1),
        n => n,
    }
}

fn load_ms(m: &Machine, model: &LocalModel) -> u64 {
    model.download_mb * m.load_ms_per_gb / 1_024
}

fn filler(tokens: u64) -> String {
    const LINE: &str = "The quarterly notes cover shipping times, supplier terms and staffing. ";
    LINE.repeat((tokens as usize * 4) / LINE.len() + 1)
}

fn say(role: &str, text: impl Into<String>) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn opening(history: u64) -> Vec<InputItem> {
    let mut input = vec![say(
        "system",
        format!("You are a helpful assistant. {}", filler(BASE_TOKENS)),
    )];
    for i in 0..history.div_ceil(2_000) {
        input.push(say(
            "user",
            format!("Earlier question {i}. {}", filler(1_000)),
        ));
        input.push(say("assistant", filler(1_000)));
    }
    input
}

fn tool_step(input: &mut Vec<InputItem>, call_id: String, output: String) {
    input.push(InputItem::FunctionCall {
        call_id: call_id.clone(),
        name: "read_file".into(),
        arguments: r#"{"path":"notes.txt"}"#.into(),
    });
    input.push(InputItem::FunctionCallOutput { call_id, output });
}

fn user_turn(input: &mut Vec<InputItem>, t: &Scripted) {
    let mut text = t.text.clone();
    if t.doc > 0 {
        let line = attach_send_line(AttachKind::Text, "notes.txt", "/home/user/notes.txt");
        text = format!("{text}\n\n{line}");
    }
    let mut content = vec![ContentPart::InputText(text)];
    content.extend((0..t.images).map(|_| ContentPart::InputImage(PNG.into())));
    input.push(InputItem::Message {
        role: "user".into(),
        content,
    });
    if t.doc > 0 {
        tool_step(input, format!("doc-{}", input.len()), filler(t.doc));
    }
}

fn request(session: &str, input: &[InputItem]) -> ResponsesRequest {
    let tool = |name: &str| {
        json!({
            "type": "function",
            "name": name,
            "description": "A tool.",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
        })
    };
    ResponsesRequest {
        model: ASK_MODEL.into(),
        effort: None,
        input: input.to_vec(),
        conversation_id: session.into(),
        tools: vec![tool("read_file"), tool("web_search")],
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    }
}

/// The call `stream_routed_for_turn` builds, decided at a fixed time.
fn decide(dir: &Path, req: &ResponsesRequest, turn: u64, now: u64) -> Decision {
    let (text, needs_image) = live::last_user_text(&req.input);
    let images = req
        .input
        .iter()
        .rev()
        .find_map(|i| match i {
            InputItem::Message { role, content } if role == "user" => Some(content),
            _ => None,
        })
        .map_or(0, |c| {
            let n = c.iter().filter(|p| matches!(p, ContentPart::InputImage(_)));
            n.count() as u32
        });
    let call = RouteCall {
        provider: super::PROVIDER_XAI,
        class: CLASS,
        model: &req.model,
        session: &req.conversation_id,
        turn_id: Some(turn),
        ctx_tokens: crate::compact::estimate_input_tokens(&req.input),
        text: &text,
        needs_image,
        images,
        guidance_tokens: local_fit::guidance_tokens(&req.input),
        request: Some(req),
        needs_tools: true,
        providers: true,
        private_text: super::private_text::found(&req.input),
        ..RouteCall::default()
    };
    live::decide(dir, &call, now)
}

/// Marks a session the way the app does for a chat or a project chat.
struct Surface {
    id: String,
    _code: Option<CodeSessionGuard>,
}

impl Surface {
    fn new(id: &str, project: bool) -> Self {
        code_guard::set_chat_only(id, !project);
        code_guard::set_project_chat(id, project);
        Self {
            id: id.into(),
            _code: project.then(|| CodeSessionGuard::set(id)),
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        code_guard::set_chat_only(&self.id, false);
        code_guard::set_project_chat(&self.id, false);
    }
}

fn forget_turns() {
    sticky::clear_all_residency();
    live::clear_session_models_for_test();
    light_start::reset_turns();
    light_start::clear_pending_swap();
    local::clear_start_error();
    local::note_local_verify_failed(false);
    local::note_fallback(false);
    local_gov::reset_for_test();
    gaming::set_active(false);
}

/// One simulated computer with its models installed.
struct Rig {
    machine: Machine,
    dir: PathBuf,
    wire: Arc<Mutex<Wire>>,
    tier: u8,
    _hooks: hooks::Armed,
    _cfg: crate::perm::ConfigGuard,
}

impl Rig {
    fn new(machine: &Machine) -> Self {
        forget_turns();
        let dir = setup_env(
            &format!("route-replay-{}", machine.name),
            true,
            false,
            false,
            None,
        );
        // Background loads read the process setting.
        // SAFETY: set before this child process starts any thread.
        unsafe { std::env::set_var("NYX_CONFIG", &dir) };
        let cfg = crate::perm::ConfigGuard::set(&dir);
        connectivity::set_state(NetState::Online);

        let has_local = !machine.models.is_empty();
        let models = dir.join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(dir.join("local")).unwrap();
        let bin = runtime_download::server_path(&dir);
        std::fs::create_dir_all(runtime_download::bin_dir(&dir)).unwrap();
        std::fs::write(&bin, b"replay engine").unwrap();
        std::fs::write(runtime_download::bin_dir(&dir).join("engine.json"), ENGINE).unwrap();
        super::local_flags::seed_help_for_test(&bin, HELP);
        for id in &machine.models {
            let m = catalog(id);
            std::fs::write(model_download::final_path(&models, m), b"").unwrap();
            assert!(
                model_download::complete(&models, m),
                "{id} needs more files"
            );
            if let Some(v) = m.projector {
                let file = models.join(catalog(v).file);
                std::fs::write(&file, b"").unwrap();
                local_vision::trust_projector(&file);
            }
        }
        if let Some(first) = machine.models.first() {
            model_download::activate(&models, catalog(first)).unwrap();
        }
        local_sidecar::clear_paths_cache();
        local_sidecar::set_quiet_hours(false);
        local_sidecar::set_keep_loaded(false);

        let hw = Hardware {
            gpu: match machine.gpu {
                sessions::Gpu::Discrete | sessions::Gpu::Unified => "Replay GPU".into(),
                _ => String::new(),
            },
            vram_mb: machine.vram_mb,
            ram_mb: machine.ram_mb,
            free_disk_mb: 500_000,
            disk_kind: DiskKind::Nvme,
            ram_speed_mhz: None,
        };
        local::set_device(local::Device {
            battery_low: false,
            low_end: nyx_core::local_setup::low_end(&hw),
        });
        let defaults = local_perf::defaults_for_with_cores(&hw, Some(machine.cores));
        local::set_ctx_cap(defaults.ctx);
        local_perf::set_defaults(defaults);
        let lp = profile(machine);
        autoconfig::set_profile(lp.clone(), dir.join("local"));
        let free = FreeNow {
            vram_free_mb: free_vram(machine),
            ram_free_mb: Some(free_ram(machine)),
        };
        autoconfig::set_free_probe(Arc::new(move || free));
        hardware_profiler::start(&dir, &lp);
        if let Some(first) = machine.models.first() {
            hardware_profiler::record(
                &dir,
                MicroBench {
                    model_id: first.clone(),
                    prefill_tok_s: machine.prefill_tok_s as f64,
                    decode_tok_s: machine.decode_tok_s as f64,
                },
            );
        }
        let tier = hardware_profiler::tier().expect("hardware plan").level();

        let sees = Some(vec!["text".to_string(), "image".to_string()]);
        let mut reg = load_registry(&dir);
        for rec in reg.models.values_mut() {
            if rec.sources.contains(&SourceKind::XaiApi) {
                rec.meta.input_modalities = sees.clone();
            }
        }
        for (id, mut p) in read_profiles(&dir) {
            if reg
                .get(&id)
                .is_some_and(|r| r.sources.contains(&SourceKind::XaiApi))
            {
                p.metadata.input_modalities = sees.clone();
                write_profile(&dir, &mut p).unwrap();
            }
        }
        let mut rows: Vec<ModelMeta> = Vec::new();
        if has_local {
            rows.extend(local::TIERS.iter().map(|t| local::tier_meta(t)));
            rows.extend(
                machine
                    .models
                    .iter()
                    .map(|id| local::catalog_model_meta(catalog(id))),
            );
        }
        reg.apply_refresh(&[Listing::new(SourceKind::Local, rows)], &[], 2);
        save_registry(&dir, &reg).unwrap();
        super::table::rebuild(&dir, None, true, NOW);

        let wire = Arc::new(Mutex::new(Wire::default()));
        let (m, w) = (machine.clone(), wire.clone());
        let start: hooks::Launch = Arc::new(move |file, vision| {
            if lock(&w).fault == Fault::Dead {
                return Err("the engine exited during startup".into());
            }
            let args = launch(&m, file, vision)?;
            lock(&w).load_ms += load_ms(&m, catalog(id_of(file)));
            Ok(args)
        });
        let w = wire.clone();
        let make: hooks::Make = Arc::new(move |busy| {
            let loaded = local_sidecar::loaded().expect("a server is up");
            let args = loaded.launch.expect("a planned launch");
            Arc::new(FakeLocal {
                wire: w.clone(),
                model: id_of(&loaded.model),
                ctx: u64::from(args.ctx),
                sees: args.projector.is_some(),
                _busy: Mutex::new(busy),
            })
        });
        local::set_enabled(has_local);
        let rig = Self {
            machine: machine.clone(),
            dir,
            wire,
            tier,
            _hooks: hooks::arm(NOW, start, make),
            _cfg: cfg,
        };
        rig.room(10, false);
        rig
    }

    fn has_local(&self) -> bool {
        !self.machine.models.is_empty()
    }

    fn room(&self, cpu: u8, low: bool) {
        let share = |mb: u64| if low { mb / 4 } else { mb };
        let room = local_scale::Room {
            free_vram_mb: free_vram(&self.machine).map(share),
            free_ram_mb: share(free_ram(&self.machine)),
            cpu_busy_pct: Some(cpu),
            on_battery: false,
            unified: self.machine.gpu == sessions::Gpu::Unified,
        };
        local_scale::set_room(room, local_sidecar::unix_ms());
    }

    /// The sampler's ticks, each background load finished before the next.
    fn tick(&self) {
        if !self.has_local() {
            return;
        }
        local_sidecar::tick_governor();
        hooks::settle();
        local_sidecar::tick_scale(&self.dir);
        hooks::settle();
        local_sidecar::tick_swap_back(&self.dir);
        hooks::settle();
        local_sidecar::tick_keep_warm(&self.dir, local::warm_wanted());
        hooks::settle();
        local_sidecar::tick_idle_unload();
    }

    fn fresh(&self) {
        hooks::reset();
        forget_turns();
        *lock(&self.wire) = Wire::default();
        self.room(10, false);
        self.tick();
        lock(&self.wire).load_ms = 0;
    }

    fn best(&self, domain: Domain) -> u8 {
        let skills = self
            .machine
            .models
            .iter()
            .map(|id| skill(catalog(id), domain));
        skills.max().unwrap_or(0)
    }

    fn local_pick(&self, model: &str, domain: Domain) -> Pick {
        let bare = model.strip_prefix("local:").unwrap_or(model);
        match nyx_core::local_setup::model_by_id(bare) {
            Some(m) => Pick::Local {
                model: m.id.into(),
                skill: Some(skill(m, domain)),
            },
            // A generic tier runs whatever is loaded.
            None => Pick::Local {
                model: model.into(),
                skill: local_sidecar::loaded().map(|l| skill(catalog(id_of(&l.model)), domain)),
            },
        }
    }

    fn online_pick(&self, model: &str, rules: &[String], t: &Scripted) -> Pick {
        let reason = if t.online {
            report::USER_CHOICE.to_string()
        } else {
            report::fallback_reason(rules, route_mode::reason_code(rules, false))
        };
        Pick::Online {
            model: model.into(),
            reason,
        }
    }

    fn pick(&self, d: &Decision, t: &Scripted) -> Pick {
        if d.paused() {
            Pick::Held
        } else if d.on_device() {
            self.local_pick(&d.route.model, t.domain)
        } else {
            self.online_pick(&d.send_model(ASK_MODEL), &d.route.rule_ids, t)
        }
    }

    fn asks(&self, asks: &[Scripted]) -> Vec<(Turn, Decision)> {
        self.fresh();
        let mut out = Vec::new();
        for (i, t) in asks.iter().enumerate() {
            sticky::clear_all_residency();
            live::clear_session_models_for_test();
            let id = non_holdout_session(&format!("replay-{}-ask{i}", self.machine.name));
            let _surface = Surface::new(&id, false);
            let mut input = opening(t.history);
            user_turn(&mut input, t);
            let d = decide(&self.dir, &request(&id, &input), 1, NOW);
            route_mode::end_turn(&id);
            let routed = self.pick(&d, t);
            out.push((
                Turn {
                    level: t.level,
                    best_skill: self.best(t.domain),
                    served: routed.clone(),
                    routed,
                    load_ms: 0,
                    active_ms: 0,
                },
                d,
            ));
        }
        out
    }

    fn session(&self, s: &Session) -> SessionReport {
        self.fresh();
        let id = non_holdout_session(&format!("replay-{}-{}", self.machine.name, s.name));
        let _surface = Surface::new(&id, s.project);
        let mut input = opening(s.turns[0].history);
        let mut cached = 0;
        let mut was_busy = false;
        let mut turns = Vec::new();
        for (i, t) in s.turns.iter().enumerate() {
            hooks::advance(t.gap_secs * 1_000);
            self.room(t.cpu, t.low_mem);
            gaming::set_active(t.game);
            let _busy = ForceContendedGuard::set(t.busy);
            if t.game {
                local_gov::apply(GovLevel::Throttle, "a game is running");
            } else if local_gov::level() != GovLevel::Normal {
                local_gov::apply(GovLevel::Normal, "normal use");
            }
            if t.busy && !was_busy {
                local_sidecar::unload_for_contention("another app needs the memory");
            }
            was_busy = t.busy;
            self.tick();
            if t.fault == Fault::Dead {
                local_sidecar::stop_global();
            }
            lock(&self.wire).fault = t.fault;
            user_turn(&mut input, t);
            turns.push(self.turn(&id, i, t, &mut input, &mut cached));
            lock(&self.wire).fault = Fault::None;
        }
        SessionReport {
            name: s.name.clone(),
            kind: s.kind.clone(),
            metrics: Metrics::of(&turns),
            turns,
        }
    }

    fn turn(
        &self,
        id: &str,
        i: usize,
        t: &Scripted,
        input: &mut Vec<InputItem>,
        cached: &mut u64,
    ) -> Turn {
        let turn_id = live::new_user_turn_id();
        if t.online {
            route_mode::note_override(&self.dir, id, TurnOverride::RetryFrontier).unwrap();
        }
        handoff::begin(id);
        let scope = escalate::TurnScope::begin(id);
        cost_aware::begin_turn(id, turn_id);
        let cloud = FakeCloud(self.wire.clone());
        let reply = if t.relation == sessions::Relation::Ack {
            Level::Light.reply_tokens() / 5
        } else {
            t.level.reply_tokens()
        };
        let (mut routed, mut served) = (Pick::Held, Pick::Held);
        let mut active_ms = 0;
        let mut ok = false;
        let mut step_model: Option<String> = None;
        for step in 0..=t.steps {
            let prompt = crate::compact::estimate_input_tokens(input);
            let last = step == t.steps;
            let call = (!last).then(|| format!("call-{i}-{step}"));
            let out_tokens = if last { reply } else { 80 };
            let loads_before = {
                let mut w = lock(&self.wire);
                w.served = None;
                w.call = call.clone();
                w.prompt_tokens = prompt;
                w.reply_tokens = out_tokens;
                w.load_ms
            };
            *lock(&DECIDED) = None;
            let mut req = request(id, input);
            if let Some(model) = &step_model {
                req.model = model.clone();
            }
            let out = live::stream_routed_for_turn(
                &cloud,
                &req,
                &CancelToken::new(),
                &mut |_| {},
                CLASS,
                Some(turn_id),
                None,
            );
            hooks::settle();
            let (got, loaded) = {
                let w = lock(&self.wire);
                (w.served.clone(), w.load_ms > loads_before)
            };
            let steer = route_mode::mode_rules(route_mode::last_steer(id));
            let decided = lock(&DECIDED).take();
            let mut rules = decided
                .as_ref()
                .map(|d| d.route.rule_ids.clone())
                .unwrap_or_default();
            rules.extend(steer.iter().cloned());
            let step_routed = match &decided {
                Some(d) if !d.paused() && !d.on_device() => {
                    self.online_pick(&d.send_model(ASK_MODEL), &rules, t)
                }
                Some(d) => self.pick(d, t),
                None => Pick::Held,
            };
            let left_local = matches!(step_routed, Pick::Local { .. });
            if step == 0 {
                routed = step_routed;
            }
            let (Ok(out), Some((here, model))) = (out, got) else {
                served = Pick::Held;
                ok = false;
                break;
            };
            ok = true;
            if here {
                let m = catalog(&model);
                let window = u64::from(self.machine.ctx);
                let seen = prompt.min(window);
                let fresh = if loaded {
                    seen
                } else {
                    seen.saturating_sub(*cached)
                };
                *cached = seen;
                active_ms += fresh * 1_000 / self.machine.prefill_tok_s.max(1)
                    + out_tokens * 1_000 / decode_tok_s(&self.machine, m);
                served = self.local_pick(&model, t.domain);
            } else {
                if left_local {
                    rules = log::route_records(&self.dir, 1)
                        .pop()
                        .map(|(_, r)| {
                            let hops = r.handoffs.into_iter().map(|h| h.rule);
                            hops.chain(r.rule_ids).collect()
                        })
                        .unwrap_or_default();
                    rules.push("handoff:error".into());
                }
                active_ms += ONLINE_MS;
                let mut pick = self.online_pick(&model, &rules, t);
                // A later step only holds the lock the first one took.
                if let (Pick::Online { reason, .. }, Pick::Online { reason: first, .. }) =
                    (&mut pick, &served)
                {
                    if reason == "stage3:loop_lock" {
                        reason.clone_from(first);
                    }
                }
                served = pick;
            }
            if last {
                input.push(say("assistant", out.text));
                break;
            }
            let call_id = call.unwrap_or_default();
            let strike = here && step == 0 && t.fault == Fault::Strike;
            let output = if strike {
                "error: invalid arguments"
            } else {
                "The file holds the expected settings."
            };
            tool_step(input, call_id, output.into());
            if strike {
                step_model = self.strike(id, &model, input);
            }
        }
        if ok && t.fault == Fault::Verify && matches!(served, Pick::Local { .. }) {
            local::note_local_verify_failed_with_reason("the build failed after the edit");
        }
        drop(scope);
        cost_aware::finalize_turn(id, turn_id, ok);
        telemetry::finalize_turn(&self.dir, id, turn_id, ok);
        local_live::take_line(id);
        let load_ms = std::mem::take(&mut lock(&self.wire).load_ms);
        let active_ms = active_ms + load_ms;
        hooks::advance(active_ms);
        Turn {
            level: t.level,
            best_skill: self.best(t.domain),
            routed,
            served,
            load_ms,
            active_ms,
        }
    }

    /// What the run loop does when a local model strikes out. Returns the
    /// stronger local model the rest of the turn asks for.
    fn strike(&self, id: &str, model: &str, input: &[InputItem]) -> Option<String> {
        let stay =
            escalate::local_only(&self.dir, id) || action_escalate::stay_local_from_history(input);
        let forced = if stay {
            None
        } else {
            action_escalate::situational_cloud_required()
        };
        if forced.is_none() {
            if let Some(next) = action_escalate::pick_stronger_local(model, &[model.into()], true) {
                escalate::hold(id, &next);
                return Some(next);
            }
        }
        if stay || !live::frontier_ready(&self.dir, id, input) {
            return None;
        }
        let trigger = match forced {
            Some(SituationalCloud::Gaming) => StrikeTrigger::Gaming,
            Some(SituationalCloud::Contended) => StrikeTrigger::Contended,
            None => StrikeTrigger::ToolErrors,
        };
        escalate::strike_out_with(id, trigger, Some(model.into()));
        None
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        hooks::reset();
        telemetry::flush();
        local::set_enabled(false);
        forget_turns();
        hardware_tier::set_live_model(None);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn golden_line(label: &str, d: &Decision) -> String {
    format!(
        "{label} | {} | {} | {} | {} | {}\n",
        if d.paused() { "held" } else { "sent" },
        d.route.provider,
        d.route.model,
        d.route.effort.as_deref().unwrap_or("-"),
        d.route.rule_ids.join(",")
    )
}

/// Every decision on a computer with no local model, at fixed times.
fn golden(rig: &Rig, asks: &[Scripted], sessions: &[Session]) -> String {
    let mut out = String::new();
    for (i, (_, d)) in rig.asks(asks).iter().enumerate() {
        out.push_str(&golden_line(&format!("ask {i}"), d));
    }
    let mut now = NOW;
    for s in sessions {
        rig.fresh();
        let id = non_holdout_session(&format!("replay-golden-{}", s.name));
        let _surface = Surface::new(&id, s.project);
        let mut input = opening(s.turns[0].history);
        for (i, t) in s.turns.iter().enumerate() {
            now += t.gap_secs * 1_000;
            gaming::set_active(t.game);
            let _busy = ForceContendedGuard::set(t.busy);
            user_turn(&mut input, t);
            let d = decide(&rig.dir, &request(&id, &input), i as u64 + 1, now);
            route_mode::end_turn(&id);
            out.push_str(&golden_line(&format!("{} {i}", s.name), &d));
            input.push(say("assistant", REPLY));
        }
    }
    out
}

fn replay(machine: &Machine, asks: &[Scripted], sessions: &[Session]) -> MachineReport {
    let baseline: BTreeMap<String, Option<report::Score>> =
        serde_json::from_str(sessions::SUCCESS).expect("task_success.json");
    let evals = std::env::var_os("NYX_ROUTE_REPLAY_EVAL").map(PathBuf::from);
    let rig = Rig::new(machine);
    assert_eq!(rig.tier, machine.tier, "{} tier", machine.name);
    let single: Vec<Turn> = rig.asks(asks).into_iter().map(|(t, _)| t).collect();
    let played = sessions.iter().map(|s| rig.session(s)).collect();
    let guards = report::guards(&baseline, evals.as_deref());
    MachineReport::new(&machine.name, rig.tier, &single, played, guards)
}

fn machine(name: &str) -> Machine {
    sessions::machines()
        .into_iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no machine {name}"))
}

/// What one child process replays.
fn run_job(job: &str) -> String {
    let (kind, name) = job.split_once(':').expect("job");
    let (m, asks, sessions) = (machine(name), sessions::asks(), sessions::sessions());
    match kind {
        "full" => serde_json::to_string(&replay(&m, &asks, &sessions)).unwrap(),
        "sample" => {
            let asks: Vec<Scripted> = asks.into_iter().step_by(10).collect();
            let some: Vec<Session> = sessions
                .into_iter()
                .filter(|s| ["mixed", "failures", "pressure"].contains(&s.name.as_str()))
                .collect();
            serde_json::to_string(&replay(&m, &asks, &some)).unwrap()
        }
        "golden" => golden(&Rig::new(&m), &asks, &sessions),
        _ => panic!("unknown job {job}"),
    }
}

/// In a child process: run its job and report that this was one.
fn child_job() -> bool {
    let Ok(spec) = std::env::var(JOB) else {
        return false;
    };
    let (job, out) = spec.split_once('=').expect("job spec");
    std::fs::write(out, run_job(job)).unwrap();
    true
}

/// The router keeps process-wide state, so each machine replays in a fresh
/// process of its own. That also lets them run side by side.
fn in_children(test: &str, jobs: &[String]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let width = std::thread::available_parallelism().map_or(2, |n| n.get());
    let run = |i: usize| {
        let (result, log) = (
            dir.path().join(format!("{i}.out")),
            dir.path().join(format!("{i}.log")),
        );
        let sink = std::fs::File::create(&log).unwrap();
        let mut cmd = nyx_core::proc_util::command(&exe);
        cmd.args(["--exact", &format!("route::replay::{test}"), "--nocapture"])
            .env(JOB, format!("{}={}", jobs[i], result.display()))
            .env("NYX_CONFIG", dir.path().join(format!("{i}.cfg")))
            .stdin(Stdio::null())
            .stdout(sink.try_clone().unwrap())
            .stderr(sink);
        for var in ["LLAMA_SERVER", "LOCAL_MODEL", "MODELS_DIR"] {
            cmd.env_remove(format!("NYX_{var}"));
            cmd.env_remove(format!("GROKHUB_{var}"));
        }
        let status = cmd.spawn().unwrap().wait().unwrap();
        assert!(
            status.success(),
            "replay {} failed: {}",
            jobs[i],
            std::fs::read_to_string(&log).unwrap_or_default()
        );
        std::fs::read_to_string(result).expect("replay result")
    };
    let next = AtomicUsize::new(0);
    let mut out: Vec<(usize, String)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..width.min(jobs.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::SeqCst);
                        if i >= jobs.len() {
                            return done;
                        }
                        done.push((i, run(i)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    out.sort();
    out.into_iter().map(|(_, o)| o).collect()
}

#[test]
fn route_replay_report() {
    if child_job() {
        return;
    }
    let (machines, asks, sessions) = (sessions::machines(), sessions::asks(), sessions::sessions());
    let jobs: Vec<String> = machines
        .iter()
        .map(|m| format!("full:{}", m.name))
        .collect();
    let reports: Vec<MachineReport> = in_children("route_replay_report", &jobs)
        .iter()
        .map(|j| serde_json::from_str(j).unwrap())
        .collect();
    let total: usize = sessions.iter().map(|s| s.turns.len()).sum();
    for r in &reports {
        assert_eq!(r.all.served.switch_rate.of, total as u64);
        assert_eq!(r.asks.held.of, asks.len() as u64);
    }
    let mut text = report::render(&reports);
    let sections: Vec<&str> = text.split("\n== ").skip(1).collect();
    assert_eq!(sections.len(), machines.len());
    for section in sections {
        for metric in [
            "switch rate",
            "bounce rate",
            "online fallback rate",
            "fallback reasons",
            "under-powered rate",
            "decision mismatch",
            "swap time share",
            "task success coding",
            "task success do-anything",
        ] {
            assert!(section.contains(metric), "{metric} missing in {section}");
        }
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/route-replay");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("report.json");
    std::fs::write(&file, serde_json::to_string_pretty(&reports).unwrap()).unwrap();
    let _ = writeln!(text, "\nWrote {}", file.display());
    println!("{text}");
}

#[test]
fn route_replay_repeats_exactly() {
    if child_job() {
        return;
    }
    let job = "sample:tier2".to_string();
    let runs = in_children("route_replay_repeats_exactly", &[job.clone(), job]);
    assert!(runs[0].contains("\"side\":\"local\""), "{}", runs[0]);
    assert!(
        runs[0] == runs[1],
        "two replays differ:\n{}\n{}",
        runs[0],
        runs[1]
    );
}

#[test]
fn route_replay_no_local_golden() {
    if child_job() {
        return;
    }
    let got = in_children("route_replay_no_local_golden", &["golden:no_local".into()]).remove(0);
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/route_replay/no_local.golden");
    if std::env::var_os("NYX_ROUTE_REPLAY_BLESS").is_some() {
        std::fs::write(&file, &got).unwrap();
    }
    let want = std::fs::read_to_string(&file)
        .expect("golden file")
        .replace("\r\n", "\n");
    if let Some((w, g)) = want.lines().zip(got.lines()).find(|(w, g)| w != g) {
        panic!("no-local routing changed\nwant: {w}\n got: {g}");
    }
    assert!(want == got, "no-local golden file length changed");
}
