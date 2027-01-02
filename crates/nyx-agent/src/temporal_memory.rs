//! Chat tools and background learning for the durable bi-temporal memory.

use std::collections::BTreeSet;
use std::path::Path;

use nyx_core::temporal_memory::{
    check_text, format_time, normalize, parse_time, Aspect, Draft, FollowUp, LocalDraft, Memory,
    Query, Store,
};
use nyx_core::update_feed::{UpdateCard, UpdateStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;

use crate::harness::LearnedVault;
use crate::reflect_pass::Exchange;
use crate::self_manage::SelfCtx;

pub const NAMES: &[&str] = &[
    "remember",
    "forget",
    "recall_memory",
    "pulse_read",
    "follow_up",
];

pub fn is_tool(name: &str) -> bool {
    NAMES.contains(&name)
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

pub fn mcp_tools() -> Vec<Value> {
    let time = |description: &str| json!({"type": "string", "description": description});
    vec![
        tool(
            "remember",
            "Save a fact, preference, goal, or event when the user asks you to remember it. Use event for temporary information. Never save secrets.",
            json!({
                "content": {"type": "string", "description": "The information to remember."},
                "topic": {"type": "string", "description": "Single-valued topic; a new value supersedes the old one."},
                "aspect_type": {"type": "string", "enum": ["fact", "preference", "event", "goal"]},
                "valid_from": time("Start: YYYY-MM-DD or RFC 3339."),
                "valid_to": time("Exclusive end: YYYY-MM-DD or RFC 3339."),
                "replaces": {"type": "string", "description": "Id of an earlier memory that this one corrects."}
            }),
            &["content"],
        ),
        tool(
            "forget",
            "Forget a saved memory and every claim derived from it when the user asks. Pass a memory id or the text of the fact.",
            json!({
                "memory": {"type": "string", "description": "Memory id from recall_memory, or the fact to forget."}
            }),
            &["memory"],
        ),
        tool(
            "recall_memory",
            "Read saved memories with ids, time bounds, and sources, optionally at an earlier time.",
            json!({
                "query": {"type": "string", "description": "Words to search for. Omit to list recent memories."},
                "valid_at": time("Facts valid at this date or time."),
                "known_at": time("Memory known at this date or time."),
                "include_history": {"type": "boolean", "description": "Include expired and superseded versions."}
            }),
            &[],
        ),
        tool(
            "pulse_read",
            "Read the user's Pulse items without changing their read status.",
            json!({
                "query": {"type": "string", "description": "Optional words to filter Pulse items."},
                "unread_only": {"type": "boolean"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 30}
            }),
            &[],
        ),
        tool(
            "follow_up",
            "Create, list, complete, or cancel local follow-ups shown in later chats. Nothing is sent externally.",
            json!({
                "action": {"type": "string", "enum": ["create", "list", "complete", "cancel"]},
                "text": {"type": "string", "description": "What to follow up on, for create."},
                "due_at": time("Optional due time: YYYY-MM-DD or RFC 3339."),
                "in_minutes": {"type": "integer", "minimum": 1, "description": "Optional delay until the follow-up is due."},
                "id": {"type": "string", "description": "Follow-up id, for complete or cancel."},
                "memory_id": {"type": "string", "description": "Optional related memory id."}
            }),
            &["action"],
        ),
    ]
}

pub fn native_schema(name: &str) -> Value {
    mcp_tools()
        .into_iter()
        .find(|t| t["name"] == name)
        .map(|t| {
            json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t["inputSchema"]
            })
        })
        .unwrap_or(Value::Null)
}

fn opt<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let s = s.trim();
            Ok((!s.is_empty()).then_some(s))
        }
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    opt(args, key)?.ok_or_else(|| format!("`{key}` is required"))
}

fn time_arg(args: &Value, key: &str) -> Result<Option<i64>, String> {
    opt(args, key)?.map(parse_time).transpose()
}

fn flag(args: &Value, key: &str) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("`{key}` must be a boolean")),
    }
}

fn mask(text: &str) -> String {
    nyx_core::redact_recall(text).0
}

fn memory_json(m: &Memory) -> Value {
    let private_sensitive = m.is_private_sensitive();
    let tags: Vec<&str> = if private_sensitive {
        vec![nyx_core::text_quality::PRIVATE_SENSITIVE_TAG]
    } else {
        Vec::new()
    };
    json!({
        "id": m.id,
        "content": mask(&m.content),
        "topic": mask(&m.topic),
        "aspect_type": m.aspect_type,
        "valid_from": format_time(m.valid_from),
        "valid_to": m.valid_to.map(format_time),
        "recorded_at": format_time(m.recorded_at),
        "recorded_to": m.recorded_to.map(format_time),
        "source_message_ids_json": m.source_message_ids_json,
        "superseded_by": m.superseded_by,
        "derived": m.derived,
        "private_sensitive": private_sensitive,
        "tags": tags
    })
}

fn followup_json(f: &FollowUp, now: i64) -> Value {
    json!({
        "id": f.id,
        "text": mask(&f.text),
        "due_at": f.due_at.map(format_time),
        "due": f.status == "pending" && f.due_at.is_none_or(|d| d <= now),
        "status": f.status,
        "source_message_ids_json": f.source_message_ids_json
    })
}

fn render(v: Value) -> Result<String, String> {
    serde_json::to_string(&v).map_err(|e| e.to_string())
}

struct Caller {
    session: Option<String>,
    sources: Vec<String>,
    opted_out: bool,
    proactive: bool,
}

#[derive(Clone)]
struct ActiveTurn {
    token: u64,
    session: String,
    opted_out: bool,
    origin: crate::harness::Origin,
    user_digest: String,
}

static ACTIVE_TURNS: std::sync::Mutex<Vec<ActiveTurn>> = std::sync::Mutex::new(Vec::new());
static NEXT_TURN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Keeps the active turn's privacy decision and origin available to tool
/// workers, including before the chat itself has been saved.
pub(crate) struct TurnScope {
    token: u64,
}

impl TurnScope {
    pub(crate) fn begin(session: &str, user_text: &str) -> Self {
        let token = NEXT_TURN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let parent = active_turn(session);
        let parent_opt_out = session
            .split_once('/')
            .and_then(|(parent, _)| active_turn(parent))
            .is_some_and(|t| t.opted_out);
        let turn = ActiveTurn {
            token,
            session: session.to_string(),
            opted_out: nyx_core::amr::skip_remember_line(user_text)
                || parent_opt_out
                || parent.is_some_and(|t| t.opted_out),
            origin: crate::harness::current_origin(),
            user_digest: nyx_core::temporal_memory::wipe_message_digest(
                &crate::reflect_pass::sanitize_user_turn(user_text.trim()).1,
            ),
        };
        ACTIVE_TURNS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(turn);
        Self { token }
    }
}

impl Drop for TurnScope {
    fn drop(&mut self) {
        ACTIVE_TURNS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|t| t.token != self.token);
    }
}

/// Honor an opt-out in a message the user adds during an active turn.
pub(crate) fn note_steer(session: &str, text: &str) {
    if nyx_core::amr::skip_remember_line(text) {
        for turn in ACTIVE_TURNS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter_mut()
        {
            if turn.session == session
                || turn
                    .session
                    .strip_prefix(session)
                    .is_some_and(|rest| rest.starts_with('/'))
            {
                turn.opted_out = true;
            }
        }
    }
}

fn active_turn(session: &str) -> Option<ActiveTurn> {
    ACTIVE_TURNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .find(|t| t.session == session)
        .cloned()
}

fn background(origin: crate::harness::Origin) -> bool {
    matches!(
        origin,
        crate::harness::Origin::Proactive | crate::harness::Origin::Automation
    )
}

fn caller(ctx: &SelfCtx<'_>) -> Caller {
    let turn = crate::harness::read_turn_context(ctx.config_dir);
    let session = ctx
        .session
        .map(str::to_string)
        .or_else(|| (!turn.chat_id.is_empty()).then(|| turn.chat_id.clone()));
    let same_turn = session.as_deref() == Some(turn.chat_id.as_str());
    let mut sources = Vec::new();
    let mut opted_out = false;
    let mut active_origin = None;
    if let Some(id) = session.as_deref() {
        let loaded = crate::session::load_session(id).ok();
        if let Some(last) = loaded.as_ref().and_then(|info| {
            crate::reflect_pass::extract_redacted_exchanges(info)
                .0
                .pop()
        }) {
            sources.push(format!("chat:{id}#{}", last.turn));
        } else if same_turn && turn.turn > 0 {
            sources.push(format!("chat:{id}#{}", turn.turn));
        } else {
            sources.push(format!("chat:{id}"));
        }
        if let Some(active) = active_turn(id) {
            opted_out = active.opted_out;
            active_origin = Some(active.origin);
        } else if let Some(info) = loaded.as_ref() {
            // Sanitization clears the stored exchange, so inspect the original
            // user message for its privacy instruction.
            opted_out = crate::session::transcript_pairs(info)
                .iter()
                .rev()
                .find(|(role, _)| role == "user")
                .is_some_and(|(_, text)| nyx_core::amr::skip_remember_line(text));
        }
        if let Some((parent, _)) = id.split_once('/') {
            if let Some(parent) = active_turn(parent) {
                opted_out |= parent.opted_out;
                if background(parent.origin) {
                    active_origin = Some(parent.origin);
                }
            }
        }
    } else {
        sources.push("user".into());
    }
    let proactive = background(ctx.origin)
        || background(crate::harness::current_origin())
        || active_origin.is_some_and(background)
        || (same_turn && background(turn.origin));
    Caller {
        session,
        sources,
        opted_out,
        proactive,
    }
}

pub(crate) fn run(ctx: &SelfCtx<'_>, name: &str, args: &Value) -> Result<String, String> {
    let caller = caller(ctx);
    if caller
        .session
        .as_deref()
        .is_some_and(crate::scratch::is_scratch)
    {
        return Err(crate::scratch::NO_WRITES.into());
    }
    let vault = LearnedVault::new(ctx.config_dir);
    let store = Store::at(ctx.config_dir).with_sealer(&vault);
    let now = ctx.now_ms as i64;
    let read = matches!(name, "recall_memory" | "pulse_read")
        || (name == "follow_up" && args.get("action").and_then(Value::as_str) == Some("list"));
    if !read {
        if caller.proactive {
            return Err(
                "Background preparation can only read or prepare local drafts; this change needs the user."
                    .into(),
            );
        }
        if name == "remember" && !crate::memory::memory_writes_at(ctx.config_dir) {
            return Err("Memory writes are off. Nothing was saved.".into());
        }
    }
    match name {
        "remember" => {
            if caller.opted_out {
                return Err("Nothing was saved: the user asked not to remember this.".into());
            }
            let content = required(args, "content")?;
            let topic = opt(args, "topic")?.map(str::to_string);
            let mut draft = Draft::new(content, caller.sources);
            draft.explicit = true;
            draft.private_sensitive = nyx_core::text_quality::classify_sensitivity(content)
                == nyx_core::text_quality::Sensitivity::PersonalSensitive
                || topic.as_deref().is_some_and(|t| {
                    nyx_core::text_quality::classify_sensitivity(t)
                        == nyx_core::text_quality::Sensitivity::PersonalSensitive
                });
            draft.topic = topic;
            draft.aspect = opt(args, "aspect_type")?.map(Aspect::parse).transpose()?;
            draft.valid_from = time_arg(args, "valid_from")?;
            draft.valid_to = time_arg(args, "valid_to")?;
            draft.replaces = opt(args, "replaces")?.map(str::to_string);
            let saved = store
                .remember(draft, now)?
                .ok_or_else(|| "Nothing was saved.".to_string())?;
            render(json!({"saved": memory_json(&saved)}))
        }
        "forget" => forget(ctx.config_dir, &store, required(args, "memory")?),
        "recall_memory" => {
            let query = Query {
                text: opt(args, "query")?.unwrap_or("").to_string(),
                valid_at: time_arg(args, "valid_at")?,
                known_at: time_arg(args, "known_at")?,
                include_history: flag(args, "include_history")?,
            };
            let mut memories = store.query(&query, now)?;
            if !memories.is_empty() {
                Hidden::read(ctx.config_dir, &store, now).retain(&mut memories);
            }
            let mut out: Vec<Value> = memories.iter().take(20).map(memory_json).collect();
            let legacy = legacy_entries(ctx.config_dir);
            let q = query.text.to_lowercase();
            if query.valid_at.is_none() && query.known_at.is_none() {
                for entry in legacy {
                    if out.len() >= 20 {
                        break;
                    }
                    if q.is_empty() || entry.text.to_lowercase().contains(&q) {
                        out.push(json!({"id": entry.id, "content": mask(&entry.text)}));
                    }
                }
            }
            Ok(crate::tools::fence::fence(
                "memory",
                &render(json!({"memories": out}))?,
            ))
        }
        "pulse_read" => {
            let items = pulse(ctx.config_dir, args, ctx.now_ms)?;
            Ok(crate::tools::fence::fence(
                "pulse",
                &render(json!({"items": items}))?,
            ))
        }
        "follow_up" => match required(args, "action")? {
            "create" => {
                let text = required(args, "text")?;
                let mut due = time_arg(args, "due_at")?;
                if let Some(minutes) = args.get("in_minutes").filter(|v| !v.is_null()) {
                    if due.is_some() {
                        return Err("Use either due_at or in_minutes.".into());
                    }
                    let minutes = minutes
                        .as_i64()
                        .filter(|m| (1..=525_600).contains(m))
                        .ok_or_else(|| "`in_minutes` must be between 1 and 525600".to_string())?;
                    due = Some(now + minutes * 60_000);
                }
                let f =
                    store.add_followup(text, due, &caller.sources, opt(args, "memory_id")?, now)?;
                render(json!({"follow_up": followup_json(&f, now)}))
            }
            "list" => {
                let followups = store.followups(false)?;
                let mut drafts = store.local_drafts()?;
                if !drafts.is_empty() {
                    Hidden::read(ctx.config_dir, &store, now).retain_drafts(&mut drafts);
                }
                let body = render(json!({
                    "follow_ups": followups.iter().map(|f| followup_json(f, now)).collect::<Vec<_>>(),
                    "local_drafts": drafts.iter().map(|d| json!({
                        "id": d.id,
                        "content": mask(&d.content),
                        "local_only": true
                    })).collect::<Vec<_>>()
                }))?;
                Ok(crate::tools::fence::fence("memory", &body))
            }
            "complete" => {
                let f = store.close_followup(required(args, "id")?, "done")?;
                render(json!({"follow_up": followup_json(&f, now)}))
            }
            "cancel" => {
                let f = store.close_followup(required(args, "id")?, "cancelled")?;
                render(json!({"follow_up": followup_json(&f, now)}))
            }
            other => Err(format!("unknown follow-up action `{other}`")),
        },
        _ => Err(format!("unknown memory tool `{name}`")),
    }
}

fn clip(text: &str, max: usize) -> String {
    mask(text).chars().take(max).collect()
}

fn pulse(dir: &Path, args: &Value, now: u64) -> Result<Vec<Value>, String> {
    let path = dir.join("updates.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not read Pulse: {e}")),
    };
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut cards: Vec<UpdateCard> =
        serde_json::from_str(&raw).map_err(|e| format!("Could not read Pulse: {e}"))?;
    let query = opt(args, "query")?.unwrap_or("").to_lowercase();
    let unread = flag(args, "unread_only")?;
    let limit = match args.get("limit").filter(|v| !v.is_null()) {
        None => 10,
        Some(v) => {
            v.as_u64()
                .filter(|n| (1..=30).contains(n))
                .ok_or_else(|| "`limit` must be between 1 and 30".to_string())? as usize
        }
    };
    cards.sort_by_key(|c| std::cmp::Reverse(c.created_at));
    Ok(cards
        .into_iter()
        .filter(|c| {
            nyx_core::pulse::pulse_visible(c, now) && c.expires_at.is_none_or(|end| end > now)
        })
        .filter(|c| !unread || c.status == UpdateStatus::Unread)
        .filter(|c| {
            query.is_empty()
                || format!(
                    "{} {} {}",
                    c.title,
                    c.body.as_deref().unwrap_or(""),
                    c.details.as_deref().unwrap_or("")
                )
                .to_lowercase()
                .contains(&query)
        })
        .take(limit)
        .map(|c| {
            json!({
                "id": c.id,
                "kind": c.kind,
                "title": clip(&c.title, 300),
                "body": c.body.as_deref().map(|s| clip(s, 1000)),
                "details": c.details.as_deref().map(|s| clip(s, 2000)),
                "created_at": format_time(c.created_at as i64),
                "status": c.status,
                "citations": c.citations
            })
        })
        .collect())
}

struct Legacy {
    id: String,
    text: String,
}

fn legacy_line(line: &str) -> String {
    let line = line.trim();
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    let bytes = line.as_bytes();
    if bytes.len() > 12
        && line.is_char_boundary(12)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && &line[10..12] == ": "
        && line[..4].bytes().all(|b| b.is_ascii_digit())
    {
        return line[12..].trim().to_string();
    }
    line.to_string()
}

fn legacy_files(dir: &Path) -> [std::path::PathBuf; 2] {
    [
        dir.join("memory").join("MEMORY.md"),
        dir.join("memory").join("USER.md"),
    ]
}

fn legacy_entries(dir: &Path) -> Vec<Legacy> {
    let mut out = Vec::new();
    if dir.join("amr").is_dir() {
        let amr = crate::memory::amr_store_at(dir);
        for node in amr.recallable().0 {
            out.push(Legacy {
                id: format!("amr:{}", node.id),
                text: node.body,
            });
        }
    }
    for (i, path) in legacy_files(dir).iter().enumerate() {
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file()) {
            if let Ok(text) = std::fs::read_to_string(path) {
                // The generated USER.md only displays the cards above and may
                // still list one that was forgotten or paused since.
                if i == 1
                    && text.starts_with(nyx_core::amr::USER_MD_HEAD)
                    && dir.join("amr").is_dir()
                {
                    continue;
                }
                for line in text.lines() {
                    let content = legacy_line(line);
                    if !content.is_empty() && !content.starts_with('#') {
                        let digest: String = sha2::Sha256::digest(normalize(&content).as_bytes())
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect();
                        let id = format!("legacy:{i}:{digest}");
                        if !out.iter().any(|entry| entry.id == id) {
                            out.push(Legacy { id, text: content });
                        }
                    }
                }
            }
        }
    }
    out
}

fn forget(dir: &Path, store: &Store<'_>, selector: &str) -> Result<String, String> {
    let legacy = legacy_entries(dir);
    let selected_legacy = legacy.iter().find(|e| e.id == selector);
    if selector.starts_with("legacy:") && selected_legacy.is_none() {
        return Err(
            "This memory id is no longer available. Read the memories again and choose one.".into(),
        );
    }
    let temporal_selector = selected_legacy.map_or(selector, |e| e.text.as_str());
    let removed = store.forget(temporal_selector)?;
    let mut targets: BTreeSet<String> = removed.contents.iter().map(|c| normalize(c)).collect();

    if removed.removed.is_empty() {
        if let Some(e) = selected_legacy {
            targets.insert(normalize(&e.text));
        } else {
            let q = normalize(selector);
            let exact: BTreeSet<String> = legacy
                .iter()
                .map(|e| normalize(&e.text))
                .filter(|t| *t == q)
                .collect();
            if !exact.is_empty() {
                targets = exact;
            } else {
                let partial: Vec<&Legacy> = legacy
                    .iter()
                    .filter(|e| normalize(&e.text).contains(&q))
                    .collect();
                let distinct: BTreeSet<String> =
                    partial.iter().map(|e| normalize(&e.text)).collect();
                if distinct.len() > 1 {
                    let choices = partial
                        .iter()
                        .take(10)
                        .map(|e| format!("{}: {}", e.id, mask(&e.text)))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(format!("several memories match; choose an id. {choices}"));
                }
                targets = distinct;
            }
        }
    }

    let mut legacy_removed = 0;
    if !targets.is_empty() {
        if dir.join("amr").is_dir() {
            let amr = crate::memory::amr_store_at(dir);
            for node in amr.recallable().0 {
                if targets.contains(&normalize(&node.body)) {
                    amr.forget(&node.id).map_err(|e| e.to_string())?;
                    legacy_removed += 1;
                }
            }
        }
        for path in legacy_files(dir) {
            if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file()) {
                continue;
            }
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let mut kept = String::new();
            let mut changed = false;
            for line in text.split_inclusive('\n') {
                if targets.contains(&normalize(&legacy_line(line))) {
                    changed = true;
                    legacy_removed += 1;
                } else {
                    kept.push_str(line);
                }
            }
            if changed {
                std::fs::write(&path, kept).map_err(|e| e.to_string())?;
            }
        }
        store.record_forgotten(&targets.iter().cloned().collect::<Vec<_>>())?;
    }
    if removed.removed.is_empty() && legacy_removed == 0 {
        return render(json!({"forgotten": 0, "message": "No matching memory was found."}));
    }
    render(json!({
        "forgotten": removed.removed.len() + legacy_removed,
        "memory_ids": removed.removed,
        "legacy_entries": legacy_removed
    }))
}

/// One memory extracted by the background reflection model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectedMemory {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub aspect_type: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub source_turns: Vec<u32>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub derived_from: Vec<String>,
}

fn background_enabled(dir: &Path) -> bool {
    crate::memory::memory_writes_at(dir)
        && !nyx_core::learn::store::paused(dir)
        && !nyx_core::learn::hub::paused()
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 3)
        .map(str::to_string)
        .collect()
}

fn best_source(text: &str, session: &str, exchanges: &[Exchange]) -> Option<String> {
    let wanted = tokens(text);
    exchanges
        .iter()
        .filter(|e| e.safe && !e.user.is_empty())
        .filter_map(|e| {
            let score = tokens(&e.user).intersection(&wanted).count();
            (score > 0).then_some((score, e.turn))
        })
        .max()
        .map(|(_, turn)| format!("chat:{session}#{turn}"))
}

fn local_fact(user: &str) -> Option<String> {
    use nyx_core::text_quality::{
        classify_sensitivity, contains_tier_a, evaluate_with, is_transient_memory, QualityVerdict,
        Sensitivity, Surface,
    };
    let text = user.trim();
    let lower = text.to_lowercase();
    if text.is_empty()
        || text.ends_with('?')
        || lower.starts_with("forget ")
        || lower.starts_with("please forget ")
        || lower.contains("don't remember")
        || lower.contains("do not remember")
        || nyx_core::amr::unsafe_to_learn(text).is_some()
        || contains_tier_a(text)
        || classify_sensitivity(text) == Sensitivity::PersonalSensitive
        || is_transient_memory(text)
        || nyx_core::learn_notes::is_noisy_chat_chatter(text)
    {
        return None;
    }
    let candidate = if let Some(note) = nyx_core::learn_notes::note_from_message(text) {
        if note.file == nyx_core::learn_notes::NoteFile::Soul {
            return None;
        }
        note.text
    } else if text.chars().count() <= 200 && !text.contains('\n') {
        let lasting = [
            "i live in ",
            "my favorite ",
            "my favourite ",
            "my timezone is ",
            "always use ",
            "never use ",
        ]
        .iter()
        .any(|p| lower.starts_with(p));
        if !lasting {
            return None;
        }
        text.to_string()
    } else {
        return None;
    };
    if contains_tier_a(&candidate)
        || classify_sensitivity(&candidate) == Sensitivity::PersonalSensitive
    {
        return None;
    }
    match evaluate_with(Surface::MemoryCard, &candidate, &[text], false) {
        QualityVerdict::Accept { .. } => Some(candidate),
        QualityVerdict::Reject(_) => None,
    }
}

fn has_time_bound(text: &str) -> bool {
    let lower = format!(
        " {} ",
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    );
    [
        "today",
        "tonight",
        "tomorrow",
        "yesterday",
        "this morning",
        "this afternoon",
        "this evening",
        "this week",
        "this weekend",
        "this month",
        "right now",
        "currently",
        "temporarily",
        "for now",
        "at the moment",
        "until",
    ]
    .iter()
    .any(|p| lower.contains(&format!(" {p} ")))
}

/// Store new user statements and model reflections, then consolidate locally.
#[cfg(test)]
pub(crate) fn reflect(
    dir: &Path,
    session: &str,
    exchanges: &[Exchange],
    output: &crate::dialogue_reflect::DialogueReflectOutput,
    now: u64,
) -> Result<(), String> {
    let generation = Store::at(dir).wipe_generation()?;
    reflect_since(dir, session, exchanges, output, now, &generation)
}

pub(crate) fn wipe_generation(dir: &Path) -> Result<String, String> {
    Store::at(dir).wipe_generation()
}

pub(crate) fn reflect_since(
    dir: &Path,
    session: &str,
    exchanges: &[Exchange],
    output: &crate::dialogue_reflect::DialogueReflectOutput,
    now: u64,
    generation: &str,
) -> Result<(), String> {
    if crate::scratch::is_scratch(session) || !background_enabled(dir) {
        return Ok(());
    }
    if Store::at(dir).wipe_generation()? != generation {
        return Ok(());
    }
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    let now = now as i64;
    let messages: Vec<(u32, &str)> = exchanges
        .iter()
        .map(|ex| (ex.turn, ex.user.as_str()))
        .collect();
    store.resolve_pending_wipe(session, &messages)?;
    let mut fresh = Vec::new();
    for ex in exchanges {
        if !ex.safe || ex.user.trim().is_empty() {
            continue;
        }
        let source = format!("chat:{session}#{}", ex.turn);
        if !store.is_processed(&source)?
            && !store.is_forgotten("", std::slice::from_ref(&source))?
        {
            fresh.push((source, ex));
        }
    }
    let history = store.query(
        &Query {
            include_history: true,
            ..Query::default()
        },
        now,
    )?;
    let explicit_sources: BTreeSet<String> = history
        .iter()
        .filter(|m| m.explicit)
        .flat_map(Memory::sources)
        .collect();
    let fresh_ids: BTreeSet<String> = fresh.iter().map(|(s, _)| s.clone()).collect();

    let save = |mut draft: Draft| -> Result<(), String> {
        draft.wipe_generation = Some(generation.to_string());
        match store.remember(draft, now) {
            Ok(_) => Ok(()),
            // Invalid or unsafe model output is dropped; storage errors stop the pass.
            Err(e)
                if e.starts_with("nothing was saved")
                    || e.starts_with("memory text")
                    || e.starts_with("valid_to")
                    || e.starts_with("source memory")
                    || e.starts_with("private memory") =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        }
    };

    let mut modeled: BTreeSet<String> = BTreeSet::new();
    for item in output.temporal_memories.iter().take(12) {
        let sources: Vec<String> = item
            .source_turns
            .iter()
            .map(|turn| format!("chat:{session}#{turn}"))
            .collect();
        if sources.is_empty() || sources.iter().any(|s| !fresh_ids.contains(s)) {
            continue;
        }
        if sources.iter().any(|s| explicit_sources.contains(s)) {
            continue;
        }
        let cited_texts: Vec<&str> = fresh
            .iter()
            .filter(|(s, _)| sources.contains(s))
            .map(|(_, e)| e.user.as_str())
            .collect();
        if cited_texts.iter().any(|s| {
            nyx_core::text_quality::contains_tier_a_secret(s)
                || nyx_core::text_quality::classify_sensitivity(s)
                    == nyx_core::text_quality::Sensitivity::PersonalSensitive
        }) {
            continue;
        }
        let parse = |v: &Option<String>| -> Result<Option<i64>, String> {
            v.as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(parse_time)
                .transpose()
        };
        let (Ok(valid_from), Ok(valid_to)) = (parse(&item.valid_from), parse(&item.valid_to))
        else {
            continue;
        };
        let Ok(content) = check_text(&item.content) else {
            continue;
        };
        if nyx_core::text_quality::contains_tier_a(&content)
            || nyx_core::text_quality::classify_sensitivity(&content)
                == nyx_core::text_quality::Sensitivity::PersonalSensitive
            || (!item.topic.trim().is_empty()
                && (nyx_core::text_quality::contains_tier_a(&item.topic)
                    || nyx_core::text_quality::classify_sensitivity(&item.topic)
                        == nyx_core::text_quality::Sensitivity::PersonalSensitive))
            || !matches!(
                nyx_core::text_quality::evaluate_with(
                    nyx_core::text_quality::Surface::MemoryCard,
                    &content,
                    &cited_texts,
                    false,
                ),
                nyx_core::text_quality::QualityVerdict::Accept { .. }
            )
        {
            continue;
        }
        let mut draft = Draft::new(content, sources.clone());
        draft.aspect = Aspect::parse(&item.aspect_type).ok();
        draft.topic = (!item.topic.trim().is_empty()).then(|| item.topic.clone());
        draft.valid_from = valid_from;
        draft.valid_to = valid_to;
        draft.derived_from = item.derived_from.clone();
        // A temporary statement by the user stays temporary even if the model
        // describes it as a permanent fact.
        let source_text = cited_texts.first().copied().unwrap_or("");
        if draft.aspect != Some(Aspect::Event)
            && draft.valid_to.is_none()
            && has_time_bound(source_text)
        {
            draft.aspect = Some(Aspect::Event);
            // Reuse the source wording's bounds without storing the raw message.
            let (start, end) = nyx_core::temporal_memory::temporary_bounds(source_text, now)
                .unwrap_or((now, now + nyx_core::temporal_memory::DAY_MS));
            draft.valid_from = draft.valid_from.or(Some(start));
            draft.valid_to = Some(end);
        }
        modeled.extend(sources);
        save(draft)?;
    }

    for (source, ex) in &fresh {
        if explicit_sources.contains(source) || modeled.contains(source) {
            continue;
        }
        if let Some(content) = local_fact(&ex.user) {
            let mut draft = Draft::new(content.clone(), vec![source.clone()]);
            if content.starts_with("Prefers ")
                || content.starts_with("Likes ")
                || content.starts_with("Loves ")
                || content.starts_with("Dislikes ")
            {
                draft.aspect = Some(Aspect::Preference);
            }
            save(draft)?;
        }
    }

    let fresh_exchanges: Vec<&Exchange> = fresh.iter().map(|(_, e)| *e).collect();
    let mut candidates: Vec<(String, Option<String>, Option<Aspect>)> = Vec::new();
    for card in &output.memory_cards {
        let aspect = match card.category.to_ascii_lowercase().as_str() {
            "preference" | "preferences" => Some(Aspect::Preference),
            "event" | "events" => Some(Aspect::Event),
            "goal" | "goals" => Some(Aspect::Goal),
            _ => None,
        };
        candidates.push((card.summary.clone(), None, aspect));
    }
    for update in &output.personal_updates {
        if update.confidence + f32::EPSILON >= nyx_core::amr::REFLECT_MIN_CONFIDENCE {
            let topic = (!update.slot_key.is_empty()).then(|| format!("user:{}", update.slot_key));
            candidates.push((update.summary.clone(), topic, None));
        }
    }
    for (content, topic, aspect) in candidates {
        let Some(source) = best_source(&content, session, exchanges) else {
            continue;
        };
        if !fresh_ids.contains(&source)
            || explicit_sources.contains(&source)
            || modeled.contains(&source)
        {
            continue;
        }
        let Some(ex) = fresh_exchanges
            .iter()
            .find(|e| format!("chat:{session}#{}", e.turn) == source)
        else {
            continue;
        };
        // The local rule already stored this turn's statement.
        if local_fact(&ex.user).is_some() {
            continue;
        }
        if nyx_core::text_quality::contains_tier_a_secret(&ex.user)
            || nyx_core::text_quality::classify_sensitivity(&ex.user)
                == nyx_core::text_quality::Sensitivity::PersonalSensitive
            || nyx_core::text_quality::contains_tier_a(&content)
            || nyx_core::text_quality::classify_sensitivity(&content)
                == nyx_core::text_quality::Sensitivity::PersonalSensitive
            || topic.as_deref().is_some_and(|t| {
                nyx_core::text_quality::contains_tier_a(t)
                    || nyx_core::text_quality::classify_sensitivity(t)
                        == nyx_core::text_quality::Sensitivity::PersonalSensitive
            })
            || !matches!(
                nyx_core::text_quality::evaluate_with(
                    nyx_core::text_quality::Surface::MemoryCard,
                    &content,
                    &[ex.user.as_str()],
                    false,
                ),
                nyx_core::text_quality::QualityVerdict::Accept { .. }
            )
        {
            continue;
        }
        let mut draft = Draft::new(content, vec![source]);
        draft.topic = topic;
        draft.aspect = aspect;
        if has_time_bound(&ex.user) && draft.aspect != Some(Aspect::Event) {
            let (start, end) = nyx_core::temporal_memory::temporary_bounds(&ex.user, now)
                .unwrap_or((now, now + nyx_core::temporal_memory::DAY_MS));
            draft.aspect = Some(Aspect::Event);
            draft.valid_from = Some(start);
            draft.valid_to = Some(end);
        }
        save(draft)?;
    }
    store.mark_processed(&fresh.into_iter().map(|(s, _)| s).collect::<Vec<_>>())?;
    maintain(dir, now as u64)
}

/// Pending local follow-ups that are due and safe for proactive outreach,
/// along with their stable due timestamp (when set).
pub fn due_followups_with_due(dir: &Path, now: u64) -> Vec<(String, Option<u64>)> {
    if !background_enabled(dir) {
        return Vec::new();
    }
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    if !store.exists() {
        return Vec::new();
    }
    store
        .followups(false)
        .unwrap_or_default()
        .into_iter()
        .filter(|f| {
            let due = f.due_at.is_some_and(|d| d <= now as i64)
                || (f.due_at.is_none() && nyx_core::text_quality::has_time_bound_hint(&f.text));
            due && matches!(
                nyx_core::text_quality::evaluate(
                    nyx_core::text_quality::Surface::ProactiveOutreach,
                    &f.text,
                ),
                nyx_core::text_quality::QualityVerdict::Accept { .. }
            )
        })
        .map(|f| (mask(&f.text), f.due_at.map(|d| d.max(0) as u64)))
        .collect()
}

/// Pending local follow-ups that are due, for proactive conversation starters.
pub fn due_followups(dir: &Path, now: u64) -> Vec<String> {
    due_followups_with_due(dir, now)
        .into_iter()
        .map(|(text, _)| text)
        .collect()
}

/// Consolidate memory and prepare private drafts. No external actions run here.
pub fn maintain(dir: &Path, now: u64) -> Result<(), String> {
    if !background_enabled(dir) {
        return Ok(());
    }
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    if !store.exists() {
        return Ok(());
    }
    store.consolidate(now as i64)?;
    store.prepare_drafts(now as i64)?;
    Ok(())
}

/// Clear temporal memory when the user confirms a Personal wipe.
pub fn wipe(dir: &Path) -> Result<usize, String> {
    let vault = LearnedVault::new(dir);
    let mut previous = Vec::new();
    let mut pending: std::collections::BTreeMap<String, (u32, Vec<String>)> =
        std::collections::BTreeMap::new();
    if dir == crate::perm::config_dir() {
        let mut counts = std::collections::BTreeMap::new();
        let mut open = BTreeSet::new();
        for info in crate::session::list_sessions() {
            let turns = crate::session::transcript_pairs(&info)
                .iter()
                .filter(|(role, _)| role == "user")
                .count();
            for turn in 1..=turns {
                previous.push(format!("chat:{}#{turn}", info.id));
            }
            if crate::session::turn_is_open(&info) {
                open.insert(info.id.clone());
            }
            counts.insert(info.id, turns);
        }
        // An active turn may not have been saved yet.
        let active = ACTIVE_TURNS.lock().unwrap_or_else(|e| e.into_inner());
        for turn in active.iter() {
            if open.contains(&turn.session) {
                continue;
            }
            let saved = counts.get(&turn.session).copied().unwrap_or(0);
            pending
                .entry(turn.session.clone())
                .or_insert_with(|| ((saved + 1) as u32, Vec::new()))
                .1
                .push(turn.user_digest.clone());
        }
    }
    let pending: Vec<_> = pending
        .into_iter()
        .map(|(session, (turn, digests))| (session, turn, digests))
        .collect();
    Store::at(dir)
        .with_sealer(&vault)
        .wipe_with_pending(&previous, &pending)
}

/// The topic a Personal card's copy is stored under.
fn card_topic(node: &nyx_core::amr::Node) -> Option<String> {
    nyx_core::amr::node_slot_key(node).map(|key| normalize(&format!("user:{key}")))
}

/// The texts and topics that tie temporal memories to Personal cards.
#[derive(Default)]
struct CardKeys {
    texts: BTreeSet<String>,
    topics: BTreeSet<String>,
}

impl CardKeys {
    fn of(nodes: &[nyx_core::amr::Node]) -> Self {
        let mut keys = Self::default();
        for node in nodes {
            let text = normalize(&node.body);
            if !text.is_empty() {
                keys.texts.insert(text);
            }
            keys.topics.extend(card_topic(node));
        }
        keys
    }

    fn matches(&self, m: &Memory) -> bool {
        self.texts.contains(&normalize(&m.content))
            || (!m.topic.is_empty() && self.topics.contains(&m.topic))
    }
}

/// Memories whose Personal card is forgotten, paused or edited away. Read
/// from the cards each time, so Undo and resume bring them back.
#[derive(Default)]
struct Hidden {
    keys: CardKeys,
    ids: BTreeSet<String>,
    /// The words of every hidden memory, for copies inside longer text.
    quoted: BTreeSet<String>,
}

impl Hidden {
    fn read(dir: &Path, store: &Store<'_>, now: i64) -> Self {
        if !dir.join("amr").is_dir() {
            return Self::default();
        }
        let (aside, in_use) = crate::memory::amr_store_at(dir).cards_set_aside();
        if aside.is_empty() {
            return Self::default();
        }
        let mut keys = CardKeys::of(&aside);
        let kept = CardKeys::of(&in_use);
        keys.texts.retain(|t| !kept.texts.contains(t));
        keys.topics.retain(|t| !kept.topics.contains(t));
        let mut hidden = Self {
            quoted: keys.texts.clone(),
            keys,
            ..Self::default()
        };
        let history = Query {
            include_history: true,
            ..Query::default()
        };
        for m in store.query(&history, now).unwrap_or_default() {
            if !m.derived && hidden.keys.matches(&m) {
                hidden.quoted.insert(normalize(&m.content));
                hidden.ids.insert(m.id);
            }
        }
        hidden
    }

    fn quotes(&self, text: &str) -> bool {
        if self.quoted.is_empty() {
            return false;
        }
        let text = normalize(text);
        self.quoted.iter().any(|q| text.contains(q.as_str()))
    }

    fn hides(&self, m: &Memory) -> bool {
        if m.derived {
            return self.quotes(&m.content);
        }
        self.ids.contains(&m.id)
    }

    fn retain(&self, memories: &mut Vec<Memory>) {
        memories.retain(|m| !self.hides(m));
    }

    fn retain_drafts(&self, drafts: &mut Vec<LocalDraft>) {
        drafts.retain(|d| !self.ids.contains(&d.target) && !self.quotes(&d.content));
    }
}

/// Give the temporal copy of an edited Personal card the user's new words.
/// `old` is the card before the edit. Returns how many memories changed.
pub fn edit_card(
    dir: &Path,
    old: &nyx_core::amr::Node,
    text: &str,
    now: u64,
) -> Result<usize, String> {
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    if !store.exists() || normalize(&old.body) == normalize(text) {
        return Ok(0);
    }
    let now = now as i64;
    let keys = CardKeys::of(std::slice::from_ref(old));
    let current = store.query(&Query::default(), now)?;
    let mut changed = 0;
    for m in current.iter().filter(|m| !m.derived && keys.matches(m)) {
        let mut draft = Draft::new(text, m.sources());
        draft.explicit = true;
        draft.aspect = Some(m.aspect_type);
        draft.private_sensitive = m.is_private_sensitive();
        draft.topic = card_topic(old).or_else(|| (!m.topic.is_empty()).then(|| m.topic.clone()));
        draft.replaces = Some(m.id.clone());
        if m.temporary {
            draft.valid_to = m.valid_to;
        }
        match store.remember(draft, now) {
            Ok(Some(_)) => changed += 1,
            Ok(None) => {}
            // Words this store refuses stay on the card alone; the old copy
            // is hidden because the edit replaced its card.
            Err(e) if e.starts_with("nothing was saved") || e.starts_with("memory text") => {}
            Err(e) => return Err(e),
        }
    }
    Ok(changed)
}

/// Current memories matching `query` (all of them when it is empty), as
/// `(text, saved at)`, for `/recall` and the Personal export.
pub fn saved_facts(dir: &Path, query: &str, now: u64) -> Result<Vec<(String, String)>, String> {
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    if !store.exists() {
        return Ok(Vec::new());
    }
    let now = now as i64;
    let mut memories = store.query(
        &Query {
            text: query.to_string(),
            ..Query::default()
        },
        now,
    )?;
    memories.retain(|m| !m.derived);
    if !memories.is_empty() {
        Hidden::read(dir, &store, now).retain(&mut memories);
    }
    Ok(memories
        .into_iter()
        .map(|m| (m.content, format_time(m.recorded_at)))
        .collect())
}

/// Memories `/forget <topic>` removes: those that mention the topic, past
/// ones too, and the copies of the cards in `cards` that go with them.
fn topic_matches(
    store: &Store<'_>,
    topic: &str,
    cards: &[nyx_core::amr::Node],
) -> Result<Vec<Memory>, String> {
    if topic.trim().is_empty() || !store.exists() {
        return Ok(Vec::new());
    }
    let keys = CardKeys::of(cards);
    let history = store.query(
        &Query {
            include_history: true,
            ..Query::default()
        },
        nyx_core::now_ms() as i64,
    )?;
    let mut seen = BTreeSet::new();
    Ok(history
        .into_iter()
        .filter(|m| !m.derived && m.recorded_to.is_none())
        .filter(|m| {
            keys.matches(m)
                || m.content
                    .lines()
                    .any(|l| nyx_core::redact::mentions_topic(l, topic))
        })
        .filter(|m| seen.insert(normalize(&m.content)))
        .collect())
}

/// The texts [`forget_topic`] would remove, without changing anything.
pub fn facts_about(
    dir: &Path,
    topic: &str,
    cards: &[nyx_core::amr::Node],
) -> Result<Vec<String>, String> {
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    Ok(topic_matches(&store, topic, cards)?
        .into_iter()
        .map(|m| m.content)
        .collect())
}

/// Delete the memories [`facts_about`] lists. Returns how many went.
pub fn forget_topic(
    dir: &Path,
    topic: &str,
    cards: &[nyx_core::amr::Node],
) -> Result<usize, String> {
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    let mut gone = 0;
    for m in topic_matches(&store, topic, cards)? {
        if !store.forget(&m.id)?.removed.is_empty() {
            gone += 1;
        }
    }
    Ok(gone)
}

/// Drop the turns a wipe or a forget covered, so no reflection reads them
/// again. `chats` holds each session id with its exchanges.
pub(crate) fn drop_forgotten_turns(
    dir: &Path,
    chats: &mut [(&str, &mut Vec<Exchange>)],
) -> Result<(), String> {
    let store = Store::at(dir);
    if !store.exists() {
        return Ok(());
    }
    let wiped = !store.wipe_generation()?.is_empty();
    let mut sources = Vec::new();
    for (session, exchanges) in chats.iter() {
        if wiped {
            let messages: Vec<(u32, &str)> = exchanges
                .iter()
                .map(|ex| (ex.turn, ex.user.as_str()))
                .collect();
            store.resolve_pending_wipe(session, &messages)?;
        }
        sources.extend(
            exchanges
                .iter()
                .map(|ex| format!("chat:{session}#{}", ex.turn)),
        );
    }
    let forgotten = store.forgotten_sources(&sources)?;
    if forgotten.is_empty() {
        return Ok(());
    }
    for (session, exchanges) in chats.iter_mut() {
        exchanges.retain(|ex| !forgotten.contains(&format!("chat:{session}#{}", ex.turn)));
    }
    Ok(())
}

/// Remove forgotten content from a reflection before any legacy store sees it.
pub(crate) fn filter_forgotten(
    dir: &Path,
    output: &mut crate::dialogue_reflect::DialogueReflectOutput,
) {
    let vault = LearnedVault::new(dir);
    let store = Store::at(dir).with_sealer(&vault);
    if !store.exists() {
        return;
    }
    let forgotten = |text: &str| store.is_forgotten(text, &[]).unwrap_or(true);
    output.personal_updates.retain(|u| !forgotten(&u.summary));
    output.memory_cards.retain(|c| !forgotten(&c.summary));
    output.open_loops.retain(|o| !forgotten(&o.summary));
    output.temporal_memories.retain(|m| !forgotten(&m.content));
}

/// Current memories, due follow-ups, and local drafts for the chat prompt.
pub(crate) fn injection(user_text: &str) -> Vec<String> {
    let dir = crate::perm::config_dir();
    let vault = LearnedVault::new(&dir);
    let store = Store::at(&dir).with_sealer(&vault);
    if !store.exists() {
        return Vec::new();
    }
    let now = nyx_core::now_ms() as i64;
    let mut out = Vec::new();
    let mut bytes = 0;
    let mut push = |line: String| {
        let line = mask(&line);
        if bytes + line.len() <= 1600 {
            bytes += line.len();
            out.push(line);
        }
    };
    let allow_private = nyx_core::text_quality::explicit_private_recall_ask(user_text);
    let text_privacy_ok = |text: &str| {
        !nyx_core::text_quality::contains_tier_a_secret(text)
            && (allow_private
                || nyx_core::text_quality::classify_sensitivity(text)
                    != nyx_core::text_quality::Sensitivity::PersonalSensitive)
    };
    for f in store.followups(false).unwrap_or_default() {
        if f.due_at.is_none_or(|d| d <= now) && text_privacy_ok(&f.text) {
            push(format!("Follow-up [{}]: {}", f.id, f.text));
        }
    }
    let privacy_ok = |m: &Memory| {
        !nyx_core::text_quality::contains_tier_a_secret(&m.content)
            && (allow_private || !m.is_private_sensitive())
    };
    let all = store.query(&Query::default(), now).unwrap_or_default();
    let matching = store
        .query(
            &Query {
                text: user_text.to_string(),
                ..Query::default()
            },
            now,
        )
        .unwrap_or_default();
    let mut drafts = store.local_drafts().unwrap_or_default();
    let hidden = if all.is_empty() && drafts.is_empty() {
        Hidden::default()
    } else {
        Hidden::read(&dir, &store, now)
    };
    hidden.retain_drafts(&mut drafts);
    let privacy_ok = |m: &Memory| privacy_ok(m) && !hidden.hides(m);
    let mut chosen: Vec<&Memory> = matching
        .iter()
        .filter(|m| !m.derived && privacy_ok(m))
        .collect();
    // Explicit memories join ordinary turns only when not private:sensitive.
    // Private ones wait for an explicit recall ask.
    for m in all
        .iter()
        .filter(|m| !m.derived && m.explicit && privacy_ok(m))
    {
        if !chosen.iter().any(|c| c.id == m.id) {
            chosen.push(m);
        }
    }
    for m in chosen.into_iter().take(8) {
        let bounds = match m.valid_to {
            Some(end) => format!(
                " (valid {} until {})",
                format_time(m.valid_from),
                format_time(end)
            ),
            None => String::new(),
        };
        push(format!("Memory [{}]{}: {}", m.id, bounds, m.content));
    }
    for d in drafts.into_iter().take(2) {
        if text_privacy_ok(&d.content) {
            push(format!(
                "Local draft (not sent): {}",
                d.content.replace('\n', " ")
            ));
        }
    }
    out
}

#[cfg(test)]
#[path = "temporal_memory_tests.rs"]
mod tests;
