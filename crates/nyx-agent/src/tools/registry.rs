//! Tool registry (Reason harness R4): optional deferred native schemas.
//!
//! On by default; `enabled = false` in `{config_dir}/deferred_tools.toml` turns it off. When enabled, rarely used
//! native tools are listed in a compact index; the model calls [`TOOL_SEARCH`] to find
//! them by query or toolset, then `load_tool_schema` to pull a full schema into the
//! volatile tail of the tools list so the stable prefix stays byte-identical across
//! turns when only loaded tools change.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::gate::Gate;

use super::defs::{action_defs, all_defs, desktop_tail_defs, find_def, read_defs, ToolDef};
use super::talk::{self, Profile, TALK_DEMOTED};
use super::ToolOutput;

const CONFIG_NAME: &str = "deferred_tools.toml";

pub const LOAD_TOOL_SCHEMA: &str = "load_tool_schema";

/// Search the deferred native catalog (Hermes-shaped discovery; clean-room).
pub const TOOL_SEARCH: &str = "tool_search";

/// Rare toolset tags for deferred discovery. Empty means untagged deferred.
pub fn toolset_for(name: &str) -> Option<&'static str> {
    match name {
        "scheduler_list" | "scheduler_create" | "scheduler_delete" | "run_routine"
        | "save_routine" => Some("cron"),
        "image_generate" | "image_edit" | "video_generate" | "video_edit" | "video_extend" => {
            Some("image")
        }
        "screenshot" | "screen_controls" | "click" | "set_control_text" | "move" | "drag"
        | "scroll" | "type" | "key" => Some("desktop"),
        "print3d_printers"
        | "print3d_status"
        | "print3d_preflight"
        | "print3d_add"
        | "print3d_upload"
        | "print3d_start"
        | "print3d_control"
        | "print_lab_models"
        | "print3d_inspect"
        | "print3d_repair"
        | "print3d_profiles"
        | "print3d_slice"
        | "print3d_tune"
        | "print3d_ledger_read"
        | "print3d_ledger_write"
        | "print3d_history" => Some("print3d"),
        "blender_inspect_scene"
        | "blender_run_script"
        | "blender_render_preview"
        | "blender_install_bridge" => Some("blender"),
        "cad_status" | "cad_compile" | "cad_gen3d" | "cad_repair_export" => Some("cad"),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Settings {
    pub enabled: bool,
}

thread_local! {
    static SESSION: RefCell<Option<String>> = const { RefCell::new(None) };
    static LAST_INDEX: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_GATE: std::cell::Cell<Option<Gate>> = const { std::cell::Cell::new(None) };
    static TEST_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test hook for this thread: `Some(true|false)` overrides the file; `None` reads it again.
#[cfg(test)]
pub fn set_enabled_for_tests(on: Option<bool>) {
    TEST_OVERRIDE.with(|cell| cell.set(on));
}

/// Pins deferred tools off on this thread until dropped, for tests that check
/// the full tool list.
#[cfg(test)]
pub struct LegacyPromptGuard;

#[cfg(test)]
impl LegacyPromptGuard {
    pub fn set() -> Self {
        set_enabled_for_tests(Some(false));
        Self
    }
}

#[cfg(test)]
impl Drop for LegacyPromptGuard {
    fn drop(&mut self) {
        set_enabled_for_tests(None);
    }
}

/// Deferred schemas each chat has loaded, in load order.
fn loaded_by_session() -> &'static Mutex<BTreeMap<String, Vec<String>>> {
    static MAP: OnceLock<Mutex<BTreeMap<String, Vec<String>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

const RECENT_CAP: usize = 16;

fn recent_by_session() -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<Vec<String>>> {
    static MAP: Mutex<crate::lru_map::LruMap<Vec<String>>> =
        Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// Record a dispatched tool for this session so the 40-tool ranker keeps active tools warm.
pub(crate) fn note_tool_used(session: &str, name: &str) {
    if session.is_empty() || name.is_empty() {
        return;
    }
    let mut map = recent_by_session();
    let list = map.get_or_insert_with(session, Vec::new);
    list.retain(|existing| existing != name);
    list.insert(0, name.to_string());
    list.truncate(RECENT_CAP);
}

/// Recently used tool names for `session` (most recent first).
pub(crate) fn recent_tools(session: &str) -> Vec<String> {
    if session.is_empty() {
        return Vec::new();
    }
    recent_by_session()
        .get(session)
        .cloned()
        .unwrap_or_default()
}

/// Tools parked by the 40-tool ranker for each session: `(name, index_line)`.
fn parked_by_session(
) -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<Vec<(String, String)>>> {
    static MAP: Mutex<crate::lru_map::LruMap<Vec<(String, String)>>> =
        Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// Record tools parked by [`super::rank::rank_and_cap`] for `session` so
/// `tool_search` can find them and `load_tool_schema` can promote them back.
pub(crate) fn note_parked_tools(session: &str, entries: Vec<(String, String)>) {
    if session.is_empty() {
        return;
    }
    let mut map = parked_by_session();
    if entries.is_empty() {
        map.remove(session);
    } else {
        map.insert(session, entries);
    }
}

/// A tool a request held back: its name, how `tool_search` lists it, and what
/// `load_tool_schema` gives.
pub(crate) struct Held {
    pub name: String,
    pub line: String,
    pub schema: Value,
}

/// The tools held back from each session's newest request, by name.
fn held_by_session(
) -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<BTreeMap<String, Value>>> {
    static MAP: Mutex<crate::lru_map::LruMap<BTreeMap<String, Value>>> =
        Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// List `held` with the tools the ranker parked for `session`, so a search
/// finds them and they load.
pub(crate) fn hold_back(session: &str, held: Vec<Held>) {
    if held.is_empty() {
        held_by_session().remove(session);
        return;
    }
    let mut map = parked_by_session();
    let list = map.get_or_insert_with(session, Vec::new);
    let mut schemas = BTreeMap::new();
    for tool in held {
        if !list.iter().any(|(n, _)| *n == tool.name) {
            list.push((tool.name.clone(), tool.line));
        }
        schemas.insert(tool.name, tool.schema);
    }
    held_by_session().insert(session, schemas);
}

pub(crate) fn is_parked(session: &str, name: &str) -> bool {
    if session.is_empty() {
        return false;
    }
    parked_by_session()
        .get(session)
        .is_some_and(|list| list.iter().any(|(n, _)| n == name))
}

fn current_parked_index_lines() -> Vec<String> {
    let Some(session) = current_session().filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    parked_by_session()
        .get(&session)
        .map(|list| list.iter().map(|(_, line)| line.clone()).collect())
        .unwrap_or_default()
}

pub fn config_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join(CONFIG_NAME)
}

pub fn settings(config_dir: &Path) -> Settings {
    if let Some(on) = TEST_OVERRIDE.with(|cell| cell.get()) {
        return Settings { enabled: on };
    }
    let Ok(text) = std::fs::read_to_string(config_path(config_dir)) else {
        return Settings { enabled: true };
    };
    parse_file(&text)
}

fn parse_file(text: &str) -> Settings {
    Settings {
        enabled: crate::config_file::parse(CONFIG_NAME, text, &["enabled"]).flag("enabled", true),
    }
}

/// Bind the conversation id for deferred schema state on this thread.
pub fn bind_session(session: &str) {
    SESSION.with(|cell| {
        *cell.borrow_mut() = Some(session.to_string());
    });
}

/// Start a user turn. Schemas this chat already loaded stay, in load order,
/// so the tool list only ever grows at its end and the cached prefix holds;
/// clearing them each turn shrank the tail, broke the cache and cost a reload.
/// MCP servers that connected since the last turn join here, not mid-turn.
pub fn begin_turn(session: &str) {
    bind_session(session);
    crate::mcp::begin_turn(session);
    turn_indexes_by_session().remove(session);
    loaded_by_session()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(session.to_string())
        .or_default();
}

/// Whether the chat bound to this thread is a normal Chat session.
pub(crate) fn bound_chat_only() -> bool {
    current_session().is_some_and(|s| crate::code_guard::is_chat_only(&s))
}

/// Whether the chat bound to this thread has a project attached.
pub(crate) fn bound_project_chat() -> bool {
    current_session().is_some_and(|s| crate::code_guard::is_project_chat(&s))
}

pub(super) fn current_session() -> Option<String> {
    SESSION.with(|cell| cell.borrow().clone())
}

#[derive(Clone)]
struct FrozenTurnIndex {
    gate_key: (bool, bool, bool, crate::gate::PermMode, bool),
    index: String,
}

fn gate_key(gate: &Gate, chat_only: bool) -> (bool, bool, bool, crate::gate::PermMode, bool) {
    (
        gate.readonly_session,
        gate.desktop,
        gate.attended,
        gate.mode,
        chat_only,
    )
}

/// Deferred index frozen per turn so a mid-turn MCP connect never rewrites
/// `stable`'s `tool_search` description (preserving prompt-cache prefix).
fn turn_indexes_by_session(
) -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<FrozenTurnIndex>> {
    static MAP: Mutex<crate::lru_map::LruMap<FrozenTurnIndex>> =
        Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// The deferred index each chat was last offered. Keyed by chat, not by
/// thread: a batched `tool_search` runs on a worker thread and must search
/// the index its own chat's gate built (plan mode, desktop off), not a
/// rebuilt one. A call with no chat bound keeps the thread's own index.
fn indexes_by_session() -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<String>> {
    static MAP: Mutex<crate::lru_map::LruMap<String>> =
        Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

fn remember_index(index: &str) {
    match current_session().filter(|s| !s.is_empty()) {
        Some(session) => {
            indexes_by_session().insert(&session, index.to_string());
        }
        None => LAST_INDEX.with(|cell| {
            *cell.borrow_mut() = index.to_string();
        }),
    }
}

/// The gate each chat was last offered tools under, keyed like
/// [`indexes_by_session`].
fn gates_by_session() -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<Gate>> {
    static MAP: Mutex<crate::lru_map::LruMap<Gate>> = Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

fn remember_gate(gate: &Gate) {
    match current_session().filter(|s| !s.is_empty()) {
        Some(session) => {
            gates_by_session().insert(&session, *gate);
        }
        None => LAST_GATE.with(|cell| cell.set(Some(*gate))),
    }
}

/// Whether this chat was last offered tools in a read-only mode.
pub(crate) fn session_is_readonly(session: &str) -> bool {
    gates_by_session()
        .get(session)
        .is_some_and(|gate| gate.readonly_session)
}

/// The gate this chat's tools were offered under, if they were.
fn offered_gate() -> Option<Gate> {
    match current_session().filter(|s| !s.is_empty()) {
        Some(session) => gates_by_session().get(&session).copied(),
        None => LAST_GATE.with(|cell| cell.get()),
    }
}

fn current_index() -> String {
    match current_session().filter(|s| !s.is_empty()) {
        Some(session) => indexes_by_session()
            .get(&session)
            .cloned()
            .unwrap_or_default(),
        None => LAST_INDEX.with(|cell| cell.borrow().clone()),
    }
}

/// The deferred tool index last frozen for this chat (name — blurb lines).
/// Empty when no schemas were offered yet this session.
pub(crate) fn deferred_index() -> String {
    current_index()
}

fn loaded_names(session: &str) -> Vec<String> {
    loaded_by_session()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
        .unwrap_or_default()
}

pub(crate) fn has_loaded_tool(session: &str, name: &str) -> bool {
    !session.is_empty() && loaded_names(session).iter().any(|n| n == name)
}

pub(crate) fn remember_loaded(session: &str, name: &str) {
    let mut map = loaded_by_session()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let names = map.entry(session.to_string()).or_default();
    if !names.iter().any(|n| n == name) {
        names.push(name.to_string());
    }
}

/// Stable tool schemas (eager natives, session tools, spawn, meta, MCP) for prefix-cache tests.
#[cfg(test)]
fn stable_schemas(gate: &Gate, cfg: Settings) -> Vec<Value> {
    offer(gate, cfg).stable
}

/// Volatile tail: full schemas loaded this turn via [`LOAD_TOOL_SCHEMA`].
#[cfg(test)]
fn volatile_schemas(gate: &Gate, cfg: Settings) -> Vec<Value> {
    offer(gate, cfg).volatile
}

pub fn schemas_for(gate: &Gate) -> Vec<Value> {
    schemas_for_settings(gate, settings(&crate::perm::config_dir()))
}

fn schemas_for_settings(gate: &Gate, cfg: Settings) -> Vec<Value> {
    let parts = offer(gate, cfg);
    parts.stable.into_iter().chain(parts.volatile).collect()
}

struct Offer {
    stable: Vec<Value>,
    volatile: Vec<Value>,
}

/// LO-45: the chat runs on the Talk profile (upgraded or not). Lazy tools off
/// or a bound job [`ToolSet`] keep today's list.
fn talk_shaped(session: &str, cfg: Settings) -> bool {
    cfg.enabled
        && !session.is_empty()
        && talk::profile(session) != Profile::Full
        && !crate::run::has_job_tool_set(session)
}

/// A Brief for `session`: the first sets its profile, a later work Brief
/// upgrades a Talk chat.
pub fn note_brief(session: &str, brief: &crate::brain::Brief) {
    if talk::note_brief(session, brief) {
        upgrade_talk(session);
    }
    // A picture ask gets the picture tool up front, at the tail so the cached
    // prefix holds, instead of a load_tool_schema round trip the model may
    // skip and then say it can't draw. The gate still decides: a read-only
    // chat never offers it.
    if brief.intent == crate::brain::Intent::Image && !session.is_empty() {
        remember_loaded(session, IMAGE_GENERATE);
    }
}

/// The picture tool.
pub const IMAGE_GENERATE: &str = "image_generate";
/// The short-video tool.
pub const VIDEO_GENERATE: &str = "video_generate";
/// CAD and model-prep Print Lab tools loaded up front for printable 3D model
/// asks in main chat (excludes printer-control actions). Each tool's own
/// visibility still applies, so `cad_gen3d` shows only with a backend.
pub const PRINTABLE_3D_TOOLS: &[&str] = &[
    "cad_status",
    "cad_compile",
    "cad_gen3d",
    "cad_repair_export",
    "print_lab_models",
    "print3d_inspect",
    "print3d_repair",
    "print3d_profiles",
    "print3d_slice",
    "print3d_ledger_read",
];

/// Sessions that asked for a printable 3D model in main chat, so the 40-tool
/// ranker and free-mode narrowing keep their CAD/prep tools without affecting
/// unrelated chats.
fn printable_3d_sessions() -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<bool>> {
    static MAP: Mutex<crate::lru_map::LruMap<bool>> = Mutex::new(crate::lru_map::LruMap::new(256));
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// Offer `image_generate` / `video_generate` / printable 3D tools up front (at
/// the volatile tail so the cached prefix holds) whenever the user asks for a
/// picture, video, or printable 3D model in Chat or Hangout.
pub fn ensure_media_tools(session: &str, text: &str) {
    if session.is_empty() {
        return;
    }
    if crate::brain::is_picture_ask(text) {
        remember_loaded(session, IMAGE_GENERATE);
    }
    if crate::brain::is_video_ask(text) {
        remember_loaded(session, VIDEO_GENERATE);
    }
    if crate::route::action_intent::is_printable_3d_model_request(text) {
        printable_3d_sessions().insert(session, true);
        for name in PRINTABLE_3D_TOOLS {
            remember_loaded(session, name);
        }
    }
}

/// The schemas of the tools in `names` that `session`'s chat may use, each
/// marked loaded so later steps offer it at the volatile tail, as
/// [`ensure_media_tools`] does for a picture ask. The gate the chat's tools
/// were offered under still decides: a read-only chat gets no write tool,
/// a chat with no project no code tool, and a chat never offered tools none.
pub(crate) fn load_for_ask(session: &str, names: &[&str]) -> Vec<Value> {
    if session.is_empty() {
        return Vec::new();
    }
    let Some(gate) = gates_by_session().get(session).copied() else {
        return Vec::new();
    };
    let rows = offered_defs(&gate, crate::code_guard::is_chat_only(session));
    names
        .iter()
        .filter(|name| super::defs::leads_here(session, name))
        .filter_map(|name| rows.iter().find(|def| def.name == *name))
        .map(|def| {
            remember_loaded(session, def.name);
            (def.schema)()
        })
        .collect()
}

/// The toolsets Print Lab's chat always has.
const PRINT_LAB_TOOLSETS: [&str; 3] = ["print3d", "blender", "cad"];

/// The tools pinned to `session`: Print Lab's full toolsets in Print Lab's own
/// chat, or [`PRINTABLE_3D_TOOLS`] in a main chat that asked for a printable 3D
/// model.
pub(crate) fn pinned_tools(session: &str) -> Vec<&'static str> {
    if crate::print_lab_chat::is_print_lab(session) {
        return all_defs()
            .map(|def| def.name)
            .filter(|name| toolset_for(name).is_some_and(|set| PRINT_LAB_TOOLSETS.contains(&set)))
            .collect();
    }
    if printable_3d_sessions().get(session).copied().unwrap_or(false) {
        return PRINTABLE_3D_TOOLS.to_vec();
    }
    Vec::new()
}

/// Offers the pinned tools up front, at the volatile tail like
/// [`ensure_media_tools`]. The gate still decides what each turn is offered,
/// and every printer action keeps its own approval card.
pub(crate) fn ensure_pinned_tools(session: &str) {
    for name in pinned_tools(session) {
        remember_loaded(session, name);
    }
}

const INTENT_MCP_CAP: usize = 12;

/// Pre-load matching connected MCP tools into the session volatile tail when the ask
/// or active card names a connector. Read-only sessions load only read-only hinted MCP tools.
pub fn ensure_intent_tools(
    session: &str,
    text: &str,
    card_connector: Option<&str>,
    readonly: bool,
) {
    if session.is_empty() {
        return;
    }
    let connected = crate::mcp::connected_service_names();
    let intent = crate::route::read_intent(
        text,
        &crate::route::IntentCtx {
            connected_services: &connected,
            board_connector: card_connector,
        },
    );
    let mut loaded = 0usize;
    for conn in [intent.named_connector(), card_connector]
        .into_iter()
        .flatten()
    {
        for name in crate::mcp::matching_tool_names(conn, readonly) {
            if loaded >= INTENT_MCP_CAP {
                return;
            }
            remember_loaded(session, &name);
            loaded += 1;
        }
    }
}

/// Append every demoted tool to the chat's tail, once, in [`TALK_DEMOTED`] order.
fn upgrade_talk(session: &str) {
    let chat_only = crate::code_guard::is_chat_only(session);
    if talk::mark_upgraded(session) {
        for name in TALK_DEMOTED {
            if chat_only && super::set::is_code_only_tool(name) {
                continue;
            }
            remember_loaded(session, name);
        }
    }
}

fn offer(gate: &Gate, cfg: Settings) -> Offer {
    remember_gate(gate);
    let session = current_session().unwrap_or_default();
    let chat_only = crate::code_guard::is_chat_only(&session);
    if !cfg.enabled {
        return Offer {
            stable: legacy_schemas(gate, chat_only),
            volatile: Vec::new(),
        };
    }
    let talk = talk_shaped(&session, cfg);
    let ws = workspace_plan(&session);
    // Indexed (not eager): deferred rows, plus the demoted ones on Talk, and
    // this workspace's own changes, frozen for the session.
    let indexed = |def: &ToolDef| {
        !crate::temporal_memory::is_tool(def.name)
            && !super::defs::offers_project_navigation(&session, def.name)
            && ((def.defer && !ws.promotes(def.name))
                || (talk && talk::is_demoted(def.name))
                || ws.demotes(def.name))
    };
    let rows = offered_defs(gate, chat_only);
    let mut stable: Vec<Value> = rows
        .iter()
        .filter(|def| !indexed(def))
        .map(|def| (def.schema)())
        .collect();
    stable.extend(crate::session_tools::schemas());
    stable.push(crate::subagent::spawn_schema());
    // A read-only chat can't start an agent, so it isn't offered one.
    if !gate.readonly_session {
        stable.extend(crate::agent_message::schema());
    }
    let selfs: Vec<SelfRow> = if gate.readonly_session {
        self_rows()
            .into_iter()
            .filter(|r| {
                matches!(
                    r.name.as_str(),
                    "connection_list" | "connection_reload" | "connection_find"
                )
            })
            .collect()
    } else {
        self_rows()
    };
    // Self-manage reads (`*_list`, `connection_reload`, `connection_find`) stay eager; its writes stay deferred.
    stable.extend(selfs.iter().filter(|r| r.read).map(|r| r.schema.clone()));
    let gk = gate_key(gate, chat_only);
    let frozen = (!session.is_empty()).then(|| {
        turn_indexes_by_session()
            .get(&session)
            .filter(|entry| entry.gate_key == gk)
            .map(|entry| entry.index.clone())
    });
    let index = match frozen.flatten() {
        Some(existing) => existing,
        None => {
            let built = index_lines(&rows, &selfs, &indexed, &crate::mcp::index_rows());
            if !session.is_empty() {
                turn_indexes_by_session().insert(
                    &session,
                    FrozenTurnIndex {
                        gate_key: gk,
                        index: built.clone(),
                    },
                );
            }
            built
        }
    };
    remember_index(&index);
    stable.push(tool_search_schema(&index));
    stable.push(load_tool_schema_schema());
    let volatile = loaded_names(&session)
        .iter()
        .filter_map(|name| {
            if let Some(def) = rows.iter().find(|d| indexed(d) && d.name == name) {
                return Some((def.schema)());
            }
            selfs
                .iter()
                .find(|r| !r.read && r.name == *name)
                .map(|r| r.schema.clone())
                // A read-only chat keeps the `work_*` reads it loaded; the
                // gate refuses every write there, so none is offered.
                .or_else(|| {
                    (!gate.readonly_session || crate::self_manage::is_read(name))
                        .then(|| crate::self_manage::work::schema(name))
                        .flatten()
                })
                // Loaded MCP schemas join volatile on both read-only and write
                // turns; gate::permission enforces read_only vs destructive.
                .or_else(|| crate::mcp::find_model_tool_in(&session, name))
        })
        .collect();
    Offer { stable, volatile }
}

/// Item 33: this chat's per-workspace list changes. A bound job keeps its own set.
fn workspace_plan(session: &str) -> super::workspace_tools::Plan {
    if session.is_empty() || crate::run::has_job_tool_set(session) {
        return super::workspace_tools::Plan::default();
    }
    super::workspace_tools::plan(session)
}

fn legacy_schemas(gate: &Gate, chat_only: bool) -> Vec<Value> {
    let mut tools = Vec::new();
    for def in read_defs() {
        if (def.visible)(gate) && !(chat_only && super::set::is_code_only_tool(def.name)) {
            tools.push((def.schema)());
        }
    }
    tools.extend(crate::session_tools::schemas());
    tools.push(crate::subagent::spawn_schema());
    if gate.readonly_session {
        tools.extend(web_lookup_defs().map(|def| (def.schema)()));
        tools.extend(
            super::defs::workhorse_defs()
                .iter()
                .filter(|def| (def.visible)(gate))
                .map(|def| (def.schema)()),
        );
        if !chat_only {
            tools.push(super::board_cards::schema());
        }
        return tools;
    }
    tools.extend(crate::agent_message::schema());
    for def in action_defs().iter().chain(desktop_tail_defs().iter()) {
        if (def.visible)(gate) && !(chat_only && super::set::is_code_only_tool(def.name)) {
            tools.push((def.schema)());
        }
    }
    tools.extend(
        crate::self_manage::native_schemas()
            .into_iter()
            .filter(|t| {
                !t["name"]
                    .as_str()
                    .is_some_and(crate::temporal_memory::is_tool)
            }),
    );
    tools.extend(
        super::defs::workhorse_defs()
            .iter()
            .filter(|def| (def.visible)(gate))
            .map(|def| (def.schema)()),
    );
    if !chat_only {
        tools.push(super::board_cards::schema());
    }
    let native = if gate.desktop {
        desktop::schemas().len()
    } else {
        0
    };
    let loaded = loaded_names(&current_session().unwrap_or_default());
    tools.extend(crate::mcp::schema_tools(native, &loaded));
    tools
}

/// Web search and fetch, which a read-only session may still use to look things up.
fn web_lookup_defs() -> impl Iterator<Item = &'static ToolDef> {
    action_defs()
        .iter()
        .filter(|def| crate::gate::is_web_lookup(def.name))
}

/// Native rows the gate offers: read-only sessions get the read rows plus web lookups.
fn offered_defs(gate: &Gate, chat_only: bool) -> Vec<&'static ToolDef> {
    let rows: Vec<&'static ToolDef> = if gate.readonly_session {
        read_defs()
            .iter()
            .chain(web_lookup_defs())
            .chain(super::defs::workhorse_defs())
            .collect()
    } else {
        all_defs().collect()
    };
    rows.into_iter()
        .filter(|def| (def.visible)(gate))
        .filter(|def| !(chat_only && super::set::is_code_only_tool(def.name)))
        .collect()
}

/// One self-manage tool as the native engine offers it.
struct SelfRow {
    name: String,
    blurb: String,
    schema: Value,
    read: bool,
}

fn self_rows() -> Vec<SelfRow> {
    crate::self_manage::native_schemas()
        .into_iter()
        .filter(|t| {
            !t["name"]
                .as_str()
                .is_some_and(crate::temporal_memory::is_tool)
        })
        .map(|schema| {
            let name = schema["name"].as_str().unwrap_or("").to_string();
            let desc = schema["description"].as_str().unwrap_or("");
            let blurb = desc.split('.').next().unwrap_or(desc).trim().to_string();
            SelfRow {
                read: crate::self_manage::is_read(&name),
                name,
                blurb,
                schema,
            }
        })
        .collect()
}

/// One `name — blurb` or `name — blurb [toolset]` line per deferred tool the gate
/// shows, sorted by name so the index (and the stable prefix it sits in) is
/// byte-identical from build to build.
fn mcp_index_line(row: &crate::mcp::IndexRow) -> String {
    format!(
        "{} — {} [mcp:{}]",
        row.qualified, row.description, row.server
    )
}

fn is_mcp_index_line(line: &str) -> bool {
    line.rsplit_once('[')
        .and_then(|(_, rest)| rest.strip_suffix(']'))
        .is_some_and(|tag| tag.starts_with("mcp:"))
}

fn index_lines(
    rows: &[&ToolDef],
    selfs: &[SelfRow],
    indexed: &dyn Fn(&ToolDef) -> bool,
    mcp_rows: &[crate::mcp::IndexRow],
) -> String {
    let native = rows
        .iter()
        .filter(|def| indexed(def))
        .map(|def| index_line(def.name, def.blurb));
    let own = selfs
        .iter()
        .filter(|r| !r.read)
        .map(|r| index_line(&r.name, &r.blurb));
    let mcp = mcp_rows.iter().map(mcp_index_line);
    let mut lines: Vec<String> = native.chain(own).chain(mcp).collect();
    lines.sort();
    lines.join("\n")
}

/// The bound chat, else empty.
fn on_device_session() -> String {
    current_session().unwrap_or_default()
}

/// Merge live connected MCP tools and any tools parked by the 40-tool ranker
/// with the current chat's non-MCP index lines so `tool_search` can find them.
fn live_merged_index(frozen: &str) -> String {
    let mut lines: Vec<String> = frozen
        .lines()
        .filter(|line| !line.is_empty() && !is_mcp_index_line(line))
        .map(str::to_string)
        .chain(crate::mcp::index_rows().iter().map(mcp_index_line))
        .chain(current_parked_index_lines())
        .chain(crate::local_harness::disclosure::held_lines(
            &on_device_session(),
        ))
        .collect();
    crate::tools::coding::drop_withheld_lines(&on_device_session(), &mut lines);
    lines.sort();
    lines.dedup();
    lines.join("\n")
}

fn index_line(name: &str, blurb: &str) -> String {
    match toolset_for(name) {
        Some(set) => format!("{name} — {blurb} [{set}]"),
        None => format!("{name} — {blurb}"),
    }
}

/// Toolset names present in the deferred index, for empty-query discovery.
fn toolset_summary(index: &str) -> String {
    let mut sets: Vec<&str> = index
        .lines()
        .filter_map(|line| {
            let start = line.rfind('[')?;
            let end = line.rfind(']')?;
            if end > start + 1 {
                Some(&line[start + 1..end])
            } else {
                None
            }
        })
        .collect();
    sets.sort_unstable();
    sets.dedup();
    if sets.is_empty() {
        "none tagged".into()
    } else {
        sets.join(", ")
    }
}

fn tool_search_schema(index: &str) -> Value {
    let sets = toolset_summary(index);
    json!({
        "type": "function",
        "name": TOOL_SEARCH,
        "description": format!(
            "Search deferred native tools by name, blurb or toolset. Returns matching \
             index lines; then call {LOAD_TOOL_SCHEMA} with a name to load its full \
             schema. Empty query lists toolsets ({sets}). Full deferred index:\n{index}"
        ),
        "parameters": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Substring of a name, blurb or toolset, e.g. cron."
                },
                "limit": {
                    "type": "integer",
                    "description": format!("Max hits to return (default 20, max {MAX_SEARCH_HITS}).")
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

fn load_tool_schema_schema() -> Value {
    json!({
        "type": "function",
        "name": LOAD_TOOL_SCHEMA,
        "description": format!(
            "Load the full JSON schema for a deferred native tool by name from {TOOL_SEARCH}."
        ),
        "parameters": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Native tool name from tool_search."
                }
            },
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

/// Most hits one `tool_search` returns.
const MAX_SEARCH_HITS: u64 = 50;

/// Prefer core page/database tools over calendar/cancel writes for a connector
/// keyword search such as `"notion"`.
fn rank_tool_search_hits(query: &str, hits: &mut [&str]) {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return;
    }
    hits.sort_by_key(|line| {
        let lower = line.to_ascii_lowercase();
        let name = lower.split_once(' ').map(|(n, _)| n).unwrap_or(&lower);
        let demote = name.contains("calendar")
            || name.contains("cancel")
            || name.contains("-delete")
            || name.contains("_delete")
            || name.ends_with("delete")
            || name.contains("remove-");
        let prefer = name.contains("fetch")
            || name.contains("search")
            || name.contains("query")
            || name.contains("create-page")
            || name.contains("update-page")
            || name.contains("create-database")
            || name.contains("get-")
            || name.contains("list-");
        // Lower sorts first: prefer core reads/writes, then others, then demoted.
        (u8::from(demote), u8::from(!prefer))
    });
}

/// Search the deferred index the chat was last offered, merged with live MCP tools.
pub fn run_tool_search(args: &Value) -> ToolOutput {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(20)
        .clamp(1, MAX_SEARCH_HITS) as usize;
    let cfg = settings(&crate::perm::config_dir());
    if !cfg.enabled {
        return ToolOutput::err(
            "tool_search needs deferred tools; set enabled = true in deferred_tools.toml",
        );
    }
    let mut index = current_index();
    if index.is_empty() {
        // A first call before schemas_for: the chat's own gate when it was
        // offered tools, or the narrowest one (read-only, nobody there, no
        // desktop), never a wider list than the chat could have.
        let gate = offered_gate().unwrap_or(Gate {
            mode: crate::gate::PermMode::Auto,
            readonly_session: true,
            attended: false,
            desktop: false,
        });
        let session = current_session().unwrap_or_default();
        let chat_only = crate::code_guard::is_chat_only(&session);
        let talk = talk_shaped(&session, cfg);
        let ws = workspace_plan(&session);
        let indexed = |def: &ToolDef| {
            !super::defs::offers_project_navigation(&session, def.name)
                && ((def.defer && !ws.promotes(def.name))
                    || (talk && talk::is_demoted(def.name))
                    || ws.demotes(def.name))
        };
        let rows = offered_defs(&gate, chat_only);
        let selfs = self_rows();
        index = index_lines(&rows, &selfs, &indexed, &crate::mcp::index_rows());
        remember_index(&index);
    }
    let live_index = live_merged_index(&index);
    if query.is_empty() {
        return ToolOutput::ok(format!(
            "Rare toolsets: {}. Pass a query (toolset or keyword), then {LOAD_TOOL_SCHEMA} with a name.",
            toolset_summary(&live_index)
        ));
    }
    let mut hits: Vec<&str> = live_index
        .lines()
        .filter(|line| line.to_ascii_lowercase().contains(&query))
        .collect();
    rank_tool_search_hits(&query, &mut hits);
    hits.truncate(limit);
    if hits.is_empty() {
        let statuses = crate::mcp::all_slot_statuses();
        let mcp_note = if statuses.is_empty() {
            "Connected MCP servers: none.".to_string()
        } else {
            let parts: Vec<String> = statuses
                .iter()
                .map(|s| {
                    if s.status == "connected" {
                        format!("{} ({}, {} tools)", s.name, s.status, s.tool_count)
                    } else if s.last_error.is_empty() {
                        format!("{} ({})", s.name, s.status)
                    } else {
                        format!("{} ({}: {})", s.name, s.status, s.last_error)
                    }
                })
                .collect();
            format!("Connected MCP servers: {}.", parts.join("; "))
        };
        ToolOutput::ok(format!(
            "No deferred tools matched `{query}`. Rare toolsets: {}. {mcp_note}",
            toolset_summary(&live_index)
        ))
    } else {
        ToolOutput::ok(hits.join("\n"))
    }
}

pub fn run_load_tool_schema(args: &Value) -> ToolOutput {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return ToolOutput::err("name is required");
    }
    if current_session()
        .as_deref()
        .is_some_and(crate::code_guard::is_chat_only)
        && super::set::is_code_only_tool(name)
    {
        return ToolOutput::err(super::set::chat_code_tool_refusal(name));
    }
    if let Some(why) = crate::tools::coding::refusal(&on_device_session(), name) {
        return ToolOutput::err(why);
    }
    // The chat may use it, and only the last request went without it.
    if let Some(session) = current_session() {
        let held = held_by_session()
            .get(&session)
            .and_then(|h| h.get(name).cloned());
        if let Some(schema) = held {
            return finish_load(name, schema);
        }
    }
    // A read-only chat (plan mode, an ask) is never handed a write schema:
    // the gate would refuse the call, so offering it only wastes a step.
    let readonly = offered_gate().filter(|gate| gate.readonly_session);
    if readonly.as_ref().is_none_or(|gate| {
        crate::self_manage::is_read(name)
            // Held from the list this same read-only gate offered.
            || crate::local_harness::disclosure::held_readonly(&on_device_session())
            || offered_defs(gate, bound_chat_only())
                .iter()
                .any(|d| d.name == name)
    }) && let Some(schema) = crate::local_harness::disclosure::reveal(&on_device_session(), name)
    {
        return finish_load(name, schema);
    }
    // KB-02/KB-04: the `work_*` tools are in neither the stable list nor the
    // index; they load by name only.
    if let Some(schema) = crate::self_manage::work::schema(name) {
        if readonly.is_some() && !crate::self_manage::is_read(name) {
            return ToolOutput::err(crate::gate::readonly_refusal(name));
        }
        return finish_load(name, schema);
    }
    if crate::temporal_memory::is_tool(name) {
        if readonly.is_some() && !crate::self_manage::is_read(name) {
            return ToolOutput::err(crate::gate::readonly_refusal(name));
        }
        return ToolOutput::err(format!(
            "`{name}` is always available with its full schema; load_tool_schema is only for deferred tools"
        ));
    }
    if crate::self_manage::self_tool(name).is_some() {
        let session = current_session().unwrap_or_default();
        if crate::self_manage::is_read(name) {
            if is_parked(&session, name) {
                note_tool_used(&session, name);
                return match self_rows().into_iter().find(|r| r.name == name) {
                    Some(row) => finish_load(name, row.schema),
                    None => ToolOutput::err(format!("unknown tool `{name}`")),
                };
            }
            return ToolOutput::err(format!(
                "`{name}` is always available with its full schema; load_tool_schema is only for deferred tools"
            ));
        }
        if readonly.is_some() {
            return ToolOutput::err(crate::gate::readonly_refusal(name));
        }
        return match self_rows().into_iter().find(|r| r.name == name) {
            Some(row) => finish_load(name, row.schema),
            None => ToolOutput::err(format!("unknown tool `{name}`")),
        };
    }
    if let Some(schema) = crate::mcp::find_model_tool(name) {
        return finish_load(name, schema);
    }
    let Some(def) = find_def(name) else {
        return ToolOutput::err(format!("unknown tool `{name}`"));
    };
    if let Some(gate) = readonly {
        let chat_only = bound_chat_only();
        if !offered_defs(&gate, chat_only)
            .iter()
            .any(|d| d.name == name)
        {
            return ToolOutput::err(crate::gate::readonly_refusal(name));
        }
    }
    if !def.defer {
        // A Talk chat loads a demoted tool by upgrading: all of them land at once.
        let session = current_session().unwrap_or_default();
        if talk::is_demoted(name) && talk_shaped(&session, settings(&crate::perm::config_dir())) {
            upgrade_talk(&session);
            return finish_load(name, (def.schema)());
        }
        // This workspace sent it to the index for the session: load it alone.
        if workspace_plan(&session).demotes(name) {
            return finish_load(name, (def.schema)());
        }
        // Ranked past TOOL_CAP for this turn: promote it via recent_tools and load its schema.
        if is_parked(&session, name) {
            note_tool_used(&session, name);
            return finish_load(name, (def.schema)());
        }
        return ToolOutput::err(format!(
            "`{name}` is always available with its full schema; load_tool_schema is only for deferred tools"
        ));
    }
    finish_load(name, (def.schema)())
}

fn finish_load(name: &str, schema: Value) -> ToolOutput {
    let session = current_session().filter(|s| !s.is_empty());
    if let Some(session) = session {
        remember_loaded(&session, name);
        crate::local_harness::disclosure::note_loaded(&session, name);
    }
    let text = serde_json::to_string_pretty(&schema).unwrap_or_else(|_| schema.to_string());
    ToolOutput::ok(text)
}

use super::desktop;

#[cfg(test)]
#[path = "talk_registry_tests.rs"]
mod talk_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{Gate, PermMode};

    fn chat(readonly: bool, desktop: bool) -> Gate {
        Gate {
            mode: PermMode::Always,
            readonly_session: readonly,
            attended: true,
            desktop,
        }
    }

    const ON: Settings = Settings { enabled: true };
    const OFF: Settings = Settings { enabled: false };

    #[test]
    fn read_only_sessions_still_offer_both_web_tools() {
        let readonly = chat(true, false);
        let names = |settings| -> Vec<String> {
            schemas_for_settings(&readonly, settings)
                .iter()
                .filter_map(|t| t["name"].as_str().map(String::from))
                .collect()
        };
        begin_turn("conv-readonly-web");
        let legacy = names(OFF);
        assert!(legacy.iter().any(|n| n == "web_search"), "{legacy:?}");
        assert!(legacy.iter().any(|n| n == "web_fetch"), "{legacy:?}");
        assert!(!legacy.iter().any(|n| n == "write"), "{legacy:?}");
        let deferred = names(ON);
        assert!(deferred.iter().any(|n| n == "web_search"), "{deferred:?}");
        // web_fetch waits in the index there and loads on demand.
        assert!(!run_load_tool_schema(&json!({"name": "web_fetch"})).failed);
        assert!(names(ON).iter().any(|n| n == "web_fetch"));
    }

    #[test]
    fn settings_default_on_and_file_disables() {
        assert!(parse_file("").enabled);
        assert!(parse_file("enabled = true").enabled);
        assert!(!parse_file("enabled = false").enabled);
        let dir = crate::harness::test_dir("deferred-tools-default");
        let _ = std::fs::remove_file(config_path(&dir));
        assert!(settings(&dir).enabled);
        std::fs::write(config_path(&dir), "enabled = false\n").unwrap();
        assert!(!settings(&dir).enabled);
        std::fs::write(config_path(&dir), "enabled = true\n").unwrap();
        assert!(settings(&dir).enabled);
    }

    #[test]
    fn disabled_matches_legacy_tool_list() {
        let gate = chat(false, false);
        let legacy = legacy_schemas(&gate, false);
        let via = schemas_for_settings(&gate, OFF);
        assert_eq!(legacy.len(), via.len());
        let legacy_names: Vec<_> = legacy.iter().filter_map(|t| t["name"].as_str()).collect();
        let via_names: Vec<_> = via.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(legacy_names, via_names);
    }

    #[test]
    fn enabled_defers_models_check_until_load_tool_schema() {
        let gate = chat(false, false);
        begin_turn("conv-defer");
        let stable = stable_schemas(&gate, ON);
        assert!(
            !stable.iter().any(|t| t["name"] == "models_check"),
            "models_check must not be in the stable list"
        );
        assert!(
            stable.iter().any(|t| t["name"] == LOAD_TOOL_SCHEMA),
            "meta loader must stay in the stable list"
        );
        assert!(volatile_schemas(&gate, ON).is_empty());
        let out = run_load_tool_schema(&json!({"name": "models_check"}));
        assert!(!out.failed);
        assert!(out.text.contains("\"models_check\""));
        let volatile = volatile_schemas(&gate, ON);
        assert_eq!(volatile.len(), 1);
        assert_eq!(volatile[0]["name"], "models_check");
        let full = schemas_for_settings(&gate, ON);
        assert!(full.iter().any(|t| t["name"] == "models_check"));
    }

    #[test]
    fn stable_prefix_unchanged_when_only_volatile_grows() {
        let gate = chat(false, false);
        begin_turn("conv-stable");
        let before = serde_json::to_string(&stable_schemas(&gate, ON)).unwrap();
        run_load_tool_schema(&json!({"name": "models_check"}));
        run_load_tool_schema(&json!({"name": "scheduler_list"}));
        let after = serde_json::to_string(&stable_schemas(&gate, ON)).unwrap();
        assert_eq!(before, after, "stable tool prefix must stay byte-identical");
        assert_eq!(volatile_schemas(&gate, ON).len(), 2);
    }

    #[test]
    fn loaded_schemas_stay_for_the_chat_in_load_order() {
        let gate = chat(false, false);
        begin_turn("conv-keep");
        run_load_tool_schema(&json!({"name": "models_check"}));
        let first = serde_json::to_string(&schemas_for_settings(&gate, ON)).unwrap();
        // Next user turn in the same chat: the loaded tool is still offered and a
        // later load appends after it, so the earlier request is a byte prefix.
        begin_turn("conv-keep");
        run_load_tool_schema(&json!({"name": "scheduler_list"}));
        run_load_tool_schema(&json!({"name": "models_check"}));
        let names: Vec<_> = volatile_schemas(&gate, ON)
            .iter()
            .map(|t| t["name"].as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(names, ["models_check", "scheduler_list"]);
        let second = serde_json::to_string(&schemas_for_settings(&gate, ON)).unwrap();
        assert!(
            second.starts_with(first.trim_end_matches(']')),
            "the tool list must only grow at its end"
        );
    }

    #[test]
    fn begin_turn_clears_loaded_schemas() {
        let gate = chat(false, false);
        begin_turn("conv-clear-a");
        run_load_tool_schema(&json!({"name": "models_check"}));
        assert_eq!(volatile_schemas(&gate, ON).len(), 1);
        begin_turn("conv-clear-b");
        assert!(volatile_schemas(&gate, ON).is_empty());
    }

    #[test]
    fn load_tool_schema_refuses_eager_tools() {
        begin_turn("conv-eager");
        let out = run_load_tool_schema(&json!({"name": "read_file"}));
        assert!(out.failed);
        assert!(out.text.contains("always available"));
    }

    #[test]
    fn deferred_mode_keeps_self_manage_reads_eager_and_loads_its_writes() {
        let gate = chat(false, false);
        begin_turn("conv-self-manage");
        let stable = stable_schemas(&gate, ON);
        assert!(
            stable.iter().any(|t| t["name"] == "skill_list"),
            "skill_list must stay on the stable list when deferred tools are on"
        );
        assert!(
            !stable.iter().any(|t| t["name"] == "automation_create"),
            "automation_create is deferred"
        );
        let index = index_of(&stable);
        assert!(!index.contains("skill_list —"), "{index}");
        assert!(
            index.contains("automation_create — Create a Nyx Agent automation"),
            "{index}"
        );
        let out = run_load_tool_schema(&json!({"name": "skill_list"}));
        assert!(out.failed, "{}", out.text);
        assert!(out.text.contains("always available"), "{}", out.text);
        // The schema a load returns is the one the next request carries in full.
        let out = run_load_tool_schema(&json!({"name": "automation_create"}));
        assert!(!out.failed, "{}", out.text);
        let volatile = volatile_schemas(&gate, ON);
        assert_eq!(volatile.len(), 1);
        assert_eq!(volatile[0]["name"], "automation_create");
        assert_eq!(
            volatile[0]["parameters"]["required"],
            json!(["instructions", "every", "reason"])
        );
    }

    fn index_of(stable: &[Value]) -> String {
        stable
            .iter()
            .find(|t| t["name"] == TOOL_SEARCH)
            .and_then(|t| t["description"].as_str())
            .unwrap_or("")
            .to_string()
    }

    fn profile(mode: PermMode, readonly: bool, attended: bool) -> Gate {
        Gate {
            mode,
            readonly_session: readonly,
            attended,
            desktop: false,
        }
    }

    /// Native eager payload one profile sends with deferred tools on (MCP tools
    /// come from the user's config, so they are left out of the budget).
    fn eager_payload(gate: &Gate, set: &super::super::set::ToolSet) -> Vec<Value> {
        begin_turn("conv-budget");
        stable_schemas(gate, ON)
            .into_iter()
            .filter(|t| {
                let name = t["name"].as_str().unwrap_or("");
                set.allows(name)
                    && name != "search_tool"
                    && name != "use_tool"
                    && !name.contains("__")
            })
            .collect()
    }

    fn names(tools: &[Value]) -> Vec<&str> {
        tools.iter().filter_map(|t| t["name"].as_str()).collect()
    }

    /// Schema byte budget per profile with deferred tools + tool_search on.
    /// Order 979 measured chat/agent 12_726, plan/ask 8_376, background 8_683
    /// (prior lean eager ~12_030 before the tool_search bridge). Order 0.14
    /// added deferred `lsp` (+89 bytes -> 12_880 / 8_530). Order 0.00094
    /// adds eager read-only `connection_reload` (+322 bytes -> chat/agent
    /// 13_272) and keeps `connection_list` + `connection_reload` on `plan/ask`.
    /// Order 0.117691 adds eager read-only `board_cards` (604-byte schema ->
    /// chat/agent 13_941). Slice 2.4 adds eager `connection_find` (+768 bytes
    /// -> chat/agent 14_709, plan/ask 9_968, background 10_114). #2710 lengthened
    /// the shell's whole-machine flag (+122 bytes -> chat/agent 14_831,
    /// background 10_236; plan/ask stays under 9_968); the flag is gone now. The typed `work_order` on
    /// `spawn_subagent` adds its schema (+1_637 bytes -> chat/agent 16_468,
    /// +1_451 -> plan/ask 11_419, +1_637 -> background 11_873). The work
    /// ledger's `todo_write` states and `findings`/`decisions` add +167 bytes
    /// (-> chat/agent 16_635, plan/ask 11_586, background 12_040).
    /// Deferred `code_explore` adds its index line to `tool_search`
    /// (+77 bytes -> plan/ask 11_759; chat/agent and background stay under).
    /// `print3d` adds its tag and the `print3d_printers` index line (+78 bytes
    /// -> plan/ask 11_837; chat/agent and background stay under).
    /// `blender` adds its tag and the `blender_inspect_scene` index line
    /// (+93 bytes -> chat/agent 16_686, plan/ask 11_930; background stays under).
    /// `cad` adds its tag and four deferred index lines (+295 bytes -> chat/agent 16_981,
    /// +73 bytes -> plan/ask 12_003; background stays under).
    /// Print Lab's five preparation tools add their index lines (+341 bytes ->
    /// chat/agent, +207 plan/ask). `tool_search` and `load_tool_schema` listed
    /// the toolsets three times; once, plus shorter blurbs, pays for them, so no
    /// budget moved.
    /// Five eager memory, Pulse, and follow-up tools add +3_190 bytes
    /// (-> chat/agent 20_171, plan/ask +1_164 -> 13_167; background stays under).
    /// `multi_edit`, `apply_patch`, `delete_file` and `rename_path` add their
    /// index lines; short blurbs keep them under, so no budget moved.
    /// `working_directory` and `pty` on the shell tool, with longer blurbs for
    /// the two code map tools, add +177 bytes
    /// (-> chat/agent 20_348; plan/ask and background stay under).
    /// Deferred `project_folder` adds its index line
    /// (+57 bytes -> chat/agent 20_405; plan/ask and background stay under).
    /// Shell `elevated: true` (native UAC/polkit/macOS) adds +439 bytes on top of
    /// `project_folder` (-> chat/agent 20_844) and +284 on background (-> 12_324);
    /// plan/ask stays under.
    /// To raise a budget, rerun this test and name the delta in the PR.
    #[test]
    fn eager_schema_payload_stays_within_budget_per_profile() {
        use super::super::set::ToolSet;
        let dir = crate::harness::test_dir("registry-budget");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _empty = crate::mcp::install_test_tools(&[]);
        let full = ToolSet::FULL;
        let cases = [
            (
                // WorkOrder gained invariants/verify/symbols (+136 B schema).
                "chat",
                profile(PermMode::Auto, false, true),
                full.clone(),
                20_980,
            ),
            (
                "agent",
                profile(PermMode::Always, false, true),
                full.clone(),
                20_980,
            ),
            (
                "plan/ask",
                profile(PermMode::Auto, true, true),
                full,
                13_190,
            ),
            (
                "background",
                profile(PermMode::Auto, false, false),
                ToolSet::background(),
                12_460,
            ),
        ];
        for (label, gate, set, budget) in cases {
            let bytes = serde_json::to_string(&eager_payload(&gate, &set))
                .unwrap()
                .len();
            assert!(
                bytes <= budget,
                "{label}: {bytes} schema bytes > budget {budget}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Order 979: legacy (every schema eager) vs deferred + tool_search on a
    /// typical attended desktop chat. Measured 29_349 → 13_059 schema bytes
    /// (~55% smaller). Rare toolsets stay out of the stable list.
    #[test]
    fn typical_turn_schema_shrinks_when_rare_toolsets_defer() {
        let gate = chat(false, true);
        begin_turn("conv-979-measure");
        let legacy = serde_json::to_string(&schemas_for_settings(&gate, OFF)).unwrap();
        let deferred = serde_json::to_string(&schemas_for_settings(&gate, ON)).unwrap();
        let before = legacy.len();
        let after = deferred.len();
        assert!(
            after < before,
            "deferred+search should shrink typical-turn schemas: before={before} after={after}"
        );
        // Floor: at least a quarter smaller once media/desktop/cron schemas
        // leave the stable list (measured ~55%).
        assert!(
            after * 4 < before * 3,
            "expected ≥25% smaller: before={before} after={after}"
        );
        let stable = stable_schemas(&gate, ON);
        for rare in ["scheduler_create", "image_generate", "screenshot", "click"] {
            assert!(
                !stable.iter().any(|t| t["name"] == rare),
                "{rare} must stay unloaded until tool_search / load_tool_schema"
            );
        }
        assert!(stable.iter().any(|t| t["name"] == TOOL_SEARCH));
        assert!(stable.iter().any(|t| t["name"] == "read_file"));
        assert!(stable.iter().any(|t| t["name"] == "web_search"));
    }

    #[test]
    fn tool_search_finds_rare_toolsets_then_load_brings_schema() {
        let gate = chat(false, true);
        begin_turn("conv-979-search");
        let _ = schemas_for_settings(&gate, ON);
        let cron = run_tool_search(&json!({"query": "cron"}));
        assert!(!cron.failed, "{}", cron.text);
        assert!(cron.text.contains("scheduler_list"), "{}", cron.text);
        assert!(cron.text.contains("[cron]"), "{}", cron.text);
        let image = run_tool_search(&json!({"query": "image"}));
        assert!(image.text.contains("image_generate"), "{}", image.text);
        assert!(image.text.contains("[image]"), "{}", image.text);
        let desk = run_tool_search(&json!({"query": "desktop"}));
        assert!(desk.text.contains("screenshot"), "{}", desk.text);
        assert!(desk.text.contains("[desktop]"), "{}", desk.text);
        let empty = run_tool_search(&json!({"query": ""}));
        assert!(empty.text.contains("cron"), "{}", empty.text);
        assert!(empty.text.contains("image"), "{}", empty.text);
        assert!(empty.text.contains("desktop"), "{}", empty.text);
        assert!(!run_load_tool_schema(&json!({"name": "image_generate"})).failed);
        assert!(volatile_schemas(&gate, ON)
            .iter()
            .any(|t| t["name"] == "image_generate"));
    }

    #[test]
    fn a_batched_tool_search_searches_its_own_chats_index() {
        let gate = profile(PermMode::Auto, true, true);
        begin_turn("conv-plan-batched");
        let index = index_of(&stable_schemas(&gate, ON));
        // The batch runs tool_search on a worker thread bound to the chat.
        let dir = crate::harness::test_dir("registry-batched-search");
        let found = std::thread::spawn(move || {
            let _config = crate::perm::ConfigGuard::set(&dir);
            bind_session("conv-plan-batched");
            ["desktop", "click", "scheduler_create"]
                .map(|query| run_tool_search(&json!({"query": query})).text)
        })
        .join()
        .unwrap();
        for (query, text) in ["desktop", "click", "scheduler_create"].iter().zip(&found) {
            assert!(
                text.starts_with(&format!("No deferred tools matched `{query}`")),
                "{query}: {text}\nindex:\n{index}"
            );
        }
    }

    #[test]
    fn plan_mode_does_not_offer_a_loaded_work_write_tool() {
        let plan = profile(PermMode::Auto, true, true);
        begin_turn("conv-plan-work");
        let _ = schemas_for_settings(&plan, ON);
        assert_eq!(
            run_load_tool_schema(&json!({"name": "work_add"})).text,
            crate::gate::readonly_refusal("work_add")
        );
        assert!(!run_load_tool_schema(&json!({"name": "work_list"})).failed);
        assert_eq!(names(&volatile_schemas(&plan, ON)), ["work_list"]);
        let chat = profile(PermMode::Auto, false, true);
        let _ = schemas_for_settings(&chat, ON);
        assert!(!run_load_tool_schema(&json!({"name": "work_add"})).failed);
        assert_eq!(
            names(&volatile_schemas(&chat, ON)),
            ["work_list", "work_add"]
        );
    }

    #[test]
    fn tool_search_before_any_offer_searches_only_what_a_read_only_chat_sees() {
        begin_turn("conv-search-unoffered");
        let early = run_tool_search(&json!({"query": "scheduler_create"}));
        assert!(
            early
                .text
                .starts_with("No deferred tools matched `scheduler_create`"),
            "{}",
            early.text
        );
        begin_turn("conv-search-offered");
        let _ = schemas_for_settings(&chat(false, true), ON);
        let offered = run_tool_search(&json!({"query": "scheduler_create"}));
        assert!(
            offered.text.contains("scheduler_create"),
            "{}",
            offered.text
        );
    }

    #[test]
    fn tool_search_limit_is_capped_at_the_most_its_schema_names() {
        assert_eq!(
            tool_search_schema("")["parameters"]["properties"]["limit"]["description"],
            "Max hits to return (default 20, max 50)."
        );
        begin_turn("conv-search-limit");
        let _ = schemas_for_settings(&chat(false, true), ON);
        let matching = live_merged_index(&current_index())
            .lines()
            .filter(|line| line.contains('_'))
            .count();
        let hits = run_tool_search(&json!({"query": "_", "limit": 500}));
        assert_eq!(hits.text.lines().count(), matching.min(50), "{}", hits.text);
    }

    #[test]
    fn a_read_only_chat_is_never_handed_a_write_schema() {
        let plan = profile(PermMode::Auto, true, true);
        begin_turn("conv-plan-load");
        let _ = schemas_for_settings(&plan, ON);
        for name in ["scheduler_create", "image_generate", "work_update"] {
            assert_eq!(
                run_load_tool_schema(&json!({ "name": name })).text,
                crate::gate::readonly_refusal(name),
                "{name}"
            );
        }
        let writable = chat(false, true);
        begin_turn("conv-writable-load");
        let _ = schemas_for_settings(&writable, ON);
        for name in ["scheduler_create", "image_generate", "work_update"] {
            let loaded = run_load_tool_schema(&json!({ "name": name }));
            assert!(!loaded.failed, "{name}: {}", loaded.text);
        }
    }

    #[test]
    fn eager_set_is_the_general_coding_tools() {
        let chat_tools = eager_payload(
            &profile(PermMode::Auto, false, true),
            &super::super::set::ToolSet::FULL,
        );
        assert_eq!(
            names(&chat_tools),
            vec![
                "read_file",
                "list_dir",
                "grep",
                "glob",
                "get_command_or_subagent_output",
                "skill",
                "diagnose",
                "write",
                "search_replace",
                "run_terminal_command",
                "web_search",
                "look_at_screen",
                "board_cards",
                "remember",
                "forget",
                "recall_memory",
                "pulse_read",
                "follow_up",
                "todo_write",
                "ask_user_question",
                "report_findings",
                "spawn_subagent",
                "skill_list",
                "connection_list",
                "connection_reload",
                "connection_find",
                "automation_list",
                "know_me_tags",
                TOOL_SEARCH,
                LOAD_TOOL_SCHEMA,
            ]
        );
        let plan_tools = eager_payload(
            &profile(PermMode::Auto, true, true),
            &super::super::set::ToolSet::FULL,
        );
        assert!(!names(&plan_tools).contains(&"write"));
        assert!(!names(&plan_tools).contains(&"run_terminal_command"));
    }

    /// A new case ends the turn on a question, so the tool is only offered
    /// where someone is in the chat to answer it.
    #[test]
    fn preference_is_offered_only_to_attended_chats() {
        let line = "preference — Check how the user wants a kind of task handled";
        let attended = index_of(&stable_schemas(&chat(false, false), ON));
        assert!(attended.lines().any(|l| l == line), "{attended}");
        let away = Gate {
            attended: false,
            ..chat(false, false)
        };
        let unattended = index_of(&stable_schemas(&away, ON));
        assert!(!unattended.contains("preference"), "{unattended}");
    }

    #[test]
    fn deferred_index_is_sorted_and_byte_stable() {
        let gate = chat(false, true);
        let first = index_of(&stable_schemas(&gate, ON));
        let second = index_of(&stable_schemas(&gate, ON));
        assert_eq!(first, second);
        let lines: Vec<&str> = first
            .split_once("Full deferred index:\n")
            .map(|(_, list)| list)
            .unwrap_or("")
            .lines()
            .collect();
        let mut sorted = lines.clone();
        sorted.sort();
        assert_eq!(lines, sorted);
        assert_eq!(
            lines.first(),
            Some(&"apply_patch — Apply a patch across files")
        );
        assert!(lines.contains(&"automation_create — Create a Nyx Agent automation"));
        assert!(lines.contains(&"scheduler_list — List scheduled automations [cron]"));
        assert!(lines.contains(&"screenshot — Capture the desktop screen [desktop]"));
        assert!(lines.contains(&"image_generate — Generate an image with Imagine [image]"));
        assert!(lines.contains(
            &"connection_add — Add a connection (MCP server) to the app's own MCP config"
        ));
        assert!(lines
            .iter()
            .all(|l| l.split_once(" — ").is_some() && !l.contains('\n')));
    }

    #[test]
    fn moved_tools_load_and_keep_their_gate_decisions() {
        use crate::gate::{decide, Decision};
        let desk = chat(false, true);
        for name in [
            "scheduler_list",
            "scheduler_create",
            "image_generate",
            "screenshot",
            "connection_delete",
            "connection_add",
            "skill_create",
        ] {
            // A fresh chat per tool: loaded schemas now stay for the whole chat.
            begin_turn(&format!("conv-moved-{name}"));
            let out = run_load_tool_schema(&json!({"name": name}));
            assert!(!out.failed, "{name}: {}", out.text);
            let volatile = volatile_schemas(&desk, ON);
            assert_eq!(names(&volatile), vec![name]);
        }
        let ro = chat(true, false);
        assert_eq!(decide(&ro, "scheduler_list", false, None), Decision::Run);
        assert_eq!(decide(&ro, "connection_list", false, None), Decision::Run);
        assert_eq!(decide(&ro, "connection_find", false, None), Decision::Run);
        for name in [
            "scheduler_create",
            "image_generate",
            "connection_add",
            "write",
        ] {
            assert_eq!(
                decide(&ro, name, false, None),
                Decision::Refuse(crate::gate::readonly_refusal(name)),
                "{name}"
            );
        }
        // A read-only session can load a deferred read tool and gets its schema back.
        begin_turn("conv-moved-ro");
        assert!(!run_load_tool_schema(&json!({"name": "scheduler_list"})).failed);
        assert_eq!(names(&volatile_schemas(&ro, ON)), vec!["scheduler_list"]);
    }

    #[test]
    fn a_loaded_scheduler_list_dispatches() {
        let dir = crate::harness::test_dir("deferred-scheduler-list");
        let ctx = crate::tools::ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some("conv-dispatch"),
            live: None,
        };
        begin_turn("conv-dispatch");
        let loaded = crate::tools::dispatch(&ctx, LOAD_TOOL_SCHEMA, r#"{"name":"scheduler_list"}"#);
        assert!(!loaded.failed);
        let listed = crate::tools::dispatch(&ctx, "scheduler_list", "{}");
        assert!(!listed.failed);
    }

    /// KB-02/KB-04: the `work_*` tools cost no bytes until loaded by name. They
    /// are in neither the stable list, the index nor the legacy list.
    #[test]
    fn work_tools_load_by_name_only() {
        let gate = chat(false, false);
        begin_turn("conv-work-tools");
        let stable = stable_schemas(&gate, ON);
        let stable_text = serde_json::to_string(&stable).unwrap();
        let work_names = [
            "work_get",
            "work_list",
            "work_update",
            "work_add",
            "work_archive",
        ];
        let legacy = serde_json::to_string(&legacy_schemas(&gate, false)).unwrap();
        for name in work_names {
            assert!(!stable_text.contains(name), "{name} is in the stable list");
            assert!(!legacy.contains(name), "{name} is in the legacy list");
        }
        let out = run_load_tool_schema(&json!({"name": "work_update"}));
        assert!(!out.failed, "{}", out.text);
        let volatile = volatile_schemas(&gate, ON);
        assert_eq!(volatile.len(), 1);
        assert_eq!(volatile[0]["name"], "work_update");
        assert_eq!(
            serde_json::to_string(&stable_schemas(&gate, ON)).unwrap(),
            stable_text,
            "loading one keeps the stable prefix byte-identical"
        );
        let missing = run_load_tool_schema(&json!({"name": "work_delete"}));
        assert!(missing.failed, "there is no delete");
        // Self-manage reads are eager, but the `work_*` reads are the
        // exception: they too load by name, and stay out of the index.
        assert!(crate::self_manage::is_read("work_get"));
        assert!(!index_of(&stable).contains("work_"));
        for name in ["work_get", "work_list"] {
            let out = run_load_tool_schema(&json!({ "name": name }));
            assert!(!out.failed, "{name}: {}", out.text);
        }
        assert_eq!(
            names(&volatile_schemas(&gate, ON)),
            vec!["work_update", "work_get", "work_list"]
        );
        // A read-only chat (Plan / Ask) and a desktop chat carry none either.
        for gate in [chat(true, false), chat(false, true)] {
            begin_turn("conv-work-tools-other");
            let stable = stable_schemas(&gate, ON);
            let tools = names(&stable);
            assert!(!tools.iter().any(|n| n.starts_with("work_")), "{tools:?}");
        }
    }

    #[test]
    fn connected_mcp_found_by_tool_search_in_read_only_turn() {
        let dir = crate::harness::test_dir("registry-ro-mcp");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _mcp = crate::mcp::install_test_tools(&[(
            "notion",
            "search",
            "Search Notion pages and databases",
            true,
        )]);
        let plan = profile(PermMode::Auto, true, true);
        begin_turn("conv-ro-mcp");
        let stable = stable_schemas(&plan, ON);
        let stable_names = names(&stable);
        assert!(stable_names.contains(&TOOL_SEARCH));
        assert!(stable_names.contains(&LOAD_TOOL_SCHEMA));
        assert!(stable_names.contains(&"connection_list"));
        assert!(stable_names.contains(&"connection_reload"));
        assert!(stable_names.contains(&"connection_find"));
        assert!(
            !stable_names.contains(&"notion__search"),
            "MCP tools stay deferred until loaded"
        );
        let found = run_tool_search(&json!({"query": "notion"}));
        assert!(!found.failed, "{}", found.text);
        assert!(found.text.contains("notion__search"), "{}", found.text);
        assert!(found.text.contains("[mcp:notion]"), "{}", found.text);
        let loaded = run_load_tool_schema(&json!({"name": "notion__search"}));
        assert!(!loaded.failed, "{}", loaded.text);
        assert!(names(&volatile_schemas(&plan, ON)).contains(&"notion__search"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn connected_mcp_found_after_reconnect_in_same_session() {
        let dir = crate::harness::test_dir("registry-midturn-reconnect");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let gate = chat(false, false);
        let _empty = crate::mcp::install_test_tools(&[]);
        begin_turn("conv-midturn-reconnect");
        let stable_before = serde_json::to_string(&stable_schemas(&gate, ON)).unwrap();
        let miss = run_tool_search(&json!({"query": "notion"}));
        assert!(!miss.failed, "{}", miss.text);
        assert!(
            miss.text.contains("Connected MCP servers: none."),
            "{}",
            miss.text
        );
        drop(_empty);

        // Server finishes connecting / reloading mid-turn (without begin_turn).
        let _live = crate::mcp::install_test_tools(&[(
            "notion",
            "fetch",
            "Fetch a Notion page by id",
            true,
        )]);
        let stable_mid = serde_json::to_string(&stable_schemas(&gate, ON)).unwrap();
        assert_eq!(
            stable_before, stable_mid,
            "mid-turn reconnect must keep stable prompt prefix byte-identical"
        );
        let found = run_tool_search(&json!({"query": "notion"}));
        assert!(!found.failed, "{}", found.text);
        assert!(found.text.contains("notion__fetch"), "{}", found.text);
        let loaded = run_load_tool_schema(&json!({"name": "notion__fetch"}));
        assert!(!loaded.failed, "{}", loaded.text);
        assert!(names(&volatile_schemas(&gate, ON)).contains(&"notion__fetch"));

        // Next turn picks it up in the turn's frozen index.
        begin_turn("conv-midturn-reconnect");
        let next_index = index_of(&stable_schemas(&gate, ON));
        assert!(next_index.contains("notion__fetch"), "{next_index}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn mcp_index_has_no_fifty_row_blind_spot() {
        let dir = crate::harness::test_dir("registry-no-50-cap");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let owned: Vec<(String, String)> = (0..60)
            .map(|i| {
                if i == 54 {
                    (
                        format!("tool_{i:02}_needle"),
                        "Locate the needle page in workspace".to_string(),
                    )
                } else {
                    (format!("tool_{i:02}"), "Generic bulk operation".to_string())
                }
            })
            .collect();
        let rows: Vec<(&str, &str, &str, bool)> = owned
            .iter()
            .map(|(n, d)| ("bulk", n.as_str(), d.as_str(), true))
            .collect();
        let _mcp = crate::mcp::install_test_tools(&rows);

        let raw_search = crate::mcp::search_output(&json!({"query": ""}));
        assert!(!raw_search.failed, "{}", raw_search.text);
        assert_eq!(
            raw_search.text.lines().count(),
            60,
            "search_output must not cap at 50 rows"
        );

        let gate = chat(false, false);
        begin_turn("conv-50-cap");
        let _ = schemas_for_settings(&gate, ON);
        let found = run_tool_search(&json!({"query": "needle"}));
        assert!(!found.failed, "{}", found.text);
        assert!(
            found.text.contains("bulk__tool_54_needle"),
            "{}",
            found.text
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Second-time-bug lint check: every `offer()` gate mode and `ToolSet` profile
    /// keeps `tool_search` reachable while connected MCP tools exist.
    #[test]
    fn every_offer_mode_and_toolset_exposes_tool_search_with_mcp() {
        use super::super::set::ToolSet;
        let dir = crate::harness::test_dir("registry-all-gates-mcp");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _mcp = crate::mcp::install_test_tools(&[(
            "notion",
            "search",
            "Search Notion pages and databases",
            true,
        )]);
        let gates = [
            ("chat", profile(PermMode::Auto, false, true), ToolSet::FULL),
            (
                "agent",
                profile(PermMode::Always, false, true),
                ToolSet::FULL,
            ),
            ("plan", profile(PermMode::Auto, true, true), ToolSet::FULL),
            ("ask", profile(PermMode::Auto, true, false), ToolSet::FULL),
            (
                "coding+mcp",
                profile(PermMode::Always, false, true),
                ToolSet::coding().with_mcp(),
            ),
            (
                "background+mcp",
                profile(PermMode::Auto, false, false),
                ToolSet::background().with_mcp(),
            ),
        ];
        for (idx, (label, gate, set)) in gates.iter().enumerate() {
            let sid = format!("conv-lint-mcp-{idx}");
            begin_turn(&sid);
            let offered = super::super::schemas_for_job(gate, set);
            let offered_names = names(&offered);
            assert!(
                offered_names.contains(&TOOL_SEARCH),
                "{label} missing {TOOL_SEARCH}"
            );
            assert!(
                offered_names.contains(&LOAD_TOOL_SCHEMA),
                "{label} missing {LOAD_TOOL_SCHEMA}"
            );
            assert!(
                offered_names.contains(&"connection_list"),
                "{label} missing connection_list"
            );
            assert!(
                offered_names.contains(&"connection_reload"),
                "{label} missing connection_reload"
            );
            assert!(
                offered_names.contains(&"connection_find"),
                "{label} missing connection_find"
            );
            let search = run_tool_search(&json!({"query": "notion"}));
            assert!(
                !search.failed && search.text.contains("notion__search"),
                "{label}: {}",
                search.text
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn readonly_session_loads_only_readonly_mcp_tools_for_named_connector() {
        let dir = crate::harness::test_dir("registry-intent-ro-mcp");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _mcp = crate::mcp::install_test_tools(&[
            ("notion", "search", "Search Notion pages", true),
            ("notion", "update_page", "Update a Notion page", false),
            ("jira", "get_issue", "Fetch a Jira issue", true),
        ]);
        let plan = profile(PermMode::Auto, true, true);
        let sid = "conv-intent-ro-mcp";
        begin_turn(sid);
        ensure_intent_tools(
            sid,
            "use the notion connection to get my card",
            None,
            plan.readonly_session,
        );
        let schemas = schemas_for_settings(&plan, ON);
        let offered = names(&schemas);
        assert!(offered.contains(&"notion__search"), "{offered:?}");
        assert!(!offered.contains(&"notion__update_page"), "{offered:?}");
        assert!(!offered.contains(&"jira__get_issue"), "{offered:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    const NOTION_TOOLS: [&str; 10] = [
        "notion-search",
        "notion-fetch",
        "notion-create-pages",
        "notion-update-page",
        "notion-query-data-sources",
        "notion-get-comments",
        "notion-create-comment",
        "notion-move-pages",
        "notion-duplicate-page",
        "notion-get-users",
    ];

    /// `notion` tools plus `bulk` filler up to `total` MCP tools.
    fn mcp_rows(total: usize) -> Vec<(&'static str, String)> {
        let mut rows: Vec<(&'static str, String)> = NOTION_TOOLS
            .iter()
            .take(total)
            .map(|t| ("notion", t.to_string()))
            .collect();
        for n in rows.len()..total {
            rows.push(("bulk", format!("t{n:02}")));
        }
        rows
    }

    /// The list one deferred-off turn sends, built the way `run_turn` builds it:
    /// intent preload, the full schema list, then the 40-tool ranker.
    fn offered_with_deferred_off(sid: &str, ask: &str) -> Vec<String> {
        let gate = chat(false, false);
        begin_turn(sid);
        ensure_intent_tools(sid, ask, None, gate.readonly_session);
        let raw = schemas_for_settings(&gate, OFF);
        let offered = if raw.len() > super::super::rank::TOOL_CAP {
            let connected = crate::mcp::connected_service_names();
            let intent = crate::route::read_intent(
                ask,
                &crate::route::IntentCtx {
                    connected_services: &connected,
                    board_connector: None,
                },
            );
            super::super::rank::rank_and_cap(
                raw,
                &super::super::rank::RankCtx {
                    intent_connector: intent.named_connector(),
                    ..Default::default()
                },
            )
            .kept
        } else {
            raw
        };
        names(&offered).into_iter().map(str::to_string).collect()
    }

    fn with_mcp_tools<T>(total: usize, run: impl FnOnce() -> T) -> T {
        let rows = mcp_rows(total);
        let leaked: Vec<(&str, &str, &str, bool)> = rows
            .iter()
            .map(|(server, tool)| (*server, tool.as_str(), "An MCP tool", true))
            .collect();
        let _mcp = crate::mcp::install_test_tools(&leaked);
        run()
    }

    #[test]
    fn deferred_off_named_connector_tools_survive_mcp_deferral() {
        let dir = crate::harness::test_dir("registry-0-1291-ac1");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let offered = with_mcp_tools(60, || {
            offered_with_deferred_off(
                "conv-0-1291-ac1",
                "use the notion connection to get my card",
            )
        });
        assert!(
            offered.len() <= 40,
            "{} offered: {offered:?}",
            offered.len()
        );
        for tool in NOTION_TOOLS {
            let name = format!("notion__{tool}");
            assert!(offered.contains(&name), "{name} missing: {offered:?}");
        }
        assert!(offered.iter().any(|n| n == "search_tool"), "{offered:?}");
        assert!(offered.iter().any(|n| n == "use_tool"), "{offered:?}");
        assert!(
            !offered.iter().any(|n| n.starts_with("bulk__")),
            "{offered:?}"
        );
        // Small-model examples name only tools this turn offers.
        let named: Vec<&str> = crate::slim_profile::SMALL_TOOL_EXAMPLES
            .split('`')
            .skip(1)
            .step_by(2)
            .collect();
        assert_eq!(
            named,
            ["notion__notion-search", "read_file", "search_replace"]
        );
        for name in named {
            assert!(
                offered.iter().any(|n| n == name),
                "{name} not offered: {offered:?}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deferred_off_unrelated_ask_offers_no_connector_tools() {
        let dir = crate::harness::test_dir("registry-0-1291-ac2");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let offered = with_mcp_tools(60, || {
            offered_with_deferred_off("conv-0-1291-ac2", "fix the typo in README")
        });
        assert!(
            offered.len() <= 40,
            "{} offered: {offered:?}",
            offered.len()
        );
        assert!(
            !offered.iter().any(|n| n.starts_with("notion__")),
            "{offered:?}"
        );
        assert!(offered.iter().any(|n| n == "read_file"), "{offered:?}");
        assert!(offered.iter().any(|n| n == "search_tool"), "{offered:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deferred_off_twenty_mcp_tools_yield_slots_to_the_preferred_chat_tools() {
        let dir = crate::harness::test_dir("registry-0-1291-ac3");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let offered = with_mcp_tools(20, || {
            offered_with_deferred_off("conv-0-1291-ac3", "fix the typo in README")
        });
        assert_eq!(offered.len(), 42, "{offered:?}");
        for name in ["diagnose", "connection_add", "connection_disable"] {
            assert!(offered.iter().any(|n| n == name), "{name}: {offered:?}");
        }
        let mcp: Vec<&String> = offered.iter().filter(|n| n.contains("__")).collect();
        // Eager `connection_find`, core `code_explore`, and the five memory,
        // Pulse, and follow-up tools take preferred slots, so twenty MCP
        // tools leave eight `__` names in the 42-tool payload.
        assert_eq!(mcp.len(), 8, "{offered:?}");
        assert_eq!(&offered[40..], ["search_tool", "use_tool"], "{offered:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chat_session_offers_the_shell_for_pc_tasks_including_git() {
        let dir = crate::harness::test_dir("registry-chat-pc-shell");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let chat_session = "conv-chat-pc-shell-test";
        crate::code_guard::set_chat_only(chat_session, true);
        let gate = Gate {
            mode: crate::gate::PermMode::Auto,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let chat_defs = offered_defs(&gate, true);
        let chat_names: Vec<&str> = chat_defs.iter().map(|d| d.name).collect();
        for pc in crate::tools::PC_TOOLS {
            assert!(
                chat_names.contains(pc),
                "chat must offer {pc}: {chat_names:?}"
            );
        }
        bind_session(chat_session);
        let shell = chat_defs
            .iter()
            .find(|d| d.name == "run_terminal_command")
            .map(|d| {
                (d.schema)()["description"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap();
        assert!(
            shell.starts_with("Run a command on the user's own PC: install or uninstall apps"),
            "{shell}"
        );
        assert!(
            shell.contains(
                "Git commands (clone, checkout, switch, fetch, commit, push, reset, worktree) and gh run here too."
            ),
            "{shell}"
        );
        assert!(!shell.contains("Code session"), "{shell}");

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "user@example.invalid"]);
        git(&["config", "user.name", "user"]);
        std::fs::write(dir.join("notes.txt"), "hello\n").expect("seed");

        let stop = || false;
        let ctx = crate::tools::ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session: Some(chat_session),
            live: None,
        };
        let committed = crate::tools::dispatch_for_job(
            &ctx,
            "run_terminal_command",
            r#"{"command":"git add notes.txt; git commit -q -m from-chat; git log -1 --format=%s"}"#,
            None,
        );
        assert!(!committed.failed, "{}", committed.text);
        assert!(
            !committed
                .text
                .contains(crate::tools::CHAT_CODE_TOOL_REFUSED),
            "{}",
            committed.text
        );
        assert!(committed.text.contains("from-chat"), "{}", committed.text);

        let ran = crate::tools::dispatch_for_job(
            &ctx,
            "run_terminal_command",
            r#"{"command":"echo pc-task-ran-4242"}"#,
            None,
        );
        assert!(!ran.failed, "{}", ran.text);
        assert!(ran.text.contains("pc-task-ran-4242"), "{}", ran.text);
        crate::code_guard::set_chat_only(chat_session, false);
    }

    #[test]
    fn chat_write_to_a_full_path_is_backed_up_and_undo_restores_it() {
        let dir = crate::harness::test_dir("registry-chat-undo");
        let _cfg = crate::perm::ConfigGuard::set(dir.join("cfg"));
        crate::file_checkpoint::clear_active_for_tests();
        let session = "conv-chat-undo-test";
        crate::code_guard::set_chat_only(session, true);
        let workspace = dir.join("GrokHub-Work");
        std::fs::create_dir_all(&workspace).unwrap();
        let home = dir.join("home").join("user");
        std::fs::create_dir_all(&home).unwrap();
        let home = home.canonicalize().unwrap();
        let todo = home.join("todo.txt");
        std::fs::write(&todo, "buy milk\n").unwrap();

        let stop = || false;
        let ctx = crate::tools::ToolCtx {
            workspace: &workspace,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session: Some(session),
            live: None,
        };
        let step = crate::file_checkpoint::begin_step(session).unwrap();
        let edited = crate::tools::dispatch_for_job(
            &ctx,
            "search_replace",
            &serde_json::json!({ "file_path": todo, "old_string": "milk", "new_string": "eggs" })
                .to_string(),
            None,
        );
        assert!(!edited.failed, "{}", edited.text);
        assert_eq!(std::fs::read_to_string(&todo).unwrap(), "buy eggs\n");

        let restored = crate::file_checkpoint::restore_step(session, step).unwrap();
        assert!(
            restored.contains(&format!("Restored step {step}")),
            "{restored}"
        );
        assert_eq!(std::fs::read_to_string(&todo).unwrap(), "buy milk\n");

        crate::code_guard::set_chat_only(session, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_only_session_runs_file_tools_on_full_paths_and_refuses_repo_tools() {
        let dir = crate::harness::test_dir("registry-chat-isolation");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let chat_session = "conv-chat-isolation-test";
        let code_session = "conv-code-isolation-test";
        crate::code_guard::set_chat_only(chat_session, true);
        crate::code_guard::set_chat_only(code_session, false);

        let gate = Gate {
            mode: crate::gate::PermMode::Auto,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let chat_defs = offered_defs(&gate, true);
        let chat_names: Vec<&str> = chat_defs.iter().map(|d| d.name).collect();
        bind_session(chat_session);
        for forbidden in crate::tools::CODE_ONLY_TOOLS {
            assert!(
                !chat_names.contains(forbidden),
                "chat session must not expose coding tool {forbidden}: {chat_names:?}"
            );
            let loaded = run_load_tool_schema(&serde_json::json!({ "name": forbidden }));
            assert!(
                loaded.failed,
                "load_tool_schema should refuse {forbidden} in chat"
            );
            assert_eq!(
                loaded.text,
                crate::tools::set::chat_code_tool_refusal(forbidden)
            );
        }

        // Direct dispatch refusal in chat_only session for repo tools.
        let stop = || false;
        let ctx = crate::tools::ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session: Some(chat_session),
            live: None,
        };
        for forbidden in ["repo_map", "code_explore", "lsp", "merge_work"] {
            let out = crate::tools::dispatch_for_job(&ctx, forbidden, "{}", None);
            assert!(out.failed, "dispatch must refuse {forbidden} in chat");
            assert_eq!(
                out.text,
                crate::tools::set::chat_code_tool_refusal(forbidden)
            );
            assert!(!out.text.contains("Code tab"), "{}", out.text);
            assert!(
                out.text
                    .contains("Chat can read, search and edit files itself"),
                "{}",
                out.text
            );
        }
        // board_cards stays allowed on dispatch in Chat so local cards or the
        // plain no-board explanation work even with no saved board and Notion
        // disconnected.
        {
            struct Disconnected;
            impl crate::board_notion::NotionCall for Disconnected {
                fn call(&self, _tool: &str, _args: &Value) -> Result<Value, String> {
                    Err("Notion connector is not connected".into())
                }
            }
            let _board = crate::tools::board_cards::BoardForTests::set(None);
            let _notion =
                crate::tools::board_cards::NotionForTests::set(std::sync::Arc::new(Disconnected));
            let out = crate::tools::dispatch_for_job(&ctx, "board_cards", "{}", None);
            assert!(
                !out.text.contains(crate::tools::CHAT_CODE_TOOL_REFUSED),
                "board_cards must not be refused as Code-only in chat: {}",
                out.text
            );
            assert!(
                out.text.contains("No board is linked to this project"),
                "expected plain no-board explanation, got: {}",
                out.text
            );
        }
        // Chat offers the file tools and runs them on the user's own files
        // by full path, outside the workspace.
        for offered in [
            "read_file",
            "list_dir",
            "grep",
            "glob",
            "write",
            "search_replace",
        ] {
            assert!(
                chat_names.contains(&offered),
                "chat session should expose {offered}: {chat_names:?}"
            );
        }
        let home = crate::harness::test_dir("registry-chat-home")
            .canonicalize()
            .unwrap();
        let notes = home.join("notes.txt");
        let wrote = crate::tools::dispatch_for_job(
            &ctx,
            "write",
            &serde_json::json!({ "path": notes, "content": "chat wrote this\n" }).to_string(),
            None,
        );
        assert!(!wrote.failed, "{}", wrote.text);
        assert_eq!(
            std::fs::read_to_string(&notes).unwrap(),
            "chat wrote this\n"
        );
        let read = crate::tools::dispatch_for_job(
            &ctx,
            "read_file",
            &serde_json::json!({ "target_file": notes }).to_string(),
            None,
        );
        assert!(read.text.contains("chat wrote this"), "{}", read.text);
        for (tool, pattern) in [("list_dir", ""), ("grep", "wrote"), ("glob", "*.txt")] {
            let args = serde_json::json!({ "path": home, "pattern": pattern });
            let out = crate::tools::execute(&dir, chat_session, tool, &args.to_string());
            assert!(!out.failed, "{tool}: {}", out.text);
            assert!(out.text.contains("notes.txt"), "{tool}: {}", out.text);
        }
        let up = crate::tools::dispatch_for_job(
            &ctx,
            "read_file",
            &serde_json::json!({ "target_file": "../outside.txt" }).to_string(),
            None,
        );
        assert!(up.failed, "{}", up.text);
        // A Code session's file tools reach full paths too.
        let code_ctx = crate::tools::ToolCtx {
            session: Some(code_session),
            ..ctx
        };
        let code_read = crate::tools::dispatch_for_job(
            &code_ctx,
            "read_file",
            &serde_json::json!({ "target_file": notes }).to_string(),
            None,
        );
        assert!(
            code_read.text.contains("chat wrote this"),
            "{}",
            code_read.text
        );
        let _ = std::fs::remove_dir_all(&home);
        let listed = crate::tools::execute(&dir, code_session, "list_dir", r#"{"path":"."}"#);
        assert!(!listed.failed, "{}", listed.text);

        // Code session still receives coding tools.
        bind_session(code_session);
        let code_defs = offered_defs(&gate, false);
        let code_names: Vec<&str> = code_defs.iter().map(|d| d.name).collect();
        for expected in [
            "read_file",
            "run_terminal_command",
            "search_replace",
            "grep",
        ] {
            assert!(
                code_names.contains(&expected),
                "code session should expose {expected}: {code_names:?}"
            );
        }
        let code_shell = code_defs
            .iter()
            .find(|d| d.name == "run_terminal_command")
            .map(|d| {
                (d.schema)()["description"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap();
        assert!(
            code_shell.starts_with("Run a shell command in the workspace."),
            "{code_shell}"
        );

        crate::code_guard::set_chat_only(chat_session, false);
        crate::code_guard::set_chat_only(code_session, false);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Slice 3.7: every Chat surface (agent Chat, voice, desktop companion,
    /// remote, Hangout, routines) shares this gate — file tools offered,
    /// Code-only tools refused — with the literal names locked above.
    #[test]
    fn every_chat_surface_shares_the_file_tool_gate_and_keeps_code_only_tools_out() {
        let gate = Gate {
            mode: crate::gate::PermMode::Auto,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let chat_names: Vec<&str> = offered_defs(&gate, true).iter().map(|d| d.name).collect();
        let code_names: Vec<&str> = offered_defs(&gate, false).iter().map(|d| d.name).collect();

        for name in [
            "read_file",
            "list_dir",
            "grep",
            "glob",
            "write",
            "search_replace",
        ] {
            assert!(
                chat_names.contains(&name),
                "Chat surface gate missing file tool {name}: {chat_names:?}"
            );
            assert!(
                code_names.contains(&name),
                "Code session missing file tool {name}: {code_names:?}"
            );
            assert!(
                crate::tools::CHAT_FILE_TOOLS.contains(&name),
                "{name} must stay in CHAT_FILE_TOOLS"
            );
        }
        // Offered Code-only defs (merge_work / ptc are refusal aliases for
        // merge_subagent_work / run_tool_script and are not ToolDef names).
        for name in [
            "merge_subagent_work",
            "board_cards",
            "repo_map",
            "code_explore",
            "lsp",
            "run_tool_script",
        ] {
            assert!(
                !chat_names.contains(&name),
                "Chat surface must not offer Code-only tool {name}: {chat_names:?}"
            );
            assert!(
                code_names.contains(&name),
                "Code session missing Code-only tool {name}: {code_names:?}"
            );
        }
        for name in [
            "merge_work",
            "merge_subagent_work",
            "board_cards",
            "repo_map",
            "code_explore",
            "lsp",
            "ptc",
            "run_tool_script",
        ] {
            assert!(
                !chat_names.contains(&name),
                "Chat surface must not offer Code-only name {name}: {chat_names:?}"
            );
            assert!(
                crate::tools::is_code_only_tool(name),
                "{name} must stay Code-only"
            );
        }
    }

    #[test]
    fn parked_tool_is_searchable_and_loadable_via_tool_search() {
        let session = "test-loop-012-parked-tool";
        crate::tools::begin_deferred_turn(session);
        note_parked_tools(
            session,
            vec![(
                "diagnose".to_string(),
                "diagnose — Run workspace diagnostics [parked]".to_string(),
            )],
        );

        let search = run_tool_search(&serde_json::json!({ "query": "diagnose" }));
        assert!(
            !search.failed && search.text.contains("diagnose") && search.text.contains("[parked]"),
            "tool_search must surface parked tools: {:?}",
            search
        );

        let loaded = run_load_tool_schema(&serde_json::json!({ "name": "diagnose" }));
        assert!(
            !loaded.failed && loaded.text.contains("\"diagnose\""),
            "load_tool_schema must load a parked native tool: {:?}",
            loaded
        );
        assert!(
            recent_tools(session).iter().any(|name| name == "diagnose"),
            "loading a parked tool must promote it into recent_tools"
        );

        note_parked_tools(session, Vec::new());
    }
}
