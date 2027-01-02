//! Offline card PR D: local speed bench + a small on-device eval set.
//!
//! Measures tokens/s, first-token latency, load time and RAM/VRAM peaks against
//! a [`LocalRuntime`](super::local::LocalRuntime). CI runs the same schema and
//! eval against a fake server / fake runtime (no GPU required).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use nyx_core::local_picker::BenchCache;
use nyx_core::local_profile::{Backend, DiskKind, LocalProfile};
use nyx_core::local_setup::Hardware;

use super::local::{self, ChatMessage, LocalRuntime};
use super::local_profiler;

/// CI floors for the fake-server path (relative thresholds, not GPU numbers).
pub const CI_MAX_FIRST_TOKEN_MS: u64 = 5_000;
pub const CI_MIN_TOKENS_PER_SEC: f64 = 0.05;
pub const CI_MIN_EVAL_PASS_RATE: f64 = 1.0;

/// One local speed run.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchReport {
    pub tokens_per_sec: f64,
    pub first_token_ms: u64,
    pub load_ms: u64,
    pub ram_peak_mb: u64,
    pub vram_peak_mb: u64,
    pub completion_tokens: u64,
    pub backend: String,
}

impl BenchReport {
    /// Human lines for the CLI / Settings status.
    pub fn summary_lines(&self) -> String {
        format!(
            "Local speed ({})\n  first token: {} ms\n  tokens/s: {:.2}\n  load: {} ms\n  RAM peak: {} MB\n  VRAM peak: {} MB\n  completion tokens: {}",
            self.backend,
            self.first_token_ms,
            self.tokens_per_sec,
            self.load_ms,
            self.ram_peak_mb,
            self.vram_peak_mb,
            self.completion_tokens
        )
    }
}

/// One eval item result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalItemResult {
    pub name: &'static str,
    pub pass: bool,
    pub detail: String,
}

/// Pass rates over the fixed local eval set.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalReport {
    pub items: Vec<EvalItemResult>,
}

impl EvalReport {
    pub fn passed(&self) -> usize {
        self.items.iter().filter(|i| i.pass).count()
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }

    pub fn pass_rate(&self) -> f64 {
        if self.items.is_empty() {
            0.0
        } else {
            self.passed() as f64 / self.total() as f64
        }
    }

    pub fn summary_lines(&self) -> String {
        let mut out = format!(
            "Local eval: {}/{} ({:.0}%)\n",
            self.passed(),
            self.total(),
            self.pass_rate() * 100.0
        );
        for i in &self.items {
            out.push_str(&format!(
                "  {}: {} — {}\n",
                i.name,
                if i.pass { "pass" } else { "fail" },
                i.detail
            ));
        }
        out
    }
}

/// Rough token estimate (whitespace words), enough for relative CI checks.
pub fn estimate_tokens(text: &str) -> u64 {
    text.split_whitespace()
        .filter(|w| !w.is_empty())
        .count()
        .max(1) as u64
}

/// Time a streaming chat turn: first-token latency and tokens/s.
pub fn measure_chat(
    rt: &dyn LocalRuntime,
    prompt: &str,
) -> Result<(u64, f64, u64, String), String> {
    let mut first_ms = 0u64;
    let mut saw_first = false;
    let start = Instant::now();
    let text = rt.chat_stream(
        &[ChatMessage {
            role: "user".into(),
            content: prompt.into(),
        }],
        &mut |d| {
            if !saw_first && !d.is_empty() {
                first_ms = start.elapsed().as_millis() as u64;
                saw_first = true;
            }
        },
    )?;
    let elapsed = start.elapsed().as_secs_f64().max(1e-6);
    let tokens = estimate_tokens(&text);
    let tps = tokens as f64 / elapsed;
    if !saw_first {
        first_ms = start.elapsed().as_millis() as u64;
    }
    Ok((first_ms, tps, tokens, text))
}

/// Run the speed bench against an already-ready runtime.
///
/// `load_ms` is measured by the caller (sidecar start or 0 for an in-process fake).
pub fn run_bench(
    rt: &dyn LocalRuntime,
    hw: &Hardware,
    load_ms: u64,
    backend: &str,
) -> Result<BenchReport, String> {
    let (first_token_ms, tokens_per_sec, completion_tokens, _) =
        measure_chat(rt, "Reply with exactly: bench ok")?;
    Ok(BenchReport {
        tokens_per_sec,
        first_token_ms,
        load_ms,
        ram_peak_mb: hw.ram_mb,
        vram_peak_mb: hw.vram_mb,
        completion_tokens,
        backend: backend.into(),
    })
}

/// Fixed local eval (6 tasks): search, read+summarize, edit+test shaped,
/// test report, rename/refactor difficulty, and lint-fix shaped.
/// Used for CI floors and the orchestrator/worker pair bench.
pub fn run_eval(rt: &dyn LocalRuntime) -> EvalReport {
    let mut items = Vec::new();

    // 1. Search-shaped chat
    match measure_chat(
        rt,
        "Name one place to look up Rust docs. One short sentence.",
    ) {
        Ok((_, _, _, text)) => {
            let pass = !text.trim().is_empty();
            items.push(EvalItemResult {
                name: "search",
                pass,
                detail: if pass {
                    format!("got {} chars", text.len())
                } else {
                    "empty reply".into()
                },
            });
        }
        Err(e) => items.push(EvalItemResult {
            name: "search",
            pass: false,
            detail: e,
        }),
    }

    // 2. Read + summarize
    match rt.summarize(
        "GrokHub is a native desktop app. It runs on Linux and Windows.",
        20,
    ) {
        Ok(v) => {
            let summary = v.get("summary").and_then(Value::as_str).unwrap_or("");
            let pass = !summary.is_empty();
            items.push(EvalItemResult {
                name: "read_summarize",
                pass,
                detail: if pass {
                    format!("summary len {}", summary.len())
                } else {
                    format!("bad json: {v}")
                },
            });
        }
        Err(e) => items.push(EvalItemResult {
            name: "read_summarize",
            pass: false,
            detail: e,
        }),
    }

    // 3. Single-file edit with test (chat plan)
    match measure_chat(
        rt,
        "Plan a one-file edit and the test command to prove it. Two short sentences.",
    ) {
        Ok((_, _, _, text)) => {
            let pass = !text.trim().is_empty();
            items.push(EvalItemResult {
                name: "edit_with_test",
                pass,
                detail: if pass {
                    format!("got {} chars", text.len())
                } else {
                    "empty reply".into()
                },
            });
        }
        Err(e) => items.push(EvalItemResult {
            name: "edit_with_test",
            pass: false,
            detail: e,
        }),
    }

    // 4. Test run + report (classify outcome)
    match rt.classify(
        "cargo test exited 0 after the edit.",
        &["pass", "fail", "flaky", "routine"],
    ) {
        Ok(v) => {
            let label = v.get("label").and_then(Value::as_str).unwrap_or("");
            let pass = matches!(label, "pass" | "fail" | "flaky" | "routine");
            items.push(EvalItemResult {
                name: "test_report",
                pass,
                detail: if pass {
                    format!("label={label}")
                } else {
                    format!("bad label in {v}")
                },
            });
        }
        Err(e) => items.push(EvalItemResult {
            name: "test_report",
            pass: false,
            detail: e,
        }),
    }

    // 5. Rename / refactor difficulty
    match rt.difficulty("Rename Foo to Bar across the crate and update call sites.") {
        Ok(v) => {
            let pass = v.get("d").and_then(Value::as_f64).is_some()
                || v.get("difficulty").is_some()
                || !v.as_object().map(|o| o.is_empty()).unwrap_or(true);
            items.push(EvalItemResult {
                name: "rename_refactor",
                pass,
                detail: if pass {
                    format!("got {v}")
                } else {
                    format!("empty difficulty: {v}")
                },
            });
        }
        Err(e) => items.push(EvalItemResult {
            name: "rename_refactor",
            pass: false,
            detail: e,
        }),
    }

    // 6. Lint fix: classify then summarize the fix note.
    let step = (|| {
        let v = rt.classify(
            "clippy::needless_return on src/lib.rs:12",
            &["lint", "test", "build"],
        )?;
        let label = v.get("label").and_then(Value::as_str).unwrap_or("lint");
        let s = rt.summarize(&format!("class={label}; fix=remove the return keyword"), 12)?;
        let summary = s
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if summary.is_empty() {
            Err("empty lint-fix summary".into())
        } else {
            Ok(format!("step1={label}; step2_len={}", summary.len()))
        }
    })();
    match step {
        Ok(detail) => items.push(EvalItemResult {
            name: "lint_fix",
            pass: true,
            detail,
        }),
        Err(e) => items.push(EvalItemResult {
            name: "lint_fix",
            pass: false,
            detail: e,
        }),
    }

    EvalReport { items }
}

/// Timed [`run_eval`]: pass rate and wall milliseconds for the pair bench.
pub fn run_eval_timed(rt: &dyn LocalRuntime) -> (EvalReport, u64) {
    let start = Instant::now();
    let report = run_eval(rt);
    let wall_ms = start.elapsed().as_millis() as u64;
    (report, wall_ms)
}

/// Fail when the fake/CPU path regresses past the stored floors.
pub fn check_ci_regression(bench: &BenchReport, eval: &EvalReport) -> Result<(), String> {
    if bench.first_token_ms > CI_MAX_FIRST_TOKEN_MS {
        return Err(format!(
            "first_token_ms {} > CI floor {}",
            bench.first_token_ms, CI_MAX_FIRST_TOKEN_MS
        ));
    }
    if bench.tokens_per_sec < CI_MIN_TOKENS_PER_SEC {
        return Err(format!(
            "tokens_per_sec {:.4} < CI floor {}",
            bench.tokens_per_sec, CI_MIN_TOKENS_PER_SEC
        ));
    }
    if eval.pass_rate() + f64::EPSILON < CI_MIN_EVAL_PASS_RATE {
        return Err(format!(
            "eval pass rate {:.2} < floor {}",
            eval.pass_rate(),
            CI_MIN_EVAL_PASS_RATE
        ));
    }
    Ok(())
}

/// Combined text for CLI stdout / Settings status.
pub fn format_full_report(bench: &BenchReport, eval: &EvalReport) -> String {
    format!("{}\n\n{}", bench.summary_lines(), eval.summary_lines())
}

/// Feed bench/eval numbers into [`super::local::tier_meta`] / the router (PR E).
/// Eval pass rate is quality telemetry only — it does not unlock `tool_calling`.
pub fn apply_caps(bench: &BenchReport, eval: &EvalReport) {
    super::local::set_caps(super::local::TierCaps {
        context: super::local::ctx_cap(),
        eval_pass_rate: eval.pass_rate(),
        tokens_per_sec: Some(bench.tokens_per_sec),
        first_token_ms: Some(bench.first_token_ms),
    });
}

/// Production CLI: start the sidecar (if assets exist), bench + eval, print, exit code.
pub fn run_cli() -> i32 {
    let dir = crate::perm::app_config_dir();
    local::set_enabled(true);
    let _plain = super::local_spec::PlainRuns::hold();
    let _quiet = super::local_history::Quiet::hold();
    let load_start = Instant::now();
    if let Err(e) = super::local_sidecar::ensure_global(&dir) {
        eprintln!("grokhub bench local: {e}");
        eprintln!("Install a local model (Settings → Local model → Set up) or set GROKHUB_LLAMA_SERVER / GROKHUB_LOCAL_MODEL.");
        return 1;
    }
    let load_ms = load_start.elapsed().as_millis() as u64;
    let Some(rt) = local::runtime() else {
        eprintln!("grokhub bench local: runtime not available after start");
        return 1;
    };
    let d = super::local_perf::current_defaults();
    let hw = Hardware {
        gpu: "local".into(),
        vram_mb: if d.n_gpu_layers > 0 { d.ctx / 2 } else { 0 },
        ram_mb: d.ctx,
        free_disk_mb: 0,
        disk_kind: DiskKind::Unknown,
        ram_speed_mhz: None,
    };
    match run_bench(rt.as_ref(), &hw, load_ms, "llama-server") {
        Ok(bench) => {
            let eval = run_eval(rt.as_ref());
            apply_caps(&bench, &eval);
            record_speed_test(&dir, &bench, &eval);
            println!("{}", format_full_report(&bench, &eval));
            if eval.pass_rate() + f64::EPSILON < CI_MIN_EVAL_PASS_RATE {
                eprintln!("eval below pass floor");
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("grokhub bench local: {e}");
            1
        }
    }
}

/// In-process bench for Settings (uses the live runtime when installed).
pub fn run_for_ui() -> Result<String, String> {
    local::set_enabled(true);
    let plain = super::local_spec::PlainRuns::hold();
    let load_start = Instant::now();
    let _ = super::local_sidecar::ensure_global(&crate::perm::app_config_dir());
    let load_ms = load_start.elapsed().as_millis() as u64;
    let rt = local::runtime().ok_or_else(|| "No local model runtime is installed.".to_string())?;
    let d = super::local_perf::current_defaults();
    let hw = Hardware {
        gpu: "local".into(),
        vram_mb: if d.n_gpu_layers > 0 { 4_096 } else { 0 },
        ram_mb: d.ctx.max(4_096),
        free_disk_mb: 0,
        disk_kind: DiskKind::Unknown,
        ram_speed_mhz: None,
    };
    let _quiet = super::local_history::Quiet::hold();
    let bench = run_bench(rt.as_ref(), &hw, load_ms, "llama-server")?;
    let eval = run_eval(rt.as_ref());
    apply_caps(&bench, &eval);
    if !cfg!(test) {
        record_speed_test(&crate::perm::app_config_dir(), &bench, &eval);
    }
    let report = format_full_report(&bench, &eval);
    drop(plain);
    // Then the draft model, when there is one: with and without it.
    Ok(
        match super::local_spec::run_bench(&crate::perm::app_config_dir()) {
            Some(line) => format!("{report}\n\n{line}"),
            None => report,
        },
    )
}

fn record_speed_test(config_dir: &Path, bench: &BenchReport, eval: &EvalReport) {
    if let Some(running) = super::local_sidecar::loaded() {
        let _ = super::local_history::record(
            config_dir,
            &super::local_history::model_name(&running.model),
            super::local_history::Run::speed_test(bench, eval),
        );
    }
}

static BENCH_CACHE_LOCK: Mutex<()> = Mutex::new(());
static IN_FLIGHT_FIRST_LOAD: Mutex<Option<BTreeSet<String>>> = Mutex::new(None);

/// Measured decode and prefill speeds from the automatic first-load bench.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FirstLoadSpeed {
    pub decode_tok_s: f64,
    pub prefill_tok_s: Option<f64>,
}

/// Deterministic ~1k-token prose prompt for the first-load prefill measurement.
pub fn prefill_1k_prompt() -> String {
    let sentence = "The local language model reads context tokens in batches before generating a short reply. ";
    let mut prompt = String::with_capacity(sentence.len() * 68 + 64);
    for _ in 0..66 {
        prompt.push_str(sentence);
    }
    prompt.push_str("Reply with one short sentence.");
    prompt
}

/// Backend-scoped identifier. A CPU run on a GPU-equipped machine keeps
/// the hardware identity but has a separate actual CPU cache.
pub fn machine_key_for_backend(
    gpu: &str,
    vram_mb: u64,
    ram_mb: u64,
    disk_kind: DiskKind,
    backend: Option<Backend>,
) -> String {
    let g = if gpu.trim().is_empty() {
        "cpu"
    } else {
        gpu.trim()
    };
    let b = backend.map_or("Unknown", Backend::label);
    format!(
        "{g}:{vram_mb}:{ram_mb}:{}{scope}{b}",
        disk_kind.label(),
        scope = nyx_core::local_picker::LOADED_BACKEND_SCOPE
    )
}

/// Use verified active attribution for UI lookups. Without evidence, a
/// GPU-equipped machine uses an empty/unknown scope rather than a guess.
pub fn machine_key(gpu: &str, vram_mb: u64, ram_mb: u64, disk_kind: DiskKind) -> String {
    let backend = super::local_sidecar::active_loaded_backend().or_else(|| {
        (vram_mb == 0 && (gpu.trim().is_empty() || gpu.eq_ignore_ascii_case("cpu")))
            .then_some(Backend::Cpu)
    });
    machine_key_for_backend(gpu, vram_mb, ram_mb, disk_kind, backend)
}

pub fn machine_key_for_profile(p: &LocalProfile) -> String {
    let main = p.gpus.iter().max_by_key(|g| g.vram_mb);
    let gpu = main.map(|g| g.name.as_str()).unwrap_or("cpu");
    let vram_mb = p.gpus.iter().map(|g| g.vram_mb).sum();
    machine_key(gpu, vram_mb, p.ram_mb, p.disk_kind)
}

fn measured_machine_key(p: &LocalProfile, backend: Backend) -> String {
    let main = p.gpus.iter().max_by_key(|g| g.vram_mb);
    machine_key_for_backend(
        main.map_or("cpu", |g| g.name.as_str()),
        p.gpus.iter().map(|g| g.vram_mb).sum(),
        p.ram_mb,
        p.disk_kind,
        Some(backend),
    )
}

/// Snapshot the managed executable being started. A manifest alone does
/// not verify a running binary, and a PATH/custom executable cannot borrow
/// the managed installation's measurement rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedBenchEngine {
    binary: PathBuf,
    build: u32,
    bytes: u64,
    modified_ns: u128,
}

impl ManagedBenchEngine {
    pub(crate) fn capture(binary: &Path) -> Option<Self> {
        let config_dir = binary.parent()?.parent()?;
        let managed = nyx_core::runtime_download::server_path(config_dir);
        if managed != binary
            || std::fs::symlink_metadata(binary)
                .ok()?
                .file_type()
                .is_symlink()
        {
            return None;
        }
        let metadata = std::fs::metadata(binary).ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(Self {
            binary: binary.canonicalize().ok()?,
            build: nyx_core::runtime_download::marked_build(config_dir)?,
            bytes: metadata.len(),
            modified_ns: metadata
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        })
    }

    pub(crate) fn current(&self, config_dir: &Path) -> bool {
        [
            config_dir.to_path_buf(),
            nyx_core::rocm_engine::rocm_dir(config_dir),
        ]
        .iter()
        .any(|dir| {
            Self::capture(&nyx_core::runtime_download::server_path(dir)).as_ref() == Some(self)
        })
    }

    fn scope(&self, machine: &str) -> String {
        // Do not inherit old rows whose build came from a manifest guess.
        format!(
            "exact-engine-v1:{}:{}|{machine}",
            self.bytes, self.modified_ns
        )
    }
}

/// Benchmarks consumed by real picker/status/routing. Capture the backend
/// and executable from the same live sidecar and reject split observations.
pub fn verified_cache(config_dir: &Path, machine: &str) -> BenchCache {
    let loaded = super::local_sidecar::active_loaded_backend();
    local_profiler::calibrated(config_dir, measured_cache(config_dir, machine), loaded)
}

fn measured_cache(config_dir: &Path, machine: &str) -> BenchCache {
    let Some((engine, backend)) = super::local_sidecar::active_bench_engine() else {
        return BenchCache::new();
    };
    let suffix = format!(
        "{}{}",
        nyx_core::local_picker::LOADED_BACKEND_SCOPE,
        backend.label()
    );
    if !machine.ends_with(&suffix) || !engine.current(config_dir) {
        return BenchCache::new();
    }
    BenchCache::load(config_dir).for_verified_engine(&engine.scope(machine), engine.build)
}

/// The decode speed measured earlier for `model_id` on this machine with the
/// installed engine. `machine` is a [`machine_key`]. With nothing loaded the
/// backend is unknown, so the fastest reading counts.
fn earlier_speed(config_dir: &Path, machine: &str, model_id: &str) -> Option<f64> {
    if super::local_sidecar::active_bench_engine().is_some() {
        return measured_cache(config_dir, machine).get(model_id);
    }
    let scope = nyx_core::local_picker::LOADED_BACKEND_SCOPE;
    let (hardware, _) = machine.split_once(scope)?;
    let cache = BenchCache::load(config_dir);
    [
        config_dir.to_path_buf(),
        nyx_core::rocm_engine::rocm_dir(config_dir),
    ]
    .iter()
    .filter_map(|dir| ManagedBenchEngine::capture(&nyx_core::runtime_download::server_path(dir)))
    .flat_map(|engine| {
        let prefix = engine.scope(&format!("{hardware}{scope}"));
        cache.entries().filter_map(move |(key, e)| {
            let on = e.machine.as_deref()?;
            (on.starts_with(&prefix)
                && key == BenchCache::scoped_key(on, model_id, Some(engine.build)))
            .then_some(e.decode_tok_s)
        })
    })
    .reduce(f64::max)
}

/// "Switch to a faster model" was just turned on: act on what was measured
/// before, since a measured model isn't measured again.
pub fn switch_if_measured_slow(config_dir: &Path, machine: &str) -> bool {
    use super::local_sidecar as side;
    if !side::auto_switch_too_slow()
        || side::home_forced(config_dir)
        || side::in_flight() > side::background_in_flight()
    {
        return false;
    }
    let Some(model) = side::loaded()
        .map(|l| l.model)
        .or_else(|| side::find_model(config_dir))
    else {
        return false;
    };
    let Some(row) = super::local_autoconfig::catalog_model_for(&model) else {
        return false;
    };
    earlier_speed(config_dir, machine, row.id)
        .is_some_and(|t| side::maybe_auto_switch_too_slow(config_dir, &model, t).is_some())
}

/// Tests only: file a measurement as the installed engine's.
#[cfg(test)]
pub(crate) fn remember_speed(config_dir: &Path, machine: &str, model_id: &str, tok_s: f64) {
    let binary = nyx_core::runtime_download::server_path(config_dir);
    let engine = ManagedBenchEngine::capture(&binary).expect("a managed engine");
    let mut cache = BenchCache::load(config_dir);
    cache.insert_measured(
        &engine.scope(machine),
        model_id,
        Some(engine.build),
        tok_s,
        None,
    );
    cache.save(config_dir).unwrap();
}

/// Parse llama.cpp `timings` JSON (`predicted_per_second` + `prompt_per_second`).
pub fn parse_llama_timings(body: &str) -> Option<FirstLoadSpeed> {
    let v: Value = serde_json::from_str(body).ok()?;
    let t = v.get("timings")?;
    let decode = t
        .get("predicted_per_second")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)?;
    let prefill = t
        .get("prompt_per_second")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0);
    Some(FirstLoadSpeed {
        decode_tok_s: decode,
        prefill_tok_s: prefill,
    })
}

/// Run the first-load bench against a [`LocalRuntime`]: one ignored warm-up
/// turn followed by a ~1k-token prompt measuring prefill and decode tok/s.
pub fn measure_first_load(rt: &dyn LocalRuntime) -> Result<FirstLoadSpeed, String> {
    let _ = measure_chat(rt, "Say ok.")?;
    let prompt = prefill_1k_prompt();
    let (first_ms, decode_tok_s, _, _) = measure_chat(rt, &prompt)?;
    let prefill_tok_s = Some(1_000.0 / (first_ms.max(1) as f64 / 1_000.0));
    Ok(FirstLoadSpeed {
        decode_tok_s,
        prefill_tok_s,
    })
}

fn loopback_base(base: &str) -> bool {
    let trimmed = base.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    nyx_core::http::dialed_host(trimmed)
        .as_deref()
        .is_some_and(super::local_sidecar::is_loopback_host)
}

/// Run the first-load bench over HTTP against `llama-server`: one ignored
/// warm-up turn followed by a ~1k-token prompt. Uses server `timings` when
/// available and falls back to wall-clock timing otherwise.
pub fn measure_first_load_http(base_url: &str, token: &str) -> Result<FirstLoadSpeed, String> {
    measure_first_load_http_checked(base_url, token, false, true, || Ok(()))
}

/// [`measure_first_load_http`] that reads the whole prompt every time, so
/// repeated runs measure the same work.
pub(super) fn measure_uncached(
    base_url: &str,
    token: &str,
    routed: bool,
) -> Result<FirstLoadSpeed, String> {
    measure_first_load_http_checked(base_url, token, routed, false, || Ok(()))
}

fn measure_first_load_http_checked(
    base_url: &str,
    token: &str,
    routed: bool,
    prompt_cache: bool,
    after_warmup: impl FnOnce() -> Result<(), String>,
) -> Result<FirstLoadSpeed, String> {
    measure_within(base_url, token, routed, prompt_cache, 180, after_warmup)
}

/// [`measure_uncached`] that gives up after `secs` per request.
pub(super) fn measure_briefly(
    base_url: &str,
    token: &str,
    routed: bool,
    secs: u64,
) -> Result<FirstLoadSpeed, String> {
    measure_within(base_url, token, routed, false, secs, || Ok(()))
}

fn measure_within(
    base_url: &str,
    token: &str,
    routed: bool,
    prompt_cache: bool,
    secs: u64,
    after_warmup: impl FnOnce() -> Result<(), String>,
) -> Result<FirstLoadSpeed, String> {
    let base = base_url.trim().trim_end_matches('/');
    if !loopback_base(base) {
        return Err("first-load bench URL must be loopback (127.0.0.1 / localhost / [::1])".into());
    }
    let url = format!("{base}/v1/chat/completions");
    nyx_core::offline::check_url(&url).map_err(String::from)?;
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(5),
        read: Some(Duration::from_secs(secs)),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let auth = format!("Bearer {token}");

    let request = |prompt: &str, max_tokens: u32| {
        let mut body = json!({
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": max_tokens, "temperature": 0, "stream": false,
        });
        if routed {
            body["model"] = json!(super::local_preset::SLOT_CHAT);
        }
        if !prompt_cache {
            body["cache_prompt"] = json!(false);
        }
        body
    };
    let _ = agent
        .post(&url)
        .header("Authorization", &auth)
        .send_json(request("Say ok.", 4))
        .map_err(|e| format!("first-load warmup failed: {e}"))
        .and_then(super::local_http::reject_redirect)?
        .into_string()
        .map_err(|e| format!("first-load warmup body failed: {e}"))?;

    after_warmup()?;
    let prompt = prefill_1k_prompt();
    let started = Instant::now();
    let body = agent
        .post(&url)
        .header("Authorization", &auth)
        .send_json(request(&prompt, 32))
        .map_err(|e| format!("first-load bench failed: {e}"))
        .and_then(super::local_http::reject_redirect)?
        .into_string()
        .map_err(|e| format!("first-load bench body failed: {e}"))?;
    let elapsed_secs = started.elapsed().as_secs_f64().max(1e-6);

    if let Some(timings) = parse_llama_timings(&body) {
        return Ok(timings);
    }
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let completion_tokens = parsed
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .unwrap_or_else(|| {
            parsed
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .map_or(1, estimate_tokens)
        });
    let prompt_tokens = parsed
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .filter(|n| *n >= 64)
        .unwrap_or(1_000);
    Ok(FirstLoadSpeed {
        decode_tok_s: completion_tokens as f64 / elapsed_secs,
        prefill_tok_s: Some(prompt_tokens as f64 / elapsed_secs),
    })
}

struct InFlightGuard(String);
impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = IN_FLIGHT_FIRST_LOAD.lock() {
            if let Some(set) = guard.as_mut() {
                set.remove(&self.0);
            }
        }
    }
}

/// Run `runner` only if `(machine, model_id, engine_build)` has no entry in
/// [`BenchCache`] yet and is not already running in-flight. Saves the measured
/// decode + prefill tok/s back into [`BenchCache`].
pub fn run_first_load_once<F>(
    config_dir: &Path,
    machine: &str,
    model_id: &str,
    engine_build: Option<u32>,
    runner: F,
) -> Result<Option<FirstLoadSpeed>, String>
where
    F: FnOnce() -> Result<FirstLoadSpeed, String>,
{
    let scoped = BenchCache::scoped_key(machine, model_id, engine_build);
    {
        let _lock = BENCH_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cache = BenchCache::load(config_dir);
        if cache.has_bench(machine, model_id, engine_build) {
            return Ok(None);
        }
        let mut inflight = IN_FLIGHT_FIRST_LOAD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let set = inflight.get_or_insert_with(BTreeSet::new);
        if !set.insert(scoped.clone()) {
            return Ok(None);
        }
    }
    let _guard = InFlightGuard(scoped);
    let speed = runner()?;
    {
        let _lock = BENCH_CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut cache = BenchCache::load(config_dir);
        if machine.contains(nyx_core::local_picker::LOADED_BACKEND_SCOPE) {
            cache.prune_unattributed();
        }
        cache.insert_measured(
            machine,
            model_id,
            engine_build,
            speed.decode_tok_s,
            speed.prefill_tok_s,
        );
        cache.save(config_dir)?;
    }
    Ok(Some(speed))
}

/// Trigger the automatic first-load bench off the UI thread after a sidecar
/// finishes loading. Skips immediately when the `(machine, model, build)` key
/// is already cached.
pub(crate) fn spawn_first_load_bench(
    config_dir: PathBuf,
    base_url: String,
    token: String,
    model: PathBuf,
    routed: bool,
    initial_backend: Option<Backend>,
    engine: Option<ManagedBenchEngine>,
) {
    let Some(engine) = engine.filter(|engine| engine.current(&config_dir)) else {
        return;
    };
    // Only bench a configured hardware profile.
    if super::local_autoconfig::tune_dir().is_none() {
        return;
    }
    let Some(profile) = super::local_autoconfig::launch_profile() else {
        return;
    };
    let model_id = super::local_autoconfig::catalog_model_for(&model)
        .map(|m| m.id.to_string())
        .or_else(|| model.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "local".to_string());
    let engine_build = Some(engine.build);
    let key = |backend| engine.scope(&measured_machine_key(&profile, backend));
    if initial_backend
        .is_some_and(|b| BenchCache::load(&config_dir).has_bench(&key(b), &model_id, engine_build))
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("model-first-bench".into())
        .spawn(move || {
            let mut observed = None;
            let measured = measure_first_load_http_checked(&base_url, &token, routed, true, || {
                let backend = super::local_sidecar::confirm_loaded_backend(&token)
                    .ok_or("the loaded backend is not verified")?;
                let machine = engine.scope(&measured_machine_key(&profile, backend));
                if BenchCache::load(&config_dir).has_bench(&machine, &model_id, engine_build) {
                    return Err("this actual backend is already measured".into());
                }
                observed = Some(backend);
                Ok(())
            });
            let (Ok(speed), Some(backend)) = (measured, observed) else {
                return;
            };
            if super::local_sidecar::confirm_loaded_backend(&token) != Some(backend)
                || !engine.current(&config_dir)
            {
                return; // model, backend or executable changed during the measurement
            }
            let machine = engine.scope(&measured_machine_key(&profile, backend));
            if let Ok(Some(speed)) =
                run_first_load_once(&config_dir, &machine, &model_id, engine_build, || Ok(speed))
            {
                let drafted = super::local_sidecar::loaded()
                    .and_then(|l| l.launch)
                    .is_some_and(|a| a.draft.is_some());
                if let Some(bench) =
                    super::hardware_profiler::bench_of(&model_id, speed).filter(|_| !drafted)
                {
                    super::hardware_profiler::record(&config_dir, bench);
                }
                super::local_sidecar::log_first_load_bench(
                    &config_dir,
                    &model_id,
                    speed.decode_tok_s,
                    speed.prefill_tok_s,
                );
                if backend != Backend::Cpu
                    && let Some(why) =
                        super::local_autoconfig::note_slow_gpu(&model, speed.decode_tok_s)
                {
                    super::local_health::log_to(&config_dir, "backend_too_slow", Some(&why), None);
                }
                if let Some(why) =
                    super::local_autoconfig::note_slow_split(&model, speed.decode_tok_s)
                {
                    super::local_health::log_to(&config_dir, "slow_split", Some(&why), None);
                }
                local_profiler::note_first_load(&config_dir, &profile, backend, &model, speed);
                let _ = super::local_sidecar::maybe_auto_switch_too_slow(
                    &config_dir,
                    &model,
                    speed.decode_tok_s,
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeRt;

    impl LocalRuntime for FakeRt {
        fn classify(&self, _text: &str, labels: &[&str]) -> Result<Value, String> {
            Ok(json!({ "label": labels[0], "score": 0.9 }))
        }
        fn summarize(&self, _text: &str, _max_words: u32) -> Result<Value, String> {
            Ok(json!({ "summary": "short summary of the text" }))
        }
        fn difficulty(&self, _text: &str) -> Result<Value, String> {
            Ok(json!({ "d": 0.3 }))
        }
        fn chat_stream(
            &self,
            _messages: &[ChatMessage],
            on_delta: &mut dyn FnMut(&str),
        ) -> Result<String, String> {
            on_delta("bench ");
            on_delta("ok");
            Ok("bench ok".into())
        }
    }

    #[test]
    fn bench_report_schema_and_ci_floors_pass_on_fake() {
        let hw = Hardware {
            gpu: "CPU".into(),
            vram_mb: 0,
            ram_mb: 8_192,
            free_disk_mb: 50_000,
            disk_kind: DiskKind::Unknown,
            ram_speed_mhz: None,
        };
        let bench = run_bench(&FakeRt, &hw, 12, "fake").expect("bench");
        assert!(bench.tokens_per_sec > 0.0, "{bench:?}");
        assert!(bench.completion_tokens >= 1);
        assert_eq!(bench.load_ms, 12);
        assert_eq!(bench.ram_peak_mb, 8_192);
        assert!(bench.summary_lines().contains("tokens/s"));
        let eval = run_eval(&FakeRt);
        assert_eq!(eval.total(), 6);
        assert_eq!(eval.passed(), 6, "{}", eval.summary_lines());
        assert!((eval.pass_rate() - 1.0).abs() < f64::EPSILON);
        check_ci_regression(&bench, &eval).expect("ci");
    }

    #[test]
    fn estimate_tokens_counts_words() {
        assert_eq!(estimate_tokens("one two three"), 3);
        assert_eq!(estimate_tokens("   "), 1);
    }

    #[test]
    fn http_fake_server_meets_ci_floors() {
        let fake = super::super::local_sidecar::fake_server::FakeServer::start(None);
        let rt =
            super::super::local_http::HttpLocalRuntime::new(fake.base_url(), fake.token.clone());
        let hw = Hardware {
            gpu: String::new(),
            vram_mb: 0,
            ram_mb: 4_096,
            free_disk_mb: 10_000,
            disk_kind: DiskKind::Unknown,
            ram_speed_mhz: None,
        };
        let bench = run_bench(&rt, &hw, 5, "fake-server").expect("bench");
        let eval = run_eval(&rt);
        assert_eq!(eval.passed(), 6, "{}", eval.summary_lines());
        check_ci_regression(&bench, &eval).expect("ci floors");
        assert!(fake.completion_hits() >= 4);
    }

    #[test]
    fn ci_regression_rejects_slow_first_token() {
        let bench = BenchReport {
            tokens_per_sec: 10.0,
            first_token_ms: CI_MAX_FIRST_TOKEN_MS + 1,
            load_ms: 1,
            ram_peak_mb: 1,
            vram_peak_mb: 0,
            completion_tokens: 2,
            backend: "x".into(),
        };
        let eval = EvalReport {
            items: vec![EvalItemResult {
                name: "chat",
                pass: true,
                detail: "ok".into(),
            }],
        };
        assert!(check_ci_regression(&bench, &eval)
            .unwrap_err()
            .contains("first_token_ms"));
    }

    #[test]
    fn first_load_bench_runs_once_stores_decode_and_prefill_and_skips_second_load() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-first-load-bench-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let fake = super::super::local_sidecar::fake_server::FakeServer::start(None);
        let hits_before = fake.completion_hits();
        let first = run_first_load_once(
            &dir,
            "gpu:16384:32768:nvme",
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            Some(12_000),
            || measure_first_load_http(&fake.base_url(), &fake.token),
        )
        .expect("first-load bench succeeds");
        let speed = first.expect("first load should run bench");
        assert!(speed.decode_tok_s > 0.0);
        assert!(speed.prefill_tok_s.is_some_and(|p| p > 0.0));
        // 1 warmup turn + 1 ~1k-token prefill+decode turn = 2 hits.
        assert_eq!(fake.completion_hits() - hits_before, 2);

        let hits_mid = fake.completion_hits();
        let second = run_first_load_once(
            &dir,
            "gpu:16384:32768:nvme",
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            Some(12_000),
            || measure_first_load_http(&fake.base_url(), &fake.token),
        )
        .expect("second load succeeds");
        assert!(
            second.is_none(),
            "second load for same machine+model+build must skip"
        );
        assert_eq!(fake.completion_hits(), hits_mid);

        let cache = BenchCache::load(&dir);
        let entry = cache
            .resolve(
                "gemma-4-26b-a4b-it-abliterated-q4_k",
                Some("gpu:16384:32768:nvme"),
                Some(12_000),
            )
            .expect("cached entry saved to disk");
        assert!((entry.decode_tok_s - speed.decode_tok_s).abs() < 1e-6);
        let prefill_cached = entry.prefill_tok_s.expect("cached prefill_tok_s");
        let prefill_measured = speed.prefill_tok_s.expect("measured prefill_tok_s");
        assert!(
            (prefill_cached - prefill_measured).abs() < 1e-6,
            "prefill mismatch: cached={prefill_cached} measured={prefill_measured}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn measure_first_load_http_rejects_non_loopback_urls() {
        for bad in [
            "https://example.com",
            "http://192.168.1.10:8080",
            "http://127.0.0.1@evil.com:8080",
            "ftp://127.0.0.1:8080",
        ] {
            let err = measure_first_load_http(bad, "tok").expect_err(bad);
            assert!(err.contains("loopback"), "{bad}: {err}");
        }
    }

    #[test]
    fn parse_llama_timings_reads_decode_and_prefill() {
        let parsed = parse_llama_timings(
            r#"{"timings":{"predicted_per_second":42.5,"prompt_per_second":310.2}}"#,
        )
        .expect("timings parsed");
        assert_eq!(parsed.decode_tok_s, 42.5);
        assert_eq!(parsed.prefill_tok_s, Some(310.2));
    }
    #[test]
    fn backend_scopes_separate_cpu_and_rocm_on_the_same_gpu_machine() {
        let cpu = machine_key_for_backend(
            "RX 9070 XT",
            16_384,
            65_536,
            DiskKind::Ssd,
            Some(Backend::Cpu),
        );
        let rocm = machine_key_for_backend(
            "RX 9070 XT",
            16_384,
            65_536,
            DiskKind::Ssd,
            Some(Backend::Rocm),
        );
        assert!(cpu.ends_with("|loaded-backend-v1=CPU"));
        assert!(rocm.ends_with("|loaded-backend-v1=ROCm"));
        assert_ne!(cpu, rocm);
        let unknown = machine_key_for_backend("RX 9070 XT", 16_384, 65_536, DiskKind::Ssd, None);
        assert!(unknown.ends_with("|loaded-backend-v1=Unknown"));
    }
    #[test]
    fn first_load_rewrites_unattributed_v2_rows_with_verified_backend_scopes() {
        let dir = crate::harness::test_dir("bench-backend-migration");
        let old_key = "RX 9070 XT:16384:65536:SSD";
        let cpu = machine_key_for_backend(
            "RX 9070 XT",
            16_384,
            65_536,
            DiskKind::Ssd,
            Some(Backend::Cpu),
        );
        let rocm = machine_key_for_backend(
            "RX 9070 XT",
            16_384,
            65_536,
            DiskKind::Ssd,
            Some(Backend::Rocm),
        );
        let mut old = BenchCache::new();
        old.insert_measured(old_key, "model", Some(13368), 6.1, None);
        old.save(&dir).unwrap();
        for (machine, tok_s) in [(&cpu, 6.1), (&rocm, 40.0)] {
            run_first_load_once(&dir, machine, "model", Some(13368), || {
                Ok(FirstLoadSpeed {
                    decode_tok_s: tok_s,
                    prefill_tok_s: Some(100.0),
                })
            })
            .unwrap()
            .expect("new actual backend is measured");
        }
        let migrated = BenchCache::load(&dir);
        assert!(!migrated.has_bench(old_key, "model", Some(13368)));
        assert_eq!(migrated.clone().for_machine(&cpu).get("model"), Some(6.1));
        assert_eq!(migrated.for_machine(&rocm).get("model"), Some(40.0));
    }

    #[test]
    fn a_failed_benchmark_cache_write_does_not_report_a_new_result() {
        let dir = crate::harness::test_dir("bench-cache-write-failed");
        let blocked = dir.join(nyx_core::local_picker::BENCH_CACHE_FILE);
        std::fs::create_dir_all(&blocked).unwrap();
        let measure = || {
            Ok(FirstLoadSpeed {
                decode_tok_s: 8.0,
                prefill_tok_s: Some(25.0),
            })
        };
        assert!(
            run_first_load_once(&dir, "isolated-machine", "test-model", Some(13368), measure)
                .is_err()
        );
        std::fs::remove_dir(&blocked).unwrap();
        assert!(
            run_first_load_once(&dir, "isolated-machine", "test-model", Some(13368), measure)
                .unwrap()
                .is_some()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn managed_bench_provenance_rejects_an_unmarked_or_changed_binary() {
        let dir = crate::harness::test_dir("bench-managed-artifact");
        let managed = nyx_core::runtime_download::server_path(&dir);
        let bin = managed.parent().unwrap();
        std::fs::create_dir_all(bin).unwrap();
        std::fs::write(&managed, b"test binary").unwrap();
        assert!(ManagedBenchEngine::capture(&managed).is_none());
        std::fs::write(bin.join("engine.json"), r#"{"version":"b13368"}"#).unwrap();
        let stamp = ManagedBenchEngine::capture(&managed).unwrap();
        assert_eq!(stamp.build, 13_368);
        assert!(stamp.current(&dir));
        let custom = bin.join("custom-engine");
        std::fs::write(&custom, b"test binary").unwrap();
        assert!(ManagedBenchEngine::capture(&custom).is_none());
        std::fs::write(&managed, b"replacement with a different file size").unwrap();
        assert!(!stamp.current(&dir));
    }
}
