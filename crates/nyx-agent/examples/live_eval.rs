//! Live eval: real tasks against a real model, under a hard dollar cap, in the
//! app's own shape (chat prompt, Auto gate, no turn cap).
//!
//! GROKHUB_EVAL_API_KEY=... cargo run -p nyx-agent --example live_eval -- \
//!     --budget-usd 1.00 [--k 3] [--model grok-4.3] [--effort low] \
//!     [--efforts low,medium,high,xhigh] [--only recall] [--routing-arm auto|flagship|fixed|local-first] \
//!     [--ab prefix_cache] [--mde 10] [--provider grok|openrouter|local] [--suite default|coding|skills|do-anything|orchestrator] \
//!     [--ablate-skill <skill-name>] [--skill-override <path>] [--out report.md]
//!
//! `--auth signin` (Grok only) uses the app's saved "Sign in with Grok",
//! billed to the SuperGrok pool, instead of GROKHUB_EVAL_API_KEY. It takes
//! the first live one of: the `xai-oauth` keychain entry (Imagine), the
//! shell's `shell-xai-oauth` entry, then the cabin's Settings > Account
//! sign-in in your real config folder's `secrets.json`. It only reads them and
//! never refreshes, writes or prints a token, so a token near expiry stops the
//! run: open the app once so it renews the sign-in, then rerun. `--auth key`
//! (the default) keeps the API key.
//!
//! `--provider openrouter` sends every call to `--provider-model` (an OpenRouter
//! model id) with the key in GROKHUB_EVAL_OPENROUTER_KEY. `--provider local`
//! sends them to the model server at GROKHUB_EVAL_LOCAL_URL (loopback only),
//! model `--provider-model`, token GROKHUB_EVAL_LOCAL_TOKEN.
//! It first asks that model for one `read_file` call and stops if the server
//! doesn't return it as a structured tool call (llama-server needs `--jinja`).
//!
//! `--efforts low,medium,high,xhigh` runs the same suite once per effort and
//! writes a side-by-side table (pass rate, tokens, wall time, USD) in the
//! markdown report and `<out>.results.json`. `--out` is required. Do not pass
//! `--effort` or `--ab` with it. Each effort gets the full `--budget-usd` cap.
//!
//! `--suite do-anything` runs the do-anything set: plain asks on every
//! surface (Chat, voice, desktop companion, remote, routines) that must finish
//! for real. A try fails on a capability refusal, a Code tab redirect or an
//! early "done"; money, sending, deleting and credentials must still ask. The
//! four Windows cases run only on Windows, and the Raycast one uninstalls
//! Raycast, so install it first. The step-up case shows its point with no
//! `--effort` (and with `--provider local` on a light model):
//!
//! cargo run --release -p nyx-agent --example live_eval -- --suite do-anything \
//!     --budget-usd 2 --k 1 --out do-anything.md
//!
//! `--suite coding` runs the 30 fixed coding tasks instead of the chat set.
//! Pass or fail is each task's own tests. `--out` is required: the run writes
//! the markdown report and `<out>.results.json` with that model's pass rate,
//! escalations, tokens and wall time. One command is one model. Run it twice
//! for the two arms:
//!
//! cargo run --release -p nyx-agent --example live_eval -- --suite coding \
//!     --provider local --provider-model coder --budget-usd 5 --k 1 \
//!     --deadline-mins 150 --out coding-local.md
//! cargo run --release -p nyx-agent --example live_eval -- --suite coding \
//!     --provider grok --auth signin --budget-usd 5 --k 1 \
//!     --deadline-mins 150 --out coding-grok.md
//!
//! `--ab` compares the switch on and off task by task and reports billed
//! dollars per solved task with 95% intervals. `--mde` is the smallest cost
//! change, in percent, the run is meant to see (default 10); a run too small
//! or too noisy to see it says so instead of giving a verdict.
//!
//! `--ab dream_lessons` tests the lessons the nightly dream wrote: the on arm
//! gets a copy of them, the off arm none. The app keeps those lessons out of
//! chats until a run like this passes them (on costs less solving no fewer,
//! or solves more), so a pass is the one thing this eval writes to your own
//! config: a `PASSED` mark beside the lessons, for exactly the lessons it
//! tested. A lesson added during the run means no mark.
//!
//! `--ab boundary_routing` tests effort held between boundaries plus briefed
//! helpers on the cheap lane. A pass writes `enabled = true` to your own
//! `boundary_routing.toml`, only when that file isn't there yet, so a choice
//! you made by hand stands.
//!
//! `--suite orchestrator --ab orchestration` pairs a single agent against an
//! orchestrated one (the lead plan with one helper per part) on nine coding
//! tasks: four small, two medium, three large. The report gives each arm its
//! pass rate, p50 wall time, tokens, cost per accepted result and model calls,
//! overall and by size. Only the large (Long) asks decide. A cloud run that
//! solves no fewer of them and is cheaper per accepted result or faster writes
//! `long_asks = true` to your own `orchestration.toml`, only when that file
//! isn't there yet. With `--provider local` the run turns Offline on for this
//! process first, so it makes no online calls, and it never turns the setting on:
//!
//! cargo run --release -p nyx-agent --example live_eval -- --suite orchestrator \
//!     --ab orchestration --provider local --provider-model <model> \
//!     --budget-usd 0.01 --k 1 --out orchestrator-local.md
//!
//! Stalls and cut-short runs: every model call has a wall-clock limit
//! (`--call-timeout-secs`, default 240) and is tried again up to `--retries`
//! times (default 2) with a growing wait (2 s, 4 s, ... at most 60 s). A key or
//! sign-in that stops working ends the run. `--deadline-mins` starts no new try
//! after that many minutes, so set it under any outer hard stop. With `--out`,
//! the report is rewritten after every try and each try is added to
//! `<out>.jsonl`, so a run that is killed still leaves its data; `--resume`
//! reads that file back and makes only the tries it lacks (the cap counts what
//! the earlier run spent).
//!
//! RT-05 (routing eval) on a machine signed in to Grok in the app. Open the app
//! first so the sign-in is fresh, then run each arm (k is 3 by default; each
//! arm has its own $5 cap):
//!
//! cargo run --release -p nyx-agent --example live_eval -- --auth signin \
//!     --budget-usd 5 --deadline-mins 150 --out rt05-armA.md
//! cargo run --release -p nyx-agent --example live_eval -- --auth signin \
//!     --routing-arm fixed --model grok-code-fast-1 --budget-usd 5 --deadline-mins 150 --out rt05-armB.md
//!
//! If a run stops early (deadline or sign-in), open the app again and rerun
//! the same command with `--resume`. The report's Routing section gives
//! effort in range, under and over effort, cost per solved try and cost
//! against always sending the flagship.
//!
//! Run it before changing a default; it is never part of pull-request CI.
//! Apart from those two writes it runs against a throwaway config folder, so your
//! own rules, grants, memory and logs are never read or written.

use std::sync::Arc;
use std::time::Duration;

use nyx_agent::{
    check_live_tool_calls as check_tool_calls, live_ab_flag as ab_flag,
    LiveLocalClient as LocalClient, LiveOpenRouterClient as OpenRouterClient,
    LiveProvider as Provider,
};

fn main() {
    nyx_core::test_support::data_dir::use_real_data_dir();
    // Read before the scratch folder takes over GROKHUB_CONFIG.
    let real_config = nyx_core::paths::config_dir();
    let app_config = nyx_agent::perm::config_dir();
    let lessons = nyx_agent::dream_gate::skill_dir(&app_config);
    let scratch = scratch_config();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut budget = None;
    let mut opts = nyx_agent::LiveOpts::new(nyx_agent::DEFAULT_MODEL);
    let mut provider_model = None;
    let mut out = None;
    let mut signin = false;
    let mut resume = false;
    let mut suite_explicit = false;
    let mut ablate_skill: Option<String> = None;
    let mut skill_override_path: Option<String> = None;
    let mut efforts: Option<Vec<String>> = None;
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--budget-usd" => budget = Some(value),
            "--k" => {
                opts.k = value
                    .parse()
                    .unwrap_or_else(|_| fail("--k takes a whole number"))
            }
            "--model" => opts.model = value,
            "--effort" => opts.effort = Some(value),
            "--efforts" => {
                efforts = Some(nyx_agent::parse_efforts(&value).unwrap_or_else(|e| fail(&e)));
            }
            "--only" => opts.only = Some(value),
            "--routing-arm" => {
                opts.routing_arm =
                    Some(nyx_agent::RoutingArm::parse(&value).unwrap_or_else(|e| fail(&e)));
            }
            "--ab" => {
                ab_flag(&value).unwrap_or_else(|e| fail(&e));
                opts.ab = Some(value);
            }
            "--mde" => {
                let pct: f64 = value
                    .parse()
                    .unwrap_or_else(|_| fail("--mde takes a percent, like 10"));
                if !(pct > 0.0 && pct < 100.0) {
                    fail("--mde must be between 0 and 100");
                }
                opts.mde = pct / 100.0;
            }
            "--provider" => opts.provider = Provider::parse(&value).unwrap_or_else(|e| fail(&e)),
            "--provider-model" => provider_model = Some(value),
            "--suite" => {
                suite_explicit = true;
                opts.suite = nyx_agent::EvalSuite::parse(&value).unwrap_or_else(|e| fail(&e));
            }
            "--ablate-skill" => {
                if value.trim().is_empty() {
                    fail("--ablate-skill takes a non-empty skill name");
                }
                ablate_skill = Some(value);
            }
            "--skill-override" => {
                if value.trim().is_empty() {
                    fail("--skill-override takes a path to a trimmed SKILL.md");
                }
                skill_override_path = Some(value);
            }
            "--out" => out = Some(value),
            "--call-timeout-secs" => {
                let secs: u64 = value
                    .parse()
                    .ok()
                    .filter(|s| (10..=3600).contains(s))
                    .unwrap_or_else(|| fail("--call-timeout-secs takes 10 to 3600"));
                opts.call_timeout = Duration::from_secs(secs);
            }
            "--retries" => {
                opts.retry.retries = value
                    .parse()
                    .ok()
                    .filter(|n| *n <= 5)
                    .unwrap_or_else(|| fail("--retries takes 0 to 5"));
            }
            "--deadline-mins" => {
                let mins: u64 = value
                    .parse()
                    .ok()
                    .filter(|m| *m > 0)
                    .unwrap_or_else(|| fail("--deadline-mins takes a whole number above 0"));
                opts.deadline =
                    Some(std::time::Instant::now() + Duration::from_secs(mins.saturating_mul(60)));
            }
            "--resume" => {
                resume = true;
                i += 1;
                continue;
            }
            "--auth" => {
                signin = match value.as_str() {
                    "signin" => true,
                    "key" => false,
                    _ => fail("--auth takes signin or key"),
                }
            }
            other => fail(&format!("unknown argument: {other}")),
        }
        i += 2;
    }
    if ablate_skill.is_some() {
        if suite_explicit && opts.suite != nyx_agent::EvalSuite::Skills {
            fail("--ablate-skill requires --suite skills");
        }
        opts.suite = nyx_agent::EvalSuite::Skills;
    }
    let skill_override = skill_override_path.map(|path| {
        let body = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| fail(&format!("--skill-override: could not read {path}: {e}")));
        if body.trim().is_empty() {
            fail("--skill-override file is empty");
        }
        body
    });
    let Some(budget) = budget else {
        fail("--budget-usd is required (at most 5.00)");
    };
    if opts.suite == nyx_agent::EvalSuite::Coding && out.is_none() {
        fail("--suite coding needs --out (it writes <out>.results.json)");
    }
    if opts.suite == nyx_agent::EvalSuite::Skills && out.is_none() {
        fail("--suite skills needs --out (it writes <out>.results.json)");
    }
    if let Some(list) = &efforts {
        if out.is_none() {
            fail("--efforts needs --out (it writes <out>.results.json)");
        }
        if opts.effort.is_some() {
            fail("pass --efforts or --effort, not both");
        }
        if opts.ab.is_some() {
            fail("--efforts cannot run with --ab");
        }
        if opts.suite == nyx_agent::EvalSuite::Skills {
            fail("--efforts does not run --suite skills");
        }
        if list.is_empty() {
            fail("--efforts takes a comma list such as low,medium,high,xhigh");
        }
    }
    let budget = nyx_agent::parse_live_budget(&budget).unwrap_or_else(|e| fail(&e));
    if signin && opts.provider != Provider::Grok {
        fail("--auth signin works with --provider grok only");
    }
    if opts.provider != Provider::Grok
        && matches!(
            opts.routing_arm,
            Some(nyx_agent::RoutingArm::AlwaysFlagship | nyx_agent::RoutingArm::Fixed)
        )
    {
        fail("fixed and flagship control arms require --provider grok");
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
            let model = provider_model
                .unwrap_or_else(|| fail("--provider openrouter needs --provider-model"));
            opts.model = model.clone();
            Arc::new(OpenRouterClient::new(
                env("GROKHUB_EVAL_OPENROUTER_KEY"),
                model,
            ))
        }
        Provider::Local => {
            let model =
                provider_model.unwrap_or_else(|| fail("--provider local needs --provider-model"));
            let prefix = nyx_agent::route::local::LOCAL_PREFIX;
            let model = model.trim().trim_start_matches(prefix).to_string();
            // The app names an on-device model `local:<id>`, and the engine keys
            // the on-device rules (no helpers, lean prompt) off that prefix.
            opts.model = format!("{prefix}{model}");
            let token = std::env::var("GROKHUB_EVAL_LOCAL_TOKEN").unwrap_or_default();
            let url = env("GROKHUB_EVAL_LOCAL_URL");
            if opts.suite == nyx_agent::EvalSuite::Orchestrator {
                nyx_agent::orchestrator_local_only(&url, &scratch).unwrap_or_else(|e| fail(&e));
            }
            let client = LocalClient::new(&url, token.trim(), &model);
            if let Err(e) = check_tool_calls(&client, &model) {
                fail(&format!("{model} can't make tool calls here: {e}"));
            }
            Arc::new(client)
        }
    };
    let tested = std::fs::read_to_string(lessons.join("SKILL.md")).ok();
    if opts.ab.as_deref() == Some("dream_lessons") {
        if tested.is_none() {
            fail("--ab dream_lessons: there are no dream lessons to test yet");
        }
        opts.lessons = Some(lessons.clone());
    }
    let progress_file = out
        .as_ref()
        .map(|path| std::path::PathBuf::from(format!("{path}.jsonl")));
    if resume {
        let Some(file) = &progress_file else {
            fail("--resume needs --out (it reads <out>.jsonl)");
        };
        let text = std::fs::read_to_string(file)
            .unwrap_or_else(|e| fail(&format!("--resume: could not read {}: {e}", file.display())));
        opts.resume = nyx_agent::read_live_progress(&text);
        eprintln!("resuming: {} tries already made", opts.resume.len());
    } else if let Some(file) = &progress_file {
        // A fresh run starts a fresh progress file.
        let _ = std::fs::remove_file(file);
    }
    let md_path = out.as_ref().map(std::path::PathBuf::from);
    if let Some(list) = efforts {
        let mut arms = Vec::new();
        for effort in &list {
            opts.effort = Some(effort.clone());
            opts.resume.clear();
            let report =
                nyx_agent::run_live_with(client.clone(), &opts, budget, &mut |so_far, last| {
                    eprintln!(
                        "[{effort}] try {}/{}: {} {}{}",
                        so_far.attempts.len(),
                        so_far.planned,
                        last.task,
                        if last.pass { "pass" } else { "fail" },
                        last.error
                            .as_deref()
                            .map(|e| format!(" ({e})"))
                            .unwrap_or_default()
                    );
                });
            if let Some(why) = &report.stopped {
                eprintln!("[{effort}] stopped early: {why}");
            }
            arms.push(nyx_agent::EffortArmMetrics::from_report(effort, &report));
        }
        let sweep = nyx_agent::EffortSweepReport {
            model: opts.model.clone(),
            provider: opts.provider.label().to_string(),
            arms,
        };
        let md = nyx_agent::render_effort_sweep(&sweep);
        if let Some(path) = &md_path {
            if let Err(err) = nyx_agent::write_live_atomic(path, md.as_bytes()) {
                fail(&format!("could not write report: {err}"));
            }
            if let Err(err) = nyx_agent::write_effort_sweep(&sweep, path) {
                fail(&format!("could not write the results file: {err}"));
            }
        }
        print!("{md}");
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    if opts.suite == nyx_agent::EvalSuite::Skills {
        let mut skill_opts = nyx_agent::SkillAblationOpts::new(opts.model.clone());
        skill_opts.effort = opts.effort.clone();
        skill_opts.k = opts.k;
        skill_opts.only = opts.only.clone();
        skill_opts.provider = opts.provider;
        skill_opts.ablate_skill = ablate_skill;
        skill_opts.skill_override = skill_override;
        skill_opts.call_timeout = opts.call_timeout;
        skill_opts.retry = opts.retry;
        skill_opts.deadline = opts.deadline;
        let report =
            nyx_agent::run_skill_ablation_with(client, &skill_opts, budget, &mut |so_far, last| {
                eprintln!(
                    "try {}: {} [{}] {}",
                    so_far.attempts.len(),
                    last.case_id,
                    last.arm.label(),
                    if last.pass { "pass" } else { "fail" },
                );
                if let Some(md) = &md_path {
                    let body = nyx_agent::render_skill_ablation(so_far);
                    let _ = nyx_agent::write_live_atomic(md, body.as_bytes());
                    let _ = nyx_agent::write_skill_ablation_results(so_far, md);
                }
            });
        if let Some(why) = &report.stopped {
            eprintln!("stopped early: {why}");
        }
        let md = nyx_agent::render_skill_ablation(&report);
        if let Some(path) = &md_path {
            if let Err(err) = nyx_agent::write_live_atomic(path, md.as_bytes()) {
                fail(&format!("could not write report: {err}"));
            }
            if let Err(err) = nyx_agent::write_skill_ablation_results(&report, path) {
                fail(&format!("could not write the results file: {err}"));
            }
        }
        print!("{md}");
        let _ = std::fs::remove_dir_all(&scratch);
        return;
    }
    let report = nyx_agent::run_live_with(client, &opts, budget, &mut |so_far, last| {
        eprintln!(
            "try {}/{}: {} {}{}",
            so_far.attempts.len(),
            so_far.planned,
            last.task,
            if last.pass { "pass" } else { "fail" },
            last.error
                .as_deref()
                .map(|e| format!(" ({e})"))
                .unwrap_or_default()
        );
        if let (Some(md), Some(jsonl)) = (&md_path, &progress_file) {
            if let Err(err) = nyx_agent::write_live_progress(md, jsonl, so_far, last) {
                eprintln!("could not write progress: {err}");
            }
            if so_far.suite == nyx_agent::EvalSuite::Coding {
                if let Err(err) = nyx_agent::write_coding_results(so_far, md) {
                    eprintln!("could not write the results file: {err}");
                }
            }
        }
    });
    if let Some(why) = &report.stopped {
        eprintln!("stopped early: {why}; rerun with --resume to finish");
    }
    if nyx_agent::dream_lessons_passed(&report) {
        let now = std::fs::read_to_string(lessons.join("SKILL.md")).ok();
        if now.is_some() && now == tested {
            match nyx_agent::dream_gate::mark_passed(&lessons) {
                Ok(()) => eprintln!("dream lessons passed: they now show in chats"),
                Err(err) => eprintln!("dream lessons passed but the mark failed: {err}"),
            }
        } else {
            eprintln!("dream lessons passed, but they changed during the run: not marked");
        }
    }
    if nyx_agent::live_ab_passed(&report, "boundary_routing") {
        match nyx_agent::route::boundary::adopt_after_pass(&app_config) {
            Ok(true) => eprintln!("boundary routing passed: it is now on"),
            Ok(false) => {
                eprintln!("boundary routing passed; your own boundary_routing.toml stays as it is")
            }
            Err(err) => eprintln!("boundary routing passed but turning it on failed: {err}"),
        }
    }
    if nyx_agent::orchestrator_passed(&report) {
        match nyx_agent::route::orchestration::adopt_after_pass(&app_config) {
            Ok(true) => eprintln!("orchestration passed: Long asks now get the lead plan"),
            Ok(false) => {
                eprintln!("orchestration passed; your own orchestration.toml stays as it is")
            }
            Err(err) => eprintln!("orchestration passed but turning it on failed: {err}"),
        }
    }
    let md = nyx_agent::render_live(&report);
    if let Some(path) = &md_path {
        if let Err(err) = nyx_agent::write_live_atomic(path, md.as_bytes()) {
            fail(&format!("could not write report: {err}"));
        }
        if report.suite == nyx_agent::EvalSuite::Coding {
            if let Err(err) = nyx_agent::write_coding_results(&report, path) {
                fail(&format!("could not write the results file: {err}"));
            }
        }
    }
    print!("{md}");
    let _ = std::fs::remove_dir_all(&scratch);
}

/// Points `GROKHUB_CONFIG` at a fresh empty folder, before any thread starts,
/// so every thread of the run (subagents included) stays out of the real one.
fn scratch_config() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("grokhub-live-eval-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        fail(&format!("could not make a scratch config folder: {err}"));
    }
    // SAFETY: called first thing in `main`, while this is the only thread.
    unsafe { std::env::set_var("GROKHUB_CONFIG", &dir) };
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
