//! `session_search`: find something said in an earlier chat, with no model
//! call. The user's and the assistant's messages from `sessions/*.jsonl` are
//! kept in an SQLite FTS5 table with the trigram tokenizer, so any piece of
//! a word matches. The session files stay the truth: before each search,
//! files that changed are read again and deleted chats leave the index, so
//! a deleted chat is never found.
//!
//! What is indexed passes [`nyx_core::redact_secrets`] first, so a key
//! pasted into a chat is neither stored here nor found. Tool calls and their
//! output are not indexed, only what was said. Scratch chats are never
//! indexed, and a scratch chat can't search (see `crate::scratch`).
//!
//! A run that started from a paired browser's words finds and reads only the
//! chats a browser started, never one this computer's window started, open
//! or closed ([`crate::web_origin::Readable`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, TransactionBehavior};
use serde_json::{json, Value};

use super::ToolOutput;
use crate::web_origin::Readable;

pub const NAME: &str = "session_search";
/// Hits on one page.
const PAGE_HITS: usize = 10;
/// Messages one read around a hit shows.
const AROUND: usize = 8;
/// Characters a hit's excerpt keeps on each side of the match.
const EXCERPT_SIDE: usize = 80;
/// Characters one message shows when reading around a hit.
const MESSAGE_SHOWN: usize = 1_200;
/// The trigram tokenizer needs three characters to match.
const QUERY_MIN: usize = 3;

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Search the user's earlier chats on this computer for something that was said, with no model call. Matches any piece of a word (3 or more characters) in past user and assistant messages, newest chats first, never this chat. Each hit names its chat and line. To read the messages around a hit, call again with that chat and line and no query. Quote what it returns; don't guess at old chats.",
        "parameters": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Text to find, 3 or more characters."},
                "page": {"type": "integer", "minimum": 1, "description": "Page of hits, from 1."},
                "chat": {"type": "string", "description": "A chat id from a hit, to read around it."},
                "line": {"type": "integer", "minimum": 0, "description": "The hit's line in that chat."}
            },
            "required": [],
            "additionalProperties": false
        }
    })
}

fn index_path(config_dir: &Path) -> PathBuf {
    config_dir.join("session_search.sqlite")
}

fn open(config_dir: &Path) -> rusqlite::Result<Connection> {
    // Mesh sync rebuilds the same file, maybe right now.
    let db = nyx_core::sqlite_wal::open_wal(&index_path(config_dir))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chats(id TEXT PRIMARY KEY, stamp TEXT NOT NULL, title TEXT NOT NULL, created INTEGER NOT NULL);
         CREATE VIRTUAL TABLE IF NOT EXISTS said USING fts5(chat UNINDEXED, line UNINDEXED, role UNINDEXED, text, tokenize='trigram');",
    )?;
    Ok(db)
}

/// The session files now on disk, by id, with a stamp that changes on write.
fn on_disk(sessions: &Path) -> HashMap<String, String> {
    let Ok(rd) = std::fs::read_dir(sessions) else {
        return HashMap::new();
    };
    rd.flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                return None;
            }
            let id = path.file_stem()?.to_str()?.to_string();
            if crate::scratch::is_scratch(&id) {
                return None;
            }
            let meta = entry.metadata().ok()?;
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            Some((id, format!("{}-{modified}", meta.len())))
        })
        .collect()
}

/// Bring the index up to date with the session files.
fn refresh(db: &mut Connection) -> rusqlite::Result<()> {
    let disk = on_disk(&crate::session::sessions_dir());
    let known: HashMap<String, String> = db
        .prepare("SELECT id, stamp FROM chats")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if known == disk {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for id in known.keys().filter(|id| !disk.contains_key(*id)) {
        tx.execute("DELETE FROM said WHERE chat = ?1", [id])?;
        tx.execute("DELETE FROM chats WHERE id = ?1", [id])?;
    }
    for (id, stamp) in &disk {
        if known.get(id) == Some(stamp) {
            continue;
        }
        tx.execute("DELETE FROM said WHERE chat = ?1", [id])?;
        tx.execute("DELETE FROM chats WHERE id = ?1", [id])?;
        let Ok(info) = crate::session::load_session(id) else {
            continue;
        };
        for (line, (role, text)) in crate::session::message_pairs(&info).iter().enumerate() {
            let text = nyx_core::redact_secrets(text);
            if text.trim().is_empty() {
                continue;
            }
            tx.execute(
                "INSERT INTO said(chat, line, role, text) VALUES (?1, ?2, ?3, ?4)",
                params![id, line as i64, role, text],
            )?;
        }
        tx.execute(
            "INSERT INTO chats(id, stamp, title, created) VALUES (?1, ?2, ?3, ?4)",
            params![id, stamp, info.title, info.created as i64],
        )?;
    }
    tx.commit()
}

/// `text` cut to about [`EXCERPT_SIDE`] characters each side of `needle`.
fn excerpt(text: &str, needle: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = flat.to_lowercase();
    let at = lower.find(&needle.to_lowercase()).unwrap_or(0);
    // Lowercasing can change byte lengths, so work in characters.
    let at_char = lower[..at].chars().count();
    let chars: Vec<char> = flat.chars().collect();
    let start = at_char.saturating_sub(EXCERPT_SIDE);
    let end = (at_char + needle.chars().count() + EXCERPT_SIDE).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out.insert(0, '…');
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// `YYYY-MM-DD` (UTC) for a time in milliseconds.
fn day(created_ms: i64) -> String {
    // Days to a civil date (Howard Hinnant's algorithm).
    let z = created_ms.max(0) / 86_400_000 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The chats a search may return, as SQL reads them: `NULL` is every chat,
/// else a JSON array of ids.
fn readable_param(readable: &Readable) -> Option<String> {
    match readable {
        Readable::Every => None,
        Readable::Only(chats) => Some(serde_json::to_string(chats).unwrap_or_else(|_| "[]".into())),
    }
}

/// One page of hits for `query`, newest chats first, leaving out `skip`, as a
/// window run searches.
#[cfg(test)]
fn search(
    config_dir: &Path,
    query: &str,
    page: usize,
    skip: Option<&str>,
) -> Result<String, String> {
    search_in(config_dir, query, page, skip, &Readable::Every)
}

/// One page of hits for `query`, newest chats first, leaving out `skip`,
/// among only the chats `readable` lets the run read.
pub fn search_in(
    config_dir: &Path,
    query: &str,
    page: usize,
    skip: Option<&str>,
    readable: &Readable,
) -> Result<String, String> {
    let query = query.trim();
    if query.chars().count() < QUERY_MIN {
        return Err(format!("Search for {QUERY_MIN} or more characters."));
    }
    let mut db = open(config_dir).map_err(|e| e.to_string())?;
    refresh(&mut db).map_err(|e| e.to_string())?;
    let phrase = format!("\"{}\"", query.replace('"', "\"\""));
    let skip = skip.unwrap_or_default();
    let only = readable_param(readable);
    let total: i64 = db
        .query_row(
            "SELECT count(*) FROM said WHERE said MATCH ?1 AND chat != ?2
             AND (?3 IS NULL OR chat IN (SELECT value FROM json_each(?3)))",
            params![phrase, skip, only],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if total == 0 {
        return Ok(format!("No earlier chat has \"{query}\"."));
    }
    let pages = (total as usize).div_ceil(PAGE_HITS);
    let page = page.clamp(1, pages);
    let mut stmt = db
        .prepare(
            "SELECT s.chat, s.line, s.role, s.text, c.title, c.created FROM said s JOIN chats c ON c.id = s.chat
             WHERE said MATCH ?1 AND s.chat != ?2 AND (?5 IS NULL OR s.chat IN (SELECT value FROM json_each(?5)))
             ORDER BY c.created DESC, s.chat, s.line LIMIT ?3 OFFSET ?4",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(
            params![
                phrase,
                skip,
                PAGE_HITS as i64,
                ((page - 1) * PAGE_HITS) as i64,
                only
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    let mut out = format!("{total} hits for \"{query}\", page {page} of {pages}.\n");
    for row in rows {
        let (chat, line, role, text, title, created) = row.map_err(|e| e.to_string())?;
        out.push_str(&format!(
            "\n- chat {chat} \"{title}\" ({}), line {line}, {role}: {}",
            day(created),
            excerpt(&text, query)
        ));
    }
    if page < pages {
        out.push_str(&format!("\n\nMore: page {}.", page + 1));
    }
    Ok(out)
}

/// The messages around `line` in one chat, as a window run reads them.
#[cfg(test)]
fn around(config_dir: &Path, chat: &str, line: usize) -> Result<String, String> {
    around_in(config_dir, chat, line, &Readable::Every)
}

/// The messages around `line` in one chat, for a run that reads only what
/// `readable` lets it. A chat it may not read is one with no such id, so a
/// refusal tells nothing of it.
pub fn around_in(
    config_dir: &Path,
    chat: &str,
    line: usize,
    readable: &Readable,
) -> Result<String, String> {
    if !readable.sees(chat) {
        return Err(format!("No earlier chat has the id {chat}."));
    }
    let mut db = open(config_dir).map_err(|e| e.to_string())?;
    refresh(&mut db).map_err(|e| e.to_string())?;
    let title: String = db
        .query_row("SELECT title FROM chats WHERE id = ?1", [chat], |r| {
            r.get(0)
        })
        .map_err(|_| format!("No earlier chat has the id {chat}."))?;
    let from = line.saturating_sub(AROUND / 2);
    let mut stmt = db
        .prepare(
            "SELECT line, role, text FROM said WHERE chat = ?1 AND line >= ?2 ORDER BY line LIMIT ?3",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![chat, from as i64, AROUND as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = format!("Chat {chat} \"{title}\", from line {from}:\n");
    let mut last = None;
    for row in rows {
        let (n, role, text) = row.map_err(|e| e.to_string())?;
        let mut shown: String = text.chars().take(MESSAGE_SHOWN).collect();
        if shown.len() < text.len() {
            shown.push('…');
        }
        out.push_str(&format!("\n[{n}] {role}: {shown}\n"));
        last = Some(n);
    }
    match last {
        None => Ok(format!("Chat {chat} has nothing from line {from} on.")),
        Some(n) => {
            out.push_str(&format!("\nMore: line {}.", n + 1 + (AROUND / 2) as i64));
            Ok(out)
        }
    }
}

pub fn run(session: Option<&str>, args: &Value) -> ToolOutput {
    let dir = crate::perm::config_dir();
    let text = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
    };
    let number = |k: &str| args.get(k).and_then(Value::as_u64);
    // What the run that searches may read: a browser run, only the chats a
    // browser started.
    let readable = Readable::for_session(&dir, session);
    let result = match (text("chat"), number("line")) {
        (chat, Some(line)) if !chat.is_empty() && text("query").is_empty() => {
            around_in(&dir, chat, line as usize, &readable)
        }
        _ => search_in(
            &dir,
            text("query"),
            number("page").unwrap_or(1) as usize,
            session,
            &readable,
        ),
    };
    match result {
        Ok(text) => ToolOutput::ok(text),
        Err(why) => ToolOutput::err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::record_turn;
    use crate::{ContentPart, InputItem, Usage};

    fn said(role: &str, text: &str) -> InputItem {
        InputItem::Message {
            role: role.into(),
            content: vec![ContentPart::InputText(text.into())],
        }
    }

    fn turn(id: &str, ask: &str, answer: &str) {
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &[said("user", ask), said("assistant", answer)],
            &Usage::default(),
            "pool",
            ask,
        )
        .unwrap();
    }

    #[test]
    fn the_index_is_wal_with_a_five_second_wait() {
        let dir = crate::harness::test_dir("session-search-wal");
        let db = open(&dir).unwrap();
        let mode: String = db
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        let wait: i64 = db
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!((mode.as_str(), wait), ("wal", 5000));
    }

    /// The agent's searches and mesh sync's rebuilds share one file.
    #[test]
    fn searches_and_mesh_rebuilds_at_the_same_time_all_succeed() {
        let dir = crate::harness::test_dir("session-search-race");
        let _config = crate::perm::ConfigGuard::set(&dir);
        for n in 0..10 {
            turn(&format!("shell-{n}"), "ferry times", "It leaves at 7:15.");
        }
        let start = std::sync::Barrier::new(6);
        std::thread::scope(|s| {
            for n in 0..6 {
                let (dir, start) = (&dir, &start);
                s.spawn(move || {
                    let _config = crate::perm::ConfigGuard::set(dir);
                    start.wait();
                    for i in 0..10 {
                        // A new chat each time, so every pass has rows to write.
                        turn(&format!("shell-{n}-{i}"), "bus times", "At noon.");
                        if n % 2 == 0 {
                            nyx_core::mesh_chat::rebuild_session_search_index(dir).unwrap();
                        } else {
                            let found = search(dir, "ferry", 1, None).unwrap();
                            assert!(found.starts_with("10 hits"), "{found}");
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn past_chats_are_found_by_any_piece_of_a_word_and_this_chat_is_left_out() {
        let dir = crate::harness::test_dir("session-search-find");
        let _config = crate::perm::ConfigGuard::set(&dir);
        turn(
            "shell-a",
            "where did I park the trailer",
            "Lot B, by the harbor ferry.",
        );
        turn(
            "shell-b",
            "remind me about the ferry times",
            "The harbor ferry leaves at 7:15.",
        );
        turn("shell-now", "what about the ferry", "Let me look.");

        let found = search(&dir, "ferr", 1, Some("shell-now")).unwrap();
        assert!(
            found.starts_with("3 hits for \"ferr\", page 1 of 1.\n"),
            "{found}"
        );
        assert!(
            found.contains("line 1, assistant: Lot B, by the harbor ferry."),
            "{found}"
        );
        assert!(
            found.contains("line 0, user: remind me about the ferry times"),
            "{found}"
        );
        assert!(!found.contains("shell-now"), "{found}");

        assert_eq!(
            search(&dir, "submarine", 1, None).unwrap(),
            "No earlier chat has \"submarine\"."
        );
        assert_eq!(
            search(&dir, "fe", 1, None).unwrap_err(),
            "Search for 3 or more characters."
        );
    }

    #[test]
    fn reading_around_a_hit_shows_its_neighbours() {
        let dir = crate::harness::test_dir("session-search-around");
        let _config = crate::perm::ConfigGuard::set(&dir);
        turn("shell-a", "first question", "first answer");
        turn("shell-a", "second question", "second answer");
        let shown = around(&dir, "shell-a", 2).unwrap();
        assert_eq!(
            shown,
            "Chat shell-a \"first question\", from line 0:\n\n[0] user: first question\n\n[1] assistant: first answer\n\n[2] user: second question\n\n[3] assistant: second answer\n\nMore: line 8."
        );
        assert_eq!(
            around(&dir, "shell-gone", 0).unwrap_err(),
            "No earlier chat has the id shell-gone."
        );
    }

    #[test]
    fn a_deleted_chat_leaves_the_index_and_an_edited_one_is_read_again() {
        let dir = crate::harness::test_dir("session-search-fresh");
        let _config = crate::perm::ConfigGuard::set(&dir);
        turn("shell-a", "the walrus question", "walrus answer");
        assert!(search(&dir, "walrus", 1, None)
            .unwrap()
            .starts_with("2 hits"));
        turn("shell-a", "more walrus", "still walrus");
        assert!(search(&dir, "walrus", 1, None)
            .unwrap()
            .starts_with("4 hits"));
        std::fs::remove_file(crate::session::sessions_dir().join("shell-a.jsonl")).unwrap();
        assert_eq!(
            search(&dir, "walrus", 1, None).unwrap(),
            "No earlier chat has \"walrus\"."
        );
    }

    #[test]
    fn keys_and_scratch_chats_are_never_indexed() {
        let dir = crate::harness::test_dir("session-search-private");
        let _config = crate::perm::ConfigGuard::set(&dir);
        turn("shell-a", "my key is sk-abcdefghijklmnopqrstuv ok", "noted");
        turn("shell-scratch-b", "secret plans for the walrus", "ok");
        assert_eq!(
            search(&dir, "abcdefghij", 1, None).unwrap(),
            "No earlier chat has \"abcdefghij\"."
        );
        assert_eq!(
            search(&dir, "walrus", 1, None).unwrap(),
            "No earlier chat has \"walrus\"."
        );
    }

    #[test]
    fn hits_page_ten_at_a_time() {
        let dir = crate::harness::test_dir("session-search-pages");
        let _config = crate::perm::ConfigGuard::set(&dir);
        for n in 0..6 {
            turn(&format!("shell-{n}"), &format!("otter {n}"), "otter reply");
        }
        let first = search(&dir, "otter", 1, None).unwrap();
        assert!(
            first.starts_with("12 hits for \"otter\", page 1 of 2."),
            "{first}"
        );
        assert!(first.ends_with("More: page 2."), "{first}");
        assert_eq!(first.matches("\n- chat ").count(), 10);
        let second = search(&dir, "otter", 9, None).unwrap();
        assert!(
            second.starts_with("12 hits for \"otter\", page 2 of 2."),
            "{second}"
        );
        assert_eq!(second.matches("\n- chat ").count(), 2);
    }

    /// What the run `session` gets back from a tool call, as its agent makes it.
    fn call(session: Option<&str>, name: &str, args: Value) -> (bool, String) {
        let dir = crate::perm::config_dir();
        let stop = || false;
        let ctx = crate::tools::ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session,
            live: None,
        };
        let out = crate::tools::dispatch(&ctx, name, &args.to_string());
        (out.failed, out.text)
    }

    /// A run that started from a paired browser's words finds and reads only
    /// the chats a browser started: the browser's chat, its helper, the run
    /// of a job a browser wrote, and a routine's step run inside one of them.
    /// A window chat, saved and closed, is as if it weren't there. A window
    /// run finds every chat.
    #[test]
    fn a_browser_run_finds_and_reads_only_the_chats_a_browser_started() {
        use crate::web_origin::RunOrigin;
        let dir = crate::harness::test_dir("session-search-web");
        let _config = crate::perm::ConfigGuard::set(&dir);
        turn("shell-desk-1", "my locker code is 4321", "Noted.");
        turn("shell-web-2", "which locker is mine", "Locker 12.");
        crate::web_origin::note_chat(&dir, "shell-web-1").unwrap();
        crate::web_origin::note_chat(&dir, "shell-web-2").unwrap();
        crate::web_origin::start_run(&dir, "shell-auto-webjob-3-1", RunOrigin::Browser).unwrap();
        let web_day = day(crate::session::load_session("shell-web-2").unwrap().created as i64);
        let web_hits = format!(
            "2 hits for \"locker\", page 1 of 1.\n\n\
             - chat shell-web-2 \"which locker is mine\" ({web_day}), line 0, user: which locker is mine\n\
             - chat shell-web-2 \"which locker is mine\" ({web_day}), line 1, assistant: Locker 12."
        );
        let gone = (true, "No earlier chat has the id shell-desk-1.".to_string());
        let find = json!({ "query": "locker" });
        let read = json!({ "chat": "shell-desk-1", "line": 0 });
        for run in [
            "shell-web-1",
            "shell-web-1/helper-2",
            "shell-auto-webjob-3-1",
        ] {
            assert_eq!(
                call(Some(run), NAME, find.clone()),
                (false, web_hits.clone()),
                "{run}"
            );
            assert_eq!(call(Some(run), NAME, read.clone()), gone, "{run}");
        }

        // A window run finds the window's chat and reads around its line.
        let (failed, found) = call(Some("shell-desk-9"), NAME, find.clone());
        assert!(!failed);
        assert!(
            found.starts_with("3 hits for \"locker\", page 1 of 1.\n"),
            "{found}"
        );
        assert!(
            found.contains("line 0, user: my locker code is 4321"),
            "{found}"
        );
        let (failed, shown) = call(Some("shell-desk-9"), NAME, read.clone());
        assert!(!failed);
        assert!(
            shown.contains("[0] user: my locker code is 4321"),
            "{shown}"
        );

        // A routine's step has no session of its own: it searches as the run
        // whose agent ran the routine.
        let routine = nyx_core::routine::routines_dir(&dir).join("find-locker");
        std::fs::create_dir_all(&routine).unwrap();
        std::fs::write(
            routine.join(nyx_core::routine::FILE),
            json!({
                "version": 1, "name": "find-locker", "triggers": ["chat"],
                "steps": [{ "id": "find", "tool": NAME, "args": { "query": "locker" } }],
                "result": "{{find.stdout}}"
            })
            .to_string(),
        )
        .unwrap();
        let by_routine = |run: &str| {
            let (failed, text) = call(Some(run), "run_routine", json!({ "name": "find-locker" }));
            assert!(!failed, "{text}");
            text
        };
        let web = by_routine("shell-web-1");
        assert!(web.contains("2 hits for \"locker\""), "{web}");
        assert!(!web.contains("4321"), "{web}");
        let desk = by_routine("shell-desk-9");
        assert!(desk.contains("3 hits for \"locker\""), "{desk}");
        assert!(desk.contains("my locker code is 4321"), "{desk}");
    }

    #[test]
    fn a_day_reads_as_its_utc_date() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_795_651_200_000), "2026-11-26");
        assert_eq!(day(1_795_651_199_999), "2026-11-25");
    }

    #[test]
    fn synced_chat_loads_in_session_and_matches_session_search() {
        let dir = crate::harness::test_dir("session-search-synced");
        let _config = crate::perm::ConfigGuard::set(&dir);
        let store = nyx_core::amr::AmrStore::at(dir.join("amr"));
        store.init().unwrap();
        let delta = nyx_core::hub_sync::AmrDelta {
            version: nyx_core::hub_sync::AMR_DELTA_VERSION,
            source_device_id: "peer-a".into(),
            since_cursor: 0,
            next_cursor: 1,
            chats: vec![nyx_core::hub_sync::ChatSyncRecord {
                id: "shell-synced-1".into(),
                header: Some(nyx_core::hub_sync::ChatSyncHeader {
                    id: "shell-synced-1".into(),
                    title: "Synced harbor note".into(),
                    created: 1_795_000_000_000,
                    model: "grok-4.7".into(),
                    renamed: false,
                    title_updated_ms: 0,
                    forked_from: String::new(),
                }),
                messages: vec![
                    nyx_core::hub_sync::ChatSyncMessage {
                        id: "m1".into(),
                        ts_ms: 1_795_000_000_100,
                        turn_id: "t1".into(),
                        seq: 0,
                        payload: json!({
                            "type": "message",
                            "role": "user",
                            "content": [{"type": "input_text", "text": "check the lantern beacon at pier nine"}],
                        }),
                    },
                    nyx_core::hub_sync::ChatSyncMessage {
                        id: "m2".into(),
                        ts_ms: 1_795_000_000_100,
                        turn_id: "t1".into(),
                        seq: 1,
                        payload: json!({
                            "type": "message",
                            "role": "assistant",
                            "content": [{"type": "input_text", "text": "The lantern beacon is lit."}],
                        }),
                    },
                    nyx_core::hub_sync::ChatSyncMessage {
                        id: "m3".into(),
                        ts_ms: 1_795_000_000_100,
                        turn_id: "t1".into(),
                        seq: 2,
                        payload: json!({
                            "type": "usage",
                            "input_tokens": 4,
                            "output_tokens": 6,
                            "reasoning_tokens": 0,
                            "cost_in_usd_ticks": 0,
                            "cached_tokens": 0,
                            "meter": "",
                            "at": 1_795_000_000_100u64,
                        }),
                    },
                ],
                updated_ms: 1_795_000_000_100,
                deleted: false,
                deleted_at_ms: 0,
            }],
            ..nyx_core::hub_sync::AmrDelta::default()
        };
        let report =
            nyx_core::mesh_sync::apply_page(&store, &dir, &delta, 1_795_000_000_200).unwrap();
        assert_eq!(report.chats_applied, 1);

        let info = crate::session::load_session("shell-synced-1").unwrap();
        assert_eq!(info.title, "Synced harbor note");
        let pairs = crate::session::message_pairs(&info);
        assert_eq!(pairs.len(), 2);
        let found = search(&dir, "lantern beacon", 1, None).unwrap();
        assert!(found.starts_with("2 hits"), "{found}");
    }
}
