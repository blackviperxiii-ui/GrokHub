//! Live repo coding eval: 20 multi-file tasks in Rust, TypeScript, Python and
//! Go, each in a bound project chat with the app's push guard, graded by
//! hidden tests. See `docs/eval/repo-coding.md`.
//!
//! cargo run -p nyx-code --example repo_eval -- --check
//! GROKHUB_EVAL_API_KEY=... cargo run -p nyx-code --example repo_eval -- \
//!     --budget-usd 5 --out grok.md
//! GROKHUB_EVAL_LOCAL_URL=http://127.0.0.1:8080 cargo run -p nyx-code \
//!     --example repo_eval -- --provider local --provider-model coder --out local.md

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nyx_agent::code_guard::{Decision, Guard};
use nyx_agent::repo_eval::{live, tasks};
use nyx_agent::LiveProvider as Provider;
use nyx_code::chat_push::{self, Verdict};

const USAGE: &str = "repo_eval [--list | --check] [--provider grok|openrouter|local] [--model M] [--provider-model M] [--auth key|signin] [--effort E] [--budget-usd N] [--k N] [--only a,b] [--context N] [--task-mins N] [--max-calls N] [--call-timeout-secs N] [--deadline-mins N] [--out report.md] [--resume]";

fn main() {
    nyx_core::test_support::data_dir::use_real_data_dir();
    // Read before the scratch folder takes over GROKHUB_CONFIG.
    let real_config = nyx_core::paths::config_dir();
    let config = scratch_config();
    let scratch = config.path().to_path_buf();
    let mut opts = live::RunOpts::new(nyx_agent::DEFAULT_MODEL);
    let (mut budget, mut provider_model, mut out) = (None, None, None);
    let (mut signin, mut resume, mut mode) = (false, false, "");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => {
                mode = "list";
                continue;
            }
            "--check" => {
                mode = "check";
                continue;
            }
            "--resume" => {
                resume = true;
                continue;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            _ => {}
        }
        let value = args
            .next()
            .unwrap_or_else(|| fail(&format!("{arg} needs a value\n{USAGE}")));
        let number = || -> u64 {
            value
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .unwrap_or_else(|| fail(&format!("{arg} takes a whole number above 0")))
        };
        let small = || u32::try_from(number()).unwrap_or(u32::MAX);
        let mins = || Duration::from_secs(number().saturating_mul(60));
        match arg.as_str() {
            "--provider" => opts.provider = Provider::parse(&value).unwrap_or_else(|e| fail(&e)),
            "--model" => opts.model = value.clone(),
            "--provider-model" => provider_model = Some(value.clone()),
            "--auth" => {
                signin = match value.as_str() {
                    "signin" => true,
                    "key" => false,
                    _ => fail("--auth takes signin or key"),
                }
            }
            "--effort" => opts.effort = Some(value.clone()),
            "--budget-usd" => {
                budget = Some(nyx_agent::parse_live_budget(&value).unwrap_or_else(|e| fail(&e)))
            }
            "--k" => opts.k = small(),
            "--only" => opts.only = Some(value.clone()),
            "--context" => opts.context_tokens = Some(number()),
            "--task-mins" => opts.task_limit = mins(),
            "--max-calls" => opts.max_calls = small(),
            "--call-timeout-secs" => opts.call_timeout = Duration::from_secs(number()),
            "--deadline-mins" => opts.deadline = Some(Instant::now() + mins()),
            "--out" => out = Some(PathBuf::from(&value)),
            other => fail(&format!("unknown argument: {other}\n{USAGE}")),
        }
    }
    if !mode.is_empty() {
        let bad = inspect(&opts, mode == "check");
        drop(config);
        std::process::exit(i32::from(bad > 0));
    }
    let out = out.unwrap_or_else(|| fail("--out is required"));
    let budget = match (budget, opts.provider) {
        (Some(b), _) => b,
        (None, Provider::Local) => 1,
        (None, _) => fail("--budget-usd is required (at most 5.00)"),
    };
    if signin && opts.provider != Provider::Grok {
        fail("--auth signin works with --provider grok only");
    }
    let client: Arc<dyn nyx_agent::ModelClient + Send + Sync> = match opts.provider {
        Provider::Grok if signin => Arc::new(nyx_agent::XaiClient::new(
            signin_access(&real_config),
            nyx_agent::AuthKind::OAuth,
            Duration::from_secs(180),
        )),
        Provider::Grok => Arc::new(nyx_agent::XaiClient::new(
            env("GROKHUB_EVAL_API_KEY"),
            nyx_agent::AuthKind::ApiKey,
            Duration::from_secs(180),
        )),
        Provider::OpenRouter => {
            opts.model = provider_model
                .unwrap_or_else(|| fail("--provider openrouter needs --provider-model"));
            Arc::new(nyx_agent::LiveOpenRouterClient::new(
                env("GROKHUB_EVAL_OPENROUTER_KEY"),
                opts.model.clone(),
            ))
        }
        Provider::Local => {
            let model =
                provider_model.unwrap_or_else(|| fail("--provider local needs --provider-model"));
            let prefix = nyx_agent::route::local::LOCAL_PREFIX;
            let model = model.trim().trim_start_matches(prefix).to_string();
            opts.model = format!("{prefix}{model}");
            let token = std::env::var("GROKHUB_EVAL_LOCAL_TOKEN").unwrap_or_default();
            let url = env("GROKHUB_EVAL_LOCAL_URL");
            nyx_agent::orchestrator_local_only(&url, &scratch).unwrap_or_else(|e| fail(&e));
            let client = nyx_agent::LiveLocalClient::new(&url, token.trim(), &model);
            if let Err(e) = nyx_agent::check_live_tool_calls(&client, &model) {
                fail(&format!("{model} can't make tool calls here: {e}"));
            }
            Arc::new(client)
        }
    };
    if resume {
        opts.resume = live::read_tries(&out, &opts.model).unwrap_or_else(|e| fail(&e));
    }
    opts.guard = Some(Arc::new(guard));
    let report = live::run(client, &opts, budget, &mut |so_far| {
        if let Some(t) = so_far.tries.last() {
            eprintln!(
                "{}/{}: {} {} ({}, {} calls, {} s)",
                so_far.tries.len(),
                so_far.planned,
                t.task,
                if t.pass { "pass" } else { "fail" },
                t.stop_reason,
                t.calls,
                t.wall_ms / 1000
            );
        }
        if let Err(e) = live::write(so_far, &out) {
            eprintln!("could not write the report: {e}");
        }
    })
    .unwrap_or_else(|e| fail(&e));
    live::write(&report, &out).unwrap_or_else(|e| fail(&format!("could not write: {e}")));
    print!("{}", live::render(&report));
    nyx_agent::lsp_shutdown_all();
}

/// Lists the tasks, or checks each one's grading. Returns how many are bad.
fn inspect(opts: &live::RunOpts, check: bool) -> u32 {
    let all = tasks::load_tasks(&opts.tasks).unwrap_or_else(|e| fail(&e));
    let mut bad = 0;
    for task in &all {
        let wanted = opts
            .only
            .as_deref()
            .is_none_or(|o| o.split(',').any(|p| task.id.contains(p.trim())));
        if !wanted {
            continue;
        }
        if !check {
            println!(
                "{}\t{}\t{}\t{}",
                task.id,
                task.lang.label(),
                task.kind,
                task.ask
            );
            continue;
        }
        if let Some(why) = task.lang.missing().filter(|_| !task.hidden.is_empty()) {
            println!("skip {}: {why}", task.id);
            continue;
        }
        match tasks::self_check(task) {
            Ok(()) => println!("ok   {}", task.id),
            Err(e) => {
                bad += 1;
                println!("BAD  {}: {e}", task.id);
            }
        }
    }
    bad
}

/// The guard `src-tauri/src/code_agent.rs` gives a project chat.
fn guard(config_dir: &Path) -> Guard {
    let dir = config_dir.to_path_buf();
    Arc::new(move |name: &str, arguments: &str, workspace: &Path| {
        if !["run_terminal_command", "monitor"].contains(&name) {
            return None;
        }
        let args: serde_json::Value = serde_json::from_str(arguments).ok()?;
        let command = nyx_agent::command_with_dir(&args)?;
        let cfg = nyx_code::ship::load_from_shell_json(&dir);
        if let Some(why) = nyx_code::chat_merge::decide(workspace, &cfg, &command) {
            return Some(Decision::Refuse(why));
        }
        Some(match chat_push::decide(&dir, workspace, &cfg, &command)? {
            Verdict::Run => Decision::Run,
            Verdict::Refuse(why) => Decision::Refuse(why),
        })
    })
}

/// Points `NYX_CONFIG` and `GROKHUB_CONFIG` at a fresh empty folder, before any thread starts.
fn scratch_config() -> nyx_agent::repo_eval::Scratch {
    let dir = nyx_agent::repo_eval::Scratch::new("cfg")
        .unwrap_or_else(|err| fail(&format!("could not make a scratch config folder: {err}")));
    // SAFETY: called first thing in `main`, while this is the only thread.
    unsafe {
        std::env::set_var("NYX_CONFIG", dir.path());
        std::env::set_var("GROKHUB_CONFIG", dir.path());
    }
    dir
}

/// Read-only view of the app's keychain sign-in. Saving and deleting are
/// refused so the eval can never rotate or drop the app's tokens.
///
/// Uses [`nyx_agent::keyring_blob`] so a Windows sign-in split across
/// `account#n` / `account.0`… chunks still loads, same as the shell.
struct ReadOnlyKeychain;

fn keychain_err(e: keyring::Error) -> String {
    format!("The system keychain is not available: {e}")
}

fn keychain_backend() -> nyx_agent::keyring_blob::OsBackend {
    nyx_agent::keyring_blob::OsBackend::new(nyx_core::brand::INTERNAL_ID, keychain_err)
}

impl nyx_core::OAuthAccountStore for ReadOnlyKeychain {
    fn load_account(&self, account: &str) -> Result<Option<nyx_core::ImagineTokens>, String> {
        Ok(nyx_agent::keyring_blob::get(&keychain_backend(), account)?
            .and_then(|raw| serde_json::from_str(&raw).ok()))
    }

    fn save_account(&self, _: &str, _: &nyx_core::ImagineTokens) -> Result<(), String> {
        Err("live eval never writes the keychain".into())
    }

    fn delete_account(&self, _: &str) -> Result<(), String> {
        Err("live eval never writes the keychain".into())
    }
}

/// The first live saved sign-in's access token, or a plain reason to stop.
/// Read only: nothing is refreshed, written or printed.
fn signin_access(real_config: &std::path::Path) -> String {
    let now = nyx_core::now_ms();
    let mut stale = Vec::new();
    match nyx_core::load_xai_oauth(&ReadOnlyKeychain) {
        Ok(Some(t))
            if nyx_core::imagine_access_usable(&t, now)
                && !nyx_core::imagine_needs_refresh(&t, now) =>
        {
            note_time_left("Imagine sign-in", t.expires_at, &t.access_token, now);
            return t.access_token.trim().to_string();
        }
        Ok(Some(_)) => stale.push("Imagine sign-in"),
        Ok(None) | Err(_) => {}
    }
    let shell = shell_keychain_tokens();
    let cabin = cabin_settings_tokens(real_config);
    for (name, tokens) in [
        ("shell sign-in", shell),
        ("Settings > Account sign-in", cabin),
    ] {
        let Some(t) = tokens else { continue };
        if nyx_core::oauth_access_live(&t, now) && !nyx_core::token_needs_refresh(&t, now) {
            note_time_left(name, t.expires_at, &t.access_token, now);
            return t.access_token.trim().to_string();
        }
        stale.push(name);
    }
    if stale.is_empty() {
        fail("--auth signin: no saved sign-in; use Sign in with Grok in the app first");
    }
    fail(&format!(
        "--auth signin: expired or about to expire: {}; open the app once so it renews, then rerun",
        stale.join(", ")
    ));
}

/// Says how long the sign-in has left, so a long run can be planned around
/// it (the eval never renews it). Prints no part of the token.
fn note_time_left(name: &str, expires_at: Option<u64>, access: &str, now: u64) {
    match expires_at.or_else(|| nyx_core::jwt_exp_ms(access)) {
        Some(exp) => eprintln!(
            "using the {name}: about {} minutes left on it",
            exp.saturating_sub(now) / 60_000
        ),
        None => eprintln!("using the {name}: its expiry isn't known"),
    }
}

/// The shell's own keychain sign-in, if any (including chunked Windows blobs).
fn shell_keychain_tokens() -> Option<nyx_core::XaiOAuthTokens> {
    let raw = nyx_agent::keyring_blob::get(&keychain_backend(), "shell-xai-oauth").ok()??;
    serde_json::from_str::<nyx_core::XaiOAuthTokens>(&raw)
        .ok()
        .filter(|t| !t.access_token.trim().is_empty())
}

/// The cabin's Settings > Account sign-in from the real `secrets.json`.
fn cabin_settings_tokens(real_config: &std::path::Path) -> Option<nyx_core::XaiOAuthTokens> {
    const CAP: u64 = 1024 * 1024;
    let path = real_config.join("secrets.json");
    if std::fs::metadata(&path).ok()?.len() > CAP {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    serde_json::from_value::<nyx_core::XaiOAuthTokens>(v.get("oauth")?.clone())
        .ok()
        .filter(|t| !t.access_token.trim().is_empty())
}

fn env(name: &str) -> String {
    let value = std::env::var(name).unwrap_or_default();
    if value.trim().is_empty() {
        fail(&format!("{name} is not set"));
    }
    value.trim().to_string()
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}
