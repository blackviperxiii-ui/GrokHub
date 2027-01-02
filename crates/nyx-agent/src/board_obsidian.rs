//! Plain-markdown kanban files written by the Obsidian Kanban plugin.
//!
//! The vault path is chosen by the user. A claim moves the card into the
//! In Progress lane and stamps [`LOCK_MARK`]. Status and the PR link are
//! written back on that card. Trello and Linear are other [`BoardProvider`]
//! implementations; this module does not speak to them.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use nyx_core::board_watch::{BoardCard, BoardProvider, BoardState, ClaimProof, ProjectBoard};

/// The watcher reads the vault on each poll. There is no webhook and no HTTP.
pub const DELIVERY: &str = "poll";
/// Board-side claim marker. The token after the colon is unique per claim.
pub const LOCK_MARK: &str = "%%grokhub-lock:";

const GUARD_TRIES: u32 = 5;
const GUARD_WAIT: Duration = Duration::from_millis(10);
const SCAN_DEPTH: usize = 6;
const SCAN_CAP: usize = 50;
const READ_CAP: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultBoard {
    pub id: String,
    pub title: String,
}

/// One card read from an Obsidian Kanban file inside a project workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalKanbanCard {
    /// 1-based card position within its file.
    pub order: usize,
    pub title: String,
    pub status: String,
    pub tags: Vec<String>,
    pub body: String,
    pub url: String,
    pub source_file: String,
}

/// A project Kanban file that matched the header scan but failed to read or parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanReadError {
    pub file: String,
    pub error: String,
}

/// Read-only snapshot of Obsidian Kanban cards inside a project workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceKanban {
    pub cards: Vec<LocalKanbanCard>,
    pub files: Vec<String>,
    pub errors: Vec<KanbanReadError>,
}

/// Read all Obsidian Kanban cards inside `workspace` without claiming or writing.
///
/// Reuses the bounded scan limits and parser, skips `target/` in addition to the
/// standard hidden / `node_modules` skips, includes unassigned cards and cards
/// without block ids, and records per-file read or parse failures in `errors`.
pub fn read_workspace_cards(workspace: &Path) -> WorkspaceKanban {
    let mut out = WorkspaceKanban::default();
    if !workspace.is_dir() {
        return out;
    }
    let Ok(root) = workspace.canonicalize() else {
        return out;
    };
    let mut boards = Vec::new();
    scan_vault(&root, &root, 0, &["target"], &mut boards);
    boards.sort_by(|a, b| a.title.cmp(&b.title));
    for board in boards {
        let path = Path::new(&board.id);
        let doc = match read_text(path).and_then(|text| parse_doc(&text)) {
            Ok(doc) => doc,
            Err(error) => {
                out.errors.push(KanbanReadError {
                    file: board.title,
                    error,
                });
                continue;
            }
        };
        let mut pos = 0usize;
        let mut found_in_file = false;
        for lane in &doc.lanes {
            for (start, end) in card_spans(&lane.lines) {
                let first = &lane.lines[start];
                pos += 1;
                let body = lane.lines[start + 1..end]
                    .iter()
                    .map(|line| {
                        line.strip_prefix("  ")
                            .or_else(|| line.strip_prefix('\t'))
                            .unwrap_or_else(|| line.trim_start())
                            .trim_end()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim()
                    .to_string();
                let block_id = block_id_at(first).map(|(_, id)| id);
                out.cards.push(LocalKanbanCard {
                    order: pos,
                    title: title_of(first),
                    status: lane.name.clone(),
                    tags: tags_of(first),
                    body,
                    url: file_url_opt(path, block_id),
                    source_file: board.title.clone(),
                });
                found_in_file = true;
            }
        }
        if found_in_file {
            out.files.push(board.title);
        }
    }
    out
}

#[derive(Clone, Copy)]
pub struct ObsidianBoard;

impl ObsidianBoard {
    pub fn live() -> Self {
        Self
    }

    /// Kanban files under a vault folder the user picked. A kanban file path
    /// returns that one board. A blank query returns nothing.
    pub fn list_boards(&self, vault: &str) -> Result<Vec<VaultBoard>, String> {
        let trimmed = vault.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let path = Path::new(trimmed);
        if !path.is_absolute() {
            return Err("An Obsidian vault is an absolute path.".into());
        }
        if !path.exists() {
            return Err("That vault folder is not there.".into());
        }
        let path = path
            .canonicalize()
            .map_err(|_| "That vault folder is not there.".to_string())?;
        if path.is_file() {
            require_board(&path.to_string_lossy())?;
            let title = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            return Ok(vec![VaultBoard {
                id: path.to_string_lossy().to_string(),
                title,
            }]);
        }
        let mut out = Vec::new();
        scan_vault(&path, &path, 0, &[], &mut out);
        out.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(out)
    }
}

impl BoardProvider for ObsidianBoard {
    fn id(&self) -> &str {
        "obsidian"
    }

    fn list_mine(&self, config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
        let path = require_board(&config.board_id)?;
        let doc = parse_doc(&read_text(&path)?)?;
        let mut cards = Vec::new();
        for lane in &doc.lanes {
            if lane.name == config.done || lane.name == config.blocked {
                continue;
            }
            for (start, _) in card_spans(&lane.lines) {
                let first = &lane.lines[start];
                let Some((_, id)) = block_id_at(first) else {
                    continue;
                };
                if !is_mine(&tags_of(first), &config.mine) {
                    continue;
                }
                cards.push(BoardCard {
                    id: id.to_string(),
                    title: title_of(first),
                    url: file_url(&path, id),
                    assignee: config.mine.clone(),
                    status: lane.name.clone(),
                });
            }
        }
        Ok(cards)
    }

    fn claim(&self, config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
        let path = require_board(&config.board_id)?;
        let token = next_token();
        let armed = with_board(&path, |doc| {
            let Some(found) = find_card(doc, &card.id) else {
                return Ok(false);
            };
            if !is_mine(&found.tags, &config.mine) || found.lock.is_some() {
                return Ok(false);
            }
            map_card(doc, &card.id, |lines| {
                lines[0] = set_lock(&set_checked(&lines[0], false), &token);
                Ok(Some(config.in_progress.clone()))
            })?;
            Ok(true)
        })?;
        if !armed {
            return Ok(ClaimProof { confirmed: false });
        }
        let doc = match read_text(&path).and_then(|text| parse_doc(&text)) {
            Ok(doc) => doc,
            Err(err) => {
                let _ = undo_claim(&path, card, &token);
                return Err(err);
            }
        };
        let Some(found) = find_card(&doc, &card.id) else {
            return Ok(ClaimProof { confirmed: false });
        };
        Ok(ClaimProof {
            confirmed: found.lane == config.in_progress
                && found.lock.as_deref() == Some(token.as_str())
                && is_mine(&found.tags, &config.mine),
        })
    }

    fn write_status(
        &self,
        config: &ProjectBoard,
        card: &BoardCard,
        state: &BoardState,
        pr_url: Option<&str>,
    ) -> Result<(), String> {
        let path = require_board(&config.board_id)?;
        with_board(&path, |doc| {
            map_card(doc, &card.id, |lines| match state {
                BoardState::InProgress => {
                    if lock_token(&lines[0]).is_none() {
                        lines[0] = set_lock(&lines[0], &next_token());
                    }
                    lines[0] = set_checked(&lines[0], false);
                    Ok(Some(config.in_progress.clone()))
                }
                BoardState::Pr => {
                    let url = pr_link(pr_url)?;
                    lines[0] = set_pr_link(&lines[0], url);
                    Ok(None)
                }
                BoardState::Done { reason } => {
                    lines[0] = strip_lock(&lines[0]);
                    if let Some(url) = pr_url.filter(|url| !url.is_empty()) {
                        lines[0] = set_pr_link(&lines[0], url);
                    }
                    lines[0] = set_checked(&lines[0], true);
                    set_reason(lines, reason);
                    Ok(Some(config.done.clone()))
                }
                BoardState::Blocked { reason } => {
                    lines[0] = strip_lock(&lines[0]);
                    lines[0] = set_checked(&lines[0], false);
                    set_reason(lines, reason);
                    Ok(Some(config.blocked.clone()))
                }
            })
        })
    }

    fn release(&self, config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
        let path = require_board(&config.board_id)?;
        with_board(&path, |doc| {
            map_card(doc, &card.id, |lines| {
                lines[0] = strip_lock(&lines[0]);
                if card.status.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(card.status.clone()))
                }
            })
        })
    }
}

/// Take back a claim that stamped `token`: drop the lock and move the card to
/// its listed lane. A card that holds another claim's lock is left as it is.
fn undo_claim(path: &Path, card: &BoardCard, token: &str) -> Result<(), String> {
    with_board(path, |doc| {
        let ours = find_card(doc, &card.id).and_then(|found| found.lock);
        if ours.as_deref() != Some(token) {
            return Ok(());
        }
        map_card(doc, &card.id, |lines| {
            lines[0] = strip_lock(&lines[0]);
            Ok(Some(card.status.clone()).filter(|status| !status.is_empty()))
        })
    })
}

/// Absolute path of one Obsidian kanban markdown file.
pub fn require_board(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let path = Path::new(trimmed);
    if trimmed.is_empty() || !path.is_absolute() {
        return Err("An Obsidian board is an absolute path to a kanban markdown file.".into());
    }
    let path = path
        .canonicalize()
        .map_err(|_| "That Obsidian board is not a kanban file.".to_string())?;
    if !path.is_file() || !path.to_string_lossy().ends_with(".md") {
        return Err("That Obsidian board is not a kanban file.".into());
    }
    let mut file = File::open(&path).map_err(|err| err.to_string())?;
    let mut buf = [0u8; 4096];
    let n = file.read(&mut buf).map_err(|err| err.to_string())?;
    let head = String::from_utf8_lossy(&buf[..n]);
    if !head.contains("kanban-plugin:") {
        return Err("That file is not an Obsidian kanban board.".into());
    }
    Ok(path)
}

struct Doc {
    preamble: String,
    lanes: Vec<Lane>,
    footer: String,
}

struct Lane {
    name: String,
    lines: Vec<String>,
}

struct Found {
    lane: String,
    tags: Vec<String>,
    lock: Option<String>,
}

struct Guard {
    path: PathBuf,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn with_board<T>(
    path: &Path,
    edit: impl FnOnce(&mut Doc) -> Result<T, String>,
) -> Result<T, String> {
    let _guard = acquire_guard(path)?;
    let raw = read_raw(path)?;
    let text = to_lf(&raw);
    let mut doc = parse_doc(&text)?;
    let value = edit(&mut doc)?;
    let rendered = render(&doc);
    if rendered != text {
        let rendered = if raw.contains("\r\n") {
            rendered.replace('\n', "\r\n")
        } else {
            rendered
        };
        write_note(path, &rendered)?;
    }
    Ok(value)
}

/// Replace the note in one rename. The new file keeps the note's permissions
/// and, on Windows, takes the folder's inherited access, as an editor's save
/// would. It is not made private to this user.
fn write_note(path: &Path, text: &str) -> Result<(), String> {
    let permissions = fs::metadata(path)
        .map_err(|err| err.to_string())?
        .permissions();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.grokhub-{}.tmp", next_token()));
    let written = write_then_rename(&tmp, path, text, permissions);
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.map_err(|err| err.to_string())
}

fn write_then_rename(
    tmp: &Path,
    path: &Path,
    text: &str,
    permissions: fs::Permissions,
) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::set_permissions(tmp, permissions)?;
    // Windows refuses a replace while another reader holds the file for a moment.
    let mut renamed = fs::rename(tmp, path);
    for _ in 0..5 {
        if renamed.is_ok() || !cfg!(windows) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
        renamed = fs::rename(tmp, path);
    }
    renamed
}

fn acquire_guard(board: &Path) -> Result<Guard, String> {
    let path = guard_path(board);
    for _ in 0..GUARD_TRIES {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                drop(file);
                return Ok(Guard { path });
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                if guard_stale(&path) {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                thread::sleep(GUARD_WAIT);
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("Obsidian board is busy.".into())
}

fn guard_path(board: &Path) -> PathBuf {
    let name = board.file_name().unwrap_or_default().to_string_lossy();
    board.with_file_name(format!(".{name}.grokhub-claim"))
}

fn guard_stale(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return true;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    let Ok(age) = modified.elapsed() else {
        return false;
    };
    age.as_millis() as u64 > nyx_core::scheduler_lease::LEASE_FRESH_MS
}

fn read_text(path: &Path) -> Result<String, String> {
    Ok(to_lf(&read_raw(path)?))
}

fn read_raw(path: &Path) -> Result<String, String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    if text.len() > READ_CAP {
        return Err("That Obsidian board is too large.".into());
    }
    Ok(text)
}

fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn parse_doc(text: &str) -> Result<Doc, String> {
    let (body, footer) = split_footer(text);
    let (preamble, lanes_text) = split_preamble(body);
    Ok(Doc {
        preamble: preamble.to_string(),
        lanes: parse_lanes(lanes_text)?,
        footer: footer.to_string(),
    })
}

fn split_footer(text: &str) -> (&str, &str) {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']).trim();
        if bare.starts_with("%% kanban:settings") {
            return (&text[..offset], &text[offset..]);
        }
        offset += line.len();
    }
    (text, "")
}

fn split_preamble(text: &str) -> (&str, &str) {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_end_matches(['\n', '\r']).starts_with("## ") {
            return (&text[..offset], &text[offset..]);
        }
        offset += line.len();
    }
    (text, "")
}

fn parse_lanes(body: &str) -> Result<Vec<Lane>, String> {
    let mut lanes = Vec::new();
    for line in body_lines(body) {
        if let Some(name) = line.strip_prefix("## ") {
            let name = name.trim();
            if name.is_empty() {
                return Err("That file is not an Obsidian kanban board.".into());
            }
            lanes.push(Lane {
                name: name.to_string(),
                lines: Vec::new(),
            });
        } else if let Some(lane) = lanes.last_mut() {
            lane.lines.push(line);
        } else if !line.trim().is_empty() {
            return Err("That file is not an Obsidian kanban board.".into());
        }
    }
    if lanes.is_empty() {
        return Err("That file is not an Obsidian kanban board.".into());
    }
    Ok(lanes)
}

fn body_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

fn render(doc: &Doc) -> String {
    let mut out = doc.preamble.clone();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    for lane in &doc.lanes {
        out.push_str("## ");
        out.push_str(&lane.name);
        out.push('\n');
        for line in &lane.lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&doc.footer);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn card_spans(lines: &[String]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if is_card_line(&lines[index]) {
            let start = index;
            index += 1;
            while index < lines.len() && is_continuation(&lines[index]) {
                index += 1;
            }
            spans.push((start, index));
        } else {
            index += 1;
        }
    }
    spans
}

fn is_card_line(line: &str) -> bool {
    line.starts_with("- [ ] ") || line.starts_with("- [x] ") || line.starts_with("- [X] ")
}

fn is_continuation(line: &str) -> bool {
    line.starts_with(' ') || line.starts_with('\t')
}

fn find_card(doc: &Doc, id: &str) -> Option<Found> {
    for lane in &doc.lanes {
        for (start, _) in card_spans(&lane.lines) {
            let first = &lane.lines[start];
            if block_id_at(first).is_some_and(|(_, found)| found == id) {
                return Some(Found {
                    lane: lane.name.clone(),
                    tags: tags_of(first),
                    lock: lock_token(first),
                });
            }
        }
    }
    None
}

fn map_card(
    doc: &mut Doc,
    id: &str,
    edit: impl FnOnce(&mut Vec<String>) -> Result<Option<String>, String>,
) -> Result<(), String> {
    let (lane_idx, start, end) = locate(doc, id)?;
    let mut lines: Vec<String> = doc.lanes[lane_idx].lines[start..end].to_vec();
    let dest = edit(&mut lines)?;
    match dest {
        None => {
            doc.lanes[lane_idx].lines.splice(start..end, lines);
            Ok(())
        }
        Some(name) => {
            doc.lanes[lane_idx].lines.drain(start..end);
            let dest_idx = ensure_lane(doc, &name);
            place(&mut doc.lanes[dest_idx], lines);
            Ok(())
        }
    }
}

fn locate(doc: &Doc, id: &str) -> Result<(usize, usize, usize), String> {
    for (lane_idx, lane) in doc.lanes.iter().enumerate() {
        for (start, end) in card_spans(&lane.lines) {
            if block_id_at(&lane.lines[start]).is_some_and(|(_, found)| found == id) {
                return Ok((lane_idx, start, end));
            }
        }
    }
    Err(format!("Obsidian card {id} is not on the board."))
}

fn ensure_lane(doc: &mut Doc, name: &str) -> usize {
    if let Some(index) = doc.lanes.iter().position(|lane| lane.name == name) {
        return index;
    }
    doc.lanes.push(Lane {
        name: name.to_string(),
        lines: Vec::new(),
    });
    doc.lanes.len() - 1
}

fn place(lane: &mut Lane, card: Vec<String>) {
    if lane.lines.iter().all(|line| line.trim().is_empty()) {
        lane.lines = card;
        return;
    }
    while lane.lines.last().is_some_and(|line| line.is_empty()) {
        lane.lines.pop();
    }
    if !lane.lines.is_empty() {
        lane.lines.push(String::new());
    }
    lane.lines.extend(card);
}

fn block_id_at(line: &str) -> Option<(usize, &str)> {
    let index = line.rfind(" ^")?;
    let id = &line[index + 2..];
    if id.is_empty()
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return None;
    }
    Some((index, id))
}

fn lock_token(line: &str) -> Option<String> {
    let start = line.find(LOCK_MARK)? + LOCK_MARK.len();
    let end = line[start..].find("%%")? + start;
    let token = &line[start..end];
    if token.is_empty() || token.contains(char::is_whitespace) {
        return None;
    }
    Some(token.to_string())
}

fn tags_of(line: &str) -> Vec<String> {
    let line = strip_pr(&strip_lock(line));
    line.split_whitespace()
        .filter_map(|token| {
            let tag = token.strip_prefix('#')?;
            if tag.is_empty() {
                None
            } else {
                Some(tag.to_string())
            }
        })
        .collect()
}

fn is_mine(tags: &[String], mine: &str) -> bool {
    let want = mine.trim().trim_start_matches('#');
    !want.is_empty() && tags.iter().any(|tag| tag == want)
}

fn title_of(line: &str) -> String {
    let mut text = strip_box(line);
    text = strip_pr(&strip_lock(&text));
    if let Some((index, _)) = block_id_at(&text) {
        text = text[..index].to_string();
    }
    text.split_whitespace()
        .filter(|token| !token.starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_box(line: &str) -> String {
    for prefix in ["- [ ] ", "- [x] ", "- [X] "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    line.to_string()
}

fn set_checked(line: &str, checked: bool) -> String {
    let rest = strip_box(line);
    if checked {
        format!("- [x] {rest}")
    } else {
        format!("- [ ] {rest}")
    }
}

fn strip_lock(line: &str) -> String {
    let Some(start) = line.find(LOCK_MARK) else {
        return line.to_string();
    };
    let Some(rel) = line[start + LOCK_MARK.len()..].find("%%") else {
        return line.to_string();
    };
    cut_span(line, start, start + LOCK_MARK.len() + rel + 2)
}

fn strip_pr(line: &str) -> String {
    let Some(start) = line.find("[PR](") else {
        return line.to_string();
    };
    let Some(rel) = line[start + 5..].find(')') else {
        return line.to_string();
    };
    cut_span(line, start, start + 5 + rel + 1)
}

fn cut_span(line: &str, start: usize, end: usize) -> String {
    let from = if start > 0 && line.as_bytes()[start - 1] == b' ' {
        start - 1
    } else {
        start
    };
    let mut out = String::new();
    out.push_str(&line[..from]);
    out.push_str(&line[end..]);
    out
}

fn insert_before_id(line: &str, token: &str) -> String {
    if let Some((index, _)) = block_id_at(line) {
        format!("{} {token}{}", line[..index].trim_end(), &line[index..])
    } else {
        format!("{line} {token}")
    }
}

fn set_lock(line: &str, token: &str) -> String {
    insert_before_id(&strip_lock(line), &format!("{LOCK_MARK}{token}%%"))
}

fn set_pr_link(line: &str, url: &str) -> String {
    insert_before_id(&strip_pr(line), &format!("[PR]({url})"))
}

fn set_reason(lines: &mut Vec<String>, reason: &str) {
    let pos = lines
        .iter()
        .position(|line| line.trim().starts_with("- reason:"));
    if reason.is_empty() {
        if let Some(pos) = pos {
            lines.remove(pos);
        }
        return;
    }
    let row = format!("  - reason: {reason}");
    if let Some(pos) = pos {
        lines[pos] = row;
    } else {
        lines.push(row);
    }
}

fn pr_link(url: Option<&str>) -> Result<&str, String> {
    url.filter(|url| !url.is_empty())
        .ok_or_else(|| "a PR link needs a url".to_string())
}

fn next_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Drop the Windows `\\?\` / `\\?\UNC\` prefix so card URLs stay stable.
fn strip_verbatim(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Relative vault titles always use `/`, even on Windows.
fn vault_rel(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn file_url(path: &Path, id: &str) -> String {
    file_url_opt(path, Some(id))
}

fn file_url_opt(path: &Path, id: Option<&str>) -> String {
    let clean = strip_verbatim(path);
    let mut text = clean.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        text.insert(0, '/');
    }
    let mut encoded = String::from("file://");
    for byte in text.bytes() {
        match byte {
            // Keep `:` so Windows drive letters stay `file:///C:/…`.
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    if let Some(id) = id.filter(|id| !id.is_empty()) {
        encoded.push_str("#^");
        encoded.push_str(id);
    }
    encoded
}

fn scan_vault(
    dir: &Path,
    root: &Path,
    depth: usize,
    extra_skip: &[&str],
    out: &mut Vec<VaultBoard>,
) {
    if depth > SCAN_DEPTH || out.len() >= SCAN_CAP {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if out.len() >= SCAN_CAP {
            return;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" || extra_skip.contains(&name.as_ref()) {
            continue;
        }
        let path = entry.path();
        let Some(canon) = path.canonicalize().ok() else {
            continue;
        };
        if !canon.starts_with(root) {
            continue;
        }
        if canon.is_dir() {
            scan_vault(&canon, root, depth + 1, extra_skip, out);
        } else if name.ends_with(".md") && kanban_head(&canon) {
            let title = vault_rel(canon.strip_prefix(root).unwrap_or(&canon));
            out.push(VaultBoard {
                id: canon.to_string_lossy().to_string(),
                title,
            });
        }
    }
}

fn kanban_head(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 4096];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    String::from_utf8_lossy(&buf[..n]).contains("kanban-plugin:")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::board_watch::{exercise_contract, BoardState, ProjectBoard};
    use std::fs::{self, File};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::{Duration, SystemTime};

    const FIXTURE: &str = include_str!("../fixtures/obsidian-vault/Code.md");

    fn vault(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "grokhub-obsidian-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let board = root.join("Code.md");
        fs::write(&board, FIXTURE).unwrap();
        (root, board)
    }

    fn project(path: &Path) -> ProjectBoard {
        ProjectBoard::obsidian("proj-1", path.to_string_lossy().as_ref(), "Code")
    }

    fn cards_in(text: &str, name: &str) -> Vec<String> {
        let marker = format!("## {name}\n");
        let start = text.find(&marker).unwrap() + marker.len();
        let rest = &text[start..];
        let body = if rest.starts_with("## ") {
            ""
        } else {
            let end = rest.find("\n## ").unwrap_or(rest.len());
            &rest[..end]
        };
        body.lines()
            .filter(|line| line.starts_with("- [") || line.trim().starts_with("- reason:"))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn file_url_strips_verbatim_and_uses_forward_slashes() {
        assert_eq!(
            file_url(Path::new(r"\\?\C:\Users\user\vault\Code.md"), "card-mine"),
            "file:///C:/Users/user/vault/Code.md#^card-mine"
        );
        assert_eq!(
            file_url(Path::new(r"C:\Users\user\vault\Code.md"), "card-mine"),
            "file:///C:/Users/user/vault/Code.md#^card-mine"
        );
        assert_eq!(
            file_url(Path::new("/home/user/vault/Code.md"), "card-mine"),
            "file:///home/user/vault/Code.md#^card-mine"
        );
        assert_eq!(vault_rel(Path::new(r"boards\Later.md")), "boards/Later.md");
    }

    #[test]
    fn the_fixture_vault_passes_the_shared_contract() {
        let (root, board) = vault("contract");
        let provider = ObsidianBoard::live();
        let config = project(&board);
        let before = fs::read(&board).unwrap();
        let listed = provider.list_mine(&config).unwrap();
        assert_eq!(fs::read(&board).unwrap(), before);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "card-mine");
        assert_eq!(listed[0].title, "Mine card");
        assert_eq!(listed[0].assignee, "Code");
        assert_eq!(listed[0].status, "Ready");
        let canon = board.canonicalize().unwrap();
        let expected = file_url(&canon, "card-mine");
        assert!(
            expected.starts_with("file:///"),
            "card urls are absolute file URLs: {expected}"
        );
        assert!(
            expected.ends_with("#^card-mine"),
            "card urls keep the block id: {expected}"
        );
        assert!(
            !expected.contains('\\') && !expected.contains("%5C"),
            "card urls never carry Windows separators: {expected}"
        );
        assert!(
            !expected.contains("%3F"),
            "card urls strip the Windows verbatim prefix: {expected}"
        );
        assert_eq!(listed[0].url, expected);
        exercise_contract(&provider, &config).unwrap();
        let text = fs::read_to_string(&board).unwrap();
        assert_eq!(
            cards_in(&text, "Ready"),
            vec![
                "- [ ] Other card #Cursor ^card-other".to_string(),
                "- [ ] Mine card #Code [PR](https://example.com/pr/1) ^card-mine".to_string(),
                "  - reason: needs a decision".to_string(),
            ]
        );
        assert!(cards_in(&text, "In Progress").is_empty());
        assert_eq!(
            cards_in(&text, "Done"),
            vec!["- [x] Finished card #Code ^card-done".to_string()]
        );
        assert_eq!(
            cards_in(&text, "Blocked"),
            vec!["- [ ] Stuck card #Code ^card-stuck".to_string()]
        );
        assert!(!text.contains(LOCK_MARK));
        assert!(text.contains("kanban-plugin: board"));
        assert_eq!(provider.id(), "obsidian");
        assert_eq!(DELIVERY, "poll");
        let src = include_str!("board_obsidian.rs");
        for parts in [["ur", "eq"], ["http", "::agent"]] {
            let needle: String = parts.into_iter().collect();
            assert!(
                !src.contains(&needle),
                "{needle} is in the obsidian adapter"
            );
        }
        for parts in [["Perm", "Mode"], ["Approve", "Always"]] {
            let needle: String = parts.into_iter().collect();
            assert!(
                !src.contains(&needle),
                "{needle} is in the obsidian adapter"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claim_moves_the_card_and_a_second_claim_does_not_take_the_lock() {
        let (root, board) = vault("claim");
        let provider = ObsidianBoard;
        let config = project(&board);
        let card = provider.list_mine(&config).unwrap().remove(0);
        let proof = provider.claim(&config, &card).unwrap();
        assert!(proof.confirmed);
        let text = fs::read_to_string(&board).unwrap();
        let progress = cards_in(&text, "In Progress");
        assert_eq!(progress.len(), 1);
        assert!(progress[0].starts_with("- [ ] Mine card #Code %%grokhub-lock:"));
        assert!(progress[0].ends_with("^card-mine"));
        assert_eq!(
            cards_in(&text, "Ready"),
            vec!["- [ ] Other card #Cursor ^card-other".to_string()]
        );
        let token = lock_token(&progress[0]).unwrap();
        let again = provider.claim(&config, &card).unwrap();
        assert!(!again.confirmed);
        let held = fs::read_to_string(&board).unwrap();
        assert_eq!(
            lock_token(&cards_in(&held, "In Progress")[0]).unwrap(),
            token
        );
        provider
            .write_status(&config, &card, &BoardState::InProgress, None)
            .unwrap();
        let after = fs::read_to_string(&board).unwrap();
        assert_eq!(
            lock_token(&cards_in(&after, "In Progress")[0]).unwrap(),
            token
        );
        assert_eq!(after.matches(LOCK_MARK).count(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_back_sets_the_pr_link_and_the_done_lane() {
        let (root, board) = vault("write");
        let provider = ObsidianBoard;
        let config = project(&board);
        let card = provider.list_mine(&config).unwrap().remove(0);
        provider
            .write_status(&config, &card, &BoardState::InProgress, None)
            .unwrap();
        provider
            .write_status(
                &config,
                &card,
                &BoardState::Pr,
                Some("https://example.com/pr/1"),
            )
            .unwrap();
        provider
            .write_status(
                &config,
                &card,
                &BoardState::Pr,
                Some("https://example.com/pr/1"),
            )
            .unwrap();
        provider
            .write_status(
                &config,
                &card,
                &BoardState::Done {
                    reason: "shipped".into(),
                },
                Some("https://example.com/pr/1"),
            )
            .unwrap();
        let text = fs::read_to_string(&board).unwrap();
        assert_eq!(
            cards_in(&text, "Done"),
            vec![
                "- [x] Finished card #Code ^card-done".to_string(),
                "- [x] Mine card #Code [PR](https://example.com/pr/1) ^card-mine".to_string(),
                "  - reason: shipped".to_string(),
            ]
        );
        assert_eq!(text.matches("[PR](https://example.com/pr/1)").count(), 1);
        assert!(!cards_in(&text, "Ready")
            .iter()
            .any(|line| line.contains("card-mine")));
        let missing = root.join("missing.md");
        let err = provider
            .write_status(
                &project(&missing),
                &card,
                &BoardState::Pr,
                Some("https://example.com/pr/1"),
            )
            .unwrap_err();
        assert_eq!(err, "That Obsidian board is not a kanban file.");
        let plain = root.join("notes.md");
        fs::write(&plain, "# Notes\n").unwrap();
        let err = provider.list_mine(&project(&plain)).unwrap_err();
        assert_eq!(err, "That file is not an Obsidian kanban board.");
        assert_eq!(
            require_board("Code.md").unwrap_err(),
            "An Obsidian board is an absolute path to a kanban markdown file."
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn two_claims_at_once_leave_one_lock() {
        let (root, board) = vault("race");
        let config = project(&board);
        let card = ObsidianBoard.list_mine(&config).unwrap().remove(0);
        let barrier = Arc::new(Barrier::new(2));
        let mut wins = 0;
        let mut losses = 0;
        thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..2 {
                let barrier = Arc::clone(&barrier);
                let config = config.clone();
                let card = card.clone();
                handles.push(scope.spawn(move || {
                    barrier.wait();
                    ObsidianBoard.claim(&config, &card)
                }));
            }
            for handle in handles {
                match handle.join().unwrap() {
                    Ok(proof) if proof.confirmed => wins += 1,
                    Ok(_) => losses += 1,
                    Err(err) => {
                        assert_eq!(err, "Obsidian board is busy.");
                        losses += 1;
                    }
                }
            }
        });
        assert_eq!(wins, 1);
        assert_eq!(losses, 1);
        let text = fs::read_to_string(&board).unwrap();
        assert_eq!(text.matches("^card-mine").count(), 1);
        assert_eq!(text.matches(LOCK_MARK).count(), 1);
        assert_eq!(
            cards_in(&text, "Ready"),
            vec!["- [ ] Other card #Cursor ^card-other".to_string()]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stale_claim_file_can_be_retaken_and_a_fresh_one_blocks() {
        let (root, board) = vault("guard");
        let config = project(&board);
        let card = ObsidianBoard.list_mine(&config).unwrap().remove(0);
        let guard = guard_path(&board);
        fs::write(&guard, b"held").unwrap();
        let err = ObsidianBoard.claim(&config, &card).unwrap_err();
        assert_eq!(err, "Obsidian board is busy.");
        assert!(!fs::read_to_string(&board).unwrap().contains(LOCK_MARK));
        let file = File::options().write(true).open(&guard).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        drop(file);
        let proof = ObsidianBoard.claim(&config, &card).unwrap();
        assert!(proof.confirmed);
        assert!(!guard.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_boards_reads_the_vault_and_skips_other_markdown() {
        let (root, board) = vault("list");
        fs::write(root.join("notes.md"), "# Notes\n- not a card\n").unwrap();
        fs::create_dir(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/hidden.md"), FIXTURE).unwrap();
        let outside = std::env::temp_dir().join(format!(
            "grokhub-obsidian-leak-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        fs::create_dir_all(&outside).unwrap();
        let leaked = outside.join("leak.md");
        fs::write(&leaked, FIXTURE).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&leaked, root.join("escape.md")).unwrap();
        let nested = root.join("boards");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("Later.md"), FIXTURE).unwrap();
        let hits = ObsidianBoard.list_boards(&root.to_string_lossy()).unwrap();
        assert_eq!(
            hits.iter()
                .map(|hit| hit.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Code.md", "boards/Later.md"]
        );
        assert_eq!(hits[0].id, board.canonicalize().unwrap().to_string_lossy());
        assert!(ObsidianBoard.list_boards(" ").unwrap().is_empty());
        let err = ObsidianBoard
            .list_boards(&root.join("missing").to_string_lossy())
            .unwrap_err();
        assert_eq!(err, "That vault folder is not there.");
        assert_eq!(
            ObsidianBoard.list_boards("vault").unwrap_err(),
            "An Obsidian vault is an absolute path."
        );
        let one = ObsidianBoard.list_boards(&board.to_string_lossy()).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].title, "Code.md");
        let _ = fs::remove_dir_all(&outside);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_claim_keeps_the_note_line_endings_and_permissions() {
        let (root, board) = vault("crlf");
        fs::write(&board, FIXTURE.replace('\n', "\r\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&board, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let config = project(&board);
        let card = ObsidianBoard.list_mine(&config).unwrap().remove(0);
        assert!(ObsidianBoard.claim(&config, &card).unwrap().confirmed);
        let text = fs::read_to_string(&board).unwrap();
        assert!(text.contains("\r\n"));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
        let lf = text.replace("\r\n", "\n");
        assert_eq!(
            cards_in(&lf, "Ready"),
            vec!["- [ ] Other card #Cursor ^card-other".to_string()]
        );
        assert!(
            cards_in(&lf, "In Progress")[0].starts_with("- [ ] Mine card #Code %%grokhub-lock:")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&board).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o644);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_same_block_id_on_two_boards_starts_both_cards() {
        let (root, board_a) = vault("same-id");
        let board_b = root.join("other").join("Code.md");
        fs::create_dir_all(board_b.parent().unwrap()).unwrap();
        fs::write(&board_b, FIXTURE).unwrap();
        let config = root.join("config");
        fs::create_dir_all(&config).unwrap();
        nyx_core::board_watch::save_config(
            &config,
            &nyx_core::board_watch::WatchConfig {
                enabled: true,
                poll_ms: 60_000,
                projects: vec![
                    ProjectBoard::obsidian("proj-a", board_a.to_string_lossy().as_ref(), "Code"),
                    ProjectBoard::obsidian("proj-b", board_b.to_string_lossy().as_ref(), "Code"),
                ],
            },
        )
        .unwrap();
        let mut registry = nyx_core::board_watch::Registry::new();
        registry.insert(Arc::new(ObsidianBoard::live()));
        let mut started = Vec::new();
        for n in 0..2 {
            let now = nyx_core::now_ms() + n * 120_000;
            nyx_core::board_watch::tick(&config, &registry, now, 7, &mut |order| {
                started.push(format!("{} {}", order.project_id, order.card_id));
                Ok(format!("session-{}", order.project_id))
            });
        }
        assert_eq!(
            started,
            vec![
                "proj-a card-mine".to_string(),
                "proj-b card-mine".to_string()
            ]
        );
        for board in [&board_a, &board_b] {
            assert_eq!(
                cards_in(&fs::read_to_string(board).unwrap(), "Ready"),
                vec!["- [ ] Other card #Cursor ^card-other".to_string()]
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// The vault as this watcher saw it on its last read, before another
    /// watcher claimed the card. That watcher still holds the board's claim
    /// file while this one tries to claim.
    struct Racing {
        listed: Vec<BoardCard>,
        guard: PathBuf,
    }

    impl BoardProvider for Racing {
        fn id(&self) -> &str {
            "obsidian"
        }
        fn list_mine(&self, _config: &ProjectBoard) -> Result<Vec<BoardCard>, String> {
            Ok(self.listed.clone())
        }
        fn claim(&self, config: &ProjectBoard, card: &BoardCard) -> Result<ClaimProof, String> {
            fs::write(&self.guard, b"held").unwrap();
            let claimed = ObsidianBoard.claim(config, card);
            fs::remove_file(&self.guard).unwrap();
            claimed
        }
        fn write_status(
            &self,
            config: &ProjectBoard,
            card: &BoardCard,
            state: &BoardState,
            pr_url: Option<&str>,
        ) -> Result<(), String> {
            ObsidianBoard.write_status(config, card, state, pr_url)
        }
        fn release(&self, config: &ProjectBoard, card: &BoardCard) -> Result<(), String> {
            ObsidianBoard.release(config, card)
        }
    }

    #[test]
    fn undoing_a_claim_moves_back_only_a_card_that_holds_its_lock() {
        let (root, board) = vault("undo");
        let config = project(&board);
        let card = ObsidianBoard.list_mine(&config).unwrap().remove(0);
        assert!(ObsidianBoard.claim(&config, &card).unwrap().confirmed);
        let held = fs::read_to_string(&board).unwrap();
        let token = lock_token(&cards_in(&held, "In Progress")[0]).unwrap();

        undo_claim(&board, &card, "another-watcher").unwrap();
        assert_eq!(fs::read_to_string(&board).unwrap(), held);

        undo_claim(&board, &card, &token).unwrap();
        let text = fs::read_to_string(&board).unwrap();
        assert_eq!(
            cards_in(&text, "Ready"),
            vec![
                "- [ ] Other card #Cursor ^card-other".to_string(),
                "- [ ] Mine card #Code ^card-mine".to_string(),
            ]
        );
        assert!(cards_in(&text, "In Progress").is_empty());
        assert!(!text.contains(LOCK_MARK));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_claim_that_finds_the_board_busy_keeps_the_other_watchers_lock() {
        let (root, board) = vault("busy");
        let config = project(&board);
        let listed = ObsidianBoard.list_mine(&config).unwrap();
        assert!(ObsidianBoard.claim(&config, &listed[0]).unwrap().confirmed);
        let won = cards_in(&fs::read_to_string(&board).unwrap(), "In Progress");
        assert_eq!(won.len(), 1);
        assert!(won[0].starts_with("- [ ] Mine card #Code %%grokhub-lock:"));
        let watch = root.join("config");
        fs::create_dir_all(&watch).unwrap();
        nyx_core::board_watch::save_config(
            &watch,
            &nyx_core::board_watch::WatchConfig {
                enabled: true,
                poll_ms: 60_000,
                projects: vec![config.clone()],
            },
        )
        .unwrap();
        let mut registry = nyx_core::board_watch::Registry::new();
        registry.insert(Arc::new(Racing {
            listed,
            guard: guard_path(&board),
        }));
        let seen =
            nyx_core::board_watch::tick(&watch, &registry, nyx_core::now_ms(), 7, &mut |_| {
                panic!("started a card another watcher holds")
            });
        assert_eq!(seen.errors, vec!["Obsidian board is busy.".to_string()]);
        let text = fs::read_to_string(&board).unwrap();
        assert_eq!(cards_in(&text, "In Progress"), won);
        assert_eq!(
            cards_in(&text, "Ready"),
            vec!["- [ ] Other card #Cursor ^card-other".to_string()]
        );
        let log: Vec<(String, String, String)> = nyx_core::board_watch::activities(&watch)
            .into_iter()
            .map(|row| (row.kind, row.card_id, row.detail))
            .collect();
        assert_eq!(
            log,
            vec![(
                "error".to_string(),
                "card-mine".to_string(),
                "Obsidian board is busy.".to_string()
            )]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_workspace_cards_reads_unassigned_no_id_and_bodies_without_writing() {
        let root = std::env::temp_dir().join(format!(
            "grokhub-obsidian-local-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("target")).unwrap();
        let board_text = "\
---
kanban-plugin: board
---

## Todo

- [ ] Unassigned task without block id
  First detail line
\tSecond detail line
- [ ] Tagged task #Nyx #Backend ^card-tagged

## Done

- [x] Shipped item #User
";
        let board_path = root.join("Tasks.md");
        fs::write(&board_path, board_text).unwrap();
        // Ignored inside target/.
        fs::write(root.join("target/Ignored.md"), board_text).unwrap();
        // Non-kanban markdown ignored.
        fs::write(root.join("README.md"), "# Readme\n- [ ] Not a kanban\n").unwrap();

        let before = fs::read(&board_path).unwrap();
        let snap = read_workspace_cards(&root);
        assert_eq!(fs::read(&board_path).unwrap(), before);
        assert!(snap.errors.is_empty(), "{:?}", snap.errors);
        assert_eq!(snap.files, vec!["Tasks.md".to_string()]);
        assert_eq!(snap.cards.len(), 3, "{:?}", snap.cards);

        let first = &snap.cards[0];
        assert_eq!(first.order, 1);
        assert_eq!(first.title, "Unassigned task without block id");
        assert_eq!(first.status, "Todo");
        assert!(first.tags.is_empty());
        assert_eq!(first.body, "First detail line\nSecond detail line");
        assert!(first.url.starts_with("file:///"), "{}", first.url);
        assert!(!first.url.contains("#^"), "{}", first.url);
        assert_eq!(first.source_file, "Tasks.md");

        let second = &snap.cards[1];
        assert_eq!(second.order, 2);
        assert_eq!(second.title, "Tagged task");
        assert_eq!(second.tags, vec!["Nyx".to_string(), "Backend".to_string()]);
        assert!(second.url.ends_with("#^card-tagged"), "{}", second.url);
        assert!(second.body.is_empty());

        let third = &snap.cards[2];
        assert_eq!(third.order, 3);
        assert_eq!(third.status, "Done");
        assert_eq!(third.tags, vec!["User".to_string()]);
        assert!(!third.url.contains("#^"), "{}", third.url);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_workspace_cards_records_malformed_file_and_keeps_good_files() {
        let root = std::env::temp_dir().join(format!(
            "grokhub-obsidian-malformed-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bad_text = "---\nkanban-plugin: board\n---\nNo lanes here at all\n";
        let bad = root.join("Broken.md");
        let good = root.join("Good.md");
        fs::write(&bad, bad_text).unwrap();
        fs::write(&good, FIXTURE).unwrap();

        let bad_before = fs::read(&bad).unwrap();
        let good_before = fs::read(&good).unwrap();
        let snap = read_workspace_cards(&root);
        assert_eq!(fs::read(&bad).unwrap(), bad_before);
        assert_eq!(fs::read(&good).unwrap(), good_before);

        assert_eq!(snap.errors.len(), 1, "{:?}", snap.errors);
        assert_eq!(snap.errors[0].file, "Broken.md");
        assert!(!snap.errors[0].error.is_empty());
        assert_eq!(snap.files, vec!["Good.md".to_string()]);
        assert_eq!(snap.cards.len(), 4);

        let _ = fs::remove_dir_all(&root);
    }
}
