//! Permission gate v0. A soft step runs when someone is here, in Auto and
//! Always alike; nothing asks. The hard floor and rails, Deny rules, Plan/btw
//! read-only and safety refusals stay. With nobody here, Auto refuses a soft
//! step so auto-review can judge it, and Always runs it.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;

use nyx_core::desktop_mcp::{HALT_MSG, LOCK_MSG, OFF_MSG};

use crate::CancelToken;

pub const READ_ONLY_PHASE: &str = "read-only in this phase";

const READONLY: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "lsp",
    "repo_map",
    "board_cards",
    "get_command_or_subagent_output",
    "scheduler_list",
    "search_tool",
    "tool_search",
    "load_tool_schema",
    "skill",
    "todo_write",
    "ask_user_question",
    "report_findings",
    // Saves only the user's own answer; the gate never reads it.
    "preference",
    "diagnose",
    "restore_point",
    "repair_step",
    "local_ai_status",
    "models_check",
    "session_search",
    "mods_search",
    "mods_detail",
    "mods_installed",
    "home_list_entities",
    "home_list_devices",
    "home_get_state",
    "home_list_services",
    // Checks a panel spec for the chat to draw; only on with generative UI.
    "show_panel",
];
const EDIT: &[&str] = &["write", "search_replace"];
const SHELL: &[&str] = &["run_terminal_command"];
const CONTROL: &[&str] = &[
    "kill_command_or_subagent",
    "monitor",
    "scheduler_create",
    "scheduler_delete",
    "connection_add",
    "connection_disable",
    "connection_delete",
    "local_ai_selftest",
    "mods_prepare_install",
    "home_call_service",
    "home_set_power",
    "home_set_level",
    "home_set_color",
    "home_set_temperature",
    "home_unlock",
    "home_lock",
    "home_open_cover",
    "home_close_cover",
    "home_arm",
    "home_disarm",
    "home_run_scene",
    "spawn_subagent",
    "send_subagent_message",
    "merge_subagent_work",
    // Starts one of the person's agents; it meets its own gate inside.
    "message_agent",
    // Runs a saved routine; each of its steps meets this gate on its own.
    "run_routine",
    // Saves the last turn's steps as a routine; it saves no consent.
    "save_routine",
    // Runs a Python script. It runs on its own only where the OS sandbox fully
    // holds it (see `decide_with`); anywhere else it is a soft step like a
    // command.
    "run_tool_script",
    // Apply / undo a diagnose fix plan (attended, system_state).
    "repair_apply",
    "repair_undo",
];
const DESKTOP: &[&str] = &[
    "screenshot",
    "click",
    "move",
    "drag",
    "scroll",
    "type",
    "key",
];
const WEB_FETCH: &str = "web_fetch";
const WEB_SEARCH: &str = "web_search";
const MEDIA: &[&str] = &[
    "image_generate",
    "image_edit",
    "video_generate",
    "video_edit",
    "video_extend",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermMode {
    Auto,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub mode: PermMode,
    pub readonly_session: bool,
    pub attended: bool,
    pub desktop: bool,
}

impl Gate {
    /// Phase 3a behavior: every mutating tool is refused with [`READ_ONLY_PHASE`].
    pub fn phase_readonly() -> Self {
        Self {
            mode: PermMode::Auto,
            readonly_session: true,
            attended: true,
            desktop: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskFlags {
    pub halted: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Run,
    Refuse(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermAnswer {
    Allow,
    Always,
    Deny,
    Cancel,
}

/// Maximum wait time for a native Chat/Code approval card before parking the step.
pub const APPROVAL_WAIT_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waited {
    Answer(PermAnswer),
    Cancelled,
    Halted,
    TimedOut,
}

pub trait PermitWait: Send {
    fn wait(&self, call_id: &str, cancel: &CancelToken, halted: &dyn Fn() -> bool) -> Waited;
    fn drain(&self) {}
    /// False for a host that shows no card: an ask is refused at once.
    fn asks(&self) -> bool {
        true
    }
}

#[derive(Debug)]
pub struct PermitNote {
    pub id: String,
    pub answer: PermAnswer,
}

pub struct PermitInbox {
    rx: Mutex<Receiver<PermitNote>>,
    /// A chat and its helpers share this inbox, so one waiter can read an
    /// answer meant for another. It is kept here for its owner, not dropped.
    parked: Mutex<Vec<PermitNote>>,
    /// Call ids someone waits on now. `drain` keeps their answers.
    waiting: Mutex<Vec<String>>,
    /// Maximum wait duration before [`Waited::TimedOut`] parks the step.
    ttl: Duration,
}

/// Answers kept for other waiters, at most; the oldest goes first.
const PARKED_MAX: usize = 64;

impl PermitInbox {
    pub fn pair() -> (Sender<PermitNote>, Self) {
        let (tx, rx) = std::sync::mpsc::channel();
        let inbox = Self {
            rx: Mutex::new(rx),
            parked: Mutex::new(Vec::new()),
            waiting: Mutex::new(Vec::new()),
            ttl: APPROVAL_WAIT_TTL,
        };
        (tx, inbox)
    }

    #[cfg(test)]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    fn park(&self, note: PermitNote) {
        let mut parked = self.parked.lock().unwrap_or_else(|err| err.into_inner());
        if parked.len() >= PARKED_MAX {
            parked.remove(0);
        }
        parked.push(note);
    }

    fn take_parked(&self, call_id: &str) -> Option<PermAnswer> {
        let mut parked = self.parked.lock().unwrap_or_else(|err| err.into_inner());
        let at = parked.iter().position(|note| note.id == call_id)?;
        Some(parked.remove(at).answer)
    }
}

/// Takes the call id off the waiting list however the wait ends.
struct Waiting<'a>(&'a PermitInbox, String);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut waiting = self.0.waiting.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(at) = waiting.iter().position(|id| *id == self.1) {
            waiting.remove(at);
        }
    }
}

impl PermitWait for PermitInbox {
    /// Drops answers nobody waits on (cards from an earlier turn). A helper
    /// still waiting keeps its answer.
    fn drain(&self) {
        let rx = self.rx.lock().unwrap_or_else(|err| err.into_inner());
        while let Ok(note) = rx.try_recv() {
            self.park(note);
        }
        drop(rx);
        let waiting = self.waiting.lock().unwrap_or_else(|err| err.into_inner());
        self.parked
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .retain(|note| waiting.contains(&note.id));
    }

    fn wait(&self, call_id: &str, cancel: &CancelToken, halted: &dyn Fn() -> bool) -> Waited {
        self.waiting
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(call_id.to_string());
        let _waiting = Waiting(self, call_id.to_string());
        let started = std::time::Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Waited::Cancelled;
            }
            if halted() {
                return Waited::Halted;
            }
            if let Some(answer) = self.take_parked(call_id) {
                return Waited::Answer(answer);
            }
            if started.elapsed() >= self.ttl {
                return Waited::TimedOut;
            }
            let rx = self.rx.lock().unwrap_or_else(|err| err.into_inner());
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(note) if note.id == call_id => return Waited::Answer(note.answer),
                Ok(note) => {
                    drop(rx);
                    self.park(note);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Waited::Cancelled,
            }
        }
    }
}

pub struct ClosedPermits;

impl PermitWait for ClosedPermits {
    fn wait(&self, _call_id: &str, cancel: &CancelToken, halted: &dyn Fn() -> bool) -> Waited {
        if cancel.is_cancelled() {
            return Waited::Cancelled;
        }
        if halted() {
            return Waited::Halted;
        }
        Waited::Answer(PermAnswer::Deny)
    }
}

/// The permits of a host that asks nobody: anything that still waits on a
/// permit is closed at once.
pub struct NoCards;

impl PermitWait for NoCards {
    fn wait(&self, call_id: &str, cancel: &CancelToken, halted: &dyn Fn() -> bool) -> Waited {
        ClosedPermits.wait(call_id, cancel, halted)
    }

    fn asks(&self) -> bool {
        false
    }
}

pub fn is_readonly(name: &str) -> bool {
    READONLY.contains(&name)
}

/// Web search and fetch read the web and change nothing here, so a read-only
/// (Plan / Ask) session may still look things up. They still go through the
/// policy and egress checks.
pub fn is_web_lookup(name: &str) -> bool {
    name == WEB_SEARCH || name == WEB_FETCH
}

/// The terminal command tool.
pub fn is_shell(name: &str) -> bool {
    SHELL.contains(&name)
}

pub fn is_desktop(name: &str) -> bool {
    DESKTOP.contains(&name)
}

pub fn is_media(name: &str) -> bool {
    MEDIA.contains(&name)
}

/// The look-only screenshot ([`crate::tools::LOOK_AT_SCREEN`]).
pub fn is_look(name: &str) -> bool {
    name == crate::tools::LOOK_AT_SCREEN
}

pub fn is_known(name: &str) -> bool {
    is_readonly(name)
        || is_look(name)
        || EDIT.contains(&name)
        || SHELL.contains(&name)
        || CONTROL.contains(&name)
        || is_desktop(name)
        || name == WEB_FETCH
        || name == WEB_SEARCH
        || is_media(name)
        || crate::self_manage::self_tool(name).is_some()
}

/// Every tool name in the lists above, for tests that must cover them all.
#[cfg(test)]
pub(crate) fn native_names() -> Vec<&'static str> {
    [READONLY, EDIT, SHELL, CONTROL, DESKTOP, MEDIA]
        .concat()
        .into_iter()
        .chain([WEB_FETCH, WEB_SEARCH])
        .collect()
}

/// A write refused in a read-only phase, with the way forward.
pub fn readonly_refusal(name: &str) -> String {
    format!(
        "{READ_ONLY_PHASE}: `{name}` is not available. Use read_file, list_dir, grep, glob, \
         web search or a read-only connector tool."
    )
}

pub fn mcp_policy_deny(name: &str) -> String {
    format!("Tool `{name}` was not executed: Denied by permission policy: deny rule on mcp")
}

pub fn unattended_deny(name: &str) -> String {
    let label = if is_desktop(name) || is_look(name) {
        "mcp matching \"nyx-desktop__*\""
    } else if SHELL.contains(&name) || name == "kill_command_or_subagent" || name == "monitor" {
        "bash"
    } else if name == WEB_FETCH {
        "web_fetch"
    } else if name == WEB_SEARCH {
        "web_search"
    } else {
        "edit"
    };
    format!("Tool `{name}` was not executed: Denied by permission policy: deny rule on {label}")
}

/// The line an older chat carries where a person said no on a card.
#[cfg(test)]
pub fn user_rejected(name: &str) -> String {
    format!("User rejected the execution for tool `{name}`")
}

pub fn user_cancelled(name: &str) -> String {
    format!("User cancelled the execution for tool `{name}`")
}

/// Spike-2b: what the steps after a denied hard step in the same batch return.
pub const NOT_EXECUTED: &str = "Not executed: earlier action failed";

/// A tool that needs a folder, and this chat has none.
pub const NO_WORKSPACE: &str = "No workspace in this chat. Pick a folder, then try this again.";

pub fn decide(gate: &Gate, name: &str, latched_always: bool, desk: Option<DeskFlags>) -> Decision {
    decide_in(gate, name, latched_always, desk, false)
}

/// [`decide`]; `strict` refuses a soft step whoever is here (see [`class_of`]).
pub(crate) fn decide_in(
    gate: &Gate,
    name: &str,
    latched_always: bool,
    desk: Option<DeskFlags>,
    strict: bool,
) -> Decision {
    #[cfg(test)]
    if crate::tools::written_stub_known(name) {
        return Decision::Run;
    }
    if is_readonly(name) || crate::self_manage::is_read(name) {
        return Decision::Run;
    }
    if gate.readonly_session && !is_web_lookup(name) {
        return Decision::Refuse(readonly_refusal(name));
    }
    if !is_known(name) {
        return Decision::Refuse(format!("unknown tool `{name}`"));
    }
    if is_look(name) {
        // A look reads the screen and changes nothing, so it needs no desktop
        // control. Halt and a locked screen still stop it. It runs when someone
        // is here, and with nobody here under Always with control on.
        match desk {
            Some(DeskFlags { halted: true, .. }) => {
                return Decision::Refuse((*HALT_MSG).to_string())
            }
            Some(DeskFlags { locked: true, .. }) => return Decision::Refuse(LOCK_MSG.to_string()),
            _ => {}
        }
        if latched_always
            || (!strict && (gate.attended || (gate.desktop && gate.mode == PermMode::Always)))
        {
            return Decision::Run;
        }
        return Decision::Refuse(unattended_deny(name));
    }
    if is_desktop(name) {
        if !gate.desktop {
            return Decision::Refuse((*OFF_MSG).to_string());
        }
        match desk {
            None => return Decision::Refuse((*OFF_MSG).to_string()),
            Some(DeskFlags { halted: true, .. }) => {
                return Decision::Refuse((*HALT_MSG).to_string())
            }
            Some(DeskFlags { locked: true, .. }) => return Decision::Refuse(LOCK_MSG.to_string()),
            Some(_) => {}
        }
    }
    // Order 0.095: drawing never asks. Deny rules and hard classes still stop it.
    if matches!(name, "image_generate" | "image_edit") {
        return Decision::Run;
    }
    // A soft step runs when someone is here, and under Always with nobody
    // here. Unattended Auto refuses it here so auto-review can judge it.
    if latched_always || (!strict && (gate.mode == PermMode::Always || gate.attended)) {
        return Decision::Run;
    }
    Decision::Refuse(unattended_deny(name))
}

/// Gate v0, then the permission engine when a policy is loaded.
/// `decide` itself is unchanged. The native loop calls this.
pub fn decide_with(
    gate: &Gate,
    name: &str,
    arguments: &str,
    latched_always: bool,
    desk: Option<DeskFlags>,
    workspace: &Path,
    policy: Option<&crate::perm::Policy>,
) -> Decision {
    decide_with_in(
        gate,
        name,
        arguments,
        latched_always,
        desk,
        workspace,
        policy,
        false,
    )
}

/// What a step is, whoever is here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Class {
    /// The hard floor, a rail, a Deny rule or the phase refuses it.
    Refused(String),
    /// It runs on a rule of its own: a read, an allow rule or grant, the
    /// sandbox holding a script, a latched Always.
    Runs,
    /// It runs on the mode's say alone: when someone is here, or under
    /// Always. Unattended auto-review and a routine's consent judge these;
    /// the text is the refusal it meets with nobody here.
    Soft(String),
}

/// Sorts a step for the callers that judge soft steps on their own terms
/// (auto-review, a routine's consent). `gate.attended` still decides whether
/// a grant from this chat counts.
#[allow(clippy::too_many_arguments)]
pub fn class_of(
    gate: &Gate,
    name: &str,
    arguments: &str,
    latched_always: bool,
    desk: Option<DeskFlags>,
    workspace: &Path,
    policy: Option<&crate::perm::Policy>,
) -> Class {
    // Physical access asks inside the tool; routines and auto-review never
    // pre-consent to it.
    if crate::harness::hard_class(name, arguments)
        == Some(crate::harness::HardClass::PhysicalAccess)
    {
        return Class::Refused(format!(
            "hard-class {}: {} — asks the person in the tool; routines cannot pre-consent",
            crate::harness::HardClass::PhysicalAccess.as_str(),
            crate::harness::HardClass::PhysicalAccess.label()
        ));
    }
    let present = Gate {
        mode: PermMode::Auto,
        attended: true,
        ..*gate
    };
    if let Decision::Refuse(why) = decide_with(
        &present,
        name,
        arguments,
        latched_always,
        desk,
        workspace,
        policy,
    ) {
        return Class::Refused(why);
    }
    match decide_with_in(
        gate,
        name,
        arguments,
        latched_always,
        desk,
        workspace,
        policy,
        true,
    ) {
        Decision::Run => Class::Runs,
        Decision::Refuse(why) => Class::Soft(why),
    }
}

/// [`decide_with`]; `strict` gives no step a pass on the mode's say: no
/// soft run, no auto-backup or sandbox pass for Auto.
#[allow(clippy::too_many_arguments)]
fn decide_with_in(
    gate: &Gate,
    name: &str,
    arguments: &str,
    latched_always: bool,
    desk: Option<DeskFlags>,
    workspace: &Path,
    policy: Option<&crate::perm::Policy>,
    strict: bool,
) -> Decision {
    let _lap = crate::timing::lap("harness:gate_decide_with");
    // Harness kernel: hard floor + hard class before soft Always / MCP / policy.
    // Access is applied by the cabin when building Gate (Readonly ⇒ desktop=false).
    // The hard floor reads a shell command's relative words from the
    // workspace the shell tool runs it in.
    let step = crate::harness::Step::Tool { name, arguments };
    let outcome = nyx_core::host_safety::in_workspace(workspace, || crate::harness::decide(step));
    let auto_backup_covered = match outcome {
        crate::harness::GateOutcome::Refuse { reason } => {
            return Decision::Refuse(reason);
        }
        crate::harness::GateOutcome::AutoBackup { .. } => {
            if gate.readonly_session {
                return Decision::Refuse(readonly_refusal(name));
            }
            true
        }
        _ => false,
    };
    if let Some(decision) =
        crate::mcp::permission_in(gate, name, arguments, latched_always, policy, strict)
    {
        return decision;
    }
    if name == "monitor" && crate::tasks::monitor_watch_only(arguments) {
        return Decision::Run;
    }
    // Explore is read-only work. It runs in plan mode and while unattended.
    // A general spawn stays on the normal gate, so it is never looser than the parent.
    if crate::subagent::spawn_is_explore(name, arguments) {
        return Decision::Run;
    }
    // A tool script is Python, so it is read-only only where the OS sandbox
    // holds it: writes fenced, the network only through the proxy, secrets
    // hidden. Elsewhere (Windows, the sandbox off, no Landlock) it asks.
    if name == crate::tools::ptc::NAME && crate::tools::ptc::sandbox_holds(workspace) {
        return Decision::Run;
    }
    // A routine's steps each meet this gate inside the run, so starting one
    // asks nothing. Plan mode still refuses it.
    if name == crate::tools::run_routine::NAME && !gate.readonly_session {
        return Decision::Run;
    }
    let base = if auto_backup_covered && !gate.attended && !strict {
        Decision::Run
    } else {
        decide_in(gate, name, latched_always, desk, strict)
    };
    match policy {
        Some(policy) => {
            crate::perm::govern_in(base, gate, name, arguments, workspace, policy, strict)
        }
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::desktop_mcp::{HALT_MSG, LOCK_MSG, OFF_MSG};

    fn gate(mode: PermMode, readonly: bool, attended: bool, desktop: bool) -> Gate {
        Gate {
            mode,
            readonly_session: readonly,
            attended,
            desktop,
        }
    }

    #[test]
    fn a_code_tab_first_turn_runs_cargo_test() {
        // The Code tab's first message runs as Chat (not read-only), with an
        // approvals setting that asks nobody about a soft step.
        let ws = std::path::Path::new("/home/user/my-app");
        let args = r#"{"command":"cargo test"}"#;
        for mode in [PermMode::Always, PermMode::Auto] {
            let code_tab = gate(mode, false, true, false);
            assert_eq!(
                decide_with(
                    &code_tab,
                    "run_terminal_command",
                    args,
                    false,
                    None,
                    ws,
                    None
                ),
                Decision::Run
            );
        }
        // Only a plan-mode turn is read-only, and only it gets this text.
        let plan = gate(PermMode::Always, true, true, false);
        let Decision::Refuse(text) =
            decide_with(&plan, "run_terminal_command", args, false, None, ws, None)
        else {
            panic!("plan mode refuses a command");
        };
        assert!(text.starts_with("read-only in this phase"), "{text}");
    }

    #[test]
    fn show_panel_runs_without_a_card_in_every_mode() {
        // It only checks a panel spec and hands it to the chat: no file, no
        // network, no action. The engine refused it as unknown before.
        let ws = std::path::Path::new("/home/user/my-app");
        let args = r#"{"title":"Linux CI","elements":[{"type":"text","text":"ok"}]}"#;
        for mode in [PermMode::Auto, PermMode::Always] {
            for readonly in [false, true] {
                let g = gate(mode, readonly, true, false);
                assert_eq!(decide(&g, "show_panel", false, None), Decision::Run);
                assert_eq!(
                    decide_with(&g, "show_panel", args, false, None, ws, None),
                    Decision::Run
                );
            }
        }
    }

    #[test]
    fn a_tool_script_asks_where_the_sandbox_does_not_hold_it() {
        // Python can write, delete and reach the network, so with the sandbox
        // off it runs like a command when someone is here, and plan mode and
        // unattended runs refuse it.
        let config = std::env::temp_dir().join(format!("gate-ptc-{}", std::process::id()));
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join(crate::sandbox::CONFIG_NAME),
            "enabled = false\n",
        )
        .unwrap();
        let _pin = crate::perm::ConfigGuard::set(&config);
        let ws = std::path::Path::new("/home/user/my-app");
        let args = r#"{"script":"print(1)"}"#;
        assert!(!crate::tools::ptc::sandbox_holds(ws));
        let decide_ptc = |g: &Gate| decide_with(g, "run_tool_script", args, false, None, ws, None);
        assert_eq!(
            decide_ptc(&gate(PermMode::Auto, false, true, false)),
            Decision::Run
        );
        assert_eq!(
            decide_ptc(&gate(PermMode::Auto, false, true, false)),
            Decision::Run
        );
        assert!(matches!(
            decide_ptc(&gate(PermMode::Auto, true, true, false)),
            Decision::Refuse(_)
        ));
        assert!(matches!(
            decide_ptc(&gate(PermMode::Auto, false, false, false)),
            Decision::Refuse(_)
        ));
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn unattended_and_user_messages_match_the_cli() {
        assert_eq!(
            unattended_deny("write"),
            "Tool `write` was not executed: Denied by permission policy: deny rule on edit"
        );
        assert_eq!(
            unattended_deny("search_replace"),
            "Tool `search_replace` was not executed: Denied by permission policy: deny rule on edit"
        );
        assert_eq!(
            unattended_deny("run_terminal_command"),
            "Tool `run_terminal_command` was not executed: Denied by permission policy: deny rule on bash"
        );
        assert_eq!(
            unattended_deny("click"),
            "Tool `click` was not executed: Denied by permission policy: deny rule on mcp matching \"nyx-desktop__*\""
        );
        assert_eq!(
            unattended_deny("kill_command_or_subagent"),
            "Tool `kill_command_or_subagent` was not executed: Denied by permission policy: deny rule on bash"
        );
        assert_eq!(
            unattended_deny("monitor"),
            "Tool `monitor` was not executed: Denied by permission policy: deny rule on bash"
        );
        assert_eq!(
            unattended_deny("scheduler_create"),
            "Tool `scheduler_create` was not executed: Denied by permission policy: deny rule on edit"
        );
        assert_eq!(
            unattended_deny("scheduler_delete"),
            "Tool `scheduler_delete` was not executed: Denied by permission policy: deny rule on edit"
        );
        assert_eq!(
            user_rejected("write"),
            "User rejected the execution for tool `write`"
        );
        assert_eq!(
            user_cancelled("write"),
            "User cancelled the execution for tool `write`"
        );
    }

    #[test]
    fn auto_mode_runs_a_write_that_used_to_park() {
        let auto = gate(PermMode::Auto, false, true, false);
        assert_eq!(
            decide(&auto, "write", false, None),
            Decision::Run,
            "Auto must run soft edits with no approval card"
        );
        assert_eq!(
            decide(&auto, "run_terminal_command", false, None),
            Decision::Run
        );
        // Plan still refuses.
        assert_eq!(
            decide(
                &gate(PermMode::Auto, false, true, false),
                "write",
                false,
                None
            ),
            Decision::Run
        );
        assert!(matches!(
            decide(
                &gate(PermMode::Auto, true, true, false),
                "write",
                false,
                None
            ),
            Decision::Refuse(_)
        ));
    }

    #[test]
    fn gate_matrix_for_each_mode() {
        for mode in [PermMode::Auto, PermMode::Always] {
            for attended in [true, false] {
                let g = gate(mode, false, attended, false);
                assert_eq!(decide(&g, "read_file", false, None), Decision::Run);
                assert_eq!(decide(&g, "grep", false, None), Decision::Run);
            }
        }

        let ask = gate(PermMode::Auto, false, true, false);
        let auto = gate(PermMode::Auto, false, true, false);
        let always = gate(PermMode::Always, false, true, true);
        assert_eq!(decide(&ask, "write", false, None), Decision::Run);
        assert_eq!(decide(&auto, "search_replace", false, None), Decision::Run);
        assert_eq!(
            decide(&auto, "run_terminal_command", false, None),
            Decision::Run
        );
        assert_eq!(decide(&always, "write", false, None), Decision::Run);
        assert_eq!(decide(&ask, "write", true, None), Decision::Run);
        // Order 0.095: drawing never asks in any mode.
        for mode in [PermMode::Auto, PermMode::Always] {
            let g = gate(mode, false, true, false);
            assert_eq!(decide(&g, "image_generate", false, None), Decision::Run);
            assert_eq!(decide(&g, "image_edit", false, None), Decision::Run);
        }

        let ask_away = gate(PermMode::Auto, false, false, false);
        let auto_away = gate(PermMode::Auto, false, false, false);
        let always_away = gate(PermMode::Always, false, false, false);
        assert_eq!(
            decide(&ask_away, "write", false, None),
            Decision::Refuse(unattended_deny("write"))
        );
        assert_eq!(
            decide(&ask_away, "run_terminal_command", false, None),
            Decision::Refuse(unattended_deny("run_terminal_command"))
        );
        assert_eq!(
            decide(&auto_away, "write", false, None),
            Decision::Refuse(unattended_deny("write"))
        );
        assert_eq!(
            decide(&auto_away, "run_terminal_command", false, None),
            Decision::Refuse(unattended_deny("run_terminal_command"))
        );
        assert_eq!(
            decide(&always_away, "search_replace", false, None),
            Decision::Run
        );

        for mode in [PermMode::Auto, PermMode::Always] {
            for attended in [true, false] {
                let plan = gate(mode, true, attended, true);
                let refused = decide(&plan, "write", false, None);
                match refused {
                    Decision::Refuse(text) => assert!(text.contains(READ_ONLY_PHASE), "{text}"),
                    other => panic!("plan must refuse write, got {other:?}"),
                }
                assert!(matches!(
                    decide(&plan, "screenshot", false, Some(DeskFlags { halted: false, locked: false })),
                    Decision::Refuse(text) if text.contains(READ_ONLY_PHASE)
                ));
            }
        }

        let off = gate(PermMode::Always, false, true, false);
        assert_eq!(
            decide(&off, "screenshot", false, None),
            Decision::Refuse((*OFF_MSG).into())
        );
        assert_eq!(
            decide(&off, "type", false, None),
            Decision::Refuse((*OFF_MSG).into())
        );

        let on = gate(PermMode::Always, false, true, true);
        assert_eq!(
            decide(
                &on,
                "screenshot",
                false,
                Some(DeskFlags {
                    halted: true,
                    locked: false
                })
            ),
            Decision::Refuse((*HALT_MSG).into())
        );
        assert_eq!(
            decide(
                &on,
                "screenshot",
                false,
                Some(DeskFlags {
                    halted: false,
                    locked: true
                })
            ),
            Decision::Refuse(LOCK_MSG.into())
        );
        assert_eq!(
            decide(
                &on,
                "key",
                false,
                Some(DeskFlags {
                    halted: false,
                    locked: false
                })
            ),
            Decision::Run
        );
        assert_eq!(
            decide(&on, "screenshot", false, None),
            Decision::Refuse((*OFF_MSG).into())
        );

        let ask_desk = gate(PermMode::Auto, false, true, true);
        assert_eq!(
            decide(
                &ask_desk,
                "click",
                false,
                Some(DeskFlags {
                    halted: false,
                    locked: false
                })
            ),
            Decision::Run
        );
        assert_eq!(
            decide(
                &gate(PermMode::Auto, false, false, true),
                "screenshot",
                false,
                Some(DeskFlags {
                    halted: false,
                    locked: false
                })
            ),
            Decision::Refuse(unattended_deny("screenshot"))
        );
    }

    #[test]
    fn a_look_at_the_screen_needs_no_desktop_control_but_asks() {
        let look = crate::tools::LOOK_AT_SCREEN;
        let free = Some(DeskFlags {
            halted: false,
            locked: false,
        });
        // Control off, attended: every mode runs it.
        assert_eq!(
            decide(&gate(PermMode::Auto, false, true, false), look, false, free),
            Decision::Run
        );
        assert_eq!(
            decide(
                &gate(PermMode::Always, false, true, false),
                look,
                false,
                free
            ),
            Decision::Run
        );
        assert_eq!(
            decide(&gate(PermMode::Auto, false, true, false), look, false, free),
            Decision::Run
        );
        // Always chosen on its card, or control on with Always: it runs.
        assert_eq!(
            decide(&gate(PermMode::Auto, false, true, false), look, true, free),
            Decision::Run
        );
        assert_eq!(
            decide(
                &gate(PermMode::Always, false, true, true),
                look,
                false,
                free
            ),
            Decision::Run
        );
        // Nobody there: refused under Always (control off) and Auto.
        assert_eq!(
            decide(
                &gate(PermMode::Always, false, false, false),
                look,
                false,
                free
            ),
            Decision::Refuse(unattended_deny(look))
        );
        assert_eq!(
            decide(
                &gate(PermMode::Auto, false, false, false),
                look,
                false,
                free
            ),
            Decision::Refuse(unattended_deny(look))
        );
        // Halt and a locked screen still stop it; plan mode refuses it.
        assert_eq!(
            decide(
                &gate(PermMode::Auto, false, true, false),
                look,
                true,
                Some(DeskFlags {
                    halted: true,
                    locked: false
                })
            ),
            Decision::Refuse((*HALT_MSG).into())
        );
        assert_eq!(
            decide(
                &gate(PermMode::Auto, false, true, false),
                look,
                true,
                Some(DeskFlags {
                    halted: false,
                    locked: true
                })
            ),
            Decision::Refuse(LOCK_MSG.into())
        );
        assert!(matches!(
            decide(&gate(PermMode::Always, true, true, true), look, true, free),
            Decision::Refuse(text) if text.contains(READ_ONLY_PHASE)
        ));
    }

    #[test]
    fn a_hard_send_runs_on_its_rail_under_always() {
        let always = gate(PermMode::Always, false, true, true);
        assert_eq!(
            decide_with(
                &always,
                "hard_send_stub",
                "{}",
                true,
                None,
                Path::new("."),
                None
            ),
            Decision::Refuse("send rail: this send goes out where Nyx Agent can't hold it for Undo, count it or check its recipient; send it with a connector's send tool".into())
        );
        // A connector's delete has no rail and nothing can back it up: the
        // backup rail refuses it. Nothing asks.
        assert_eq!(
            decide_with(
                &always,
                "drive__delete_file",
                "{}",
                true,
                None,
                Path::new("."),
                None
            ),
            Decision::Refuse(crate::harness::BACKUP_RAIL.into())
        );
        let away = gate(PermMode::Always, false, false, true);
        assert_eq!(
            decide_with(&away, "hard_send_stub", "{}", true, None, Path::new("."), None),
            Decision::Refuse("send rail: this send goes out where Nyx Agent can't hold it for Undo, count it or check its recipient; send it with a connector's send tool".into())
        );
        // Soft write under Always still runs: the gate only tightens hard class.
        assert_eq!(
            decide_with(
                &always,
                "write",
                r#"{"path":"a.txt","contents":"x"}"#,
                true,
                None,
                Path::new("."),
                None
            ),
            Decision::Run
        );
    }

    /// A task moved to this computer's model after an online refusal keeps
    /// every rail: the gate reads the step, never which model wrote it.
    #[test]
    fn a_refused_task_on_the_local_model_still_hits_the_send_rail_and_hard_floor() {
        let _local = crate::route::live::StepOnDeviceForTests::set(true);
        crate::route::refusal_retry::hold("gate-refusal-local");
        assert!(crate::route::refusal_retry::held("gate-refusal-local"));
        let always = gate(PermMode::Always, false, true, true);
        assert_eq!(
            decide_with(&always, "hard_send_stub", "{}", true, None, Path::new("."), None),
            Decision::Refuse("send rail: this send goes out where Nyx Agent can't hold it for Undo, count it or check its recipient; send it with a connector's send tool".into())
        );
        assert_eq!(
            decide_with(
                &always,
                "drive__delete_file",
                "{}",
                true,
                None,
                Path::new("."),
                None
            ),
            Decision::Refuse(crate::harness::BACKUP_RAIL.into())
        );
        assert_eq!(
            decide_with(
                &always,
                "run_terminal_command",
                r#"{"command":"rm -rf /"}"#,
                true,
                None,
                Path::new("."),
                None,
            ),
            Decision::Refuse("hard floor: rm -rf /".into())
        );
        crate::route::refusal_retry::release("gate-refusal-local");
    }

    #[test]
    fn hard_floor_refuses_without_ask() {
        let always = gate(PermMode::Always, false, true, true);
        let d = decide_with(
            &always,
            "run_terminal_command",
            r#"{"command":"rm -rf /"}"#,
            true,
            None,
            Path::new("."),
            None,
        );
        assert_eq!(d, Decision::Refuse("hard floor: rm -rf /".into()));
    }

    fn note(id: &str, answer: PermAnswer) -> PermitNote {
        PermitNote {
            id: id.into(),
            answer,
        }
    }

    #[test]
    fn two_waiters_on_one_inbox_each_get_their_own_answer() {
        let (tx, inbox) = PermitInbox::pair();
        let inbox = std::sync::Arc::new(inbox);
        let cancel = CancelToken::new();
        let waiter = |id: &'static str| {
            let inbox = std::sync::Arc::clone(&inbox);
            let cancel = cancel.clone();
            std::thread::spawn(move || inbox.wait(id, &cancel, &|| false))
        };
        let a = waiter("helper-a");
        let b = waiter("helper-b");
        while inbox.waiting.lock().unwrap().len() < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        tx.send(note("helper-b", PermAnswer::Deny)).unwrap();
        tx.send(note("helper-a", PermAnswer::Allow)).unwrap();
        assert_eq!(a.join().unwrap(), Waited::Answer(PermAnswer::Allow));
        assert_eq!(b.join().unwrap(), Waited::Answer(PermAnswer::Deny));
        assert!(inbox.waiting.lock().unwrap().is_empty());
    }

    /// AC-2: an Allow meant for worker A never unlocks worker B's wait, and a
    /// hard Send still refuses under Always for both workers.
    #[test]
    fn approval_for_worker_a_does_not_let_worker_b_run_a_hard_call() {
        let (tx, inbox) = PermitInbox::pair();
        let inbox = std::sync::Arc::new(inbox.with_ttl(Duration::from_millis(80)));
        let cancel = CancelToken::new();
        let inbox_b = std::sync::Arc::clone(&inbox);
        let cancel_b = cancel.clone();
        let b = std::thread::spawn(move || inbox_b.wait("worker-b-send", &cancel_b, &|| false));
        while inbox.waiting.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        // An Allow for worker A arrives while B waits: B must not take it.
        tx.send(note("worker-a-send", PermAnswer::Allow)).unwrap();
        assert_eq!(b.join().unwrap(), Waited::TimedOut);
        assert!(
            inbox
                .parked
                .lock()
                .unwrap()
                .iter()
                .any(|n| n.id == "worker-a-send" && n.answer == PermAnswer::Allow),
            "worker A's Allow stays parked for A, not consumed by B"
        );

        let always = gate(PermMode::Always, false, true, true);
        let send_refuse = Decision::Refuse(
            "send rail: this send goes out where Nyx Agent can't hold it for Undo, count it or check its recipient; send it with a connector's send tool"
                .into(),
        );
        // Even with Always latched, neither worker's hard Send runs.
        for _worker in ["worker-a", "worker-b"] {
            assert_eq!(
                decide_with(
                    &always,
                    "hard_send_stub",
                    "{}",
                    true,
                    None,
                    Path::new("."),
                    None
                ),
                send_refuse
            );
            assert_eq!(
                decide_with(
                    &always,
                    "drive__delete_file",
                    "{}",
                    true,
                    None,
                    Path::new("."),
                    None
                ),
                Decision::Refuse(crate::harness::BACKUP_RAIL.into())
            );
        }
    }

    #[test]
    fn drain_drops_stale_answers_but_keeps_a_waiting_helpers() {
        let (tx, inbox) = PermitInbox::pair();
        inbox.waiting.lock().unwrap().push("helper".into());
        tx.send(note("old-card", PermAnswer::Allow)).unwrap();
        tx.send(note("helper", PermAnswer::Always)).unwrap();
        inbox.drain();
        inbox.waiting.lock().unwrap().clear();
        let cancel = CancelToken::new();
        assert_eq!(
            inbox.wait("helper", &cancel, &|| false),
            Waited::Answer(PermAnswer::Always)
        );
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let gave_up = || tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 3;
        assert_eq!(inbox.wait("old-card", &cancel, &gave_up), Waited::Halted);
    }

    #[test]
    fn permit_inbox_wait_times_out_at_ttl_instead_of_hanging() {
        let (_tx, inbox) = PermitInbox::pair();
        let inbox = inbox.with_ttl(Duration::from_millis(25));
        let cancel = CancelToken::new();
        assert_eq!(
            inbox.wait("pending-card", &cancel, &|| false),
            Waited::TimedOut
        );
    }

    #[test]
    fn a_merge_request_always_asks_and_is_refused_when_nobody_can_answer() {
        let call = r#"{"work":"mb3x9k2a-7q1z"}"#;
        let ws = Path::new("/home/user/my-app");
        let ask = |gate: &Gate, latched: bool| {
            decide_with(gate, "merge_subagent_work", call, latched, None, ws, None)
        };
        // Attended, it runs; Auto and Always run behind MergeWork auto-backup.
        assert_eq!(
            ask(&gate(PermMode::Auto, false, true, false), false),
            Decision::Run
        );
        for mode in [PermMode::Auto, PermMode::Always] {
            assert_eq!(ask(&gate(mode, false, true, false), false), Decision::Run);
            assert_eq!(ask(&gate(mode, false, true, false), true), Decision::Run);
        }
        assert_eq!(
            ask(&gate(PermMode::Always, false, false, false), true),
            Decision::Run
        );
        assert_eq!(
            ask(&gate(PermMode::Always, true, true, false), true),
            Decision::Refuse(
                "read-only in this phase: `merge_subagent_work` is not available. Use \
                 read_file, list_dir, grep, glob, web search or a read-only connector \
                 tool."
                    .into()
            )
        );
        assert!(is_known("merge_subagent_work"));
        assert!(!is_readonly("merge_subagent_work"));
    }

    #[test]
    fn an_agents_own_push_and_pr_run_on_the_ship_rail_attended_or_not() {
        let ws = Path::new("/home/user/my-app");
        let run = |gate: &Gate, cmd: &str, latched: bool| {
            let call = serde_json::json!({ "command": cmd }).to_string();
            decide_with(gate, "run_terminal_command", &call, latched, None, ws, None)
        };
        // A push to a named work branch and a PR carry no hard card: in every
        // mode, attended or not, each gets what a plain commit gets from the
        // person's own permission mode, and Always runs them unattended.
        for mode in [PermMode::Auto, PermMode::Always] {
            for attended in [true, false] {
                for latched in [true, false] {
                    let commit = run(
                        &gate(mode, false, attended, false),
                        "git commit -m x",
                        latched,
                    );
                    for cmd in [
                        "git -C . push origin x",
                        "gh pr create --fill",
                        "gh pr merge 3",
                    ] {
                        assert_eq!(
                            run(&gate(mode, false, attended, false), cmd, latched),
                            commit,
                            "{mode:?} attended={attended} latched={latched}: {cmd}"
                        );
                    }
                }
            }
        }
        for cmd in [
            "git -C . push origin x",
            "gh pr create --fill",
            "gh pr merge 3",
        ] {
            assert_eq!(
                run(&gate(PermMode::Always, false, false, false), cmd, false),
                Decision::Run,
                "{cmd}"
            );
            assert_eq!(
                run(&gate(PermMode::Auto, false, true, false), cmd, false),
                Decision::Run,
                "{cmd}"
            );
        }
        // A push with no named branch is refused with what to do instead.
        assert_eq!(
            run(
                &gate(PermMode::Always, false, false, false),
                "git push",
                true
            ),
            Decision::Refuse("ship rail: name the branch: `git push <remote> <branch>`".into())
        );
        assert_eq!(
            run(
                &gate(PermMode::Always, true, true, false),
                "git push origin x",
                true
            ),
            Decision::Refuse(
                "read-only in this phase: `run_terminal_command` is not available. Use \
                 read_file, list_dir, grep, glob, web search or a read-only connector \
                 tool."
                    .into()
            )
        );
        // A plain commit stays on the soft gate: Always runs it.
        assert_eq!(
            run(
                &gate(PermMode::Always, false, true, false),
                "git commit -m x",
                true
            ),
            Decision::Run
        );
    }
}
