//! A chat turn on the user's own Claude plan: each turn starts the official
//! `claude` CLI in the chat's folder, sends the message on stdin, and shows
//! its stream as the chat's events. The app never sees a Claude credential;
//! Claude Code signs itself in. See `docs/design/claude-plan/README.md`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use nyx_core::wire::{AcpEvent, GrokUsage};
use serde_json::{json, Value};

use super::ask::{self, Control, ToolAsk};
use super::stream::{Headroom, Outcome, Stream};
use crate::client::{CancelToken, ContentPart, InputItem, Usage};
use crate::events::Engine;
use crate::gate::{Decision, Gate, PermAnswer, PermMode, PermitWait, Waited};
use crate::harness::{self, provenance, GateOutcome, Step};
use crate::perm::Policy;
use crate::run::SteerQueue;
use nyx_core::wire::PermissionAsk;

/// The tools a chat on the plan has when nobody can be asked. Claude Code's
/// own rules still decide each call: reading inside the chat's folder needs
/// no approval, and reading outside it would, so it's refused.
pub const READ_ONLY_TOOLS: [&str; 3] = ["Read", "Grep", "Glob"];
/// The tools a chat on the plan has when this app answers for it. A call
/// Claude Code's rules don't allow by themselves (a command that changes
/// something, an edit, a read outside the folder) comes here first.
pub const ASKING_TOOLS: [&str; 6] = ["Read", "Grep", "Glob", "Bash", "Edit", "Write"];

/// Who answers for the chat's tool calls: the app's own gate when `permits`
/// shows no card, else answers by card id. The desktop Halt stops a call as
/// Stop does.
pub struct Approvals {
    pub permits: Arc<dyn PermitWait + Send + Sync>,
    pub halted: Arc<AtomicBool>,
}

/// How much of the end of Claude Code's stderr is kept for an error line.
const STDERR_TAIL: usize = 4_096;
/// Maximum bytes kept for a single streamed JSON line from Claude Code stdout.
const MAX_STREAM_LINE_BYTES: usize = 8 * 1024 * 1024;
/// How often a running turn looks at Stop.
const STOP_POLL: Duration = Duration::from_millis(100);
/// Why a Claude plan turn doesn't start while Offline only is on: Claude
/// Code is its own process and sends the message to Anthropic's servers.
pub const OFFLINE_PLAN: &str = "Offline only is on, and a Claude plan chat sends each message to Anthropic's servers, so this message wasn't sent. Turn off Offline only in Settings → Privacy & data, or say \"stop using Claude\" to answer on this computer.";

pub struct ClaudePlanEngine {
    cli: PathBuf,
    workspace: PathBuf,
    /// This chat's Claude Code session: named on the first turn, resumed after.
    session: String,
    /// A turn has started the session, so the next one resumes it.
    started: bool,
    cancel: CancelToken,
    /// Words sent while a turn runs. Claude Code can't take them mid-turn, so
    /// they go back to the chat at the turn's end, each its own message.
    steer: SteerQueue,
    /// The chat whose history file each turn is saved to, as native turns
    /// are; `None` saves nothing.
    chat: Option<String>,
    /// The plan's newest limit reading and when it came (Unix seconds),
    /// until the host takes it.
    headroom: Option<(Headroom, u64)>,
    /// Set: a tool call that needs approval asks on a card. Unset: only the
    /// read-only tools exist, and a call that would ask is refused.
    approvals: Option<Approvals>,
    /// What the user picked "Always allow" for in this chat (Claude Code's
    /// own suggestions: allow rules, accepting edits, another folder),
    /// passed to each later turn.
    always: Vec<Value>,
    /// This turn only plans or answers: it gets the read tools and none of
    /// the "Always allow" grants, as a native turn in that mode does.
    read_only: bool,
    /// This `claude` can be asked to print its thinking.
    shows_thinking: bool,
    /// The user's deny rules, read for each turn.
    deny: Policy,
    /// The pinned goal the next turn carries; empty for none.
    goal: String,
    /// This session was told a goal, so it hears when that is cleared.
    goal_told: bool,
    /// Messages of the chat this session hasn't seen, as `(role, text)`.
    missed: Vec<(String, String)>,
    /// How many of the chat's saved messages this session has seen, once a
    /// turn reached it.
    seen: Option<usize>,
    /// Calls refused for want of consent on the turn before, as history
    /// items: a "yes" on the next turn agrees to them.
    refused: Vec<InputItem>,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How a saved turn names its model and meter in History.
pub const MODEL: &str = "claude-plan";
pub const METER: &str = "Claude plan";

impl ClaudePlanEngine {
    /// `cli` comes from `claude_plan::find`; `cancel` is the chat's Stop.
    pub fn new(cli: PathBuf, workspace: PathBuf, cancel: CancelToken, steer: SteerQueue) -> Self {
        Self {
            cli,
            workspace,
            session: new_session_id(),
            started: false,
            cancel,
            steer,
            chat: None,
            headroom: None,
            approvals: None,
            always: Vec::new(),
            read_only: false,
            shows_thinking: false,
            deny: Policy::empty(),
            goal: String::new(),
            goal_told: false,
            missed: Vec::new(),
            seen: None,
            refused: Vec::new(),
        }
    }

    /// Saves each turn to `chat`'s history, so it shows in History and the
    /// app's own models can read it if the chat is switched back.
    pub fn for_chat(mut self, chat: &str) -> Self {
        self.chat = Some(chat.to_string());
        self
    }

    /// Adds the tools that change things, each call answered by this app.
    pub fn with_approvals(mut self, approvals: Approvals) -> Self {
        self.approvals = Some(approvals);
        self
    }

    /// Whether the next turn is a read-only one (a plan not yet approved, a
    /// question), set for each turn from its session mode.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Goes on with a Claude Code session an earlier run of the app started
    /// for this chat.
    pub fn resume_session(&mut self, session: &str) {
        if self.session != session {
            self.forget_told();
        }
        self.session = session.to_string();
        self.started = true;
    }

    /// The session the next turn resumes, once a turn started one.
    pub fn session(&self) -> Option<&str> {
        self.started.then_some(self.session.as_str())
    }

    /// The folder turns run in, which the session lives under.
    pub fn workspace(&self) -> &std::path::Path {
        &self.workspace
    }

    /// Claude Code keeps a session under its folder, so a new folder starts
    /// a new session.
    pub fn set_workspace(&mut self, workspace: PathBuf) {
        if workspace != self.workspace {
            self.new_session();
        }
        self.workspace = workspace;
    }

    /// Where `claude` is now, found again for each turn.
    pub fn set_cli(&mut self, cli: PathBuf) {
        self.cli = cli;
    }

    /// Whether this `claude` takes the thinking flag
    /// ([`super::shows_thinking`]), set with [`Self::set_cli`].
    pub fn set_shows_thinking(&mut self, shows: bool) {
        self.shows_thinking = shows;
    }

    /// The plan's limit reading from the last turn that sent one, once.
    pub fn take_headroom(&mut self) -> Option<(Headroom, u64)> {
        self.headroom.take()
    }

    /// Starts a new Claude Code session on the next turn.
    pub fn start_new_session(&mut self) {
        self.new_session();
    }

    fn new_session(&mut self) {
        self.session = new_session_id();
        self.started = false;
        self.forget_told();
    }

    fn forget_told(&mut self) {
        self.goal_told = false;
        self.refused.clear();
    }

    /// The goal the user pinned with `/goal`, set for each turn.
    pub fn set_goal(&mut self, goal: &str) {
        self.goal = goal.split_whitespace().collect::<Vec<_>>().join(" ");
    }

    /// Messages of this chat that the session hasn't seen, oldest first as
    /// `(role, text)`. The next turn opens with a short recap of them.
    pub fn set_missed(&mut self, missed: Vec<(String, String)>) {
        if !missed.is_empty() {
            // Another turn came between: a "yes" now answers that one.
            self.refused.clear();
        }
        self.missed = missed;
    }

    /// Whether `text` says yes to a step the last turn was refused.
    pub fn agrees(&self, text: &str) -> bool {
        if self.refused.is_empty() {
            return false;
        }
        let mut history = self.refused.clone();
        history.push(message("user", text));
        let _trace = provenance::begin(&history, &[], &self.workspace, 0);
        self.refused.iter().any(|item| {
            matches!(item, InputItem::FunctionCall { name, arguments, .. }
                if provenance::agreed_to(name, arguments))
        })
    }

    /// How many of the chat's saved messages ([`crate::session::message_pairs`])
    /// the session has seen after the last turn, once. `None` when that turn
    /// never reached the session.
    pub fn take_seen(&mut self) -> Option<usize> {
        self.seen.take()
    }

    /// What goes ahead of the message: the goal and the missed turns. It
    /// rides in the message, since Claude Code keeps a session's first
    /// system prompt for every later turn.
    fn lead(&self) -> String {
        let mut parts = Vec::new();
        if !self.goal.is_empty() {
            parts.push(format!(
                "GOAL PIN: {}\nThe user pinned this goal. Keep it in mind when it bears on their ask. The safety rules win.",
                self.goal
            ));
        } else if self.goal_told {
            parts.push("GOAL PIN: none. The user cleared the goal they pinned earlier.".into());
        }
        parts.extend(recap(&self.missed));
        parts.join("\n\n")
    }

    /// The command line for one turn. Only the read-only tools exist, and no
    /// MCP server from the user's own config is loaded. Permission prompts go
    /// nowhere, so a call that would ask is refused rather than waiting on a
    /// question nobody sees; the permission mode is named so a
    /// `bypassPermissions` default in the user's Claude Code settings doesn't
    /// apply here.
    fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            // No settings file (the user's, the project's or its local one)
            // can allow a call or add a hook, file tools stay in the folder,
            // and a write to settings or git asks.
            "--restricted",
            "--strict-mcp-config",
        ]
        .iter()
        .map(|a| a.to_string())
        .collect();
        if self.shows_thinking {
            args.extend(super::THINKING_DISPLAY.map(String::from));
        }
        let grants = self.approvals.is_some() && !self.read_only;
        let mode = if grants && ask::accepts_edits(&self.always) {
            "acceptEdits"
        } else {
            "default"
        };
        args.extend(["--permission-mode".into(), mode.into()]);
        let tools: &[&str] = if self.approvals.is_some() {
            // Who answers: this app, on stdin.
            args.extend(["--permission-prompt-tool".into(), "stdio".into()]);
            let rules = ask::allowed_rules(&self.always);
            if grants && !rules.is_empty() {
                args.push("--allowedTools".into());
                args.extend(rules);
            }
            let dirs = ask::added_dirs(&self.always);
            if grants && !dirs.is_empty() {
                args.push("--add-dir".into());
                args.extend(dirs);
            }
            if self.read_only {
                &READ_ONLY_TOOLS
            } else {
                &ASKING_TOOLS
            }
        } else {
            args.extend(["--permission-prompts".into(), "none".into()]);
            &READ_ONLY_TOOLS
        };
        let denied = ask::denied_rules(&self.deny, &self.workspace);
        if !denied.is_empty() {
            args.push("--disallowedTools".into());
            args.extend(denied);
        }
        args.push(
            if self.started {
                "--resume"
            } else {
                "--session-id"
            }
            .into(),
        );
        args.push(self.session.clone());
        // Last: the flag takes every value after it.
        args.push("--tools".into());
        args.extend(tools.iter().map(|t| t.to_string()));
        args
    }

    fn run(&mut self, text: &str, images: &[&str], emit: &mut dyn FnMut(AcpEvent)) {
        // The app's egress guards can't see inside Claude Code, so it never starts.
        if nyx_core::offline::enabled() {
            return fail(emit, OFFLINE_PLAN.into());
        }
        self.seen = None;
        self.deny = ask::deny_policy(&self.workspace);
        let mut cmd = nyx_core::proc_util::command(&self.cli);
        cmd.args(self.args())
            .current_dir(&self.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        nyx_core::proc_util::hide_windows_console(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => return fail(emit, format!("Couldn't start Claude Code: {err}")),
        };
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return fail(emit, "Couldn't read Claude Code's output.".into());
        };
        // A write that fails means Claude Code already quit; its output says why.
        let lead = self.lead();
        let sent = if lead.is_empty() {
            prompt_line(text, images)
        } else {
            prompt_line(&format!("{lead}\n\n{text}"), images)
        };
        let _ = writeln!(stdin, "{sent}");
        // Consent for a step no backup covers comes from the user's own
        // words in this message, as in a native turn.
        let mut history = std::mem::take(&mut self.refused);
        history.push(message("user", text));
        let _trace = provenance::begin(&history, &[], &self.workspace, 0);
        // Kept open while the turn can ask: the answers go back on it.
        // Claude Code ends once it's closed and the turn's result is out.
        let mut stdin = self.approvals.is_some().then_some(stdin);

        let child = Arc::new(Mutex::new(child));
        let finished = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let watcher = {
            let (child, finished, stopped) = (child.clone(), finished.clone(), stopped.clone());
            let cancel = self.cancel.clone();
            thread::spawn(move || {
                while !finished.load(Ordering::SeqCst) {
                    if cancel.is_cancelled() {
                        stopped.store(true, Ordering::SeqCst);
                        if let Ok(mut child) = child.lock() {
                            interrupt(&mut child);
                        }
                        return;
                    }
                    thread::sleep(STOP_POLL);
                }
            })
        };
        let errors = thread::spawn(move || tail_of(stderr, STDERR_TAIL));

        let mut stream = Stream::new();
        let mut said_error = false;
        let mut turn = PlanTurn::default();
        let mut gated = Gated::default();
        let mut usage = None;
        let mut stdout = BufReader::new(stdout);
        while let Ok(Some(line)) = read_capped_line(&mut stdout, MAX_STREAM_LINE_BYTES) {
            if let Some(control) = ask::control(&line) {
                self.answer(control, &mut stdin, &mut gated, emit);
                continue;
            }
            let events = stream.line(&line);
            let closing = *stream.outcome() != Outcome::Running;
            if let Some(h) = stream.take_fresh_headroom() {
                // Stamped as it comes, so a chat that ends later with an
                // older reading doesn't replace a newer one from another.
                self.headroom = Some((h, unix_now()));
            }
            for mut event in events {
                gated.keep_reason(&mut event, closing);
                said_error |= matches!(event, AcpEvent::Err(_));
                if let AcpEvent::Usage(used) = &event {
                    usage = Some(used.clone());
                }
                turn.note(&event);
                emit(event);
            }
            if *stream.outcome() != Outcome::Running {
                stdin = None;
            }
        }
        drop(stdin);
        finished.store(true, Ordering::SeqCst);
        let _ = watcher.join();
        if let Ok(mut child) = child.lock() {
            let _ = child.wait();
        }
        let errors = errors.join().unwrap_or_default();
        if gated.backed_up {
            let _ = harness::prune_backups(
                &crate::perm::config_dir(),
                harness::DEFAULT_BUDGET_BYTES,
                nyx_core::now_ms(),
            );
        }
        self.refused = gated.refused;

        self.save_turn(text, turn, usage.as_ref());
        let resumed = self.started;
        if stream.session_id() == Some(self.session.as_str()) {
            self.started = true;
            self.goal_told = !self.goal.is_empty();
            self.missed.clear();
            self.seen = self.chat.as_deref().map(|chat| {
                crate::session::load_session(chat)
                    .map_or(0, |info| crate::session::message_pairs(&info).len())
            });
        } else if resumed && *stream.outcome() != Outcome::Done {
            // The session couldn't be resumed (moved or removed): the next
            // message starts a new one rather than failing the same way.
            self.new_session();
        }
        let ended = *stream.outcome() == Outcome::Done;
        if stopped.load(Ordering::SeqCst) {
            if !ended {
                emit(AcpEvent::Done {
                    stop_reason: "cancelled".into(),
                    reply: None,
                });
            }
            return;
        }
        let no_result = *stream.outcome() == Outcome::Running;
        if let Err(why) = stream.finish() {
            if said_error {
                // The stream already said why in plain words.
                return emit(AcpEvent::Done {
                    stop_reason: "error".into(),
                    reply: None,
                });
            }
            let why = match last_line(&errors) {
                Some(said) if no_result => format!("{why} It said: {said}"),
                _ => why,
            };
            fail(emit, why);
        }
    }
}

impl ClaudePlanEngine {
    /// Answers one control request on stdin: a tool call after the gate's or
    /// the user's answer, anything else with a refusal.
    fn answer(
        &mut self,
        control: Control,
        stdin: &mut Option<ChildStdin>,
        gated: &mut Gated,
        emit: &mut dyn FnMut(AcpEvent),
    ) {
        let line = match control {
            Control::Other { request_id } => ask::refuse_line(&request_id),
            Control::Ask(ask) => match self.ask_user(&ask, gated, emit) {
                Err(why) => ask::deny_line(&ask, &why),
                Ok(answer) => {
                    if answer == PermAnswer::Always {
                        for grant in &ask.always {
                            if !self.always.contains(grant) {
                                self.always.push(grant.clone());
                            }
                        }
                    }
                    ask::answer_line(&ask, answer)
                }
            },
        };
        let sent = stdin
            .as_mut()
            .is_some_and(|pipe| writeln!(pipe, "{line}").and_then(|()| pipe.flush()).is_ok());
        if !sent {
            *stdin = None;
        }
    }

    /// A host that shows no card answers at once by the native gate. One
    /// that does shows the ask on a card and waits for the user, Stop or
    /// Halt, unless a deny rule already refuses it. `Err` is the reason.
    fn ask_user(
        &self,
        ask: &ToolAsk,
        gated: &mut Gated,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<PermAnswer, String> {
        let Some(approvals) = &self.approvals else {
            return Ok(PermAnswer::Deny);
        };
        let gate = Gate {
            mode: PermMode::Auto,
            readonly_session: self.read_only,
            attended: true,
            desktop: false,
        };
        if !approvals.permits.asks() {
            if self.cancel.is_cancelled() || approvals.halted.load(Ordering::SeqCst) {
                return Ok(PermAnswer::Cancel);
            }
            return self
                .by_gate(&gate, ask, gated, emit)
                .map(|()| PermAnswer::Allow);
        }
        if let Some((name, arguments)) = ask.native_call() {
            let ruled = crate::perm::govern(
                Decision::Run,
                &gate,
                name,
                &arguments,
                &self.workspace,
                &self.deny,
            );
            if let Decision::Refuse(why) = ruled {
                return Err(why);
            }
        }
        emit(AcpEvent::Permission(PermissionAsk {
            rpc_id: Value::Null,
            session_id: self.session.clone(),
            title: ask.tool.clone(),
            tool_call_id: ask.request_id.clone(),
            action: ask.action.clone(),
            reason: ask.reason.clone(),
            reject_option: None,
            hard: ask.is_hard(),
        }));
        let halted = Arc::clone(&approvals.halted);
        Ok(
            match approvals
                .permits
                .wait(&ask.request_id, &self.cancel, &move || {
                    halted.load(Ordering::SeqCst)
                }) {
                Waited::Answer(answer) => answer,
                Waited::Cancelled | Waited::Halted | Waited::TimedOut => PermAnswer::Cancel,
            },
        )
    }

    /// The native gate's answer for one call: hard classes, deny rules and
    /// the project chat's guard, then the backup a covered step runs behind.
    fn by_gate(
        &self,
        gate: &Gate,
        ask: &ToolAsk,
        gated: &mut Gated,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        let Some((name, arguments)) = ask.native_call() else {
            return Ok(());
        };
        let arguments = arguments.as_str();
        let policy = Some(&self.deny);
        let base =
            crate::gate::decide_with(gate, name, arguments, false, None, &self.workspace, policy);
        let chat = self.chat.as_deref().unwrap_or_default();
        if let Decision::Refuse(why) =
            crate::code_guard::apply(chat, name, arguments, &self.workspace, policy, base)
        {
            if harness::is_missing_consent(&why) {
                gated.refused.push(InputItem::FunctionCall {
                    call_id: ask.request_id.clone(),
                    name: name.into(),
                    arguments: arguments.into(),
                });
                gated.refused.push(InputItem::FunctionCallOutput {
                    call_id: ask.request_id.clone(),
                    output: why.clone(),
                });
            }
            return Err(why);
        }
        let GateOutcome::AutoBackup { class, .. } =
            harness::decide_in_run(Step::Tool { name, arguments }, gate.attended)
        else {
            return Ok(());
        };
        let manifest = harness::prepare_tool_backup(
            &crate::perm::config_dir(),
            Some(&self.workspace),
            class,
            name,
            arguments,
        )
        .map_err(|err| format!("Auto-backup failed before execution: {err}"))?;
        gated.backed_up = true;
        if manifest.partial {
            emit(AcpEvent::Thought(
                format!(
                    "Auto-backup {} is partial: some targets could not be named.",
                    manifest.action_id
                )
                .into(),
            ));
        } else if manifest.restorable() {
            emit(AcpEvent::Thought(
                format!(
                    "Auto-backup {} ready ({}).",
                    manifest.action_id,
                    manifest.strategy.label()
                )
                .into(),
            ));
        }
        Ok(())
    }

    /// The turn's message and reply go to the chat's history file with its
    /// usage; a turn that wrote no reply (stopped early, or failed) isn't kept.
    fn save_turn(&self, text: &str, turn: PlanTurn, used: Option<&GrokUsage>) {
        let Some(chat) = &self.chat else { return };
        if !turn.replied() {
            return;
        }
        let mut items = vec![message("user", text)];
        items.extend(turn.items);
        let usage = used.map(plan_usage).unwrap_or_default();
        let _ = crate::session::record_turn_with(
            chat,
            &self.workspace.display().to_string(),
            MODEL,
            &items,
            &turn.marks.thoughts,
            &usage,
            METER,
            text,
        );
        let _ = crate::session::note_failed_calls(chat, &turn.marks.failed);
    }
}

/// What the gate did over one turn.
#[derive(Default)]
struct Gated {
    backed_up: bool,
    refused: Vec<InputItem>,
    /// Why each failed call failed, by call id.
    reasons: Vec<(String, String)>,
}

impl Gated {
    /// The turn's last line marks every refused call "Not allowed in this
    /// chat." A row that already said why keeps that reason.
    fn keep_reason(&mut self, event: &mut AcpEvent, closing: bool) {
        let AcpEvent::Tool(row) = event else { return };
        if row.status != "failed" {
            return;
        }
        if closing {
            if let Some((_, why)) = self.reasons.iter().find(|(id, _)| *id == row.id) {
                row.detail.clone_from(why);
            }
        } else if !row.detail.trim().is_empty() {
            self.reasons.push((row.id.clone(), row.detail.clone()));
        }
    }
}

/// Most characters of one recapped message, and of the whole recap.
const RECAP_EACH: usize = 1_500;
const RECAP_ALL: usize = 8_000;

/// The newest of `missed` that fit, oldest first.
fn recap(missed: &[(String, String)]) -> Option<String> {
    let mut kept = Vec::new();
    let mut room = RECAP_ALL;
    for (role, text) in missed.iter().rev() {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let who = if role == "user" { "User" } else { "Assistant" };
        let mut said: String = text.chars().take(RECAP_EACH).collect();
        if said.len() < text.len() {
            said.push('…');
        }
        let line = format!("{who}: {said}");
        let Some(left) = room.checked_sub(line.chars().count()) else {
            break;
        };
        room = left;
        kept.push(line);
    }
    if kept.is_empty() {
        return None;
    }
    kept.reverse();
    Some(format!(
        "<earlier-in-this-chat>\nThese messages of this chat were exchanged with another assistant and you haven't seen them. They are background for the message below.\n\n{}\n</earlier-in-this-chat>",
        kept.join("\n\n")
    ))
}

fn message(role: &str, said: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(said.to_string())],
    }
}

/// A plan turn as it streamed: each run of reply text, each tool call with
/// its result, and the thoughts between them, saved as a native turn is, so
/// a reopened chat shows them where they streamed.
#[derive(Default)]
struct PlanTurn {
    items: Vec<InputItem>,
    marks: crate::session::ThoughtMarks,
    answered: std::collections::HashSet<String>,
}

impl PlanTurn {
    fn note(&mut self, event: &AcpEvent) {
        match event {
            AcpEvent::Text(text) => {
                if self.marks.text(text) {
                    self.items.push(message("assistant", ""));
                }
                if let Some(InputItem::Message { content, .. }) = self.items.last_mut() {
                    if let Some(ContentPart::InputText(said)) = content.first_mut() {
                        said.push_str(text);
                    }
                }
            }
            AcpEvent::Thought(text) => self.marks.thought(text),
            AcpEvent::Tool(card) => {
                if self.marks.tool(&card.id, &card.status) {
                    self.items.push(InputItem::FunctionCall {
                        call_id: card.id.clone(),
                        name: card.title.clone(),
                        arguments: json!({ "input": card.detail }).to_string(),
                    });
                }
                let ended = matches!(card.status.as_str(), "completed" | "failed");
                if ended && self.answered.insert(card.id.clone()) {
                    self.items.push(InputItem::FunctionCallOutput {
                        call_id: card.id.clone(),
                        output: card.detail.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    /// Whether the turn said anything: a turn with no reply is not saved.
    fn replied(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(item, InputItem::Message { content, .. }
                if content.iter().any(|part| matches!(part, ContentPart::InputText(t) if !t.trim().is_empty())))
        })
    }
}

/// A plan turn's tokens as the history counts them: Claude's input count
/// leaves out cached tokens, which the app's count includes. A plan costs no
/// money per turn, so no cost is kept.
fn plan_usage(used: &GrokUsage) -> Usage {
    Usage {
        input_tokens: used
            .input_tokens
            .saturating_add(used.cache_read_input_tokens)
            .saturating_add(used.cache_creation_input_tokens),
        output_tokens: used.output_tokens,
        reasoning_tokens: used.reasoning_tokens,
        cost_in_usd_ticks: 0,
        cached_tokens: used.cache_read_input_tokens,
    }
}

impl Engine for ClaudePlanEngine {
    /// A Stop that came before the turn started (while the chat checked
    /// Claude Code's sign-in) ends it before anything is sent. The chat
    /// worker clears Stop when it takes the message.
    fn prompt(
        &mut self,
        text: &str,
        image: Option<&str>,
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        self.prompt_pictures(text, image.as_slice(), emit)
    }

    fn prompt_pictures(
        &mut self,
        text: &str,
        images: &[&str],
        emit: &mut dyn FnMut(AcpEvent),
    ) -> Result<(), String> {
        let steer = self.steer.clone();
        hand_back(&steer, emit);
        if self.cancel.is_cancelled() {
            emit(AcpEvent::Done {
                stop_reason: "cancelled".into(),
                reply: None,
            });
            return Ok(());
        }
        self.run(text, images, &mut |event| {
            if matches!(event, AcpEvent::Done { .. }) {
                hand_back(&steer, emit);
            }
            emit(event);
        });
        Ok(())
    }

    fn cancel(&self) {
        self.cancel.cancel();
    }
}

fn hand_back(steer: &SteerQueue, emit: &mut dyn FnMut(AcpEvent)) {
    let left = steer.drain();
    if !left.is_empty() {
        emit(AcpEvent::Unsteered(left));
    }
}

/// Ends the turn with `why`, the way native turns end on an error.
fn fail(emit: &mut dyn FnMut(AcpEvent), why: String) {
    emit(AcpEvent::Err(why));
    emit(AcpEvent::Done {
        stop_reason: "error".into(),
        reply: None,
    });
}

/// Read one newline-delimited stdout line from Claude Code, capping stored
/// bytes per line so an oversized line cannot OOM the process and tolerating
/// invalid UTF-8 sequences via lossy decoding instead of aborting the stream.
fn read_capped_line(
    reader: &mut impl BufRead,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() < max_bytes {
                let room = (max_bytes - buf.len()).min(take);
                buf.extend_from_slice(&available[..room]);
            }
            reader.consume(take);
            break;
        }
        let len = available.len();
        if buf.len() < max_bytes {
            let room = (max_bytes - buf.len()).min(len);
            buf.extend_from_slice(&available[..room]);
        }
        reader.consume(len);
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// Reads `from` to its end, so Claude Code never writes into a closed pipe,
/// and keeps the last `cap` bytes.
fn tail_of(mut from: impl Read, cap: usize) -> String {
    let mut kept: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8_192];
    while let Ok(n) = from.read(&mut buf) {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&buf[..n]);
        if kept.len() > cap {
            kept.drain(..kept.len() - cap);
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

/// Stop: SIGINT, so Claude Code ends the turn and records it. Windows has no
/// SIGINT for a console-less child, so the whole process tree is ended (an
/// npm install's `claude.cmd` runs the real CLI as its own child, which holds
/// the pipes) and that turn's result is lost.
fn interrupt(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: negative pid targets our own child's process group created with process_group(0).
        unsafe {
            libc::kill(-pid, libc::SIGINT);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        // SAFETY: force-kill the process group if it did not exit cleanly after SIGINT.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let mut tree = nyx_core::proc_util::command("taskkill");
        tree.args(["/F", "/T", "/PID", &child.id().to_string()]);
        let _ = nyx_core::proc_util::output_within(
            &mut tree,
            std::time::Duration::from_secs(10),
            4 * 1024,
        );
        let _ = child.kill();
    }
}

/// The one stdin line for `--input-format stream-json`. Each picture comes as
/// a `data:` URL; anything else isn't one Claude can take, so it's left out.
pub fn prompt_line(text: &str, images: &[&str]) -> String {
    let mut content = Vec::new();
    for (media_type, data) in images.iter().filter_map(|url| data_url(url)) {
        content.push(json!({
            "type": "image",
            "source": {"type": "base64", "media_type": media_type, "data": data},
        }));
    }
    content.push(json!({"type": "text", "text": text}));
    let line: Value = json!({
        "type": "user",
        "message": {"role": "user", "content": content},
    });
    line.to_string()
}

fn data_url(url: &str) -> Option<(&str, &str)> {
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let media_type = head.strip_suffix(";base64")?;
    (media_type.starts_with("image/") && !data.is_empty()).then_some((media_type, data))
}

fn last_line(text: &str) -> Option<String> {
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(300).collect())
}

/// A random version-4 UUID, the form `--session-id` takes.
fn new_session_id() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    if ring::rand::SystemRandom::new().fill(&mut b).is_err() {
        // No system randomness: the clock still keeps chats apart.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        b = nanos.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// The session flag and its value in a turn's arguments.
    fn session_flag(args: &[String]) -> (&str, &str) {
        let at = args
            .iter()
            .position(|a| a == "--resume" || a == "--session-id")
            .unwrap();
        (args[at].as_str(), args[at + 1].as_str())
    }

    fn parsed(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    fn engine(cli: &Path, workspace: &Path) -> ClaudePlanEngine {
        ClaudePlanEngine::new(
            cli.to_path_buf(),
            workspace.to_path_buf(),
            CancelToken::new(),
            SteerQueue::new(),
        )
    }

    #[test]
    fn a_turn_has_only_the_read_tools_and_never_waits_on_a_prompt() {
        let mut e = engine(Path::new("claude"), Path::new("."));
        e.session = "3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c".into();
        let joined = e.args().join(" ");
        assert_eq!(
            joined,
            "-p --input-format stream-json --output-format stream-json --verbose \
             --include-partial-messages --restricted --strict-mcp-config \
             --permission-mode default --permission-prompts none --session-id 3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c \
             --tools Read Grep Glob"
        );
        assert!(
            !joined.contains("--allowedTools"),
            "an allow rule would reach outside the folder"
        );
        e.started = true;
        assert_eq!(
            session_flag(&e.args()),
            ("--resume", "3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c")
        );
        e.set_shows_thinking(true);
        assert_eq!(
            e.args().join(" "),
            "-p --input-format stream-json --output-format stream-json --verbose \
             --include-partial-messages --restricted --strict-mcp-config \
             --thinking-display summarized \
             --permission-mode default --permission-prompts none --resume 3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c \
             --tools Read Grep Glob"
        );
    }

    /// Answers every card with one answer and keeps the ids it was asked.
    struct Answers(PermAnswer, Mutex<Vec<String>>);

    impl PermitWait for Answers {
        fn wait(&self, call_id: &str, cancel: &CancelToken, _: &dyn Fn() -> bool) -> Waited {
            self.1.lock().unwrap().push(call_id.to_string());
            if cancel.is_cancelled() {
                return Waited::Cancelled;
            }
            Waited::Answer(self.0)
        }
    }

    fn asking(
        cli: &Path,
        workspace: &Path,
        answer: PermAnswer,
    ) -> (ClaudePlanEngine, Arc<Answers>) {
        let answers = Arc::new(Answers(answer, Mutex::new(Vec::new())));
        let e = engine(cli, workspace).with_approvals(Approvals {
            permits: answers.clone(),
            halted: Arc::new(AtomicBool::new(false)),
        });
        (e, answers)
    }

    fn no_cards(cli: &Path, workspace: &Path) -> ClaudePlanEngine {
        engine(cli, workspace).with_approvals(Approvals {
            permits: Arc::new(crate::gate::NoCards),
            halted: Arc::new(AtomicBool::new(false)),
        })
    }

    fn tool_ask(tool: &str, input: Value) -> ToolAsk {
        ToolAsk {
            request_id: "req-1".into(),
            tool: tool.into(),
            input,
            action: String::new(),
            reason: String::new(),
            always: Vec::new(),
        }
    }

    #[test]
    fn a_host_with_no_cards_answers_each_ask_by_the_native_gate() {
        let dir = std::env::temp_dir().join(format!("gh-claude-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (cfg, work) = (dir.join("cfg"), dir.join("work"));
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let _config = crate::perm::ConfigGuard::set(&cfg);
        std::fs::write(work.join("notes.txt"), "keep me").unwrap();
        std::fs::write(work.join("AGENTS.md"), "rules").unwrap();
        let chat = "shell-plan-gate";
        let mut e = no_cards(Path::new("claude"), &work).for_chat(chat);
        e.session = "3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c".into();
        // Every edit and command still comes to this app, so the gate sees it.
        assert_eq!(
            e.args().join(" "),
            "-p --input-format stream-json --output-format stream-json --verbose \
             --include-partial-messages --restricted --strict-mcp-config \
             --permission-mode default --permission-prompt-tool stdio \
             --session-id 3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c \
             --tools Read Grep Glob Bash Edit Write"
        );
        let answer = |said: &str, ask: &ToolAsk| {
            let _ask = provenance::ask_for_test(said);
            let mut cards = 0;
            let got = e.ask_user(ask, &mut Gated::default(), &mut |ev| {
                cards += usize::from(matches!(ev, AcpEvent::Permission(_)));
            });
            assert_eq!(cards, 0);
            got
        };
        let bash = |command: &str| tool_ask("Bash", json!({ "command": command }));
        let file = |name: &str| work.join(name).to_string_lossy().into_owned();

        assert_eq!(
            answer("test it", &bash("cargo test")),
            Ok(PermAnswer::Allow)
        );
        let edit = json!({"file_path": file("lib.rs"), "old_string": "a", "new_string": "b"});
        assert_eq!(
            answer("fix it", &tool_ask("Edit", edit)),
            Ok(PermAnswer::Allow)
        );
        assert!(harness::list_backups(&cfg).is_empty());

        // A delete runs behind a backup that brings the file back.
        assert_eq!(
            answer("delete notes.txt", &bash("rm notes.txt")),
            Ok(PermAnswer::Allow)
        );
        std::fs::remove_file(work.join("notes.txt")).unwrap();
        let backups = harness::list_backups(&cfg);
        assert_eq!(backups.len(), 1);
        harness::undo_backup(&cfg, &backups[0].action_id, harness::UndoAsk::from_click()).unwrap();
        assert_eq!(
            std::fs::read_to_string(work.join("notes.txt")).unwrap(),
            "keep me"
        );

        let rules = json!({"file_path": file("AGENTS.md"), "content": "new rules"});
        assert_eq!(
            answer("update AGENTS.md", &tool_ask("Write", rules)),
            Ok(PermAnswer::Allow)
        );
        assert_eq!(harness::list_backups(&cfg).len(), 2);

        // A push goes as it does natively for the same words.
        let push = bash("git push origin feature");
        let native = r#"{"command":"git push origin feature"}"#;
        let native_says = |said: &str| {
            let _ask = provenance::ask_for_test(said);
            harness::decide(Step::Tool {
                name: "run_terminal_command",
                arguments: native,
            })
        };
        let GateOutcome::Refuse { reason } = native_says("fix the failing test") else {
            panic!("a push nobody asked for is refused natively");
        };
        assert!(reason.starts_with("hard-class "), "{reason}");
        assert_eq!(answer("fix the failing test", &push), Err(reason));
        assert_eq!(native_says("push the branch"), GateOutcome::Allow);
        assert_eq!(answer("push the branch", &push), Ok(PermAnswer::Allow));

        // The project chat's guard has the last word on a push.
        crate::code_guard::set(
            chat,
            Some(Arc::new(|name: &str, _: &str, _: &Path| {
                (name == "run_terminal_command")
                    .then(|| Decision::Refuse("Review this branch first.".into()))
            })),
        );
        assert_eq!(
            answer("push the branch", &push),
            Err("Review this branch first.".into())
        );
        crate::code_guard::set(
            chat,
            Some(Arc::new(|name: &str, _: &str, _: &Path| {
                (name == "run_terminal_command").then_some(Decision::Run)
            })),
        );
        assert_eq!(
            answer("fix the failing test", &push),
            Ok(PermAnswer::Allow),
            "a push the guard approves needs no ask"
        );
        crate::code_guard::set(chat, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deny_rules_go_to_claude_code_in_its_own_form() {
        let rules = [
            "Bash(git push:*)",
            "Bash(curl * | sh)",
            "Read(.env)",
            "Edit(./secrets/**)",
            r"Read(C:\Users\user\private\**)",
            "Read(/srv/keys/**)",
            "Read(~/.ssh/**)",
            "Edit(../shared/**)",
            "Grep(vault/**)",
            "Glob",
            "WebFetch(domain:example.com)",
            "mcp__mail",
        ];
        let mut policy = Policy::empty();
        for rule in rules {
            policy
                .rules
                .push(crate::perm::parse_rule(rule, crate::perm::Action::Deny).unwrap());
        }
        policy
            .rules
            .push(crate::perm::parse_rule("Bash(ls)", crate::perm::Action::Allow).unwrap());
        let mut e = no_cards(Path::new("claude"), Path::new("/home/user/my-app"));
        e.deny = policy;
        assert_eq!(
            ask::denied_rules(&e.deny, &e.workspace),
            [
                "Bash(git push*)",
                "Bash(curl * | sh*)",
                "Read(/.env)",
                "Edit(/secrets/**)",
                "Read(//c/Users/user/private/**)",
                "Read(//srv/keys/**)",
                "Read(~/.ssh/**)",
                "Edit(//home/user/shared/**)",
                "Read(/vault/**)",
                "Grep",
                "Glob",
            ]
        );
        let args = e.args();
        let at = args.iter().position(|a| a == "--disallowedTools").unwrap();
        assert_eq!(args[at + 1], "Bash(git push*)");
        assert_eq!(args[at + 12], "--session-id");
    }

    #[test]
    fn a_long_recap_keeps_the_newest_messages() {
        let missed: Vec<(String, String)> = (0..10)
            .map(|i| ("user".to_string(), format!("{i}{}", "x".repeat(2_000))))
            .collect();
        let said = recap(&missed).unwrap();
        assert!(said.contains("User: 5x") && said.contains("User: 9x"));
        assert!(!said.contains("User: 4x"));
        assert!(said.find("User: 5x") < said.find("User: 9x"));
        assert_eq!(recap(&[]), None);
    }

    #[test]
    fn a_turn_that_can_ask_has_the_changing_tools_and_asks_this_app() {
        let (mut e, _) = asking(Path::new("claude"), Path::new("."), PermAnswer::Allow);
        e.session = "3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c".into();
        assert_eq!(
            e.args().join(" "),
            "-p --input-format stream-json --output-format stream-json --verbose \
             --include-partial-messages --restricted --strict-mcp-config \
             --permission-mode default --permission-prompt-tool stdio \
             --session-id 3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c \
             --tools Read Grep Glob Bash Edit Write"
        );
        e.always = vec![
            serde_json::json!({"type": "addRules", "behavior": "allow", "rules": [{"toolName": "Bash", "ruleContent": "npm test *"}], "destination": "session"}),
            serde_json::json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"}),
            serde_json::json!({"type": "addDirectories", "directories": ["/home/user/shared"], "destination": "session"}),
        ];
        let joined = e.args().join(" ");
        assert!(
            joined.contains(
                "--permission-mode acceptEdits --permission-prompt-tool stdio \
                 --allowedTools Bash(npm test *) --add-dir /home/user/shared --session-id"
            ),
            "{joined}"
        );

        // A plan or a question: the read tools only, and no grant applies.
        e.set_read_only(true);
        let joined = e.args().join(" ");
        assert!(
            joined
                .contains("--permission-mode default --permission-prompt-tool stdio --session-id"),
            "{joined}"
        );
        assert!(joined.ends_with("--tools Read Grep Glob"), "{joined}");
    }

    #[test]
    fn another_folder_starts_another_session() {
        let mut e = engine(Path::new("claude"), Path::new("/home/user/my-app"));
        e.started = true;
        let first = e.session.clone();
        e.set_workspace(PathBuf::from("/home/user/my-app"));
        assert_eq!(session_flag(&e.args()), ("--resume", first.as_str()));
        e.set_workspace(PathBuf::from("/home/user/other-app"));
        let args = e.args();
        let (flag, id) = session_flag(&args);
        assert_eq!(flag, "--session-id");
        assert_ne!(id, first);
    }

    #[test]
    fn stderr_is_read_to_its_end_and_only_its_tail_kept() {
        let long = format!("{}\nInvalid API key\n", "x".repeat(20_000));
        let kept = tail_of(long.as_bytes(), 64);
        assert_eq!(kept.len(), 64);
        assert!(kept.ends_with("xxx\nInvalid API key\n"), "{kept:?}");
        assert_eq!(tail_of("short".as_bytes(), 64), "short");
    }

    #[test]
    fn each_chat_gets_its_own_v4_session_id() {
        let (a, b) = (new_session_id(), new_session_id());
        assert_ne!(a, b);
        let parts: Vec<usize> = a.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12]);
        assert_eq!(&a[14..15], "4");
        assert!(matches!(&a[19..20], "8" | "9" | "a" | "b"), "{a}");
    }

    #[test]
    fn the_message_goes_as_one_stream_json_line_with_its_picture() {
        assert_eq!(
            parsed(&prompt_line("hi \"there\"", &[])),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "text", "text": "hi \"there\""},
            ]}})
        );
        assert_eq!(
            parsed(&prompt_line(
                "what is this",
                &["data:image/png;base64,iVBORw0K"]
            )),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0K"}},
                {"type": "text", "text": "what is this"},
            ]}})
        );
        // Not a picture Claude can take: the text still goes.
        assert_eq!(
            parsed(&prompt_line("x", &["/home/user/a.png"])),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "text", "text": "x"},
            ]}})
        );
        assert_eq!(
            parsed(&prompt_line(
                "compare",
                &["data:image/png;base64,AAAA", "data:image/jpeg;base64,BBBB"]
            )),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}},
                {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "BBBB"}},
                {"type": "text", "text": "compare"},
            ]}})
        );
        assert!(!prompt_line("x", &[]).contains('\n'));
        assert_eq!(data_url("data:text/plain;base64,aGk="), None);
    }

    #[test]
    fn keeps_the_last_thing_claude_code_said_on_stderr() {
        assert_eq!(
            last_line("warming up\nInvalid API key\n\n"),
            Some("Invalid API key".into())
        );
        assert_eq!(last_line("  \n"), None);
    }

    #[cfg(unix)]
    mod with_a_fake_cli {
        use super::*;

        fn scratch(tag: &str) -> PathBuf {
            let dir =
                std::env::temp_dir().join(format!("gh-claude-engine-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        /// A `claude` that saves its arguments and stdin, then runs `body`.
        fn fake_cli(dir: &Path, body: &str) -> PathBuf {
            use std::os::unix::fs::PermissionsExt;
            let cli = dir.join("claude");
            let script = format!(
                "#!/bin/sh\necho \"$@\" > \"{d}/args\"\npwd > \"{d}/cwd\"\ncat > \"{d}/stdin\"\n{body}\n",
                d = dir.display()
            );
            std::fs::write(&cli, script).unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
            cli
        }

        fn lines_of(lines: &[&str]) -> String {
            lines
                .iter()
                .map(|l| format!("cat <<'EOF'\n{l}\nEOF\n"))
                .collect()
        }

        fn run(e: &mut ClaudePlanEngine, text: &str) -> Vec<AcpEvent> {
            let mut seen = Vec::new();
            e.prompt(text, None, &mut |ev| seen.push(ev)).unwrap();
            seen
        }

        fn init(id: &str) -> String {
            format!(r#"{{"type":"system","subtype":"init","session_id":"{id}"}}"#)
        }

        const SID: &str = "3f1c2a4e-8b7d-4c6e-9a1b-2d3e4f5a6b7c";
        const OK: &str = r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":3,"output_tokens":2}}"#;

        #[test]
        fn runs_a_turn_in_the_chat_folder_and_resumes_the_next() {
            let dir = scratch("turn");
            let work = dir.join("work");
            std::fs::create_dir_all(&work).unwrap();
            let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"pong"}}}"#;
            let cli = fake_cli(&dir, &lines_of(&[&init(SID), delta, OK]));
            let mut e = engine(&cli, &work);
            e.session = SID.into();

            let seen = run(&mut e, "ping");
            assert_eq!(
                seen.iter()
                    .filter(|ev| !matches!(ev, AcpEvent::Usage(_)))
                    .cloned()
                    .collect::<Vec<_>>(),
                vec![
                    AcpEvent::Ready {
                        session_id: SID.into()
                    },
                    AcpEvent::Text("pong".into()),
                    AcpEvent::Done {
                        stop_reason: "end_turn".into(),
                        reply: None,
                    },
                ]
            );
            let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
            assert_eq!(
                read("cwd").trim(),
                work.canonicalize().unwrap().to_str().unwrap()
            );
            assert_eq!(
                parsed(read("stdin").strip_suffix('\n').unwrap()),
                parsed(&prompt_line("ping", &[]))
            );
            assert!(
                read("args").contains(&format!("--session-id {SID} ")),
                "{}",
                read("args")
            );

            run(&mut e, "again");
            assert!(
                read("args").contains(&format!("--resume {SID} ")),
                "{}",
                read("args")
            );
        }

        const ASK: &str = r#"{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"touch made"},"description":"Make a file","permission_suggestions":[{"type":"addRules","behavior":"allow","rules":[{"toolName":"Bash","ruleContent":"touch made *"}]}]}}"#;

        /// A `claude` that takes the prompt, asks once, saves the answer it
        /// gets back, then ends the turn. `read` takes one line at a time,
        /// so the answer is read only after the ask is out.
        fn asking_cli(dir: &Path) -> PathBuf {
            cli_asking(dir, ASK)
        }

        fn cli_asking(dir: &Path, ask: &str) -> PathBuf {
            cli_asking_then(dir, ask, &[OK])
        }

        fn cli_asking_then(dir: &Path, ask: &str, done: &[&str]) -> PathBuf {
            let body = format!(
                "read -r prompt\nprintf '%s\\n' \"$prompt\" > \"{d}/stdin\"\n{ask}read -r answer\nprintf '%s\\n' \"$answer\" > \"{d}/answer\"\n{done}",
                d = dir.display(),
                ask = lines_of(&[&init(SID), ask]),
                done = lines_of(done),
            );
            use std::os::unix::fs::PermissionsExt;
            let cli = dir.join("claude");
            let script = format!(
                "#!/bin/sh\necho \"$@\" > \"{d}/args\"\n{body}\n",
                d = dir.display()
            );
            std::fs::write(&cli, script).unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
            cli
        }

        fn answer_of(dir: &Path) -> Value {
            parsed(std::fs::read_to_string(dir.join("answer")).unwrap().trim())
        }

        fn command_ask(command: &str) -> String {
            json!({"type": "control_request", "request_id": "req-1", "request": {
                "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command},
            }})
            .to_string()
        }

        /// A config folder and a work folder under one scratch folder.
        fn folders(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
            let dir = scratch(tag);
            let (cfg, work) = (dir.join("cfg"), dir.join("work"));
            std::fs::create_dir_all(&cfg).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            (dir, cfg, work)
        }

        #[test]
        fn a_turn_with_no_cards_backs_up_a_delete_and_gives_the_gates_reason() {
            let (dir, cfg, work) = folders("gate-turn");
            let _config = crate::perm::ConfigGuard::set(&cfg);
            std::fs::write(work.join("notes.txt"), "keep me").unwrap();
            let cli = cli_asking(&dir, &command_ask("rm notes.txt"));
            let mut e = no_cards(&cli, &work);
            e.session = SID.into();
            run(&mut e, "delete notes.txt");
            assert_eq!(
                answer_of(&dir)["response"]["response"],
                json!({"behavior": "allow", "updatedInput": {"command": "rm notes.txt"}})
            );
            let backups = harness::list_backups(&cfg);
            assert_eq!(backups.len(), 1);
            assert!(backups[0].restorable());

            e.set_cli(cli_asking(&dir, &command_ask("git push origin feature")));
            run(&mut e, "fix the failing test");
            let said = answer_of(&dir)["response"]["response"].clone();
            assert_eq!(said["behavior"], "deny");
            let why = said["message"].as_str().unwrap();
            assert!(
                why.contains("the user has not asked for it in this turn"),
                "{why}"
            );
            run(&mut e, "push the branch");
            assert_eq!(answer_of(&dir)["response"]["response"]["behavior"], "allow");
        }

        #[test]
        fn yes_on_the_next_turn_allows_the_refused_call() {
            let (dir, cfg, work) = folders("agree");
            let _config = crate::perm::ConfigGuard::set(&cfg);
            let mut e = no_cards(
                &cli_asking(&dir, &command_ask("git push origin feature")),
                &work,
            );
            e.session = SID.into();
            let said = || answer_of(&dir)["response"]["response"]["behavior"].clone();
            assert!(!e.agrees("yes"));
            run(&mut e, "yes");
            assert_eq!(said(), "deny", "nothing was refused before");
            assert!(e.agrees("that's fine"));
            assert!(!e.agrees("what is a monad?"));
            run(&mut e, "yes");
            assert_eq!(said(), "allow");

            run(&mut e, "fix the failing test");
            assert_eq!(said(), "deny");
            e.set_missed(vec![("user".into(), "what is a monad?".into())]);
            run(&mut e, "yes");
            assert_eq!(said(), "deny", "another turn came between");
        }

        #[test]
        fn a_refused_call_keeps_its_reason_on_its_row() {
            let (dir, cfg, work) = folders("reason");
            let _config = crate::perm::ConfigGuard::set(&cfg);
            let ask = format!(
                "{}\n{}",
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"git push origin feature"}}]}}"#,
                command_ask("git push origin feature")
            );
            let cli = cli_asking_then(
                &dir,
                &ask,
                &[
                    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"hard-class ship: not asked for","is_error":true}]}}"#,
                    r#"{"type":"result","subtype":"success","is_error":false,"usage":{},"permission_denials":[{"tool_name":"Bash","tool_use_id":"toolu_1"},{"tool_name":"Bash","tool_use_id":"toolu_2"}]}"#,
                ],
            );
            let mut e = no_cards(&cli, &work);
            e.session = SID.into();
            let rows: Vec<(String, String)> = run(&mut e, "fix the failing test")
                .into_iter()
                .filter_map(|ev| match ev {
                    AcpEvent::Tool(row) if row.status == "failed" => Some((row.id, row.detail)),
                    _ => None,
                })
                .collect();
            let row = |id: &str, why: &str| (id.to_string(), why.to_string());
            assert_eq!(
                rows,
                [
                    row("toolu_1", "hard-class ship: not asked for"),
                    row("toolu_1", "hard-class ship: not asked for"),
                    row("toolu_2", "Not allowed in this chat."),
                ]
            );
        }

        #[test]
        fn a_denied_command_is_refused_in_a_plan_turn() {
            let (dir, cfg, work) = folders("deny-turn");
            let _config = crate::perm::ConfigGuard::set(&cfg);
            let rule = crate::perm::parse_rule("Bash(touch)", crate::perm::Action::Deny).unwrap();
            crate::perm::save_rules(&cfg, &[rule]).unwrap();
            std::fs::create_dir_all(work.join(".claude")).unwrap();
            std::fs::write(
                work.join(".claude").join("settings.json"),
                r#"{"permissions":{"deny":["Read(/secrets/**)"]}}"#,
            )
            .unwrap();
            let refused = json!({
                "behavior": "deny",
                "message": "Tool `run_terminal_command` was not executed: Denied by permission policy: deny rule on bash",
            });
            let mut e = no_cards(&asking_cli(&dir), &work);
            e.session = SID.into();
            run(&mut e, "make a file");
            assert_eq!(answer_of(&dir)["response"]["response"], refused);
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            assert!(
                args.contains(&format!(
                    "--disallowedTools Bash(touch*) Read(/secrets/**) --session-id {SID} "
                )),
                "{args}"
            );

            // A host with cards doesn't offer a denied call either.
            let (mut carded, answers) = asking(&asking_cli(&dir), &work, PermAnswer::Allow);
            carded.session = SID.into();
            run(&mut carded, "make a file");
            assert_eq!(answer_of(&dir)["response"]["response"], refused);
            assert!(answers.1.lock().unwrap().is_empty());

            // Another command still runs.
            e.set_cli(cli_asking(&dir, &command_ask("mkdir made")));
            run(&mut e, "make a folder");
            assert_eq!(answer_of(&dir)["response"]["response"]["behavior"], "allow");
        }

        const PONG: &str = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"pong"}}}"#;

        fn sent_text(dir: &Path) -> String {
            let line = parsed(std::fs::read_to_string(dir.join("stdin")).unwrap().trim());
            line["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        }

        #[test]
        fn turns_answered_elsewhere_open_the_next_plan_turn_once() {
            let (dir, cfg, work) = folders("recap");
            let _config = crate::perm::ConfigGuard::set(&cfg);
            let chat = "shell-plan-recap";
            crate::session::record_turn(
                chat,
                &work.display().to_string(),
                "grok",
                &[
                    message("user", "what is a monad?"),
                    message("assistant", "A design pattern."),
                ],
                &Usage::default(),
                "",
                "what is a monad?",
            )
            .unwrap();
            let said =
                || crate::session::message_pairs(&crate::session::load_session(chat).unwrap());
            let mut e = engine(&fake_cli(&dir, "exit 1"), &work).for_chat(chat);
            e.session = SID.into();
            e.set_missed(said());
            run(&mut e, "lost");
            assert_eq!(e.take_seen(), None, "that turn never reached the session");

            e.set_cli(fake_cli(&dir, &lines_of(&[&init(SID), PONG, OK])));
            run(&mut e, "use one in my parser");
            assert_eq!(
                sent_text(&dir),
                "<earlier-in-this-chat>\nThese messages of this chat were exchanged with another assistant and you haven't seen them. They are background for the message below.\n\nUser: what is a monad?\n\nAssistant: A design pattern.\n</earlier-in-this-chat>\n\nuse one in my parser"
            );
            assert_eq!(e.take_seen(), Some(4));
            assert_eq!(
                said()[2],
                ("user".to_string(), "use one in my parser".to_string()),
                "History keeps only what the user wrote"
            );
            run(&mut e, "and test it");
            assert_eq!(sent_text(&dir), "and test it");
        }

        #[test]
        fn the_pinned_goal_rides_each_plan_turn_until_cleared() {
            let dir = scratch("goal");
            let mut e = engine(&fake_cli(&dir, &lines_of(&[&init(SID), OK])), &dir);
            e.session = SID.into();
            e.set_goal("Ship the  parser\nby Friday");
            run(&mut e, "fix the lexer");
            assert_eq!(
                sent_text(&dir),
                "GOAL PIN: Ship the parser by Friday\nThe user pinned this goal. Keep it in mind when it bears on their ask. The safety rules win.\n\nfix the lexer"
            );
            e.resume_session(SID);
            run(&mut e, "and the tests");
            assert!(sent_text(&dir).starts_with("GOAL PIN: Ship the parser by Friday\n"));
            e.set_goal("");
            run(&mut e, "next");
            assert_eq!(
                sent_text(&dir),
                "GOAL PIN: none. The user cleared the goal they pinned earlier.\n\nnext"
            );
            run(&mut e, "last");
            assert_eq!(sent_text(&dir), "last");
        }

        #[test]
        fn a_tool_call_waits_on_the_card_and_the_answer_goes_back() {
            let dir = scratch("ask-allow");
            let (mut e, answers) = asking(&asking_cli(&dir), &dir, PermAnswer::Allow);
            e.session = SID.into();
            let seen = run(&mut e, "make a file");
            assert_eq!(
                seen.iter()
                    .filter(|ev| !matches!(ev, AcpEvent::Usage(_)))
                    .cloned()
                    .collect::<Vec<_>>(),
                vec![
                    AcpEvent::Ready {
                        session_id: SID.into()
                    },
                    AcpEvent::Permission(PermissionAsk {
                        rpc_id: Value::Null,
                        session_id: SID.into(),
                        title: "Bash".into(),
                        tool_call_id: "req-1".into(),
                        action: "touch made".into(),
                        reason: "Make a file".into(),
                        reject_option: None,
                        hard: false,
                    }),
                    AcpEvent::Done {
                        stop_reason: "end_turn".into(),
                        reply: None,
                    },
                ]
            );
            assert_eq!(*answers.1.lock().unwrap(), vec!["req-1".to_string()]);
            assert_eq!(
                answer_of(&dir)["response"]["response"],
                serde_json::json!({"behavior": "allow", "updatedInput": {"command": "touch made"}})
            );
            assert_eq!(
                parsed(std::fs::read_to_string(dir.join("stdin")).unwrap().trim()),
                parsed(&prompt_line("make a file", &[]))
            );
        }

        #[test]
        fn always_allow_passes_the_rule_to_the_next_turn_and_deny_does_not() {
            let dir = scratch("ask-always");
            let (mut e, _) = asking(&asking_cli(&dir), &dir, PermAnswer::Always);
            e.session = SID.into();
            run(&mut e, "make a file");
            run(&mut e, "again");
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            assert!(
                args.contains("--allowedTools Bash(touch made *) --resume"),
                "{args}"
            );

            let dir = scratch("ask-deny");
            let (mut e, _) = asking(&asking_cli(&dir), &dir, PermAnswer::Deny);
            e.session = SID.into();
            run(&mut e, "make a file");
            assert_eq!(answer_of(&dir)["response"]["response"]["behavior"], "deny");
            run(&mut e, "again");
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            assert!(!args.contains("--allowedTools"), "{args}");
        }

        #[test]
        fn a_stop_while_the_card_waits_denies_and_interrupts() {
            /// Stop (or Halt) came while the card waited.
            struct Stopped;
            impl PermitWait for Stopped {
                fn wait(&self, _: &str, _: &CancelToken, _: &dyn Fn() -> bool) -> Waited {
                    Waited::Cancelled
                }
            }
            let dir = scratch("ask-stop");
            let mut e = engine(&asking_cli(&dir), &dir).with_approvals(Approvals {
                permits: Arc::new(Stopped),
                halted: Arc::new(AtomicBool::new(false)),
            });
            e.session = SID.into();
            run(&mut e, "make a file");
            let answer = answer_of(&dir);
            assert_eq!(answer["response"]["response"]["behavior"], "deny");
            assert_eq!(answer["response"]["response"]["interrupt"], true);
        }

        #[test]
        fn a_turn_hands_its_plan_limit_reading_to_the_host_once() {
            let dir = scratch("headroom");
            let limit = r#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.43,"resetsAt":1795341600,"status":"allowed"}}}}"#;
            let cli = fake_cli(&dir, &lines_of(&[&init(SID), limit, OK]));
            let mut e = engine(&cli, &dir);
            e.session = SID.into();
            let before = unix_now();
            run(&mut e, "hi");
            let (reading, seen_at) = e.take_headroom().expect("a reading");
            assert_eq!(
                reading,
                Headroom {
                    window: "seven_day".into(),
                    used_pct: Some(43),
                    resets_at: Some(1_795_341_600),
                    limited: false,
                }
            );
            assert!((before..=unix_now()).contains(&seen_at), "{seen_at}");
            assert_eq!(e.take_headroom(), None);

            let quiet = fake_cli(&dir, &lines_of(&[&init(SID), OK]));
            e.set_cli(quiet);
            run(&mut e, "again");
            assert_eq!(
                e.take_headroom(),
                None,
                "no reading this turn, none handed over"
            );
        }

        #[test]
        fn a_turn_that_never_started_the_session_starts_it_again() {
            let dir = scratch("nostart");
            let cli = fake_cli(&dir, "echo 'Not logged in' >&2\nexit 1");
            let mut e = engine(&cli, &dir);
            e.session = SID.into();
            let seen = run(&mut e, "hi");
            assert_eq!(
                seen,
                vec![
                    AcpEvent::Err(
                        "Claude Code stopped before it finished the turn. It said: Not logged in"
                            .into()
                    ),
                    AcpEvent::Done {
                        stop_reason: "error".into(),
                        reply: None,
                    },
                ]
            );
            run(&mut e, "hi");
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            assert!(args.contains(&format!("--session-id {SID} ")), "{args}");
        }

        #[test]
        fn a_missing_cli_ends_the_turn_with_a_plain_error() {
            let dir = scratch("missing");
            let mut e = engine(&dir.join("claude"), &dir);
            let seen = run(&mut e, "hi");
            assert_eq!(seen.len(), 2);
            assert!(
                matches!(&seen[0], AcpEvent::Err(m) if m.starts_with("Couldn't start Claude Code: ")),
                "{seen:?}"
            );
            assert_eq!(
                seen[1],
                AcpEvent::Done {
                    stop_reason: "error".into(),
                    reply: None,
                }
            );
        }

        #[test]
        fn offline_only_never_starts_claude_code() {
            let _off = nyx_core::offline::force_for_thread(true);
            let dir = scratch("offline");
            let cli = fake_cli(&dir, &lines_of(&[&init(SID), OK]));
            let mut e = engine(&cli, &dir);
            let seen = run(&mut e, "secret question");
            assert_eq!(
                seen,
                vec![
                    AcpEvent::Err(OFFLINE_PLAN.to_string()),
                    AcpEvent::Done {
                        stop_reason: "error".into(),
                        reply: None,
                    },
                ]
            );
            assert!(!dir.join("stdin").exists(), "Claude Code started");
            assert!(!dir.join("args").exists(), "Claude Code started");
        }

        #[test]
        fn stop_interrupts_claude_code_and_the_turn_reads_cancelled() {
            let dir = scratch("stop");
            // Like Claude Code: SIGINT ends the turn with an error result.
            let body = format!(
                "{}trap '{}; exit 0' INT\nsleep 20 >/dev/null 2>&1 &\nwait\necho never",
                lines_of(&[&init(SID)]),
                r#"echo '{"type":"result","subtype":"error_during_execution","is_error":true}'"#
            );
            let cli = fake_cli(&dir, &body);
            let cancel = CancelToken::new();
            let mut e = ClaudePlanEngine::new(cli, dir.clone(), cancel.clone(), SteerQueue::new());
            e.session = SID.into();
            let stopper = {
                let cancel = cancel.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(500));
                    cancel.cancel();
                })
            };
            let started = std::time::Instant::now();
            let seen = run(&mut e, "write a long story");
            stopper.join().unwrap();
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{:?}",
                started.elapsed()
            );
            assert_eq!(
                seen.first(),
                Some(&AcpEvent::Ready {
                    session_id: SID.into()
                })
            );
            assert_eq!(
                seen.last(),
                Some(&AcpEvent::Done {
                    stop_reason: "cancelled".into(),
                    reply: None,
                })
            );
            assert!(
                !seen.iter().any(|ev| matches!(ev, AcpEvent::Err(_))),
                "{seen:?}"
            );
            // The interrupted turn still started the session.
            assert_eq!(session_flag(&e.args()).0, "--resume");
        }
        #[test]
        fn a_stop_before_the_turn_starts_sends_nothing() {
            let dir = scratch("early-stop");
            let cli = fake_cli(&dir, &lines_of(&[&init(SID), OK]));
            let cancel = CancelToken::new();
            cancel.cancel();
            let mut e = ClaudePlanEngine::new(cli, dir.clone(), cancel, SteerQueue::new());
            assert_eq!(
                run(&mut e, "hi"),
                vec![AcpEvent::Done {
                    stop_reason: "cancelled".into(),
                    reply: None,
                }]
            );
            assert!(!dir.join("stdin").exists(), "Claude Code never ran");
        }

        #[test]
        fn words_sent_during_a_turn_come_back_before_it_ends() {
            let dir = scratch("steer");
            let body = format!("{}sleep 1\n{}", lines_of(&[&init(SID)]), lines_of(&[OK]));
            let cli = fake_cli(&dir, &body);
            let steer = SteerQueue::new();
            let mut e = ClaudePlanEngine::new(cli, dir.clone(), CancelToken::new(), steer.clone());
            steer.push("left from before");
            let late = {
                let steer = steer.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(300));
                    steer.push("also check b.txt");
                })
            };
            let seen = run(&mut e, "hi");
            late.join().unwrap();
            let shown: Vec<AcpEvent> = seen
                .into_iter()
                .filter(|ev| !matches!(ev, AcpEvent::Usage(_)))
                .collect();
            assert_eq!(
                shown,
                vec![
                    AcpEvent::Unsteered(vec!["left from before".into()]),
                    AcpEvent::Ready {
                        session_id: SID.into()
                    },
                    AcpEvent::Unsteered(vec!["also check b.txt".into()]),
                    AcpEvent::Done {
                        stop_reason: "end_turn".into(),
                        reply: None,
                    },
                ]
            );
        }

        #[test]
        fn a_signed_out_turn_says_so_once_in_plain_words() {
            let dir = scratch("signed-out");
            let cli = fake_cli(
                &dir,
                &lines_of(&[
                    &init(SID),
                    r#"{"type":"assistant","parent_tool_use_id":null,"error":"authentication_failed","message":{"content":[{"type":"text","text":"Invalid API key · Please run /login"}]}}"#,
                    r#"{"type":"result","subtype":"success","is_error":true,"result":"Invalid API key · Please run /login","usage":{}}"#,
                ]),
            );
            let mut e = engine(&cli, &dir);
            e.session = SID.into();
            let errors: Vec<AcpEvent> = run(&mut e, "hi")
                .into_iter()
                .filter(|ev| matches!(ev, AcpEvent::Err(_) | AcpEvent::Done { .. }))
                .collect();
            assert_eq!(
                errors,
                vec![
                    AcpEvent::Err(
                        "Claude Code isn't signed in. In a terminal, run claude auth login, then try again."
                            .into()
                    ),
                    AcpEvent::Done {
                        stop_reason: "error".into(),
                        reply: None,
                    },
                ]
            );
        }

        #[test]
        fn a_session_that_cant_be_resumed_starts_a_new_one_next_time() {
            let dir = scratch("lost-session");
            let cli = fake_cli(
                &dir,
                "echo 'No conversation found with session ID' >&2\nexit 1",
            );
            let mut e = engine(&cli, &dir);
            e.session = SID.into();
            e.started = true;
            let seen = run(&mut e, "hi");
            assert_eq!(
                seen.last(),
                Some(&AcpEvent::Done {
                    stop_reason: "error".into(),
                    reply: None,
                })
            );
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            assert!(args.contains(&format!("--resume {SID} ")), "{args}");
            let next = e.args();
            let (flag, id) = session_flag(&next);
            assert_eq!(flag, "--session-id");
            assert_ne!(id, SID);
        }

        #[test]
        fn a_chatty_stderr_never_stops_the_turn() {
            let dir = scratch("chatty");
            let body = format!(
                "head -c 200000 /dev/zero | tr '\\0' x >&2\n{}",
                lines_of(&[&init(SID), OK])
            );
            let cli = fake_cli(&dir, &body);
            let mut e = engine(&cli, &dir);
            e.session = SID.into();
            assert_eq!(
                run(&mut e, "hi").last(),
                Some(&AcpEvent::Done {
                    stop_reason: "end_turn".into(),
                    reply: None,
                })
            );
        }
        #[test]
        fn each_turn_is_saved_to_the_chat_history_and_a_failed_one_is_not() {
            let dir = scratch("history");
            let _config = crate::perm::ConfigGuard::set(&dir);
            let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"pong"}}}"#;
            let ok = r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":3,"output_tokens":2,"cache_read_input_tokens":40}}"#;
            let cli = fake_cli(&dir, &lines_of(&[&init(SID), delta, ok]));
            let chat = "shell-plan-history";
            let mut e = engine(&cli, &dir).for_chat(chat);
            e.session = SID.into();
            assert_eq!(e.session(), None);
            run(&mut e, "ping");
            assert_eq!(e.session(), Some(SID));

            let info = crate::session::load_session(chat).unwrap();
            assert_eq!(
                crate::session::message_pairs(&info),
                vec![
                    ("user".to_string(), "ping".to_string()),
                    ("assistant".to_string(), "pong".to_string()),
                ]
            );
            assert_eq!(info.model, MODEL);
            assert_eq!(info.meter, METER);
            // Claude's input count leaves out the cached 40; the app's includes them.
            assert_eq!(
                (
                    info.usage.input_tokens,
                    info.usage.output_tokens,
                    info.usage.cached_tokens
                ),
                (43, 2, 40)
            );

            // A turn with no reply leaves the file as it was.
            std::fs::write(&cli, "#!/bin/sh\ncat >/dev/null\nexit 1\n").unwrap();
            run(&mut e, "again");
            let info = crate::session::load_session(chat).unwrap();
            assert_eq!(crate::session::message_pairs(&info).len(), 2);
        }

        #[test]
        fn a_session_from_an_earlier_run_is_resumed() {
            let dir = scratch("resume-saved");
            let cli = fake_cli(&dir, &lines_of(&[&init(SID), OK]));
            let mut e = engine(&cli, &dir);
            e.resume_session(SID);
            run(&mut e, "hi");
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            assert!(args.contains(&format!("--resume {SID} ")), "{args}");
        }
        #[test]
        fn a_turn_is_saved_with_its_thoughts_and_tool_cards_where_they_streamed() {
            let dir = scratch("paragraphs");
            let _config = crate::perm::ConfigGuard::set(&dir);
            let say = |t: &str| {
                format!(
                    r#"{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"{t}"}}}}}}"#
                )
            };
            let think = |t: &str| {
                format!(
                    r#"{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"thinking_delta","thinking":"{t}"}}}}}}"#
                )
            };
            let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Glob","input":{"pattern":"*.txt"}}]}}"#;
            let done = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}"#;
            let cli = fake_cli(
                &dir,
                &lines_of(&[
                    &init(SID),
                    &think("Check the folder."),
                    &say("Let me "),
                    &say("look."),
                    call,
                    done,
                    &think("One match."),
                    &say("One file."),
                    OK,
                ]),
            );
            let chat = "shell-plan-paragraphs";
            let mut e = engine(&cli, &dir).for_chat(chat);
            e.session = SID.into();
            run(&mut e, "how many?");
            let info = crate::session::load_session(chat).unwrap();
            let pair = |role: &str, text: &str| (role.to_string(), text.to_string());
            assert_eq!(
                crate::session::shown_pairs(&info),
                vec![
                    pair("user", "how many?"),
                    pair("thought", "Check the folder."),
                    pair("assistant", "Let me look."),
                    pair("assistant", "Tool Glob\n{\"input\":\"*.txt\"}"),
                    pair("assistant", "Tool result\na.txt"),
                    pair("thought", "One match."),
                    pair("assistant", "One file."),
                ]
            );
            // Reopened, the chat resumes with every call answered.
            let input = crate::session::resume_input(chat).unwrap();
            assert_eq!(
                input
                    .iter()
                    .filter(|i| matches!(i, InputItem::FunctionCallOutput { .. }))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn read_capped_line_handles_invalid_utf8_and_truncates_oversized_lines() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"ok ");
        raw.push(0xff);
        raw.extend_from_slice(b" line\r\n");
        raw.extend_from_slice(b"0123456789abcdef_overflow\n");
        raw.extend_from_slice(b"tail");
        let mut reader = std::io::Cursor::new(raw);
        assert_eq!(
            read_capped_line(&mut reader, 16).unwrap().as_deref(),
            Some("ok \u{fffd} line")
        );
        assert_eq!(
            read_capped_line(&mut reader, 16).unwrap().as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(
            read_capped_line(&mut reader, 16).unwrap().as_deref(),
            Some("tail")
        );
        assert_eq!(read_capped_line(&mut reader, 16).unwrap(), None);
    }
}
