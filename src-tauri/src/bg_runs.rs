//! `/bg`, `/send` and `/consult`: one prompt run beside the chat on the
//! engine's unattended path. Ask mode, read-only session: nobody can answer
//! a permission card, so anything that would change a file is refused, the
//! same as the cabin's `native_unattended.rs`. `/bg` and `/send` runs are saved
//! and their results are posted into the chat that started them; a bare `/bg` lists them.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use nyx_agent::web_origin::RunOrigin;
use nyx_agent::{CancelToken, ModelClient, UnattendedDone};
use nyx_core::bg_runs::Status;
use nyx_core::{bg_task_title, BgEnd, BG_TASK_MAX};

pub(crate) mod durable;

#[derive(Clone)]
enum Phase {
    Running,
    Ended(BgEnd, String),
}

struct Run {
    id: u64,
    title: String,
    cancel: CancelToken,
    /// `/bg stop` asked for it; the engine can also end a token on its own.
    stop_asked: bool,
    phase: Phase,
    /// Its place in the order runs ended; 0 while it runs.
    ended_seq: u64,
    saved: Option<durable::Saved>,
}

/// How many ended runs stay in the list. Saved runs keep their results in
/// the store, so only the in-memory copy goes.
const MAX_ENDED_RUNS: usize = 100;

static RUNS: Mutex<Vec<Run>> = Mutex::new(Vec::new());

fn runs() -> std::sync::MutexGuard<'static, Vec<Run>> {
    RUNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// One unattended prompt, read-only, in Ask mode, with its job's tool set,
/// run on `origin`'s words: a browser's run reads only the chats a browser
/// started ([`nyx_agent::web_origin`]).
pub fn ask_once(
    client: Arc<dyn ModelClient + Send + Sync>,
    model: &str,
    workspace: PathBuf,
    session_id: String,
    prompt: String,
    cancel: CancelToken,
    origin: RunOrigin,
) -> UnattendedDone {
    crate::unattended::run(crate::unattended::Job {
        client,
        model: model.to_string(),
        workspace,
        session_id,
        prompt,
        tools_from: None,
        gate: crate::unattended::RunGate::BACKGROUND.with_origin(origin),
        cancel,
        resume: false,
    })
}

/// Background runs going now (the Workboard queue waits for room).
pub fn live_count() -> usize {
    runs()
        .iter()
        .filter(|r| matches!(r.phase, Phase::Running))
        .count()
}

/// Running background jobs right now as `(id, title)` pairs.
pub fn active_runs() -> Vec<(u64, String)> {
    runs()
        .iter()
        .filter(|r| matches!(r.phase, Phase::Running))
        .map(|r| (r.id, r.title.clone()))
        .collect()
}

/// Failed background runs that no later run with the same title replaced.
/// Saved runs leave this list once the user reviews them in the Agent Inbox.
pub fn failed_runs(config: &std::path::Path) -> Vec<String> {
    let mut saved = durable::saved_runs(config);
    saved.sort_by_key(|r| r.id);
    let mut failed: Vec<String> = saved
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            r.status == Status::Failed
                && !r.reviewed
                && !saved[i + 1..].iter().any(|later| later.title == r.title)
        })
        .map(|(_, r)| r.title.clone())
        .collect();
    let all = runs();
    failed.extend(
        all.iter()
            .enumerate()
            .filter(|(i, r)| {
                r.saved.is_none()
                    && matches!(r.phase, Phase::Ended(BgEnd::Failed(_), _))
                    && !all[i + 1..].iter().any(|later| later.title == r.title)
            })
            .map(|(_, r)| r.title.clone()),
    );
    failed
}

/// Starts `task` on its own thread, as `origin`'s run, and returns its
/// title at once.
#[cfg(test)]
pub fn start(
    config_dir: PathBuf,
    client: Arc<dyn ModelClient + Send + Sync>,
    model: String,
    workspace: PathBuf,
    task: &str,
    scratch: bool,
    origin: RunOrigin,
) -> Result<String, String> {
    durable::start(
        config_dir, client, model, workspace, task, scratch, origin, None,
    )
}

/// Starts a saved run whose result goes back into `conversation_id`.
#[allow(clippy::too_many_arguments)]
pub fn start_in_chat(
    config_dir: PathBuf,
    client: Arc<dyn ModelClient + Send + Sync>,
    model: String,
    workspace: PathBuf,
    task: &str,
    scratch: bool,
    origin: RunOrigin,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    durable::start(
        config_dir,
        client,
        model,
        workspace,
        task,
        scratch,
        origin,
        conversation_id,
    )
}

/// Ends run `id`, then drops the runs that ended first past
/// [`MAX_ENDED_RUNS`]. A run still going is never dropped.
fn end_run(all: &mut Vec<Run>, id: u64, end: BgEnd, body: String) {
    let seq = all.iter().map(|r| r.ended_seq).max().unwrap_or(0) + 1;
    let Some(run) = all.iter_mut().find(|r| r.id == id) else {
        return;
    };
    run.phase = Phase::Ended(end, body);
    run.ended_seq = seq;
    let mut ended: Vec<u64> = all
        .iter()
        .filter(|r| matches!(r.phase, Phase::Ended(..)))
        .map(|r| r.ended_seq)
        .collect();
    if ended.len() > MAX_ENDED_RUNS {
        ended.sort_unstable();
        let oldest_kept = ended[ended.len() - MAX_ENDED_RUNS];
        all.retain(|r| matches!(r.phase, Phase::Running) || r.ended_seq >= oldest_kept);
    }
}

fn finish(id: u64, end: BgEnd, reply: &str) {
    let mut all = runs();
    let asked = all.iter().any(|r| r.id == id && r.stop_asked);
    let end = if asked { BgEnd::Stopped } else { end };
    let body = nyx_core::bg_result_body(&end, reply);
    end_run(&mut all, id, end, body);
}

fn ended_line(end: &BgEnd, title: &str, body: &str) -> String {
    let head = match end {
        BgEnd::Done => "Done",
        BgEnd::Failed(_) => "Failed",
        BgEnd::Stopped => "Stopped",
    };
    if body.is_empty() {
        format!("{head} · {title}")
    } else {
        format!("{head} · {title}\n{body}")
    }
}

/// Bare `/bg`: what is running and what ended, including saved runs from
/// before the app restarted.
pub fn status() -> String {
    let all = runs();
    let resumed = crate::run_resume::status_lines();
    let active = durable::active();
    let saved = active
        .as_deref()
        .map(durable::saved_runs)
        .unwrap_or_default();
    if all.is_empty() && resumed.is_empty() && saved.is_empty() {
        return "No background tasks. /bg <task> starts one.".into();
    }
    let saved_lines = saved.iter().map(|r| match r.status {
        Status::Queued => format!("Queued · {}", r.title),
        Status::Running => format!("Running · {}", r.title),
        Status::Paused => format!("Paused · {}\n{}", r.title, r.result),
        Status::Done => ended_line(&BgEnd::Done, &r.title, &r.result),
        Status::Failed => ended_line(&BgEnd::Failed(r.result.clone()), &r.title, &r.result),
        Status::Stopped => ended_line(&BgEnd::Stopped, &r.title, &r.result),
    });
    let other = all
        .iter()
        .filter(|r| {
            r.saved
                .as_ref()
                .is_none_or(|s| active.as_deref() != Some(s.config.as_path()))
        })
        .map(|r| match &r.phase {
            Phase::Running => format!("Running · {}", r.title),
            Phase::Ended(end, body) => ended_line(end, &r.title, body),
        });
    resumed
        .into_iter()
        .chain(saved_lines)
        .chain(other)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// `/bg stop` and Halt: cancels every run that is going or queued, resumed
/// Workboard runs too.
/// How many it stopped.
pub fn stop_all() -> usize {
    let mut all = runs();
    let mut stopped = crate::run_resume::stop_all();
    for run in all.iter_mut().filter(|r| matches!(r.phase, Phase::Running)) {
        run.stop_asked = true;
        if let Some(saved) = &run.saved {
            durable::mark_stopped(saved);
        }
        run.cancel.cancel();
        stopped += 1;
    }
    stopped += durable::stop_waiting();
    stopped
}

/// `/bg stop`'s answer.
pub fn stop_text() -> String {
    match stop_all() {
        0 => "No background tasks running".into(),
        1 => "Stopped 1 background task".into(),
        n => format!("Stopped {n} background tasks"),
    }
}

/// What `/send` (`sent`) and `/bg <task>` answer once the run is going.
pub fn started_text(sent: bool, title: &str) -> String {
    let lead = if sent { "Sent" } else { "Background" };
    format!(
        "{lead} · {title}. It reads and reports, and can't change files. /bg shows how it went."
    )
}

/// Whether anything is still running (for the status line).
pub fn any_live() -> bool {
    live_count() > 0
}

/// Snapshot of a background job's lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgJobPhase {
    Running,
    Done(String),
    Failed(String),
    Stopped,
}

/// Handle returned by [`start_job`] for cooperative cancellation and status queries.
#[derive(Clone)]
pub struct BgJobHandle {
    id: u64,
    title: String,
    cancel: CancelToken,
}

impl BgJobHandle {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn cancel(&self) {
        let _ = cancel_run(self.id);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

/// Start a cancellable non-chat background job (such as slicing or mesh repair)
/// tracked under the same [`BG_TASK_MAX`] limit and `/bg` status/stop commands.
pub fn start_job<F>(title: &str, work: F) -> Result<BgJobHandle, String>
where
    F: FnOnce(CancelToken) -> Result<String, String> + Send + 'static,
{
    let title = bg_task_title(title);
    if title.is_empty() {
        return Err("Nothing to run".into());
    }
    let cancel = CancelToken::new();
    let id = {
        let mut all = runs();
        let live = all
            .iter()
            .filter(|r| matches!(r.phase, Phase::Running))
            .count();
        if live + crate::run_resume::live_count() >= BG_TASK_MAX {
            return Err(format!(
                "{BG_TASK_MAX} background tasks are already running. Stop one first."
            ));
        }
        let id = durable::local_id(&all);
        all.push(Run {
            id,
            title: title.clone(),
            cancel: cancel.clone(),
            stop_asked: false,
            phase: Phase::Running,
            ended_seq: 0,
            saved: None,
        });
        id
    };
    let worker_cancel = cancel.clone();
    std::thread::spawn(move || {
        let end = match work(worker_cancel.clone()) {
            Ok(_) if worker_cancel.is_cancelled() => (BgEnd::Stopped, String::new()),
            Ok(summary) => (BgEnd::Done, summary),
            Err(_) if worker_cancel.is_cancelled() => (BgEnd::Stopped, String::new()),
            Err(err) => (BgEnd::Failed(err), String::new()),
        };
        finish(id, end.0, &end.1);
        if let Some(config) = durable::active() {
            durable::pump(&config);
        }
    });
    Ok(BgJobHandle { id, title, cancel })
}

/// Cancel one running background job by ID. Returns `true` if a live job matched.
pub fn cancel_run(id: u64) -> bool {
    let mut all = runs();
    if let Some(run) = all
        .iter_mut()
        .find(|r| r.id == id && matches!(r.phase, Phase::Running))
    {
        run.stop_asked = true;
        if let Some(saved) = &run.saved {
            durable::mark_stopped(saved);
        }
        run.cancel.cancel();
        return true;
    }
    false
}

/// Read the current phase of background job `id`, if still listed.
pub fn job_phase(id: u64) -> Option<BgJobPhase> {
    runs().iter().find(|r| r.id == id).map(|r| match &r.phase {
        Phase::Running => BgJobPhase::Running,
        Phase::Ended(BgEnd::Done, body) => BgJobPhase::Done(body.clone()),
        Phase::Ended(BgEnd::Failed(err), body) => BgJobPhase::Failed(if body.is_empty() {
            err.clone()
        } else {
            body.clone()
        }),
        Phase::Ended(BgEnd::Stopped, _) => BgJobPhase::Stopped,
    })
}

#[cfg(test)]
pub fn clear_for_test() {
    runs().clear();
    durable::clear_for_test();
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::{
        ClientError, FunctionCall, InputItem, ResponsesRequest, StreamEvent, TurnOutput,
    };

    /// The tests share the one run list.
    pub(super) static SERIAL: Mutex<()> = Mutex::new(());

    /// Asks to write a file, then answers with text.
    struct WantsToWrite {
        requests: Mutex<Vec<ResponsesRequest>>,
    }

    impl ModelClient for WantsToWrite {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut requests = self.requests.lock().expect("requests");
            requests.push(req.clone());
            if requests.len() == 1 {
                return Ok(TurnOutput {
                    calls: vec![FunctionCall {
                        call_id: "w".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"out.txt","content":"x"}"#.into(),
                    }],
                    ..TurnOutput::default()
                });
            }
            sink(StreamEvent::TextDelta("Could not write.".into()));
            Ok(TurnOutput {
                text: "Could not write.".into(),
                ..TurnOutput::default()
            })
        }
    }

    /// A test's scratch folder, removed when the test ends, pass or fail.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-bg-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Scratch(dir)
    }

    #[test]
    fn a_tests_scratch_folder_is_gone_when_the_test_ends() {
        let dir = temp_dir("gone");
        let path = dir.0.clone();
        std::fs::write(path.join("left.txt"), "x").expect("write");
        assert!(path.join("left.txt").is_file());
        drop(dir);
        assert!(!path.exists(), "{}", path.display());
    }

    #[test]
    fn send_and_bg_say_what_started_and_that_it_cannot_change_files() {
        assert_eq!(
            started_text(true, "count the files"),
            "Sent · count the files. It reads and reports, and can't change files. /bg shows how it went."
        );
        assert_eq!(
            started_text(false, "index the repo"),
            "Background · index the repo. It reads and reports, and can't change files. /bg shows how it went."
        );
    }

    #[test]
    fn a_background_run_cannot_write_and_its_result_is_listed() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_for_test();
        let (cfg, ws) = (temp_dir("cfg"), temp_dir("ws"));
        let client = Arc::new(WantsToWrite {
            requests: Mutex::new(Vec::new()),
        });
        let title = start(
            cfg.0.clone(),
            client.clone(),
            "grok-4.7".into(),
            ws.0.clone(),
            "write out.txt with x",
            false,
            RunOrigin::Window,
        )
        .expect("started");
        assert_eq!(title, "write out.txt with x");
        for _ in 0..200 {
            if !any_live() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!any_live(), "the run ended");
        assert!(!ws.0.join("out.txt").exists(), "the write was refused");
        let requests = client.requests.lock().expect("requests");
        let refused = requests[1]
            .input
            .iter()
            .find_map(|item| match item {
                InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
                _ => None,
            })
            .expect("tool output");
        assert!(refused.contains("read-only"), "{refused}");
        assert_eq!(status(), "Done · write out.txt with x\nCould not write.");
    }

    /// Answers every request with the same text.
    struct Says {
        requests: Mutex<Vec<ResponsesRequest>>,
    }

    impl ModelClient for Says {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            self.requests.lock().expect("requests").push(req.clone());
            sink(StreamEvent::TextDelta("Seven.".into()));
            Ok(TurnOutput {
                text: "Seven.".into(),
                ..TurnOutput::default()
            })
        }
    }

    #[test]
    fn work_a_scratch_chat_starts_reads_no_memory() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (cfg, ws) = (temp_dir("scratch-cfg"), temp_dir("scratch-ws"));
        let _config = nyx_agent::perm::ConfigGuard::set(&cfg.0);
        std::fs::write(
            ws.0.join("MEMORY.md"),
            "The harbor ferry leaves at seven fifteen.\n",
        )
        .expect("memory");
        let sent = |scratch: bool| {
            let client = Arc::new(Says {
                requests: Mutex::new(Vec::new()),
            });
            let id = nyx_agent::scratch::shell_id(scratch, &format!("consult-{scratch}"));
            let done = ask_once(
                client.clone(),
                "grok-4.7",
                ws.0.clone(),
                id,
                "when does the harbor ferry leave".into(),
                CancelToken::new(),
                RunOrigin::Window,
            );
            assert_eq!(done.text, "Seven.");
            let requests = client.requests.lock().expect("requests");
            format!("{:?}", requests[0])
        };
        let scratch = sent(true);
        assert!(
            scratch.contains("when does the harbor ferry leave"),
            "{scratch}"
        );
        assert!(!scratch.contains("seven fifteen"), "{scratch}");
        let normal = sent(false);
        assert!(normal.contains("seven fifteen"), "{normal}");
    }

    #[test]
    fn nothing_running_says_so_and_a_blank_task_is_refused() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_for_test();
        assert_eq!(status(), "No background tasks. /bg <task> starts one.");
        assert_eq!(stop_text(), "No background tasks running");
        let client = Arc::new(WantsToWrite {
            requests: Mutex::new(Vec::new()),
        });
        let (cfg, ws) = (temp_dir("blank"), temp_dir("w"));
        assert_eq!(
            start(
                cfg.0.clone(),
                client,
                "m".into(),
                ws.0.clone(),
                "  ",
                false,
                RunOrigin::Window
            )
            .err(),
            Some("Nothing to run".to_string())
        );
    }

    #[test]
    fn a_fourth_live_run_is_refused_and_stop_cancels_the_three() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_for_test();
        let tokens: Vec<CancelToken> = (0..3).map(|_| CancelToken::new()).collect();
        for (i, token) in tokens.iter().enumerate() {
            runs().push(Run {
                id: i as u64 + 1,
                title: format!("job {i}"),
                cancel: token.clone(),
                stop_asked: false,
                phase: Phase::Running,
                ended_seq: 0,
                saved: None,
            });
        }
        let client = Arc::new(WantsToWrite {
            requests: Mutex::new(Vec::new()),
        });
        let (cfg, ws) = (temp_dir("max"), temp_dir("w"));
        assert_eq!(
            start(
                cfg.0.clone(),
                client,
                "m".into(),
                ws.0.clone(),
                "one more",
                false,
                RunOrigin::Window
            )
            .err(),
            Some("3 background tasks are already running. Stop one first.".to_string())
        );
        assert_eq!(stop_text(), "Stopped 3 background tasks");
        assert!(tokens.iter().all(CancelToken::is_cancelled));
        clear_for_test();
    }

    #[test]
    fn start_job_cancels_running_subprocess_via_cancel_run() {
        use nyx_core::proc_util::{capture_cancellable, command, CaptureOutcome};
        use std::time::{Duration, Instant};

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_for_test();

        let handle = start_job("slice sample", |cancel| {
            #[cfg(windows)]
            let mut cmd = {
                let mut c = command("cmd");
                c.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
                c
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let mut c = command("sleep");
                c.arg("30");
                c
            };
            match capture_cancellable(&mut cmd, Duration::from_secs(30), 4096, || {
                cancel.is_cancelled()
            }) {
                CaptureOutcome::Cancelled => Err("cancelled".into()),
                CaptureOutcome::Completed(_) => Ok("done".into()),
                CaptureOutcome::TimedOut => Err("timeout".into()),
                CaptureOutcome::SpawnFailed(e) => Err(e),
            }
        })
        .expect("job started");

        assert_eq!(live_count(), 1);
        assert!(status().contains("Running · slice sample"), "{}", status());
        let start = Instant::now();
        assert!(cancel_run(handle.id()));
        for _ in 0..100 {
            if !any_live() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(live_count(), 0);
        assert_eq!(job_phase(handle.id()), Some(BgJobPhase::Stopped));
        clear_for_test();
    }

    #[test]
    fn the_runs_that_ended_first_are_dropped_and_going_ones_stay() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_for_test();
        let add = |id: u64| {
            runs().push(Run {
                id,
                title: format!("job {id}"),
                cancel: CancelToken::new(),
                stop_asked: false,
                phase: Phase::Running,
                ended_seq: 0,
                saved: None,
            });
        };
        // Runs 1 and 2 start before every other run; 1 never ends here.
        add(1);
        add(2);
        for id in 3..=102 {
            add(id);
            finish(id, BgEnd::Done, "ok");
        }
        assert_eq!(runs().len(), 102, "100 ended and 2 going");

        // The run that started long ago ends last, so it outlives run 3.
        finish(2, BgEnd::Done, "late");
        assert_eq!(job_phase(2), Some(BgJobPhase::Done("late".into())));
        assert_eq!(job_phase(3), None);
        assert_eq!(job_phase(4), Some(BgJobPhase::Done("ok".into())));

        for id in 103..=152 {
            add(id);
            finish(id, BgEnd::Failed("bad mesh".into()), "");
        }
        assert_eq!(runs().len(), 101, "100 ended and 1 going");
        assert_eq!(active_runs(), vec![(1, "job 1".to_string())]);
        assert_eq!(job_phase(53), None);
        assert_eq!(job_phase(54), Some(BgJobPhase::Done("ok".into())));
        assert_eq!(job_phase(2), Some(BgJobPhase::Done("late".into())));
        clear_for_test();
    }

    #[test]
    fn start_job_is_cancelled_by_stop_all() {
        use std::time::Duration;

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        clear_for_test();

        let handle = start_job("repair mesh", |cancel| {
            while !cancel.is_cancelled() {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err("stopped".into())
        })
        .expect("job started");

        assert_eq!(stop_text(), "Stopped 1 background task");
        for _ in 0..100 {
            if !any_live() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(job_phase(handle.id()), Some(BgJobPhase::Stopped));
        clear_for_test();
    }
}

#[cfg(test)]
#[path = "bg_runs/durable_tests.rs"]
mod durable_tests;
