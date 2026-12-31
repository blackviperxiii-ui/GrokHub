//! Notion board provider. Talks to the signed-in Notion MCP connector
//! (`https://mcp.notion.com/mcp`). No new token. Tests feed recorded tool
//! results, including the Command Center `Assigned` select filter.

use nyx_core::board_watch::{BoardCard, BoardProvider, BoardState, ClaimProof, ProjectBoard};
use serde::Serialize;
use serde_json::{json, Value};

/// One board Settings → Code can offer in the picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardPick {
    pub id: String,
    pub title: String,
}

const QUERY: &str = "notion-query-data-sources";
const FETCH: &str = "notion-fetch";
const UPDATE: &str = "notion-update-page";
const LIST_LIMIT: u64 = 50;

pub trait NotionCall: Send + Sync {
    fn call(&self, tool: &str, args: &Value) -> Result<Value, String>;
}

/// The app's signed-in Notion connector.
pub struct LiveNotion;

impl NotionCall for LiveNotion {
    fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
        if tool == "notion-search" {
            crate::mcp::notion_picker_call(tool, args)
        } else {
            crate::mcp::notion_board_call(tool, args)
        }
    }
}

pub struct NotionBoard<C> {
    call: C,
}

impl NotionBoard<LiveNotion> {
    pub fn live() -> Self {
        Self { call: LiveNotion }
    }
}

impl<C> NotionBoard<C> {
    pub fn new(call: C) -> Self {
        Self { call }
    }
}

impl<C: NotionCall> NotionBoard<C> {
    fn fetch_properties(&self, card: &BoardCard) -> Result<serde_json::Map<String, Value>, String> {
        let fetched = self.call.call(FETCH, &json!({ "id": card.id }))?;
        properties_of(&payload(&fetched)).ok_or_else(|| "notion claim: no properties".to_string())
    }

    /// Databases from a Notion search. An empty query does not call Notion.
    pub fn list_boards(&self, query: &str) -> Result<Vec<BoardPick>, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let raw = self.call.call(
            "notion-search",
            &json!({
                "query": query,
                "query_type": "internal",
                "page_size": 25,
                "max_highlight_length": 0
            }),
        )?;
        Ok(boards_from_search(&payload(&raw)))
    }
}

/// Pull database rows out of a Notion search payload. Pages are skipped.
pub fn boards_from_search(value: &Value) -> Vec<BoardPick> {
    let mut out = Vec::new();
    collect_boards(value, &mut out);
    out
}

fn collect_boards(value: &Value, out: &mut Vec<BoardPick>) {
    match value {
        Value::String(text) => collect_board_text(text, out),
        Value::Array(items) => {
            for item in items {
                collect_boards(item, out);
            }
        }
        Value::Object(map) => {
            if let Some(pick) = pick_from_object(map) {
                push_board(out, pick);
            }
            for (key, child) in map {
                if key == "highlight" || key == "highlights" {
                    continue;
                }
                collect_boards(child, out);
            }
        }
        _ => {}
    }
}

fn push_board(out: &mut Vec<BoardPick>, pick: BoardPick) {
    if pick.id.is_empty() || out.iter().any(|row| row.id == pick.id) {
        return;
    }
    out.push(pick);
}

fn pick_from_object(map: &serde_json::Map<String, Value>) -> Option<BoardPick> {
    let kind = map
        .get("type")
        .or_else(|| map.get("object"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if kind == "page" || kind == "user" {
        return None;
    }
    let id = map
        .get("data_source_url")
        .or_else(|| map.get("dataSourceUrl"))
        .or_else(|| map.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let database = kind == "database" || kind == "data_source" || id.starts_with("collection://");
    if !database || id.is_empty() {
        return None;
    }
    let title = map
        .get("title")
        .or_else(|| map.get("name"))
        .or_else(|| map.get("Name"))
        .and_then(Value::as_str)
        .unwrap_or(id);
    Some(BoardPick {
        id: id.to_string(),
        title: title.to_string(),
    })
}

fn collect_board_text(text: &str, out: &mut Vec<BoardPick>) {
    let needle = "<data-source url=\"";
    let mut rest = text;
    while let Some(start) = rest.find(needle) {
        rest = &rest[start + needle.len()..];
        let Some(end) = rest.find('"') else { break };
        let id = &rest[..end];
        rest = &rest[end + 1..];
        let title = rest
            .find('>')
            .and_then(|from| {
                let body = &rest[from + 1..];
                body.find("</data-source>").map(|to| body[..to].trim())
            })
            .unwrap_or("");
        if id.starts_with("collection://") {
            push_board(
                out,
                BoardPick {
                    id: id.to_string(),
                    title: if title.is_empty() {
                        id.to_string()
                    } else {
                        title.to_string()
                    },
                },
            );
        }
    }
}

impl<C: NotionCall> BoardProvider for NotionBoard<C> {
    fn id(&self) -> &str {
        "notion"
    }

    fn list_mine(&self, config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
        let raw = self.call.call(QUERY, &mine_query(config))?;
        Ok(cards_from_query(&payload(&raw), config))
    }

    fn claim(&self, config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
        self.call.call(
            UPDATE,
            &update_properties(
                &card.id,
                &one_prop(&config.status_property, &config.in_progress),
            ),
        )?;
        let props = match self.fetch_properties(card) {
            Ok(props) => props,
            Err(err) => {
                let _ = self.release(config, card);
                return Err(err);
            }
        };
        let status = text_prop(&props, &config.status_property);
        let mine = if config.assignee_kind == "person" {
            has_person(props.get(&config.assignee_property))
        } else {
            text_prop(&props, &config.assignee_property) == config.mine
        };
        Ok(ClaimProof {
            confirmed: status == config.in_progress && mine,
        })
    }

    fn write_status(
        &self,
        config: &ProjectBoard,
        card: &BoardCard,
        state: &BoardState,
        pr_url: Option<&str>,
    ) -> Result<(), String> {
        let mut properties = serde_json::Map::new();
        match state {
            BoardState::InProgress => {
                properties.insert(config.status_property.clone(), json!(config.in_progress));
            }
            BoardState::Pr => {
                let url = pr_url.ok_or("a PR link needs a url")?;
                properties.insert(config.pr_property.clone(), json!(url));
            }
            BoardState::Done { reason } => {
                properties.insert(config.status_property.clone(), json!(config.done));
                let mut text = pr_url.unwrap_or("").to_string();
                if !reason.is_empty() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(reason);
                }
                if !text.is_empty() {
                    properties.insert(config.pr_property.clone(), json!(text));
                }
            }
            BoardState::Blocked { reason } => {
                properties.insert(config.status_property.clone(), json!(config.blocked));
                if !reason.is_empty() {
                    properties.insert(config.pr_property.clone(), json!(reason));
                }
            }
        }
        self.call.call(
            UPDATE,
            &update_properties(&card.id, &Value::Object(properties)),
        )?;
        Ok(())
    }

    fn release(&self, config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
        if card.status.is_empty() {
            return Ok(());
        }
        self.call.call(
            UPDATE,
            &update_properties(&card.id, &one_prop(&config.status_property, &card.status)),
        )?;
        Ok(())
    }
}

/// Rows-mode query that filters the assignee property. Select uses `enum_is`.
/// Person uses `person_contains`, and `me` is the relative value.
pub fn mine_query(config: &ProjectBoard) -> Value {
    let filter = if config.assignee_kind == "person" {
        let value = if config.mine == "me" {
            json!({ "type": "relative", "value": "me" })
        } else {
            json!({ "type": "exact", "value": config.mine })
        };
        json!({
            "type": "property",
            "property": config.assignee_property,
            "propertyType": "person",
            "operator": "person_contains",
            "value": value
        })
    } else {
        json!({
            "type": "property",
            "property": config.assignee_property,
            "propertyType": "select",
            "operator": "enum_is",
            "value": { "type": "exact", "value": config.mine }
        })
    };
    json!({
        "data": {
            "mode": "rows",
            "data_source_url": config.board_id,
            "filter": { "type": "group", "operator": "and", "filters": [filter] },
            "limit": LIST_LIMIT
        }
    })
}

fn one_prop(key: &str, value: &str) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert(key.to_string(), json!(value));
    Value::Object(properties)
}

fn update_properties(page_id: &str, properties: &Value) -> Value {
    json!({
        "page_id": page_id,
        "command": "update_properties",
        "properties": properties
    })
}

fn payload(raw: &Value) -> Value {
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

/// Cards from a rows-mode query. A select board keeps the rows whose assignee
/// is `mine`. A person board trusts the query's `person_contains` filter, so
/// every row with a page url is mine.
fn cards_from_query(value: &Value, config: &ProjectBoard) -> Vec<BoardCard> {
    let Some(rows) = value.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let person = config.assignee_kind == "person";
    rows.iter()
        .filter_map(|row| {
            let who = row
                .get(&config.assignee_property)
                .and_then(Value::as_str)
                .unwrap_or("");
            if !person && who != config.mine {
                return None;
            }
            let url = row
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let id = page_id(&url);
            if id.is_empty() {
                return None;
            }
            let title = row
                .get("Name")
                .or_else(|| row.get("title"))
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_string();
            Some(BoardCard {
                id,
                title,
                url,
                assignee: config.mine.clone(),
                status: row
                    .get(&config.status_property)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        })
        .collect()
}

fn page_id(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("")
        .to_string()
}

fn properties_of(value: &Value) -> Option<serde_json::Map<String, Value>> {
    if let Some(props) = value.get("properties").and_then(Value::as_object) {
        return Some(props.clone());
    }
    let text = value.as_str()?;
    let start = text.find("<properties>")? + "<properties>".len();
    let end = text[start..].find("</properties>")? + start;
    serde_json::from_str(&text[start..end]).ok()
}

/// A person cell holds user ids, as an array or as a JSON array in a string.
fn has_person(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(ids)) => !ids.is_empty(),
        Some(Value::String(text)) => match serde_json::from_str::<Vec<Value>>(text) {
            Ok(ids) => !ids.is_empty(),
            Err(_) => !text.trim().is_empty(),
        },
        _ => false,
    }
}

fn text_prop(props: &serde_json::Map<String, Value>, name: &str) -> String {
    props
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::board_watch::{
        exercise_contract, save_config, tick, Registry, WatchConfig, DEFAULT_POLL_MS,
    };
    use std::sync::{Arc, Mutex};

    struct Tape {
        calls: Mutex<Vec<(String, Value)>>,
        answers: Mutex<Vec<Result<Value, String>>>,
    }

    impl Tape {
        fn new(answers: Vec<Result<Value, String>>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answers: Mutex::new(answers),
            }
        }
    }

    impl NotionCall for &Tape {
        fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
            (*self).call(tool, args)
        }
    }

    impl NotionCall for Tape {
        fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push((tool.to_string(), args.clone()));
            self.answers
                .lock()
                .unwrap()
                .pop()
                .unwrap_or(Err("no scripted notion answer".into()))
        }
    }

    /// A data source that keeps its rows: a query lists them, an update writes
    /// a page's properties, and a fetch reads them back.
    struct Database {
        rows: Mutex<Vec<Value>>,
    }

    impl Database {
        fn new(rows: Vec<Value>) -> Self {
            Self {
                rows: Mutex::new(rows),
            }
        }

        fn status(&self, id: &str) -> Value {
            self.rows
                .lock()
                .unwrap()
                .iter()
                .find(|row| row["url"].as_str().map(page_id).as_deref() == Some(id))
                .map(|row| row["Status"].clone())
                .unwrap_or(Value::Null)
        }
    }

    impl NotionCall for Database {
        fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
            let mut rows = self.rows.lock().unwrap();
            if tool == QUERY {
                return Ok(json!({ "results": rows.clone() }));
            }
            let id = args
                .get("page_id")
                .or_else(|| args.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let row = rows
                .iter_mut()
                .find(|row| row["url"].as_str().map(page_id).as_deref() == Some(id))
                .ok_or_else(|| format!("no page {id}"))?;
            match tool {
                UPDATE => {
                    for (key, value) in args["properties"].as_object().into_iter().flatten() {
                        row[key] = value.clone();
                    }
                    Ok(json!({}))
                }
                FETCH => Ok(json!({ "properties": row.clone() })),
                _ => Err(format!("unexpected {tool}")),
            }
        }
    }

    fn watch_dir(name: &str, board: ProjectBoard) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-board-notion-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        save_config(
            &dir,
            &WatchConfig {
                enabled: true,
                poll_ms: DEFAULT_POLL_MS,
                projects: vec![board],
            },
        )
        .unwrap();
        dir
    }

    fn command_center() -> ProjectBoard {
        let mut board = ProjectBoard::notion(
            "loadout",
            "collection://f66443ba-e39d-4eeb-b8fd-14c2d87c3da1",
            "Code",
        );
        board.in_progress = "Working on it now".into();
        board.done = "Done".into();
        board.blocked = "Waiting".into();
        board.pr_property = "Result".into();
        board
    }

    #[test]
    fn the_assignee_select_filter_matches_the_command_center_board() {
        let query = mine_query(&command_center());
        assert_eq!(
            query,
            serde_json::json!({
                "data": {
                    "mode": "rows",
                    "data_source_url": "collection://f66443ba-e39d-4eeb-b8fd-14c2d87c3da1",
                    "filter": {
                        "type": "group",
                        "operator": "and",
                        "filters": [{
                            "type": "property",
                            "property": "Assigned",
                            "propertyType": "select",
                            "operator": "enum_is",
                            "value": { "type": "exact", "value": "Code" }
                        }]
                    },
                    "limit": 50
                }
            })
        );
    }

    #[test]
    fn a_person_assignee_uses_the_person_filter_and_me_is_relative() {
        let mut board = ProjectBoard::notion("proj", "collection://board", "me");
        board.assignee_kind = "person".into();
        board.assignee_property = "Owner".into();
        let filter = mine_query(&board)["data"]["filter"]["filters"][0].clone();
        assert_eq!(filter["propertyType"], "person");
        assert_eq!(filter["operator"], "person_contains");
        assert_eq!(filter["value"]["type"], "relative");
        assert_eq!(filter["value"]["value"], "me");
    }

    #[test]
    fn rows_keep_only_the_mine_assignee() {
        let raw = serde_json::json!({
            "results": [
                {
                    "Name": "Mine card",
                    "Assigned": "Code",
                    "Status": "Ready for work",
                    "url": "https://app.notion.com/p/card-mine"
                },
                {
                    "Name": "Someone else",
                    "Assigned": "Cursor",
                    "Status": "Ready for work",
                    "url": "https://app.notion.com/p/card-other"
                }
            ],
            "has_more": false
        });
        let cards = cards_from_query(
            &raw,
            &ProjectBoard::notion("proj", "collection://board", "Code"),
        );
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, "card-mine");
        assert_eq!(cards[0].assignee, "Code");
        assert_eq!(cards[0].title, "Mine card");
        assert_eq!(cards[0].status, "Ready for work");
    }

    #[test]
    fn a_poll_starts_the_ready_page_and_leaves_done_and_blocked_pages_alone() {
        let board = ProjectBoard::notion("proj-1", "collection://board", "Code");
        let dir = watch_dir("lanes", board);
        let row = |id: &str, status: &str| {
            json!({
                "Name": format!("Card {id}"),
                "Assigned": "Code",
                "Status": status,
                "url": format!("https://app.notion.com/p/{id}")
            })
        };
        let database = Arc::new(NotionBoard::new(Database::new(vec![
            row("card-ready", "Ready"),
            row("card-done", "Done"),
            row("card-blocked", "Blocked"),
        ])));
        let mut registry = Registry::new();
        registry.insert(database.clone());
        let mut opened = Vec::new();
        let seen = tick(&dir, &registry, 1_800_000_000_000, 7, &mut |order| {
            opened.push(order.card_id.clone());
            Ok("shell-board-1".into())
        });
        assert_eq!(opened, vec!["card-ready".to_string()]);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(database.call.status("card-ready"), "In Progress");
        assert_eq!(database.call.status("card-done"), "Done");
        assert_eq!(database.call.status("card-blocked"), "Blocked");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn person_board() -> ProjectBoard {
        let mut board = ProjectBoard::notion("proj-1", "collection://board", "me");
        board.assignee_kind = "person".into();
        board.assignee_property = "Owner".into();
        board
    }

    fn person_row(id: &str, owner: Value) -> Value {
        json!({
            "Name": format!("Card {id}"),
            "Owner": owner,
            "Status": "Ready",
            "url": format!("https://app.notion.com/p/{id}")
        })
    }

    const OWNER: &str = "user://11111111-1111-1111-1111-111111111111";

    #[test]
    fn a_person_board_lists_every_row_the_me_filter_returned() {
        let provider = NotionBoard::new(Database::new(vec![
            person_row("card-a", json!(format!("[\"{OWNER}\"]"))),
            person_row("card-b", json!([OWNER])),
        ]));
        let cards = provider.list_mine(&person_board()).unwrap();
        let card = |id: &str| BoardCard {
            id: id.into(),
            title: format!("Card {id}"),
            url: format!("https://app.notion.com/p/{id}"),
            assignee: "me".into(),
            status: "Ready".into(),
        };
        assert_eq!(cards, vec![card("card-a"), card("card-b")]);
    }

    #[test]
    fn a_person_board_claims_and_starts_its_card() {
        let dir = watch_dir("person", person_board());
        let database = Arc::new(NotionBoard::new(Database::new(vec![person_row(
            "card-a",
            json!([OWNER]),
        )])));
        let mut registry = Registry::new();
        registry.insert(database.clone());
        let mut opened = Vec::new();
        let seen = tick(&dir, &registry, 1_800_000_000_000, 7, &mut |order| {
            opened.push(order.card_id.clone());
            Ok("shell-board-1".into())
        });
        assert_eq!(opened, vec!["card-a".to_string()]);
        assert!(seen.errors.is_empty(), "{:?}", seen.errors);
        assert_eq!(database.call.status("card-a"), "In Progress");
        let _ = std::fs::remove_dir_all(&dir);

        let unowned = NotionBoard::new(Database::new(vec![person_row("card-c", json!([]))]));
        let card = unowned.list_mine(&person_board()).unwrap().remove(0);
        let proof = unowned.claim(&person_board(), &card).unwrap();
        assert!(!proof.confirmed);
    }

    #[test]
    fn notion_passes_the_shared_contract_and_a_failed_write_is_an_error() {
        let board = ProjectBoard::notion("proj-1", "collection://board", "Code");
        let fetch = serde_json::json!({
            "content": [{
                "type": "text",
                "text": "<properties>\n{\"Status\":\"In Progress\",\"Assigned\":\"Code\",\"Name\":\"Mine\"}\n</properties>"
            }]
        });
        // Tape pops, so the last answer is the first call.
        let tape = Tape::new(vec![
            Ok(serde_json::json!({})),
            Ok(serde_json::json!({})),
            Ok(serde_json::json!({})),
            Ok(serde_json::json!({})),
            Ok(serde_json::json!({})),
            Ok(fetch),
            Ok(serde_json::json!({})),
            Ok(serde_json::json!({
                "results": [{
                    "Name": "Mine",
                    "Assigned": "Code",
                    "Status": "Ready",
                    "url": "https://app.notion.com/p/card-mine"
                }]
            })),
        ]);
        let provider = NotionBoard::new(&tape);
        exercise_contract(&provider, &board).unwrap();
        let calls = tape.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, QUERY);
        assert_eq!(calls[0].1, mine_query(&board));
        assert_eq!(calls[1].0, UPDATE);
        assert_eq!(calls[1].1["properties"]["Status"], "In Progress");
        assert_eq!(calls[2].0, FETCH);
        assert_eq!(calls[2].1["id"], "card-mine");
        assert_eq!(calls[3].1["properties"]["Status"], "In Progress");
        assert_eq!(calls[4].1["properties"]["PR"], "https://example.com/pr/1");
        assert_eq!(calls[5].1["properties"]["Status"], "Done");
        assert_eq!(
            calls[5].1["properties"]["PR"],
            "https://example.com/pr/1\nshipped"
        );
        assert_eq!(calls[6].1["properties"]["Status"], "Blocked");
        assert_eq!(calls[6].1["properties"]["PR"], "needs a decision");
        assert_eq!(calls[7].1["properties"]["Status"], "Ready");

        let failing = Tape::new(vec![Err("notion write failed".into())]);
        let err = NotionBoard::new(&failing)
            .write_status(
                &board,
                &BoardCard {
                    id: "card-mine".into(),
                    title: "Mine".into(),
                    url: "https://app.notion.com/p/card-mine".into(),
                    assignee: "Code".into(),
                    status: "Ready".into(),
                },
                &BoardState::InProgress,
                None,
            )
            .unwrap_err();
        assert_eq!(err, "notion write failed");
    }

    #[test]
    fn a_claim_whose_read_back_fails_puts_the_status_back_and_a_failed_write_writes_nothing() {
        /// A database whose fetch answers `fetch` instead of the page.
        struct BadFetch {
            database: Database,
            fetch: Result<Value, String>,
        }
        impl NotionCall for BadFetch {
            fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
                if tool == FETCH {
                    return self.fetch.clone();
                }
                self.database.call(tool, args)
            }
        }
        let board = ProjectBoard::notion("proj-1", "collection://board", "Code");
        for (fetch, error) in [
            (
                Err("notion-fetch timed out".to_string()),
                "notion-fetch timed out",
            ),
            (Ok(json!({ "content": [] })), "notion claim: no properties"),
        ] {
            let provider = NotionBoard::new(BadFetch {
                database: Database::new(vec![json!({
                    "Name": "Mine",
                    "Assigned": "Code",
                    "Status": "Ready",
                    "url": "https://app.notion.com/p/card-mine"
                })]),
                fetch,
            });
            let card = provider.list_mine(&board).unwrap().remove(0);
            assert_eq!(provider.claim(&board, &card).unwrap_err(), error);
            assert_eq!(provider.call.database.status("card-mine"), "Ready");
        }

        let failing = Tape::new(vec![Err("notion write failed".into())]);
        let card = BoardCard {
            id: "card-mine".into(),
            title: "Mine".into(),
            url: "https://app.notion.com/p/card-mine".into(),
            assignee: "Code".into(),
            status: "Ready".into(),
        };
        let err = NotionBoard::new(&failing).claim(&board, &card).unwrap_err();
        assert_eq!(err, "notion write failed");
        let tools: Vec<String> = failing
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|(tool, _)| tool.clone())
            .collect();
        assert_eq!(tools, vec![UPDATE.to_string()]);
    }

    #[test]
    fn the_live_caller_refuses_a_tool_outside_the_board_list() {
        let err =
            crate::mcp::notion_board_call("notion-search", &serde_json::json!({})).unwrap_err();
        assert_eq!(err, "board watcher does not call notion-search");
        let picker = crate::mcp::notion_picker_call("notion-update-page", &serde_json::json!({}))
            .unwrap_err();
        assert_eq!(picker, "board picker does not call notion-update-page");
    }

    #[test]
    fn a_search_lists_the_database_and_skips_the_page() {
        let tape = Tape::new(vec![Ok(json!({
            "results": [
                {
                    "title": "Example board",
                    "url": "collection://11111111-1111-1111-1111-111111111111",
                    "type": "database"
                },
                {
                    "title": "A note",
                    "url": "https://example.com/note",
                    "type": "page"
                }
            ]
        }))]);
        let boards = NotionBoard::new(&tape).list_boards("Example").unwrap();
        assert_eq!(
            boards,
            vec![BoardPick {
                id: "collection://11111111-1111-1111-1111-111111111111".into(),
                title: "Example board".into(),
            }]
        );
        let calls = tape.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "notion-search");
        assert_eq!(calls[0].1["query"], "Example");
        assert_eq!(calls[0].1["query_type"], "internal");
        assert!(NotionBoard::new(&tape)
            .list_boards("  ")
            .unwrap()
            .is_empty());
        assert!(tape.calls.lock().unwrap().len() == 1);

        let marked = boards_from_search(&json!(
            "<data-source url=\"collection://22222222-2222-2222-2222-222222222222\">Nyx Agent</data-source>"
        ));
        assert_eq!(marked.len(), 1);
        assert_eq!(
            marked[0].id,
            "collection://22222222-2222-2222-2222-222222222222"
        );
        assert_eq!(marked[0].title, "Nyx Agent");
    }
}
