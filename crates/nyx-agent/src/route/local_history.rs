//! `{config}/models/local_history.json`: each local model's recent speeds,
//! from metered chat replies and speed tests, and the CSV export of them.
//! Runs hold a model name and numbers only, never prompt or reply text.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::local_picker::{BenchCache, BenchEntry, LOADED_BACKEND_SCOPE};
use nyx_core::model_registry::store;
use serde::{Deserialize, Serialize};

pub const FILE: &str = "local_history.json";
/// Runs kept per model and per source.
pub const PER_SOURCE: usize = 20;
const MAX_MODELS: usize = 24;
const ENGINE_SCOPE_PREFIX: &str = "exact-engine-v1:";
pub const NOTHING_TO_EXPORT: &str = "No local model runs to export yet.";

static LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Chat,
    SpeedTest,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::Chat => "chat",
            Source::SpeedTest => "speed_test",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    #[serde(default)]
    pub seq: u64,
    pub ts_ms: u64,
    pub source: Source,
    pub decode_tps: f64,
    pub prefill_tps: Option<f64>,
    pub ttft_ms: Option<u64>,
    #[serde(default)]
    pub load_ms: Option<u64>,
    #[serde(default)]
    pub eval_pass_rate: Option<f64>,
    #[serde(default)]
    pub backend: Option<String>,
}

impl Run {
    pub fn chat(decode_tps: f64, prefill_tps: Option<f64>, ttft_ms: Option<u64>) -> Self {
        Self {
            seq: 0,
            ts_ms: nyx_core::now_ms(),
            source: Source::Chat,
            decode_tps,
            prefill_tps,
            ttft_ms,
            load_ms: None,
            eval_pass_rate: None,
            backend: backend(),
        }
    }

    pub(super) fn speed_test(
        bench: &super::local_bench::BenchReport,
        eval: &super::local_bench::EvalReport,
    ) -> Self {
        Self {
            source: Source::SpeedTest,
            load_ms: Some(bench.load_ms),
            eval_pass_rate: Some(eval.pass_rate()),
            ..Self::chat(bench.tokens_per_sec, None, Some(bench.first_token_ms))
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    models: BTreeMap<String, Vec<Run>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRuns {
    pub model: String,
    /// Oldest first.
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    /// Most recently used model first.
    pub models: Vec<ModelRuns>,
    /// Whether [`csv`] has any rows to write.
    pub exportable: bool,
    pub per_source: usize,
}

fn backend() -> Option<String> {
    super::local_sidecar::active_loaded_backend().map(|b| b.label().to_string())
}

/// The name a loaded model runs under, as its chat requests see it.
pub fn model_name(model: &Path) -> String {
    super::local_autoconfig::catalog_model_for(model)
        .map(|m| m.name.to_string())
        .or_else(|| model.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local model".to_string())
}

pub fn path(config_dir: &Path) -> PathBuf {
    store::models_dir(config_dir).join(FILE)
}

fn read(config_dir: &Path) -> Stored {
    store::read_json(&path(config_dir)).unwrap_or_default()
}

fn rate(v: Option<f64>) -> Option<f64> {
    v.filter(|n| n.is_finite() && *n > 0.0)
}

pub fn record(config_dir: &Path, model: &str, mut run: Run) -> Result<(), String> {
    if rate(Some(run.decode_tps)).is_none() {
        return Ok(());
    }
    run.prefill_tps = rate(run.prefill_tps);
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut stored = read(config_dir);
    stored.seq += 1;
    run.seq = stored.seq;
    let source = run.source;
    let runs = stored.models.entry(model.to_string()).or_default();
    runs.push(run);
    if runs.iter().filter(|r| r.source == source).count() > PER_SOURCE
        && let Some(oldest) = runs.iter().position(|r| r.source == source)
    {
        runs.remove(oldest);
    }
    while stored.models.len() > MAX_MODELS {
        let oldest = stored
            .models
            .iter()
            .min_by_key(|(_, runs)| runs.last().map_or(0, |r| r.seq))
            .map(|(name, _)| name.clone());
        match oldest {
            Some(name) => stored.models.remove(&name),
            None => break,
        };
    }
    store::write_json(&path(config_dir), &stored)
}

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Keeps this thread's replies out of the history while held, so a speed
/// test's scripted prompts don't pass for chat.
pub(super) struct Quiet(bool);

impl Quiet {
    pub(super) fn hold() -> Self {
        Self(QUIET.with(|q| q.replace(true)))
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        QUIET.with(|q| q.set(self.0));
    }
}

pub(super) fn quiet() -> bool {
    QUIET.with(Cell::get)
}

fn models(stored: Stored) -> Vec<ModelRuns> {
    let mut models: Vec<ModelRuns> = stored
        .models
        .into_iter()
        .filter(|(_, runs)| !runs.is_empty())
        .map(|(model, runs)| ModelRuns { model, runs })
        .collect();
    models.sort_by_key(|m| std::cmp::Reverse(m.runs.last().map_or(0, |r| r.seq)));
    models
}

pub fn load(config_dir: &Path) -> History {
    let models = models(read(config_dir));
    let exportable = !models.is_empty() || !BenchCache::load(config_dir).is_empty();
    History {
        models,
        exportable,
        per_source: PER_SOURCE,
    }
}

/// One CSV cell. Text a spreadsheet would run as a formula gets a leading `'`.
fn cell(text: &str) -> String {
    let text = nyx_core::redact_for_diagnostics(text, None);
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn num(v: Option<f64>) -> String {
    v.filter(|n| n.is_finite())
        .map(|n| format!("{n:.2}"))
        .unwrap_or_default()
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

/// The model id, machine and backend a [`BenchCache`] key names.
fn cached_model<'a>(key: &'a str, entry: &'a BenchEntry) -> (&'a str, &'a str, &'a str) {
    let Some(machine) = entry.machine.as_deref() else {
        return (key, "", "");
    };
    let rest = key
        .strip_prefix(machine)
        .and_then(|r| r.strip_prefix("::"))
        .unwrap_or(key);
    let id = entry
        .engine_build
        .and_then(|b| rest.strip_suffix(&format!("::b{b}")))
        .unwrap_or(rest);
    let machine = match machine.strip_prefix(ENGINE_SCOPE_PREFIX) {
        Some(scoped) => scoped.split_once('|').map_or(scoped, |(_, m)| m),
        None => machine,
    };
    let (machine, backend) = machine
        .rsplit_once(LOADED_BACKEND_SCOPE)
        .unwrap_or((machine, ""));
    (id, machine, backend)
}

const HEADER: &str = "source,ts_ms,model,backend,engine_build,machine,decode_tok_s,prefill_tok_s,ttft_ms,load_ms,eval_pass_rate";

/// Saved first-load benches, speed tests and chat runs as CSV.
pub fn csv(config_dir: &Path) -> Result<String, String> {
    let mut rows = Vec::new();
    let cache = BenchCache::load(config_dir);
    for (key, entry) in cache.entries() {
        let (id, machine, backend) = cached_model(key, entry);
        let model = nyx_core::local_setup::local_models()
            .iter()
            .find(|m| m.id == id)
            .map_or(id, |m| m.name);
        rows.push([
            "first_load".to_string(),
            String::new(),
            cell(model),
            cell(backend),
            opt(entry.engine_build),
            cell(machine),
            num(Some(entry.decode_tok_s)),
            num(entry.prefill_tok_s),
            String::new(),
            String::new(),
            String::new(),
        ]);
    }
    for (model, runs) in read(config_dir).models {
        for run in runs {
            rows.push([
                run.source.label().to_string(),
                run.ts_ms.to_string(),
                cell(&model),
                cell(run.backend.as_deref().unwrap_or("")),
                String::new(),
                String::new(),
                num(Some(run.decode_tps)),
                num(run.prefill_tps),
                opt(run.ttft_ms),
                opt(run.load_ms),
                num(run.eval_pass_rate),
            ]);
        }
    }
    if rows.is_empty() {
        return Err(NOTHING_TO_EXPORT.into());
    }
    let mut out = format!("{HEADER}\r\n");
    for row in rows {
        out.push_str(&row.join(","));
        out.push_str("\r\n");
    }
    Ok(out)
}

#[cfg(test)]
#[path = "local_history_tests.rs"]
mod tests;
