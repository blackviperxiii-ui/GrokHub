//! Read-only Command Centre lookup for a Code turn.
//!
//! The board id is the active project's saved [`ProjectBoard`]. The model
//! never passes a database or data source id.

#[cfg(test)]
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use nyx_core::board_watch::{ProjectBoard, WatchConfig};
use nyx_core::ProjectKind;
use serde_json::{json, Value};

use super::ToolOutput;

pub const NAME: &str = "board_cards";
/// Tool result when this project has no saved board.
pub const NO_BOARD: &str = "No board is configured";
/// Last sentence on a failed Notion query that named some other collection.
pub const QUERY_HINT: &str = "Use board_cards to read the board.";

const QUERY: &str = "notion-query-data-sources";
const SEARCH: &str = "notion-search";
const FETCH: &str = "notion-fetch";
const KEYS: &[&str] = &["assigned", "status", "order", "with_body", "title"];

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Read cards from the configured Command Centre board. Read only. Filters by assignee, status, or order. Does not take a database id.",
        "parameters": {
            "type": "object",
            "properties": {
                "assigned": {
                    "type": "string",
                    "description": "Assignee value to keep, such as Nyx."
                },
                "status": {
                    "type": "string",
                    "description": "Status value to keep, such as Ready."
                },
                "order": {
                    "type": "number",
                    "description": "Board Order value to keep, such as 0.09."
                },
                "with_body": {
                    "type": "boolean",
                    "description": "When true, each row also includes the card body."
                }
            },
            "additionalProperties": false
        }
    })
}

/// True when the Notion MCP connector is currently connected.
pub fn notion_connected() -> bool {
    crate::mcp::connected_service_names()
        .iter()
        .any(|s| s.eq_ignore_ascii_case("notion"))
}

/// True when the goal names a board card: "card" with "board" / "command
/// center" / "command centre", or an Order like `0.09`.
pub fn names_board_card(ask: &str) -> bool {
    let low = ask.to_ascii_lowercase();
    let card = has_word(&low, "card");
    let board =
        has_word(&low, "board") || low.contains("command center") || low.contains("command centre");
    (card && board) || has_order_token(&low)
}

/// Saved board for the project whose folder is `workspace`.
///
/// When the chat has no project folder (or the folder isn't linked to a
/// board), falls back to the single distinct saved Notion board. Several
/// saved boards without a clear workspace match leave this as `None`; call
/// [`board_choice_prompt`] for the one question to ask.
pub fn configured_board(workspace: &Path) -> Option<ProjectBoard> {
    #[cfg(test)]
    match override_board() {
        BoardOverride::None => return None,
        BoardOverride::Some(board) => return Some(*board),
        BoardOverride::Unset => {}
    }
    board_from_disk(workspace).or_else(single_saved_board)
}

/// When several saved boards exist and none match `workspace`, the one
/// question listing their project ids so the model (or person) can pick.
pub fn board_choice_prompt(workspace: &Path) -> Option<String> {
    if configured_board(workspace).is_some() {
        return None;
    }
    let boards = saved_boards_distinct();
    if boards.len() < 2 {
        return None;
    }
    let names: Vec<&str> = boards
        .iter()
        .map(|b| {
            let id = b.project_id.trim();
            if id.is_empty() {
                b.board_id.as_str()
            } else {
                id
            }
        })
        .collect();
    Some(format!("Which board should I use: {}?", names.join(", ")))
}

pub fn run(workspace: &Path, args: &Value) -> ToolOutput {
    if let Some(why) = unknown_argument(args) {
        return ToolOutput::err(why);
    }
    let assigned = opt_str(args, "assigned");
    let status = opt_str(args, "status");
    let title = opt_str(args, "title");
    let order = args.get("order").and_then(Value::as_f64);
    let with_body = args
        .get("with_body")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(board) = configured_board(workspace) else {
        if let Some(ask) = board_choice_prompt(workspace) {
            return ToolOutput::ok(ask);
        }
        return fallback_search(&*caller(), title, assigned, status, order, with_body);
    };
    query_board(
        &*caller(),
        &board,
        assigned,
        status,
        title,
        order,
        with_body,
    )
}

fn query_board(
    call: &dyn crate::board_notion::NotionCall,
    board: &ProjectBoard,
    assigned: Option<&str>,
    status: Option<&str>,
    title: Option<&str>,
    order: Option<f64>,
    with_body: bool,
) -> ToolOutput {
    let queried = match call.call(QUERY, &query_args(board, assigned, status)) {
        Ok(value) => value,
        Err(err) => return ToolOutput::err(err),
    };
    let rows = filter_rows(
        call, board, &queried, assigned, status, title, order, with_body,
    );
    match serde_json::to_string(&rows) {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err.to_string()),
    }
}

#[allow(clippy::too_many_arguments)]
fn filter_rows(
    call: &dyn crate::board_notion::NotionCall,
    board: &ProjectBoard,
    queried: &Value,
    assigned: Option<&str>,
    status: Option<&str>,
    title: Option<&str>,
    order: Option<f64>,
    with_body: bool,
) -> Vec<Value> {
    let title_low = title.map(|t| t.to_ascii_lowercase());
    let mut rows = Vec::new();
    for row in result_rows(queried) {
        if let Some(who) = assigned {
            let got = text_field(&row, &[&board.assignee_property, "Assigned", "assigned"]);
            if got != who {
                continue;
            }
        }
        if let Some(want) = status {
            let got = text_field(&row, &[&board.status_property, "Status", "status"]);
            if got != want {
                continue;
            }
        }
        if let Some(ref want) = title_low {
            let got = text_field(&row, &["Name", "title", "Title"]).to_ascii_lowercase();
            if !got.contains(want) {
                continue;
            }
        }
        if let Some(want) = order {
            let Some(got) = row
                .get("Order")
                .or_else(|| row.get("order"))
                .and_then(Value::as_f64)
            else {
                continue;
            };
            if (got - want).abs() > 1e-9 {
                continue;
            }
        }
        let body = with_body.then(|| card_body(call, &row));
        rows.push(card_row(board, &row, body));
    }
    rows
}

fn unwrap_notion_payload(raw: &Value) -> Value {
    if let Some(structured) = raw.get("structuredContent") {
        return structured.clone();
    }
    if let Some(text) = raw
        .get("content")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
    {
        return serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
    }
    raw.clone()
}

fn fallback_search(
    call: &dyn crate::board_notion::NotionCall,
    title: Option<&str>,
    assigned: Option<&str>,
    status: Option<&str>,
    order: Option<f64>,
    with_body: bool,
) -> ToolOutput {
    let first_raw = match call.call(
        SEARCH,
        &json!({
            "query": "Command Center",
            "query_type": "internal",
            "page_size": 25
        }),
    ) {
        Ok(value) => value,
        Err(_) => return ToolOutput::err(NO_BOARD),
    };
    let first_payload = unwrap_notion_payload(&first_raw);
    let boards = crate::board_notion::boards_from_search(&first_payload);
    if !boards.is_empty() {
        let pick = boards
            .iter()
            .find(|b| {
                let low = b.title.to_ascii_lowercase();
                low.contains("command center") || low.contains("command centre")
            })
            .unwrap_or(&boards[0]);
        let temp_board =
            ProjectBoard::notion("notion-fallback", &pick.id, assigned.unwrap_or("Nyx"));
        let queried = call.call(QUERY, &query_args(&temp_board, assigned, status));
        if let Ok(value) = queried {
            let rows = filter_rows(
                call,
                &temp_board,
                &value,
                assigned,
                status,
                title,
                order,
                with_body,
            );
            return match serde_json::to_string(&rows) {
                Ok(text) => ToolOutput::ok(text),
                Err(err) => ToolOutput::err(err.to_string()),
            };
        }
    }
    let query = title
        .map(str::to_string)
        .or_else(|| order.map(|o| format!("{o}")))
        .or_else(|| match (status, assigned) {
            (Some(s), Some(a)) => Some(format!("{s} {a}")),
            (Some(s), None) => Some(s.to_string()),
            (None, Some(a)) => Some(a.to_string()),
            (None, None) => None,
        })
        .unwrap_or_else(|| "Command Center".to_string());
    let payload = if query.eq_ignore_ascii_case("Command Center") {
        first_payload
    } else {
        match call.call(
            SEARCH,
            &json!({
                "query": query,
                "query_type": "internal",
                "page_size": 25
            }),
        ) {
            Ok(raw) => unwrap_notion_payload(&raw),
            Err(_) => first_payload,
        }
    };
    let title_low = title.map(|t| t.to_ascii_lowercase());
    let temp_board = ProjectBoard::notion("notion-fallback", "", assigned.unwrap_or("Nyx"));
    let mut rows = Vec::new();
    for row in result_rows(&payload) {
        let kind = row
            .get("type")
            .or_else(|| row.get("object"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind == "database" || kind == "data_source" || kind == "user" {
            continue;
        }
        if let Some(ref want) = title_low {
            let got =
                text_field(&row, &["Name", "title", "Title", "highlight"]).to_ascii_lowercase();
            if !got.is_empty() && !got.contains(want) {
                continue;
            }
        }
        if let Some(want) = status {
            let got = text_field(&row, &["Status", "status"]);
            if !got.is_empty() && got != want {
                continue;
            }
        }
        if let Some(who) = assigned {
            let got = text_field(&row, &["Assigned", "assigned"]);
            if !got.is_empty() && got != who {
                continue;
            }
        }
        if let Some(want) = order {
            if let Some(got) = row
                .get("Order")
                .or_else(|| row.get("order"))
                .and_then(Value::as_f64)
            {
                if (got - want).abs() > 1e-9 {
                    continue;
                }
            }
        }
        let body = with_body.then(|| card_body(call, &row));
        rows.push(card_row(&temp_board, &row, body));
    }
    match serde_json::to_string(&rows) {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err.to_string()),
    }
}

/// True when `name` (direct or wrapped in `use_tool`) reads cards/pages from Notion or `board_cards`.
pub(crate) fn is_notion_card_read_tool(name: &str, arguments: &str) -> bool {
    if name == NAME {
        return true;
    }
    let target = if name == "use_tool" {
        serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default()
    } else {
        name.to_string()
    };
    let Some((server, raw)) = target.split_once("__") else {
        return false;
    };
    server.eq_ignore_ascii_case("notion")
        && matches!(
            raw.to_ascii_lowercase().as_str(),
            "notion-fetch" | "notion-query-data-sources" | "notion-search" | "fetch" | "search"
        )
}

/// When a fetched card explicitly states it is verifier-only or must not be
/// handed to Nyx, returns the stop-and-ask message to show the user.
pub(crate) fn verifier_only_card_notice(text: &str) -> Option<String> {
    let norm = text
        .replace(['\u{2019}', '\u{2018}'], "'")
        .to_ascii_lowercase();
    let collapsed = norm.split_whitespace().collect::<Vec<_>>().join(" ");
    let explicit = [
        "do not give this card to nyx",
        "don't give this card to nyx",
        "do not hand this card to nyx",
        "don't hand this card to nyx",
        "do not give to nyx",
        "don't give to nyx",
        "do not run this card as nyx",
        "don't run this card as nyx",
        "verifier-only card",
        "verifier only card",
        "for verifier only",
    ]
    .iter()
    .any(|phrase| collapsed.contains(phrase));
    let contextual_verifier = (collapsed.contains("verifier-only")
        || collapsed.contains("verifier only"))
        && [
            "card",
            "do not",
            "don't",
            "not for nyx",
            "fixture",
            "grader",
            "operator",
            "human",
            "only:",
        ]
        .iter()
        .any(|k| collapsed.contains(k));
    let not_for_nyx = collapsed.contains("not for nyx")
        && ["card", "verifier", "do not", "don't"]
            .iter()
            .any(|k| collapsed.contains(k));
    (explicit || contextual_verifier || not_for_nyx).then(|| {
        "This card is marked verifier-only / not for Nyx, so I stopped before making any changes. Did you mean a different card, or do you want me to proceed on this one anyway?".to_string()
    })
}

/// True only when the user explicitly overrides the verifier-only card guard.
pub(crate) fn user_overrides_verifier_guard(user_text: &str) -> bool {
    let low = user_text.to_ascii_lowercase();
    [
        "proceed anyway",
        "ignore the verifier-only",
        "ignore verifier-only",
        "override verifier",
    ]
    .iter()
    .any(|p| low.contains(p))
}

/// Append [`QUERY_HINT`] when a failed Notion board query named a collection
/// that is not the configured board. The hint is the error's last sentence.
pub(crate) fn annotate_query_error(name: &str, args: &Value, mut out: ToolOutput) -> ToolOutput {
    if !out.failed || !is_notion_board_query(name) || !args_name_unknown_collection(args) {
        return out;
    }
    if last_sentence(&out.text) == QUERY_HINT {
        return out;
    }
    let mut text = out.text.trim_end().to_string();
    if text.is_empty() {
        out.text = QUERY_HINT.to_string();
        return out;
    }
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text.push(' ');
    text.push_str(QUERY_HINT);
    out.text = text;
    out
}

pub(crate) fn last_sentence(text: &str) -> &str {
    let trimmed = text.trim();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'.' && (bytes[i + 1] == b' ' || bytes[i + 1] == b'\n') {
            start = i + 1;
            while start < bytes.len() && (bytes[start] == b' ' || bytes[start] == b'\n') {
                start += 1;
            }
        }
        i += 1;
    }
    &trimmed[start..]
}

fn is_notion_board_query(name: &str) -> bool {
    name == "notion__notion-query-data-sources"
        || name.ends_with("__notion-query-data-sources")
        || name == QUERY
}

fn args_name_unknown_collection(args: &Value) -> bool {
    let ids = collection_ids(args);
    if ids.is_empty() {
        return false;
    }
    let known = known_board_ids();
    ids.iter().any(|id| !id_is_known(id, &known))
}

fn id_is_known(id: &str, known: &[String]) -> bool {
    known.iter().any(|board| {
        let low = board.to_ascii_lowercase();
        low.contains(id) || uuids(&low).iter().any(|found| found == id)
    })
}

fn known_board_ids() -> Vec<String> {
    #[cfg(test)]
    match override_board() {
        BoardOverride::None => return Vec::new(),
        BoardOverride::Some(board) => return vec![board.board_id],
        BoardOverride::Unset => {}
    }
    nyx_core::load_board_watch(&crate::perm::config_dir())
        .ok()
        .map(|config| {
            config
                .projects
                .into_iter()
                .map(|row| row.board_id)
                .filter(|id| !id.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn collection_ids(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    walk_ids(value, &mut out);
    out.sort();
    out.dedup();
    out
}

fn walk_ids(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.extend(uuids(text)),
        Value::Array(items) => {
            for item in items {
                walk_ids(item, out);
            }
        }
        Value::Object(map) => {
            for child in map.values() {
                walk_ids(child, out);
            }
        }
        _ => {}
    }
}

fn uuids(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 36 <= bytes.len() {
        if is_uuid(&bytes[i..i + 36])
            && (i == 0 || !bytes[i - 1].is_ascii_hexdigit())
            && (i + 36 == bytes.len() || !bytes[i + 36].is_ascii_hexdigit())
        {
            out.push(text[i..i + 36].to_ascii_lowercase());
            i += 36;
            continue;
        }
        i += 1;
    }
    out
}

fn is_uuid(bytes: &[u8]) -> bool {
    if bytes.len() != 36 {
        return false;
    }
    let dashes = [8usize, 13, 18, 23];
    bytes.iter().enumerate().all(|(i, byte)| {
        if dashes.contains(&i) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

fn unknown_argument(args: &Value) -> Option<String> {
    let obj = args.as_object()?;
    let mut unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|key| !KEYS.contains(key))
        .collect();
    unknown.sort_unstable();
    if let Some(name) = unknown.first() {
        return Some(format!("unknown argument {name}"));
    }
    if let Some(value) = obj.get("assigned") {
        if !value.is_string() {
            return Some("unknown argument assigned".into());
        }
    }
    if let Some(value) = obj.get("status") {
        if !value.is_string() {
            return Some("unknown argument status".into());
        }
    }
    if let Some(value) = obj.get("order") {
        if !value.is_number() {
            return Some("unknown argument order".into());
        }
    }
    if let Some(value) = obj.get("with_body") {
        if !value.is_boolean() {
            return Some("unknown argument with_body".into());
        }
    }
    if let Some(value) = obj.get("title") {
        if !value.is_string() {
            return Some("unknown argument title".into());
        }
    }
    None
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn query_args(board: &ProjectBoard, assigned: Option<&str>, status: Option<&str>) -> Value {
    let mut filters = Vec::new();
    if let Some(who) = assigned {
        filters.push(assignee_filter(board, who));
    }
    if let Some(status) = status {
        filters.push(json!({
            "type": "property",
            "property": board.status_property,
            "propertyType": "select",
            "operator": "enum_is",
            "value": { "type": "exact", "value": status }
        }));
    }
    let mut data = serde_json::Map::new();
    data.insert("mode".into(), json!("rows"));
    data.insert("data_source_url".into(), json!(board.board_id));
    if !filters.is_empty() {
        data.insert(
            "filter".into(),
            json!({
                "type": "group",
                "operator": "and",
                "filters": filters
            }),
        );
    }
    data.insert("limit".into(), json!(50));
    json!({ "data": Value::Object(data) })
}

fn assignee_filter(board: &ProjectBoard, who: &str) -> Value {
    if board.assignee_kind == "person" {
        json!({
            "type": "property",
            "property": board.assignee_property,
            "propertyType": "person",
            "operator": "person_contains",
            "value": { "type": "exact", "value": who }
        })
    } else {
        json!({
            "type": "property",
            "property": board.assignee_property,
            "propertyType": "select",
            "operator": "enum_is",
            "value": { "type": "exact", "value": who }
        })
    }
}

fn result_rows(value: &Value) -> Vec<Value> {
    let value = if let Some(structured) = value.get("structuredContent") {
        structured
    } else {
        value
    };
    value
        .get("results")
        .or_else(|| value.get("data").and_then(|data| data.get("results")))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn card_row(board: &ProjectBoard, row: &Value, body: Option<String>) -> Value {
    let order = row
        .get("Order")
        .or_else(|| row.get("order"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut out = json!({
        "order": order,
        "title": text_field(row, &["Name", "title", "Title"]),
        "status": text_field(row, &[&board.status_property, "Status", "status"]),
        "assigned": text_field(row, &[&board.assignee_property, "Assigned", "assigned"]),
        "url": text_field(row, &["url", "URL"]),
    });
    if let Some(body) = body {
        out["body"] = json!(body);
    }
    out
}

fn text_field(row: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(text) = row.get(*key).and_then(Value::as_str) {
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

fn card_body(call: &dyn crate::board_notion::NotionCall, row: &Value) -> String {
    if let Some(text) = row.get("body").and_then(Value::as_str) {
        return text.to_string();
    }
    let id = text_field(row, &["id", "url", "URL"]);
    if id.is_empty() {
        return String::new();
    }
    let fetched = match call.call(FETCH, &json!({ "id": id })) {
        Ok(value) => value,
        Err(_) => return String::new(),
    };
    fetched
        .get("body")
        .or_else(|| fetched.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn board_from_disk(workspace: &Path) -> Option<ProjectBoard> {
    let dir = crate::perm::config_dir();
    let config = nyx_core::load_board_watch(&dir).ok()?;
    let project_id = project_id_for_workspace(&dir, workspace)?;
    saved_board(&config, &project_id)
}

/// One distinct saved board across all projects, or `None` when zero or many.
fn single_saved_board() -> Option<ProjectBoard> {
    let boards = saved_boards_distinct();
    if boards.len() == 1 {
        boards.into_iter().next()
    } else {
        None
    }
}

fn saved_boards_distinct() -> Vec<ProjectBoard> {
    let dir = crate::perm::config_dir();
    let Ok(config) = nyx_core::load_board_watch(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in &config.projects {
        if row.board_id.trim().is_empty() {
            continue;
        }
        if !out
            .iter()
            .any(|b: &ProjectBoard| b.board_id == row.board_id)
        {
            out.push(row.clone());
        }
    }
    out
}

fn saved_board(config: &WatchConfig, project_id: &str) -> Option<ProjectBoard> {
    config
        .projects
        .iter()
        .find(|row| row.project_id == project_id && !row.board_id.trim().is_empty())
        .cloned()
}

fn project_id_for_workspace(config_dir: &Path, workspace: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(config_dir.join("projects.json")).ok()?;
    let nodes: Vec<nyx_core::ProjectNode> = serde_json::from_str(&raw).ok()?;
    let home = nyx_core::user_home().and_then(|path| path.into_os_string().into_string().ok());
    let here = workspace.to_string_lossy();
    nodes.into_iter().find_map(|node| {
        if node.kind == ProjectKind::Project
            && nyx_core::project::bound_paths_match(&node.path, &here, home.as_deref())
        {
            Some(node.id)
        } else {
            None
        }
    })
}

fn has_word(low: &str, word: &str) -> bool {
    low.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '\\' | '.')))
        .map(|part| part.trim_matches('.'))
        .any(|part| part == word)
}

fn has_order_token(low: &str) -> bool {
    let bytes = low.as_bytes();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if boundary && bytes[i] == b'0' && bytes[i + 1] == b'.' {
            let mut j = i + 2;
            let mut digits = 0usize;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                digits += 1;
                j += 1;
            }
            let end = j == bytes.len() || !bytes[j].is_ascii_alphanumeric();
            if digits > 0 && end {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
enum BoardOverride {
    Unset,
    None,
    Some(Box<ProjectBoard>),
}

#[cfg(test)]
thread_local! {
    static BOARD: RefCell<BoardOverride> = const { RefCell::new(BoardOverride::Unset) };
    static NOTION: RefCell<Option<Arc<dyn crate::board_notion::NotionCall>>> =
        const { RefCell::new(None) };
}

#[cfg(test)]
fn override_board() -> BoardOverride {
    BOARD.with(|slot| match &*slot.borrow() {
        BoardOverride::Unset => BoardOverride::Unset,
        BoardOverride::None => BoardOverride::None,
        BoardOverride::Some(board) => BoardOverride::Some(board.clone()),
    })
}

fn caller() -> Arc<dyn crate::board_notion::NotionCall> {
    #[cfg(test)]
    if let Some(pinned) = NOTION.with(|slot| slot.borrow().clone()) {
        return pinned;
    }
    Arc::new(crate::board_notion::LiveNotion)
}

/// Pins the board `board_cards` resolves, including "no board".
#[cfg(test)]
pub struct BoardForTests {
    prev: BoardOverride,
}

#[cfg(test)]
impl BoardForTests {
    pub fn set(board: Option<ProjectBoard>) -> Self {
        let next = match board {
            Some(board) => BoardOverride::Some(Box::new(board)),
            None => BoardOverride::None,
        };
        let prev = BOARD.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), next));
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for BoardForTests {
    fn drop(&mut self) {
        let prev = std::mem::replace(&mut self.prev, BoardOverride::Unset);
        BOARD.with(|slot| *slot.borrow_mut() = prev);
    }
}

/// Pins the Notion calls `board_cards` makes.
#[cfg(test)]
pub struct NotionForTests {
    prev: Option<Arc<dyn crate::board_notion::NotionCall>>,
}

#[cfg(test)]
impl NotionForTests {
    pub fn set(call: Arc<dyn crate::board_notion::NotionCall>) -> Self {
        let prev = NOTION.with(|slot| slot.borrow_mut().replace(call));
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for NotionForTests {
    fn drop(&mut self) {
        let prev = self.prev.take();
        NOTION.with(|slot| *slot.borrow_mut() = prev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const BOARD_ID: &str = "00000000-0000-4000-8000-000000000001";
    const TITLE: &str = "Nyx trial 1: add edge-case tests for combine_score in recall_score.rs (small real change on the local model)";

    struct Tape {
        calls: Mutex<Vec<(String, Value)>>,
        answer: Value,
    }

    impl crate::board_notion::NotionCall for Tape {
        fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push((tool.to_string(), args.clone()));
            Ok(self.answer.clone())
        }
    }

    fn fake_board() -> ProjectBoard {
        ProjectBoard::notion("loadout", BOARD_ID, "Nyx")
    }

    fn page() -> Value {
        json!({
            "results": [{
                "Name": TITLE,
                "Order": 0.09,
                "Status": "Ready",
                "Assigned": "Nyx",
                "url": "https://app.notion.com/p/nyx-trial-1"
            }]
        })
    }

    #[test]
    fn schema_properties_are_the_four_filters() {
        let value = schema();
        let mut keys: Vec<&str> = value["parameters"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["assigned", "order", "status", "with_body"]);
        let raw = value.to_string();
        assert!(!raw.contains("database_id"));
        assert!(!raw.contains("data_source_id"));
    }

    #[test]
    fn assigned_nyx_queries_the_configured_collection_and_returns_the_row() {
        let tape = Arc::new(Tape {
            calls: Mutex::new(Vec::new()),
            answer: page(),
        });
        let _notion = NotionForTests::set(tape.clone());
        let _board = BoardForTests::set(Some(fake_board()));
        let out = run(Path::new("/tmp/loadout"), &json!({"assigned": "Nyx"}));
        assert!(!out.failed, "{}", out.text);
        let calls = tape.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, QUERY);
        let url = calls[0].1["data"]["data_source_url"].as_str().unwrap();
        assert!(
            url.contains(BOARD_ID),
            "query was not on collection {BOARD_ID}: {url}"
        );
        let filter = &calls[0].1["data"]["filter"]["filters"][0];
        assert_eq!(filter["property"], "Assigned");
        assert_eq!(filter["value"]["value"], "Nyx");
        let rows: Vec<Value> = serde_json::from_str(&out.text).unwrap();
        assert_eq!(rows[0]["title"], json!(TITLE));
        assert_eq!(rows[0]["order"], json!(0.09));
        assert_eq!(rows[0]["status"], "Ready");
        assert_eq!(rows[0]["assigned"], "Nyx");
        assert!(rows[0].get("body").is_none());
    }

    #[test]
    fn database_id_is_an_unknown_argument_and_does_not_query() {
        let tape = Arc::new(Tape {
            calls: Mutex::new(Vec::new()),
            answer: page(),
        });
        let _notion = NotionForTests::set(tape.clone());
        let _board = BoardForTests::set(Some(fake_board()));
        let out = run(
            Path::new("/tmp/loadout"),
            &json!({"database_id": "81352740-0000-0000-0000-000000000000"}),
        );
        assert!(out.failed, "{}", out.text);
        assert!(
            out.text.contains("unknown argument"),
            "expected an unknown-argument rejection, got {}",
            out.text
        );
        let calls = tape.calls.lock().unwrap();
        assert!(
            calls.is_empty(),
            "mock recorded a query with the rejected id: {calls:?}"
        );
    }

    #[test]
    fn no_board_returns_the_exact_error() {
        struct Disconnected;
        impl crate::board_notion::NotionCall for Disconnected {
            fn call(&self, tool: &str, _args: &Value) -> Result<Value, String> {
                assert_eq!(tool, SEARCH);
                Err("Notion connector is not connected".into())
            }
        }
        let _notion = NotionForTests::set(Arc::new(Disconnected));
        let _board = BoardForTests::set(None);
        let out = run(Path::new("/tmp/loadout"), &json!({"assigned": "Nyx"}));
        assert!(out.failed);
        assert_eq!(out.text, NO_BOARD);
    }

    #[test]
    fn no_board_falls_back_to_command_center_database_and_queries_rows() {
        struct SearchThenQuery {
            calls: Mutex<Vec<(String, Value)>>,
        }
        impl crate::board_notion::NotionCall for SearchThenQuery {
            fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
                self.calls
                    .lock()
                    .unwrap()
                    .push((tool.to_string(), args.clone()));
                match tool {
                    SEARCH => Ok(json!({
                        "results": [{
                            "type": "data_source",
                            "data_source_url": format!("collection://{BOARD_ID}"),
                            "title": "Command Center"
                        }]
                    })),
                    QUERY => Ok(page()),
                    other => Err(format!("unexpected tool {other}")),
                }
            }
        }
        let mock = Arc::new(SearchThenQuery {
            calls: Mutex::new(Vec::new()),
        });
        let _notion = NotionForTests::set(mock.clone());
        let _board = BoardForTests::set(None);
        let out = run(
            Path::new("/tmp/loadout"),
            &json!({"assigned": "Nyx", "status": "Ready"}),
        );
        assert!(!out.failed, "{}", out.text);
        let rows: Vec<Value> = serde_json::from_str(&out.text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], json!(TITLE));
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls[0].0, SEARCH);
        assert_eq!(calls[1].0, QUERY);
    }

    #[test]
    fn no_board_falls_back_to_page_search_by_title_and_status() {
        let tape = Arc::new(Tape {
            calls: Mutex::new(Vec::new()),
            answer: json!({
                "results": [
                    {
                        "type": "page",
                        "title": "Coding Gate Smoke",
                        "Status": "Ready",
                        "Assigned": "Nyx",
                        "url": "https://example.com/p/gate-smoke"
                    },
                    {
                        "type": "page",
                        "title": "Other Task",
                        "Status": "Done",
                        "Assigned": "Nyx",
                        "url": "https://example.com/p/other"
                    }
                ]
            }),
        });
        let _notion = NotionForTests::set(tape.clone());
        let _board = BoardForTests::set(None);
        let out = run(
            Path::new("/tmp/loadout"),
            &json!({"title": "Coding Gate", "status": "Ready"}),
        );
        assert!(!out.failed, "{}", out.text);
        let rows: Vec<Value> = serde_json::from_str(&out.text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "Coding Gate Smoke");
    }

    #[test]
    fn verifier_only_cards_trigger_stop_notice_and_normal_cards_do_not() {
        assert!(verifier_only_card_notice("Do not give this card to Nyx.").is_some());
        assert!(
            verifier_only_card_notice("Don\u{2019}t give this card to Nyx — verifier-only.")
                .is_some()
        );
        assert!(verifier_only_card_notice(
            "Verifier-only card: run fixture grader after Nyx finishes."
        )
        .is_some());
        assert!(verifier_only_card_notice("Fix the button color on Settings.").is_none());
        assert!(user_overrides_verifier_guard("Proceed anyway on this card"));
        assert!(!user_overrides_verifier_guard(
            "Work on the next card on my board"
        ));
    }

    #[test]
    fn a_goal_that_names_a_card_or_an_order_is_recognized() {
        assert!(names_board_card(
            "you have a card in the notion command center"
        ));
        assert!(names_board_card(
            "you have a card in the notion command centre"
        ));
        assert!(names_board_card("the board card 0.09"));
        assert!(names_board_card("work order 0.09"));
        assert!(names_board_card("check the board. which card is ready?"));
        assert!(names_board_card("my board's card"));
        assert!(!names_board_card("fix the typo in README"));
        assert!(!names_board_card("cardboard box"));
        assert!(!names_board_card(
            "Work on this workboard card: Tidy up\nRead @file:/tmp/grokhub-shell-board-at-1/private-notes.txt first"
        ));
        assert!(!names_board_card("update board_cards.rs for card sorting"));
        assert!(!names_board_card("edit board.rs and card.rs"));
        assert!(!names_board_card(r"see @file:C:\board\card.md"));
    }

    #[test]
    fn disk_config_resolves_the_project_whose_folder_is_the_workspace() {
        let root = std::env::temp_dir().join(format!(
            "gh-board-cards-disk-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let cfg = root.join("cfg");
        let workspace = root.join("repo");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let board = fake_board();
        nyx_core::board_watch::save_config(
            &cfg,
            &WatchConfig {
                enabled: false,
                poll_ms: nyx_core::board_watch::DEFAULT_POLL_MS,
                projects: vec![board.clone()],
            },
        )
        .unwrap();
        let node = nyx_core::ProjectNode {
            id: "loadout".into(),
            name: "Nyx Agent".into(),
            kind: ProjectKind::Project,
            path: workspace.to_string_lossy().into_owned(),
            ..nyx_core::ProjectNode::default()
        };
        std::fs::write(
            cfg.join("projects.json"),
            serde_json::to_string(&vec![node]).unwrap(),
        )
        .unwrap();
        let found = configured_board(&workspace).expect("board");
        assert_eq!(found.board_id, BOARD_ID);
        assert_eq!(found.provider, "notion");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unbound_chat_uses_the_single_saved_board() {
        let root = std::env::temp_dir().join(format!(
            "gh-board-unbound-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let cfg = root.join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let board = fake_board();
        nyx_core::board_watch::save_config(
            &cfg,
            &WatchConfig {
                enabled: false,
                poll_ms: nyx_core::board_watch::DEFAULT_POLL_MS,
                projects: vec![board.clone()],
            },
        )
        .unwrap();
        // No projects.json link — unbound workspace.
        let unbound = root.join("nowhere");
        std::fs::create_dir_all(&unbound).unwrap();
        let found = configured_board(&unbound).expect("single saved board");
        assert_eq!(found.board_id, BOARD_ID);
        assert!(board_choice_prompt(&unbound).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn several_saved_boards_ask_which_one() {
        let root = std::env::temp_dir().join(format!(
            "gh-board-multi-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let cfg = root.join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let mut a = fake_board();
        a.project_id = "alpha".into();
        a.board_id = "board-a".into();
        let mut b = fake_board();
        b.project_id = "beta".into();
        b.board_id = "board-b".into();
        nyx_core::board_watch::save_config(
            &cfg,
            &WatchConfig {
                enabled: false,
                poll_ms: nyx_core::board_watch::DEFAULT_POLL_MS,
                projects: vec![a, b],
            },
        )
        .unwrap();
        let unbound = root.join("nowhere");
        std::fs::create_dir_all(&unbound).unwrap();
        assert!(configured_board(&unbound).is_none());
        let ask = board_choice_prompt(&unbound).expect("ask");
        assert!(ask.contains("alpha") && ask.contains("beta"), "{ask}");
        let out = run(&unbound, &json!({}));
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("Which board"), "{}", out.text);
        let _ = std::fs::remove_dir_all(&root);
    }
}
