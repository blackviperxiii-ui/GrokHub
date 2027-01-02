//! Native tool definitions for the registry: name, short index line, and schema builder.

use serde_json::Value;

use crate::gate::Gate;

use super::{
    apply_patch, blender, cad, code_explore, connections, control, desktop, file_ops, glob, grep,
    home_assistant, list_dir, local_ai, lsp, media, models_check, mods, multi_edit, preference,
    print3d, project_folder, ptc, read_file, repo_map, run_routine, save_routine, search_replace,
    session_search, shell, show_panel, web_fetch, web_search, write,
};

/// One row in the native catalog. When deferred loading is on, `defer` tools ship as
/// one index line each until `load_tool_schema` loads the full JSON schema into the
/// volatile tail; the rest are sent eagerly. The three lists below only fix the
/// legacy (deferred off) order, which must stay byte-identical.
#[derive(Clone, Copy)]
pub struct ToolDef {
    pub name: &'static str,
    pub blurb: &'static str,
    pub defer: bool,
    pub schema: fn() -> Value,
    pub visible: fn(&Gate) -> bool,
}

fn always(_: &Gate) -> bool {
    true
}

/// False for `lsp` in a project chat with no language server for the
/// project's code. It stays out of the up-front list and can still be loaded.
pub(super) fn leads_here(session: &str, name: &str) -> bool {
    name != lsp::NAME || lsp::offered(session)
}

/// [`leads_here`] for the chat bound to this thread.
pub(super) fn leads_bound(name: &str) -> bool {
    name != lsp::NAME
        || super::registry::current_session().is_none_or(|session| lsp::offered(&session))
}

fn not_readonly(gate: &Gate) -> bool {
    !gate.readonly_session
}

fn desktop_on(gate: &Gate) -> bool {
    gate.desktop
}

/// The look-only screenshot: any attended chat that may act, desktop control
/// on or off. An unattended run has nobody to say yes to it.
fn look_on(gate: &Gate) -> bool {
    !gate.readonly_session && gate.attended
}

/// Mod tools only where the app hosts them, so other hosts' lists stay as they were.
fn mods_on(_gate: &Gate) -> bool {
    mods::available()
}

fn mods_action_on(gate: &Gate) -> bool {
    not_readonly(gate) && mods::available()
}

fn home_assistant_on(_gate: &Gate) -> bool {
    home_assistant::available()
}

fn home_assistant_action_on(gate: &Gate) -> bool {
    not_readonly(gate) && home_assistant::available()
}

/// Only once the person saved a printer, so other lists stay as they were.
fn print3d_on(_gate: &Gate) -> bool {
    print3d::known()
}

/// A person has to be here to see the machine (`crate::gate::is_physical`).
fn print3d_action_on(gate: &Gate) -> bool {
    look_on(gate) && print3d::known()
}

/// Only with Blender on this computer, so other lists stay as they were.
fn blender_on(gate: &Gate) -> bool {
    not_readonly(gate) && blender::installed()
}

fn blender_here(gate: &Gate) -> bool {
    look_on(gate) && blender::installed()
}

/// Only with a ComfyUI server that has the 3D nodes.
fn gen3d_on(gate: &Gate) -> bool {
    not_readonly(gate) && cad::gen3d_available()
}

/// Only once the person has a routine the chat may start, so other lists stay
/// as they were.
fn routines_on(gate: &Gate) -> bool {
    not_readonly(gate) && run_routine::visible(&crate::perm::config_dir())
}

/// Saving needs someone to say yes on the card.
fn save_routine_on(gate: &Gate) -> bool {
    not_readonly(gate) && gate.attended
}

/// A new case ends the turn on a question, so only where someone can answer.
fn someone_to_ask(gate: &Gate) -> bool {
    gate.attended
}

fn generative_ui_on(_gate: &Gate) -> bool {
    show_panel::enabled(&crate::perm::config_dir())
}

fn media_schema(i: usize) -> Value {
    media::schemas()[i].clone()
}

fn desktop_schema(i: usize) -> Value {
    desktop::schemas()[i].clone()
}

/// Read-only tools, sent first. All eager except `scheduler_list`.
pub fn read_defs() -> &'static [ToolDef] {
    static DEFS: [ToolDef; 37] = [
        ToolDef {
            name: "read_file",
            blurb: "Read a workspace file",
            defer: false,
            schema: read_file::schema,
            visible: always,
        },
        ToolDef {
            name: "list_dir",
            blurb: "List a workspace directory",
            defer: false,
            schema: list_dir::schema,
            visible: always,
        },
        ToolDef {
            name: "grep",
            blurb: "Search file contents in the workspace",
            defer: false,
            schema: grep::schema,
            visible: always,
        },
        ToolDef {
            name: "glob",
            blurb: "Find paths by glob in the workspace",
            defer: false,
            schema: glob::schema,
            visible: always,
        },
        ToolDef {
            name: "get_command_or_subagent_output",
            blurb: "Read background command or subagent output",
            defer: false,
            schema: control::output_schema,
            visible: always,
        },
        ToolDef {
            name: preference::NAME,
            blurb: "Check how the user wants a kind of task handled",
            defer: true,
            schema: preference::schema,
            visible: someone_to_ask,
        },
        ToolDef {
            name: repo_map::NAME,
            blurb: "Symbol map (not Kotlin/Swift/Dart/Zig)",
            defer: true,
            schema: repo_map::schema,
            visible: always,
        },
        ToolDef {
            name: code_explore::NAME,
            blurb: "Code graph: defs/callers/outline (not Kotlin/Swift/Dart/Zig)",
            defer: true,
            schema: code_explore::schema,
            visible: always,
        },
        ToolDef {
            name: lsp::NAME,
            blurb: "Diagnostics, definition, references and hover from a language server",
            defer: true,
            schema: lsp::schema,
            visible: always,
        },
        ToolDef {
            name: session_search::NAME,
            blurb: "Search earlier chats for something said",
            defer: true,
            schema: session_search::schema,
            visible: always,
        },
        ToolDef {
            name: "scheduler_list",
            blurb: "List scheduled automations",
            defer: true,
            schema: control::scheduler_list_schema,
            visible: always,
        },
        ToolDef {
            name: "skill",
            blurb: "Load an app skill by name",
            defer: false,
            schema: || crate::skills::schema(),
            visible: always,
        },
        ToolDef {
            name: "diagnose",
            blurb: "Run a read-only system diagnose probe",
            defer: false,
            schema: || crate::repair::schema(),
            visible: always,
        },
        ToolDef {
            name: crate::repair::RESTORE_TOOL,
            blurb: "Take a restore point before a repair",
            defer: true,
            schema: crate::repair::restore_point_schema,
            visible: always,
        },
        ToolDef {
            name: crate::repair::REPAIR_TOOL,
            blurb: "Run one repair step",
            defer: true,
            schema: crate::repair::repair_step_schema,
            visible: always,
        },
        ToolDef {
            name: crate::repair::APPLY_TOOL,
            blurb: "Apply a diagnose fix plan by plan_id",
            defer: true,
            schema: crate::repair::repair_apply_schema,
            visible: always,
        },
        ToolDef {
            name: crate::repair::UNDO_TOOL,
            blurb: "Undo a repair apply run by run_id",
            defer: true,
            schema: crate::repair::repair_undo_schema,
            visible: always,
        },
        ToolDef {
            name: local_ai::STATUS,
            blurb: "Diagnose the local model",
            defer: true,
            schema: local_ai::status_schema,
            visible: always,
        },
        ToolDef {
            name: models_check::NAME,
            blurb: "Test the online model keys live",
            defer: true,
            schema: models_check::schema,
            visible: always,
        },
        ToolDef {
            name: mods::SEARCH,
            blurb: "Search a game's sanctioned mod sources",
            defer: true,
            schema: mods::search_schema,
            visible: mods_on,
        },
        ToolDef {
            name: mods::DETAIL,
            blurb: "Read one mod's description, files and requirements",
            defer: true,
            schema: mods::detail_schema,
            visible: mods_on,
        },
        ToolDef {
            name: mods::INSTALLED,
            blurb: "List the mods installed for a game",
            defer: true,
            schema: mods::installed_schema,
            visible: mods_on,
        },
        ToolDef {
            name: home_assistant::LIST_ENTITIES,
            blurb: "List Home Assistant entities on this network",
            defer: true,
            schema: home_assistant::list_entities_schema,
            visible: home_assistant_on,
        },
        ToolDef {
            name: home_assistant::LIST_DEVICES,
            blurb: "List smart-home devices by room or kind",
            defer: true,
            schema: home_assistant::list_devices_schema,
            visible: home_assistant_on,
        },
        ToolDef {
            name: home_assistant::GET_STATE,
            blurb: "Read one Home Assistant entity's state",
            defer: true,
            schema: home_assistant::get_state_schema,
            visible: home_assistant_on,
        },
        ToolDef {
            name: home_assistant::LIST_SERVICES,
            blurb: "List Home Assistant services for local devices",
            defer: true,
            schema: home_assistant::list_services_schema,
            visible: home_assistant_on,
        },
        ToolDef {
            name: print3d::PRINTERS,
            blurb: "Find and list 3D printers",
            defer: true,
            schema: print3d::printers_schema,
            visible: always,
        },
        ToolDef {
            name: print3d::STATUS,
            blurb: "Read a printer's status and filament slots",
            defer: true,
            schema: print3d::status_schema,
            visible: print3d_on,
        },
        ToolDef {
            name: print3d::PREFLIGHT,
            blurb: "Check a 3D print can start",
            defer: true,
            schema: print3d::preflight_schema,
            visible: print3d_on,
        },
        ToolDef {
            name: print3d::ledger::READ,
            blurb: "Read filament and resin stock",
            defer: true,
            schema: print3d::ledger::read_schema,
            visible: always,
        },
        ToolDef {
            name: print3d::ledger::HISTORY,
            blurb: "Read a printer's past prints and failures",
            defer: true,
            schema: print3d::ledger::history_schema,
            visible: print3d_on,
        },
        ToolDef {
            name: print3d::prepare::MODELS,
            blurb: "List Print Lab models and split parts",
            defer: true,
            schema: print3d::prepare::models_schema,
            visible: always,
        },
        ToolDef {
            name: print3d::prepare::INSPECT,
            blurb: "Check a model's mesh and size",
            defer: true,
            schema: print3d::prepare::inspect_schema,
            visible: always,
        },
        ToolDef {
            name: print3d::prepare::PROFILES,
            blurb: "List slicer presets",
            defer: true,
            schema: print3d::prepare::profiles_schema,
            visible: always,
        },
        ToolDef {
            name: blender::INSPECT,
            blurb: "Read a 3D model with Blender",
            defer: true,
            schema: blender::inspect_schema,
            visible: always,
        },
        ToolDef {
            name: cad::STATUS,
            blurb: "Check local CAD readiness",
            defer: true,
            schema: cad::status_schema,
            visible: always,
        },
        ToolDef {
            name: ptc::NAME,
            blurb: "Run a multi-tool Python script",
            defer: true,
            schema: ptc::schema,
            visible: always,
        },
    ];
    &DEFS
}

/// Mutating and gated tools. Edit and shell stay eager (the general coding set);
/// scheduler, media, desktop, connection and the rest are deferred.
pub fn action_defs() -> &'static [ToolDef] {
    static DEFS: [ToolDef; 57] = [
        ToolDef {
            name: "send_subagent_message",
            blurb: "Send a message to a spawned subagent",
            defer: true,
            schema: || crate::subagent::send_schema(),
            visible: not_readonly,
        },
        ToolDef {
            name: project_folder::NAME,
            blurb: "Attach or create this chat's project folder",
            defer: true,
            schema: project_folder::schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "write",
            blurb: "Create or overwrite a workspace file",
            defer: false,
            schema: write::schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "search_replace",
            blurb: "Replace text in a workspace file",
            defer: false,
            schema: search_replace::schema,
            visible: not_readonly,
        },
        ToolDef {
            name: file_ops::MULTI_EDIT,
            blurb: "Several replacements in one file",
            defer: true,
            schema: multi_edit::schema,
            visible: not_readonly,
        },
        ToolDef {
            name: file_ops::APPLY_PATCH,
            blurb: "Apply a patch across files",
            defer: true,
            schema: apply_patch::schema,
            visible: not_readonly,
        },
        ToolDef {
            name: file_ops::DELETE_FILE,
            blurb: "Delete one file",
            defer: true,
            schema: file_ops::delete_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: file_ops::RENAME_PATH,
            blurb: "Rename or move one file",
            defer: true,
            schema: file_ops::rename_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "run_terminal_command",
            blurb: "Run a shell command in the workspace",
            defer: false,
            schema: shell::schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "web_fetch",
            blurb: "Fetch a public URL",
            defer: true,
            schema: web_fetch::schema,
            visible: always,
        },
        ToolDef {
            // Eager so OpenRouter / local always see the schema (research playbook
            // names web_search; deferred would need load_tool_schema first).
            name: "web_search",
            blurb: "Search the public web (free by default)",
            defer: false,
            schema: web_search::schema,
            visible: always,
        },
        ToolDef {
            name: "image_generate",
            blurb: "Generate an image with Imagine",
            defer: true,
            schema: || media_schema(0),
            visible: not_readonly,
        },
        ToolDef {
            name: "image_edit",
            blurb: "Edit an image with Imagine",
            defer: true,
            schema: || media_schema(1),
            visible: not_readonly,
        },
        ToolDef {
            name: "video_generate",
            blurb: "Generate a short video with Imagine",
            defer: true,
            schema: || media_schema(2),
            visible: not_readonly,
        },
        ToolDef {
            name: "video_edit",
            blurb: "Edit a video with Imagine",
            defer: true,
            schema: || media_schema(3),
            visible: not_readonly,
        },
        ToolDef {
            name: "video_extend",
            blurb: "Extend a video with Imagine",
            defer: true,
            schema: || media_schema(4),
            visible: not_readonly,
        },
        ToolDef {
            name: "kill_command_or_subagent",
            blurb: "Stop a background command or subagent",
            defer: true,
            schema: control::kill_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: control::MERGE_WORK,
            blurb: "Ask to merge a worktree helper's work",
            defer: true,
            schema: control::merge_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "monitor",
            blurb: "Watch a background command",
            defer: true,
            schema: control::monitor_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "scheduler_create",
            blurb: "Create a scheduled automation",
            defer: true,
            schema: control::scheduler_create_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: run_routine::NAME,
            blurb: "Run one of the user's saved routines",
            defer: true,
            schema: run_routine::schema,
            visible: routines_on,
        },
        ToolDef {
            name: save_routine::NAME,
            blurb: "Save the last turn as a routine",
            defer: true,
            schema: save_routine::schema,
            visible: save_routine_on,
        },
        ToolDef {
            name: "scheduler_delete",
            blurb: "Delete a scheduled automation",
            defer: true,
            schema: control::scheduler_delete_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: "connection_delete",
            blurb: "Remove an MCP connection entry",
            defer: true,
            schema: connections::delete_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: local_ai::SELFTEST,
            blurb: "Ask the on-device model one question, offline",
            defer: true,
            schema: local_ai::selftest_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: mods::PREPARE,
            blurb: "Put an Install card for a mod on the Mods page",
            defer: true,
            schema: mods::prepare_schema,
            visible: mods_action_on,
        },
        ToolDef {
            name: home_assistant::CALL_SERVICE,
            blurb: "Call a Home Assistant service to control a device",
            defer: true,
            schema: home_assistant::call_service_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::SET_POWER,
            blurb: "Turn a smart-home device on or off",
            defer: true,
            schema: home_assistant::set_power_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::SET_LEVEL,
            blurb: "Set brightness or cover position 0–100",
            defer: true,
            schema: home_assistant::set_level_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::SET_COLOR,
            blurb: "Set a light's color or color temperature",
            defer: true,
            schema: home_assistant::set_color_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::SET_TEMPERATURE,
            blurb: "Set a thermostat target temperature",
            defer: true,
            schema: home_assistant::set_temperature_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::UNLOCK,
            blurb: "Unlock a lock",
            defer: true,
            schema: home_assistant::unlock_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::LOCK,
            blurb: "Lock a lock",
            defer: true,
            schema: home_assistant::lock_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::OPEN_COVER,
            blurb: "Open a cover",
            defer: true,
            schema: home_assistant::open_cover_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::CLOSE_COVER,
            blurb: "Close a cover",
            defer: true,
            schema: home_assistant::close_cover_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::ARM,
            blurb: "Arm a security system",
            defer: true,
            schema: home_assistant::arm_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::DISARM,
            blurb: "Disarm a security system",
            defer: true,
            schema: home_assistant::disarm_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: home_assistant::RUN_SCENE,
            blurb: "Run a smart-home scene",
            defer: true,
            schema: home_assistant::run_scene_schema,
            visible: home_assistant_action_on,
        },
        ToolDef {
            name: print3d::ADD,
            blurb: "Save a 3D printer",
            defer: true,
            schema: print3d::add_schema,
            visible: look_on,
        },
        ToolDef {
            name: print3d::UPLOAD,
            blurb: "Send a sliced file to a printer",
            defer: true,
            schema: print3d::upload_schema,
            visible: print3d_action_on,
        },
        ToolDef {
            name: print3d::START,
            blurb: "Start a checked 3D print",
            defer: true,
            schema: print3d::start_schema,
            visible: print3d_action_on,
        },
        ToolDef {
            name: print3d::CONTROL,
            blurb: "Pause, stop, heat or move a printer",
            defer: true,
            schema: print3d::control_schema,
            visible: print3d_action_on,
        },
        ToolDef {
            name: blender::RUN_SCRIPT,
            blurb: "Run a Python script in Blender",
            defer: true,
            schema: blender::run_script_schema,
            visible: blender_on,
        },
        ToolDef {
            name: blender::PREVIEW,
            blurb: "Render four views of a 3D model",
            defer: true,
            schema: blender::preview_schema,
            visible: blender_on,
        },
        ToolDef {
            name: blender::INSTALL_BRIDGE,
            blurb: "Add Nyx's bridge to the person's Blender",
            defer: true,
            schema: blender::install_bridge_schema,
            visible: blender_here,
        },
        ToolDef {
            name: print3d::ledger::WRITE,
            blurb: "Edit filament stock or clone a slice",
            defer: true,
            schema: print3d::ledger::write_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: print3d::prepare::REPAIR,
            blurb: "Repair a Print Lab model copy",
            defer: true,
            schema: print3d::prepare::repair_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: print3d::prepare::SLICE,
            blurb: "Slice a Print Lab model",
            defer: true,
            schema: print3d::prepare::slice_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: print3d::tune::TUNE,
            blurb: "Tune live slicer settings",
            defer: true,
            schema: print3d::tune::tune_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: cad::COMPILE,
            blurb: "Compile parametric CAD to a 3MF",
            defer: true,
            schema: cad::compile_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: cad::GEN3D,
            blurb: "Generate a local 3D mesh via ComfyUI",
            defer: true,
            schema: cad::gen3d_schema,
            visible: gen3d_on,
        },
        ToolDef {
            name: cad::REPAIR_EXPORT,
            blurb: "Repair a mesh to a watertight 3MF",
            defer: true,
            schema: cad::repair_export_schema,
            visible: not_readonly,
        },
        ToolDef {
            name: show_panel::SHOW_PANEL,
            blurb: "Emit a validated generative UI panel spec",
            defer: true,
            schema: show_panel::schema,
            visible: generative_ui_on,
        },
        ToolDef {
            name: super::LOOK_AT_SCREEN,
            blurb: "Look at the screen (no desktop control needed)",
            defer: false,
            schema: desktop::look_schema,
            visible: look_on,
        },
        ToolDef {
            name: "screenshot",
            blurb: "Capture the desktop screen",
            defer: true,
            schema: || desktop_schema(0),
            visible: desktop_on,
        },
        ToolDef {
            name: "click",
            blurb: "Click on the desktop",
            defer: true,
            schema: || desktop_schema(2),
            visible: desktop_on,
        },
        ToolDef {
            name: "move",
            blurb: "Move the desktop pointer",
            defer: true,
            schema: || desktop_schema(4),
            visible: desktop_on,
        },
    ];
    &DEFS
}

/// Remaining desktop tools (deferred as a group when desktop is on).
pub fn desktop_tail_defs() -> &'static [ToolDef] {
    static DEFS: [ToolDef; 6] = [
        ToolDef {
            name: "drag",
            blurb: "Drag on the desktop",
            defer: true,
            schema: || desktop_schema(5),
            visible: desktop_on,
        },
        ToolDef {
            name: "scroll",
            blurb: "Scroll on the desktop",
            defer: true,
            schema: || desktop_schema(6),
            visible: desktop_on,
        },
        ToolDef {
            name: "type",
            blurb: "Type text on the desktop",
            defer: true,
            schema: || desktop_schema(7),
            visible: desktop_on,
        },
        ToolDef {
            name: "key",
            blurb: "Press a key on the desktop",
            defer: true,
            schema: || desktop_schema(8),
            visible: desktop_on,
        },
        ToolDef {
            name: "screen_controls",
            blurb: "List desktop controls by ref",
            defer: true,
            schema: || desktop_schema(1),
            visible: desktop_on,
        },
        ToolDef {
            name: "set_control_text",
            blurb: "Type into a desktop control ref",
            defer: true,
            schema: || desktop_schema(3),
            visible: desktop_on,
        },
    ];
    &DEFS
}

/// Every native row in legacy order.
fn board_cards_def() -> &'static ToolDef {
    static DEF: ToolDef = ToolDef {
        name: super::board_cards::NAME,
        blurb: "Read cards from the configured Command Centre board",
        defer: false,
        schema: super::board_cards::schema,
        visible: always,
    };
    &DEF
}

/// Memory, Pulse, and follow-up tools are always sent with their full schemas.
pub fn workhorse_defs() -> &'static [ToolDef] {
    static DEFS: [ToolDef; 5] = [
        ToolDef {
            name: "remember",
            blurb: "Remember a fact or temporary event",
            defer: false,
            schema: || crate::temporal_memory::native_schema("remember"),
            visible: not_readonly,
        },
        ToolDef {
            name: "forget",
            blurb: "Forget a saved memory and its derived claims",
            defer: false,
            schema: || crate::temporal_memory::native_schema("forget"),
            visible: not_readonly,
        },
        ToolDef {
            name: "recall_memory",
            blurb: "Read saved memories",
            defer: false,
            schema: || crate::temporal_memory::native_schema("recall_memory"),
            visible: always,
        },
        ToolDef {
            name: "pulse_read",
            blurb: "Read Pulse items",
            defer: false,
            schema: || crate::temporal_memory::native_schema("pulse_read"),
            visible: always,
        },
        ToolDef {
            name: "follow_up",
            blurb: "Set or list local reminders and follow-ups",
            defer: false,
            schema: || crate::temporal_memory::native_schema("follow_up"),
            visible: not_readonly,
        },
    ];
    &DEFS
}

pub fn all_defs() -> impl Iterator<Item = &'static ToolDef> {
    read_defs()
        .iter()
        .chain(action_defs())
        .chain(desktop_tail_defs())
        .chain(std::iter::once(board_cards_def()))
        .chain(workhorse_defs())
}

/// Navigation tools offered up front to a Chat with a project attached.
pub(crate) fn offers_project_navigation(session: &str, name: &str) -> bool {
    matches!(name, "repo_map" | "code_explore" | "lsp")
        && crate::code_guard::is_project_chat(session)
        && !crate::code_guard::is_chat_only(session)
        && leads_here(session, name)
}

pub fn find_def(name: &str) -> Option<ToolDef> {
    all_defs().find(|d| d.name == name).copied()
}
