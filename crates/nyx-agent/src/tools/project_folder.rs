//! Bind or create a project folder mid-turn when the chat has none.
//!
//! Resolution order: (a) chat's pinned folder; (b) user-named path; (c)
//! card/name match in projects.json + recent bindings; (d) shallow listing of
//! common dev folders under home; (e) create under the default projects root.
//! Never drops the running worker; persists `sessions/<id>/project` and
//! updates `projects.json` under a lock.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use super::ToolOutput;

thread_local! {
    static LAST_BOUND: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn live_map() -> &'static Mutex<HashMap<String, PathBuf>> {
    static MAP: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Mid-turn workspace for `session` after a successful bind this process.
pub fn live_workspace(session: &str) -> Option<PathBuf> {
    if session.is_empty() {
        return None;
    }
    live_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
}

fn set_live(session: &str, path: &Path) {
    if session.is_empty() {
        return;
    }
    live_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(session.to_string(), path.to_path_buf());
}

/// Drops the folder `session` bound mid-turn, so its next turn works in the
/// folder the person chose.
pub fn clear_live(session: &str) {
    live_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session);
}

/// Binds `session` as a mid-turn bind does, for tests outside this crate.
#[doc(hidden)]
pub fn set_live_for_test(session: &str, path: &Path) {
    set_live(session, path);
}

fn initial_map() -> &'static Mutex<HashMap<String, PathBuf>> {
    static MAP: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record the workspace a session started with (first write wins) so relative
/// compact spool files written before a mid-turn folder bind remain readable.
pub fn set_initial_workspace(session: &str, path: &Path) {
    if session.is_empty() || path.as_os_str().is_empty() {
        return;
    }
    initial_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(session.to_string())
        .or_insert_with(|| path.to_path_buf());
}

/// Workspace `session` started with before any mid-turn project folder bind.
pub fn initial_workspace(session: &str) -> Option<PathBuf> {
    if session.is_empty() {
        return None;
    }
    initial_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
}

/// Path bound by the latest successful [`run`] on this thread, if any.
pub fn take_bound() -> Option<PathBuf> {
    LAST_BOUND.with(|slot| slot.borrow_mut().take())
}

fn note_bound(session: &str, path: &Path) {
    set_live(session, path);
    LAST_BOUND.with(|slot| *slot.borrow_mut() = Some(path.to_path_buf()));
}

pub const NAME: &str = "project_folder";

/// Exact success line when a new folder is created and attached.
pub fn created_message(path: &Path) -> String {
    format!("Created {} and started there.", path.display())
}

/// Exact ask when more than one folder matches.
pub fn ambiguous_message(path: &Path) -> String {
    format!(
        "Create a new folder at {} or use an existing one?",
        path.display()
    )
}

pub const PROJECT_ASK_FILE: &str = "project_ask";

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Attach or create the project folder for this chat when none is set. Prefer an existing clear match; otherwise create under the projects root and say the absolute path. Ask one question only when several folders match. Do not use for casual chat.",
        "parameters": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Project or folder name to find or create, such as a card title."
                },
                "path": {
                    "type": "string",
                    "description": "Absolute or ~ path the user named. Prefer this when set."
                },
                "create": {
                    "type": "boolean",
                    "description": "When true, create a new folder even if a similar name exists. Default false."
                },
                "use_existing": {
                    "type": "boolean",
                    "description": "When answering an ambiguous ask: true uses the existing match, false creates new."
                }
            },
            "additionalProperties": false
        }
    })
}

pub fn wants_project_folder(
    user_text: &str,
    brief: Option<&crate::brain::Brief>,
    unbound: bool,
) -> bool {
    let low = user_text.to_ascii_lowercase();
    const PHRASES: &[&str] = &[
        "create a folder",
        "create folder",
        "new folder",
        "make a folder",
        "new repo",
        "create a repo",
        "create repo",
        "init a repo",
        "working folder",
        "project folder",
        "attach folder",
        "attach a folder",
        "bind folder",
        "create a project",
        "new project",
        "create project",
    ];
    if PHRASES.iter().any(|p| low.contains(p)) {
        return true;
    }
    if unbound {
        if crate::tools::board_cards::names_board_card(user_text) {
            return true;
        }
        if let Some(b) = brief {
            if matches!(
                b.intent,
                crate::brain::Intent::Task | crate::brain::Intent::Repair
            ) && matches!(b.domain.as_str(), "code" | "files")
            {
                return true;
            }
        }
    }
    false
}

/// What a successful bind hands back to the loop so it can switch cwd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub path: PathBuf,
    pub created: bool,
}

fn projects_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Where this chat keeps its project path and pending ask.
fn session_project_file(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let id = safe_session_id(conversation_id)?;
    Some(config_dir.join("sessions").join(id).join("project"))
}

fn session_ask_file(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let id = safe_session_id(conversation_id)?;
    Some(config_dir.join("sessions").join(id).join(PROJECT_ASK_FILE))
}

fn safe_session_id(id: &str) -> Option<&str> {
    let id = id.trim();
    let bad = id.is_empty()
        || id == "."
        || id == ".."
        || id.len() > 200
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('\0');
    (!bad).then_some(id)
}

/// Pinned folder for this chat, when still on disk.
pub fn pinned_folder(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let file = session_project_file(config_dir, conversation_id)?;
    let text = std::fs::read_to_string(file).ok()?;
    let path = PathBuf::from(text.trim());
    if path.as_os_str().is_empty() {
        return None;
    }
    path.is_dir().then_some(path)
}

/// Missing/unplugged pinned path (still attached, not replaced).
pub fn missing_pinned(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let file = session_project_file(config_dir, conversation_id)?;
    let text = std::fs::read_to_string(file).ok()?;
    let path = PathBuf::from(text.trim());
    if path.as_os_str().is_empty() || path.is_dir() {
        return None;
    }
    Some(path)
}

fn keep_pinned(config_dir: &Path, conversation_id: &str, folder: &Path) -> Result<(), String> {
    let path = session_project_file(config_dir, conversation_id)
        .ok_or_else(|| "This chat can't keep a project.".to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = folder.to_string_lossy();
    if text.is_empty() || text.contains('\n') || text.contains('\0') {
        return Err("That folder's name can't be kept. Pick another.".into());
    }
    nyx_core::work_file::write_private_atomic(&path, text.as_bytes())
}

fn clear_ask(config_dir: &Path, conversation_id: &str) {
    if let Some(path) = session_ask_file(config_dir, conversation_id) {
        let _ = std::fs::remove_file(path);
    }
}

fn save_ask(config_dir: &Path, conversation_id: &str, suggested: &Path) -> Result<(), String> {
    let path = session_ask_file(config_dir, conversation_id)
        .ok_or_else(|| "This chat can't keep a project ask.".to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    nyx_core::work_file::write_private_atomic(&path, suggested.to_string_lossy().as_bytes())
}

fn load_ask(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let file = session_ask_file(config_dir, conversation_id)?;
    let text = std::fs::read_to_string(file).ok()?;
    let path = PathBuf::from(text.trim());
    (!path.as_os_str().is_empty()).then_some(path)
}

fn load_nodes(config_dir: &Path) -> Vec<nyx_core::ProjectNode> {
    let raw = std::fs::read_to_string(config_dir.join("projects.json")).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_nodes(config_dir: &Path, nodes: &[nyx_core::ProjectNode]) -> Result<(), String> {
    let path = config_dir.join("projects.json");
    let body = serde_json::to_vec_pretty(nodes).map_err(|e| e.to_string())?;
    nyx_core::work_file::write_private_atomic(&path, &body)
}

fn expand_user_path(raw: &str) -> PathBuf {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix("~/") {
        if let Some(home) = nyx_core::user_home() {
            return home.join(rest);
        }
    }
    if t == "~" {
        if let Some(home) = nyx_core::user_home() {
            return home;
        }
    }
    PathBuf::from(t)
}

fn default_root() -> String {
    let home = nyx_core::user_home().and_then(|p| p.into_os_string().into_string().ok());
    nyx_core::default_new_project_root(cfg!(windows), home.as_deref(), None)
}

fn work_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let home = match nyx_core::user_home() {
        Some(h) => h,
        None => return roots,
    };
    for name in [
        "Projects",
        "projects",
        "Developer",
        "dev",
        "src",
        "code",
        "Code",
        nyx_core::brand::WORK_DIR_NAME,
        nyx_core::brand::LEGACY_WORK_DIR_NAME,
    ] {
        let p = home.join(name);
        if p.is_dir() {
            roots.push(p);
        }
    }
    roots
}

fn name_matches(folder_name: &str, want: &str) -> bool {
    let a = nyx_core::project_slug(folder_name);
    let b = nyx_core::project_slug(want);
    !a.is_empty() && a == b
}

fn clear_matches(config_dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let home = nyx_core::user_home().and_then(|p| p.into_os_string().into_string().ok());
    for node in load_nodes(config_dir) {
        if node.kind != nyx_core::ProjectKind::Project {
            continue;
        }
        if name_matches(&node.name, name)
            || Path::new(&node.path)
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| name_matches(n, name))
        {
            let path = nyx_core::expand_project_root(&node.path, home.as_deref());
            let pb = PathBuf::from(&path);
            if pb.is_dir() && !found.iter().any(|p: &PathBuf| p == &pb) {
                found.push(pb);
            }
        }
    }
    // Recent chat bindings under sessions/*/project
    if let Ok(entries) = std::fs::read_dir(config_dir.join("sessions")) {
        for entry in entries.flatten() {
            let file = entry.path().join("project");
            if let Ok(text) = std::fs::read_to_string(file) {
                let pb = PathBuf::from(text.trim());
                if pb.is_dir()
                    && pb
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| name_matches(n, name))
                    && !found.iter().any(|p| p == &pb)
                {
                    found.push(pb);
                }
            }
        }
    }
    // Shallow listing of common dev folders
    for root in work_search_roots() {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let pb = entry.path();
                if pb.is_dir()
                    && pb
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| name_matches(n, name))
                    && !found.iter().any(|p| p == &pb)
                {
                    found.push(pb);
                }
            }
        }
    }
    found
}

fn app_process_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn refuse_app_dir(path: &Path) -> bool {
    let Some(app) = app_process_dir() else {
        return false;
    };
    path.starts_with(&app)
}

fn create_and_register(config_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let _lock = projects_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut nodes = load_nodes(config_dir);
    let root = default_root();
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let id = nyx_core::uid("proj");
    let i = nyx_core::create_project(&mut nodes, &id, name, None, &root).map_err(str::to_string)?;
    let path = PathBuf::from(&nodes[i].path);
    if refuse_app_dir(&path) {
        return Err("Refusing to create a project inside the app folder.".into());
    }
    // Exclusive create: fail if something else landed there.
    match std::fs::create_dir(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // create_project already picked a free path; still refuse overwrite.
            return Err(format!(
                "Folder {} already exists; pick another name.",
                path.display()
            ));
        }
        Err(e) => return Err(e.to_string()),
    }
    save_nodes(config_dir, &nodes)?;
    Ok(path)
}

fn upsert_path(config_dir: &Path, path: &Path) -> Result<(), String> {
    let _lock = projects_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut nodes = load_nodes(config_dir);
    let s = path.to_string_lossy();
    nyx_core::upsert_bound(&mut nodes, &s);
    save_nodes(config_dir, &nodes)
}

/// Run the tool. On success with a bind, returns `(output, Some(Bound))` so
/// the loop can switch the live workspace without dropping the worker.
pub fn run(conversation_id: &str, args: &Value, readonly: bool) -> (ToolOutput, Option<Bound>) {
    if readonly {
        return (
            ToolOutput::err("This session is read-only; it can't attach a project folder."),
            None,
        );
    }
    if conversation_id.trim().is_empty() {
        return (
            ToolOutput::err("No chat id — can't attach a project folder."),
            None,
        );
    }
    let config_dir = crate::perm::config_dir();
    let named_path = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let force_create = args.get("create").and_then(Value::as_bool).unwrap_or(false);
    let use_existing = args.get("use_existing").and_then(Value::as_bool);

    // (a) already pinned and present — keep it unless the caller explicitly
    // asked to create a new folder or switch to a different path.
    if let Some(path) = pinned_folder(&config_dir, conversation_id) {
        let same_path = named_path.is_none_or(|raw| {
            let expanded = expand_user_path(raw);
            let a = std::fs::canonicalize(&expanded).unwrap_or(expanded);
            let b = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            a == b
        });
        if !force_create && same_path {
            return (
                ToolOutput::ok(format!("Already working in {}.", path.display())),
                Some(Bound {
                    path,
                    created: false,
                }),
            );
        }
    }
    // Missing/unplugged: never silently replace unless explicitly creating/rebinding a path.
    if named_path.is_none() && !force_create {
        if let Some(missing) = missing_pinned(&config_dir, conversation_id) {
            return (
                ToolOutput::ok(format!(
                    "The attached folder {} isn't on this computer any more. Pick another path or detach it.",
                    missing.display()
                )),
                None,
            );
        }
    }

    // Answer to a persisted ambiguous ask
    if let Some(use_existing) = use_existing {
        if let Some(suggested) = load_ask(&config_dir, conversation_id) {
            clear_ask(&config_dir, conversation_id);
            if use_existing {
                if suggested.is_dir() {
                    return finish_bind(&config_dir, conversation_id, &suggested, false);
                }
                return (
                    ToolOutput::err(format!(
                        "Existing folder {} isn't on disk any more.",
                        suggested.display()
                    )),
                    None,
                );
            }
            let label = name
                .or_else(|| suggested.file_name().and_then(|n| n.to_str()))
                .unwrap_or("new-project");
            return match create_and_register(&config_dir, label) {
                Ok(path) => finish_bind(&config_dir, conversation_id, &path, true),
                Err(e) => (ToolOutput::err(e), None),
            };
        }
    }

    // (b) user-named path
    if let Some(raw) = named_path {
        let path = expand_user_path(raw);
        if refuse_app_dir(&path) {
            return (
                ToolOutput::err("Refusing to use the app process folder as a project."),
                None,
            );
        }
        if path.is_dir() {
            return finish_bind(&config_dir, conversation_id, &path, false);
        }
        if use_existing == Some(true) {
            return (
                ToolOutput::err(format!(
                    "Existing folder {} isn't on disk any more.",
                    path.display()
                )),
                None,
            );
        }
        match std::fs::create_dir_all(&path) {
            Ok(()) => {
                let _ = upsert_path(&config_dir, &path);
                return finish_bind(&config_dir, conversation_id, &path, true);
            }
            Err(e) => return (ToolOutput::err(e.to_string()), None),
        }
    }

    let Some(label) = name else {
        return (
            ToolOutput::err("Say a project name or path to attach or create."),
            None,
        );
    };

    if force_create {
        return match create_and_register(&config_dir, label) {
            Ok(path) => finish_bind(&config_dir, conversation_id, &path, true),
            Err(e) => (ToolOutput::err(e), None),
        };
    }

    // (c)(d)(e) clear match / ambiguous / create
    let matches = clear_matches(&config_dir, label);
    match matches.len() {
        0 => match create_and_register(&config_dir, label) {
            Ok(path) => finish_bind(&config_dir, conversation_id, &path, true),
            Err(e) => (ToolOutput::err(e), None),
        },
        1 => {
            let path = matches.into_iter().next().expect("len 1");
            finish_bind(&config_dir, conversation_id, &path, false)
        }
        _ => {
            let suggested = nyx_core::unique_project_path(&default_root(), label, &[]);
            let suggested = PathBuf::from(suggested);
            if let Err(e) = save_ask(&config_dir, conversation_id, &suggested) {
                return (ToolOutput::err(e), None);
            }
            (ToolOutput::ok(ambiguous_message(&suggested)), None)
        }
    }
}

fn finish_bind(
    config_dir: &Path,
    conversation_id: &str,
    path: &Path,
    created: bool,
) -> (ToolOutput, Option<Bound>) {
    if refuse_app_dir(path) {
        return (
            ToolOutput::err("Refusing to use the app process folder as a project."),
            None,
        );
    }
    if let Err(e) = keep_pinned(config_dir, conversation_id, path) {
        return (ToolOutput::err(e), None);
    }
    let _ = upsert_path(config_dir, path);
    clear_ask(config_dir, conversation_id);
    // Enable coding tools for the rest of this turn without dropping the worker.
    crate::code_guard::set_chat_only(conversation_id, false);
    crate::code_guard::set_project_chat(conversation_id, true);
    note_bound(conversation_id, path);
    let text = if created {
        created_message(path)
    } else {
        format!("Using {}.", path.display())
    };
    (
        ToolOutput::ok(text),
        Some(Bound {
            path: path.to_path_buf(),
            created,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_config(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nyx-pf-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("cfg");
        dir
    }

    #[test]
    fn creates_and_pins_when_no_match() {
        let cfg = temp_config("create");
        let _guard = crate::perm::ConfigGuard::set(cfg.clone());
        // Point projects root at cfg/Projects so we don't touch the real home.
        let projects = cfg.join("Projects");
        std::fs::create_dir_all(&projects).expect("projects");
        // Override home via config is hard; create under default_root may use real home.
        // Use path+create instead for isolation.
        let path = projects.join("demo-app");
        let (out, bound) = run(
            "chat-create",
            &json!({"path": path.to_string_lossy(), "create": true}),
            false,
        );
        assert!(!out.failed, "{:?}", out.text);
        assert!(out.text.contains("Created"));
        assert!(path.is_dir());
        let bound = bound.expect("bound");
        assert_eq!(bound.path, path);
        assert!(bound.created);
        assert_eq!(
            pinned_folder(&cfg, "chat-create").as_deref(),
            Some(path.as_path())
        );
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn readonly_refuses() {
        let (out, bound) = run("chat-ro", &json!({"name": "x"}), true);
        assert!(out.failed);
        assert!(bound.is_none());
        assert!(out.text.contains("read-only"));
    }

    #[test]
    fn missing_pinned_is_not_replaced() {
        let cfg = temp_config("missing");
        let _guard = crate::perm::ConfigGuard::set(cfg.clone());
        let ghost = cfg.join("gone-folder");
        keep_pinned(&cfg, "chat-miss", &ghost).expect("keep");
        let (out, bound) = run("chat-miss", &json!({"name": "something"}), false);
        assert!(!out.failed, "{}", out.text);
        assert!(bound.is_none());
        assert!(out.text.contains("isn't on this computer"));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn ambiguous_persists_ask() {
        let cfg = temp_config("ambig");
        let _guard = crate::perm::ConfigGuard::set(cfg.clone());
        let twin1 = cfg.join("twin");
        let twin2 = cfg.join("extra").join("twin");
        std::fs::create_dir_all(&twin1).unwrap();
        std::fs::create_dir_all(&twin2).unwrap();
        let nodes = vec![
            nyx_core::ProjectNode {
                id: "p1".into(),
                name: "Twin".into(),
                kind: nyx_core::ProjectKind::Project,
                path: twin1.to_string_lossy().into_owned(),
                parent: None,
                open: false,
                remote_url: None,
                preferred_branch: None,
            },
            nyx_core::ProjectNode {
                id: "p2".into(),
                name: "Twin".into(),
                kind: nyx_core::ProjectKind::Project,
                path: twin2.to_string_lossy().into_owned(),
                parent: None,
                open: false,
                remote_url: None,
                preferred_branch: None,
            },
        ];
        save_nodes(&cfg, &nodes).unwrap();
        let (out, bound) = run("chat-ambig", &json!({"name": "Twin"}), false);
        assert!(!out.failed, "{}", out.text);
        assert!(bound.is_none());
        assert!(out.text.starts_with("Create a new folder at "));
        assert!(load_ask(&cfg, "chat-ambig").is_some());
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn creates_named_path_without_create_flag_and_rebinds_to_new_path() {
        let cfg = temp_config("auto-create-rebind");
        let _guard = crate::perm::ConfigGuard::set(cfg.clone());
        let first = cfg.join("nested").join("first-app");
        let (out1, bound1) = run(
            "chat-rebind",
            &json!({"path": first.to_string_lossy()}),
            false,
        );
        assert!(!out1.failed, "{}", out1.text);
        assert!(first.is_dir());
        assert!(bound1.expect("bound1").created);
        assert_eq!(
            pinned_folder(&cfg, "chat-rebind").as_deref(),
            Some(first.as_path())
        );

        let second = cfg.join("nested").join("second-app");
        let (out2, bound2) = run(
            "chat-rebind",
            &json!({"path": second.to_string_lossy()}),
            false,
        );
        assert!(!out2.failed, "{}", out2.text);
        assert!(second.is_dir());
        assert_eq!(bound2.expect("bound2").path, second);
        assert_eq!(
            pinned_folder(&cfg, "chat-rebind").as_deref(),
            Some(second.as_path())
        );
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn wants_project_folder_matches_folder_asks_and_unbound_coding_tasks() {
        let code_brief = crate::brain::Brief {
            intent: crate::brain::Intent::Task,
            domain: "code".into(),
            confidence: 90,
            ..Default::default()
        };
        assert!(wants_project_folder(
            "create a folder for this app",
            None,
            false
        ));
        assert!(wants_project_folder("start a new repo", None, false));
        assert!(wants_project_folder(
            "build a tiny CLI",
            Some(&code_brief),
            true
        ));
        assert!(!wants_project_folder(
            "build a tiny CLI",
            Some(&code_brief),
            false
        ));
        assert!(!wants_project_folder("what time is it?", None, true));
    }
}
