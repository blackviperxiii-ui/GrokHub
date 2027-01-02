//! The episode kernel loop: observe → propose tool → gate → execute (or
//! refuse) → observe → claim. Each step the worker starts fresh from the
//! episode view; nothing grows a transcript.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

use super::lessons;
use super::loops::{self, LoopEntry, Outcome, REPEAT_CALL};
use super::verify::{
    citation_reject, evidence_from_trail, read_checker, requirement_line_result, requirements,
    structured_verdict, validate_citations, verify_call_with, verify_text, CheckerRead,
    Observation, Verdict, CHECKER_UNAVAILABLE, CITATION_REASKS, ESCALATED_CLASS,
};
use super::view::{zoom_schema, EpisodeView, Folder, ZOOM_TOOL};
use super::{
    Episode, EpisodeEnd, StepOutput, StepShape, FANOUT_CAP, GOAL_CAP, OUTPUT_PROMPT_CAP,
    REPLAN_END, REPLAN_NOTE, STALL_REPLAN, STEP_UP_STEPS,
};
use crate::client::{ContentPart, FunctionCall, InputItem, ModelClient, Usage};
use crate::gate::{self, Decision, Gate, PermitWait};
use crate::harness::{
    self, action_loop, append_span, desk_args, done_without_criteria, hard_class, ladder_span,
    AccessMode, Finding, GateOutcome, LadderStep, Origin, Rung, Span, Step, RECOVERY_TOOL,
    VERIFY_TOOL,
};
use crate::route::{
    call_model, CallTokens, ModelCall, BACKGROUND_EFFORT, CLASS_COMPACT, CLASS_EPISODE, CLASS_JUDGE,
};
use crate::run::{HaltCheck, LoopEvent, SteerQueue};
use crate::tools::{self, DesktopOps, ToolCtx, ToolOutput};
use crate::CancelToken;
use nyx_core::desktop_mcp::CAPTURE_FAILED_HEAD;

/// What every worker step is told, after the cabin's own system prompt.
/// Fixed text, so the prompt prefix stays cacheable.
pub const EPISODE_RULES: &str = "You are on a supervised desktop session the user is watching. \
Each step you see the episode so far, the current goal step and the latest observation. \
Call one or a few desktop tools to make progress. A step that sends, pays, deletes, types a credential or cannot be undone runs only inside its rail; a refused step comes back with the reason, so take another way or leave it out. \
When the goal is met, reply GOAL_COMPLETE with no tool calls; an independent check decides whether it is done.";

/// Detector name on the re-plan span when the checker rejects and no
/// detector finding matches, or the checker could not run.
pub const VERIFY_REJECT: &str = "verify_reject";
/// Detector name on the spans for a checker call that could not run.
pub const CHECKER_ERROR: &str = "checker_error";

/// A fan-out read whose worker died returns this, so it can't hide.
pub const DEAD_WORKER: &str = "worker returned nothing";
/// A read past [`FANOUT_CAP`] in one fan-out.
pub const FANOUT_CAPPED: &str = "not run: one fan-out runs at most 20 reads";
/// Tools only the chat run loop can serve.
const LOOP_ONLY: &[&str] = &[
    "spawn_subagent",
    "send_subagent_message",
    "todo_write",
    "ask_user_question",
    "report_findings",
    "preference",
];
/// What a desktop task gets for a merge request. Helpers belong to a chat's
/// lead, and only its card says whose work goes where.
pub const MERGE_NOT_HERE: &str =
    "a desktop task can't ask for a merge: helper work is merged from the chat's Tasks panel";

pub struct KernelIn<'a> {
    pub client: &'a dyn ModelClient,
    pub provider: &'a str,
    pub model: &'a str,
    /// The worker's effort, as the caller already chose it. Background
    /// calls use [`BACKGROUND_EFFORT`].
    pub effort: Option<&'a str>,
    pub system: &'a str,
    pub workspace: &'a Path,
    /// Spans go to `{config_dir}/spans`.
    pub config_dir: &'a Path,
    pub gate: Gate,
    pub access: AccessMode,
    pub desktop: &'a dyn DesktopOps,
    pub permits: &'a dyn PermitWait,
    pub halt: &'a dyn HaltCheck,
    pub cancel: &'a CancelToken,
    /// Pause: set by the host, spent by the loop. The turn returns before
    /// its next step with the episode and its goal kept.
    pub pause: &'a AtomicBool,
    pub steer: &'a SteerQueue,
    /// Wall clock in ms (a test clock in tests).
    pub clock: &'a dyn Fn() -> u64,
    /// Secrets the user typed this session.
    pub held: &'a [String],
    /// The workspace's permission rules (`.grok` deny / ask), as in `prompt`.
    pub perms: Option<&'a crate::perm::Policy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpisodeStop {
    Ended(EpisodeEnd),
    /// The 1a ladder paused: a failed screenshot.
    LadderPause(LadderStep),
    /// The worker answered without tools and without claiming done, or a
    /// Pause landed. The episode stays open for the user's next message.
    Waiting,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeOut {
    pub stop: EpisodeStop,
    pub usage: Usage,
    /// The worker's last words (the reply bubble).
    pub reply: String,
}

/// Run reads side by side and count what comes back: a worker that panics
/// returns [`DEAD_WORKER`] in its slot, never a missing row.
pub fn fan_out<'a>(jobs: Vec<Box<dyn FnOnce() -> ToolOutput + Send + 'a>>) -> Vec<ToolOutput> {
    std::thread::scope(|s| {
        let handles: Vec<_> = jobs.into_iter().map(|job| s.spawn(job)).collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| ToolOutput::err(DEAD_WORKER)))
            .collect()
    })
}

/// The span for one step, in the fixed shape, tagged with the episode.
pub fn step_span(
    ep: &Episode,
    shape: &StepShape,
    args_redacted: &str,
    class: &str,
    tokens: Option<CallTokens>,
) -> Span {
    let mut s = Span::deny(
        &ep.chat_id,
        &shape.tool,
        args_redacted,
        &shape.result,
        class,
    );
    s.decision = shape.decision.clone();
    s.claim = format!("episode step {}", ep.steps);
    s.driver = "native".into();
    s.ui_changed = shape.ui_changed;
    s.goal_step = shape.goal_step.clone();
    s.tokens = tokens;
    s.in_episode(&ep.id)
}

struct RouteFolder<'a> {
    k: &'a KernelIn<'a>,
    conversation: &'a str,
}

impl Folder for RouteFolder<'_> {
    fn fold(&self, left: &str, right: &str) -> Result<(String, Option<CallTokens>), String> {
        let input = vec![
            InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(super::view::FOLD_SYSTEM.into())],
            },
            InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText(format!(
                    "Older:\n{left}\n\nNewer:\n{right}"
                ))],
            },
        ];
        let mut call = ModelCall::xai(
            self.k.model,
            Some(BACKGROUND_EFFORT),
            CLASS_COMPACT,
            self.conversation,
            input,
        );
        call.provider = self.k.provider.into();
        let routed = call_model(self.k.client, &call, self.k.cancel).map_err(|e| e.to_string())?;
        Ok((routed.out.text, Some(routed.tokens)))
    }
}

struct Run<'a, 'b> {
    k: &'a KernelIn<'a>,
    ep: &'b mut Episode,
    view: &'b mut EpisodeView,
    usage: Usage,
    /// Tokens of the worker call that proposed the next step; the first
    /// step span of the batch carries them.
    tokens: Option<CallTokens>,
    obs: Option<Observation>,
    /// The note that replaces the worker's last words when the episode ends
    /// unconfirmed.
    end_note: Option<String>,
    /// A loop re-planned in this batch: 1a's `action_loop` finding on the
    /// same steps is already handled.
    looped: bool,
    /// The next held output opens a new slot ([`Self::hold`]): set at the
    /// start of a batch.
    new_pass: bool,
}

/// Drive one turn of an episode. It returns when the episode ends, the
/// ladder pauses, the worker answers without a done claim, a Pause lands,
/// or it errors. No step count
/// or wall time stops it; [`REPLAN_END`] re-plans in a row with no progress
/// do. Call again with the same `ep` and `view` for the next turn.
pub fn run_episode(
    k: &KernelIn<'_>,
    ep: &mut Episode,
    view: &mut EpisodeView,
    on_event: &mut dyn FnMut(LoopEvent),
) -> EpisodeOut {
    let mut run = Run {
        k,
        ep,
        view,
        usage: Usage::default(),
        tokens: None,
        obs: None,
        end_note: None,
        looped: false,
        new_pass: false,
    };
    if run.ep.trail.is_empty() {
        let goal = format!(
            "goal: {}",
            run.ep.goal.chars().take(GOAL_CAP).collect::<String>()
        );
        run.write(run.ep.marker("begin", "open", &goal));
        run.recall_lessons();
    }
    if let Some(end) = run.ep.ended {
        return run.out(EpisodeStop::Ended(end), String::new());
    }
    loop {
        if k.halt.halted() {
            run.end(EpisodeEnd::Halt);
            return run.out(EpisodeStop::Ended(EpisodeEnd::Halt), String::new());
        }
        if k.cancel.is_cancelled() {
            run.end(EpisodeEnd::Stop);
            return run.out(EpisodeStop::Ended(EpisodeEnd::Stop), String::new());
        }
        // Pause is not Stop: nothing ends. The turn returns here and the
        // next message goes on with the same goal. A Stop pressed after the
        // Pause wins (the check above).
        if k.pause.swap(false, Ordering::SeqCst) {
            return run.out(EpisodeStop::Waiting, String::new());
        }
        for note in k.steer.drain() {
            run.ep.steer(&note, k.held);
        }
        // After the Steer drain: the user's own new words rescue it.
        if run.ep.stuck() {
            return run.end_stuck(on_event);
        }
        if run.obs.is_none() {
            run.obs = run.observe();
        }
        run.note_unresolved();
        let turn = match run.ask_worker() {
            Ok(turn) => turn,
            // Stop or Halt mid-call: the top of the loop ends the episode.
            Err(_) if k.halt.halted() || k.cancel.is_cancelled() => continue,
            Err(err) => return run.out(EpisodeStop::Error(err), String::new()),
        };
        for thought in turn.thoughts() {
            on_event(LoopEvent::Thought(thought));
        }
        on_event(LoopEvent::Usage(run.usage.clone()));
        if turn.truncated {
            if turn.out_of_budget() {
                // E14: the reasoning spent the budget and left no answer.
                crate::route::ladder::note_out_of_budget();
            }
            let reason = turn
                .truncate_reason
                .as_deref()
                .unwrap_or("max_output_tokens");
            let args = serde_json::json!({ "reason": reason }).to_string();
            run.write(
                crate::harness::Span::deny(
                    &run.ep.chat_id,
                    "turn_truncated",
                    &args,
                    reason,
                    "soft",
                )
                .in_turn(&run.ep.chat_id, run.ep.turn),
            );
            for call in &turn.calls {
                emit(on_event, call, "failed", crate::run::TRUNCATED_TOOL, None);
            }
            // Worker starts fresh each step; tell it to resend smaller calls.
            run.ep.note = Some(crate::run::TRUNCATED_TOOL.into());
            continue;
        }
        if turn.calls.is_empty() {
            match run.claim(&turn.text) {
                Some(stop) => {
                    let reply = run.end_note.take().unwrap_or(turn.text);
                    if !reply.trim().is_empty() {
                        on_event(LoopEvent::Text(nyx_core::visible_reply_text(&reply)));
                    }
                    return run.out(stop, reply);
                }
                None => continue,
            }
        }
        run.batch(&turn.calls, on_event);
        if k.halt.halted() || run.ep.stuck() {
            continue;
        }
        if let Some(stop) = run.check_loop() {
            return run.out(stop, String::new());
        }
    }
}

impl Run<'_, '_> {
    fn out(&self, stop: EpisodeStop, reply: String) -> EpisodeOut {
        EpisodeOut {
            stop,
            usage: self.usage.clone(),
            reply,
        }
    }

    fn now(&self) -> u64 {
        (self.k.clock)()
    }

    fn write(&mut self, span: Span) {
        let mut span = span
            .on_path("E")
            .in_turn(&self.ep.chat_id, self.ep.turn)
            .in_episode(&self.ep.id);
        span.goal_step = span.goal_step.chars().take(GOAL_CAP).collect();
        if span.access.is_empty() {
            span.access = self.k.access.as_str().into();
        }
        let _ = append_span(self.k.config_dir, &span);
        self.ep.trail.push(span);
    }

    fn observation_id(&self) -> String {
        match &self.obs {
            Some(obs) => super::observation_id_from(&obs.text, &obs.hash),
            None => String::new(),
        }
    }

    /// Record a step: its span, its view line, and the fold calls it caused.
    fn record(&mut self, shape: &StepShape, args_redacted: &str, class: &str, view_id: &str) {
        let mut shape = shape.clone();
        shape.observation_id = self.observation_id();
        let shape = &shape;
        let tokens = self.tokens.take();
        let span = step_span(self.ep, shape, args_redacted, class, tokens);
        let raw = serde_json::to_string(&span).unwrap_or_default();
        self.write(span);
        let line = shape.line(self.ep.steps);
        let conversation = self.ep.id.clone();
        let folds = {
            let folder = RouteFolder {
                k: self.k,
                conversation: &conversation,
            };
            self.view.push(view_id, &line, &raw, self.k.held, &folder)
        };
        for fold in folds {
            if let Some(t) = &fold.tokens {
                self.usage.add(&usage_of(t));
            }
            let mut s = self.ep.marker(
                "fold",
                &fold.id,
                &format!("folded {} and {}", fold.children[0], fold.children[1]),
            );
            s.tokens = fold.tokens;
            self.write(s);
        }
        self.ep.last_ms = self.now();
        let failed = shape.decision == "deny" || shape.result.starts_with("failed");
        // Looking (a screenshot, look_at_screen, zoom) changes nothing: it
        // neither counts toward a stall nor clears the re-plan count.
        let stalled =
            !observes_only(&shape.tool) && self.ep.note_progress(shape.ui_changed, failed);
        let outcome = match (failed, shape.ui_changed) {
            (true, _) => Outcome::Failed,
            (false, Some(false)) => Outcome::Still,
            _ => Outcome::Moved,
        };
        let looped = loops::note_call(
            &mut self.ep.ring,
            LoopEntry::new(&shape.tool, args_redacted, outcome, &shape.result),
        );
        if let Some(reason) = looped {
            self.ep.stall = 0;
            self.looped = true;
            self.replan(REPEAT_CALL, reason);
        } else if stalled {
            self.replan(
                "no_progress",
                format!("no_progress: {STALL_REPLAN} steps in a row changed nothing"),
            );
        }
    }

    /// A loop or [`STALL_REPLAN`] steps that moved nothing: a quiet repair
    /// span and a re-plan note for the next step. No card, no pause.
    fn replan(&mut self, detector: &str, reason: String) {
        let step = LadderStep {
            rung: Rung::Replan,
            detector: detector.into(),
            target: format!("episode#{}", self.ep.id),
            hard: None,
            evidence: Vec::new(),
            reason,
            prompt: Some(REPLAN_NOTE.into()),
        };
        self.replan_with(&step, REPLAN_NOTE.into());
    }

    /// Every re-plan lands here: a loop, a stall, a checker reject, or the
    /// ladder's `Rung::Replan`. It counts the re-plan; the [`REPLAN_END`]th
    /// in a row with no progress writes nothing and leaves the episode
    /// stuck, which ends it ([`Self::end_stuck`]). Otherwise a quiet repair
    /// span, the worker's note, and a step up.
    fn replan_with(&mut self, step: &LadderStep, note: String) {
        if self.ep.note_replan(&step.reason) {
            return;
        }
        let span = ladder_span(&self.ep.chat_id, step);
        self.write(span);
        self.ep.note = Some(note);
        self.ep.step_up = STEP_UP_STEPS;
    }

    /// [`REPLAN_END`] re-plans in a row moved nothing: end with a note that
    /// names the goal and the last reason.
    fn end_stuck(&mut self, on_event: &mut dyn FnMut(LoopEvent)) -> EpisodeOut {
        let goal: String = self.ep.goal.chars().take(GOAL_CAP).collect();
        let why = self
            .ep
            .replans
            .as_ref()
            .map(|(_, why)| why.clone())
            .unwrap_or_default();
        let note = format!(
            "Couldn't finish: {goal} — stopped after {REPLAN_END} re-plans without progress ({why})"
        );
        self.end(EpisodeEnd::Unconfirmed);
        on_event(LoopEvent::Text(nyx_core::visible_reply_text(&note)));
        self.out(EpisodeStop::Ended(EpisodeEnd::Unconfirmed), note)
    }

    /// A screenshot through the same gate as any step. Not a step itself;
    /// `None` when the gate would not run it without asking.
    fn observe(&self) -> Option<Observation> {
        if self.k.halt.halted() || self.k.desktop.halted() {
            return None;
        }
        let desk = tools::desk_flags("screenshot", &self.k.gate, Some(self.k.desktop));
        match gate::decide_with(
            &self.k.gate,
            "screenshot",
            "{}",
            false,
            desk,
            self.k.workspace,
            self.k.perms,
        ) {
            Decision::Run => Some(Observation::from_output(
                &self.k.desktop.call("screenshot", &json!({})),
            )),
            _ => None,
        }
    }

    fn input(&self) -> Vec<InputItem> {
        let mut now = format!(
            "Step {} of this episode.\nGoal step: {}\n",
            self.ep.steps + 1,
            self.ep.goal_step
        );
        if !self.ep.chat_recap.is_empty() {
            now.push_str(&format!("{}\n", self.ep.chat_recap));
        }
        if let Some(note) = &self.ep.note {
            now.push_str(&format!(
                "{product}'s check: {note}\n",
                product = nyx_core::brand::product_name()
            ));
        }
        // The latest pass's outputs (head and tail), after the view: the view
        // line keeps only STEP_RESULT_CAP, and this tail is never cached.
        // They share OUTPUT_PROMPT_CAP.
        let share = OUTPUT_PROMPT_CAP / self.ep.outputs.len().max(1);
        for o in &self.ep.outputs {
            now.push_str(&format!(
                "Latest output of [{}] {}:\n{}\n",
                o.view_ref,
                o.tool,
                clipped(&o.text, share)
            ));
        }
        let (step_text, image) = match &self.obs {
            Some(obs) => {
                now.push_str(&format!("Latest observation:\n{}", obs.line()));
                (now, obs.image.as_deref())
            }
            None => {
                now.push_str("Latest observation: none yet (take a screenshot).");
                (now, None)
            }
        };
        crate::prefix_cache::episode_worker_input(
            self.k.system,
            &self.view.render(),
            &step_text,
            image,
        )
    }

    /// The native tool set the gate allows, minus what needs the run loop
    /// itself (subagents, plan mode, todos), plus `zoom`.
    fn worker_tools(&self) -> Vec<Value> {
        let mut t: Vec<Value> = tools::schemas_for(&self.k.gate)
            .into_iter()
            .filter(|s| {
                let name = s.get("name").and_then(|n| n.as_str()).unwrap_or("");
                !LOOP_ONLY.contains(&name)
            })
            .collect();
        t.push(zoom_schema());
        t
    }

    fn ask_worker(&mut self) -> Result<crate::client::TurnOutput, String> {
        tools::bind_deferred_session(&self.ep.chat_id);
        let mut call = ModelCall::xai(
            self.k.model,
            self.k.effort,
            CLASS_EPISODE,
            &self.ep.id,
            self.input(),
        )
        .with_tools(self.worker_tools())
        .in_session(&self.ep.chat_id);
        call.provider = self.k.provider.into();
        // After a re-plan the router goes one model and one rung up for a few
        // calls, then the episode is back on its own model. No prompt.
        call.step_up = self.ep.step_up > 0;
        let routed = call_model(self.k.client, &call, self.k.cancel).map_err(|e| e.to_string())?;
        if call.step_up {
            if self.ep.step_up == STEP_UP_STEPS {
                let t = &routed.tokens;
                let note = format!(
                    "stepped up to {} {} for {STEP_UP_STEPS} steps",
                    t.model, t.effort
                );
                self.write(self.ep.marker("step_up", &t.model, note.trim()));
            }
            self.ep.step_up -= 1;
        }
        self.usage.add(&routed.out.usage);
        self.tokens = Some(routed.tokens);
        self.ep.note = None;
        self.ep.note_asked();
        Ok(routed.out)
    }

    /// No tools: a claim. `GOAL_COMPLETE` goes to VerifyGate; anything else
    /// ends the turn for the user's next message. `None` means the worker goes on: a reject re-plans
    /// with the checker's reason (through the ladder when a detector matches)
    /// and never waits. The same reject on an unchanged screen
    /// [`super::SAME_REJECT_END`] times ends the episode with a named note.
    fn claim(&mut self, text: &str) -> Option<EpisodeStop> {
        let mut reply = Span::reply(&self.ep.chat_id, text, self.k.held);
        reply.tokens = self.tokens.take();
        if !nyx_core::verify::has_goal_complete(text) {
            self.write(reply);
            return Some(EpisodeStop::Waiting);
        }
        let fin = self.observe().unwrap_or_else(|| Observation {
            text: "no observation: the gate did not allow a screenshot".into(),
            ..Observation::default()
        });
        self.write(reply);
        // Item 24: a total the claim gets wrong is a reject in code, before
        // (and instead of) the checker's call.
        let sums = crate::post_check::arithmetic(text);
        let (verdict, tokens, detail) = match sums.first() {
            Some(f) => (Verdict::Reject(f.detail.clone()), None, String::new()),
            None => self.check(&fin),
        };
        let mut check = Span::deny(&self.ep.chat_id, VERIFY_TOOL, "{}", "", "soft");
        check.decision = "allow".into();
        check.tokens = tokens;
        match verdict {
            Verdict::Ok => {
                check.result = "pass".into();
                check.claim = if detail.is_empty() {
                    "VERIFY_OK".into()
                } else {
                    format!("VERIFY_OK {detail}")
                };
                self.write(check);
                self.end(EpisodeEnd::Verified);
                Some(EpisodeStop::Ended(EpisodeEnd::Verified))
            }
            Verdict::Reject(why) => {
                check.result = "fail".into();
                check.claim = why.clone();
                self.write(check);
                if self.ep.note_reject(&why, &fin.hash) {
                    return Some(self.unconfirmed(&why));
                }
                if why == CHECKER_UNAVAILABLE {
                    return self.verify_replan(&why);
                }
                match done_without_criteria(&self.ep.trail).pop() {
                    Some(finding) => self.ladder(finding, Some(&why)),
                    None => self.verify_replan(&why),
                }
            }
        }
    }

    /// VerifyGate with fallbacks. A call that can't run is tried once more,
    /// then once up the route ladder ([`ESCALATED_CLASS`]); each
    /// retry writes a quiet `checker_error` span. Still nothing: a reject
    /// with [`CHECKER_UNAVAILABLE`].
    /// Put the reconcile note on the next worker step when a desktop or
    /// browser action is still Dispatched or Unknown. The observation
    /// taken just above is the fresh look. The records stay unresolved
    /// until VerifyGate has refused a pass, or resume marks them.
    fn note_unresolved(&mut self) {
        let open = crate::harness::desktop_journal::unresolved(self.k.config_dir, &self.ep.chat_id);
        if open.is_empty() {
            return;
        }
        let note = crate::harness::desktop_journal::reconcile_note(&open);
        self.ep.note = Some(match self.ep.note.take() {
            Some(prev) if !prev.contains(crate::harness::desktop_journal::RECONCILE_HEAD) => {
                format!("{prev}\n{note}")
            }
            Some(prev) => prev,
            None => note,
        });
    }

    fn check(&mut self, fin: &Observation) -> (Verdict, Option<CallTokens>, String) {
        if crate::harness::desktop_journal::has_unresolved(self.k.config_dir, &self.ep.chat_id) {
            crate::harness::desktop_journal::mark_reconciled(self.k.config_dir, &self.ep.chat_id);
            return (
                Verdict::Reject("an action's outcome is still unknown".into()),
                None,
                String::new(),
            );
        }
        let reqs = requirements(&self.ep.goal);
        let evidence = evidence_from_trail(&self.ep.trail, &self.ep.id);
        for i in 0..3 {
            let (class, effort) = match i {
                2 => (ESCALATED_CLASS, self.k.effort),
                _ => (CLASS_JUDGE, Some(BACKGROUND_EFFORT)),
            };
            match self.ask_checker(fin, &reqs, &evidence, class, effort, None) {
                Ok((text, tokens)) => {
                    return self.settle_checker(fin, &reqs, &evidence, class, effort, text, tokens);
                }
                Err(_) if self.k.cancel.is_cancelled() || self.k.halt.halted() => break,
                Err(e) => {
                    let next = match i {
                        0 => "retry",
                        1 => "escalate",
                        _ => continue,
                    };
                    let args =
                        json!({"detector": CHECKER_ERROR, "target": VERIFY_TOOL}).to_string();
                    let mut span = Span::deny(&self.ep.chat_id, RECOVERY_TOOL, &args, next, "soft");
                    span.decision = next.into();
                    span.claim = format!(
                        "{CHECKER_ERROR}: {}",
                        e.to_string().chars().take(200).collect::<String>()
                    );
                    self.write(span.from_origin(Origin::Repair));
                }
            }
        }
        (
            Verdict::Reject(CHECKER_UNAVAILABLE.into()),
            None,
            String::new(),
        )
    }

    fn ask_checker(
        &mut self,
        fin: &Observation,
        reqs: &[super::verify::Requirement],
        evidence: &[super::verify::EvidenceItem],
        class: &str,
        effort: Option<&str>,
        citation_note: Option<&str>,
    ) -> Result<(String, CallTokens), crate::client::ClientError> {
        let how = crate::skills::how_to_check(self.k.workspace, &used_skill_names(&self.ep.trail));
        let goal = super::verify::goal_with_how_to_check(&self.ep.goal, how.as_deref());
        let call = verify_call_with(
            self.k.model,
            class,
            effort,
            &goal,
            fin,
            &self.ep.id,
            reqs,
            evidence,
            citation_note,
        );
        let (text, tokens) = verify_text(self.k.client, &call, self.k.cancel)?;
        self.usage.add(&usage_of(&tokens));
        Ok((text, tokens))
    }

    /// Read the checker reply. Citation problems re-ask at most twice, then
    /// reject with the problem named. Unparseable structured replies fall
    /// back to the old verdict.
    fn settle_checker(
        &mut self,
        fin: &Observation,
        reqs: &[super::verify::Requirement],
        evidence: &[super::verify::EvidenceItem],
        class: &str,
        effort: Option<&str>,
        mut text: String,
        mut tokens: CallTokens,
    ) -> (Verdict, Option<CallTokens>, String) {
        let mut fixes = 0u32;
        loop {
            match read_checker(&text) {
                CheckerRead::Fallback(v) => return (v, Some(tokens), String::new()),
                CheckerRead::Structured(reply) => {
                    match validate_citations(&reply, reqs, evidence, &self.ep.id) {
                        Ok(()) => {
                            let detail = requirement_line_result(&reply);
                            return (structured_verdict(&reply, reqs), Some(tokens), detail);
                        }
                        Err(problems) => {
                            if fixes >= CITATION_REASKS {
                                return (citation_reject(&problems), Some(tokens), String::new());
                            }
                            fixes += 1;
                            let note = problems.join("; ");
                            match self.ask_checker(fin, reqs, evidence, class, effort, Some(&note))
                            {
                                Ok((next, t)) => {
                                    text = next;
                                    tokens = t;
                                }
                                Err(_) if self.k.cancel.is_cancelled() || self.k.halt.halted() => {
                                    return (
                                        Verdict::Reject(CHECKER_UNAVAILABLE.into()),
                                        Some(tokens),
                                        String::new(),
                                    );
                                }
                                Err(_) => {
                                    return (
                                        citation_reject(&problems),
                                        Some(tokens),
                                        String::new(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// The checker rejected with no detector finding, or could not run: a
    /// quiet re-plan span and the re-plan note with its reason for the next
    /// step. No card, no pause.
    fn verify_replan(&mut self, why: &str) -> Option<EpisodeStop> {
        let step = LadderStep {
            rung: Rung::Replan,
            detector: VERIFY_REJECT.into(),
            target: format!("{VERIFY_TOOL}#{}", self.ep.id),
            hard: None,
            evidence: Vec::new(),
            reason: format!("{VERIFY_REJECT}: {why}"),
            prompt: Some(REPLAN_NOTE.into()),
        };
        self.replan_with(
            &step,
            format!("{REPLAN_NOTE} The independent check said: {why}"),
        );
        None
    }

    /// The same reject on an unchanged screen too many times: end with a
    /// note naming the goal and the reason. No card, no pause.
    fn unconfirmed(&mut self, why: &str) -> EpisodeStop {
        let goal: String = self.ep.goal.chars().take(GOAL_CAP).collect();
        self.end_note = Some(format!("Couldn't confirm: {goal} — checker says {why}"));
        self.end(EpisodeEnd::Unconfirmed);
        EpisodeStop::Ended(EpisodeEnd::Unconfirmed)
    }

    /// One ladder rung for a finding: a repair note for the next step, or a pause.
    fn ladder(&mut self, finding: Finding, why: Option<&str>) -> Option<EpisodeStop> {
        // E1: a detector finding lifts the worker's next step one rung.
        crate::route::ladder::note_tool_error();
        let step = self.ep.ladder.next(&finding, &self.ep.trail);
        let mut note = step.prompt.clone().unwrap_or_default();
        if let Some(why) = why {
            note.push_str(&format!(" The independent check said: {why}"));
        }
        if step.rung == Rung::Replan {
            self.replan_with(&step, note);
            return None;
        }
        let span = ladder_span(&self.ep.chat_id, &step);
        self.write(span);
        if step.rung == Rung::Pause {
            return Some(EpisodeStop::LadderPause(step));
        }
        self.ep.note = Some(note);
        None
    }

    /// 1a still catches looping steps mid-episode.
    fn check_loop(&mut self) -> Option<EpisodeStop> {
        if std::mem::take(&mut self.looped) {
            for f in action_loop(&self.ep.trail) {
                let key = finding_key(&f);
                if !self.ep.seen_findings.contains(&key) {
                    self.ep.seen_findings.push(key);
                }
            }
            return None;
        }
        let finding = action_loop(&self.ep.trail)
            .into_iter()
            .find(|f| !self.ep.seen_findings.contains(&finding_key(f)))?;
        self.ep.seen_findings.push(finding_key(&finding));
        self.ladder(finding, None)
    }

    fn end(&mut self, why: EpisodeEnd) {
        self.ep.ended = Some(why);
        self.learn(why);
        let header = self.ep.header(self.now());
        let span = self.ep.marker("end", why.as_str(), &header);
        self.write(span);
    }

    /// The best past lessons for this goal go at the top of the view, and a
    /// quiet `lesson_used` marker names each one.
    fn recall_lessons(&mut self) {
        // A scratch chat reads no past lessons.
        if crate::scratch::is_scratch(&self.ep.chat_id) {
            return;
        }
        let (block, used) = lessons::past_lessons(
            &lessons::load(self.k.config_dir),
            &self.ep.goal,
            self.k.held,
        );
        self.view.set_lessons(&block);
        for l in used {
            let claim = format!("Used lesson: {}", lessons::lesson_line(&l));
            self.write(self.ep.marker("lesson_used", &l.episode_id, &claim));
            self.ep.used_lessons.push(l.episode_id);
        }
    }

    /// An episode that had to recover writes one lesson, and a quiet
    /// `lesson` marker names it. A trivial run writes nothing. Lessons it
    /// started with count a failure when it still didn't finish.
    fn learn(&mut self, why: EpisodeEnd) {
        // A scratch chat writes no lessons.
        if crate::scratch::is_scratch(&self.ep.chat_id) {
            return;
        }
        let _ = lessons::note_used(self.k.config_dir, &self.ep.used_lessons, why);
        let Some(lesson) = lessons::derive(self.ep, why, self.now(), self.k.held) else {
            return;
        };
        let stored = lessons::append(self.k.config_dir, &lesson).is_ok();
        let line = lessons::lesson_line(&lesson);
        let span = self
            .ep
            .marker("lesson", if stored { "saved" } else { "not saved" }, &line);
        self.write(span);
    }

    /// Run a desktop or read tool once (the gate already said yes) and
    /// observe after a desktop act.
    fn execute(&mut self, call: &FunctionCall) -> (ToolOutput, Option<bool>) {
        // `clipped` keeps the head and tail of this for the prompt. A smaller
        // read would lose the tail before it gets there.
        let _budget = tools::output_budget::bind(tools::output_budget::FULL_CONTEXT_TOKENS);
        let stop = || self.k.halt.halted();
        let ctx = ToolCtx {
            workspace: self.k.workspace,
            desktop: Some(self.k.desktop),
            stop: &stop,
            tasks: None,
            owner: None,
            session: Some(&self.ep.chat_id),
            live: None,
        };
        let journal = crate::harness::desktop_journal::begin(
            self.k.config_dir,
            &self.ep.chat_id,
            &call.call_id,
            &call.name,
            &call.arguments,
        );
        let out = tools::dispatch(&ctx, &call.name, &call.arguments);
        if let Some(open) = journal {
            open.settle(&out);
        }
        if call.name == "screenshot" {
            self.obs = Some(Observation::from_output(&out));
            return (out, None);
        }
        if !gate::is_desktop(&call.name) || self.k.halt.halted() {
            return (out, None);
        }
        let before = self.obs.as_ref().map(|o| o.hash.clone());
        let after = self.observe();
        let changed = match (&before, &after) {
            (Some(b), Some(a)) => Some(*b != a.hash),
            _ => None,
        };
        if after.is_some() {
            self.obs = after;
        }
        (out, changed)
    }

    /// One model turn's calls. Independent reads fan out; everything else
    /// runs in order. A refused hard step stops the rest.
    fn batch(&mut self, calls: &[FunctionCall], on_event: &mut dyn FnMut(LoopEvent)) {
        self.new_pass = true;
        // Only reads every gate allows fan out; a denied or asked read takes
        // the one-at-a-time path, which answers it.
        let reads = calls.len() > 1
            && calls
                .iter()
                .all(|c| is_read(&c.name) && matches!(self.verdict(c), GateOutcome::Allow));
        if reads {
            self.fan(calls, on_event);
            return;
        }
        for (i, call) in calls.iter().enumerate() {
            // A Pause stops before the next step; the top of the loop spends
            // it. A stuck episode runs nothing more; the top of the loop ends it.
            if self.k.halt.halted()
                || self.k.cancel.is_cancelled()
                || self.k.pause.load(Ordering::SeqCst)
                || self.ep.stuck()
            {
                return;
            }
            if !self.step(call, on_event) {
                for rest in &calls[i + 1..] {
                    emit(on_event, rest, "failed", gate::NOT_EXECUTED, None);
                }
                break;
            }
        }
    }

    fn fan(&mut self, calls: &[FunctionCall], on_event: &mut dyn FnMut(LoopEvent)) {
        let take = calls.len().min(FANOUT_CAP);
        let workspace = self.k.workspace;
        let chat = self.ep.chat_id.as_str();
        let view = &*self.view;
        let jobs: Vec<Box<dyn FnOnce() -> ToolOutput + Send + '_>> = calls[..take]
            .iter()
            .map(|c| {
                let (name, args) = (c.name.clone(), c.arguments.clone());
                let job: Box<dyn FnOnce() -> ToolOutput + Send> = if name == ZOOM_TOOL {
                    let opened = zoom(view, &args);
                    Box::new(move || opened)
                } else {
                    Box::new(move || tools::execute(workspace, chat, &name, &args))
                };
                job
            })
            .collect();
        for c in &calls[..take] {
            emit(on_event, c, "in_progress", "", None);
        }
        let outs = fan_out(jobs);
        let returned = outs.iter().filter(|o| o.text != DEAD_WORKER).count();
        for (c, out) in calls[..take].iter().zip(outs) {
            self.ep.steps += 1;
            if out.failed {
                crate::route::ladder::note_tool_error();
            }
            emit(
                on_event,
                c,
                if out.failed { "failed" } else { "completed" },
                &out.text,
                None,
            );
            let shape = StepShape {
                goal_step: self.ep.goal_step.clone(),
                tool: c.name.clone(),
                decision: "allow".into(),
                ui_changed: None,
                observation_id: self.observation_id(),
                result: format!(
                    "{} (fan-out {returned}/{take} returned)",
                    result_text(&out, self.k.held)
                ),
            };
            let id = format!("s{}", self.ep.steps);
            self.hold(&id, &c.name, &out);
            self.record(&shape, &arg_line(&c.name, &c.arguments), "soft", &id);
        }
        for c in &calls[take..] {
            emit(on_event, c, "failed", FANOUT_CAPPED, None);
        }
    }

    /// Gate one call and run or deny it. False stops the batch.
    fn step(&mut self, call: &FunctionCall, on_event: &mut dyn FnMut(LoopEvent)) -> bool {
        self.ep.steps += 1;
        let n = self.ep.steps;
        let id = format!("s{n}");
        let args_redacted = arg_line(&call.name, &call.arguments);
        let goal_step = self.ep.goal_step.clone();
        let observation_id = self.observation_id();
        let shape = |decision: &str, ui: Option<bool>, result: String| StepShape {
            goal_step: goal_step.clone(),
            tool: call.name.clone(),
            decision: decision.into(),
            ui_changed: ui,
            observation_id: observation_id.clone(),
            result,
        };
        emit(on_event, call, "in_progress", "", None);
        // Read once: the gate and the card must speak of the same control.
        let hinted = self.hinted(call);
        match self.verdict_on(call, hinted.as_ref()) {
            // Nothing parks a step: a rail runs it or refuses it, and a soft
            // step runs.
            GateOutcome::Refuse { reason } | GateOutcome::Park { reason, .. } => {
                emit(on_event, call, "failed", &reason, None);
                // A hinted desktop call is classed by the control it lands on.
                let hinted_class = hinted.as_ref().and_then(|args| {
                    match harness::desk_classify(&call.name, args) {
                        harness::HardHit::Class(class) => Some(class),
                        _ => None,
                    }
                });
                let class = hard_class(&call.name, &call.arguments)
                    .or(hinted_class)
                    .map_or("soft", |c| c.as_str());
                self.record(&shape("deny", None, reason), &args_redacted, class, &id);
                class == "soft"
            }
            GateOutcome::Allow => {
                self.run_allowed(call, &shape, &args_redacted, &id, on_event);
                true
            }
            GateOutcome::AutoBackup { class, .. } => {
                let config_dir = crate::perm::config_dir();
                let ws = (!self.k.workspace.as_os_str().is_empty()).then_some(self.k.workspace);
                match crate::harness::prepare_tool_backup(
                    &config_dir,
                    ws,
                    class,
                    &call.name,
                    &call.arguments,
                ) {
                    Ok(manifest) => {
                        on_event(LoopEvent::Thought(
                            format!(
                                "Auto-backup {} verified ({}).",
                                manifest.action_id,
                                manifest.strategy.label()
                            )
                            .into(),
                        ));
                        if crate::harness::is_typed_delete_tool(&call.name)
                            && manifest.class == crate::harness::HardClass::Delete.as_str()
                            && manifest.strategy == crate::harness::BackupStrategy::FileSnapshot
                        {
                            match crate::harness::execute_file_snapshot_delete(
                                &config_dir,
                                &manifest.action_id,
                            ) {
                                Ok(msg) => {
                                    emit(on_event, call, "completed", &msg, None);
                                    self.record(
                                        &shape("allow", None, msg),
                                        &args_redacted,
                                        class.as_str(),
                                        &id,
                                    );
                                }
                                Err(err) => {
                                    let _ = crate::harness::rollback_after_failed_verify(
                                        &config_dir,
                                        &manifest.action_id,
                                    );
                                    let reason =
                                        format!("Auto-backup delete failed after snapshot: {err}");
                                    emit(on_event, call, "failed", &reason, None);
                                    self.record(
                                        &shape("deny", None, reason),
                                        &args_redacted,
                                        class.as_str(),
                                        &id,
                                    );
                                    let _ = crate::harness::prune_backups(
                                        &config_dir,
                                        crate::harness::DEFAULT_BUDGET_BYTES,
                                        nyx_core::now_ms(),
                                    );
                                    return false;
                                }
                            }
                        } else {
                            self.run_allowed(call, &shape, &args_redacted, &id, on_event);
                        }
                        let _ = crate::harness::prune_backups(
                            &config_dir,
                            crate::harness::DEFAULT_BUDGET_BYTES,
                            nyx_core::now_ms(),
                        );
                        true
                    }
                    Err(err) => {
                        let reason = format!("Auto-backup failed before execution: {err}");
                        emit(on_event, call, "failed", &reason, None);
                        self.record(
                            &shape("deny", None, reason),
                            &args_redacted,
                            class.as_str(),
                            &id,
                        );
                        false
                    }
                }
            }
        }
    }

    fn run_allowed(
        &mut self,
        call: &FunctionCall,
        shape: &dyn Fn(&str, Option<bool>, String) -> StepShape,
        args_redacted: &str,
        id: &str,
        on_event: &mut dyn FnMut(LoopEvent),
    ) {
        let (out, ui) = if call.name == ZOOM_TOOL {
            (zoom(self.view, &call.arguments), None)
        } else {
            self.execute(call)
        };
        if out.failed {
            crate::route::ladder::note_tool_error();
        }
        emit_app(
            on_event,
            call,
            if out.failed { "failed" } else { "completed" },
            &out.text,
            out.image_data_url.clone(),
            out.mcp_app.as_deref().cloned(),
        );
        // Zoom counts as a read here, so what it opens is readable.
        self.hold(id, &call.name, &out);
        self.record(
            &shape("allow", ui, result_text(&out, self.k.held)),
            args_redacted,
            "soft",
            id,
        );
    }

    /// Keep a result for the worker's next steps, redacted (held secrets
    /// too). One pass (a batch) is one slot: its first
    /// held output replaces the last pass's, the rest join it. A desktop
    /// or look-only step holds nothing and leaves the slot as it is.
    fn hold(&mut self, view_ref: &str, tool: &str, out: &ToolOutput) {
        if gate::is_desktop(tool) || gate::is_look(tool) {
            return;
        }
        if std::mem::take(&mut self.new_pass) {
            self.ep.outputs.clear();
        }
        let clean =
            nyx_core::redact_held_secrets(&nyx_core::redact_secrets(&out.text), self.k.held);
        self.ep.outputs.push(StepOutput {
            view_ref: view_ref.into(),
            tool: tool.into(),
            text: clean.trim_end().to_string(),
        });
    }

    /// `harness::decide` first (the only hard gate; a desktop call is also
    /// read by its args, as on path A), then the soft gate for Auto / Always. `zoom` is a read: decide only, it never runs anything.
    fn verdict(&self, call: &FunctionCall) -> GateOutcome {
        self.verdict_on(call, self.hinted(call).as_ref())
    }

    /// A desktop call's args plus what the driver reads beside them (the
    /// control under a click, the focused window). `None` for any other tool.
    fn hinted(&self, call: &FunctionCall) -> Option<Value> {
        gate::is_desktop(&call.name).then(|| {
            let args: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
            self.k.desktop.hint(&call.name, &args)
        })
    }

    /// [`Self::verdict`] on args already hinted ([`Self::hinted`]).
    fn verdict_on(&self, call: &FunctionCall, hinted: Option<&Value>) -> GateOutcome {
        // The episode's goal is the task the person gave it.
        let _ask = (!crate::harness::provenance::has_ask_override()
            && crate::harness::provenance::current().is_none())
        .then(|| crate::harness::provenance::with_ask(&self.ep.goal));
        if call.name == tools::control::MERGE_WORK {
            return GateOutcome::Refuse {
                reason: MERGE_NOT_HERE.into(),
            };
        }
        let hard = harness::decide_in_run(
            Step::Tool {
                name: &call.name,
                arguments: &call.arguments,
            },
            self.k.gate.attended,
        );
        if !hard.is_allow() {
            return hard;
        }
        let desk_verdict = if let Some(args) = hinted {
            let desk = harness::decide_in_run(
                Step::Desk {
                    tool: &call.name,
                    args,
                },
                self.k.gate.attended,
            );
            if !desk.is_allow() {
                return desk;
            }
            Some(desk)
        } else {
            None
        };
        if call.name == ZOOM_TOOL {
            return GateOutcome::Allow;
        }
        let desk = tools::desk_flags(&call.name, &self.k.gate, Some(self.k.desktop));
        let base = gate::decide_with(
            &self.k.gate,
            &call.name,
            &call.arguments,
            false,
            desk,
            self.k.workspace,
            self.k.perms,
        );
        // A project chat's own guard (its push guard) after the gate.
        match crate::code_guard::apply(
            &self.ep.chat_id,
            &call.name,
            &call.arguments,
            self.k.workspace,
            self.k.perms,
            base,
        ) {
            Decision::Run => {
                if matches!(hard, GateOutcome::AutoBackup { .. }) {
                    hard
                } else if let Some(d @ GateOutcome::AutoBackup { .. }) = desk_verdict {
                    d
                } else {
                    GateOutcome::Allow
                }
            }
            Decision::Refuse(reason) => GateOutcome::Refuse { reason },
        }
    }
}

fn is_read(name: &str) -> bool {
    name == ZOOM_TOOL || gate::is_readonly(name)
}

/// A step that only looks: it changes nothing on screen or on disk.
fn observes_only(name: &str) -> bool {
    name == "screenshot" || name == ZOOM_TOOL || gate::is_look(name)
}

/// A held result at its share of [`OUTPUT_PROMPT_CAP`]: over it, the head
/// and tail with the middle clipped, so a fenced result keeps its close
/// marker and a command its exit line.
fn clipped(text: &str, share: usize) -> String {
    if text.chars().count() <= share {
        return text.to_string();
    }
    format!(
        "{}\n(Read a smaller part to see what was clipped.)",
        crate::auto_review::clip_middle(text, share)
    )
}

fn zoom(view: &EpisodeView, arguments: &str) -> ToolOutput {
    let args: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    let id = args.get("span_ref").and_then(|v| v.as_str()).unwrap_or("");
    let n = args.get("n").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
    match view.zoom(id, n) {
        Ok(text) => ToolOutput::ok(text),
        Err(e) => ToolOutput::err(e),
    }
}

/// One `action_loop` finding, by detector and its first step.
fn finding_key(f: &Finding) -> String {
    format!(
        "{}:{}",
        f.detector,
        f.evidence.first().map_or("", |e| e.span.as_str())
    )
}

/// Args as a span keeps them: typed text as its length, credentials and
/// secret-shaped values redacted, the target hint dropped.
fn arg_line(name: &str, arguments: &str) -> String {
    let args: Value = serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
    if gate::is_desktop(name) {
        desk_args(name, &args)
    } else {
        harness::redact_args(arguments)
    }
}

/// What a step line and its span keep of a result: the text, never the
/// image, redacted like the held copy (keys and held secrets)
/// before it is cut, so a cut can't leave part of a key in the span. A
/// "no capture backend works" note is kept whole so the pause names every
/// backend's error.
fn result_text(out: &ToolOutput, held: &[String]) -> String {
    let cap = if out.text.contains(CAPTURE_FAILED_HEAD) {
        super::CAPTURE_NOTE_CAP
    } else {
        super::STEP_RESULT_CAP
    };
    let clean = nyx_core::redact_held_secrets(&nyx_core::redact_secrets(&out.text), held);
    let t: String = clean.chars().take(cap).collect();
    if out.failed && !t.starts_with("failed") {
        format!("failed: {t}")
    } else {
        t
    }
}

fn usage_of(t: &CallTokens) -> Usage {
    Usage {
        input_tokens: t.input,
        output_tokens: t.out,
        reasoning_tokens: t.reasoning,
        cost_in_usd_ticks: t.cost_ticks,
        cached_tokens: t.cached,
    }
}

fn emit(
    on_event: &mut dyn FnMut(LoopEvent),
    call: &FunctionCall,
    status: &str,
    detail: &str,
    image: Option<String>,
) {
    emit_app(on_event, call, status, detail, image, None);
}

fn emit_app(
    on_event: &mut dyn FnMut(LoopEvent),
    call: &FunctionCall,
    status: &str,
    detail: &str,
    image: Option<String>,
    app: Option<crate::mcp::McpAppView>,
) {
    let id = if call.call_id.is_empty() {
        format!("tool-{}", call.name)
    } else {
        call.call_id.clone()
    };
    crate::run::emit_panel(on_event, &id, call, status);
    if status == "completed" {
        if let Some(app) = app {
            on_event(LoopEvent::McpApp {
                id: id.clone(),
                app,
            });
        }
    }
    on_event(LoopEvent::Tool {
        id,
        name: call.name.clone(),
        status: status.into(),
        detail: crate::tools::fence::display_text(detail)
            .chars()
            .take(180)
            .collect(),
        image,
    });
}

/// Skill names loaded by allowed `skill` calls on this episode, first-seen.
fn used_skill_names(trail: &[Span]) -> Vec<String> {
    let mut names = Vec::new();
    for span in trail {
        if span.tool != "skill" {
            continue;
        }
        if span.decision != "allow" && span.decision != "approve" {
            continue;
        }
        if span.result.starts_with("failed") {
            continue;
        }
        let Some(name) = crate::skills::skill_name_from_args(&span.args_redacted) else {
            continue;
        };
        if !names.iter().any(|seen| seen == &name) {
            names.push(name);
        }
    }
    names
}
