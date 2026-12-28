//! The local model's diagnostics bundle: the last launch's arguments and
//! engine environment, the self-check, the last server log and versions.
//! Everything is redacted as it is captured and again on export.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use nyx_core::diagnostics::{
    export_path_in, is_credential_key, write_export_file, write_export_zip,
};
use nyx_core::model_registry::store;
use nyx_core::redact_for_diagnostics;
use nyx_core::runtime_download as rd;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::local_profiler;

pub const LAUNCH_FILE: &str = "local_launch.json";
const HIDDEN: &str = "[redacted]";
const LOG_TAIL: usize = 32_000;
const PRESET_MAX: usize = 16_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Launch {
    argv: Vec<String>,
    /// `None` is a variable the launch removes.
    env: BTreeMap<String, Option<String>>,
    #[serde(default)]
    preset: Option<String>,
}

fn home() -> Option<String> {
    nyx_core::paths::user_home().map(|p| p.to_string_lossy().into_owned())
}

fn secret_name(name: &str) -> bool {
    let n = name
        .trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('_', "-");
    is_credential_key(&n)
        || n == "hft"
        || n == "key"
        || n.ends_with("-key")
        || ["auth", "cookie", "bearer", "pass"]
            .iter()
            .any(|w| n.split(['-', '.']).any(|part| part == *w))
}

fn clean_argv(args: impl IntoIterator<Item = String>, home: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut hide_next = false;
    for arg in args {
        if std::mem::take(&mut hide_next) {
            out.push(HIDDEN.to_string());
            continue;
        }
        if arg.starts_with('-') {
            let (flag, value) = match arg.split_once('=') {
                Some((f, v)) => (f, Some(v)),
                None => (arg.as_str(), None),
            };
            if secret_name(flag) {
                match value {
                    Some(_) => out.push(format!("{flag}={HIDDEN}")),
                    None => {
                        out.push(flag.to_string());
                        hide_next = true;
                    }
                }
                continue;
            }
        }
        out.push(redact_for_diagnostics(&arg, home));
    }
    out
}

/// Engine and GPU settings inherited from the app's own environment. Nothing
/// else of that environment is ever kept.
fn inherited(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    super::local_flags::is_gpu_env(&n)
        || [
            "LLAMA_", "GGML_", "OMP_", "MESA_", "SYCL_", "ONEAPI_", "ZE_", "OPENCL_", "KMP_",
            "GOMP_",
        ]
        .iter()
        .any(|p| n.starts_with(p))
        || ["NYX_", "GROKHUB_"].iter().any(|p| {
            n.strip_prefix(p).is_some_and(|rest| {
                ["LLAMA_SERVER", "LOCAL_MODEL", "LOCAL_SIDECAR"].contains(&rest)
            })
        })
}

fn clean_env(name: &str, value: &str, home: Option<&str>) -> String {
    if secret_name(name) {
        HIDDEN.to_string()
    } else {
        redact_for_diagnostics(value, home)
    }
}

fn launch_of(
    cmd: &Command,
    ambient: impl IntoIterator<Item = (String, String)>,
    home: Option<&str>,
) -> Launch {
    let mut argv = vec![cmd.get_program().to_string_lossy().into_owned()];
    argv.extend(cmd.get_args().map(|a| a.to_string_lossy().into_owned()));
    let preset = argv
        .windows(2)
        .find(|w| w[0] == "--models-preset")
        .and_then(|w| std::fs::read_to_string(&w[1]).ok())
        .map(|text| clean_preset(&text, home));
    let mut env: BTreeMap<String, Option<String>> = ambient
        .into_iter()
        .filter(|(k, _)| inherited(k))
        .map(|(k, v)| (k, Some(v)))
        .collect();
    for (k, v) in cmd.get_envs() {
        env.insert(
            k.to_string_lossy().into_owned(),
            v.map(|v| v.to_string_lossy().into_owned()),
        );
    }
    for (k, v) in env.iter_mut() {
        if let Some(v) = v {
            *v = clean_env(k, v, home);
        }
    }
    Launch {
        argv: clean_argv(argv, home),
        env,
        preset,
    }
}

fn clean_preset(text: &str, home: Option<&str>) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((key, _)) if secret_name(key.trim()) => format!("{}= {HIDDEN}", key),
            _ => line.to_string(),
        })
        .collect();
    nyx_core::redacted_clip(&lines.join("\n"), home, PRESET_MAX)
}

fn launch_path(config_dir: &Path) -> PathBuf {
    store::models_dir(config_dir).join(LAUNCH_FILE)
}

fn save_launch(config_dir: &Path, launch: &Launch) {
    let _ = store::write_json(&launch_path(config_dir), launch);
}

fn ambient() -> impl Iterator<Item = (String, String)> {
    std::env::vars_os().map(|(k, v)| {
        (
            k.to_string_lossy().into_owned(),
            v.to_string_lossy().into_owned(),
        )
    })
}

/// Keep this launch's arguments and settings for a later export.
pub(super) fn note_launch(cmd: &Command) {
    if cfg!(test) || local_profiler::trial() {
        return;
    }
    let launch = launch_of(cmd, ambient(), home().as_deref());
    save_launch(&crate::perm::app_config_dir(), &launch);
}

fn clean_value(v: &mut Value, home: Option<&str>) {
    match v {
        Value::String(s) => *s = redact_for_diagnostics(s, home),
        Value::Array(items) => items.iter_mut().for_each(|i| clean_value(i, home)),
        Value::Object(map) => {
            for (k, item) in map.iter_mut() {
                if secret_name(k) && item.is_string() {
                    *item = json!(HIDDEN);
                } else {
                    clean_value(item, home);
                }
            }
        }
        _ => {}
    }
}

fn pretty(mut v: Value, home: Option<&str>) -> String {
    clean_value(&mut v, home);
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

fn env_text(env: &BTreeMap<String, Option<String>>, home: Option<&str>) -> String {
    env.iter()
        .map(|(k, v)| match v {
            Some(v) => format!("{k}={}\n", clean_env(k, v, home)),
            None => format!("{k}=(removed)\n"),
        })
        .collect()
}

/// The newest server log beside any engine this install may have started.
fn last_log(engines: &[PathBuf]) -> Option<PathBuf> {
    engines
        .iter()
        .map(|b| super::local_sidecar::server_log_path(b))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, p)| p)
}

fn engines(config_dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![
        rd::server_path(config_dir),
        rd::server_path(&nyx_core::rocm_engine::rocm_dir(config_dir)),
    ];
    if let Some(found) = super::local_sidecar::find_binary(config_dir)
        && !out.contains(&found)
    {
        out.push(found);
    }
    out
}

fn scrubbed_log(path: &Path, token: Option<&str>, home: Option<&str>) -> Option<String> {
    let tail = nyx_core::redacted_log_tail(path, home, LOG_TAIL)?;
    Some(match token.filter(|t| !t.is_empty()) {
        Some(t) => tail.replace(t, HIDDEN),
        None => tail,
    })
}

struct Inputs<'a> {
    config_dir: &'a Path,
    app_version: &'a str,
    report: &'a super::local_doctor::Report,
    engines: Vec<PathBuf>,
    token: Option<String>,
    home: Option<String>,
    ambient: BTreeMap<String, Option<String>>,
}

fn bundle(i: Inputs<'_>) -> Vec<(&'static str, String)> {
    let home = i.home.as_deref();
    let launch: Option<Launch> = store::read_json(&launch_path(i.config_dir));
    let (argv, env) = match &launch {
        Some(l) => (
            pretty(json!(clean_argv(l.argv.clone(), home)), home),
            env_text(&l.env, home),
        ),
        None => (
            pretty(json!({ "note": "No launch recorded yet." }), home),
            env_text(&i.ambient, home),
        ),
    };
    let doctor = redact_for_diagnostics(&i.report.text(), home);
    let log = last_log(&i.engines)
        .and_then(|p| scrubbed_log(&p, i.token.as_deref(), home))
        .unwrap_or_else(|| "No server log yet.\n".into());
    let details = &i.report.details;
    let versions = json!({
        "app": i.app_version,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "engineBuild": rd::marked_build(i.config_dir),
        "rocmEngineBuild": rd::marked_build(&nyx_core::rocm_engine::rocm_dir(i.config_dir)),
        "engineVariant": details.installed_variant,
        "pinnedEngine": details.pinned_version,
        "gpu": details.gpu_name,
        "driver": details.driver,
    });
    let mut files = vec![
        ("argv.json", argv),
        ("env.txt", env),
        ("doctor.txt", doctor),
        (
            "doctor.json",
            pretty(
                json!({ "verdict": format!("{:?}", i.report.verdict), "details": details }),
                home,
            ),
        ),
        ("llama-server.log", log),
        ("versions.json", pretty(versions, home)),
    ];
    if let Some(preset) = launch.and_then(|l| l.preset) {
        files.push(("llama-models-preset.ini", clean_preset(&preset, home)));
    }
    let health = super::local_health::path(i.config_dir);
    if let Some(tail) = scrubbed_log(&health, None, home) {
        files.push((super::local_health::FILE, tail));
    }
    files
}

/// Write the local model's diagnostics zip and return where it went.
pub fn export_zip(config_dir: &Path, app_version: &str) -> Result<PathBuf, String> {
    let dest = export_path_in(config_dir, SystemTime::now(), "local-diagnostics", "zip")?;
    let report = super::local_doctor::diagnose(config_dir);
    let ambient = ambient()
        .filter(|(k, _)| inherited(k))
        .map(|(k, v)| (k, Some(v)))
        .collect();
    let files = bundle(Inputs {
        config_dir,
        app_version,
        report: &report,
        engines: engines(config_dir),
        token: super::local_sidecar::metrics_server()
            .ok()
            .flatten()
            .map(|s| s.token),
        home: home(),
        ambient,
    });
    write_export_zip(&dest, &files)
}

/// Write the recorded runs and benches as CSV and return where it went.
pub fn export_csv(config_dir: &Path) -> Result<PathBuf, String> {
    let body = super::local_history::csv(config_dir)?;
    let dest = export_path_in(config_dir, SystemTime::now(), "local-benches", "csv")?;
    write_export_file(&dest, &body)
}

#[cfg(test)]
#[path = "local_diag_tests.rs"]
mod tests;
