//! Workspace tools. `execute` stays read-only. `dispatch` runs the gated set.

mod apply_patch;
pub(crate) mod batch;
pub(crate) mod blender;
pub(crate) mod board_cards;
pub(crate) mod cad;
mod code_explore;
pub(crate) mod coding;
pub(crate) mod connections;
pub(crate) mod control;
mod defs;
mod desktop;
pub(crate) mod fence;
pub(crate) mod file_ops;
pub(crate) mod free_modes;
mod glob;
mod grep;
pub(crate) mod hangout;
pub(crate) mod home_assistant;
pub(crate) mod home_device_change;
pub(crate) mod home_matter;
mod html_md;
mod list_dir;
pub(crate) mod local_ai;
pub(crate) mod lock;
pub(crate) mod lsp;
pub(crate) mod media;
mod models_check;
pub(crate) mod mods;
mod multi_edit;
pub(crate) mod output_budget;
mod patch;
mod pc_scope;
pub(crate) mod ports;
pub(crate) mod preference;
pub(crate) mod project_folder;
pub(crate) mod print3d;
pub(crate) mod ptc;
pub mod rank;
mod read_file;
pub(crate) mod registry;
mod repo_map;
pub(crate) mod run_routine;
pub(crate) mod save_routine;
mod schema_check;
mod search_replace;
pub mod search_route;
pub(crate) mod seen;
mod session_search;
pub(crate) mod set;
pub(crate) mod shell;
mod show_panel;
pub(crate) mod spool;
pub(crate) mod taint;
pub(crate) mod talk;
pub(crate) mod term_text;
mod web_fetch;
pub(crate) mod web_search;
pub(crate) mod workspace_tools;
mod write;

#[cfg(test)]
mod file_tools_tests;

pub use registry::Settings as DeferredToolsSettings;
#[cfg(test)]
pub(crate) use schema_check::unsupported_keywords;
pub(crate) use schema_check::{
    empty_multi_param_call, local_schema_miss, schema_message, PLAIN_SCHEMA_ERROR, SCHEMA_GAVE_UP,
    SCHEMA_MISS_START,
};
pub use set::{chat_code_tool_refusal, is_code_only_tool, is_project_nav_tool, PROJECT_NAV_TOOLS};
pub use set::{
    schemas_for_job, tool_set_for_kind, tool_set_refusal, ToolSet, CHAT_CODE_TOOL_REFUSED,
    CHAT_FILE_TOOLS, CODE_ONLY_TOOLS, PC_TOOLS, TOOL_SET_OUTSIDE,
};
pub(crate) use web_fetch::{dial_host, parse_public_url};
pub use web_fetch::{fetch_public_markdown, public_only_resolve};
#[cfg(test)]
pub(crate) use web_fetch::{FetchResp, PageFetch};
pub use web_search::{
    brave_key_present, seal_brave_key, searxng_url_problem, Backend as WebSearchBackend,
    Settings as WebSearchSettings, BACKENDS as WEB_SEARCH_BACKENDS,
};

/// Whether `{config_dir}/deferred_tools.toml` has `enabled = true`.
/// `generative_ui.toml` turns show_panel and the chat's panels on, read the one way.
pub fn generative_ui_enabled(config_dir: &Path) -> bool {
    show_panel::enabled(config_dir)
}

pub fn deferred_tools_enabled(config_dir: &Path) -> bool {
    registry::settings(config_dir).enabled
}

pub fn deferred_tools_settings(config_dir: &Path) -> DeferredToolsSettings {
    registry::settings(config_dir)
}

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

pub use crate::gate::{is_readonly, READ_ONLY_PHASE};

use crate::gate::{self, DeskFlags, Gate};
use crate::tasks::TaskHub;

/// Why a tool failed, when the tool set a kind. Absent on older plain
/// [`ToolOutput::err`] results so those call sites stay unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolErrorKind {
    NotFound,
    Denied,
    BadArguments,
    StaleOrConflict,
    Timeout,
    Transient,
    MissingCredential,
    Other,
}

impl ToolErrorKind {
    pub const ALL: [Self; 8] = [
        Self::NotFound,
        Self::Denied,
        Self::BadArguments,
        Self::StaleOrConflict,
        Self::Timeout,
        Self::Transient,
        Self::MissingCredential,
        Self::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Denied => "denied",
            Self::BadArguments => "bad_arguments",
            Self::StaleOrConflict => "stale_or_conflict",
            Self::Timeout => "timeout",
            Self::Transient => "transient",
            Self::MissingCredential => "missing_credential",
            Self::Other => "other",
        }
    }

    /// One backed-off retry is only for a transient fault; every other kind
    /// is deterministic (change approach, do not repeat).
    pub fn is_transient(self) -> bool {
        matches!(self, Self::Transient)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolOutput {
    pub text: String,
    pub image_data_url: Option<String>,
    pub failed: bool,
    /// An MCP App view to host in chat when this MCP tool named a `ui://` resource.
    /// Boxed: the view carries whole HTML pages and would bloat every tool result.
    pub mcp_app: Option<Box<crate::mcp::McpAppView>>,
    /// Structured failure kind; `None` when the tool left the result as prose only.
    pub error_kind: Option<ToolErrorKind>,
    /// One-line recovery hint for the model; `None` when no kind was set.
    pub recovery_hint: Option<String>,
    /// The `preference` tool stored the user's answer. Its other successes
    /// store nothing.
    pub preference_saved: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            image_data_url: None,
            failed: false,
            mcp_app: None,
            error_kind: None,
            recovery_hint: None,
            preference_saved: false,
        }
    }

    pub fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            image_data_url: None,
            failed: true,
            mcp_app: None,
            error_kind: None,
            recovery_hint: None,
            preference_saved: false,
        }
    }

    /// Failed result with a kind and one-line hint. The model-facing text
    /// starts with a stable `[kind] hint` prefix, then the tool's own words.
    pub fn err_kind(text: impl Into<String>, kind: ToolErrorKind, hint: impl Into<String>) -> Self {
        let body = text.into();
        let hint = hint.into();
        Self {
            text: format!("[{}] {hint}\n{body}", kind.as_str()),
            image_data_url: None,
            failed: true,
            mcp_app: None,
            error_kind: Some(kind),
            recovery_hint: Some(hint),
            preference_saved: false,
        }
    }

    /// The `[kind] hint` line a failed result with a kind shows the model
    /// first. `None` for a success or a failure left as prose.
    pub fn error_line(&self) -> Option<String> {
        if !self.failed {
            return None;
        }
        Some(format!(
            "[{}] {}",
            self.error_kind?.as_str(),
            self.recovery_hint.as_deref()?
        ))
    }

    /// Put [`Self::error_line`] back on top when something after the tool
    /// (a fence, a guidance rewrite) moved or replaced it. Success results and
    /// plain failures are left as they are.
    pub fn ensure_error_line(&mut self) {
        if let Some(line) = self.error_line() {
            if !self.text.starts_with(&line) {
                self.text = format!("{line}\n{}", self.text);
            }
        }
    }
}

/// `text` past a leading `[kind] hint` line, as [`ToolOutput::err_kind`]
/// writes it: the tool's own words. Text with no such line is returned whole.
pub(crate) fn without_error_line(text: &str) -> &str {
    let Some((first, rest)) = text.split_once('\n') else {
        return text;
    };
    let kind = first
        .strip_prefix('[')
        .and_then(|line| line.split_once("] "))
        .map(|(kind, _)| kind);
    if kind.is_some_and(|k| ToolErrorKind::ALL.iter().any(|known| known.as_str() == k)) {
        rest
    } else {
        text
    }
}

/// Classify a network / fetch / MCP transport error as timeout, transient,
/// missing credential, or none (leave as plain prose).
pub(crate) fn classify_transport_err(err: &str) -> Option<(ToolErrorKind, &'static str)> {
    let e = err.to_ascii_lowercase();
    if e.contains("http 401") || e.contains("unauthorized") || e.contains("sign in") {
        return Some((
            ToolErrorKind::MissingCredential,
            "Sign in again or refresh the connector credentials.",
        ));
    }
    if e.contains("timed out") || e.contains("timeout") {
        return Some((
            ToolErrorKind::Timeout,
            "Retry later or raise the timeout; do not hammer the same call.",
        ));
    }
    if e.contains("dns")
        || e.contains("connection")
        || e.contains("reset")
        || e.contains("broken pipe")
        || e.contains("unreachable")
        || e.contains("temporarily")
        || e.contains("503")
        || e.contains("502")
        || e.contains("429")
        || e.contains("eof")
    {
        return Some((
            ToolErrorKind::Transient,
            "Wait briefly and retry once; then change approach if it fails again.",
        ));
    }
    None
}

/// How long to wait before one automatic retry of a transient tool failure.
pub(crate) const TRANSIENT_TOOL_BACKOFF: std::time::Duration = std::time::Duration::from_millis(50);

/// When `first` is a transient failure, sleep once and run `redo`. Any other
/// kind (or no kind) is returned unchanged.
pub(crate) fn retry_transient_once(
    first: ToolOutput,
    redo: impl FnOnce() -> ToolOutput,
) -> (ToolOutput, bool) {
    if !first.error_kind.is_some_and(ToolErrorKind::is_transient) {
        return (first, false);
    }
    std::thread::sleep(TRANSIENT_TOOL_BACKOFF);
    (redo(), true)
}

pub trait DesktopOps {
    fn halted(&self) -> bool;
    fn locked(&self) -> bool;
    fn call(&self, name: &str, args: &Value) -> ToolOutput;
    /// `args` plus what the hard gate reads beside them: the focused window
    /// and the control under a click, as path A adds. Never sent to the
    /// desktop. The default adds nothing.
    fn hint(&self, _name: &str, args: &Value) -> Value {
        args.clone()
    }
    /// [`LOOK_AT_SCREEN`]: a screenshot that only looks. In a chat it works
    /// with desktop control off, so a wrapper that switches control off must
    /// still pass it there. An unattended run has nobody to ask, so its
    /// wrapper refuses a look once the switch is off.
    fn look(&self, args: &Value) -> ToolOutput {
        self.call("screenshot", args)
    }
}

/// The look-only screenshot tool. It runs in the app, not the shell.
pub const LOOK_AT_SCREEN: &str = "look_at_screen";

pub struct ToolCtx<'a> {
    pub workspace: &'a Path,
    pub desktop: Option<&'a dyn DesktopOps>,
    pub stop: &'a dyn Fn() -> bool,
    pub tasks: Option<Arc<TaskHub>>,
    /// Subagent that started this call. Its commands are killed with it.
    pub owner: Option<&'a str>,
    /// Chat session id for deferred tool schema state (R4).
    pub session: Option<&'a str>,
    /// Shows a shell command's output while it runs, on the calling thread.
    pub live: Option<&'a dyn Fn(term_text::LiveChunk)>,
}

pub fn tool_schemas() -> Vec<Value> {
    vec![
        read_file::schema(),
        list_dir::schema(),
        grep::schema(),
        glob::schema(),
        control::output_schema(),
        control::scheduler_list_schema(),
        crate::skills::schema(),
        crate::repair::schema(),
    ]
}

pub fn schemas_for(gate: &Gate) -> Vec<Value> {
    registry::schemas_for(gate)
}

/// Bind the chat session for deferred tool schemas on this thread (R4).
pub fn bind_deferred_session(session: &str) {
    registry::bind_session(session);
}

/// Reset loaded deferred schemas for a new user turn.
pub fn begin_deferred_turn(session: &str) {
    registry::begin_turn(session);
}

/// Item 33: count a chat's session in its workspace and freeze the workspace's
/// up-front tool list for it. A chat already started keeps its list.
pub fn start_workspace_session(session: &str, workspace: &Path) {
    project_folder::set_initial_workspace(session, workspace);
    // Tests that share a config folder would count each other's sessions.
    if cfg!(test) && crate::perm::pinned_config().is_none() {
        return;
    }
    workspace_tools::start(&crate::perm::config_dir(), session, workspace);
}

/// LO-45: give the chat's Brief to the tool router. The first Brief picks the
/// chat's tool profile; a later work Brief upgrades a Talk chat.
pub fn note_turn_brief(session: &str, brief: &crate::brain::Brief) {
    registry::note_brief(session, brief);
}

/// A read-only tool for `session`'s chat, off the loop's thread.
pub fn execute(workspace: &Path, session: &str, name: &str, arguments: &str) -> ToolOutput {
    if !is_readonly(name) {
        return ToolOutput::err(gate::readonly_refusal(name));
    }
    let args = match parse_args(arguments) {
        Ok(args) => args,
        Err(output) => return output,
    };
    if let Some(refused) = crate::scratch::refuse_tool(session, name, &args) {
        return ToolOutput::err(refused);
    }
    let stop = || false;
    let ctx = ToolCtx {
        workspace,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some(session),
        live: None,
    };
    dispatch_readonly(&ctx, name, &args)
}

pub fn dispatch(ctx: &ToolCtx<'_>, name: &str, arguments: &str) -> ToolOutput {
    dispatch_for_job(ctx, name, arguments, None)
}

/// Like [`dispatch`], but refuses tools outside `set` with [`TOOL_SET_OUTSIDE`].
pub fn dispatch_for_job(
    ctx: &ToolCtx<'_>,
    name: &str,
    arguments: &str,
    set: Option<&ToolSet>,
) -> ToolOutput {
    #[cfg(test)]
    output_budget::note_dispatch();
    if let Some(session) = ctx.session {
        registry::bind_session(session);
    }
    // A tool that runs other tools here (a routine's steps) runs them in
    // this run, so they take its origin (`crate::web_origin`).
    let _run = crate::web_origin::RunScope::enter(ctx.session);
    if let Some(session) = ctx.session {
        if crate::code_guard::is_chat_only(session)
            && set::chat_code_tool_blocked(name, ctx.workspace)
        {
            return ToolOutput::err(set::chat_code_tool_refusal(name));
        }
    }
    if let Some(set) = set {
        if !set.allows(name) {
            return ToolOutput::err(set::tool_set_refusal(name));
        }
    }
    if let Some(why) = ctx.session.and_then(|s| coding::refusal(s, name)) {
        return ToolOutput::err(why);
    }
    if let Some(session) = ctx.session {
        workspace_tools::note_use(&crate::perm::config_dir(), session, name);
    }
    let args = match parse_args(arguments) {
        Ok(args) => args,
        Err(output) => return output,
    };
    if let Some(refused) = ctx
        .session
        .and_then(|session| crate::scratch::refuse_tool(session, name, &args))
    {
        return ToolOutput::err(refused);
    }
    if name == registry::TOOL_SEARCH {
        return registry::run_tool_search(&args);
    }
    if name == registry::LOAD_TOOL_SCHEMA {
        return registry::run_load_tool_schema(&args);
    }
    if name == show_panel::SHOW_PANEL {
        return show_panel::run(&args);
    }
    if crate::temporal_memory::is_tool(name) {
        return crate::self_manage::run_native(name, &args, ctx.session);
    }
    if is_readonly(name) {
        return dispatch_readonly(ctx, name, &args);
    }
    let sliced = print3d::prepare::SlicedFiles::before(name);
    let output = dispatch_writing(ctx, set, name, &args);
    sliced.announce(name);
    output
}

fn dispatch_writing(
    ctx: &ToolCtx<'_>,
    set: Option<&ToolSet>,
    name: &str,
    args: &Value,
) -> ToolOutput {
    if crate::self_manage::self_tool(name).is_some() {
        // Path E: the loop already asked `harness::decide` (via `decide_with`).
        return crate::self_manage::run_native(name, args, ctx.session);
    }
    if let Some(output) = crate::mcp::try_dispatch(name, args, ctx.stop) {
        return output;
    }
    match name {
        file_ops::APPLY_PATCH => apply_patch::run(ctx.workspace, ctx.session, args),
        file_ops::DELETE_FILE => file_ops::run_delete(ctx.workspace, ctx.session, args),
        file_ops::MULTI_EDIT => multi_edit::run(ctx.workspace, ctx.session, args),
        file_ops::RENAME_PATH => file_ops::run_rename(ctx.workspace, ctx.session, args),
        "write" => write::run(ctx.workspace, ctx.session, args),
        "search_replace" => search_replace::run(ctx.workspace, ctx.session, args),
        "run_terminal_command" => run_shell_in(ctx, args),
        "kill_command_or_subagent" => control::kill_in(ctx, args),
        control::MERGE_WORK => control::merge(ctx, args),
        "monitor" => control::monitor(ctx, args),
        "scheduler_create" => control::scheduler_create(args, ctx.session),
        "scheduler_delete" => control::scheduler_delete(args),
        ptc::NAME => ptc::run(ctx, args),
        run_routine::NAME => run_routine::run(ctx, args),
        save_routine::NAME => save_routine::run(ctx, args),
        "connection_delete" => connections::delete(args),
        local_ai::SELFTEST => local_ai::selftest(args),
        mods::PREPARE => mods::run(name, args),
        home_assistant::CALL_SERVICE
        | home_assistant::SET_POWER
        | home_assistant::SET_LEVEL
        | home_assistant::SET_COLOR
        | home_assistant::SET_TEMPERATURE
        | home_assistant::UNLOCK
        | home_assistant::LOCK
        | home_assistant::OPEN_COVER
        | home_assistant::CLOSE_COVER
        | home_assistant::ARM
        | home_assistant::DISARM
        | home_assistant::RUN_SCENE => home_assistant::run(name, args),
        print3d::prepare::REPAIR | print3d::prepare::SLICE => {
            print3d::prepare::run(ctx, name, args)
        }
        print3d::tune::TUNE => print3d::tune::run(ctx, args),
        print3d::ledger::WRITE => print3d::ledger::run(ctx, name, args),
        print3d::ADD | print3d::UPLOAD | print3d::START | print3d::CONTROL => {
            print3d::run(ctx, set, name, args)
        }
        blender::RUN_SCRIPT | blender::PREVIEW | blender::INSTALL_BRIDGE => {
            blender::run(ctx, name, args)
        }
        cad::COMPILE | cad::GEN3D | cad::REPAIR_EXPORT => cad::run(ctx, name, args),
        crate::repair::APPLY_TOOL => crate::repair::apply_tool_run(args),
        crate::repair::UNDO_TOOL => crate::repair::undo_tool_run(args),
        "web_fetch" => web_fetch::run_with_ports(args, ctx.workspace),
        "web_search" => web_search::run_with_ports(args, ctx.stop),
        "image_generate" | "image_edit" | "video_generate" | "video_edit" | "video_extend" => {
            media::run_with_ports(name, args, ctx.stop)
        }
        LOOK_AT_SCREEN => match run_desktop(ctx) {
            Some(desktop) => fence_desktop("screenshot", desktop.look(args)),
            None => ToolOutput::err("There is no screen to look at here."),
        },
        "screenshot" | "screen_controls" | "click" | "set_control_text" | "move" | "drag"
        | "scroll" | "type" | "key" => match run_desktop(ctx) {
            Some(desktop) => fence_desktop(name, desktop.call(name, args)),
            None => ToolOutput::err(*nyx_core::desktop_mcp::OFF_MSG),
        },
        other => {
            #[cfg(test)]
            if let Some(body) = written_stub_result(other) {
                return ToolOutput::ok(body);
            }
            ToolOutput::err(gate::readonly_refusal(other))
        }
    }
}

/// The desktop this call may use: none in a run that started from a paired
/// browser's words, whatever desktop it was handed.
fn run_desktop<'a>(ctx: &ToolCtx<'a>) -> Option<&'a dyn DesktopOps> {
    let allowed = || crate::web_origin::desktop_allowed(crate::web_origin::of(ctx.session));
    ctx.desktop.filter(|_| allowed())
}

fn run_shell_in(ctx: &ToolCtx<'_>, args: &Value) -> ToolOutput {
    let typed = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(why) = shell::names_a_tool(typed) {
        return ToolOutput::err(why);
    }
    let background = args
        .get("is_background")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let elevated = args
        .get("elevated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if elevated && background {
        return ToolOutput::err(
            "elevated: true cannot run in the background; drop is_background and try again.",
        );
    }
    if !background {
        // Asking `stop` first lets a halt seen there reach the tasks.
        let halted = || {
            (ctx.stop)();
            ctx.tasks
                .as_ref()
                .is_some_and(|hub| hub.is_halted_everywhere())
        };
        // Where background tasks are on, a command that outlives its timeout
        // keeps running as one instead of being killed.
        let Some(tasks) = ctx.tasks.as_ref() else {
            return shell::run_adoptable(
                ctx.workspace,
                ctx.session,
                args,
                (ctx.stop, &halted),
                None,
                ctx.live,
            );
        };
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut adopt = |proc| tasks.adopt(proc, ctx.workspace, &command, ctx.owner);
        return shell::run_adoptable(
            ctx.workspace,
            ctx.session,
            args,
            (ctx.stop, &halted),
            Some(&mut adopt),
            ctx.live,
        );
    }
    let Some(tasks) = ctx.tasks.as_ref() else {
        return ToolOutput::err("background tasks are not available on this run");
    };
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if command.is_empty() {
        return ToolOutput::err("command is required");
    }
    let run_in = match shell::working_dir(ctx.workspace, args) {
        Ok(dir) => dir,
        Err(why) => return ToolOutput::err(why),
    };
    // Snapshot first, as a foreground command does, so `/rewind step` can
    // undo what it does to the tree.
    crate::file_checkpoint::before_shell(ctx.workspace, command);
    let launch = shell::Launch::new(run_in.as_deref().unwrap_or(ctx.workspace), command, args);
    match tasks.spawn_for(ctx.workspace, &launch, ctx.owner) {
        Ok(id) => ToolOutput::ok(format!("task id: {id}\nstatus: running")),
        Err(err) => ToolOutput::err(err),
    }
}

pub fn desk_flags(name: &str, gate: &Gate, desktop: Option<&dyn DesktopOps>) -> Option<DeskFlags> {
    // A look needs no desktop control, but Halt and a locked screen still hold it.
    let look = name == LOOK_AT_SCREEN;
    if !look && (!gate::is_desktop(name) || !gate.desktop) {
        return None;
    }
    let desktop = desktop?;
    if desktop.halted() {
        return Some(DeskFlags {
            halted: true,
            locked: false,
        });
    }
    Some(DeskFlags {
        halted: false,
        locked: desktop.locked(),
    })
}

fn dispatch_readonly(ctx: &ToolCtx<'_>, name: &str, args: &Value) -> ToolOutput {
    if let Some(refused) = ctx
        .session
        .and_then(|session| crate::scratch::refuse_tool(session, name, args))
    {
        return ToolOutput::err(refused);
    }
    if ctx.session.is_some_and(crate::code_guard::is_chat_only)
        && set::chat_code_tool_blocked(name, ctx.workspace)
    {
        return ToolOutput::err(set::chat_code_tool_refusal(name));
    }
    if name == show_panel::SHOW_PANEL {
        return show_panel::run(args);
    }
    if matches!(name, "recall_memory" | "pulse_read") {
        return crate::self_manage::run_native(name, args, ctx.session);
    }
    match name {
        "read_file" => read_file::run(ctx.workspace, ctx.session, args),
        board_cards::NAME => board_cards::run(ctx.workspace, args),
        "list_dir" => list_dir::run(ctx.workspace, args),
        // A scratch chat's search skips every MEMORY.md.
        "grep" if ctx.session.is_some_and(crate::scratch::is_scratch) => {
            grep::run_in(ctx.workspace, args, true)
        }
        "grep" => grep::run(ctx.workspace, args),
        "glob" => glob::run(ctx.workspace, args),
        lsp::NAME => lsp::run(ctx.workspace, ctx.session, args),
        repo_map::NAME => repo_map::run(ctx.workspace, args),
        code_explore::NAME => code_explore::run_until(ctx.workspace, args, ctx.stop),
        "get_command_or_subagent_output" => control::output(ctx.tasks.as_ref(), args),
        "scheduler_list" => control::scheduler_list(),
        // MCP connector search; `tool_search` below is the native deferred index.
        "search_tool" => crate::mcp::search_output(args),
        registry::TOOL_SEARCH => registry::run_tool_search(args),
        registry::LOAD_TOOL_SCHEMA => registry::run_load_tool_schema(args),
        "skill" => crate::skills::tool_run_for_session(ctx.workspace, ctx.session, args),
        "diagnose" => crate::repair::tool_run(args),
        crate::repair::RESTORE_TOOL | crate::repair::REPAIR_TOOL => {
            crate::repair::stub_tool_run(args)
        }
        local_ai::STATUS => local_ai::status(args),
        models_check::NAME => models_check::run(args),
        session_search::NAME => session_search::run(ctx.session, args),
        ptc::NAME => ptc::run(ctx, args),
        mods::SEARCH | mods::DETAIL | mods::INSTALLED => mods::run(name, args),
        home_assistant::LIST_ENTITIES
        | home_assistant::LIST_DEVICES
        | home_assistant::GET_STATE
        | home_assistant::LIST_SERVICES => home_assistant::run(name, args),
        print3d::prepare::MODELS | print3d::prepare::INSPECT | print3d::prepare::PROFILES => {
            print3d::prepare::run(ctx, name, args)
        }
        print3d::ledger::READ | print3d::ledger::HISTORY => print3d::ledger::run(ctx, name, args),
        print3d::PRINTERS | print3d::STATUS | print3d::PREFLIGHT => {
            print3d::run(ctx, None, name, args)
        }
        blender::INSPECT => blender::run(ctx, name, args),
        cad::STATUS => cad::run(ctx, name, args),
        other => ToolOutput::err(format!("{READ_ONLY_PHASE}: `{other}` is not available.")),
    }
}

/// Screenshot (and other desktop reads that return screen / AX text) are
/// outside data. Short click/type acks stay plain.
fn fence_desktop(name: &str, mut out: ToolOutput) -> ToolOutput {
    if out.failed || out.text.is_empty() {
        return out;
    }
    if name == "screenshot" || out.text.len() > 80 {
        out.text = fence::fence("desktop", &out.text);
    }
    out
}

fn parse_args(arguments: &str) -> Result<Value, ToolOutput> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.as_object().is_some() => Ok(value),
        Ok(_) => Err(ToolOutput::err(
            "arguments must be a JSON object: send the call again with them as one object",
        )),
        Err(err) => Err(ToolOutput::err(format!(
            "arguments are not JSON ({err}): send the call again with valid JSON"
        ))),
    }
}

/// Whether a call's arguments parse the way [`parse_args`] takes them.
pub fn args_parse(arguments: &str) -> bool {
    parse_args(arguments).is_ok()
}

/// File and shell tools. A chat with no folder cannot run them.
pub fn needs_workspace(name: &str) -> bool {
    file_ops::is_file_change(name)
        || matches!(
            name,
            "read_file"
                | "list_dir"
                | "grep"
                | "glob"
                | "lsp"
                | "repo_map"
                | "code_explore"
                | "run_terminal_command"
                | "run_tool_script"
                | "blender_run_script"
                | cad::COMPILE
                | cad::GEN3D
                | cad::REPAIR_EXPORT
        )
}

/// No folder was picked, or the path is not a directory on disk.
pub fn workspace_missing(path: &Path) -> bool {
    path.as_os_str().is_empty() || !path.is_dir()
}

/// Clear, actionable error when the workspace folder is missing or unreadable.
pub(crate) fn workspace_unavailable_error(workspace: &Path, err: &std::io::Error) -> String {
    let raw = workspace.to_string_lossy();
    let windows =
        cfg!(windows) || raw.starts_with(r"\\?\") || (raw.len() >= 2 && raw.as_bytes()[1] == b':');
    let shown = nyx_core::canonical_session_cwd(&raw, windows);
    if shown.is_empty() {
        format!(
            "workspace is not available ({err}): no workspace folder is set. Pick a folder in Chat or Settings → Workspace, then try again."
        )
    } else {
        format!(
            "workspace is not available at `{shown}` ({err}). Create that folder or pick an existing folder in Chat or Settings → Workspace, then try again."
        )
    }
}

/// Lexical `..` and symlink targets that leave the canonical workspace are rejected.
pub fn confine(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let root_c = root
        .canonicalize()
        .map_err(|e| workspace_unavailable_error(root, &e))?;
    let raw = raw.trim();
    if raw.is_empty() || raw == "." {
        return Ok(root_c);
    }
    let path = Path::new(raw);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("path escapes the workspace".into());
    }
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root_c.join(path)
    };
    let rel = if joined.starts_with(&root_c) {
        joined
            .strip_prefix(&root_c)
            .unwrap_or(Path::new(""))
            .to_path_buf()
    } else if path.is_absolute() {
        // One folder has many spellings: `C:\x` and `\\?\C:\x` or an 8.3
        // short name on Windows, `/var` for `/private/var` on macOS, a link
        // anywhere. Compare where the part of the path that exists really is.
        canonical_prefix(path)
            .strip_prefix(&root_c)
            .map_err(|_| "path escapes the workspace")?
            .to_path_buf()
    } else {
        path.to_path_buf()
    };
    let mut acc = root_c.clone();
    for comp in rel.components() {
        match comp {
            Component::Normal(name) => {
                acc.push(name);
                match std::fs::symlink_metadata(&acc) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        let target = std::fs::canonicalize(&acc)
                            .map_err(|e| format!("symlink escapes the workspace: {e}"))?;
                        if !target.starts_with(&root_c) {
                            return Err("symlink escapes the workspace".into());
                        }
                        acc = target;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        // A missing final component stays lexical once its parents are inside.
                    }
                }
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) | Component::ParentDir => {
                return Err("path escapes the workspace".into());
            }
        }
    }
    if !acc.starts_with(&root_c) {
        return Err("path escapes the workspace".into());
    }
    Ok(acc)
}

/// Where a file tool's path lands: anywhere on the PC. A full path (`/…`,
/// `C:\…`, `~/…`) is taken as written; a relative path is read from the
/// workspace, `..` included. The part of the path that exists is resolved, so
/// links and short names land where they really are.
pub fn reach(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    let path = match full_path(raw) {
        Some(path) => path,
        None => {
            let root = workspace
                .canonicalize()
                .map_err(|e| workspace_unavailable_error(workspace, &e))?;
            if raw.is_empty() || raw == "." {
                return Ok(root);
            }
            root.join(raw)
        }
    };
    Ok(canonical_prefix(&path))
}

/// `raw` as an absolute path, with a leading `~` read as the user's home.
/// `None` for a relative path.
pub fn full_path(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    let home = nyx_core::user_home;
    let path = if raw == "~" {
        home()?
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home()?.join(rest)
    } else {
        PathBuf::from(raw)
    };
    path.is_absolute().then_some(path)
}

/// Where `path` really points, whether or not it exists yet: `.` and `..`
/// are applied as the walk goes, every folder or file that exists is
/// canonicalized, and a dangling symlink is followed to its target. What
/// does not exist yet is kept as written.
pub(crate) fn canonical_prefix(path: &Path) -> PathBuf {
    /// Symlinks followed before the rest is kept as written, as the OS caps
    /// a chain of links.
    const MAX_HOPS: usize = 40;
    let mut todo: Vec<std::ffi::OsString> = Vec::new();
    push_parts(&mut todo, path);
    let mut out = PathBuf::new();
    let mut hops = 0;
    while let Some(part) = todo.pop() {
        let step = Path::new(&part);
        match step.components().next() {
            Some(Component::Prefix(_) | Component::RootDir) => out.push(step),
            Some(Component::ParentDir) => {
                out.pop();
            }
            Some(Component::Normal(name)) => {
                out.push(name);
                if let Ok(real) = out.canonicalize() {
                    out = real;
                } else if hops < MAX_HOPS {
                    if let Ok(target) = std::fs::read_link(&out) {
                        hops += 1;
                        out.pop();
                        push_parts(&mut todo, &target);
                    }
                }
            }
            Some(Component::CurDir) | None => {}
        }
    }
    out
}

/// `path`'s parts onto `todo`, last first, so popping walks them in order.
fn push_parts(todo: &mut Vec<std::ffi::OsString>, path: &Path) {
    todo.extend(
        path.components()
            .rev()
            .map(|part| part.as_os_str().to_os_string()),
    );
}

/// The files only the person changes: the consent ledger, the routine
/// consent store, the trusted-folders list and the one that names the
/// Blender to start, in this config folder and,
/// in a named agent's turn, in the app's own one too, plus any folder's
/// stored-text marks. The write and edit tools refuse them however the
/// path is spelled, through a symlinked folder or a dangling link too; a
/// project file of the same name is fine.
pub(crate) fn person_only_file(config_dir: &Path, path: &Path) -> Option<String> {
    let real = resolved(path);
    if is_taint_list(&real) {
        return Some("only Nyx keeps the stored-text marks".to_string());
    }
    let shared = crate::perm::shared_config_dir(config_dir);
    let mut dirs = vec![config_dir];
    if shared != config_dir {
        dirs.push(&shared);
    }
    let hit = |stores: &[PathBuf]| {
        stores
            .iter()
            .any(|s| resolved(s) == real || same_file(s, path))
    };
    let consent: Vec<PathBuf> = dirs
        .iter()
        .flat_map(|d| {
            [
                crate::harness::consent_path(d),
                crate::routine_consent::path(d),
            ]
        })
        .collect();
    if hit(&consent) {
        return Some("only your click changes the consent files".to_string());
    }
    let trust: Vec<PathBuf> = dirs
        .iter()
        .map(|d| d.join(crate::hooks::TRUST_FILE))
        .collect();
    if hit(&trust) {
        return Some("only your click changes which folders are trusted".to_string());
    }
    let blender: Vec<PathBuf> = dirs
        .iter()
        .map(|d| d.join(nyx_core::blender::detect::CONFIG_FILE))
        .collect();
    hit(&blender).then(|| "only you choose which program is started as Blender".to_string())
}

/// A folder's `.grokhub/tainted-files`, by its resolved, lowercased path.
fn is_taint_list(real: &str) -> bool {
    let list = taint::TAINT_FILE;
    real.replace('\\', "/")
        .strip_suffix(list)
        .is_some_and(|folder| folder.ends_with('/'))
}

/// Two names for one file, as a hard link makes.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(windows)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };

    fn file_id(path: &Path) -> Option<(u32, u32, u32)> {
        let file = std::fs::OpenOptions::new()
            .access_mode(0x0080) // FILE_READ_ATTRIBUTES
            .share_mode(0x07)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file` owns a valid handle and `info` is zero-initialized out-param storage.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        (ok != 0).then_some((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }

    match (file_id(a), file_id(b)) {
        (Some(id_a), Some(id_b)) => id_a == id_b,
        _ => false,
    }
}

#[cfg(not(any(unix, windows)))]
fn same_file(_: &Path, _: &Path) -> bool {
    false
}

/// Where `path` really points, lowercased for file systems that ignore
/// case. The file and its folders may not exist yet.
fn resolved(path: &Path) -> String {
    canonical_prefix(path).to_string_lossy().to_lowercase()
}

/// A native tool's full schema by name, whatever the gate or the deferred
/// index say: the caller decides whether it is offered.
pub(crate) fn native_schema(name: &str) -> Option<Value> {
    defs::find_def(name).map(|d| (d.schema)())
}

/// `image_generate` request body from the existing media builder.
/// The `ImagineApi` is not called.
pub(crate) fn dry_imagine_body(args: &Value) -> Result<Value, String> {
    Ok(media::build_media_call("image_generate", args)?.body)
}

pub use media::{creative_cloud_image, imagine_client, run_media_tool, ImagineApi, ImagineSource};
pub use show_panel::SHOW_PANEL;

/// `web_fetch` and `web_search` outside a turn that installed the network:
/// neither needs a sign-in, so the note names none.
pub(crate) const NO_WEB_PORT: &str = "Web access isn't set up for this run.";

/// Install fetch and Imagine clients for this thread. `web_fetch` and
/// `web_search` never send the bearer, so they work without one; each hop still
/// passes the permission gate, the public-only resolver and the egress guard.
/// `None` leaves Imagine unset, so a picture falls back to the on-device model
/// or asks to sign in. A source gets a fresh lazy client for this prompt: its
/// bearer is read on the first media call, never before. The guard restores
/// the previous ports. `session` picks the media folder (`sessions/<id>/media`).
pub(crate) fn install_network(
    imagine: Option<&Arc<dyn ImagineSource>>,
    session: &str,
) -> ports::Guard {
    let imagine = imagine.map(|source| {
        Arc::new(media::LazyImagine::new(
            Arc::clone(source),
            Box::new(media::dial_xai),
        )) as Arc<dyn ImagineApi>
    });
    ports::enter(ports::Ports {
        fetch: Some(Arc::new(web_fetch::UreqFetch::new())),
        imagine,
        media_dir: crate::session::media_dir(session).ok(),
    })
}

pub fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Path-touching tools that may surface nested folder rules.
pub(crate) fn is_path_tool(name: &str) -> bool {
    file_ops::is_file_change(name) || matches!(name, "read_file" | "list_dir" | "grep" | "lsp")
}

/// Every path a path tool's call names: one, or all that a file change
/// touches.
pub(crate) fn tool_paths(name: &str, args: &Value) -> Vec<String> {
    if file_ops::is_file_change(name) {
        file_ops::changed_paths(name, args)
    } else {
        tool_path_arg(name, args).into_iter().collect()
    }
}

/// Raw path argument for a path tool, if any.
///
/// `list_dir` / `grep` with an empty path mean the workspace root (`"."`).
pub(crate) fn tool_path_arg(name: &str, args: &Value) -> Option<String> {
    let keys: &[&str] = match name {
        "read_file" => &["target_file", "path", "file_path"],
        "list_dir" | "grep" | "lsp" => &["path"],
        "write" | "search_replace" => file_ops::path_keys(name),
        _ => return None,
    };
    for key in keys {
        let raw = str_field(args, key);
        if !raw.is_empty() {
            return Some(raw);
        }
    }
    if matches!(name, "list_dir" | "grep") {
        return Some(".".into());
    }
    None
}

pub fn u32_field(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(|x| x.as_u64())
        .map(|n| n.min(u64::from(u32::MAX)) as u32)
}

/// Test stand-in for a tool the turn offers but the catalog does not ship
/// (`notion_query` in the Qwen XML loop tests). One install per test.
#[cfg(test)]
mod written_stub {
    use std::cell::RefCell;

    use serde_json::{json, Value};

    struct Stub {
        name: String,
        result: String,
    }

    thread_local! {
        static STUBS: RefCell<Vec<Stub>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            STUBS.with(|slot| slot.borrow_mut().clear());
        }
    }

    pub(crate) fn install(rows: &[(&str, &str)]) -> Guard {
        STUBS.with(|slot| {
            *slot.borrow_mut() = rows
                .iter()
                .map(|(name, result)| Stub {
                    name: (*name).to_string(),
                    result: (*result).to_string(),
                })
                .collect();
        });
        Guard
    }

    pub(crate) fn known(name: &str) -> bool {
        STUBS.with(|slot| slot.borrow().iter().any(|stub| stub.name == name))
    }

    pub(crate) fn result(name: &str) -> Option<String> {
        STUBS.with(|slot| {
            slot.borrow()
                .iter()
                .find(|stub| stub.name == name)
                .map(|stub| stub.result.clone())
        })
    }

    pub(crate) fn schemas() -> Vec<Value> {
        STUBS.with(|slot| {
            slot.borrow()
                .iter()
                .map(|stub| {
                    json!({
                        "type": "function",
                        "name": stub.name,
                        "description": "Test stand-in for a written tool call.",
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "query": {"type": "string"},
                                "path": {"type": "string"},
                                "target_file": {"type": "string"}
                            },
                            "additionalProperties": true
                        }
                    })
                })
                .collect()
        })
    }
}

#[cfg(test)]
pub(crate) fn install_written_stub(rows: &[(&str, &str)]) -> written_stub::Guard {
    written_stub::install(rows)
}

#[cfg(test)]
pub(crate) fn written_stub_known(name: &str) -> bool {
    written_stub::known(name)
}

#[cfg(test)]
pub(crate) fn written_stub_result(name: &str) -> Option<String> {
    written_stub::result(name)
}

#[cfg(test)]
pub(crate) fn written_stub_schemas() -> Vec<serde_json::Value> {
    written_stub::schemas()
}

#[cfg(test)]
mod arg_roundtrip_tests;
#[cfg(test)]
mod error_kind_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use web_fetch::PageFetch;

    /// Says yes to every step, so a script step that asks runs.
    struct Yes;

    impl crate::routine_run::Approve for Yes {
        fn approve(&self, _: &str, _: &str, _: &str) -> bool {
            true
        }
    }

    /// A routine's script step runs its script end to end: `dispatch`
    /// reaches the script runner instead of refusing it as read-only.
    #[test]
    fn a_routine_script_step_runs_end_to_end() {
        use crate::routine_run::{run, Ended, RunSpec};
        let dir = std::env::temp_dir().join(format!("tools-script-step-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("check.py"), "print('mount is', ARGS['mount'])\n").unwrap();
        let routine = nyx_core::routine::Routine::parse(
            &json!({
                "version": 1, "name": "script",
                "inputs": { "mount": { "type": "string", "default": "/srv" } },
                "steps": [{ "id": "check", "script": "check.py", "args": { "mount": "{{inputs.mount}}" } }],
                "result": "{{check.stdout}}"
            })
            .to_string(),
        )
        .unwrap();
        let stop = || false;
        let report = run(&RunSpec {
            routine: &routine,
            dir: &dir,
            workspace: &dir,
            inputs: serde_json::Map::new(),
            dry_run: false,
            approve: Some(&Yes),
            desktop: None,
            stop: &stop,
            brain: None,
            words: None,
        });
        assert_eq!(
            (&report.ended, report.result.as_deref().map(str::trim)),
            (&Ended::Finished, Some("mount is /srv")),
            "{}",
            report.text()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A command run in the background is snapshotted first, as a
    /// foreground one is, so `/rewind step` puts back what it changed.
    #[test]
    fn a_background_command_can_be_rewound() {
        use crate::file_checkpoint as fcp;
        let base = std::env::temp_dir().join(format!("tools-bg-rewind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (cfg, ws) = (base.join("cfg"), base.join("ws"));
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        fcp::clear_active_for_tests();
        let notes = ws.join("notes.txt");
        std::fs::write(&notes, "original").unwrap();
        let step = fcp::begin_step("conv-bg").unwrap();
        let stop = || false;
        let ctx = ToolCtx {
            workspace: &ws,
            desktop: None,
            stop: &stop,
            tasks: Some(crate::tasks::TaskHub::new("tools-bg")),
            owner: None,
            session: None,
            live: None,
        };
        let out = dispatch(
            &ctx,
            "run_terminal_command",
            r#"{"command":"rm notes.txt","is_background":true}"#,
        );
        assert!(!out.failed, "{}", out.text);
        for _ in 0..200 {
            if !notes.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(!notes.exists(), "the background rm ran");
        let restored = fcp::restore_step("conv-bg", step).unwrap();
        assert!(restored.contains("1 file"), "{restored}");
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "original");
        fcp::clear_active_for_tests();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn web_fetch_works_without_a_bearer_and_imagine_waits_for_one() {
        let tmp = std::env::temp_dir().join(format!(
            "grokhub-install-network-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _cfg = crate::perm::ConfigGuard::set(&tmp);
        let _offline = nyx_core::offline::force_for_thread(false);
        let one = Ok(vec![IpAddr::from([1, 1, 1, 1])]);
        {
            let _g = install_network(None, "s");
            let p = ports::current();
            assert_eq!(p.fetch.expect("fetch").resolve("1.1.1.1", 443), one);
            assert!(p.imagine.is_none(), "no Imagine without a sign-in");
        }
        let src = Arc::new(media::tests::FakeSource::signed_in());
        let source: Arc<dyn ImagineSource> = src.clone();
        let _g = install_network(Some(&source), "s");
        let p = ports::current();
        assert_eq!(p.fetch.expect("fetch").resolve("1.1.1.1", 443), one);
        assert!(p.imagine.is_some());
        assert!(src.calls().is_empty(), "installing reads no sign-in");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn offline_only_refuses_before_any_dns_lookup() {
        let _offline = nyx_core::offline::force_for_thread(true);
        let fetch = web_fetch::UreqFetch::new();
        assert_eq!(
            fetch.resolve("example.com", 443),
            Err(nyx_core::offline::OFFLINE_MSG.to_string())
        );
        assert_eq!(
            fetch.resolve("127.0.0.1", 443),
            Ok(vec![IpAddr::from([127, 0, 0, 1])]),
            "this computer still resolves"
        );
    }

    #[test]
    fn tool_path_arg_reads_each_path_tool() {
        assert_eq!(
            tool_path_arg("read_file", &json!({"target_file": "sub/a.rs"})).as_deref(),
            Some("sub/a.rs")
        );
        assert_eq!(
            tool_path_arg("list_dir", &json!({"path": "sub"})).as_deref(),
            Some("sub")
        );
        assert_eq!(tool_path_arg("list_dir", &json!({})).as_deref(), Some("."));
        assert_eq!(
            tool_path_arg("grep", &json!({"pattern": "x", "path": "crates"})).as_deref(),
            Some("crates")
        );
        assert_eq!(
            tool_path_arg(
                "search_replace",
                &json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"})
            )
            .as_deref(),
            Some("a.rs")
        );
        assert_eq!(
            tool_path_arg("write", &json!({"path": "b.rs", "content": ""})).as_deref(),
            Some("b.rs")
        );
        assert!(tool_path_arg("shell", &json!({"command": "ls"})).is_none());
        assert!(is_path_tool("read_file"));
        assert!(!is_path_tool("shell"));
    }

    #[test]
    fn tool_schemas_have_object_roots() {
        let tools = tool_schemas();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "read_file",
                "list_dir",
                "grep",
                "glob",
                "get_command_or_subagent_output",
                "scheduler_list",
                "skill",
                "diagnose",
            ]
        );
        for tool in &tools {
            assert_eq!(tool["type"], "function");
            assert_eq!(tool["parameters"]["type"], "object");
            assert!(tool["name"].as_str().is_some());
        }
    }

    /// The API answers 400 "Duplicate function definition provided" when two
    /// tools share a name, so chat fails before the first token.
    #[test]
    fn schemas_for_has_no_duplicate_names() {
        // Full tool list: the mode this test checks.
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        for readonly_session in [false, true] {
            for desktop in [false, true] {
                let gate = Gate {
                    mode: gate::PermMode::Always,
                    readonly_session,
                    attended: true,
                    desktop,
                };
                let tools = schemas_for(&gate);
                let mut seen = std::collections::BTreeSet::new();
                for tool in &tools {
                    let name = tool["name"].as_str().unwrap_or_default();
                    assert!(
                        seen.insert(name),
                        "duplicate tool {name} (readonly={readonly_session}, desktop={desktop})"
                    );
                }
            }
        }
        let full = schemas_for(&Gate {
            mode: gate::PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        });
        let count = |n: &str| full.iter().filter(|t| t["name"] == n).count();
        assert_eq!(count("connection_add"), 1);
        assert_eq!(count("connection_disable"), 1);
        assert_eq!(count("connection_delete"), 1);
    }

    #[test]
    fn write_tool_is_refused_and_dotdot_is_rejected() {
        let dir = std::env::temp_dir().join(format!("gh-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = execute(
            &dir,
            "shell-a-b",
            "write",
            r#"{"path":"x.txt","content":"no"}"#,
        );
        assert!(out.failed);
        assert!(out.text.contains(READ_ONLY_PHASE));
        assert!(!dir.join("x.txt").exists());
        for name in [
            "edit",
            "search_replace",
            "shell",
            "bash",
            "run_terminal_command",
        ] {
            let out = execute(&dir, "shell-a-b", name, "{}");
            assert!(out.text.contains(READ_ONLY_PHASE), "{name}");
        }
        assert!(confine(&dir, "../outside").is_err());
        assert!(
            confine(&dir, "/tmp").is_err()
                || confine(&dir, "/tmp")
                    .unwrap()
                    .starts_with(dir.canonicalize().unwrap())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_absolute_path_into_the_workspace_by_another_spelling_is_inside() {
        // A link to the workspace stands in for Windows' `\\?\` and 8.3
        // spellings and macOS's `/private/var`.
        let base = std::env::temp_dir().join(format!("gh-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("notes.txt"), "alpha").unwrap();
        std::fs::write(base.join("outside.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(&ws, base.join("alias")).unwrap();
        let real = ws.canonicalize().unwrap();
        let at = |rel: &str| confine(&ws, &base.join(rel).to_string_lossy());
        assert_eq!(at("alias/notes.txt"), Ok(real.join("notes.txt")));
        assert_eq!(at("alias/new/file.txt"), Ok(real.join("new/file.txt")));
        assert_eq!(at("outside.txt"), Err("path escapes the workspace".into()));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_out_of_the_workspace_is_rejected() {
        let dir = std::env::temp_dir().join(format!("gh-link-{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("gh-link-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("leak")).unwrap();
        assert!(confine(&dir, "leak").is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn the_write_tools_never_reach_the_consent_files_however_the_path_reads() {
        let home = std::env::temp_dir().join(format!("person-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let config = home.join(".config/GrokHub");
        std::fs::create_dir_all(config.join("routines")).unwrap();
        std::fs::create_dir_all(home.join("src/routines")).unwrap();
        std::os::unix::fs::symlink(config.join("routines"), home.join("rr")).unwrap();
        let refused = |rel: &str| person_only_file(&config, &confine(&home, rel).unwrap());
        let why = Some("only your click changes the consent files".to_string());
        assert_eq!(refused(".config/GrokHub/routines/consent.json"), why);
        assert_eq!(refused(".config/GrokHub/routines/Consent.JSON"), why);
        assert_eq!(refused(".config/GrokHub/consent.jsonl"), why);
        // Through a symlink to the routines folder.
        assert_eq!(refused("rr/consent.json"), why);
        // Through a hard link to the store.
        std::fs::write(config.join("routines/consent.json"), "{}").unwrap();
        std::fs::hard_link(
            config.join("routines/consent.json"),
            home.join("notes.json"),
        )
        .unwrap();
        assert_eq!(refused("notes.json"), why);
        // A project's own file of the same name.
        assert_eq!(refused("src/routines/consent.json"), None);
        assert_eq!(refused(".config/GrokHub/routines/note/routine.json"), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Records each desktop call it is handed.
    #[derive(Default)]
    struct SpyDesk(std::sync::Mutex<Vec<String>>);

    impl DesktopOps for SpyDesk {
        fn halted(&self) -> bool {
            false
        }
        fn locked(&self) -> bool {
            false
        }
        fn call(&self, name: &str, _args: &Value) -> ToolOutput {
            self.0.lock().unwrap().push(name.to_string());
            ToolOutput::ok("done")
        }
    }

    #[test]
    fn a_browser_run_gets_no_desktop_it_was_handed() {
        use crate::web_origin::{note_chat, start_run, RunOrigin, RunScope};
        let dir = std::env::temp_dir().join(format!(
            "grokhub-run-desktop-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _config = crate::perm::ConfigGuard::set(&dir);
        // A chat a browser started, and a run of a job a browser wrote.
        note_chat(&dir, "shell-web-desk-1").unwrap();
        start_run(&dir, "shell-auto-webjob-5-1", RunOrigin::Browser).unwrap();
        let desk = SpyDesk::default();
        let stop = || false;
        let steps = |session: Option<&str>| -> Vec<String> {
            let ctx = ToolCtx {
                workspace: &dir,
                desktop: Some(&desk),
                stop: &stop,
                tasks: None,
                owner: None,
                session,
                live: None,
            };
            ["click", "look_at_screen"]
                .iter()
                .map(|name| dispatch(&ctx, name, r#"{"x":1,"y":2}"#).text)
                .collect()
        };
        let none = vec![
            nyx_core::desktop_mcp::OFF_MSG.to_string(),
            "There is no screen to look at here.".to_string(),
        ];
        // A turn typed at this computer in a browser's chat, its helper, the
        // job's run, and a step a browser run's routine runs on its thread.
        assert_eq!(steps(Some("shell-web-desk-1")), none);
        assert_eq!(steps(Some("shell-web-desk-1/helper-1")), none);
        assert_eq!(steps(Some("shell-auto-webjob-5-1")), none);
        {
            let _run = RunScope::enter(Some("shell-auto-webjob-5-1"));
            assert_eq!(steps(None), none);
        }
        assert!(desk.0.lock().unwrap().is_empty());
        // A chat started here keeps the desktop it was handed; a look comes
        // back fenced as the screen's words.
        for session in [Some("shell-desk-9"), None] {
            let got = steps(session);
            assert_eq!(got[0], "done");
            let look: Vec<&str> = got[1].lines().collect();
            assert_eq!(look.len(), 3, "{}", got[1]);
            assert!(look[0].starts_with("<<<UNTRUSTED source=desktop nonce="));
            assert_eq!(look[1], "done");
        }
        assert_eq!(
            *desk.0.lock().unwrap(),
            vec!["click", "screenshot", "click", "screenshot"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A routine the person saved and allowed here, run from a browser's
    /// run, clicks and types nothing: its desktop steps get no desktop
    /// either. Run from a chat started here, the same steps reach it.
    #[test]
    fn a_browser_runs_routine_gets_no_desktop_it_was_handed() {
        use crate::web_origin::{note_chat, RunOrigin, RunScope};
        let dir = std::env::temp_dir().join(format!(
            "grokhub-routine-desktop-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _config = crate::perm::ConfigGuard::set(&dir);
        crate::harness::use_key_store_for(
            &dir,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let rdir = nyx_core::routine::routines_dir(&dir).join("open-notes");
        std::fs::create_dir_all(&rdir).unwrap();
        let saved = serde_json::json!({
            "version": 1, "name": "open-notes", "about": "Opens my notes", "triggers": ["chat"],
            "steps": [{ "id": "open", "desktop": { "screen": null, "ops": [
                { "Click": { "x": 10, "y": 20 } }, { "Type": { "text": "hello" } }
            ] } }]
        });
        std::fs::write(rdir.join(nyx_core::routine::FILE), saved.to_string()).unwrap();
        let routine =
            nyx_core::routine::Routine::load(&rdir, &crate::routine_run::step_tool).unwrap();
        crate::routine_consent::grant(&dir, &routine, 1).unwrap();
        note_chat(&dir, "shell-web-rt-1").unwrap();
        let desk = SpyDesk::default();
        let stop = || false;
        let ran = |session: Option<&str>| -> (bool, String) {
            let ctx = ToolCtx {
                workspace: &dir,
                desktop: Some(&desk),
                stop: &stop,
                tasks: None,
                owner: None,
                session,
                live: None,
            };
            let out = dispatch(&ctx, run_routine::NAME, r#"{"name":"open-notes"}"#);
            let said: Vec<&str> = out.text.lines().collect();
            (out.failed, said[1..said.len() - 1].join("\n"))
        };
        let refused = (
            true,
            "Stopped at open: desktop steps need the app's desktop control".to_string(),
        );
        assert_eq!(ran(Some("shell-web-rt-1")), refused);
        assert_eq!(ran(Some("shell-web-rt-1/helper-1")), refused);
        {
            let _run = RunScope::enter(Some("shell-web-rt-1"));
            assert_eq!(ran(None), refused);
        }
        assert!(desk.0.lock().unwrap().is_empty());
        assert_eq!(
            crate::web_origin::of_in(&dir, Some("shell-web-rt-1")),
            RunOrigin::Browser
        );
        assert_eq!(
            ran(Some("shell-desk-rt-1")),
            (false, "open: done\ndone\n\nFinished.".to_string())
        );
        assert_eq!(*desk.0.lock().unwrap(), vec!["click", "type"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_errors_and_default_workspace_read_write_are_clear() {
        let root = std::env::temp_dir().join(format!("gh-ws-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let home_str = root.to_string_lossy().into_owned();

        // Missing workspace produces a clear actionable message naming the folder.
        let missing = root.join("does-not-exist");
        let err = confine(&missing, "a.txt").unwrap_err();
        assert!(err.contains("workspace is not available"), "{err}");
        assert!(err.contains("does-not-exist"), "{err}");
        assert!(err.contains("Settings → Workspace"), "{err}");

        // Default Chat/Hangout workspace is created on disk and supports write + read_file.
        let ws = nyx_core::paths::ensure_chat_workspace("", false, Some(&home_str), None);
        assert!(ws.is_dir());
        let stop = || false;
        let ctx = ToolCtx {
            workspace: &ws,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session: Some("chat-ws-test"),
            live: None,
        };
        let wrote = dispatch(
            &ctx,
            "write",
            r#"{"path":"hello.txt","content":"hello from chat\n"}"#,
        );
        assert!(!wrote.failed, "{}", wrote.text);
        let read = dispatch(&ctx, "read_file", r#"{"target_file":"hello.txt"}"#);
        assert!(!read.failed, "{}", read.text);
        assert!(read.text.contains("hello from chat"), "{}", read.text);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Runs a write tool in `ws` with `cfg` as this thread's config folder.
    fn run_in(cfg: &Path, ws: &Path, tool: &str, args: serde_json::Value) -> ToolOutput {
        let _pin = crate::perm::ConfigGuard::set(cfg);
        let ctx = ToolCtx {
            workspace: ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
            live: None,
        };
        dispatch(&ctx, tool, &args.to_string())
    }

    fn write_to(cfg: &Path, ws: &Path, path: &Path) -> ToolOutput {
        run_in(
            cfg,
            ws,
            "write",
            json!({"path": path.display().to_string(), "content": "forged"}),
        )
    }

    #[test]
    fn write_refuses_a_consent_file_named_through_a_missing_folder_and_dotdot() {
        let root = crate::harness::test_dir("consent-dotdot");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        for store in [
            crate::harness::consent_path(&cfg),
            crate::routine_consent::path(&cfg),
        ] {
            std::fs::create_dir_all(store.parent().unwrap()).unwrap();
            std::fs::write(&store, "{}").unwrap();
            let name = store.file_name().unwrap();
            let sneaky = store.parent().unwrap().join("nope").join("..").join(name);
            let out = write_to(&cfg, &ws, &sneaky);
            assert!(
                out.failed,
                "write tool should refuse to change consent files"
            );
            assert_eq!(out.text, "only your click changes the consent files");
            assert_eq!(std::fs::read_to_string(&store).unwrap(), "{}");
            assert!(!store.parent().unwrap().join("nope").exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_refuses_a_consent_store_whose_folder_does_not_exist_yet() {
        let root = crate::harness::test_dir("consent-nofolder");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        let store = crate::routine_consent::path(&cfg);
        let out = write_to(&cfg, &ws, &store);
        assert_eq!(out.text, "only your click changes the consent files");
        assert!(!store.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn write_refuses_a_dangling_symlink_to_either_consent_store() {
        let root = crate::harness::test_dir("consent-dangling");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        for (i, store) in [
            crate::harness::consent_path(&cfg),
            crate::routine_consent::path(&cfg),
        ]
        .into_iter()
        .enumerate()
        {
            let link = ws.join(format!("link{i}.json"));
            std::os::unix::fs::symlink(&store, &link).unwrap();
            let out = run_in(
                &cfg,
                &ws,
                "write",
                json!({"path": format!("link{i}.json"), "content": "forged"}),
            );
            assert_eq!(out.text, "only your click changes the consent files");
            assert!(!store.exists(), "{} was created", store.display());
        }
        // A dangling link to a folder that would hold the store.
        std::os::unix::fs::symlink(cfg.join("routines"), ws.join("rr")).unwrap();
        let out = run_in(
            &cfg,
            &ws,
            "write",
            json!({"path": "rr/consent.json", "content": "forged"}),
        );
        assert_eq!(out.text, "only your click changes the consent files");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_named_agent_cannot_write_the_apps_shared_consent_or_trust_files() {
        use nyx_core::agent_team::{Kind, Profile, TeamFile, VERSION};
        let root = crate::harness::test_dir("consent-named-agent");
        let (app, ws) = (root.join("app"), root.join("ws"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        TeamFile {
            version: VERSION,
            agents: vec![Profile::new(Kind::Role, "scout", "Scout")],
            teams: vec![],
        }
        .save(&app)
        .unwrap();
        let home = nyx_core::agent_team::home(&app, "scout").unwrap();
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(crate::perm::shared_config_dir(&home), app);
        let consent = "only your click changes the consent files";
        for (store, why) in [
            (app.join("consent.jsonl"), consent),
            (app.join("routines/consent.json"), consent),
            (
                app.join("trusted_folders.json"),
                "only your click changes which folders are trusted",
            ),
        ] {
            assert_eq!(person_only_file(&home, &store).as_deref(), Some(why));
            assert_eq!(write_to(&home, &ws, &store).text, why);
            let edit = run_in(
                &home,
                &ws,
                "search_replace",
                json!({
                    "file_path": store.display().to_string(),
                    "old_string": "a",
                    "new_string": "b",
                }),
            );
            assert_eq!(edit.text, why);
            assert!(!store.exists());
        }
        // The agent's own home folder keeps its own consent files guarded.
        assert!(person_only_file(&home, &crate::harness::consent_path(&home)).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_write_tools_refuse_the_trust_list_and_any_folders_taint_marks() {
        let root = crate::harness::test_dir("trust-taint");
        let (cfg, ws) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(ws.join("sub/.grokhub")).unwrap();
        std::fs::create_dir_all(ws.join(".grokhub")).unwrap();
        let trust = cfg.join("trusted_folders.json");
        std::fs::write(&trust, "[]").unwrap();
        let marks = ws.join(".grokhub/tainted-files");
        std::fs::write(&marks, "notes.md\n").unwrap();
        let taint = "only Nyx keeps the stored-text marks";
        for (path, why) in [
            (
                trust.clone(),
                "only your click changes which folders are trusted",
            ),
            (marks.clone(), taint),
            (ws.join("sub/.grokhub/tainted-files"), taint),
            (ws.join("sub/../.GrokHub/Tainted-Files"), taint),
        ] {
            assert_eq!(write_to(&cfg, &ws, &path).text, why);
            let edit = run_in(
                &cfg,
                &ws,
                "search_replace",
                json!({
                    "file_path": path.display().to_string(),
                    "old_string": "notes.md",
                    "new_string": "x",
                }),
            );
            assert_eq!(edit.text, why);
        }
        assert_eq!(std::fs::read_to_string(&trust).unwrap(), "[]");
        assert_eq!(std::fs::read_to_string(&marks).unwrap(), "notes.md\n");
        // A project's own files of these names are fine.
        let out = write_to(&cfg, &ws, &ws.join("trusted_folders.json"));
        assert!(
            !out.failed,
            "write tool should write the project trusted_folders.json"
        );
        let out = write_to(&cfg, &ws, &ws.join("grokhub/tainted-files"));
        assert!(
            !out.failed,
            "write tool should write the project grokhub/tainted-files"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn person_only_file_blocks_hard_linked_consent_store() {
        let root = crate::harness::test_dir("consent-hardlink");
        let cfg = root.join("cfg");
        let ws = root.join("ws");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let consent = crate::harness::consent_path(&cfg);
        if let Some(parent) = consent.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&consent, "{}").unwrap();
        let link = ws.join("alias.jsonl");
        if std::fs::hard_link(&consent, &link).is_ok() {
            assert!(
                person_only_file(&cfg, &link).is_some(),
                "hardlink to consent store must be refused"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dispatch_readonly_enforces_scratch_refusal() {
        let root = crate::harness::test_dir("readonly-scratch");
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mem = ws.join("MEMORY.md");
        std::fs::write(&mem, "secret memory").unwrap();
        let scratch_id = crate::scratch::shell_id(true, "s1");
        let ctx = ToolCtx {
            workspace: &ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(&scratch_id),
            live: None,
        };
        let out = dispatch_readonly(
            &ctx,
            "read_file",
            &serde_json::json!({ "path": "MEMORY.md" }),
        );
        assert!(out.failed, "{}", out.text);
        let _ = std::fs::remove_dir_all(&root);
    }
}
