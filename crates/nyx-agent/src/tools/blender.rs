//! Blender tools: look at a model or the open scene, run a script, render
//! four views, and add the live bridge to Blender.
//!
//! Looking only reads. A script is arbitrary Python, so the gate reads it the
//! way it reads `run_tool_script` ([`is_script`]). What works in the Blender a
//! person has open runs only from the chat they are in ([`here`]); the rest
//! runs in a Blender of its own with no window. The work itself is in
//! [`nyx_core::blender`].

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use nyx_core::blender::detect::{find_in, Places};
use nyx_core::blender::headless::{self, ScriptRun, MODEL_KINDS, PYTHON_ERROR_EXIT};
use nyx_core::blender::preview::{self, Renderer, DEFAULT_SIZE, MAX_SIZE, MIN_SIZE};
use nyx_core::blender::{bridge, Blender, CyclesDevice, Failure, Support};
use nyx_core::proc_util::Captured;
use serde_json::{json, Value};

use super::{reach, str_field, u32_field, ToolCtx, ToolErrorKind, ToolOutput};
use crate::web_origin;

pub const INSPECT: &str = "blender_inspect_scene";
pub const RUN_SCRIPT: &str = "blender_run_script";
pub const PREVIEW: &str = "blender_render_preview";
pub const INSTALL_BRIDGE: &str = "blender_install_bridge";

const MAX_SCRIPT_BYTES: usize = 256 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const LOOK_WAIT: Duration = Duration::from_secs(30);
const RENDER_WAIT: Duration = Duration::from_secs(600);

/// Whether this tool runs Python the model wrote, which can do anything a
/// command can.
pub fn is_script(name: &str) -> bool {
    name == RUN_SCRIPT || name == super::ptc::NAME
}

/// Everything a script call says: the script, its arguments and its file.
pub(crate) fn script_text(arguments: &str) -> Option<String> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    let mut text = args.get("script")?.as_str()?.to_string();
    for part in words(&args).into_iter().chain([str_field(&args, "file")]) {
        text.push('\n');
        text.push_str(&part);
    }
    Some(text)
}

fn words(args: &Value) -> Vec<String> {
    let list = args.get("args").and_then(Value::as_array);
    let word = |word: &Value| word.as_str().map(str::to_string);
    list.into_iter().flatten().filter_map(word).collect()
}

/// Tests see only a Blender their own config folder names, so they don't
/// change with what the computer has.
fn places() -> Places {
    let config_dir = crate::perm::app_config_dir();
    if cfg!(test) {
        Places {
            config_dir,
            ..Places::default()
        }
    } else {
        Places::here(&config_dir)
    }
}

/// Whether there is a Blender to offer the other tools for. Runs nothing.
pub fn installed() -> bool {
    !places().programs().is_empty()
}

fn blender() -> Result<Blender, String> {
    find_in(&places()).ok_or_else(|| {
        let config = places().config_dir;
        format!(
            "No Blender was found. It needs Blender 4.2 or newer, from blender.org or Steam. The \
             person can name one in an unusual folder in {}: program = '<full path of the program>'.",
            config
                .join(nyx_core::blender::detect::CONFIG_FILE)
                .display()
        )
    })
}

fn settings_dirs(blender: Option<&Blender>) -> Vec<PathBuf> {
    if cfg!(test) {
        return vec![places().config_dir];
    }
    bridge::settings_dirs(blender)
}

/// The Blender the person has open, for a call from the chat they are in.
fn live(ctx: &ToolCtx<'_>) -> Result<bridge::Live, String> {
    here(ctx)?;
    bridge::live(&settings_dirs(find_in(&places()).as_ref())).ok_or_else(|| {
        format!(
            "No open Blender answers. The person starts the bridge in Blender: press N in the 3D \
             view, open the Nyx Agent tab, press Start bridge. If the tab isn't there, \
             {INSTALL_BRIDGE} adds it."
        )
    })
}

/// Why this call may not use the person's own Blender, if it may not. A
/// helper, a run with nobody here and a paired browser's run may not see it
/// either, like the rest of the desktop.
fn here(ctx: &ToolCtx<'_>) -> Result<(), String> {
    let person = crate::mcp::attended()
        && ctx.session.is_some()
        && ctx.owner.is_none()
        && web_origin::desktop_allowed(web_origin::of(ctx.session));
    if person {
        return Ok(());
    }
    Err(
        "This uses the person's own Blender, so it runs only in a chat with them at this \
         computer. Nothing was asked of it. A call without `live` uses a separate Blender."
            .into(),
    )
}

fn is_live(args: &Value) -> bool {
    args.get("live").and_then(Value::as_bool).unwrap_or(false)
}

/// A model file the call names.
fn model(ctx: &ToolCtx<'_>, args: &Value) -> Result<PathBuf, ToolOutput> {
    let raw = str_field(args, "file");
    let path = reach(ctx.workspace, &raw).map_err(ToolOutput::err)?;
    if !headless::is_model(&path) {
        return Err(ToolOutput::err(format!(
            "`{raw}` isn't a model file. It has to be one of: {}.",
            MODEL_KINDS.join(", ")
        )));
    }
    if !path.is_file() {
        return Err(ToolOutput::err_kind(
            format!("No file at {}", path.display()),
            ToolErrorKind::NotFound,
            "Check the path or create the file.",
        ));
    }
    Ok(path)
}

/// Text that came out of a model file, fenced the way `read_file` would
/// fence that file.
fn from_file(ctx: &ToolCtx<'_>, file: &std::path::Path, text: &str) -> String {
    if super::taint::is_tainted(ctx.workspace, file) {
        return super::fence::fence("blender", text);
    }
    super::fence::fence_if_outside(ctx.workspace, file, "blender", text)
}

fn failed(name: &str, why: Failure) -> ToolOutput {
    ToolOutput::err(match why {
        Failure::Cancelled => crate::gate::user_cancelled(name),
        other => other.to_string(),
    })
}

pub fn run(ctx: &ToolCtx<'_>, name: &str, args: &Value) -> ToolOutput {
    let done = match name {
        INSPECT => inspect(ctx, args),
        RUN_SCRIPT => run_script(ctx, args),
        PREVIEW => render(ctx, args),
        INSTALL_BRIDGE => install(ctx),
        other => Err(ToolOutput::err(format!("unknown tool `{other}`"))),
    };
    done.unwrap_or_else(|failed| failed)
}

type Done = Result<ToolOutput, ToolOutput>;

// --- Looking ---

fn inspect(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let named = !str_field(args, "file").is_empty();
    match (named, is_live(args)) {
        (true, true) => Err(ToolOutput::err("Give `file` or `live`, not both.")),
        (false, false) => Ok(ToolOutput::ok(about())),
        (true, false) => {
            let file = model(ctx, args)?;
            let app = blender().map_err(ToolOutput::err)?;
            let config = crate::perm::app_config_dir();
            let seen = headless::inspect(&config, &app, &file, ctx.stop)
                .map_err(|why| failed(INSPECT, why))?;
            Ok(ToolOutput::ok(from_file(
                ctx,
                &file,
                &capped(ctx, true, &seen.to_string()),
            )))
        }
        (false, true) => {
            let mut seen = live(ctx)
                .and_then(|open| open.inspect(LOOK_WAIT, ctx.stop))
                .map_err(ToolOutput::err)?;
            if let Some(fields) = seen.as_object_mut() {
                fields.remove("ok");
            }
            let text = capped(ctx, true, &seen.to_string());
            Ok(ToolOutput::ok(super::fence::fence("blender", &text)))
        }
    }
}

/// Which Blender there is, and whether an open one answers.
fn about() -> String {
    let app = match blender() {
        Ok(app) => app,
        Err(why) => return why,
    };
    let support = match app.version.support() {
        Support::TooOld => "too old: these tools need 4.2 or newer",
        Support::Full => "supported",
        Support::Newer => "newer than the 5.2 these tools were made for, so untried",
    };
    let open = match bridge::live(&settings_dirs(Some(&app))) {
        None => "off".to_string(),
        Some(live) => format!(
            "on in Blender {}, scripts {}",
            live.blender,
            if live.scripts {
                "allowed"
            } else {
                "not allowed"
            }
        ),
    };
    format!(
        "Blender {} ({support}) at {}\nLive bridge: {open}",
        app.version,
        app.program.display()
    )
}

/// Long output is cut in the middle, and kept whole where `read_file` finds
/// it. `outside` fences it there too.
fn capped(ctx: &ToolCtx<'_>, outside: bool, text: &str) -> String {
    let keep = super::spool::Keep {
        workspace: ctx.workspace,
        session: ctx.session,
        outside,
    };
    super::shell::cap_output(text, Some(&keep))
}

// --- Running a script ---

fn run_script(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let script = args.get("script").and_then(Value::as_str).unwrap_or("");
    if script.trim().is_empty() {
        return Err(ToolOutput::err("script is required"));
    }
    if script.len() > MAX_SCRIPT_BYTES {
        return Err(ToolOutput::err(format!(
            "The script is {} bytes, over the limit of {MAX_SCRIPT_BYTES}.",
            script.len()
        )));
    }
    let args_in = words(args);
    let said = format!("{script}\n{}", args_in.join("\n"));
    if crate::sudo_pass::names_helper(&said) {
        return Err(ToolOutput::err(*crate::sudo_pass::HELPER_REFUSAL));
    }
    let cwd = ctx
        .workspace
        .canonicalize()
        .map_err(|e| ToolOutput::err(super::workspace_unavailable_error(ctx.workspace, &e)))?;
    let timeout = Duration::from_millis(
        args.get("timeout_ms")
            .and_then(Value::as_u64)
            .filter(|&ms| ms > 0)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .min(MAX_TIMEOUT_MS),
    );
    // The script can write anywhere, so `/rewind step` gets the workspace as
    // it was before it, as for a shell command.
    let snapshot = || crate::file_checkpoint::before_shell(&cwd, "blender --python script.py");
    let named = !str_field(args, "file").is_empty();
    if is_live(args) {
        if named {
            return Err(ToolOutput::err("Give `file` or `live`, not both."));
        }
        let open = live(ctx).map_err(ToolOutput::err)?;
        snapshot();
        let ran = open
            .run_script(script, &args_in, timeout, ctx.stop)
            .map_err(ToolOutput::err)?;
        let undo = if ran.undo {
            "\nEdit > Undo in Blender takes this back."
        } else {
            ""
        };
        let text = super::fence::fence("blender", &capped(ctx, true, &ran.output));
        return Ok(ended(ran.exit_code, &format!("{text}{undo}")));
    }
    let file = named.then(|| model(ctx, args)).transpose()?;
    let is_blend = |file: &PathBuf| {
        file.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("blend"))
    };
    if file.as_ref().is_some_and(|file| !is_blend(file)) {
        return Err(ToolOutput::err(
            "`file` has to be a .blend. Import other files in the script.",
        ));
    }
    let app = blender().map_err(ToolOutput::err)?;
    snapshot();
    let run = ScriptRun {
        script,
        blend: file.as_deref(),
        args: &args_in,
        cwd: &cwd,
        timeout,
    };
    let ran = headless::run_script(&crate::perm::app_config_dir(), &app, &run, ctx.stop)
        .map_err(|why| failed(RUN_SCRIPT, why))?;
    let text = capped(ctx, file.is_some(), &both(&ran));
    let text = match &file {
        Some(file) => from_file(ctx, file, &text),
        None => text,
    };
    match ran.code {
        Some(code) => Ok(ended(code, &text)),
        None => Err(ToolOutput::err(format!("Blender crashed\n{text}"))),
    }
}

fn both(ran: &Captured) -> String {
    let parts = [ran.stdout.trim(), ran.stderr.trim()];
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The answer in the shell tool's own shape: the exit code, then the output.
fn ended(code: i32, text: &str) -> ToolOutput {
    let raised = if code == PYTHON_ERROR_EXIT {
        " (the script raised an error)"
    } else {
        ""
    };
    let text = format!("exit {code}{raised}\n{text}");
    if code == 0 {
        ToolOutput::ok(text)
    } else {
        ToolOutput::err(text)
    }
}

// --- Rendering ---

fn renderer(args: &Value) -> Result<Renderer, String> {
    let device = str_field(args, "device");
    let auto = device.is_empty() || device.eq_ignore_ascii_case("auto");
    match str_field(args, "engine").as_str() {
        "" | "workbench" if auto => Ok(Renderer::Workbench),
        "" | "workbench" => Err("`device` is for engine cycles.".into()),
        "cycles" if auto => {
            let (gpus, _) = crate::device::read_gpus();
            Ok(Renderer::CyclesOrCpu(CyclesDevice::for_gpus(&gpus)))
        }
        "cycles" => CyclesDevice::from_flag(&device)
            .map(Renderer::Cycles)
            .ok_or_else(|| format!("`{device}` isn't a Cycles device.")),
        other => Err(format!(
            "`{other}` isn't an engine: use workbench or cycles."
        )),
    }
}

fn render(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let file = model(ctx, args)?;
    let renderer = renderer(args).map_err(ToolOutput::err)?;
    let app = blender().map_err(ToolOutput::err)?;
    let config = crate::perm::app_config_dir();
    let ask = preview::Ask {
        file: &file,
        renderer,
        size: u32_field(args, "size").unwrap_or(DEFAULT_SIZE),
        timeout: RENDER_WAIT,
    };
    let made =
        preview::render(&config, &app, &ask, ctx.stop).map_err(|why| failed(PREVIEW, why))?;
    let sheet = std::fs::read(made.picture(&config, preview::SHEET))
        .map_err(|e| ToolOutput::err(format!("couldn't read the preview: {e}")))?;
    let on = made
        .device
        .as_ref()
        .map(|d| format!(" on {d}"))
        .unwrap_or_default();
    let [x, y, z] = made.size;
    let text = format!(
        "Rendered with {}{on} in Blender {}. Top row: front, right. Bottom row: top, iso.\n\
         Size {x:.3} x {y:.3} x {z:.3} in the file's units, {} object(s).\n\
         One picture a view: {}",
        made.engine.name(),
        made.blender,
        made.objects,
        made.dir(&config).display(),
    );
    let png = base64::engine::general_purpose::STANDARD.encode(sheet);
    Ok(ToolOutput {
        image_data_url: Some(format!("data:image/png;base64,{png}")),
        ..ToolOutput::ok(text)
    })
}

// --- The live bridge ---

fn install(ctx: &ToolCtx<'_>) -> Done {
    here(ctx).map_err(ToolOutput::err)?;
    let app = blender().map_err(ToolOutput::err)?;
    bridge::install(&crate::perm::app_config_dir(), &app, ctx.stop)
        .map_err(|why| failed(INSTALL_BRIDGE, why))?;
    Ok(ToolOutput::ok(format!(
        "The Nyx add-on is in Blender {}, and its bridge is off. The person turns it on: restart \
         Blender if it is open, press N in the 3D view, open the Nyx Agent tab, press Start \
         bridge. `live` scripts also need \"Let it run scripts\" there.",
        app.version
    )))
}

// --- Schemas ---

fn schema(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

pub fn inspect_schema() -> Value {
    schema(
        INSPECT,
        "Read a 3D model with Blender: objects, sizes, units, materials, and whether each mesh is closed for printing. Changes nothing and runs nothing the file holds. With no arguments, says which Blender is installed and whether the live bridge is on.",
        json!({
            "file": {"type": "string", "description": format!("The model: {}.", MODEL_KINDS.join(", "))},
            "live": {"type": "boolean", "description": "Read the scene the person has open in Blender instead."}
        }),
        &[],
    )
}

pub fn run_script_schema() -> Value {
    schema(
        RUN_SCRIPT,
        "Run a Python (bpy) script in Blender with no window and get its exit code and output. It starts from factory settings with no add-ons, in the workspace folder. A script that raises ends with exit 97. Save what you make, such as with bpy.ops.wm.save_as_mainfile or an export.",
        json!({
            "script": {"type": "string", "description": "The whole script."},
            "file": {"type": "string", "description": "A .blend to open first. Its own scripts stay off."},
            "args": {"type": "array", "items": {"type": "string"}, "description": "What the script finds in sys.argv after --."},
            "timeout_ms": {"type": "integer", "description": format!("Default {DEFAULT_TIMEOUT_MS}, max {MAX_TIMEOUT_MS}.")},
            "live": {"type": "boolean", "description": "Run in the scene the person has open instead. They must have started the bridge and allowed scripts there."}
        }),
        &["script"],
    )
}

pub fn preview_schema() -> Value {
    schema(
        PREVIEW,
        "Render a 3D model from the front, right, top and a corner, and see the four on one picture. Print Lab shows the same views.",
        json!({
            "file": {"type": "string", "description": format!("The model: {}.", MODEL_KINDS.join(", "))},
            "engine": {"type": "string", "enum": ["workbench", "cycles"], "description": "workbench (default) is quick and shows the shape. cycles shows materials in real light and is slower."},
            "device": {"type": "string", "enum": ["auto", "CPU", "HIP", "OPTIX", "CUDA", "METAL", "ONEAPI"], "description": "For cycles. auto (default) picks this computer's graphics card, or the CPU."},
            "size": {"type": "integer", "description": format!("Pixels a side for each view: {MIN_SIZE} to {MAX_SIZE}, default {DEFAULT_SIZE}.")}
        }),
        &["file"],
    )
}

pub fn install_bridge_schema() -> Value {
    schema(
        INSTALL_BRIDGE,
        "Add Nyx's add-on to the person's Blender, for `live` calls. Only when they ask. The bridge stays off until they start it in Blender.",
        json!({}),
        &[],
    )
}

#[cfg(test)]
#[path = "blender_tests.rs"]
mod tests;
