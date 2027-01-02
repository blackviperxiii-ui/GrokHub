//! Agent loop. Turns stop when the model stops calling tools and the goal
//! checklist has nothing open ([`crate::drive`]), or at the caller's turn cap
//! (`max_turns` 0 means none).

mod background_checkpoint;
mod compact;
mod events;
mod finalize;
mod job_tools;
mod overlap;
mod prepare;
mod repeats;
mod stream;
mod strikes;
mod tool_exec;
mod visible_stream;
mod zero_tool_guard;

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use nyx_core::wire::Thought;

use crate::gate::{Gate, PermitWait};
use crate::tasks::TaskHub;
use crate::tools::DesktopOps;
use crate::{CancelToken, InputItem, ModelClient, Usage};

pub use background_checkpoint::{
    bind_background_checkpoint, BackgroundCheckpoint, BackgroundCheckpointGuard,
};
#[allow(unused_imports)]
pub(crate) use events::{emit_panel, emit_tool, emit_tool_with_app};
pub(crate) use finalize::citation_note;
pub use job_tools::{bind_job_tool_set, clear_job_tool_set, JobToolSetGuard};
pub(crate) use job_tools::{bind_narrower_tool_set, has_job_tool_set};
#[allow(unused_imports)]
pub(crate) use tool_exec::{push_output, push_refusal};

#[cfg(test)]
pub(crate) use crate::route::handoff::RESUME_NOTE;

#[cfg(test)]
use compact::{own_start, settle};
#[cfg(test)]
use events::user_message;
#[cfg(test)]
use job_tools::bound_job_tool_set;
pub(crate) use prepare::holds_outside_text;
#[cfg(test)]
use prepare::{hosted_for_step, scrub_turn_labels};
#[cfg(test)]
use repeats::escalate_on_stall;
#[cfg(test)]
use stream::{promote_written_calls, MAX_RESUMES};
#[cfg(test)]
use tool_exec::{action_line, is_image_tool, may_call_image_tool};

/// The refusal when the model tries to add an automation on a turn that
/// was only a greeting ("good morning", "hey"): a hello is not a job.
pub const GREETING_NO_AUTOMATION: &str =
    "Not added: the user only said hello, so no automation was made. \
Reply to the greeting. Offer an automation only when they ask for one.";
/// What a call that already ran [`repeats::REPEAT_LIMIT`] times gets back instead of running.
pub const REPEAT_REPLAN: &str = "not run: the same call already ran twice. Stop repeating it. \
Re-read the goal, say in one line what you tried, then pick a different approach \
(another tool, another route or a smaller sub-step) and go on.";

/// [`REPEAT_REPLAN`] for a repeat of tool `name`, ending in the one thing to do next.
pub(crate) fn repeat_refusal(name: &str) -> String {
    let next = match name {
        "run_terminal_command" => {
            "work from the output it already gave, errors included. Run it again only after you change a file it reads"
        }
        n if crate::tools::file_ops::is_file_change(n) => {
            "call read_file on that file to see what it holds now, then make a different edit or go on to the next step"
        }
        n if crate::gate::is_readonly(n) || crate::gate::is_web_lookup(n) => {
            "if it worked, use that result; if it failed, fix the path or arguments, or look somewhere else"
        }
        _ => "if it worked, use that result; if it failed, change the arguments or use another tool",
    };
    format!("{REPEAT_REPLAN} Next: {next}.")
}
/// Told to the user after two searches in one turn come back empty.
pub const SEARCH_EMPTY_STOP: &str =
    "I stopped searching. Two searches in this turn came back with nothing.";
/// What a later tool call gets once the picture the user asked for is done.
pub const REQUEST_DONE: &str = "not run: that request is already done.";
/// Order 0.095: image tools only run when this turn clearly asks for a picture.
pub const IMAGE_NOT_ASKED: &str =
    "not run: no picture was asked for. Call image_generate only when the user asks for an image or picture.";
/// Tool calls from a length-truncated model reply are failed unexecuted.
pub const TRUNCATED_TOOL: &str =
    "not run: your reply was cut off at the output limit; resend smaller steps";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    Cancelled,
    Halted,
    MaxTurns,
    Error(String),
    VerificationExhausted { command: String, attempts: u8 },
}

/// Why a run ended, finer than [`StopReason`]: the coarse stop (and its ACP
/// string) stays as it was, and consumers that must tell a real finish from
/// a stop the harness forced read this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndCause {
    /// The model gave its answer.
    Finished,
    /// A tool result finished the request (a picture or video that was asked for).
    RequestDone,
    /// The model asked the user one question and waits for the answer.
    AskedQuestion,
    /// The run reached its own turn cap.
    TurnCap,
    /// The stall guard saw no progress and stopped the run.
    Stalled,
    /// Stall recovery ran out of moves: the run is blocked.
    StallBlocked,
    /// The model kept repeating itself and the reply was cut.
    RepeatCut,
    /// Replies kept getting cut off at the output limit.
    CutOffStreak,
    /// Tool arguments kept coming out garbled.
    BadArguments,
    /// A text edit kept missing its search text.
    EditMissed,
    /// Too many denied steps tripped the breaker.
    DenialBreaker,
    /// A local model's tool calls stayed off schema after the repair.
    SchemaGaveUp,
    /// Two web searches in the turn came back empty.
    SearchGaveUp,
    /// A local worker repeated the same failing tool call twice.
    WorkerFailRepeat,
    /// A helper ran out of time.
    OutOfTime,
    Cancelled,
    Halted,
    Error,
    VerificationExhausted,
}

impl EndCause {
    /// The cause a stop has when no site named a finer one.
    pub fn from_stop(stop: &StopReason) -> Self {
        match stop {
            StopReason::EndTurn => Self::Finished,
            StopReason::Cancelled => Self::Cancelled,
            StopReason::Halted => Self::Halted,
            StopReason::MaxTurns => Self::TurnCap,
            StopReason::Error(_) => Self::Error,
            StopReason::VerificationExhausted { .. } => Self::VerificationExhausted,
        }
    }

    /// A genuine finish: the Stop hook fires, recall is credited and a
    /// helper reports Completed. Every other cause is a stop.
    pub fn is_finish(self) -> bool {
        matches!(
            self,
            Self::Finished | Self::RequestDone | Self::AskedQuestion
        )
    }

    /// A loop guard stopped the run early: it did not finish, run out of
    /// steps or time, or fail outright.
    pub fn cut_short(self) -> bool {
        matches!(
            self,
            Self::Stalled
                | Self::StallBlocked
                | Self::RepeatCut
                | Self::CutOffStreak
                | Self::BadArguments
                | Self::EditMissed
                | Self::DenialBreaker
                | Self::SchemaGaveUp
                | Self::SearchGaveUp
                | Self::WorkerFailRepeat
        )
    }

    /// The cause as a log and hook-matcher word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::RequestDone => "request_done",
            Self::AskedQuestion => "asked_question",
            Self::TurnCap => "turn_cap",
            Self::Stalled => "stalled",
            Self::StallBlocked => "stall_blocked",
            Self::RepeatCut => "repeat_cut",
            Self::CutOffStreak => "cut_off_streak",
            Self::BadArguments => "bad_arguments",
            Self::EditMissed => "edit_missed",
            Self::DenialBreaker => "denial_breaker",
            Self::SchemaGaveUp => "schema_gave_up",
            Self::SearchGaveUp => "search_gave_up",
            Self::WorkerFailRepeat => "same_tool_failed_twice",
            Self::OutOfTime => "out_of_time",
            Self::Cancelled => "cancelled",
            Self::Halted => "halted",
            Self::Error => "error",
            Self::VerificationExhausted => "verification_exhausted",
        }
    }

    /// Why a run that did not finish stopped, in words a parent or a log can show.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Finished | Self::RequestDone => "it finished",
            Self::AskedQuestion => "it stopped to ask a question",
            Self::TurnCap => "it reached its step limit",
            Self::Stalled => "it stalled with no progress",
            Self::StallBlocked => "it was blocked after stalling",
            Self::RepeatCut => "it kept repeating itself and was cut off",
            Self::CutOffStreak => "its replies kept getting cut off",
            Self::BadArguments => "its tool calls kept coming out garbled",
            Self::EditMissed => "its edit kept missing the text it searched for",
            Self::DenialBreaker => "too many of its steps were denied",
            Self::SchemaGaveUp => "its tool calls stayed malformed",
            Self::SearchGaveUp => "its searches came back empty",
            Self::WorkerFailRepeat => "the same tool call failed twice",
            Self::OutOfTime => "it ran out of time",
            Self::Cancelled => "it was cancelled",
            Self::Halted => "it was halted",
            Self::Error => "it hit an error",
            Self::VerificationExhausted => "its checks kept failing",
        }
    }
}

/// Cut-off replies in a row before the run stops instead of asking again.
pub const TRUNCATED_STREAK_LIMIT: u32 = 3;

/// Replies in a row whose tool-call arguments don't parse that the model gets
/// to try again before the run stops. Each one sees the parse error.
pub const BAD_ARGS_RETRIES: u32 = 2;
/// What each call of the reply that runs out of retries gets back.
pub const BAD_ARGS_TOOL: &str =
    "not run: three replies in a row sent tool arguments that were not a JSON object";
const BAD_ARGS_STOP: &str = "I stopped here: my tool calls kept coming out garbled. \
Say continue and I'll try again.";

const TRUNCATED_STOP: &str = "I stopped here: my last three replies were cut off at the output \
limit before they finished. Say continue and I'll go on in smaller steps.";

/// Shown when a busy model still couldn't answer after the turn's resumes.
pub const BUSY_GAVE_UP: &str = "The model is too busy to answer right now, so I stopped after several tries. Send it again in a minute, or pick another model.";

/// A turn that ended partway through an answer. The page shows it as a line
/// under the words that arrived, with a way to go on.
pub const INTERRUPTED: &str = "The response was interrupted.";

#[derive(Debug, Clone, PartialEq)]
pub enum LoopEvent {
    Text(String),
    Thought(Thought),
    Tool {
        id: String,
        name: String,
        status: String,
        detail: String,
        image: Option<String>,
    },
    /// Output a running shell command just wrote, for the open tool row `id`.
    /// The [`LoopEvent::Tool`] that ends the call carries the whole result.
    ToolOutput {
        id: String,
        chunk: crate::tools::term_text::LiveChunk,
    },
    Usage(Usage),
    /// Context meter for the usage event that follows.
    Meter {
        used: u64,
        limit: u64,
    },
    Compact {
        started: bool,
        usage: Usage,
        error: Option<String>,
        /// Set on the finish of a compaction xAI's server ran.
        server: Option<nyx_core::wire::CompactDetail>,
    },
    Permission {
        id: String,
        name: String,
        action: String,
        reason: String,
        /// A hard-class step: only a person at this computer may allow it.
        hard: bool,
    },
    Elicit(crate::mcp::ElicitView),
    /// A background command, monitor, or subagent row for the existing Tasks list.
    Task {
        id: String,
        title: String,
        done: bool,
    },
    /// Plan text for the existing plan card. `replace` is always true on the wire.
    Plan(String),
    /// Live todo list snapshot emitted whenever `todo_write` or workflow seeding runs.
    Todos {
        todos: Vec<crate::session_tools::TodoItem>,
        plan: nyx_core::wire::PlanMeta,
    },
    /// A findings card body ([`nyx_core::findings::Findings::to_body`]),
    /// shown after the reply.
    Findings(String),
    /// A panel `show_panel` drew, whole, for the chat to show. The tool row
    /// is clipped, so the spec travels on its own. `id` is the call's.
    Panel {
        id: String,
        spec: serde_json::Value,
    },
    /// An MCP App view to host in a sandboxed iframe. `id` is the tool call's.
    McpApp {
        id: String,
        app: crate::mcp::McpAppView,
    },
    /// The current attempt's text is dropped. The host cuts the reply back to
    /// its length before that attempt. Emitted before a repair continue whose
    /// attempt made no tool call.
    DraftDropped,
    /// Replace the visible reply for `step_id` with `text` (often `""` after a
    /// pre-tool leak). Does not drop prior attempts across tools.
    TextReplace {
        step_id: String,
        text: String,
    },
    /// The reply stopped partway. What was shown of it stays. `resuming`: the
    /// next free model goes on from there.
    Interrupted {
        resuming: bool,
    },
    /// Grounding check on the final reply: cites repo paths that failed verification.
    /// When `replaced_text` is `Some`, a heavy skill reply was replaced with that message.
    Unverified {
        paths: Vec<String>,
        replaced_text: Option<String>,
    },
    /// A rate-limit wait on this turn or helper. `helper` is the helper id,
    /// or `None` for the lead turn. The chat keeps one line and updates it.
    Retry {
        helper: Option<String>,
        attempt: u32,
        state: RetryPhase,
        /// How long the wait takes, when that is known.
        wait_ms: Option<u64>,
    },
}

/// Where a rate-limit retry stands. `Cleared` drops a line that is still
/// retrying: the model gave up, or the person stopped the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPhase {
    Retrying,
    Recovered,
    Cleared,
}

impl RetryPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Retrying => "retrying",
            Self::Recovered => "recovered",
            Self::Cleared => "cleared",
        }
    }
}

#[derive(Clone)]
pub struct SteerQueue {
    inner: Arc<Mutex<VecDeque<String>>>,
}

impl SteerQueue {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn push(&self, text: impl Into<String>) {
        let _ = self.try_push(text);
    }

    /// Enqueue a non-empty steering interjection. Returns `false` if `text` is
    /// blank. Every non-empty line stays queued; unread lines come back as
    /// Unsteered for the next turn.
    pub fn try_push(&self, text: impl Into<String>) -> bool {
        let text = text.into();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        queue.push_back(trimmed.to_string());
        true
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    pub fn drain(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }
}

impl Default for SteerQueue {
    fn default() -> Self {
        Self::new()
    }
}

pub trait HaltCheck {
    fn halted(&self) -> bool;

    /// Halted with everything else, not by this chat's own Stop.
    fn everywhere(&self) -> bool {
        self.halted()
    }
}

pub struct LoopIn<'a> {
    pub client: &'a dyn ModelClient,
    pub workspace: &'a Path,
    pub model: &'a str,
    pub effort: Option<&'a str>,
    pub system: &'a str,
    pub conversation_id: &'a str,
    pub max_turns: u32,
    /// Already counted this session. Events and the returned total include it.
    pub usage_base: Usage,
    pub cancel: &'a CancelToken,
    pub steer: &'a SteerQueue,
    pub halt: &'a dyn HaltCheck,
    pub gate: Gate,
    pub desktop: Option<&'a dyn DesktopOps>,
    pub permits: &'a dyn PermitWait,
    /// `None` keeps gate v0. The native engine passes the loaded policy.
    pub perms: Option<&'a crate::perm::Policy>,
    /// Model context window. `0` disables auto-compact.
    pub context_length: u64,
    /// Background commands and monitors for this session. `None` in tests that do not spawn.
    pub tasks: Option<Arc<TaskHub>>,
    /// 0 is the root run. A child of a child is 2 and cannot spawn.
    pub depth: u32,
    /// Set on a subagent so commands it starts die with it.
    pub agent_id: Option<&'a str>,
    /// Shared with worker threads. `None` refuses `spawn_subagent`.
    pub shared_client: Option<Arc<dyn ModelClient + Send + Sync>>,
    pub shared_permits: Option<Arc<dyn PermitWait + Send + Sync>>,
    pub shared_desktop: Option<Arc<dyn DesktopOps + Send + Sync>>,
    /// Who started this root run. Subagents inherit via [`crate::plan_run`].
    pub plan: crate::plan_run::PlanRunCtx,
}

pub struct LoopOut {
    pub stop: StopReason,
    /// Why the run ended; [`EndCause::from_stop`] of `stop` unless a site named a finer cause.
    pub cause: EndCause,
    pub usage: Usage,
    /// A summary replaced older history. The caller records a compaction marker.
    pub compacted: bool,
    /// After a compaction, what became of this turn's own items.
    pub turn: Option<TurnKept>,
    /// What the run's own calls did, for a helper's result.
    pub(crate) kept: Kept,
    /// Absolute history index of the next unsaved item after mid-turn
    /// session appends. `None` when this turn did not checkpoint (helpers).
    pub disk_at: Option<usize>,
    /// True when the run ended with `EndTurn` after a completion check failed
    /// (for example `drive_blocked`, `unread_line`, zero-tool blocked, or judge unmet).
    pub(crate) completion_failed: bool,
}

/// What a run's own calls did, kept past every way the run ends.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    /// Files `write` and `search_replace` changed, first changed first.
    pub(crate) modified_paths: Vec<String>,
    /// The changes no check has covered yet.
    pub(crate) fresh: crate::checkpoint::Fresh,
    /// The run's tool calls with how each ended, refused ones too.
    pub(crate) ran: Vec<crate::post_check::Ran>,
    /// A `preference` call stored the user's answer. Those calls stay out of `ran`.
    pub(crate) preference_saved: bool,
    /// The unchecked changes a helper was already sent back to check.
    pub(crate) noted: Vec<String>,
}

/// What compactions did to a turn's own items, which no earlier saved turn
/// holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnKept {
    /// Where the ones still in the history start.
    pub from: usize,
    /// Asks and replies of the turn that compactions folded away.
    pub folded: usize,
}

/// Zero-tool action guard state for one user turn (finalize + escalate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ZeroToolGuard {
    #[default]
    Initial,
    Retried,
    Escalating,
    ToolStarted,
    Clarified,
    ReportedBlocked,
}

/// Mutable per-turn state threaded across the loop stages inside [`run_turn`].
struct TurnState {
    /// Stable for this submitted ask, even when its wire messages are rebuilt.
    router_turn_id: Option<u64>,
    usage: Usage,
    /// The cause a stopping site named, read by [`finish`].
    end: Option<EndCause>,
    gate: Gate,
    ask_at: usize,
    /// Next history index not yet written by [`flush_turn_disk`].
    disk_at: Option<usize>,
    compacted_once: Option<TurnKept>,
    last_tools: Vec<serde_json::Value>,
    turns_since_compact: u32,
    overflow_compacted: bool,
    recalled: bool,
    nested_agents: crate::prompt::NestedAgents,
    repeats: repeats::Repeats,
    empty_searches: u32,
    image_produced_in_turn: bool,
    shell_image_cmds: HashSet<String>,
    breaker: crate::denials::Breaker,
    stop_hook_active: bool,
    truncated_streak: u32,
    bad_args_streak: u32,
    text_edit_retries: u32,
    schema_repairs: u32,
    stall: crate::stall::Stall,
    stall_tracker: crate::stall::StallTracker,
    step_model: Option<String>,
    /// This step's reply came from this computer's model.
    step_on_device: bool,
    /// It ran on a free cloud model the router picked.
    step_on_free: bool,
    /// A free model stopped partway through an answer in this turn.
    free_cut: bool,
    strikes: strikes::Strikes,
    nonstop_guard: Option<crate::code_panel::NonstopGuard>,
    edited_files_in_turn: HashSet<String>,
    pushback: bool,
    drive: Option<crate::drive::Drive>,
    evidence: usize,
    after_empty: bool,
    credit_noted: bool,
    unbacked_noted: bool,
    announced_noted: bool,
    unread_noted: bool,
    /// A Code reply citing a file or line the run can't back went back once.
    citation_noted: bool,
    /// A capability-refusal reply was sent back once with the tool index.
    capability_refus_noted: bool,
    /// An online model's refusal ran again on this computer's model (or had
    /// no local model to go to); a task does this once.
    refusal_retried: bool,
    /// The history's length before this step's reply went into it.
    step_start: usize,
    announced_repair: bool,
    require_tool_next: bool,
    /// A chat-only turn whose model reached for a tool: the step ran again
    /// with tools on, and so does every step after it.
    tools_forced: bool,
    /// Optional hybrid preprocessing is attempted once per submitted turn.
    hybrid_considered: bool,
    handback_noted: bool,
    mcp_miss_noted: bool,
    last_step_failed: bool,
    missed_mcp_server: Option<String>,
    pushed_unchecked: Vec<String>,
    post_mark: Option<(usize, Option<crate::post_check::Ran>)>,
    post_notes: usize,
    cited: Vec<String>,
    close_continued: bool,
    close_steps: Vec<String>,
    close_surfaced: bool,
    /// Grading rounds the independent judge ran ([`crate::judge`]).
    judge_rounds: u32,
    /// The judge is satisfied, gave up, could not run, or does not apply.
    judge_done: bool,
    written_handled: bool,
    edit_verify: crate::edit_verify::EditVerifyState,
    lsp_diagnostics_seen: std::collections::HashMap<String, std::collections::HashSet<String>>,
    verify_escalated: bool,
    verify_exhausted_noted: bool,
    read_ledger: crate::grounding::ReadLedger,
    heavy_skill_active: bool,
    brief: Option<crate::brain::Brief>,
    checkpoint_at: usize,
    checkpoint_due: Vec<String>,
    progress: Option<crate::checkpoint::Progress>,
    step_ended: Option<std::time::Instant>,
    turns: u32,
    resumes: u32,
    hook_noted: Option<(usize, String, usize)>,
    turn_budget: crate::turn_budget::TurnBudget,
    guard_key: String,
    /// The prompt's size right after the last trim that changed it; `None`
    /// before one. The next trim waits for a quarter of the window on top.
    last_trim_tokens: Option<u64>,
    prompt_mark: Option<(u64, usize)>,
    native_search_failed: bool,
    /// Rate-limit retries noted on this turn, so the next wait updates the
    /// same chat line.
    retry_attempt: u32,
    /// A retry line is showing and has not recovered or been cleared.
    retry_open: bool,
    /// Partial reply already shown on a prior attempt of this step. The next
    /// stream reconciles against it instead of appending a second copy.
    resume_prefix: Option<String>,
    /// Last clean answer this turn put on screen (including pre-tool narration
    /// that history may omit after leak scrub). Later steps RepeatPrior against
    /// this when history has no assistant row yet.
    overlap_prior: Option<String>,
    /// When true, collapse must keep deliberate repeats the user asked for.
    keep_repeat: bool,
    zero_tool_guard: ZeroToolGuard,
    /// This turn was classified as a tool-backed action ask.
    zero_tool_action: bool,
    /// Models already tried on this turn's zero-tool escalate ladder.
    tried_escalate_models: Vec<String>,
    /// Mid-turn project folder bind from [`crate::tools::project_folder`].
    /// Preview, prompt, checkpoints, tools, and verification use this when set.
    workspace_live: Option<std::path::PathBuf>,
    /// Local-only planner/executor coding task token logger (flushed on drop).
    coding_tokens: CodingTokenSink,
    /// One quiet reply-recovery status line already went out this turn.
    visible_reply_recovery: bool,
    /// Set by empty-reply finalization when a completion check failed on an `EndTurn` exit.
    pub(super) completion_failed: bool,
    /// One retry already ran because every tool call this turn failed without admitting it.
    all_failed_retried: bool,
    /// One retry already ran because the reply paraphrased system/environment notes.
    paraphrase_retried: bool,
    /// One retry already ran because the reply claimed a memory write with none this turn.
    memory_claim_retried: bool,
}

impl TurnState {
    /// Effective workspace for this turn: mid-turn bind, else the LoopIn path.
    pub(crate) fn workspace<'a>(&'a self, fallback: &'a Path) -> &'a Path {
        self.workspace_live.as_deref().unwrap_or(fallback)
    }

    fn new(
        input: &LoopIn<'_>,
        user_text: &str,
        chat_only_turn: bool,
        style: Option<nyx_core::talk::TalkStyle>,
        recalled: bool,
        ask_at: usize,
    ) -> Self {
        let code_panel_cfg = crate::code_panel::session_settings(input.conversation_id);
        let code_panel_nonstop = code_panel_cfg
            .as_ref()
            .is_some_and(|(_, _, s)| s.local_only_nonstop);
        let nonstop_guard = code_panel_cfg
            .as_ref()
            .filter(|(_, _, s)| s.local_only_nonstop)
            .map(|_| crate::code_panel::NonstopGuard::new(nyx_core::now_ms()));
        let pushback = input.depth == 0 && crate::drive::is_pushback(user_text);
        let topic_switch = crate::checkpoint::topic_switch(input.conversation_id);
        // A topic switch must not revive the previous task's checklist.
        let drive =
            (input.depth == 0 && !input.conversation_id.is_empty() && !topic_switch).then(|| {
                let todos = crate::session_tools::todos_for(input.conversation_id);
                if code_panel_nonstop || pushback || crate::brain::is_go_on(user_text) {
                    crate::drive::Drive::resumed(&todos)
                } else {
                    crate::drive::Drive::new(&todos)
                }
            });
        let mut brief = drive
            .as_ref()
            .and_then(|_| crate::checkpoint::turn_brief(input.conversation_id));
        if pushback {
            let mut updated = brief.unwrap_or_else(|| crate::brain::Brief {
                intent: crate::brain::Intent::Task,
                care: crate::brain::Care::Careful,
                domain: "general".into(),
                by: "rules".into(),
                confidence: 100,
                ..Default::default()
            });
            updated.intent = crate::brain::Intent::Task;
            brief = Some(updated);
        }
        let progress = drive
            .as_ref()
            .filter(|_| style.is_some_and(nyx_core::talk::TalkStyle::progress_notes))
            .map(|_| {
                crate::checkpoint::Progress::new(&crate::session_tools::todos_for(
                    input.conversation_id,
                ))
            });
        let turn_budget = crate::turn_budget::TurnBudget::new(
            (input.depth == 0)
                .then(|| crate::turn_budget::for_ask(&crate::perm::config_dir(), user_text))
                .flatten(),
        );
        Self {
            router_turn_id: (input.depth == 0).then(crate::route::live::new_user_turn_id),
            usage: input.usage_base.clone(),
            end: None,
            gate: input.gate,
            ask_at,
            disk_at: None,
            compacted_once: None,
            last_tools: Vec::new(),
            turns_since_compact: 0,
            overflow_compacted: false,
            recalled,
            nested_agents: crate::prompt::NestedAgents::new(input.workspace),
            repeats: repeats::Repeats::default(),
            empty_searches: 0,
            image_produced_in_turn: false,
            shell_image_cmds: HashSet::new(),
            breaker: crate::denials::Breaker::default(),
            stop_hook_active: false,
            truncated_streak: 0,
            bad_args_streak: 0,
            text_edit_retries: 0,
            schema_repairs: 0,
            stall: crate::stall::Stall::default(),
            stall_tracker: crate::stall::StallTracker::default(),
            step_model: None,
            step_on_device: false,
            step_on_free: false,
            free_cut: false,
            strikes: strikes::Strikes::default(),
            nonstop_guard,
            edited_files_in_turn: HashSet::new(),
            pushback,
            drive,
            evidence: 0,
            after_empty: input.depth == 0
                && crate::voice_session::after_empty(input.conversation_id),
            credit_noted: false,
            unbacked_noted: false,
            announced_noted: false,
            unread_noted: false,
            citation_noted: false,
            capability_refus_noted: false,
            refusal_retried: false,
            step_start: 0,
            announced_repair: false,
            require_tool_next: false,
            tools_forced: false,
            hybrid_considered: false,
            handback_noted: false,
            mcp_miss_noted: false,
            last_step_failed: false,
            missed_mcp_server: None,
            pushed_unchecked: Vec::new(),
            post_mark: None,
            post_notes: 0,
            cited: Vec::new(),
            close_continued: false,
            close_steps: Vec::new(),
            close_surfaced: false,
            judge_rounds: 0,
            judge_done: false,
            written_handled: false,
            edit_verify: crate::edit_verify::EditVerifyState::default(),
            lsp_diagnostics_seen: std::collections::HashMap::new(),
            verify_escalated: false,
            verify_exhausted_noted: false,
            read_ledger: {
                let mut ledger = crate::grounding::ReadLedger::default();
                ledger.note_mentioned_paths(user_text);
                ledger
            },
            heavy_skill_active: !chat_only_turn
                && crate::skills::heavy_skill_in_prompt(input.workspace, user_text).is_some(),
            brief,
            checkpoint_at: 0,
            checkpoint_due: Vec::new(),
            progress,
            step_ended: None,
            turns: 0,
            resumes: 0,
            hook_noted: None,
            turn_budget,
            guard_key: crate::prefix_guard::run_key(
                input.conversation_id,
                input.depth,
                input.agent_id,
            ),
            last_trim_tokens: None,
            prompt_mark: None,
            native_search_failed: false,
            retry_attempt: 0,
            retry_open: false,
            resume_prefix: None,
            overlap_prior: None,
            keep_repeat: nyx_core::user_asked_to_repeat(user_text),
            zero_tool_guard: ZeroToolGuard::default(),
            zero_tool_action: false,
            tried_escalate_models: Vec::new(),
            workspace_live: None,
            coding_tokens: CodingTokenSink {
                tracker: crate::route::coding_tokens::CodingTaskTracker::new(
                    input.conversation_id,
                    format!("{}-d{}", input.conversation_id, input.depth),
                ),
            },
            visible_reply_recovery: false,
            completion_failed: false,
            all_failed_retried: false,
            paraphrase_retried: false,
            memory_claim_retried: false,
        }
    }
}

struct CodingTokenSink {
    tracker: crate::route::coding_tokens::CodingTaskTracker,
}

impl Drop for CodingTokenSink {
    fn drop(&mut self) {
        if (cfg!(test) && !crate::perm::config_pinned()) || !self.tracker.has_activity() {
            return;
        }
        let log = std::mem::take(&mut self.tracker).into_log(nyx_core::now_ms());
        let _ = crate::route::coding_tokens::append(&crate::perm::app_config_dir(), &log);
    }
}

impl TurnState {
    /// Name why the run stops here and hand back its coarse `stop`.
    fn end(&mut self, cause: EndCause, stop: StopReason) -> StopReason {
        self.end = Some(cause);
        stop
    }
}

fn finish(
    input: &LoopIn<'_>,
    stop: StopReason,
    cause: Option<EndCause>,
    usage: Usage,
    compacted: Option<TurnKept>,
    disk_at: Option<usize>,
    fire: bool,
    completion_failed: bool,
) -> LoopOut {
    let cause = cause.unwrap_or_else(|| EndCause::from_stop(&stop));
    if fire {
        let event = match cause {
            c if c.is_finish() => "Stop",
            EndCause::Error | EndCause::VerificationExhausted => "StopFailure",
            _ => "StopCancelled",
        };
        let _ = crate::hooks::on_run_end(
            input.conversation_id,
            input.workspace,
            event,
            cause.as_str(),
        );
    }
    // Append-only playbook outcome (unknown when unresolved; never invent success).
    if !input.conversation_id.is_empty() && nyx_core::learn::events::started() {
        use nyx_core::learn::playbook_log::PlaybookRunOutcome;
        let outcome = match &stop {
            StopReason::Cancelled | StopReason::Halted => PlaybookRunOutcome::Canceled,
            StopReason::EndTurn if cause.is_finish() => PlaybookRunOutcome::Unknown,
            StopReason::Error(_) | StopReason::VerificationExhausted { .. } => {
                PlaybookRunOutcome::Abandoned
            }
            StopReason::MaxTurns => PlaybookRunOutcome::Unknown,
            _ => PlaybookRunOutcome::Unknown,
        };
        nyx_core::learn::playbook_log::log_outcome_for_session(
            input.conversation_id,
            outcome,
            nyx_core::now_ms(),
        );
    }
    if !cause.is_finish() {
        record_run_end(input.conversation_id, &stop, cause);
    }
    // Plan finalization and registry cleanup happen in the engine after the
    // loop returns so a single transition event can be emitted before Done.
    LoopOut {
        stop,
        cause,
        usage,
        compacted: compacted.is_some(),
        turn: compacted,
        kept: Kept::default(),
        disk_at,
        completion_failed,
    }
}

/// Finalize the current run's plan and emit one transition before Done.
pub fn finalize_plan_event(
    conversation_id: &str,
    stop: &StopReason,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if conversation_id.is_empty() {
        return;
    }
    let stop_name = match stop {
        StopReason::EndTurn => "end_turn",
        StopReason::Cancelled => "cancelled",
        StopReason::Halted => "halted",
        StopReason::MaxTurns => "max_turns",
        StopReason::Error(_) => "error",
        StopReason::VerificationExhausted { .. } => "failed",
    };
    if let Some(plan) = crate::session_tools::finalize_plan_for_stop(conversation_id, stop_name) {
        on_event(LoopEvent::Todos {
            todos: plan.todos,
            plan: plan.meta,
        });
    }
    crate::plan_run::end_run(conversation_id);
}

/// A turn's thoughts as they streamed, and the history index the turn's
/// items start at.
struct TurnThoughts<'a> {
    marks: &'a std::cell::RefCell<crate::session::ThoughtMarks>,
    from: usize,
}

/// Append history since the last mid-turn save, with the thoughts that
/// streamed among it. `open` writes the in-progress marker (ask start only).
fn flush_turn_disk(
    input: &LoopIn<'_>,
    history: &[InputItem],
    state: &mut TurnState,
    thoughts: &TurnThoughts<'_>,
    open: bool,
) {
    let Some(at) = state.disk_at else {
        return;
    };
    if history.len() <= at && !open {
        return;
    }
    let slice = &history[at.min(history.len())..];
    let items = if open {
        crate::session::with_typed_ask(input.conversation_id, slice)
    } else {
        slice.to_vec()
    };
    let turn = &history[thoughts.from.min(history.len())..];
    let saved = crate::session::thoughts_between(
        turn,
        at.saturating_sub(thoughts.from),
        &thoughts.marks.borrow().thoughts,
    );
    let cwd = state.workspace(input.workspace).display().to_string();
    let _ = crate::session::append_turn_progress(
        input.conversation_id,
        &cwd,
        input.model,
        &items,
        &saved,
        open,
    );
    state.disk_at = Some(history.len());
}

/// Trail span for a run the harness or the user stopped before it finished
/// (`run_end`): the run log line and the turn's trail name the cause from it.
fn record_run_end(conversation_id: &str, stop: &StopReason, cause: EndCause) {
    if conversation_id.is_empty() {
        return;
    }
    let coarse = crate::route::skill_metrics::stop_reason_label(stop);
    let args = serde_json::json!({"cause": cause.as_str(), "stop": coarse}).to_string();
    let mut span = crate::harness::Span::deny(
        conversation_id,
        crate::harness::RUN_END_TOOL,
        &args,
        cause.as_str(),
        "soft",
    )
    .in_turn(conversation_id, 0);
    span.decision = "end".into();
    span.claim = cause.reason().into();
    let _ = crate::harness::append_span(&crate::perm::config_dir(), &span);
}

pub fn run_loop(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    image: Option<&str>,
    on_event: &mut dyn FnMut(LoopEvent),
) -> LoopOut {
    run_loop_pictures(input, history, user_text, image.as_slice(), on_event)
}

/// [`run_loop`] for a user turn that carries every picture in `images`, each
/// one its own image part on the user message.
pub fn run_loop_pictures(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    images: &[&str],
    on_event: &mut dyn FnMut(LoopEvent),
) -> LoopOut {
    let kept = Kept {
        fresh: crate::checkpoint::Fresh::for_conversation(input.conversation_id),
        ..Kept::default()
    };
    run_loop_from(input, history, user_text, images, kept, on_event)
}

/// [`run_loop`], going on from `kept`, what an earlier run of the same
/// conversation did: this run's calls check that record's changes or add to it.
pub(crate) fn run_loop_from(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    images: &[&str],
    mut kept: Kept,
    on_event: &mut dyn FnMut(LoopEvent),
) -> LoopOut {
    let _memory_turn = crate::temporal_memory::TurnScope::begin(input.conversation_id, user_text);
    // Bind plan provenance for root runs (tests and engines that skip NativeEngine).
    // Subagents inherit via plan_run::inherit_for_child before they enter.
    if input.depth == 0 && !input.conversation_id.is_empty() {
        let mut plan = input.plan.clone();
        plan.ensure_run_id();
        crate::plan_run::begin_run(input.conversation_id, plan);
        let continuation = crate::brain::is_go_on(user_text);
        let _ = crate::session_tools::prepare_user_turn(input.conversation_id, continuation);
    }
    // Every way out of a turn (Stop, Halt, a denied step, an error) can leave
    // calls of the last batch unanswered. Pair them on the way in, for chats
    // saved like that, and on the way out, so no provider ever sees a call
    // without its output.
    crate::client::pair_orphan_calls(history);
    // The turn's thoughts as they stream, so each mid-turn save writes the
    // thoughts that streamed among its items, in their live order.
    let marks = std::cell::RefCell::new(crate::session::ThoughtMarks::default());
    let thoughts = TurnThoughts {
        marks: &marks,
        from: history.len(),
    };
    let on_event = &mut |ev: LoopEvent| {
        marks.borrow_mut().note(&ev);
        on_event(ev);
    };
    for line in crate::mcp::take_orphans(input.conversation_id) {
        on_event(LoopEvent::Tool {
            id: "mcp-task".into(),
            name: "mcp".into(),
            status: "failed".into(),
            detail: line,
            image: None,
        });
    }
    // Failover PR 7: a new run starts with a clean hand-off chain.
    crate::route::handoff::begin(input.conversation_id);
    let _stall_route = (!input.conversation_id.is_empty())
        .then(|| crate::route::escalate::TurnScope::begin(input.conversation_id));
    // Deleting a message from the chat waits until this reply is done.
    let _replying =
        (input.depth == 0).then(|| crate::session::mark_replying(input.conversation_id));
    let mut skill_track = prepare::SkillTurnTracker::default();
    let turn_id = (input.depth == 0 && !input.conversation_id.is_empty())
        .then(crate::route::live::new_user_turn_id);
    if let Some(id) = turn_id {
        crate::route::cost_aware::begin_turn(input.conversation_id, id);
    }
    let mut out = run_turn(
        input,
        history,
        user_text,
        images,
        &mut kept,
        &mut skill_track,
        &thoughts,
        turn_id,
        on_event,
    );
    if let Some(id) = turn_id {
        let succeeded = out.cause.is_finish() && !out.completion_failed;
        crate::route::cost_aware::finalize_turn(input.conversation_id, id, succeeded);
        crate::route::telemetry::finalize_turn(
            &crate::perm::app_config_dir(),
            input.conversation_id,
            id,
            succeeded,
        );
    }
    skill_track.flush(&crate::perm::config_dir(), &out);
    if credits_recall(
        input.depth,
        out.cause,
        crate::scratch::is_scratch(input.conversation_id),
    ) {
        crate::memory::note_recall_used(history);
    }
    out.kept = kept;
    // Post-turn lesson staging is off the live reply path: spawn after the
    // turn's kept record is ready so the caller returns immediately.
    if input.depth == 0
        && out.cause.is_finish()
        && !crate::scratch::is_scratch(input.conversation_id)
    {
        stage_post_turn_in_background(input.conversation_id, &out);
    }
    crate::client::pair_orphan_calls(history);
    if input.depth == 0 {
        crate::compact::clear_run_context(input.conversation_id);
    }
    out
}

/// Count failed tool calls that were later followed by a success in the same turn.
fn recovered_errors(ran: &[crate::post_check::Ran]) -> usize {
    let mut recovered = 0usize;
    for (i, step) in ran.iter().enumerate() {
        if step.ok {
            continue;
        }
        if ran[i + 1..].iter().any(|later| later.ok) {
            recovered = recovered.saturating_add(1);
        }
    }
    recovered
}

/// Build a short reversible lesson from the turn's tool record (no LLM).
fn lesson_from_ran(conversation_id: &str, ran: &[crate::post_check::Ran]) -> (String, String) {
    let names: Vec<&str> = ran.iter().map(|r| r.name.as_str()).collect();
    let mut unique: Vec<&str> = Vec::new();
    for name in &names {
        if !unique.contains(name) {
            unique.push(name);
        }
    }
    let sequence = unique.join(" → ");
    let digest = crate::harness::content_hash(conversation_id.as_bytes());
    let lesson_name = format!("post-turn-{}", &digest[..12]);
    let lesson_markdown = format!(
        "For similar multi-tool work in this chat, prefer this successful tool order: {sequence}."
    );
    (lesson_name, lesson_markdown)
}

fn stage_post_turn_in_background(conversation_id: &str, out: &LoopOut) {
    let tool_steps = out.kept.ran.len();
    let recovered = recovered_errors(&out.kept.ran);
    if tool_steps < crate::harness::post_turn::POST_TURN_MIN_STEPS && recovered == 0 {
        return;
    }
    if out.kept.ran.is_empty() {
        return;
    }
    let (lesson_name, lesson_markdown) = lesson_from_ran(conversation_id, &out.kept.ran);
    let input = crate::harness::post_turn::TurnReviewInput {
        conversation_id: conversation_id.to_string(),
        lesson_name,
        tool_steps,
        recovered_errors: recovered,
        warm_prefix_tokens: out.usage.cached_tokens,
        lesson_markdown,
        reason: String::new(),
    };
    let config_dir = crate::perm::config_dir();
    let _ = std::thread::Builder::new()
        .name("post-turn-lesson".into())
        .spawn(move || {
            let _ = crate::harness::post_turn::stage_post_turn_lesson(&config_dir, &input);
        });
}

/// Recalled notes count as used only when a root run in a real chat
/// finished: a run a guard stopped early proves nothing about them.
fn credits_recall(depth: u32, cause: EndCause, scratch: bool) -> bool {
    depth == 0 && cause.is_finish() && !scratch
}

fn run_turn(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    images: &[&str],
    kept: &mut Kept,
    skill_track: &mut prepare::SkillTurnTracker,
    thoughts: &TurnThoughts<'_>,
    turn_id: Option<u64>,
    on_event: &mut dyn FnMut(LoopEvent),
) -> LoopOut {
    let (mut state, _trace, _recall) =
        match prepare::prepare_turn_context(input, history, user_text, images, on_event) {
            Ok(ctx) => ctx,
            Err(stop) => {
                return finish(
                    input,
                    stop,
                    None,
                    input.usage_base.clone(),
                    None,
                    None,
                    true,
                    false,
                )
            }
        };
    if let Some(id) = turn_id {
        state.router_turn_id = Some(id);
    }
    // Plain root chats checkpoint the ask (and later each tool batch) so a
    // crash keeps the work. Helpers stay end-of-turn only.
    if input.depth == 0 && !input.conversation_id.is_empty() {
        crate::session_tools::begin_run_evidence(input.conversation_id);
        state.disk_at = Some(state.ask_at);
        flush_turn_disk(input, history, &mut state, thoughts, true);
    }
    let ask_at = state.ask_at;
    loop {
        if input.max_turns != 0 && state.turns >= input.max_turns {
            return finish(
                input,
                StopReason::MaxTurns,
                Some(EndCause::TurnCap),
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        state.turns = state.turns.saturating_add(1);
        skill_track.turns = state.turns;
        let turn_top = crate::timing::lap("loop:pre_request");
        if input.cancel.is_cancelled() {
            return finish(
                input,
                StopReason::Cancelled,
                None,
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        if events::stop_for_halt(input) {
            return finish(
                input,
                StopReason::Halted,
                None,
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        events::inject_notices(input, history);
        if let Some(tasks) = &input.tasks {
            let extra = tasks.take_usage();
            if events::usage_pending(&extra) {
                state.usage.add(&extra);
                events::emit_usage(on_event, &state.usage, history, input.context_length);
            }
        }
        let config_dir = crate::perm::config_dir();
        let before_compact = state.compacted_once;
        if let Some(stop) = compact::maybe_compact_before_step(
            input,
            history,
            &config_dir,
            ask_at,
            &kept.modified_paths,
            &mut state,
            on_event,
        ) {
            return finish(
                input,
                stop,
                state.end,
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        // Compaction rewrote history. Prior mid-turn lines stay on disk until
        // the final compacted save; new batches append from here.
        if state.disk_at.is_some() && state.compacted_once != before_compact {
            state.disk_at = Some(history.len());
        }
        let prepared = match prepare::build_step_request(input, history, user_text, &mut state) {
            Ok(prepared) => prepared,
            Err(stop) => {
                return finish(
                    input,
                    stop,
                    state.end,
                    state.usage,
                    state.compacted_once,
                    state.disk_at,
                    true,
                    state.completion_failed,
                )
            }
        };
        drop(turn_top);
        if let Some(t) = state.step_ended {
            crate::timing::record("loop:step_gap", t.elapsed());
        }
        let (turn, mut last_assistant, turn_request) = match stream::stream_and_decode_step(
            input,
            history,
            user_text,
            ask_at,
            &kept.modified_paths,
            prepared,
            &mut state,
            on_event,
        ) {
            stream::StepOutcome::Ready {
                turn,
                last_assistant,
                turn_request,
            } => (*turn, last_assistant, turn_request),
            stream::StepOutcome::RetryStep => continue,
            stream::StepOutcome::Stop(stop) => {
                return finish(
                    input,
                    stop,
                    state.end,
                    state.usage,
                    state.compacted_once,
                    state.disk_at,
                    true,
                    state.completion_failed,
                );
            }
        };
        // Save before any tool runs, whichever transport answered.
        if let Err(error) = background_checkpoint::step(input, &turn.text, &turn.calls) {
            return finish(
                input,
                StopReason::Error(error),
                state.end,
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        if turn.calls.is_empty() {
            match finalize::handle_empty_reply(
                input,
                history,
                user_text,
                &mut last_assistant,
                kept,
                &mut state,
                on_event,
            ) {
                finalize::EmptyReplyOutcome::ContinueStep => continue,
                finalize::EmptyReplyOutcome::Finish(stop, fire) => {
                    return finish(
                        input,
                        stop,
                        state.end,
                        state.usage,
                        state.compacted_once,
                        state.disk_at,
                        fire,
                        state.completion_failed,
                    );
                }
            }
        }
        if input.depth == 0
            && !state.tools_forced
            && prepare::turn_is_chat_only(input.conversation_id, user_text)
        {
            // The turn was read as small talk and offered no tools, yet the
            // model asked for one. The read was wrong: drop those calls and
            // run the step again with the tools on.
            events::drop_failed_draft(history, on_event, &last_assistant, &mut state.overlap_prior);
            state.tools_forced = true;
            state.turns = state.turns.saturating_sub(1);
            continue;
        }
        visible_stream::scrub_pretool_assistant(
            input.conversation_id,
            state.turns,
            &state.last_tools,
            nyx_core::user_requested_writing(user_text),
            &mut last_assistant,
            history,
        );
        let (calls_len, denied_in_reply, batch_schema_repair, batch_schema_plain, step_ran_start) =
            match tool_exec::execute_tool_batch(
                input,
                history,
                user_text,
                &turn.calls,
                &turn_request,
                &config_dir,
                kept,
                skill_track,
                &mut state,
                on_event,
            ) {
                tool_exec::BatchStepResult::Done {
                    calls_len,
                    denied_in_reply,
                    batch_schema_repair,
                    batch_schema_plain,
                    step_ran_start,
                } => (
                    calls_len,
                    denied_in_reply,
                    batch_schema_repair,
                    batch_schema_plain,
                    step_ran_start,
                ),
                tool_exec::BatchStepResult::Stop(stop) => {
                    flush_turn_disk(input, history, &mut state, thoughts, false);
                    return finish(
                        input,
                        stop,
                        state.end,
                        state.usage,
                        state.compacted_once,
                        state.disk_at,
                        true,
                        state.completion_failed,
                    );
                }
            };
        if let Err(error) = background_checkpoint::check(input) {
            flush_turn_disk(input, history, &mut state, thoughts, false);
            return finish(
                input,
                StopReason::Error(error),
                state.end,
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        if !input.conversation_id.is_empty() {
            // `todo_write` emits validated `LoopEvent::Todos { todos, plan }` only when plan content changes.
        }
        finalize::attach_post_edit_lsp_diagnostics(
            input,
            history,
            &kept.ran[step_ran_start.min(kept.ran.len())..],
            &mut state,
        );
        if let Some(stop) = repeats::after_tool_batch(
            input,
            history,
            calls_len,
            denied_in_reply,
            batch_schema_repair,
            batch_schema_plain,
            step_ran_start,
            kept,
            &mut state,
            on_event,
        ) {
            flush_turn_disk(input, history, &mut state, thoughts, false);
            return finish(
                input,
                stop,
                state.end,
                state.usage,
                state.compacted_once,
                state.disk_at,
                true,
                state.completion_failed,
            );
        }
        // Safe point: the batch's calls, results, and any cabin notes are in
        // history. One append + sync; never per-token.
        flush_turn_disk(input, history, &mut state, thoughts, false);
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_error_span_tests;
