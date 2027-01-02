//! Read-only Command Centre lookup for a Code turn.
//!
//! The board id is the active project's saved [`ProjectBoard`]. The model
//! never passes a database or data source id.

#[cfg(test)]
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use nyx_core::board_watch::{ProjectBoard, WatchConfig};
use nyx_core::work_item::WorkOrigin;
use nyx_core::workboard::{BoardCard as LocalWorkCard, BoardStatus};
use nyx_core::ProjectKind;
use serde_json::{json, Value};

use super::ToolOutput;

pub const NAME: &str = "board_cards";
/// First-turn preparation note when this project has no linked board and Notion is disconnected.
pub const NO_BOARD_PREPARE_NOTE: &str = "No board is linked to this project and Notion is not connected. Call board_cards to read local cards from project Obsidian Kanban files or the local Workboard, even without Notion.";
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
        "description": "Read cards from the linked board, or local cards when none is linked. Read only. Filter by assignee, status, order. No database id.",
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
        let filters = CardFilters {
            title,
            assigned,
            status,
            order,
            with_body,
        };
        return no_board_fallback(workspace, &*caller(), &filters);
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

#[derive(Clone, Copy)]
struct CardFilters<'a> {
    title: Option<&'a str>,
    assigned: Option<&'a str>,
    status: Option<&'a str>,
    order: Option<f64>,
    with_body: bool,
}

impl CardFilters<'_> {
    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(t) = self.title {
            parts.push(format!("title={t:?}"));
        }
        if let Some(a) = self.assigned {
            parts.push(format!("assigned={a:?}"));
        }
        if let Some(s) = self.status {
            parts.push(format!("status={s:?}"));
        }
        if let Some(o) = self.order {
            parts.push(format!("order={o}"));
        }
        parts.join(", ")
    }
}

enum NotionState {
    Offline,
    Disconnected(String),
    Failed(String),
    Empty,
}

impl NotionState {
    fn summary(&self) -> String {
        match self {
            Self::Offline => "Notion search was skipped because the app is offline.".into(),
            Self::Disconnected(err) => {
                format!("Notion connector is disconnected ({err}).")
            }
            Self::Failed(err) => format!("Notion search failed ({err})."),
            Self::Empty => "Notion search succeeded but found no matching cards.".into(),
        }
    }
}

fn no_board_fallback(
    workspace: &Path,
    call: &dyn crate::board_notion::NotionCall,
    filters: &CardFilters<'_>,
) -> ToolOutput {
    let notion_state =
        if crate::route::connectivity::state() == crate::route::connectivity::NetState::Offline {
            NotionState::Offline
        } else {
            match try_notion_fallback(call, filters) {
                Ok(rows) => {
                    return match serde_json::to_string(&rows) {
                        Ok(text) => ToolOutput::ok(text),
                        Err(err) => ToolOutput::err(err.to_string()),
                    };
                }
                Err(state) => state,
            }
        };

    let obsidian = crate::board_obsidian::read_workspace_cards(workspace);
    let mut local_errors: Vec<String> = obsidian
        .errors
        .iter()
        .map(|err| format!("{}: {}", err.file, err.error))
        .collect();

    if !obsidian.cards.is_empty() {
        let total_local = obsidian.cards.len();
        let matched = filter_obsidian_cards(&obsidian.cards, filters);
        let source = obsidian_source_label(&obsidian.files);
        return local_cards_output(
            &source,
            &notion_state,
            filters,
            total_local,
            matched,
            &local_errors,
        );
    }

    let wb_path = nyx_core::work_run::board_path(&crate::perm::config_dir());
    let wb_cards = match nyx_core::work_run::read_board_file(&wb_path) {
        Ok(cards) => cards
            .into_iter()
            .filter(|c| c.status != BoardStatus::Dismissed && c.archived_ms == 0)
            .collect::<Vec<_>>(),
        Err(err) => {
            local_errors.push(format_workboard_error(&err));
            Vec::new()
        }
    };

    if !wb_cards.is_empty() {
        let total_local = wb_cards.len();
        let matched = filter_workboard_cards(&wb_cards, filters);
        return local_cards_output(
            "the local Workboard (workboard.json)",
            &notion_state,
            filters,
            total_local,
            matched,
            &local_errors,
        );
    }

    ToolOutput::err(no_cards_error(&notion_state, &local_errors))
}

fn try_notion_fallback(
    call: &dyn crate::board_notion::NotionCall,
    filters: &CardFilters<'_>,
) -> Result<Vec<Value>, NotionState> {
    let first_raw = match call.call(
        SEARCH,
        &json!({
            "query": "Command Center",
            "query_type": "internal",
            "page_size": 25
        }),
    ) {
        Ok(value) => value,
        Err(err) => {
            return if err.to_ascii_lowercase().contains("not connected") {
                Err(NotionState::Disconnected(err))
            } else {
                Err(NotionState::Failed(err))
            };
        }
    };
    let mut last_err: Option<String> = None;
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
        let temp_board = ProjectBoard::notion(
            "notion-fallback",
            &pick.id,
            filters.assigned.unwrap_or("Nyx"),
        );
        match call.call(
            QUERY,
            &query_args(&temp_board, filters.assigned, filters.status),
        ) {
            Ok(value) => {
                let rows = filter_rows(
                    call,
                    &temp_board,
                    &value,
                    filters.assigned,
                    filters.status,
                    filters.title,
                    filters.order,
                    filters.with_body,
                );
                if !rows.is_empty() {
                    return Ok(rows);
                }
                return Err(NotionState::Empty);
            }
            Err(err) => last_err = Some(err),
        }
    }
    let query = filters
        .title
        .map(str::to_string)
        .or_else(|| filters.order.map(|o| format!("{o}")))
        .or_else(|| match (filters.status, filters.assigned) {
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
            Err(err) => {
                if last_err.is_none() {
                    last_err = Some(err);
                }
                first_payload
            }
        }
    };
    let title_low = filters.title.map(|t| t.to_ascii_lowercase());
    let temp_board = ProjectBoard::notion("notion-fallback", "", filters.assigned.unwrap_or("Nyx"));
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
        if let Some(want) = filters.status {
            let got = text_field(&row, &["Status", "status"]);
            if !got.is_empty() && got != want {
                continue;
            }
        }
        if let Some(who) = filters.assigned {
            let got = text_field(&row, &["Assigned", "assigned"]);
            if !got.is_empty() && got != who {
                continue;
            }
        }
        if let Some(want) = filters.order {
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
        let body = filters.with_body.then(|| card_body(call, &row));
        rows.push(card_row(&temp_board, &row, body));
    }
    if !rows.is_empty() {
        return Ok(rows);
    }
    Err(last_err
        .map(NotionState::Failed)
        .unwrap_or(NotionState::Empty))
}

fn filter_obsidian_cards(
    cards: &[crate::board_obsidian::LocalKanbanCard],
    filters: &CardFilters<'_>,
) -> Vec<Value> {
    let title_low = filters.title.map(|t| t.to_ascii_lowercase());
    let assigned_want = filters
        .assigned
        .map(|a| a.trim().trim_start_matches('#').to_ascii_lowercase())
        .filter(|a| !a.is_empty());
    let mut rows = Vec::new();
    for card in cards {
        if let Some(ref want) = title_low {
            if !card.title.to_ascii_lowercase().contains(want) {
                continue;
            }
        }
        if let Some(want) = filters.status {
            if !card.status.eq_ignore_ascii_case(want) {
                continue;
            }
        }
        if let Some(ref want) = assigned_want {
            if !card
                .tags
                .iter()
                .any(|tag| tag.to_ascii_lowercase() == *want)
            {
                continue;
            }
        }
        if let Some(want) = filters.order {
            if ((card.order as f64) - want).abs() > 1e-9 {
                continue;
            }
        }
        let mut row = json!({
            "order": card.order,
            "title": card.title,
            "status": card.status,
            "assigned": card.tags.join(", "),
            "tags": card.tags,
            "url": card.url,
        });
        if filters.with_body {
            row["body"] = json!(card.body);
        }
        rows.push(row);
    }
    rows
}

fn filter_workboard_cards(cards: &[LocalWorkCard], filters: &CardFilters<'_>) -> Vec<Value> {
    let title_low = filters.title.map(|t| t.to_ascii_lowercase());
    let assigned_want = filters
        .assigned
        .map(|a| a.trim().trim_start_matches('#').to_ascii_lowercase())
        .filter(|a| !a.is_empty());
    let mut rows = Vec::new();
    for card in cards {
        let origin = match card.origin.unwrap_or(WorkOrigin::User) {
            WorkOrigin::Agent => "agent",
            WorkOrigin::User => "user",
        };
        if let Some(ref want) = title_low {
            if !card.title.to_ascii_lowercase().contains(want) {
                continue;
            }
        }
        if let Some(want) = filters.status {
            let status_match = card.status.as_str().eq_ignore_ascii_case(want)
                || BoardStatus::parse(want) == Some(card.status)
                || card
                    .status
                    .column()
                    .is_some_and(|col| col.label().eq_ignore_ascii_case(want));
            if !status_match {
                continue;
            }
        }
        if let Some(ref want) = assigned_want {
            if !origin.eq_ignore_ascii_case(want) {
                continue;
            }
        }
        if let Some(want) = filters.order {
            if ((card.rank as f64) - want).abs() > 1e-9 {
                continue;
            }
        }
        let mut row = json!({
            "id": card.id,
            "order": card.rank,
            "title": card.title,
            "status": card.status.as_str(),
            "assigned": origin,
        });
        if filters.with_body {
            row["body"] = json!(workboard_body(card));
        }
        rows.push(row);
    }
    rows
}

fn workboard_body(card: &LocalWorkCard) -> String {
    let detail = card.detail.trim();
    let notes = card.notes.trim();
    match (detail.is_empty(), notes.is_empty()) {
        (true, true) => String::new(),
        (false, true) => detail.to_string(),
        (true, false) => notes.to_string(),
        (false, false) => format!("{detail}\n\n{notes}"),
    }
}

const MAX_LISTED_FILES: usize = 3;
const MAX_LISTED_FILES_BYTES: usize = 200;
const MAX_LISTED_ERRORS: usize = 3;
const MAX_LISTED_ERRORS_BYTES: usize = 240;
const MAX_NOTION_SUMMARY_BYTES: usize = 240;

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    if max_bytes <= 3 {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_string();
    }
    let mut end = max_bytes - 3;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn summarize_list(items: &[String], sep: &str, max_items: usize, max_bytes: usize) -> String {
    let mut kept = Vec::new();
    let mut used = 0usize;
    for item in items.iter().take(max_items) {
        let add = if kept.is_empty() {
            item.len()
        } else {
            sep.len() + item.len()
        };
        if used + add > max_bytes {
            break;
        }
        used += add;
        kept.push(item.as_str());
    }
    if kept.len() == items.len() {
        return kept.join(sep);
    }
    if kept.is_empty() {
        let head = truncate_utf8(&items[0], max_bytes.saturating_sub(12));
        if items.len() > 1 {
            return format!("{head}{sep}+{} more", items.len() - 1);
        }
        return head;
    }
    let remaining = items.len() - kept.len();
    format!("{}{sep}+{} more", kept.join(sep), remaining)
}

fn obsidian_source_label(files: &[String]) -> String {
    if files.is_empty() {
        "project Obsidian Kanban files".into()
    } else {
        format!(
            "project Obsidian Kanban file(s) ({})",
            summarize_list(files, ", ", MAX_LISTED_FILES, MAX_LISTED_FILES_BYTES)
        )
    }
}

fn format_workboard_error(err: &str) -> String {
    if err.to_ascii_lowercase().contains("workboard.json") {
        err.to_string()
    } else {
        format!("workboard.json: {err}")
    }
}

fn serialize_note_only(note: &str) -> String {
    serde_json::to_string(&json!({
        "cards": [],
        "note": note,
    }))
    .unwrap_or_default()
}

fn fit_prefix_in_budget<F>(text: &str, budget: usize, build: F) -> Option<String>
where
    F: Fn(&str) -> String,
{
    let full = build(text);
    if full.len() <= budget {
        return Some(full);
    }
    let mut bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    bounds.push(text.len());
    let mut lo = 0usize;
    let mut hi = bounds.len() - 1;
    let mut best: Option<String> = None;
    let mut has_best = false;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let end = bounds[mid];
        let cand_text = if end == text.len() {
            text.to_string()
        } else if end == 0 {
            String::new()
        } else {
            format!("{}...", &text[..end])
        };
        let payload = build(&cand_text);
        if payload.len() <= budget {
            best = Some(payload);
            has_best = true;
            if mid == bounds.len() - 1 {
                break;
            }
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    if has_best {
        return best;
    }
    // Check an empty prefix without ellipsis as well.
    let empty = build("");
    if empty.len() <= budget {
        return Some(empty);
    }
    None
}

fn fit_note_only_payload(base_note: &str, suffix: Option<&str>, budget: usize) -> String {
    if let Some(suffix) = suffix {
        if let Some(fitted) = fit_prefix_in_budget(base_note, budget, |prefix| {
            let note = if prefix.is_empty() {
                suffix.to_string()
            } else {
                format!("{prefix} {suffix}")
            };
            serialize_note_only(&note)
        }) {
            return fitted;
        }
        if let Some(fitted) = fit_prefix_in_budget(suffix, budget, serialize_note_only) {
            return fitted;
        }
    } else if let Some(fitted) = fit_prefix_in_budget(base_note, budget, serialize_note_only) {
        return fitted;
    }
    let minimal = serialize_note_only("");
    let mut end = budget.min(minimal.len());
    while end > 0 && !minimal.is_char_boundary(end) {
        end -= 1;
    }
    minimal[..end].to_string()
}

fn local_cards_output(
    source: &str,
    notion_state: &NotionState,
    filters: &CardFilters<'_>,
    total_local: usize,
    matched: Vec<Value>,
    local_errors: &[String],
) -> ToolOutput {
    let mut parts = vec![
        format!("No board is linked to this project. Reading cards from {source} instead."),
        truncate_utf8(&notion_state.summary(), MAX_NOTION_SUMMARY_BYTES),
    ];
    if matched.is_empty() {
        let active = filters.describe();
        let filter_desc = if active.is_empty() {
            "the requested filters".to_string()
        } else {
            format!("filters ({active})")
        };
        parts.push(format!(
            "No cards matched {filter_desc}, though {total_local} local card(s) exist in {source} without those filters."
        ));
    }
    if !local_errors.is_empty() {
        parts.push(format!(
            "Could not read some local file(s): {}.",
            summarize_list(
                local_errors,
                "; ",
                MAX_LISTED_ERRORS,
                MAX_LISTED_ERRORS_BYTES
            )
        ));
    }
    parts.push(
        "To read Notion cards, save a board link for this project and connect Notion in Settings > Connectors, or keep using local cards."
            .into(),
    );
    let base_note = parts.join(" ");
    let budget = super::output_budget::current_chars();
    let full = json!({
        "cards": matched,
        "note": base_note,
    });
    if let Ok(text) = serde_json::to_string(&full) {
        if text.len() <= budget {
            return ToolOutput::ok(text);
        }
    }
    let total_matched = full["cards"].as_array().map_or(0, Vec::len);
    let all_cards = full["cards"].as_array().cloned().unwrap_or_default();
    if total_matched == 0 {
        return ToolOutput::ok(fit_note_only_payload(&base_note, None, budget));
    }
    let trunc_suffix = |keep: usize| {
        let mut s = format!(
            "Showing {keep} of {total_matched} matching cards due to output budget; pass title, status, assigned, or order filters to narrow results."
        );
        if keep == 0 && filters.with_body {
            s.push_str(" You can also omit with_body.");
        }
        s
    };
    let make_payload = |keep: usize| {
        let trunc_note = format!("{base_note} {}", trunc_suffix(keep));
        serde_json::to_string(&json!({
            "cards": &all_cards[..keep],
            "note": trunc_note,
        }))
        .unwrap_or_default()
    };
    let mut lo = 0usize;
    let mut hi = total_matched;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if make_payload(mid).len() <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo >= 1 {
        return ToolOutput::ok(make_payload(lo));
    }
    let p0 = make_payload(0);
    if p0.len() <= budget {
        return ToolOutput::ok(p0);
    }
    ToolOutput::ok(fit_note_only_payload(
        &base_note,
        Some(&trunc_suffix(0)),
        budget,
    ))
}

fn no_cards_error(notion_state: &NotionState, local_errors: &[String]) -> String {
    let mut parts = vec![
        "No board is linked to this project.".into(),
        notion_state.summary(),
        "Checked local sources, but neither project Obsidian Kanban files nor the local Workboard (workboard.json) had any readable cards.".into(),
    ];
    if !local_errors.is_empty() {
        parts.push(format!("Local read errors: {}.", local_errors.join("; ")));
    }
    parts.push(
        "Next steps: (1) link a board to this project and connect the Notion connector in Settings > Connectors, (2) add a card to the local Workboard, (3) add an Obsidian Kanban file to the project workspace, or (4) paste the task into the conversation."
            .into(),
    );
    parts.join(" ")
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
        let (root, cfg, workspace) = temp_env("disconnected");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(Arc::new(Disconnected));
        let _board = BoardForTests::set(None);
        let out = run(&workspace, &json!({"assigned": "Nyx"}));
        assert!(out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            "No board is linked to this project. \
             Notion connector is disconnected (Notion connector is not connected). \
             Checked local sources, but neither project Obsidian Kanban files nor the local Workboard (workboard.json) had any readable cards. \
             Next steps: (1) link a board to this project and connect the Notion connector in Settings > Connectors, (2) add a card to the local Workboard, (3) add an Obsidian Kanban file to the project workspace, or (4) paste the task into the conversation."
        );
        let _ = std::fs::remove_dir_all(&root);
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

    fn temp_env(label: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir()
            .join(format!("gh-board-cards-{label}-{}-{n}", std::process::id(),));
        let _ = std::fs::remove_dir_all(&root);
        let cfg = root.join("cfg");
        let workspace = root.join("repo");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        (root, cfg, workspace)
    }

    struct ErrNotion {
        err: &'static str,
        calls: Mutex<usize>,
    }

    impl ErrNotion {
        fn new(err: &'static str) -> Arc<Self> {
            Arc::new(Self {
                err,
                calls: Mutex::new(0),
            })
        }
    }

    impl crate::board_notion::NotionCall for ErrNotion {
        fn call(&self, _tool: &str, _args: &Value) -> Result<Value, String> {
            *self.calls.lock().unwrap() += 1;
            Err(self.err.into())
        }
    }

    fn make_work_card(
        id: &str,
        title: &str,
        status: BoardStatus,
        origin: WorkOrigin,
        rank: i64,
        detail: &str,
        notes: &str,
    ) -> LocalWorkCard {
        let mut card = LocalWorkCard::new(title, detail, "");
        card.id = id.into();
        card.status = status;
        card.origin = Some(origin);
        card.rank = rank;
        card.notes = notes.into();
        card
    }

    fn write_workboard(cfg: &Path, cards: &[LocalWorkCard]) {
        let path = nyx_core::work_run::board_path(cfg);
        std::fs::write(&path, serde_json::to_string(cards).unwrap()).unwrap();
    }

    const SAMPLE_KANBAN: &str = "\
---
kanban-plugin: board
---

## Todo

- [ ] Fix parser edge case #Nyx #Rust ^card-1
  Check empty input handling.
- [ ] Unassigned local task
  No block id on this card.

## Doing

- [ ] Update docs #User ^card-2
";

    #[test]
    fn no_board_reads_local_workboard_cards_and_excludes_archived() {
        let (root, cfg, workspace) = temp_env("workboard-fallback");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
        let _board = BoardForTests::set(None);
        write_workboard(
            &cfg,
            &[
                make_work_card(
                    "w-1",
                    "Implement local fallback",
                    BoardStatus::Todo,
                    WorkOrigin::Agent,
                    1,
                    "Read workboard.json",
                    "Keep it read only",
                ),
                make_work_card(
                    "w-archived",
                    "Old archived card",
                    BoardStatus::Dismissed,
                    WorkOrigin::User,
                    2,
                    "Should be hidden",
                    "",
                ),
            ],
        );

        let out = run(&workspace, &json!({}));
        assert!(!out.failed, "{}", out.text);
        let parsed: Value = serde_json::from_str(&out.text).unwrap();
        let note = parsed["note"].as_str().unwrap();
        assert!(note.contains("No board is linked"), "{note}");
        assert!(note.contains("Workboard"), "{note}");
        assert!(note.contains("workboard.json"), "{note}");
        assert!(note.contains("Settings > Connectors"), "{note}");
        let cards = parsed["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert_eq!(cards[0]["id"], "w-1");
        assert_eq!(cards[0]["title"], "Implement local fallback");
        assert_eq!(cards[0]["status"], "todo");
        assert_eq!(cards[0]["assigned"], "agent");
        assert_eq!(cards[0]["order"], 1);
        assert!(cards[0].get("body").is_none());

        let with_body = run(&workspace, &json!({"with_body": true}));
        assert!(!with_body.failed, "{}", with_body.text);
        let parsed_body: Value = serde_json::from_str(&with_body.text).unwrap();
        assert_eq!(
            parsed_body["cards"][0]["body"],
            "Read workboard.json\n\nKeep it read only"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_board_prefers_obsidian_kanban_over_workboard_without_modifying_file() {
        let (root, cfg, workspace) = temp_env("obsidian-priority");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
        let _board = BoardForTests::set(None);

        let kanban_path = workspace.join("Board.md");
        std::fs::write(&kanban_path, SAMPLE_KANBAN).unwrap();
        let before = std::fs::read(&kanban_path).unwrap();
        write_workboard(
            &cfg,
            &[make_work_card(
                "wb-1",
                "Workboard card should be shadowed",
                BoardStatus::Todo,
                WorkOrigin::User,
                1,
                "Shadowed",
                "",
            )],
        );

        let out = run(&workspace, &json!({}));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(std::fs::read(&kanban_path).unwrap(), before);
        let parsed: Value = serde_json::from_str(&out.text).unwrap();
        let note = parsed["note"].as_str().unwrap();
        assert!(note.contains("Obsidian Kanban"), "{note}");
        assert!(note.contains("Board.md"), "{note}");
        let cards = parsed["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 3, "{cards:?}");
        assert_eq!(cards[0]["title"], "Fix parser edge case");
        assert!(cards[0].get("body").is_none());
        assert_eq!(cards[1]["title"], "Unassigned local task");
        assert_eq!(cards[1]["assigned"], "");
        assert!(!cards[1]["url"].as_str().unwrap().contains("#^"));

        let out_body = run(&workspace, &json!({"with_body": true}));
        assert!(!out_body.failed, "{}", out_body.text);
        assert_eq!(std::fs::read(&kanban_path).unwrap(), before);
        let parsed_body: Value = serde_json::from_str(&out_body.text).unwrap();
        assert_eq!(
            parsed_body["cards"][0]["body"],
            "Check empty input handling."
        );
        assert_eq!(parsed_body["cards"][1]["body"], "No block id on this card.");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_notion_search_falls_back_to_local_cards_or_actionable_error() {
        let (root, cfg, workspace) = temp_env("empty-notion");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let empty = Arc::new(Tape {
            calls: Mutex::new(Vec::new()),
            answer: json!({ "results": [] }),
        });
        let _notion = NotionForTests::set(empty);
        let _board = BoardForTests::set(None);

        let err_out = run(&workspace, &json!({}));
        assert!(err_out.failed, "{}", err_out.text);
        assert!(
            err_out.text.contains("found no matching cards"),
            "{}",
            err_out.text
        );
        assert!(err_out.text.contains("Obsidian Kanban"), "{}", err_out.text);
        assert!(err_out.text.contains("workboard.json"), "{}", err_out.text);
        assert!(err_out.text.contains("Next steps:"), "{}", err_out.text);

        write_workboard(
            &cfg,
            &[make_work_card(
                "w-empty",
                "Local fallback after empty search",
                BoardStatus::Todo,
                WorkOrigin::User,
                1,
                "",
                "",
            )],
        );
        let ok_out = run(&workspace, &json!({}));
        assert!(!ok_out.failed, "{}", ok_out.text);
        let parsed: Value = serde_json::from_str(&ok_out.text).unwrap();
        assert_eq!(parsed["cards"].as_array().unwrap().len(), 1);
        assert!(parsed["note"]
            .as_str()
            .unwrap()
            .contains("found no matching cards"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cached_offline_skips_notion_and_reads_local_cards() {
        let (root, cfg, workspace) = temp_env("offline");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let notion = ErrNotion::new("should never be called while offline");
        let _notion = NotionForTests::set(notion.clone());
        let _board = BoardForTests::set(None);
        let _offline = crate::route::connectivity::ForceOffline::on();

        let err_out = run(&workspace, &json!({}));
        assert!(err_out.failed, "{}", err_out.text);
        assert_eq!(*notion.calls.lock().unwrap(), 0);
        assert!(err_out.text.contains("offline"), "{}", err_out.text);

        write_workboard(
            &cfg,
            &[make_work_card(
                "w-off",
                "Offline task",
                BoardStatus::InProgress,
                WorkOrigin::Agent,
                3,
                "Work locally",
                "",
            )],
        );
        let ok_out = run(&workspace, &json!({}));
        assert!(!ok_out.failed, "{}", ok_out.text);
        assert_eq!(*notion.calls.lock().unwrap(), 0);
        let parsed: Value = serde_json::from_str(&ok_out.text).unwrap();
        assert_eq!(parsed["cards"][0]["title"], "Offline task");
        assert!(parsed["note"].as_str().unwrap().contains("offline"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn malformed_local_files_report_errors_and_continue_without_writing() {
        // Case A: malformed workboard only -> error naming workboard.json and parse error.
        let (root_a, cfg_a, ws_a) = temp_env("malformed-wb");
        {
            let _cfg = crate::perm::ConfigGuard::set(&cfg_a);
            let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
            let _board = BoardForTests::set(None);
            let wb_path = nyx_core::work_run::board_path(&cfg_a);
            let bad_wb = b"{not valid json";
            std::fs::write(&wb_path, bad_wb).unwrap();

            let out = run(&ws_a, &json!({}));
            assert!(out.failed, "{}", out.text);
            assert_eq!(std::fs::read(&wb_path).unwrap(), bad_wb);
            assert!(out.text.contains("workboard.json"), "{}", out.text);
            assert!(
                out.text.contains("key must be a string") || out.text.contains("expected"),
                "{}",
                out.text
            );
        }
        let _ = std::fs::remove_dir_all(&root_a);

        // Case B: malformed Obsidian falls through to good workboard and notes the Obsidian error.
        let (root_b, cfg_b, ws_b) = temp_env("malformed-obs-good-wb");
        {
            let _cfg = crate::perm::ConfigGuard::set(&cfg_b);
            let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
            let _board = BoardForTests::set(None);
            let bad_obs_path = ws_b.join("Broken.md");
            let bad_obs = b"---\nkanban-plugin: board\n---\nMissing lane heading\n";
            std::fs::write(&bad_obs_path, bad_obs).unwrap();
            let wb_path = nyx_core::work_run::board_path(&cfg_b);
            write_workboard(
                &cfg_b,
                &[make_work_card(
                    "w-ok",
                    "Fallback survived bad kanban",
                    BoardStatus::Todo,
                    WorkOrigin::User,
                    1,
                    "",
                    "",
                )],
            );
            let wb_before = std::fs::read(&wb_path).unwrap();

            let out = run(&ws_b, &json!({}));
            assert!(!out.failed, "{}", out.text);
            assert_eq!(std::fs::read(&bad_obs_path).unwrap(), bad_obs);
            assert_eq!(std::fs::read(&wb_path).unwrap(), wb_before);
            let parsed: Value = serde_json::from_str(&out.text).unwrap();
            let note = parsed["note"].as_str().unwrap();
            assert!(note.contains("Broken.md"), "{note}");
            assert!(note.contains("Workboard"), "{note}");
            assert_eq!(parsed["cards"][0]["title"], "Fallback survived bad kanban");
        }
        let _ = std::fs::remove_dir_all(&root_b);

        // Case C: both malformed -> error names both files.
        let (root_c, cfg_c, ws_c) = temp_env("malformed-both");
        {
            let _cfg = crate::perm::ConfigGuard::set(&cfg_c);
            let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
            let _board = BoardForTests::set(None);
            let bad_obs_path = ws_c.join("Broken.md");
            let bad_obs = b"---\nkanban-plugin: board\n---\nMissing lane heading\n";
            std::fs::write(&bad_obs_path, bad_obs).unwrap();
            let wb_path = nyx_core::work_run::board_path(&cfg_c);
            let bad_wb = b"[";
            std::fs::write(&wb_path, bad_wb).unwrap();

            let out = run(&ws_c, &json!({}));
            assert!(out.failed, "{}", out.text);
            assert_eq!(std::fs::read(&bad_obs_path).unwrap(), bad_obs);
            assert_eq!(std::fs::read(&wb_path).unwrap(), bad_wb);
            assert!(out.text.contains("Broken.md"), "{}", out.text);
            assert!(out.text.contains("workboard.json"), "{}", out.text);
        }
        let _ = std::fs::remove_dir_all(&root_c);
    }

    #[test]
    fn local_filters_match_and_report_no_match_explicitly() {
        let (root, cfg, workspace) = temp_env("filters");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
        let _board = BoardForTests::set(None);
        std::fs::write(workspace.join("Board.md"), SAMPLE_KANBAN).unwrap();

        let by_assigned = run(
            &workspace,
            &json!({"assigned": "nyx", "status": "todo", "order": 1}),
        );
        assert!(!by_assigned.failed, "{}", by_assigned.text);
        let parsed: Value = serde_json::from_str(&by_assigned.text).unwrap();
        assert_eq!(parsed["cards"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["cards"][0]["title"], "Fix parser edge case");

        let by_title = run(&workspace, &json!({"title": "update DOCS"}));
        assert!(!by_title.failed, "{}", by_title.text);
        let parsed_title: Value = serde_json::from_str(&by_title.text).unwrap();
        assert_eq!(parsed_title["cards"].as_array().unwrap().len(), 1);
        assert_eq!(parsed_title["cards"][0]["title"], "Update docs");

        let no_match = run(&workspace, &json!({"assigned": "nobody", "status": "Done"}));
        assert!(!no_match.failed, "{}", no_match.text);
        let parsed_empty: Value = serde_json::from_str(&no_match.text).unwrap();
        assert_eq!(parsed_empty["cards"].as_array().unwrap().len(), 0);
        let note = parsed_empty["note"].as_str().unwrap();
        assert!(note.contains("No cards matched"), "{note}");
        assert!(note.contains("3 local card(s) exist"), "{note}");
        assert!(note.contains("assigned=\"nobody\""), "{note}");
        assert!(note.contains("status=\"Done\""), "{note}");

        // Workboard origin / status / order filtering.
        let _ = std::fs::remove_file(workspace.join("Board.md"));
        write_workboard(
            &cfg,
            &[
                make_work_card(
                    "w-a",
                    "Alpha Task",
                    BoardStatus::InProgress,
                    WorkOrigin::Agent,
                    5,
                    "",
                    "",
                ),
                make_work_card(
                    "w-b",
                    "Beta Task",
                    BoardStatus::Todo,
                    WorkOrigin::User,
                    2,
                    "",
                    "",
                ),
            ],
        );
        let wb_match = run(
            &workspace,
            &json!({"assigned": "AGENT", "status": "Doing", "order": 5}),
        );
        assert!(!wb_match.failed, "{}", wb_match.text);
        let wb_parsed: Value = serde_json::from_str(&wb_match.text).unwrap();
        assert_eq!(wb_parsed["cards"].as_array().unwrap().len(), 1);
        assert_eq!(wb_parsed["cards"][0]["id"], "w-a");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn configured_board_query_error_does_not_fall_back_to_local_cards() {
        let (root, cfg, workspace) = temp_env("configured-err");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion API 500 boom"));
        let _board = BoardForTests::set(Some(fake_board()));
        write_workboard(
            &cfg,
            &[make_work_card(
                "w-1",
                "Local card should not be used",
                BoardStatus::Todo,
                WorkOrigin::User,
                1,
                "",
                "",
            )],
        );

        let out = run(&workspace, &json!({}));
        assert!(out.failed, "{}", out.text);
        assert_eq!(out.text, "Notion API 500 boom");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn notion_search_error_is_included_when_no_local_cards_exist() {
        let (root, cfg, workspace) = temp_env("notion-search-err");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("rate limit exceeded"));
        let _board = BoardForTests::set(None);

        let out = run(&workspace, &json!({}));
        assert!(out.failed, "{}", out.text);
        assert!(out.text.contains("rate limit exceeded"), "{}", out.text);
        assert!(out.text.contains("No board is linked"), "{}", out.text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_cards_output_respects_output_budget_and_suggests_filters() {
        let (root, cfg, workspace) = temp_env("budget-trunc");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
        let _board = BoardForTests::set(None);
        std::fs::write(cfg.join("tool_output_budget.toml"), "max_chars = 900\n").unwrap();

        let cards: Vec<LocalWorkCard> = (1..=20)
            .map(|i| {
                make_work_card(
                    &format!("w-{i}"),
                    &format!("Long task title number {i} for budget truncation check"),
                    BoardStatus::Todo,
                    WorkOrigin::User,
                    i,
                    "Detail text repeated",
                    "",
                )
            })
            .collect();
        write_workboard(&cfg, &cards);

        let out = run(&workspace, &json!({}));
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.len() <= 900,
            "expected <= 900 chars, got {}",
            out.text.len()
        );
        let parsed: Value = serde_json::from_str(&out.text).unwrap();
        let kept = parsed["cards"].as_array().unwrap().len();
        assert!(kept < 20, "expected truncation, kept {kept}");
        let note = parsed["note"].as_str().unwrap();
        assert!(
            note.contains(&format!("Showing {kept} of 20 matching cards")),
            "{note}"
        );
        assert!(note.contains("filters"), "{note}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_cards_output_truncation_note_fits_exact_budget_boundary() {
        let (root, cfg, workspace) = temp_env("budget-exact-boundary");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
        let _board = BoardForTests::set(None);

        let cards: Vec<LocalWorkCard> = (1..=6)
            .map(|i| {
                make_work_card(
                    &format!("w-{i}"),
                    &format!("Boundary task number {i} with padding text"),
                    BoardStatus::Todo,
                    WorkOrigin::User,
                    i,
                    "Detail text",
                    "",
                )
            })
            .collect();
        write_workboard(&cfg, &cards);

        // Measure exact full output length under a generous budget.
        std::fs::write(cfg.join("tool_output_budget.toml"), "max_chars = 10000\n").unwrap();
        let full_out = run(&workspace, &json!({}));
        assert!(!full_out.failed, "{}", full_out.text);
        let exact_full = full_out.text.len();

        // At exact_full: all cards fit with no truncation note.
        std::fs::write(
            cfg.join("tool_output_budget.toml"),
            format!("max_chars = {exact_full}\n"),
        )
        .unwrap();
        let at_exact = run(&workspace, &json!({}));
        assert!(!at_exact.failed, "{}", at_exact.text);
        assert_eq!(at_exact.text.len(), exact_full);
        let parsed_exact: Value = serde_json::from_str(&at_exact.text).unwrap();
        assert_eq!(parsed_exact["cards"].as_array().unwrap().len(), 6);
        assert!(
            !parsed_exact["note"].as_str().unwrap().contains("Showing "),
            "{}",
            parsed_exact["note"]
        );

        // At exact_full - 1: truncation note itself must fit inside the budget.
        std::fs::write(
            cfg.join("tool_output_budget.toml"),
            format!("max_chars = {}\n", exact_full - 1),
        )
        .unwrap();
        let below_exact = run(&workspace, &json!({}));
        assert!(!below_exact.failed, "{}", below_exact.text);
        assert!(
            below_exact.text.len() < exact_full,
            "expected <= {}, got {}",
            exact_full - 1,
            below_exact.text.len()
        );
        let parsed_below: Value = serde_json::from_str(&below_exact.text).unwrap();
        let kept = parsed_below["cards"].as_array().unwrap().len();
        assert!(kept < 6, "expected truncation, kept {kept}");
        let note = parsed_below["note"].as_str().unwrap();
        assert!(
            note.contains(&format!("Showing {kept} of 6 matching cards")),
            "{note}"
        );

        // Tight budgets smaller than base_note + truncation suffix still stay <= budget.
        for tight in [180usize, 60usize] {
            std::fs::write(
                cfg.join("tool_output_budget.toml"),
                format!("max_chars = {tight}\n"),
            )
            .unwrap();
            let tight_out = run(&workspace, &json!({}));
            assert!(!tight_out.failed, "{}", tight_out.text);
            assert!(
                tight_out.text.len() <= tight,
                "expected <= {tight}, got {}: {}",
                tight_out.text.len(),
                tight_out.text
            );
            let parsed_tight: Value = serde_json::from_str(&tight_out.text).unwrap();
            assert_eq!(parsed_tight["cards"].as_array().unwrap().len(), 0);
            assert!(parsed_tight["note"].is_string());
        }

        // Zero matching cards under a tight budget never emits "Showing 0 of 0".
        std::fs::write(cfg.join("tool_output_budget.toml"), "max_chars = 180\n").unwrap();
        let nomatch_out = run(&workspace, &json!({"assigned": "nobody"}));
        assert!(!nomatch_out.failed, "{}", nomatch_out.text);
        assert!(
            nomatch_out.text.len() <= 180,
            "expected <= 180, got {}",
            nomatch_out.text.len()
        );
        let parsed_nm: Value = serde_json::from_str(&nomatch_out.text).unwrap();
        assert!(
            !parsed_nm["note"]
                .as_str()
                .unwrap()
                .contains("Showing 0 of 0"),
            "{}",
            parsed_nm["note"]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn many_nested_obsidian_boards_summarize_note_and_keep_cards_within_budget() {
        let (root, cfg, workspace) = temp_env("many-nested-obsidian");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _notion = NotionForTests::set(ErrNotion::new("Notion connector is not connected"));
        let _board = BoardForTests::set(None);
        let _budget = super::super::output_budget::bind(0);

        // Create 50 valid Obsidian Kanban files under nested dirs whose joined
        // paths exceed the default 4,000-char output budget (> 5,000 bytes).
        for i in 0..50 {
            let dir = workspace.join(format!(
                "team-{i:02}/sprint-alpha-beta-gamma/nested-folder-level-one/nested-folder-level-two"
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let content = format!(
                "---\nkanban-plugin: board\n---\n\n## Todo\n\n- [ ] Nested board task {i:02} #Nyx\n"
            );
            std::fs::write(dir.join(format!("kanban-board-{i:02}.md")), content).unwrap();
        }

        let out = run(&workspace, &json!({}));
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.len() <= super::super::output_budget::MIN_CHARS,
            "expected <= {}, got {}",
            super::super::output_budget::MIN_CHARS,
            out.text.len()
        );
        let parsed: Value = serde_json::from_str(&out.text).unwrap();
        let cards = parsed["cards"].as_array().unwrap();
        assert!(
            !cards.is_empty(),
            "summarized source note must still leave room for cards: {}",
            out.text
        );
        let note = parsed["note"].as_str().unwrap();
        assert!(
            note.contains("more"),
            "expected summarized file list: {note}"
        );
        assert!(note.contains('+'), "expected +N more marker: {note}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_discovered_notion_board_query_never_returns_unrelated_pages() {
        struct BoardPlusLandingPage {
            calls: Mutex<Vec<String>>,
        }
        impl crate::board_notion::NotionCall for BoardPlusLandingPage {
            fn call(&self, tool: &str, _args: &Value) -> Result<Value, String> {
                self.calls.lock().unwrap().push(tool.to_string());
                match tool {
                    SEARCH => Ok(json!({
                        "results": [
                            {
                                "type": "data_source",
                                "data_source_url": "collection://db-cc",
                                "title": "Command Center"
                            },
                            {
                                "id": "page-home",
                                "type": "page",
                                "title": "Command Center home"
                            }
                        ]
                    })),
                    QUERY => Ok(json!({ "results": [] })),
                    other => Err(format!("unexpected tool {other}")),
                }
            }
        }

        // Case A: no local cards -> error stating no matching cards, no landing page leaked, no 2nd search.
        let (root_a, cfg_a, ws_a) = temp_env("empty-db-no-local");
        {
            let _cfg = crate::perm::ConfigGuard::set(&cfg_a);
            let fake = Arc::new(BoardPlusLandingPage {
                calls: Mutex::new(Vec::new()),
            });
            let _notion = NotionForTests::set(fake.clone());
            let _board = BoardForTests::set(None);

            let out = run(&ws_a, &json!({}));
            assert!(out.failed, "{}", out.text);
            assert!(out.text.contains("found no matching cards"), "{}", out.text);
            assert!(
                !out.text.contains("Command Center home"),
                "must not leak unrelated search page: {}",
                out.text
            );
            assert_eq!(
                *fake.calls.lock().unwrap(),
                vec![SEARCH.to_string(), QUERY.to_string()]
            );
        }
        let _ = std::fs::remove_dir_all(&root_a);

        // Case B: local Workboard card exists -> returns local card with empty Notion note, never landing page.
        let (root_b, cfg_b, ws_b) = temp_env("empty-db-with-local");
        {
            let _cfg = crate::perm::ConfigGuard::set(&cfg_b);
            let fake = Arc::new(BoardPlusLandingPage {
                calls: Mutex::new(Vec::new()),
            });
            let _notion = NotionForTests::set(fake.clone());
            let _board = BoardForTests::set(None);
            write_workboard(
                &cfg_b,
                &[make_work_card(
                    "w-local",
                    "Real local task",
                    BoardStatus::Todo,
                    WorkOrigin::Agent,
                    1,
                    "",
                    "",
                )],
            );

            let out = run(&ws_b, &json!({}));
            assert!(!out.failed, "{}", out.text);
            assert!(
                !out.text.contains("Command Center home"),
                "must not leak unrelated search page: {}",
                out.text
            );
            let parsed: Value = serde_json::from_str(&out.text).unwrap();
            let cards = parsed["cards"].as_array().unwrap();
            assert_eq!(cards.len(), 1, "{cards:?}");
            assert_eq!(cards[0]["title"], "Real local task");
            assert!(
                parsed["note"]
                    .as_str()
                    .unwrap()
                    .contains("found no matching cards"),
                "{}",
                parsed["note"]
            );
            assert_eq!(
                *fake.calls.lock().unwrap(),
                vec![SEARCH.to_string(), QUERY.to_string()]
            );
        }
        let _ = std::fs::remove_dir_all(&root_b);
    }
}
