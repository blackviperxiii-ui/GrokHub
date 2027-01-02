//! Runs the live tasks against a real model, one bound project chat per try,
//! through the same providers, spend cap and retries as `eval::live`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::tasks::{load_tasks, tasks_dir, Lang, Task};
use super::{ChatSetup, ProjectChat, Scratch};
use crate::client::{
    ClientError, CompactOutput, CompactRequest, ResponsesRequest, StreamEvent, TurnOutput,
};
use crate::code_guard::Guard;
use crate::eval::live::{
    CallDeadline, Capped, Provider, RetryPolicy, Retrying, DEFAULT_CALL_TIMEOUT, TICKS_PER_USD,
};
use crate::{AuthKind, CancelToken, ModelClient};

type Client = Arc<dyn ModelClient + Send + Sync>;

/// Builds the push guard for one try from its config folder.
pub type GuardFor = Arc<dyn Fn(&Path) -> Guard + Send + Sync>;

pub struct RunOpts {
    pub model: String,
    pub effort: Option<String>,
    pub provider: Provider,
    /// Tries per task.
    pub k: u32,
    /// Run only tasks whose id contains one of these comma-separated parts.
    pub only: Option<String>,
    pub tasks: PathBuf,
    pub context_tokens: Option<u64>,
    /// A try still running after this is stopped and graded as it stands.
    pub task_limit: Duration,
    /// The same, after this many model calls.
    pub max_calls: u32,
    pub call_timeout: Duration,
    pub retry: RetryPolicy,
    /// No try starts after this.
    pub deadline: Option<Instant>,
    /// Tries an earlier run made; they are kept and not made again.
    pub resume: Vec<Try>,
    pub guard: Option<GuardFor>,
}

impl RunOpts {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            effort: None,
            provider: Provider::Grok,
            k: 1,
            only: None,
            tasks: tasks_dir(),
            context_tokens: None,
            task_limit: Duration::from_secs(20 * 60),
            max_calls: 80,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            retry: RetryPolicy::default(),
            deadline: None,
            resume: Vec::new(),
            guard: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Try {
    pub task: String,
    pub lang: String,
    pub kind: String,
    pub round: u32,
    /// The hidden tests or review rules passed.
    pub pass: bool,
    /// The turn ended by itself, with no error and inside both limits.
    pub finished: bool,
    pub stop_reason: String,
    pub calls: u32,
    pub tool_calls: u32,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_ticks: i64,
    pub compactions: u32,
    pub wall_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub model: String,
    pub provider: String,
    pub planned: usize,
    pub tries: Vec<Try>,
    /// Tasks left out because this machine lacks their toolchain.
    pub skipped: Vec<String>,
    pub spent_ticks: i64,
    pub stopped: Option<String>,
}

/// Totals over a group of tries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub tries: u64,
    pub passed: u64,
    pub finished: u64,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub wall_ms: u64,
}

impl Totals {
    pub fn of<'a>(tries: impl IntoIterator<Item = &'a Try>) -> Self {
        let mut t = Self::default();
        for one in tries {
            t.tries += 1;
            t.passed += u64::from(one.pass);
            t.finished += u64::from(one.finished);
            t.calls += u64::from(one.calls);
            t.input_tokens += one.input_tokens;
            t.output_tokens += one.output_tokens;
            t.wall_ms += one.wall_ms;
        }
        t
    }

    fn per(&self, n: u64) -> u64 {
        n.checked_div(self.tries).unwrap_or(0)
    }

    fn row(&self, name: &str) -> String {
        format!(
            "| {name} | {}/{} | {}/{} | {} | {} | {} | {} |\n",
            self.passed,
            self.tries,
            self.finished,
            self.tries,
            self.per(self.calls),
            self.per(self.input_tokens),
            self.per(self.output_tokens),
            self.per(self.wall_ms) / 1000
        )
    }
}

/// Counts calls and stops the try past `max`.
struct Counted {
    inner: Client,
    max: u32,
    calls: AtomicU32,
    stop: Mutex<Option<CancelToken>>,
    /// The on-device model and window, when a local model answers.
    device: Option<(String, u64)>,
}

/// The window assumed for a local model when none is given.
const DEVICE_CONTEXT: u64 = 32_768;

/// Shapes a request the way `route::local::serve_request` does before it
/// reaches an on-device model: a lean prompt, a starting set of tools with
/// the rest loadable, and a fit to the window. `eval::live::LocalClient`
/// sends what it is given, so without this a local model would get the
/// whole tool list.
fn shape_for_device(req: &ResponsesRequest, model: &str, n_ctx: u64) -> ResponsesRequest {
    use crate::local_harness::{self, disclosure, edit_format, hashline, prefix, window};
    use crate::tools::coding;
    let mut req = req.clone();
    let id = req.conversation_id.clone();
    let (text, _) = crate::route::live::last_user_text(&req.input);
    let helper = crate::route::local_scale::helper_turn("", &id);
    let machine = local_harness::tier_for(n_ctx);
    let is_coding = coding::wants_on_device(&id);
    let offline = coding::offline();
    let open = is_coding && coding::opens(&id, model) && disclosure::can_disclose(&id, &req.tools);
    disclosure::note_open_coding(&id, open);
    let chat = if helper && !open { "" } else { id.as_str() };
    if is_coding {
        if !open {
            crate::slim_profile::filter_tools(&mut req.tools, &id, &text);
        }
        let profile = crate::slim_profile::session_profile(chat, model, n_ctx, true);
        let tools = &req.tools;
        let examples = || {
            let present: Vec<String> = if open {
                disclosure::starting_tools(chat, tools)
            } else {
                tools
                    .iter()
                    .filter_map(|t| t["name"].as_str().map(str::to_string))
                    .collect()
            };
            let present: Vec<&str> = present.iter().map(String::as_str).collect();
            crate::slim_profile::tool_examples(&present)
        };
        prefix::slim(chat, &mut req.input, &text, profile, &examples);
        if offline {
            coding::drop_unreachable_mcp(&mut req.tools);
        }
    }
    prefix::settle(&mut req.input);
    let new_turn = matches!(
        req.input.last(),
        Some(crate::client::InputItem::Message { role, .. }) if role == "user"
    );
    if !helper {
        let bare = model.trim_start_matches(crate::route::local::LOCAL_PREFIX);
        local_harness::with_session(&id, |s| s.model_id = Some(bare.to_string()));
        if is_coding && !open {
            disclosure::steady(&id, &mut req.tools);
        } else {
            let plan = disclosure::plan(&id, model, &text, machine, n_ctx, open);
            if !disclosure::disclose_for(&mut req, &text, plan, &[], new_turn) {
                disclosure::release(&id);
            }
        }
        if machine.hashline()
            && !edit_format::prefer_search_replace(&crate::perm::app_config_dir(), bare)
        {
            hashline::describe(&mut req.tools);
        }
    } else if open {
        let plan = disclosure::plan(&id, model, &text, machine, n_ctx, true);
        disclosure::disclose_for(&mut req, &text, plan, &[], new_turn);
    }
    let (mut fitted, _) =
        crate::route::local_fit::fit_keeping(&req, n_ctx, &[], is_coding, offline);
    prefix::settle_fit(&mut fitted.input);
    if !chat.is_empty() {
        disclosure::hold_dropped(chat, &req.tools, &fitted.tools);
    }
    if !helper {
        window::note(&id, machine, n_ctx, &fitted);
    }
    fitted
}

impl ModelClient for Counted {
    fn stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) >= self.max {
            if let Some(stop) = self.stop.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                stop.cancel();
            }
            return Err(ClientError::Cancelled);
        }
        match &self.device {
            Some((model, n_ctx)) => {
                let shaped = shape_for_device(req, model, *n_ctx);
                self.inner.stream(&shaped, cancel, sink)
            }
            None => self.inner.stream(req, cancel, sink),
        }
    }

    fn auth_kind(&self) -> Option<AuthKind> {
        self.inner.auth_kind()
    }

    fn oauth_bearer(&self) -> Option<&str> {
        self.inner.oauth_bearer()
    }

    fn compacts_server_side(&self) -> bool {
        self.inner.compacts_server_side()
    }

    fn batches(&self) -> bool {
        self.inner.batches()
    }

    fn compact(
        &self,
        req: &CompactRequest,
        cancel: &CancelToken,
    ) -> Option<Result<CompactOutput, ClientError>> {
        self.inner.compact(req, cancel)
    }
}

/// Tasks in an order that visits every language early, so a run cut short
/// still covers them all.
fn interleave(tasks: Vec<Task>) -> Vec<Task> {
    let mut groups: Vec<std::vec::IntoIter<Task>> = Lang::ALL
        .iter()
        .map(|l| {
            let mine: Vec<Task> = tasks.iter().filter(|t| t.lang == *l).cloned().collect();
            mine.into_iter()
        })
        .collect();
    let mut out = Vec::new();
    loop {
        let before = out.len();
        out.extend(groups.iter_mut().filter_map(Iterator::next));
        if out.len() == before {
            return out;
        }
    }
}

fn wanted(only: Option<&str>, id: &str) -> bool {
    only.is_none_or(|o| o.split(',').map(str::trim).any(|p| id.contains(p)))
}

fn one_try(
    client: &Client,
    capped: &Capped,
    opts: &RunOpts,
    task: &Task,
    round: u32,
) -> Result<Try, String> {
    let scratch = Scratch::new("try")?;
    let (ws, cfg) = (scratch.path().join("ws"), scratch.path().join("cfg"));
    task.lay_out(&ws)?;
    std::fs::create_dir_all(&cfg).map_err(|e| e.to_string())?;
    let _on_device = crate::route::live::StepOnDeviceScope::preserve();
    let id = format!("repo-eval-{}-{round}-{}", task.id, std::process::id());
    let counted = Arc::new(Counted {
        inner: client.clone(),
        max: opts.max_calls,
        calls: AtomicU32::new(0),
        stop: Mutex::new(None),
        device: (opts.provider == Provider::Local && crate::route::local::is_local(&opts.model))
            .then(|| {
                (
                    opts.model.clone(),
                    opts.context_tokens.unwrap_or(DEVICE_CONTEXT),
                )
            }),
    });
    let _ = capped.take_usage();
    let mut chat = ProjectChat::open(ChatSetup {
        id: &id,
        workspace: &ws,
        config_dir: &cfg,
        client: counted.clone(),
        model: opts.model.clone(),
        effort: opts
            .effort
            .clone()
            .or_else(|| crate::route::live::start_effort(crate::route::live::DEFAULT_CLASS)),
        context_tokens: opts
            .context_tokens
            .or(counted.device.as_ref().map(|(_, n_ctx)| *n_ctx)),
        guard: opts.guard.as_ref().map(|g| g(&cfg)),
    });
    *counted.stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(chat.cancel.clone());
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let (cancel, limit) = (chat.cancel.clone(), opts.task_limit);
    let timer = std::thread::spawn(move || {
        let late = wait.recv_timeout(limit) == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if late {
            cancel.cancel();
        }
        late
    });
    // Any question card is answered "accept", as in `eval::live`.
    let (answers, inbox) = crate::mcp::ElicitInbox::pair();
    crate::mcp::attach_elicit(&id, inbox);
    chat.answers = Some(answers);
    let start = Instant::now();
    let turn = chat.say(&task.ask);
    crate::mcp::detach_elicit(&id);
    let wall_ms = start.elapsed().as_millis() as u64;
    drop(done);
    let late = timer.join().unwrap_or(false);
    let over = counted.calls.load(Ordering::SeqCst) > opts.max_calls;
    let mut said = format!("{}\n{}\n{}", turn.reply, turn.streamed, turn.findings);
    if let Ok(Some(review)) = crate::review::review_for(&id) {
        said.push('\n');
        said.push_str(&review.body);
    }
    crate::lsp_shutdown_session(&id);
    drop(chat);
    let log = capped.take_usage();

    let mut rows: Vec<&str> = turn.cards.iter().map(|(id, _, _)| id.as_str()).collect();
    rows.sort_unstable();
    rows.dedup();
    let graded = if capped.out_of_budget() {
        Err("budget used up".to_string())
    } else {
        task.grade(&ws, &said)
    };
    let stop_reason = if late {
        "time_limit".to_string()
    } else if over {
        "call_limit".to_string()
    } else {
        turn.stop_reason.split(':').next().unwrap_or("").to_string()
    };
    let error = graded.as_ref().err().map(|why| {
        let why = match &turn.error {
            Some(err) => format!("{err}; {why}"),
            None => why.clone(),
        };
        nyx_core::redact_secrets(&why.replace(&*scratch.path().to_string_lossy(), "<try>"))
    });
    Ok(Try {
        task: task.id.clone(),
        lang: task.lang.label().into(),
        kind: task.kind.clone(),
        round,
        pass: graded.is_ok(),
        finished: !late
            && !over
            && turn.error.is_none()
            && !["error", "cancelled", "halted"].contains(&stop_reason.as_str())
            && !capped.out_of_budget(),
        stop_reason,
        calls: log.calls,
        tool_calls: rows.len() as u32,
        input_tokens: log.usage.input_tokens,
        cached_tokens: log.usage.cached_tokens,
        output_tokens: log.usage.output_tokens + log.usage.reasoning_tokens,
        cost_ticks: log.usage.cost_in_usd_ticks,
        compactions: turn.compactions,
        wall_ms,
        error,
    })
}

/// Runs every chosen task `k` times, round by round. `progress` sees the
/// report so far after each try.
pub fn run(
    client: Client,
    opts: &RunOpts,
    budget_ticks: i64,
    progress: &mut dyn FnMut(&Report),
) -> Result<Report, String> {
    let _class = crate::route::live::ClassScope::enter(crate::eval::EVAL_CLASS);
    let _on_device = match opts.provider {
        Provider::Local => crate::route::live::StepOnDeviceScope::preserve(),
        Provider::Grok | Provider::OpenRouter => {
            crate::route::live::StepOnDeviceScope::enter(false)
        }
    };
    let mut report = Report {
        model: opts.model.clone(),
        provider: opts.provider.label().into(),
        ..Report::default()
    };
    let missing: Vec<(Lang, Option<String>)> =
        Lang::ALL.iter().map(|l| (*l, l.missing())).collect();
    let mut tasks = Vec::new();
    for task in interleave(load_tasks(&opts.tasks)?) {
        if !wanted(opts.only.as_deref(), &task.id) {
            continue;
        }
        let lacks = missing
            .iter()
            .find(|(l, _)| *l == task.lang && !task.hidden.is_empty())
            .and_then(|(_, why)| why.as_ref());
        match lacks {
            Some(why) => report.skipped.push(format!("{}: {why}", task.id)),
            None => tasks.push(task),
        }
    }
    if tasks.is_empty() {
        return Err(format!("no task to run {}", report.skipped.join(", ")));
    }
    let k = opts.k.max(1);
    report.planned = tasks.len() * k as usize;
    report.tries = opts
        .resume
        .iter()
        .filter(|t| t.round < k && tasks.iter().any(|task| task.id == t.task))
        .cloned()
        .collect();
    let earlier: i64 = report.tries.iter().map(|t| t.cost_ticks).sum();
    report.spent_ticks = earlier;
    let budget = budget_ticks.saturating_sub(earlier);

    let limited: Client = Arc::new(CallDeadline::new(client, opts.call_timeout));
    let capped = Arc::new(Capped::for_provider(limited, opts.provider, budget));
    let retrying = Arc::new(Retrying::new(capped.clone(), opts.retry));
    let guarded: Client = retrying.clone();
    'rounds: for round in 0..k {
        for task in &tasks {
            if report
                .tries
                .iter()
                .any(|t| t.task == task.id && t.round == round)
            {
                continue;
            }
            if capped.spent_ticks() >= budget {
                report.stopped = Some("budget used up".into());
                break 'rounds;
            }
            if opts.deadline.is_some_and(|d| Instant::now() >= d) {
                report.stopped = Some("the deadline came before every try was made".into());
                break 'rounds;
            }
            let one = one_try(&guarded, &capped, opts, task, round)?;
            report.spent_ticks = earlier + capped.spent_ticks();
            report.stopped = if capped.out_of_budget() {
                Some("budget used up".into())
            } else {
                retrying.stop_reason()
            };
            // A try the budget or a dead key cut says nothing about the model.
            if report.stopped.is_some() && !one.pass {
                break 'rounds;
            }
            report.tries.push(one);
            progress(&report);
            if report.stopped.is_some() {
                break 'rounds;
            }
        }
    }
    Ok(report)
}

/// The report as Markdown.
pub fn render(report: &Report) -> String {
    let mut out = format!(
        "# Repo coding eval: {} ({})\n\n{} of {} tries made, ${:.2} spent.\n\n",
        report.model,
        report.provider,
        report.tries.len(),
        report.planned,
        report.spent_ticks as f64 / TICKS_PER_USD as f64
    );
    if let Some(why) = &report.stopped {
        out.push_str(&format!("Stopped early: {why}.\n\n"));
    }
    out.push_str("| Group | Passed | Finished | Calls/try | Input tokens/try | Output tokens/try | Seconds/try |\n|---|---|---|---|---|---|---|\n");
    out.push_str(&Totals::of(&report.tries).row("All"));
    let mut groups: BTreeMap<&str, Vec<&Try>> = BTreeMap::new();
    for t in &report.tries {
        groups.entry(&t.lang).or_default().push(t);
        groups.entry(&t.kind).or_default().push(t);
    }
    for (name, tries) in groups {
        out.push_str(&Totals::of(tries).row(name));
    }
    out.push_str("\n| Task | Result | Stop | Calls | Tool calls | Input tokens | Output tokens | Seconds |\n|---|---|---|---|---|---|---|---|\n");
    for t in &report.tries {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            t.task,
            if t.pass { "pass" } else { "fail" },
            t.stop_reason,
            t.calls,
            t.tool_calls,
            t.input_tokens,
            t.output_tokens,
            t.wall_ms / 1000
        ));
    }
    for t in &report.tries {
        if let Some(err) = &t.error {
            out.push_str(&format!(
                "\n### {}\n\n```text\n{}\n```\n",
                t.task,
                err.replace("```", "'''")
            ));
        }
    }
    if !report.skipped.is_empty() {
        out.push_str(&format!("\nSkipped: {}\n", report.skipped.join("; ")));
    }
    out
}

/// Writes the Markdown report to `out` and the JSON beside it.
pub fn write(report: &Report, out: &Path) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(report).map_err(std::io::Error::other)?;
    crate::eval::live::write_atomic(&results_path(out), &json)?;
    crate::eval::live::write_atomic(out, render(report).as_bytes())
}

pub fn results_path(out: &Path) -> PathBuf {
    let mut name = out.as_os_str().to_os_string();
    name.push(".json");
    PathBuf::from(name)
}

/// The tries a cut-short run of `model` left beside `out`.
pub fn read_tries(out: &Path, model: &str) -> Result<Vec<Try>, String> {
    let path = results_path(out);
    let raw = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let report: Report =
        serde_json::from_slice(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
    if report.model != model {
        return Err(format!("those results are for {}", report.model));
    }
    Ok(report.tries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FunctionCall;

    /// Writes one file, or keeps reading, then answers.
    struct Fake {
        write: Option<(&'static str, &'static str)>,
        reply: &'static str,
        forever: bool,
        n: AtomicU32,
        offered: AtomicU32,
    }

    impl ModelClient for Fake {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut out = TurnOutput::default();
            out.usage.input_tokens = 100;
            out.usage.output_tokens = 10;
            if crate::judge::is_judge_request(req) {
                out.text = crate::judge::passing_verdict(req);
            } else if req.tools.is_empty() {
                out.text = "Summary.".into();
            } else {
                let n = self.n.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let size = format!("{:?}{:?}", req.input, req.tools).len();
                    self.offered.store(size as u32, Ordering::SeqCst);
                }
                let call = match self.write {
                    Some((path, body)) if n == 0 => {
                        Some(("write", serde_json::json!({"path": path, "content": body})))
                    }
                    Some(_) if n == 1 => Some((
                        "run_terminal_command",
                        serde_json::json!({"command": "git status --short"}),
                    )),
                    _ if self.forever => Some((
                        "write",
                        serde_json::json!({"path": format!("n{n}.txt"), "content": "x\n"}),
                    )),
                    _ => None,
                };
                match call {
                    Some((name, args)) => out.calls.push(FunctionCall {
                        call_id: format!("c{n}"),
                        name: name.into(),
                        arguments: args.to_string(),
                    }),
                    None => out.text = self.reply.into(),
                }
            }
            if !out.text.is_empty() {
                sink(StreamEvent::TextDelta(out.text.clone()));
            }
            Ok(out)
        }
    }

    fn fake_model(
        write: Option<(&'static str, &'static str)>,
        reply: &'static str,
        forever: bool,
    ) -> Arc<Fake> {
        Arc::new(Fake {
            write,
            reply,
            forever,
            n: AtomicU32::new(0),
            offered: AtomicU32::new(0),
        })
    }

    fn fake(
        write: Option<(&'static str, &'static str)>,
        reply: &'static str,
        forever: bool,
    ) -> Client {
        fake_model(write, reply, forever)
    }

    fn opts(dir: &Path) -> RunOpts {
        let task = "lang: go\nkind: fix\nask: What is wrong with the notes in this repository?\nmust: a.txt fixed\nfinds: (?i)typo\n\n=== repo a.txt\nbroken\n";
        super::super::put(dir, "one.txt", task.as_bytes()).unwrap();
        let mut opts = RunOpts::new(crate::DEFAULT_MODEL);
        opts.tasks = dir.to_path_buf();
        opts.provider = Provider::Local;
        opts
    }

    #[test]
    fn a_run_grades_counts_and_resumes() {
        let dir = Scratch::new("live-test").unwrap();
        let mut opts = opts(dir.path());
        let seen = Arc::new(AtomicU32::new(0));
        let count = seen.clone();
        opts.guard = Some(Arc::new(move |_: &Path| {
            let count = count.clone();
            Arc::new(move |_: &str, _: &str, _: &Path| {
                count.fetch_add(1, Ordering::SeqCst);
                None
            }) as Guard
        }));
        let client = fake(
            Some(("a.txt", "fixed\n")),
            "There was a typo in a.txt.",
            false,
        );
        let report = run(client, &opts, 1, &mut |_| {}).unwrap();
        let t = &report.tries[0];
        assert!(t.pass && t.finished, "{t:?}");
        assert_eq!(t.tool_calls, 2);
        assert_eq!(t.input_tokens, u64::from(t.calls) * 100);
        assert!(t.calls >= 3);
        assert!(seen.load(Ordering::SeqCst) > 0);

        let out = dir.path().join("r.md");
        write(&report, &out).unwrap();
        assert!(std::fs::read_to_string(&out)
            .unwrap()
            .contains("| All | 1/1 | 1/1 |"));
        opts.resume = read_tries(&out, crate::DEFAULT_MODEL).unwrap();
        let again = run(fake(None, "No idea.", false), &opts, 1, &mut |_| {}).unwrap();
        assert_eq!(again.tries, report.tries);
        assert!(read_tries(&out, "other").is_err());
    }

    #[test]
    fn a_runaway_try_stops_at_the_call_limit() {
        let dir = Scratch::new("live-test").unwrap();
        let mut opts = opts(dir.path());
        opts.max_calls = 3;
        let report = run(fake(None, "", true), &opts, 1, &mut |_| {}).unwrap();
        let t = &report.tries[0];
        assert_eq!((t.pass, t.finished, t.calls), (false, false, 3));
        assert_eq!(t.stop_reason, "call_limit");
        assert_eq!(t.error.as_deref().map(|e| e.contains("typo")), Some(true));
    }

    #[test]
    fn a_local_model_gets_the_on_device_tool_set() {
        let dir = Scratch::new("live-test").unwrap();
        let mut opts = opts(dir.path());
        let whole = fake_model(None, "A typo.", false);
        run(whole.clone(), &opts, 1, &mut |_| {}).unwrap();
        opts.model = "local:qwen3-4b".into();
        opts.context_tokens = Some(16_384);
        let shaped = fake_model(None, "A typo.", false);
        run(shaped.clone(), &opts, 1, &mut |_| {}).unwrap();
        let (whole, shaped) = (
            whole.offered.load(Ordering::SeqCst),
            shaped.offered.load(Ordering::SeqCst),
        );
        // No fixed size: the prompt and tool set change as the harness does.
        assert!(shaped > 0 && shaped < whole, "{shaped} of {whole}");
    }

    #[test]
    fn languages_take_turns() {
        let order = interleave(load_tasks(&tasks_dir()).unwrap());
        let first: Vec<Lang> = order.iter().take(4).map(|t| t.lang).collect();
        assert_eq!(first, Lang::ALL);
        assert!(wanted(Some("rs-, go-fix"), "go-fix-bank"));
        assert!(!wanted(Some("rs-"), "go-fix-bank"));
    }
}
