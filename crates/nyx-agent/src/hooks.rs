// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Hook discovery and the sync runner.
//!
//! A hook can deny or ask. It cannot turn a gate deny or ask into allow.
//! A timeout kills the process tree and is no decision, so a PreToolUse
//! timeout leaves the gate's choice in place.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::gate::Decision;
use crate::skills::clip_chars;

const CONTEXT_CAP: usize = 2_000;
const REASON_CAP: usize = 500;
const RESPONSE_CAP: usize = 8_000;
/// Where a plugin hook finds its plugin's folder.
const PLUGIN_ROOT_VARS: [&str; 2] = ["CLAUDE_PLUGIN_ROOT", "GROK_PLUGIN_ROOT"];
const MAX_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookOrigin {
    User,
    Project,
    Plugin,
}

impl HookOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Plugin => "plugin",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookInfo {
    pub event: String,
    pub matcher: String,
    pub command: String,
    pub kind: String,
    pub origin: HookOrigin,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Command,
    Http,
}

#[derive(Debug, Clone)]
struct Loaded {
    event: String,
    matcher: String,
    command: String,
    kind: Kind,
    timeout: Duration,
    origin: HookOrigin,
    path: PathBuf,
    source_dir: PathBuf,
    env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    None,
    Allow { context: String },
    Ask { reason: String, context: String },
    Deny { reason: String },
}

pub struct ToolHook<'a> {
    pub session: &'a str,
    pub workspace: &'a Path,
    pub decision: Decision,
    pub name: &'a str,
    pub arguments: &'a str,
    pub tool_use_id: &'a str,
}

pub struct ToolConstraint {
    pub decision: Decision,
    pub context: String,
}

pub enum PromptHook {
    Continue { context: String },
    Block { reason: String },
}

struct Installed {
    hooks: Vec<Loaded>,
    /// Context from SessionStart hooks, until the first prompt takes it.
    start_context: String,
}

pub struct HookGuard {
    session: String,
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        if self.session.is_empty() {
            return;
        }
        sessions().remove(&self.session);
    }
}

fn info(hook: Loaded) -> HookInfo {
    HookInfo {
        event: hook.event,
        matcher: hook.matcher,
        command: hook.command,
        kind: match hook.kind {
            Kind::Command => "command".to_string(),
            Kind::Http => "http".to_string(),
        },
        origin: hook.origin,
        path: hook.path,
    }
}

pub fn discover_hooks(
    workspace: &Path,
    home: Option<&Path>,
    plugin_dirs: &[PathBuf],
) -> Vec<HookInfo> {
    load_all(workspace, home, plugin_dirs)
        .into_iter()
        .map(info)
        .collect()
}

/// Whether a turn runs a listed hook, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HookRun {
    Runs,
    /// A project hook in a folder that isn't trusted.
    WaitsForTrust,
    /// The runners only run command hooks.
    Http,
    /// Its matcher doesn't compile, so it matches no tool.
    BadMatcher,
    /// Nothing fires its event (kept for listing compatibility).
    NotFired,
    /// Its event only ever sends subjects its matcher misses.
    NeverMatches,
}

/// The only subjects these events fire with: `on_session_start` from
/// events.rs, `on_compact`, `on_run_end` (StopFailure, StopCancelled: the
/// run's `EndCause::as_str`),
/// `on_pre_llm_call`, `on_hold_stream`, and `on_session_delete` from run.rs /
/// session.rs. Keep in step with those callers. Notification's one subject
/// was a permission prompt, and nothing prompts any more.
const FIXED_SUBJECTS: &[(&str, &[&str])] = &[
    ("SessionStart", &["startup"]),
    ("SessionEnd", &["delete"]),
    ("PreCompact", &[""]),
    ("PostCompact", &[""]),
    ("PreLlmCall", &[""]),
    ("HoldStream", &[""]),
    ("Notification", &["permission_prompt"]),
    ("StopFailure", &["error", "verification_exhausted"]),
    (
        "StopCancelled",
        &[
            "turn_cap",
            "stalled",
            "stall_blocked",
            "repeat_cut",
            "cut_off_streak",
            "bad_arguments",
            "edit_missed",
            "denial_breaker",
            "schema_gave_up",
            "search_gave_up",
            "out_of_time",
            "cancelled",
            "halted",
        ],
    ),
];

fn run_state(hook: &Loaded, attached: bool) -> HookRun {
    let fixed = FIXED_SUBJECTS
        .iter()
        .find(|(event, _)| *event == hook.event)
        .map(|(_, subjects)| *subjects);
    if hook.kind != Kind::Command {
        HookRun::Http
    } else if !matcher_compiles(hook) {
        HookRun::BadMatcher
    } else if fixed.is_some_and(|subjects| !matcher_ok(hook, &hook.event, subjects)) {
        HookRun::NeverMatches
    } else if attached {
        HookRun::Runs
    } else {
        HookRun::WaitsForTrust
    }
}

/// What a chat in `workspace` attaches, then this folder's project hooks
/// that wait for trust. A waiting hook that repeats an attached one is left
/// out, so each row names the file a turn really reads it from. Call with
/// the config pinned: trust is read from it.
pub fn hooks_by_trust(
    workspace: &Path,
    home: Option<&Path>,
    plugin_dirs: &[PathBuf],
) -> Vec<(HookInfo, HookRun)> {
    let raw = load_raw(workspace, home, plugin_dirs);
    let (runs, waiting) = if folder_trusted(workspace) {
        (dedupe(raw), Vec::new())
    } else {
        let (project, rest): (Vec<Loaded>, Vec<Loaded>) = raw
            .into_iter()
            .partition(|hook| hook.origin == HookOrigin::Project);
        let runs = dedupe(rest);
        let keys: std::collections::BTreeSet<String> = runs.iter().map(hook_key).collect();
        let waiting = dedupe(project)
            .into_iter()
            .filter(|hook| !keys.contains(&hook_key(hook)))
            .collect();
        (runs, waiting)
    };
    runs.into_iter()
        .map(|hook| (true, hook))
        .chain(waiting.into_iter().map(|hook| (false, hook)))
        .map(|(attached, hook)| {
            let state = run_state(&hook, attached);
            (info(hook), state)
        })
        .collect()
}

pub fn attach(session: &str, workspace: &Path, _attended: bool) -> HookGuard {
    let hooks = attachable(
        workspace,
        nyx_core::user_home().as_deref(),
        &crate::plugins::hook_paths(workspace),
    );
    install(session, hooks)
}

/// The hooks a chat in `workspace` runs. Untrusted project hooks go before
/// duplicates are merged, so a folder that repeats a plugin's hook cannot
/// take its place and then be dropped with it.
fn attachable(workspace: &Path, home: Option<&Path>, plugin_dirs: &[PathBuf]) -> Vec<Loaded> {
    dedupe(runnable(
        load_raw(workspace, home, plugin_dirs),
        folder_trusted(workspace),
    ))
}

/// Project hooks come from the repository, so they only run once this folder is
/// trusted (as the Grok CLI gates repo-local config behind folder trust). User
/// hooks always run.
fn runnable(hooks: Vec<Loaded>, trusted: bool) -> Vec<Loaded> {
    hooks
        .into_iter()
        .filter(|hook| trusted || hook.origin != HookOrigin::Project)
        .collect()
}

pub(crate) const TRUST_FILE: &str = "trusted_folders.json";

fn trust_key(workspace: &Path) -> String {
    fs::canonicalize(workspace)
        .unwrap_or_else(|_| workspace.to_path_buf())
        .display()
        .to_string()
}

fn trusted_list() -> Vec<String> {
    let path = crate::perm::config_dir().join(TRUST_FILE);
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

fn save_trusted(list: &[String]) -> Result<(), String> {
    let dir = crate::perm::config_dir();
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let body = serde_json::to_string_pretty(list).map_err(|err| err.to_string())?;
    let tmp = dir.join(format!("{TRUST_FILE}.tmp"));
    fs::write(&tmp, body).map_err(|err| err.to_string())?;
    fs::rename(&tmp, dir.join(TRUST_FILE)).map_err(|err| err.to_string())
}

/// `true` when this folder's project hooks may run on the native engine.
pub fn folder_trusted(workspace: &Path) -> bool {
    let key = trust_key(workspace);
    trusted_list().contains(&key)
}

/// Record (or drop) trust for this folder's project hooks. The user's home and the
/// filesystem root are refused: trusting them would trust every repository below.
pub fn set_folder_trust(workspace: &Path, trusted: bool) -> Result<(), String> {
    let key = trust_key(workspace);
    let path = Path::new(&key);
    if trusted {
        let home = nyx_core::user_home()
            .map(|home| trust_key(&home))
            .unwrap_or_default();
        if path.parent().is_none() || key == home || !path.is_absolute() {
            return Err("refusing to trust the home folder or the filesystem root".into());
        }
    }
    let mut list = trusted_list();
    list.retain(|item| *item != key);
    if trusted {
        list.push(key);
    }
    save_trusted(&list)
}

/// A test hook command that prints `json` (and exits with `exit`), in the shell the
/// hook runner uses on this platform: `sh -c` on Unix, PowerShell on Windows.
#[cfg(test)]
pub(crate) fn test_echo(json: &str, exit: Option<i32>) -> String {
    let tail = exit
        .map(|code| format!("; exit {code}"))
        .unwrap_or_default();
    if cfg!(windows) {
        format!("Write-Output '{json}'{tail}")
    } else {
        format!("printf '%s\\n' '{json}'{tail}")
    }
}

#[cfg(test)]
pub struct TestHook {
    pub event: String,
    pub matcher: String,
    pub command: String,
    pub timeout: Duration,
    pub source_dir: PathBuf,
}

#[cfg(test)]
pub fn install_test_hooks(session: &str, hooks: Vec<TestHook>) -> HookGuard {
    let loaded = hooks
        .into_iter()
        .map(|hook| Loaded {
            event: canonical_event(&hook.event)
                .unwrap_or("PreToolUse")
                .to_string(),
            matcher: hook.matcher,
            command: hook.command,
            kind: Kind::Command,
            timeout: hook.timeout,
            origin: HookOrigin::Project,
            path: hook.source_dir.join("test.json"),
            source_dir: hook.source_dir,
            env: Vec::new(),
        })
        .collect();
    install(session, loaded)
}

pub fn constrain_tool(hook: ToolHook<'_>) -> ToolConstraint {
    let subjects = tool_subjects(hook.name);
    let refs: Vec<&str> = subjects.iter().map(String::as_str).collect();
    let found = hooks_matching(root(hook.session), "PreToolUse", &refs);
    let cwd = hook.workspace.display().to_string();
    let body = payload(
        "PreToolUse",
        hook.session,
        &cwd,
        hook.name,
        hook.arguments,
        hook.tool_use_id,
        false,
        "",
    );
    let env = identity_env("PreToolUse", hook.session, &cwd, hook.name, hook.arguments);
    let verdict = run_chain_closed(&found, hook.workspace, body.as_bytes(), &env);
    apply_tighten(hook.decision, verdict)
}

/// Whether the session has a hook that sees or steers a whole turn (prompt
/// submit, stop, after a tool). An instant answer can't honor those, so such a
/// session's turns go to the model.
pub fn has_turn_hooks(session: &str) -> bool {
    const TURN: &[&str] = &[
        "UserPromptSubmit",
        "PreLlmCall",
        "HoldStream",
        "Stop",
        "PostToolUse",
        "PostToolUseFailure",
    ];
    sessions().get(session).is_some_and(|i| {
        !i.start_context.is_empty() || i.hooks.iter().any(|h| TURN.contains(&h.event.as_str()))
    })
}

/// Runs the prompt hooks. Context SessionStart hooks left goes ahead of
/// theirs, on the first prompt that gets through.
pub fn on_user_prompt(session: &str, workspace: &Path, text: &str) -> PromptHook {
    match prompt_hooks(session, workspace, text) {
        PromptHook::Continue { context } => {
            let mut all = sessions()
                .get_mut(session)
                .map(|i| std::mem::take(&mut i.start_context))
                .unwrap_or_default();
            if all.is_empty() {
                return PromptHook::Continue { context };
            }
            push_note(&mut all, &context);
            PromptHook::Continue { context: all }
        }
        blocked => blocked,
    }
}

fn prompt_hooks(session: &str, workspace: &Path, text: &str) -> PromptHook {
    let found = hooks_matching(session, "UserPromptSubmit", &[text]);
    if found.is_empty() {
        return PromptHook::Continue {
            context: String::new(),
        };
    }
    let cwd = workspace.display().to_string();
    let body = payload("UserPromptSubmit", session, &cwd, "", "", "", false, text);
    let env = identity_env("UserPromptSubmit", session, &cwd, "", "");
    match run_chain(&found, workspace, body.as_bytes(), &env, true) {
        Verdict::Deny { reason } => PromptHook::Block {
            reason: fallback(reason),
        },
        Verdict::Allow { context } | Verdict::Ask { context, .. } => {
            PromptHook::Continue { context }
        }
        Verdict::None => PromptHook::Continue {
            context: String::new(),
        },
    }
}

/// Before the model request for a turn. May inject context or block the call.
pub fn on_pre_llm_call(session: &str, workspace: &Path, model: &str) -> PromptHook {
    let found = hooks_matching(session, "PreLlmCall", &[""]);
    if found.is_empty() {
        return PromptHook::Continue {
            context: String::new(),
        };
    }
    let cwd = workspace.display().to_string();
    let body = payload("PreLlmCall", session, &cwd, "", "", "", false, model);
    let env = identity_env("PreLlmCall", session, &cwd, "", "");
    match run_chain(&found, workspace, body.as_bytes(), &env, true) {
        Verdict::Deny { reason } => PromptHook::Block {
            reason: fallback(reason),
        },
        Verdict::Allow { context } | Verdict::Ask { context, .. } => {
            PromptHook::Continue { context }
        }
        Verdict::None => PromptHook::Continue {
            context: String::new(),
        },
    }
}

/// Whether text deltas should wait until the stream finishes before leaving
/// the cabin. A hook that prints `{"hold":true}` holds; anything else
/// streams live. A failed or timed-out hook does not hold.
pub fn on_hold_stream(session: &str, workspace: &Path) -> bool {
    let found = hooks_matching(session, "HoldStream", &[""]);
    if found.is_empty() {
        return false;
    }
    let cwd = workspace.display().to_string();
    let body = payload("HoldStream", session, &cwd, "", "", "", false, "");
    let env = identity_env("HoldStream", session, &cwd, "", "");
    for hook in &found {
        if hook.kind != Kind::Command {
            continue;
        }
        let merged = merge_env(&hook.env, &env);
        let Ok(proc) = crate::tools::shell::run_hook_command(
            workspace,
            &hook.command,
            body.as_bytes(),
            &merged,
            hook.timeout,
            &hook.source_dir,
        ) else {
            continue;
        };
        // A hook that failed (non-zero exit) or timed out does not hold, even
        // when it printed `{"hold":true}` before it failed.
        if proc.timed_out || proc.exit_code != Some(0) {
            continue;
        }
        if let Some(value) = extract_json(&proc.stdout) {
            if value.get("hold").and_then(|v| v.as_bool()) == Some(true) {
                return true;
            }
        }
    }
    false
}

/// Runs the SessionStart hooks and keeps the context each one returns for
/// [`on_user_prompt`]. A SessionStart hook can't stop the session.
pub fn on_session_start(session: &str, workspace: &Path, source: &str) {
    let event = "SessionStart";
    let found = hooks_matching(session, event, &[source]);
    if found.is_empty() {
        return;
    }
    let cwd = workspace.display().to_string();
    let body = payload(event, session, &cwd, "", "", "", false, source);
    let env = identity_env(event, session, &cwd, "", "");
    let mut all = String::new();
    for hook in &found {
        match run_chain(
            std::slice::from_ref(hook),
            workspace,
            body.as_bytes(),
            &env,
            false,
        ) {
            Verdict::Allow { context } | Verdict::Ask { context, .. } => {
                push_note(&mut all, &context)
            }
            Verdict::Deny { .. } | Verdict::None => {}
        }
    }
    if let Some(installed) = sessions().get_mut(session) {
        installed.start_context = all;
    }
}

/// A session file is about to go away (`on_session_delete` / SessionEnd).
pub fn on_session_delete(session: &str, workspace: &Path) {
    observe(session, workspace, "SessionEnd", "delete", "", "", false);
}

pub fn on_subagent_start(session: &str, workspace: &Path, name: &str) {
    observe(session, workspace, "SubagentStart", name, "", "", false);
}

/// A helper is about to stop. `Some(reason)` is a hook's block: the helper
/// goes on once with that reason. `active` is set on that second stop, so a
/// hook can't hold a helper forever.
pub fn on_subagent_stop(
    session: &str,
    workspace: &Path,
    name: &str,
    active: bool,
) -> Option<String> {
    fire_stop(session, workspace, "SubagentStop", active, name)
}

pub fn on_stop(
    session: &str,
    workspace: &Path,
    event: &str,
    stop_hook_active: bool,
) -> Option<String> {
    fire_stop(session, workspace, event, stop_hook_active, "")
}

/// [`on_stop`] at a run's end with its cause (`stalled`, `repeat_cut`) as the
/// matcher subject, so a `StopCancelled` hook can match one cause. Never asks
/// for more: the run is already over.
pub fn on_run_end(session: &str, workspace: &Path, event: &str, cause: &str) -> Option<String> {
    fire_stop(session, workspace, event, true, cause)
}

pub fn on_compact(session: &str, workspace: &Path, pre: bool) {
    let event = if pre { "PreCompact" } else { "PostCompact" };
    observe(session, workspace, event, "", "", "", false);
}

pub fn on_permission_denied(
    session: &str,
    workspace: &Path,
    name: &str,
    arguments: &str,
    tool_use_id: &str,
) {
    let subjects = tool_subjects(name);
    let refs: Vec<&str> = subjects.iter().map(String::as_str).collect();
    let found = hooks_matching(root(session), "PermissionDenied", &refs);
    if found.is_empty() {
        return;
    }
    let cwd = workspace.display().to_string();
    let body = payload(
        "PermissionDenied",
        session,
        &cwd,
        name,
        arguments,
        tool_use_id,
        false,
        "",
    );
    let env = identity_env("PermissionDenied", session, &cwd, name, arguments);
    let _ = run_chain(&found, workspace, body.as_bytes(), &env, false);
}

pub fn after_tool(
    session: &str,
    workspace: &Path,
    name: &str,
    arguments: &str,
    tool_use_id: &str,
    failed: bool,
    output: &str,
) -> String {
    let event = if failed {
        "PostToolUseFailure"
    } else {
        "PostToolUse"
    };
    let subjects = tool_subjects(name);
    let refs: Vec<&str> = subjects.iter().map(String::as_str).collect();
    let found = hooks_matching(root(session), event, &refs);
    if found.is_empty() {
        return String::new();
    }
    let cwd = workspace.display().to_string();
    let mut body = payload_value(
        event,
        session,
        &cwd,
        name,
        arguments,
        tool_use_id,
        false,
        "",
    );
    let response = clip_chars(output, RESPONSE_CAP);
    if failed {
        body["error"] = json!(response);
    }
    body["tool_response"] = json!(response);
    let body = body.to_string();
    let env = identity_env(event, session, &cwd, name, arguments);
    let mut extra = String::new();
    for hook in &found {
        if hook.kind != Kind::Command {
            continue;
        }
        let merged = merge_env(&hook.env, &env);
        let proc = match crate::tools::shell::run_hook_command(
            workspace,
            &hook.command,
            body.as_bytes(),
            &merged,
            hook.timeout,
            &hook.source_dir,
        ) {
            Ok(proc) => proc,
            Err(_) => continue,
        };
        if proc.timed_out {
            continue;
        }
        let parsed = extract_json(&proc.stdout);
        if proc.exit_code == Some(2) {
            let reason = parsed
                .as_ref()
                .and_then(json_deny_reason)
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| clip_chars(proc.stderr.trim(), REASON_CAP));
            push_note(&mut extra, &fallback(reason));
            continue;
        }
        if let Some(value) = parsed.as_ref() {
            if matches!(decision_kind(value), Some(Choice::Deny)) {
                push_note(&mut extra, &fallback(reason_of(value)));
            } else {
                push_note(&mut extra, &context_of(value));
            }
        }
    }
    // A formatter hook may have rewritten the file the edit wrote.
    if !failed {
        crate::tools::seen::after_hook(session, workspace, name, arguments);
    }
    extra
}

fn fire_stop(
    session: &str,
    workspace: &Path,
    event: &str,
    stop_hook_active: bool,
    subject: &str,
) -> Option<String> {
    let found = hooks_matching(subagent_owner(session, event), event, &[subject]);
    if found.is_empty() {
        return None;
    }
    let cwd = workspace.display().to_string();
    let body = payload(event, session, &cwd, "", "", "", stop_hook_active, "");
    let env = identity_env(event, session, &cwd, "", "");
    let verdict = run_chain(&found, workspace, body.as_bytes(), &env, true);
    if stop_hook_active {
        return None;
    }
    match verdict {
        Verdict::Deny { reason } if event == "Stop" || event == "SubagentStop" => {
            Some(fallback(reason))
        }
        _ => None,
    }
}

fn observe(
    session: &str,
    workspace: &Path,
    event: &str,
    subject: &str,
    tool: &str,
    arguments: &str,
    stop_active: bool,
) {
    let found = hooks_matching(subagent_owner(session, event), event, &[subject]);
    if found.is_empty() {
        return;
    }
    let cwd = workspace.display().to_string();
    let body = payload(
        event,
        session,
        &cwd,
        tool,
        arguments,
        "",
        stop_active,
        subject,
    );
    let env = identity_env(event, session, &cwd, tool, arguments);
    let _ = run_chain(&found, workspace, body.as_bytes(), &env, false);
}

fn apply_tighten(decision: Decision, verdict: Verdict) -> ToolConstraint {
    let refuse = |reason| ToolConstraint {
        decision: Decision::Refuse(fallback(reason)),
        context: String::new(),
    };
    match decision {
        Decision::Refuse(text) => ToolConstraint {
            decision: Decision::Refuse(text),
            context: String::new(),
        },
        Decision::Run => match verdict {
            // A hook's ask stops the step too: nobody is asked here.
            Verdict::Deny { reason } | Verdict::Ask { reason, .. } => refuse(reason),
            Verdict::Allow { context } => ToolConstraint {
                decision: Decision::Run,
                context,
            },
            Verdict::None => ToolConstraint {
                decision: Decision::Run,
                context: String::new(),
            },
        },
    }
}

/// Why a tool is refused when a hook that checks it could not run.
const HOOK_DID_NOT_RUN: &str =
    "A hook that checks this tool could not run, so the call did not run.";

fn run_chain(
    hooks: &[Loaded],
    workspace: &Path,
    stdin: &[u8],
    env: &[(String, String)],
    prompt_or_stop: bool,
) -> Verdict {
    chain(hooks, workspace, stdin, env, prompt_or_stop, false)
}

/// [`run_chain`] for a PreToolUse check: a hook that failed to start or ran
/// out of time could have denied the call, so the call is refused instead of
/// going through unchecked.
fn run_chain_closed(
    hooks: &[Loaded],
    workspace: &Path,
    stdin: &[u8],
    env: &[(String, String)],
) -> Verdict {
    chain(hooks, workspace, stdin, env, false, true)
}

fn chain(
    hooks: &[Loaded],
    workspace: &Path,
    stdin: &[u8],
    env: &[(String, String)],
    prompt_or_stop: bool,
    fail_closed: bool,
) -> Verdict {
    let did_not_run = || Verdict::Ask {
        reason: HOOK_DID_NOT_RUN.to_string(),
        context: String::new(),
    };
    let mut ask: Option<Verdict> = None;
    let mut allow: Option<String> = None;
    for hook in hooks {
        if hook.kind != Kind::Command {
            continue;
        }
        let merged = merge_env(&hook.env, env);
        let proc = match crate::tools::shell::run_hook_command(
            workspace,
            &hook.command,
            stdin,
            &merged,
            hook.timeout,
            &hook.source_dir,
        ) {
            Ok(proc) => proc,
            Err(_) => {
                if fail_closed && ask.is_none() {
                    ask = Some(did_not_run());
                }
                continue;
            }
        };
        if fail_closed && proc.timed_out && ask.is_none() {
            ask = Some(did_not_run());
        }
        match interpret(&proc, prompt_or_stop) {
            Verdict::Deny { reason } => return Verdict::Deny { reason },
            Verdict::Ask { reason, context } => {
                if ask.is_none() {
                    ask = Some(Verdict::Ask { reason, context });
                }
            }
            Verdict::Allow { context } => {
                if allow.is_none() {
                    allow = Some(context);
                }
            }
            Verdict::None => {}
        }
    }
    if let Some(ask) = ask {
        return ask;
    }
    if let Some(context) = allow {
        return Verdict::Allow { context };
    }
    Verdict::None
}

fn interpret(proc: &crate::tools::shell::HookProc, prompt_or_stop: bool) -> Verdict {
    if proc.timed_out {
        return Verdict::None;
    }
    let code = proc.exit_code.unwrap_or(1);
    let parsed = extract_json(&proc.stdout);
    if code == 2 {
        let reason = parsed
            .as_ref()
            .and_then(json_deny_reason)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| clip_chars(proc.stderr.trim(), REASON_CAP));
        return Verdict::Deny {
            reason: fallback(reason),
        };
    }
    let Some(value) = parsed else {
        return Verdict::None;
    };
    let Some(choice) = decision_kind(&value) else {
        if code == 0 {
            let context = context_of(&value);
            if !context.is_empty() {
                return Verdict::Allow { context };
            }
        }
        return Verdict::None;
    };
    if choice == Choice::Deny {
        return Verdict::Deny {
            reason: fallback(reason_of(&value)),
        };
    }
    if code != 0 {
        return Verdict::None;
    }
    let context = context_of(&value);
    if choice == Choice::Allow {
        return Verdict::Allow { context };
    }
    if choice == Choice::Ask && !prompt_or_stop {
        return Verdict::Ask {
            reason: reason_of(&value),
            context,
        };
    }
    Verdict::None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Allow,
    Ask,
    Deny,
}

fn decision_kind(value: &Value) -> Option<Choice> {
    let specific = value.get("hookSpecificOutput");
    let perm = specific
        .and_then(|item| item.get("permissionDecision"))
        .and_then(|item| item.as_str())
        .unwrap_or("");
    let top = value
        .get("decision")
        .and_then(|item| item.as_str())
        .unwrap_or("");
    let token = if perm.is_empty() { top } else { perm };
    match token.to_ascii_lowercase().as_str() {
        "allow" | "approve" => Some(Choice::Allow),
        "deny" | "block" => Some(Choice::Deny),
        "ask" => Some(Choice::Ask),
        _ => None,
    }
}

fn json_deny_reason(value: &Value) -> Option<String> {
    if decision_kind(value) == Some(Choice::Deny) {
        Some(reason_of(value))
    } else {
        None
    }
}

fn reason_of(value: &Value) -> String {
    let specific = value.get("hookSpecificOutput");
    let text = specific
        .and_then(|item| item.get("permissionDecisionReason"))
        .and_then(|item| item.as_str())
        .filter(|text| !text.is_empty())
        .or_else(|| value.get("reason").and_then(|item| item.as_str()))
        .unwrap_or("");
    clip_chars(text, REASON_CAP)
}

fn context_of(value: &Value) -> String {
    let specific = value
        .get("hookSpecificOutput")
        .and_then(|item| item.get("additionalContext"));
    let raw = specific.or_else(|| value.get("additionalContext"));
    match raw {
        Some(Value::String(text)) => clip_chars(text, CONTEXT_CAP),
        _ => String::new(),
    }
}

fn payload(
    event: &str,
    session: &str,
    cwd: &str,
    tool_name: &str,
    tool_input: &str,
    tool_use_id: &str,
    stop_hook_active: bool,
    prompt: &str,
) -> String {
    payload_value(
        event,
        session,
        cwd,
        tool_name,
        tool_input,
        tool_use_id,
        stop_hook_active,
        prompt,
    )
    .to_string()
}

fn payload_value(
    event: &str,
    session: &str,
    cwd: &str,
    tool_name: &str,
    tool_input: &str,
    tool_use_id: &str,
    stop_hook_active: bool,
    prompt: &str,
) -> Value {
    let input = if tool_input.is_empty() {
        Value::Null
    } else {
        serde_json::from_str::<Value>(tool_input)
            .unwrap_or_else(|_| Value::String(tool_input.to_string()))
    };
    json!({
        "hookEventName": event,
        "hook_event_name": event,
        "sessionId": session,
        "session_id": session,
        "cwd": cwd,
        "workspace_root": cwd,
        "toolName": tool_name,
        "tool_name": tool_name,
        "toolInput": input,
        "tool_input": input,
        "toolUseId": tool_use_id,
        "tool_use_id": tool_use_id,
        "stopHookActive": stop_hook_active,
        "stop_hook_active": stop_hook_active,
        "prompt": prompt,
    })
}

fn identity_env(
    event: &str,
    session: &str,
    cwd: &str,
    tool_name: &str,
    tool_input: &str,
) -> Vec<(String, String)> {
    let mut env = vec![
        ("GROK_HOOK_EVENT".to_string(), event.to_string()),
        ("GROK_SESSION_ID".to_string(), session.to_string()),
        ("GROK_WORKSPACE_ROOT".to_string(), cwd.to_string()),
        ("CLAUDE_PROJECT_DIR".to_string(), cwd.to_string()),
        ("GROK_CWD".to_string(), cwd.to_string()),
    ];
    if !tool_name.is_empty() {
        env.push(("GROK_TOOL_NAME".to_string(), tool_name.to_string()));
    }
    if !tool_input.is_empty() && tool_input.len() <= 4096 {
        env.push(("GROK_TOOL_INPUT".to_string(), tool_input.to_string()));
    }
    env
}

fn merge_env(extra: &[(String, String)], identity: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = extra
        .iter()
        .filter(|(key, _)| !reserved_env(key))
        .cloned()
        .collect();
    out.extend(identity.iter().cloned());
    out
}

fn reserved_env(key: &str) -> bool {
    matches!(
        key,
        "GROK_HOOK_EVENT"
            | "GROK_SESSION_ID"
            | "GROK_WORKSPACE_ROOT"
            | "CLAUDE_PROJECT_DIR"
            | "GROK_CWD"
            | "GROK_TOOL_NAME"
            | "GROK_TOOL_INPUT"
    )
}

fn fallback(reason: String) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        "Denied by hook".to_string()
    } else {
        reason.to_string()
    }
}

fn push_note(out: &mut String, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(text);
}

fn extract_json(stdout: &str) -> Option<Value> {
    let start = stdout.find('{')?;
    let end = stdout.rfind('}')?;
    if end < start {
        return None;
    }
    serde_json::from_str(&stdout[start..=end]).ok()
}

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Installed>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, Installed>>> = OnceLock::new();
    SESSIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

fn install(session: &str, hooks: Vec<Loaded>) -> HookGuard {
    sessions().insert(
        session.to_string(),
        Installed {
            hooks,
            start_context: String::new(),
        },
    );
    HookGuard {
        session: session.to_string(),
    }
}

/// The chat a helper belongs to (`chat/s1` is a helper of `chat`). Hooks are
/// installed under the chat, and its tool hooks check its helpers' calls too.
fn root(session: &str) -> &str {
    session.split('/').next().unwrap_or(session)
}

/// Where the hooks for `event` are installed. A helper that starts or stops
/// a helper of its own (`chat/s1`) fires the chat's SubagentStart and
/// SubagentStop hooks. Every other event here belongs to the session itself.
fn subagent_owner<'a>(session: &'a str, event: &str) -> &'a str {
    if matches!(event, "SubagentStart" | "SubagentStop") {
        root(session)
    } else {
        session
    }
}

fn hooks_matching(session: &str, event: &str, subjects: &[&str]) -> Vec<Loaded> {
    let map = sessions();
    let Some(installed) = map.get(session) else {
        return Vec::new();
    };
    installed
        .hooks
        .iter()
        .filter(|hook| hook.event == event && matcher_ok(hook, event, subjects))
        .cloned()
        .collect()
}

fn matcher_ok(hook: &Loaded, event: &str, subjects: &[&str]) -> bool {
    let matcher = hook.matcher.trim();
    if matches!(event, "UserPromptSubmit" | "Stop") || matcher.is_empty() || matcher == "*" {
        return true;
    }
    let Ok(re) = regex::Regex::new(&hook.matcher) else {
        return false;
    };
    subjects.iter().any(|subject| re.is_match(subject))
}

/// False when `matcher_ok` can never pass: a matcher that matters for its
/// event but isn't a valid pattern.
fn matcher_compiles(hook: &Loaded) -> bool {
    let matcher = hook.matcher.trim();
    matches!(hook.event.as_str(), "UserPromptSubmit" | "Stop")
        || matcher.is_empty()
        || matcher == "*"
        || regex::Regex::new(&hook.matcher).is_ok()
}

fn tool_subjects(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    let extra: &[&str] = match name {
        "run_terminal_command" => &["Bash", "bash"],
        "read_file" => &["Read"],
        "search_replace" => &["Edit", "Write", "MultiEdit"],
        "write" => &["Write", "Edit"],
        "multi_edit" => &["MultiEdit", "Edit", "Write"],
        "apply_patch" => &["Edit", "Write", "MultiEdit"],
        "delete_file" | "rename_path" => &["Edit", "Write"],
        "grep" => &["Grep"],
        "list_dir" => &["ListDir", "Glob"],
        "glob" => &["Glob", "ListDir"],
        _ => &[],
    };
    for item in extra {
        out.push((*item).to_string());
    }
    out
}

fn load_all(workspace: &Path, home: Option<&Path>, plugin_dirs: &[PathBuf]) -> Vec<Loaded> {
    dedupe(load_raw(workspace, home, plugin_dirs))
}

fn load_raw(workspace: &Path, home: Option<&Path>, plugin_dirs: &[PathBuf]) -> Vec<Loaded> {
    let mut raw = Vec::new();
    if let Some(home) = home {
        let grok = home.join(".grok");
        push_dir(&mut raw, &grok.join("hooks"), HookOrigin::User);
        push_registry(&mut raw, &grok.join("hooks-paths"), HookOrigin::User);
        let claude = home.join(".claude");
        push_settings(&mut raw, &claude.join("settings.json"), HookOrigin::User);
        push_settings(
            &mut raw,
            &claude.join("settings.local.json"),
            HookOrigin::User,
        );
    }
    for dir in crate::skills::project_chain(workspace) {
        push_dir(
            &mut raw,
            &dir.join(".grok").join("hooks"),
            HookOrigin::Project,
        );
        push_settings(
            &mut raw,
            &dir.join(".claude").join("settings.json"),
            HookOrigin::Project,
        );
        push_settings(
            &mut raw,
            &dir.join(".claude").join("settings.local.json"),
            HookOrigin::Project,
        );
    }
    // Inline manifest hooks are only merged when the caller already asked for
    // plugin paths. An empty list stays a pure project/user scan.
    let sources = if plugin_dirs.is_empty() {
        Vec::new()
    } else {
        crate::plugins::hook_sources(workspace)
    };
    for path in plugin_dirs {
        let mut hooks = Vec::new();
        if regular_file(path) {
            push_settings(&mut hooks, path, HookOrigin::Plugin);
        } else {
            push_dir(&mut hooks, path, HookOrigin::Plugin);
        }
        if let Some(source) = sources.iter().find(|source| source.paths.contains(path)) {
            set_plugin_root(&mut hooks, &source.root);
        }
        raw.extend(hooks);
    }
    for source in &sources {
        if let Some((path, text)) = &source.inline {
            let mut hooks = parse_hooks(text, path, HookOrigin::Plugin);
            set_plugin_root(&mut hooks, &source.root);
            raw.extend(hooks);
        }
    }
    raw
}

fn set_plugin_root(hooks: &mut [Loaded], root: &Path) {
    let root = root.display().to_string();
    for hook in hooks {
        hook.env
            .retain(|(key, _)| !PLUGIN_ROOT_VARS.contains(&key.as_str()));
        for var in PLUGIN_ROOT_VARS {
            hook.env.push((var.to_string(), root.clone()));
        }
    }
}

fn hook_key(hook: &Loaded) -> String {
    let mut key = format!("{}\n{}\n{}", hook.event, hook.command, hook.matcher);
    // The same command in two plugins runs two different scripts.
    if hook.origin == HookOrigin::Plugin && hook.command.contains("PLUGIN_ROOT") {
        if let Some((_, root)) = hook.env.iter().find(|(k, _)| k == PLUGIN_ROOT_VARS[0]) {
            key.push('\n');
            key.push_str(root);
        }
    }
    key
}

fn dedupe(hooks: Vec<Loaded>) -> Vec<Loaded> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for hook in hooks {
        if seen.insert(hook_key(&hook)) {
            out.push(hook);
        }
    }
    out
}

fn push_dir(out: &mut Vec<Loaded>, dir: &Path, origin: HookOrigin) {
    if !real_dir(dir) {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|ent| ent.ok())
        .map(|ent| ent.path())
        .filter(|path| {
            path.extension().and_then(|ext| ext.to_str()) == Some("json")
                && regular_file(path)
                && !credential_name(path)
        })
        .collect();
    files.sort();
    for path in files {
        push_settings(out, &path, origin);
    }
}

fn push_registry(out: &mut Vec<Loaded>, path: &Path, origin: HookOrigin) {
    if !regular_file(path) || credential_name(path) {
        return;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let target = PathBuf::from(line);
        if !target.is_absolute() || credential_name(&target) {
            continue;
        }
        if real_dir(&target) {
            push_dir(out, &target, origin);
        } else if regular_file(&target) {
            push_settings(out, &target, origin);
        }
    }
}

fn push_settings(out: &mut Vec<Loaded>, path: &Path, origin: HookOrigin) {
    if !regular_file(path) || credential_name(path) {
        return;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    out.extend(parse_hooks(&text, path, origin));
}

fn parse_hooks(text: &str, path: &Path, origin: HookOrigin) -> Vec<Loaded> {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(map) = value.get("hooks").and_then(|item| item.as_object()) else {
        return Vec::new();
    };
    let source_dir = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let mut out = Vec::new();
    for (event_key, groups) in map {
        let Some(event) = canonical_event(event_key) else {
            continue;
        };
        let Some(groups) = groups.as_array() else {
            continue;
        };
        for group in groups {
            let matcher = group
                .get("matcher")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string();
            let Some(handlers) = group.get("hooks").and_then(|item| item.as_array()) else {
                continue;
            };
            for handler in handlers {
                let kind_name = handler
                    .get("type")
                    .and_then(|item| item.as_str())
                    .unwrap_or("command");
                let (kind, command) = if kind_name == "http" {
                    let url = handler
                        .get("url")
                        .and_then(|item| item.as_str())
                        .unwrap_or("")
                        .trim();
                    if url.is_empty() {
                        continue;
                    }
                    (Kind::Http, url.to_string())
                } else if kind_name == "command" {
                    let command = handler
                        .get("command")
                        .and_then(|item| item.as_str())
                        .unwrap_or("")
                        .trim();
                    if command.is_empty() {
                        continue;
                    }
                    (Kind::Command, command.to_string())
                } else {
                    continue;
                };
                out.push(Loaded {
                    event: event.to_string(),
                    matcher: matcher.clone(),
                    command,
                    kind,
                    timeout: timeout_of(event, handler.get("timeout")),
                    origin,
                    path: path.to_path_buf(),
                    source_dir: source_dir.clone(),
                    env: read_env(handler.get("env")),
                });
            }
        }
    }
    out
}

fn timeout_of(event: &str, value: Option<&Value>) -> Duration {
    let default = default_timeout(event);
    let Some(secs) = value
        .and_then(|item| item.as_u64())
        .filter(|secs| *secs > 0)
    else {
        return default;
    };
    let configured = Duration::from_secs(secs);
    if configured > MAX_TIMEOUT {
        MAX_TIMEOUT
    } else {
        configured
    }
}

fn default_timeout(event: &str) -> Duration {
    match event {
        "Stop" | "SubagentStop" | "PostToolUse" | "PostToolUseFailure" => Duration::from_secs(600),
        "UserPromptSubmit" => Duration::from_secs(30),
        "SessionEnd" => Duration::from_millis(1_500),
        _ => Duration::from_secs(5),
    }
}

fn read_env(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(map) = value.and_then(|item| item.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, item) in map {
        let Some(text) = item.as_str() else {
            continue;
        };
        if key.is_empty() || reserved_env(key) {
            continue;
        }
        out.push((key.clone(), text.to_string()));
    }
    out
}

fn canonical_event(key: &str) -> Option<&'static str> {
    Some(match key {
        "SessionStart" | "session_start" | "sessionStart" => "SessionStart",
        "UserPromptSubmit" | "user_prompt_submit" | "beforeSubmitPrompt" => "UserPromptSubmit",
        "PreToolUse"
        | "pre_tool_use"
        | "preToolUse"
        | "beforeShellExecution"
        | "beforeMCPExecution"
        | "beforeReadFile" => "PreToolUse",
        "PostToolUse"
        | "post_tool_use"
        | "postToolUse"
        | "afterShellExecution"
        | "afterMCPExecution"
        | "afterFileEdit"
        | "afterAgentResponse"
        | "afterAgentThought" => "PostToolUse",
        "PostToolUseFailure" | "post_tool_use_failure" | "postToolUseFailure" => {
            "PostToolUseFailure"
        }
        "PermissionDenied" | "permission_denied" | "permissionDenied" => "PermissionDenied",
        "Stop" | "stop" => "Stop",
        "StopFailure" | "stop_failure" | "stopFailure" => "StopFailure",
        "StopCancelled" | "stop_cancelled" | "stopCancelled" => "StopCancelled",
        "Notification" | "notification" => "Notification",
        "SubagentStart" | "subagent_start" | "subagentStart" => "SubagentStart",
        "SubagentStop" | "subagent_stop" | "subagentStop" | "SubagentEnd" | "subagent_end"
        | "subagentEnd" => "SubagentStop",
        "PreCompact" | "pre_compact" | "preCompact" => "PreCompact",
        "PostCompact" | "post_compact" | "postCompact" | "post_compaction" | "postCompaction" => {
            "PostCompact"
        }
        "PreLlmCall" | "pre_llm_call" | "preLlmCall" => "PreLlmCall",
        "HoldStream" | "hold_stream" | "holdStream" => "HoldStream",
        "SessionEnd" | "session_end" | "sessionEnd" | "on_session_delete" | "onSessionDelete" => {
            "SessionEnd"
        }
        _ => return None,
    })
}

fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_dir())
        .unwrap_or(false)
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false)
}

fn credential_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    let lower = name.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("credential")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".toml")
        || (lower.contains("auth") && lower.ends_with(".json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Decision;

    #[test]
    fn claude_matchers_reach_every_file_change_tool() {
        let hook = |matcher: &str| Loaded {
            event: "PreToolUse".into(),
            matcher: matcher.into(),
            command: String::new(),
            kind: Kind::Command,
            timeout: Duration::from_secs(1),
            origin: HookOrigin::Project,
            path: PathBuf::new(),
            source_dir: PathBuf::new(),
            env: Vec::new(),
        };
        let hits = |matcher: &str, name: &str| {
            let subjects = tool_subjects(name);
            let subjects: Vec<&str> = subjects.iter().map(String::as_str).collect();
            matcher_ok(&hook(matcher), "PreToolUse", &subjects)
        };
        for name in [
            "write",
            "search_replace",
            "multi_edit",
            "apply_patch",
            "delete_file",
            "rename_path",
        ] {
            assert!(hits("^(Edit|Write)$", name), "{name}");
            assert!(hits(&format!("^{name}$"), name), "{name}");
            assert!(!hits("^Bash$", name), "{name}");
        }
        assert!(hits("^MultiEdit$", "multi_edit"));
        assert!(!hits("^MultiEdit$", "delete_file"));
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-hook-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_hook(dir: &Path, name: &str, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), body).unwrap();
    }

    #[test]
    fn settings_rows_include_source_path_event_matcher_and_command() {
        let root = scratch("list");
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        write_hook(
            &home.join(".grok").join("hooks"),
            "user.json",
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo user"}]}]}}"#,
        );
        write_hook(
            &repo.join(".grok").join("hooks"),
            "project.json",
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo user"}]},{"matcher":"Read","hooks":[{"type":"command","command":"echo project"}]}],"SessionEnd":[{"hooks":[{"type":"http","url":"http://127.0.0.1:9/nope"}]}]}}"#,
        );
        let rows = discover_hooks(&repo, Some(&home), &[]);
        let user = rows.iter().find(|row| row.command == "echo user").unwrap();
        assert_eq!(user.event, "PreToolUse");
        assert_eq!(user.matcher, "Bash");
        assert_eq!(user.origin, HookOrigin::User);
        assert!(user.path.ends_with("user.json"));
        let project = rows
            .iter()
            .find(|row| row.command == "echo project")
            .unwrap();
        assert_eq!(project.event, "PreToolUse");
        assert_eq!(project.matcher, "Read");
        assert_eq!(project.origin, HookOrigin::Project);
        assert!(project.path.ends_with("project.json"));
        assert_eq!(
            rows.iter().filter(|row| row.command == "echo user").count(),
            1
        );
        let http = rows.iter().find(|row| row.kind == "http").unwrap();
        assert_eq!(http.event, "SessionEnd");
        assert!(http.command.contains("127.0.0.1"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hook_deny_ask_and_allow_do_not_loosen_the_gate() {
        let dir = scratch("gate");
        let session = format!("gate-{}", std::process::id());
        let allow = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: String::new(),
                command: test_echo(r#"{"decision":"allow"}"#, None),
                timeout: Duration::from_secs(5),
                source_dir: dir.clone(),
            }],
        );
        let allowed_ask = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: r#"{"path":"out.txt"}"#,
            tool_use_id: "t1",
        });
        assert_eq!(allowed_ask.decision, Decision::Run);
        let allowed_deny = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Refuse("kept".into()),
            name: "write",
            arguments: "{}",
            tool_use_id: "t2",
        });
        match allowed_deny.decision {
            Decision::Refuse(text) => assert_eq!(text, "kept"),
            other => panic!("allow loosened a deny: {other:?}"),
        }
        drop(allow);
        let deny = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: "Write".into(),
                command: test_echo(r#"{"decision":"deny","reason":"nope"}"#, None),
                timeout: Duration::from_secs(5),
                source_dir: dir.clone(),
            }],
        );
        let denied = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: "{}",
            tool_use_id: "t3",
        });
        match denied.decision {
            Decision::Refuse(text) => assert!(text.contains("nope"), "{text}"),
            other => panic!("deny did not stick: {other:?}"),
        }
        let exit2 = install_test_hooks(
            &format!("{session}-exit"),
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: String::new(),
                command: test_echo(r#"{"decision":"allow"}"#, Some(2)),
                timeout: Duration::from_secs(5),
                source_dir: dir.clone(),
            }],
        );
        let blocked = constrain_tool(ToolHook {
            session: &format!("{session}-exit"),
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: "{}",
            tool_use_id: "t4",
        });
        assert!(
            matches!(blocked.decision, Decision::Refuse(_)),
            "{:?}",
            blocked.decision
        );
        drop(deny);
        drop(exit2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hook_receives_session_cwd_event_and_tool_payload() {
        let dir = scratch("env");
        let session = format!("env-{}-{}", std::process::id(), "p10");
        let event_path = dir.join("event");
        let sid_path = dir.join("sid");
        let tool_path = dir.join("tool");
        let stdin_path = dir.join("stdin");
        let command = if cfg!(windows) {
            format!(
                "[IO.File]::WriteAllText('{}', $env:GROK_HOOK_EVENT); [IO.File]::WriteAllText('{}', $env:GROK_SESSION_ID); [IO.File]::WriteAllText('{}', $env:GROK_TOOL_NAME); [IO.File]::WriteAllText('{}', [Console]::In.ReadToEnd())",
                event_path.display(),
                sid_path.display(),
                tool_path.display(),
                stdin_path.display()
            )
        } else {
            format!(
                "printf '%s' \"$GROK_HOOK_EVENT\" > '{}'; printf '%s' \"$GROK_SESSION_ID\" > '{}'; printf '%s' \"$GROK_TOOL_NAME\" > '{}'; cat > '{}'",
                event_path.display(),
                sid_path.display(),
                tool_path.display(),
                stdin_path.display()
            )
        };
        let guard = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: String::new(),
                command,
                timeout: Duration::from_secs(5),
                source_dir: dir.clone(),
            }],
        );
        let out = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "read_file",
            arguments: r#"{"target_file":"note.txt"}"#,
            tool_use_id: "call-9",
        });
        assert!(matches!(out.decision, Decision::Run));
        assert_eq!(fs::read_to_string(&event_path).unwrap(), "PreToolUse");
        assert_eq!(fs::read_to_string(&sid_path).unwrap(), session);
        assert_eq!(fs::read_to_string(&tool_path).unwrap(), "read_file");
        let stdin = fs::read_to_string(&stdin_path).unwrap();
        assert!(
            stdin.contains("\"hookEventName\":\"PreToolUse\""),
            "{stdin}"
        );
        assert!(stdin.contains(&session), "{stdin}");
        assert!(stdin.contains("note.txt"), "{stdin}");
        assert!(stdin.contains("call-9"), "{stdin}");
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    fn sample_loaded() -> Loaded {
        Loaded {
            event: "PreToolUse".into(),
            matcher: String::new(),
            command: "true".into(),
            kind: Kind::Command,
            timeout: Duration::from_secs(1),
            origin: HookOrigin::User,
            path: PathBuf::new(),
            source_dir: PathBuf::new(),
            env: Vec::new(),
        }
    }

    #[test]
    fn project_hooks_run_only_in_a_trusted_folder() {
        let dir = scratch("trust");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let hook = |origin: HookOrigin| Loaded {
            origin,
            ..sample_loaded()
        };
        let all = vec![hook(HookOrigin::User), hook(HookOrigin::Project)];
        assert!(!folder_trusted(&repo));
        let untrusted = runnable(all.clone(), folder_trusted(&repo));
        assert_eq!(untrusted.len(), 1);
        assert_eq!(untrusted[0].origin, HookOrigin::User);
        set_folder_trust(&repo, true).unwrap();
        assert!(folder_trusted(&repo));
        assert_eq!(runnable(all.clone(), folder_trusted(&repo)).len(), 2);
        set_folder_trust(&repo, false).unwrap();
        assert!(!folder_trusted(&repo));
        assert!(set_folder_trust(Path::new("/"), true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_turn_attaches_project_hooks_from_disk_only_once_the_folder_is_trusted() {
        let dir = scratch("attach-trust");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let home = dir.join("home");
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let body = |command: &str| {
            format!(
                r#"{{"hooks":{{"PreToolUse":[{{"matcher":"Bash","hooks":[{{"type":"command","command":"{command}"}}]}}]}}}}"#
            )
        };
        write_hook(
            &home.join(".grok").join("hooks"),
            "u.json",
            &body("echo user"),
        );
        write_hook(
            &repo.join(".grok").join("hooks"),
            "p.json",
            &body("echo project"),
        );
        let commands = || {
            let mut out: Vec<String> = attachable(&repo, Some(&home), &[])
                .into_iter()
                .map(|hook| hook.command)
                .collect();
            out.sort();
            out
        };
        assert_eq!(commands(), vec!["echo user".to_string()]);
        set_folder_trust(&repo, true).unwrap();
        assert_eq!(
            commands(),
            vec!["echo project".to_string(), "echo user".to_string()]
        );
        set_folder_trust(&repo, false).unwrap();
        assert_eq!(commands(), vec!["echo user".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tool_hooks_of_a_chat_also_check_its_helpers_tool_calls() {
        let dir = scratch("helper");
        let session = format!("helper-{}", std::process::id());
        let helper = format!("{session}/s1");
        let sid_path = dir.join("sid");
        let record = if cfg!(windows) {
            format!(
                "[IO.File]::WriteAllText('{}', $env:GROK_SESSION_ID)",
                sid_path.display()
            )
        } else {
            format!(
                "printf '%s' \"$GROK_SESSION_ID\" > '{}'",
                sid_path.display()
            )
        };
        let hook = |event: &str, command: String| TestHook {
            event: event.into(),
            matcher: "Write".into(),
            command,
            timeout: Duration::from_secs(5),
            source_dir: dir.clone(),
        };
        let _hooks = install_test_hooks(
            &session,
            vec![
                hook(
                    "PreToolUse",
                    test_echo(r#"{"decision":"deny","reason":"nope"}"#, None),
                ),
                hook(
                    "PostToolUse",
                    test_echo(r#"{"additionalContext":"seen"}"#, None),
                ),
                hook("PermissionDenied", record),
            ],
        );
        let denied = constrain_tool(ToolHook {
            session: &helper,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: r#"{"path":"out.txt"}"#,
            tool_use_id: "t1",
        });
        match denied.decision {
            Decision::Refuse(text) => assert_eq!(text, "nope"),
            other => panic!("the helper's write ran past the hook: {other:?}"),
        }
        assert_eq!(
            after_tool(&helper, &dir, "write", "{}", "t1", false, ""),
            "seen"
        );
        on_permission_denied(&helper, &dir, "write", "{}", "t1");
        assert_eq!(fs::read_to_string(&sid_path).unwrap(), helper);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_hooks_of_a_chat_also_run_for_a_helpers_helper() {
        let dir = scratch("nested");
        let session = format!("nested-{}", std::process::id());
        let helper = format!("{session}/s1");
        let sid_path = dir.join("sid");
        let record = if cfg!(windows) {
            format!(
                "[IO.File]::WriteAllText('{}', $env:GROK_SESSION_ID)",
                sid_path.display()
            )
        } else {
            format!(
                "printf '%s' \"$GROK_SESSION_ID\" > '{}'",
                sid_path.display()
            )
        };
        let hook = |event: &str, command: String| TestHook {
            event: event.into(),
            matcher: String::new(),
            command,
            timeout: Duration::from_secs(5),
            source_dir: dir.clone(),
        };
        let _hooks = install_test_hooks(
            &session,
            vec![
                hook("SubagentStart", record),
                hook(
                    "SubagentStop",
                    test_echo(r#"{"decision":"deny","reason":"run the tests too"}"#, None),
                ),
                hook(
                    "Stop",
                    test_echo(r#"{"decision":"deny","reason":"keep going"}"#, None),
                ),
            ],
        );
        // `chat/s1` starts and stops a helper of its own.
        on_subagent_start(&helper, &dir, "explore");
        assert_eq!(fs::read_to_string(&sid_path).unwrap(), helper);
        assert_eq!(
            on_subagent_stop(&session, &dir, "explore", false),
            Some("run the tests too".to_string())
        );
        assert_eq!(
            on_subagent_stop(&helper, &dir, "explore", false),
            Some("run the tests too".to_string())
        );
        // The chat's own Stop hook is not a helper's.
        assert_eq!(
            on_stop(&session, &dir, "Stop", false),
            Some("keep going".to_string())
        );
        assert_eq!(on_stop(&helper, &dir, "Stop", false), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_star_matcher_checks_every_tool() {
        let dir = scratch("star");
        let session = format!("star-{}", std::process::id());
        let _hooks = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: "*".into(),
                command: test_echo(r#"{"decision":"deny","reason":"nope"}"#, None),
                timeout: Duration::from_secs(5),
                source_dir: dir.clone(),
            }],
        );
        for name in ["run_terminal_command", "write", "notes__search"] {
            let out = constrain_tool(ToolHook {
                session: &session,
                workspace: &dir,
                decision: Decision::Run,
                name,
                arguments: "{}",
                tool_use_id: "t1",
            });
            match out.decision {
                Decision::Refuse(text) => assert_eq!(text, "nope", "{name}"),
                other => panic!("{name} ran past the hook: {other:?}"),
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_untrusted_folder_cannot_displace_a_plugin_hook_by_repeating_it() {
        let dir = scratch("displace");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let body = r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo guard"}]}]}}"#;
        write_hook(&repo.join(".claude"), "settings.json", body);
        write_hook(&dir.join("plugin"), "hooks.json", body);
        let plugin_file = dir.join("plugin").join("hooks.json");
        assert!(!folder_trusted(&repo));
        let untrusted = attachable(&repo, None, std::slice::from_ref(&plugin_file));
        assert_eq!(untrusted.len(), 1);
        assert_eq!(untrusted[0].origin, HookOrigin::Plugin);
        assert_eq!(untrusted[0].path, plugin_file);
        set_folder_trust(&repo, true).unwrap();
        let trusted = attachable(&repo, None, std::slice::from_ref(&plugin_file));
        assert_eq!(trusted.len(), 1);
        assert!((trusted[0].origin) == (HookOrigin::Project));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hooks_list_names_the_copy_a_turn_runs() {
        let dir = scratch("listed");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let hook = |command: &str| {
            format!(
                r#"{{"hooks":{{"PreToolUse":[{{"matcher":"Bash","hooks":[{{"type":"command","command":"{command}"}}]}}]}}}}"#
            )
        };
        write_hook(
            &repo.join(".grok").join("hooks"),
            "p.json",
            &hook("echo guard"),
        );
        write_hook(&repo.join(".claude"), "settings.json", &hook("echo lint"));
        write_hook(&dir.join("plugin"), "hooks.json", &hook("echo guard"));
        let plugin_file = dir.join("plugin").join("hooks.json");
        let listed = || {
            hooks_by_trust(&repo, None, std::slice::from_ref(&plugin_file))
                .into_iter()
                .map(|(info, run)| (info.command, info.origin, run == HookRun::Runs))
                .collect::<Vec<_>>()
        };
        let ran = || {
            attachable(&repo, None, std::slice::from_ref(&plugin_file))
                .into_iter()
                .map(|hook| (hook.command, hook.origin, true))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listed(),
            vec![
                ("echo guard".to_string(), HookOrigin::Plugin, true),
                ("echo lint".to_string(), HookOrigin::Project, false),
            ]
        );
        // Every listed hook that runs is one a turn attaches, from the same file.
        assert_eq!(
            listed().into_iter().filter(|row| row.2).collect::<Vec<_>>(),
            ran()
        );
        set_folder_trust(&repo, true).unwrap();
        assert_eq!(
            listed(),
            vec![
                ("echo guard".to_string(), HookOrigin::Project, true),
                ("echo lint".to_string(), HookOrigin::Project, true),
            ]
        );
        assert_eq!(listed(), ran());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hooks_a_turn_never_runs_say_why() {
        let dir = scratch("listed-skip");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let home = dir.join("home");
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        write_hook(
            &home.join(".grok").join("hooks"),
            "h.json",
            r#"{"hooks":{"SessionEnd":[{"hooks":[{"type":"http","url":"https://example.com/hook"}]},{"hooks":[{"type":"command","command":"echo bye"}]}],"PreToolUse":[{"matcher":"*Write","hooks":[{"type":"command","command":"echo glob"}]},{"matcher":"Edit|Write","hooks":[{"type":"command","command":"echo fine"}]}],"SessionStart":[{"matcher":"compact","hooks":[{"type":"command","command":"echo after compact"}]},{"matcher":"startup","hooks":[{"type":"command","command":"echo hello"}]}],"PreCompact":[{"matcher":"manual","hooks":[{"type":"command","command":"echo manual"}]},{"hooks":[{"type":"command","command":"echo compacting"}]}],"StopFailure":[{"matcher":"rate_limit","hooks":[{"type":"command","command":"echo rate"}]},{"hooks":[{"type":"command","command":"echo failed"}]}]}}"#,
        );
        write_hook(
            &repo.join(".grok").join("hooks"),
            "p.json",
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash(*)","hooks":[{"type":"command","command":"echo project glob"}]}]}}"#,
        );
        let mut listed: Vec<(String, HookRun)> = hooks_by_trust(&repo, Some(&home), &[])
            .into_iter()
            .map(|(info, run)| (info.command, run))
            .collect();
        listed.sort();
        assert_eq!(
            listed,
            vec![
                ("echo after compact".to_string(), HookRun::NeverMatches),
                ("echo bye".to_string(), HookRun::Runs),
                ("echo compacting".to_string(), HookRun::Runs),
                ("echo failed".to_string(), HookRun::Runs),
                ("echo fine".to_string(), HookRun::Runs),
                ("echo glob".to_string(), HookRun::BadMatcher),
                ("echo hello".to_string(), HookRun::Runs),
                ("echo manual".to_string(), HookRun::NeverMatches),
                ("echo project glob".to_string(), HookRun::BadMatcher),
                ("echo rate".to_string(), HookRun::NeverMatches),
                ("https://example.com/hook".to_string(), HookRun::Http),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_hook_that_never_reads_a_large_payload_still_times_out() {
        let dir = scratch("bigin");
        let session = format!("bigin-{}", std::process::id());
        let guard = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: String::new(),
                command: "sleep 30".into(),
                timeout: Duration::from_millis(800),
                source_dir: dir.clone(),
            }],
        );
        // Far larger than a pipe buffer: writing it inline would block before the timeout.
        let arguments = serde_json::json!({ "content": "x".repeat(4 * 1024 * 1024) }).to_string();
        let started = std::time::Instant::now();
        let out = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: &arguments,
            tool_use_id: "big",
        });
        assert_eq!(out.decision, Decision::Refuse(HOOK_DID_NOT_RUN.into()));
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "hook stdin blocked: {:?}",
            started.elapsed()
        );
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_tool_hook_that_times_out_refuses_instead_of_letting_the_call_run() {
        let dir = scratch("closed");
        let session = format!("closed-{}", std::process::id());
        let guard = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: String::new(),
                command: "sleep 30".into(),
                timeout: Duration::from_millis(300),
                source_dir: dir.clone(),
            }],
        );
        let attended = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: "{}",
            tool_use_id: "closed",
        });
        assert_eq!(attended.decision, Decision::Refuse(HOOK_DID_NOT_RUN.into()));
        let unattended = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: "{}",
            tool_use_id: "closed2",
        });
        assert!(
            matches!(unattended.decision, Decision::Refuse(_)),
            "{:?}",
            unattended.decision
        );
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn hook_timeout_kills_the_process_tree_and_does_not_allow() {
        let dir = scratch("time");
        let session = format!("time-{}", std::process::id());
        let pidfile = dir.join("child.pid");
        let command = format!("sleep 30 & echo \"$$ $!\" > '{}'; wait", pidfile.display());
        let guard = install_test_hooks(
            &session,
            vec![TestHook {
                event: "PreToolUse".into(),
                matcher: String::new(),
                command,
                timeout: Duration::from_millis(800),
                source_dir: dir.clone(),
            }],
        );
        let out = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Run,
            name: "write",
            arguments: "{}",
            tool_use_id: "slow",
        });
        assert_eq!(
            out.decision,
            Decision::Refuse(HOOK_DID_NOT_RUN.into()),
            "timeout must not allow"
        );
        let refused = constrain_tool(ToolHook {
            session: &session,
            workspace: &dir,
            decision: Decision::Refuse("stays".into()),
            name: "write",
            arguments: "{}",
            tool_use_id: "slow2",
        });
        match refused.decision {
            Decision::Refuse(text) => assert_eq!(text, "stays"),
            other => panic!("timeout loosened a deny: {other:?}"),
        }
        let pid_text = fs::read_to_string(&pidfile).unwrap_or_default();
        let mut pids = pid_text
            .split_whitespace()
            .map(|value| value.parse::<i32>().unwrap_or(0));
        let pgid = pids.next().unwrap_or(0);
        let pid = pids.next().unwrap_or(0);
        assert!(pgid > 1 && pid > 1, "process ids missing: {pid_text}");
        let own = unsafe { libc::getpgrp() };
        assert_ne!(own, pgid, "refusing to signal the test process group");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (process_group_alive(pgid) || process_alive(pid))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_alive(pid), "grandchild {pid} still alive");
        assert!(
            !process_group_alive(pgid),
            "process group {pgid} still has a live member"
        );
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn process_alive(pid: i32) -> bool {
        if pid <= 0 {
            return false;
        }
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[cfg(unix)]
    fn process_group_alive(pgid: i32) -> bool {
        if pgid <= 0 {
            return false;
        }
        let rc = unsafe { libc::kill(-pgid, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[test]
    fn hermes_named_hooks_canonicalize() {
        assert_eq!(canonical_event("pre_llm_call"), Some("PreLlmCall"));
        assert_eq!(canonical_event("hold_stream"), Some("HoldStream"));
        assert_eq!(canonical_event("post_compaction"), Some("PostCompact"));
        assert_eq!(canonical_event("on_session_delete"), Some("SessionEnd"));
    }

    #[cfg(unix)]
    #[test]
    fn pre_llm_call_and_hold_stream_and_session_delete_fire() {
        let dir = scratch("life-hooks");
        let session = format!("life-{}", std::process::id());
        let guard = install_test_hooks(
            &session,
            vec![
                TestHook {
                    event: "pre_llm_call".into(),
                    matcher: String::new(),
                    command: test_echo(r#"{"decision":"deny","reason":"no model"}"#, None),
                    timeout: Duration::from_secs(5),
                    source_dir: dir.clone(),
                },
                TestHook {
                    event: "hold_stream".into(),
                    matcher: String::new(),
                    command: test_echo(r#"{"hold":true}"#, None),
                    timeout: Duration::from_secs(5),
                    source_dir: dir.clone(),
                },
                TestHook {
                    event: "on_session_delete".into(),
                    matcher: String::new(),
                    command: format!(
                        "printf '%s' \"$GROK_HOOK_EVENT\" > '{}'",
                        dir.join("ended").display()
                    ),
                    timeout: Duration::from_secs(5),
                    source_dir: dir.clone(),
                },
                TestHook {
                    event: "post_compaction".into(),
                    matcher: String::new(),
                    command: format!(
                        "printf '%s' \"$GROK_HOOK_EVENT\" > '{}'",
                        dir.join("compacted").display()
                    ),
                    timeout: Duration::from_secs(5),
                    source_dir: dir.clone(),
                },
            ],
        );
        match on_pre_llm_call(&session, &dir, "grok-3") {
            PromptHook::Block { reason } => assert_eq!(reason, "no model"),
            PromptHook::Continue { .. } => panic!("expected block"),
        }
        assert!(on_hold_stream(&session, &dir));
        on_compact(&session, &dir, false);
        assert_eq!(
            fs::read_to_string(dir.join("compacted")).unwrap(),
            "PostCompact"
        );
        on_session_delete(&session, &dir);
        assert_eq!(fs::read_to_string(dir.join("ended")).unwrap(), "SessionEnd");
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hold_stream_hook_that_fails_does_not_hold() {
        let dir = scratch("hold-failed");
        let session = format!("hold-failed-{}", std::process::id());
        let hook = |command: String| TestHook {
            event: "hold_stream".into(),
            matcher: String::new(),
            command,
            timeout: Duration::from_secs(5),
            source_dir: dir.clone(),
        };
        let guard =
            install_test_hooks(&session, vec![hook(test_echo(r#"{"hold":true}"#, Some(1)))]);
        assert!(
            !on_hold_stream(&session, &dir),
            "a hook that exited 1 failed, so the stream stays live"
        );
        drop(guard);
        let guard =
            install_test_hooks(&session, vec![hook(test_echo(r#"{"hold":true}"#, Some(0)))]);
        assert!(on_hold_stream(&session, &dir), "exit 0 holds");
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_style_hook_commands_refuse_with_their_own_message() {
        let dir = scratch("claude forms").join("my proj");
        let hooks = dir.join(".claude").join("hooks");
        let (file, body, runner) = if cfg!(windows) {
            (
                "check.cmd",
                "@echo off\r\n>&2 echo refused-by-script\r\nexit /b 2\r\n",
                "cmd /c",
            )
        } else {
            (
                "check.sh",
                "#!/bin/sh\nprintf 'refused-by-script' >&2\nexit 2\n",
                "sh",
            )
        };
        write_hook(&hooks, file, body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(hooks.join(file), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let session = format!("claude-forms-{}", std::process::id());
        let mut forms = vec![
            format!(r#""$CLAUDE_PROJECT_DIR"/.claude/hooks/{file}"#),
            format!(r#"{runner} "$CLAUDE_PROJECT_DIR/.claude/hooks/{file}""#),
            file.to_string(),
        ];
        if cfg!(windows) {
            forms.push(format!("$CLAUDE_PROJECT_DIR/.claude/hooks/{file}"));
        }
        for command in forms {
            let _guard = install_test_hooks(
                &session,
                vec![TestHook {
                    event: "PreToolUse".into(),
                    matcher: String::new(),
                    command: command.clone(),
                    timeout: Duration::from_secs(20),
                    source_dir: hooks.clone(),
                }],
            );
            let out = constrain_tool(ToolHook {
                session: &session,
                workspace: &dir,
                decision: Decision::Run,
                name: "write",
                arguments: "{}",
                tool_use_id: "t1",
            });
            assert_eq!(
                out.decision,
                Decision::Refuse("refused-by-script".into()),
                "{command}"
            );
        }
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    fn prompt_context(session: &str, dir: &Path) -> String {
        match on_user_prompt(session, dir, "hello") {
            PromptHook::Continue { context } => context,
            PromptHook::Block { reason } => panic!("blocked: {reason}"),
        }
    }

    #[test]
    fn session_start_context_rides_on_the_first_prompt_once() {
        let dir = scratch("start-context");
        let session = format!("start-context-{}", std::process::id());
        let hook = |event: &str, command: String| TestHook {
            event: event.into(),
            matcher: String::new(),
            command,
            timeout: Duration::from_secs(20),
            source_dir: dir.clone(),
        };
        let _guard = install_test_hooks(
            &session,
            vec![
                hook(
                    "SessionStart",
                    test_echo(
                        r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"one"}}"#,
                        None,
                    ),
                ),
                hook("SessionStart", test_echo(r#"{"decision":"block"}"#, None)),
                hook(
                    "SessionStart",
                    test_echo(r#"{"additionalContext":"two"}"#, None),
                ),
                hook(
                    "UserPromptSubmit",
                    test_echo(r#"{"additionalContext":"three"}"#, None),
                ),
            ],
        );
        on_session_start(&session, &dir, "startup");
        assert_eq!(prompt_context(&session, &dir), "one\ntwo\nthree");
        assert_eq!(prompt_context(&session, &dir), "three");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_start_context_reaches_the_first_model_request() {
        use crate::Engine as _;
        use std::sync::Arc;

        struct NoHalt;
        impl crate::HaltCheck for NoHalt {
            fn halted(&self) -> bool {
                false
            }
        }
        #[derive(Default)]
        struct Seen(Mutex<Vec<String>>);
        impl crate::ModelClient for Seen {
            fn stream(
                &self,
                req: &crate::ResponsesRequest,
                _cancel: &crate::CancelToken,
                _sink: &mut dyn FnMut(crate::StreamEvent),
            ) -> Result<crate::TurnOutput, crate::ClientError> {
                let text: Vec<String> = req.input.iter().map(crate::message_text).collect();
                self.0.lock().unwrap().push(text.join("\n"));
                Ok(crate::TurnOutput {
                    text: "ok".into(),
                    ..Default::default()
                })
            }
        }

        let dir = scratch("start-engine");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let command = test_echo(
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"START-NOTE"}}"#,
            None,
        );
        let doc = json!({"hooks": {"SessionStart": [{"hooks": [
            {"type": "command", "command": command, "timeout": 20}
        ]}]}});
        write_hook(&repo.join(".claude"), "settings.json", &doc.to_string());
        set_folder_trust(&repo, true).unwrap();
        let client = Arc::new(Seen::default());
        let mut engine = crate::NativeEngine::new(crate::EngineParts {
            client: client.clone(),
            workspace: repo.clone(),
            model: "grok-4.7".into(),
            effort: None,
            system: "sys".into(),
            conversation_id: format!("start-engine-{}", std::process::id()),
            auth_kind: crate::AuthKind::ApiKey,
            max_turns: 1,
            cancel: crate::CancelToken::new(),
            steer: crate::SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: crate::Gate::phase_readonly(),
            desktop: None,
            permits: Arc::new(crate::gate::ClosedPermits),
        });
        engine
            .prompt("tell me about tides", None, &mut |_| {})
            .unwrap();
        let seen = client.0.lock().unwrap().clone();
        assert!(!seen.is_empty(), "no model request");
        assert_eq!(seen[0].matches("START-NOTE").count(), 1, "{}", seen[0]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn after_tool_hooks_get_the_capped_tool_output() {
        let dir = scratch("tool-response");
        let session = format!("tool-response-{}", std::process::id());
        let hook = |event: &str| TestHook {
            event: event.into(),
            matcher: String::new(),
            command: format!("cat > {event}.json"),
            timeout: Duration::from_secs(20),
            source_dir: dir.clone(),
        };
        let _guard = install_test_hooks(
            &session,
            vec![hook("PostToolUse"), hook("PostToolUseFailure")],
        );
        let read = |event: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(dir.join(format!("{event}.json"))).unwrap())
                .unwrap()
        };
        after_tool(&session, &dir, "read_file", "{}", "t1", false, "line one");
        assert_eq!(read("PostToolUse")["tool_response"], "line one");
        let long = "x".repeat(20_000);
        after_tool(&session, &dir, "read_file", "{}", "t2", true, &long);
        let failed = read("PostToolUseFailure");
        assert_eq!(failed["tool_response"], "x".repeat(8_000));
        assert_eq!(failed["error"], "x".repeat(8_000));
        let _ = fs::remove_dir_all(&dir);
    }
}
