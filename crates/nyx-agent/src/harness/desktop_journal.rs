//! Journal of mutating desktop and browser actions. A click, a keystroke
//! or a page navigation is keyed by the chat and the call id, never by
//! what it did, so a live run can click the same button twice. The record
//! is written Dispatched before the call leaves and settled after. A
//! record left Dispatched after a crash reads as Unknown. Resume lists
//! those records and never repeats them. Records hold the tool name, the
//! stage and a time, never typed text.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::side_effects::{self, Record, Stage};
use crate::tools::{ToolErrorKind, ToolOutput};

/// Folder under the config dir. Separate from send records so a desktop
/// click never answers a send, and a send never answers a click.
pub const LEDGER_DIR: &str = "desktop-effects";

const DESK: &[&str] = &["click", "drag", "type", "key", "double_click"];
const BROWSER: &[&str] = &[
    "browser_click",
    "browser_type",
    "browser_fill_form",
    "browser_press_key",
    "browser_navigate",
    "browser_select_option",
];

/// The note resume hands the model. Tool names only: the journal stores
/// no arguments and no typed text.
pub const RECONCILE_HEAD: &str = "Before the interruption these actions may or may not have run:";
pub const RECONCILE_TAIL: &str =
    "Look at the screen and decide; do not repeat them unless the screen shows they did not happen.";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0]);
    }
    hex(&h.finalize())
}

fn ledger(config_dir: &Path) -> PathBuf {
    config_dir.join(LEDGER_DIR)
}

fn record_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.json"))
}

fn scope_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.scope"))
}

fn write(dir: &Path, key: &str, tool: &str, stage: Stage, scope: &str) {
    let rec = Record {
        tool: tool.to_string(),
        stage,
        at_ms: nyx_core::now_ms(),
    };
    if let Ok(body) = serde_json::to_vec(&rec) {
        if let Err(e) = super::private_write(&record_path(dir, key), &body) {
            eprintln!("grokhub desktop journal write failed: {e}");
        }
    }
    let _ = super::private_write(&scope_path(dir, key), scope.as_bytes());
}

fn read(dir: &Path, key: &str) -> Option<Record> {
    serde_json::from_slice(&fs::read(record_path(dir, key)).ok()?).ok()
}

fn belongs(dir: &Path, key: &str, scope: &str) -> bool {
    fs::read_to_string(scope_path(dir, key))
        .ok()
        .is_some_and(|s| s == scope)
}

/// One call's identity: the chat and the call id. Argument text never
/// enters the key.
pub fn call_key(scope: &str, call_id: &str) -> String {
    sha(&[scope, call_id])
}

fn scope_of(config_dir: &Path, session: &str) -> String {
    side_effects::scope_of(config_dir, session)
}

fn leaf_of(name: &str) -> &str {
    name.rsplit_once("__").map(|(_, leaf)| leaf).unwrap_or(name)
}

/// The tool that actually mutates: `use_tool` names the inner tool.
fn acted(name: &str, arguments: &str) -> String {
    if name == "use_tool" {
        if let Some((inner, _)) = super::hard::use_tool_target(arguments) {
            return inner;
        }
    }
    name.to_string()
}

/// A mutating desktop input or a mutating browser MCP tool.
pub fn mutating(name: &str, arguments: &str) -> bool {
    let acted = acted(name, arguments);
    let leaf = leaf_of(&acted);
    DESK.contains(&leaf) || BROWSER.contains(&leaf)
}

/// The right to settle one journaled call. Dropping it without [`Open::settle`]
/// writes Unknown: the call left and the answer never came back.
#[derive(Debug)]
pub struct Open {
    dir: PathBuf,
    key: String,
    tool: String,
    scope: String,
    settled: bool,
}

impl Open {
    /// Confirmed on a normal reply, Unknown when the answer was lost.
    /// A definite failure removes the record: the action did not run.
    pub fn settle(mut self, out: &ToolOutput) {
        self.settled = true;
        if !out.failed {
            write(
                &self.dir,
                &self.key,
                &self.tool,
                Stage::Confirmed,
                &self.scope,
            );
            return;
        }
        let lost = out.error_kind == Some(ToolErrorKind::Timeout)
            || crate::mcp::idem::maybe_ran(&out.text);
        if lost {
            write(
                &self.dir,
                &self.key,
                &self.tool,
                Stage::Unknown,
                &self.scope,
            );
        } else {
            let _ = fs::remove_file(record_path(&self.dir, &self.key));
            let _ = fs::remove_file(scope_path(&self.dir, &self.key));
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        if !self.settled {
            write(
                &self.dir,
                &self.key,
                &self.tool,
                Stage::Unknown,
                &self.scope,
            );
        }
    }
}

/// Write Dispatched before the call leaves. `None` when the tool is not a
/// mutating desktop or browser action, or the call id is empty.
pub fn begin(
    config_dir: &Path,
    session: &str,
    call_id: &str,
    name: &str,
    arguments: &str,
) -> Option<Open> {
    if call_id.trim().is_empty() || !mutating(name, arguments) {
        return None;
    }
    side_effects::prune(config_dir);
    prune(config_dir);
    let dir = ledger(config_dir);
    let scope = scope_of(config_dir, session);
    let key = call_key(&scope, call_id);
    let tool = leaf_of(&acted(name, arguments)).to_string();
    write(&dir, &key, &tool, Stage::Dispatched, &scope);
    Some(Open {
        dir,
        key,
        tool,
        scope,
        settled: false,
    })
}

fn each_record(config_dir: &Path, session: &str) -> Vec<(String, Record)> {
    prune(config_dir);
    let dir = ledger(config_dir);
    let scope = scope_of(config_dir, session);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !belongs(&dir, stem, &scope) {
            continue;
        }
        if let Some(rec) = read(&dir, stem) {
            out.push((stem.to_string(), rec));
        }
    }
    out
}

/// Records still Dispatched or Unknown for this chat. A leftover Dispatched
/// reads as Unknown.
pub fn unresolved(config_dir: &Path, session: &str) -> Vec<Record> {
    let mut out: Vec<Record> = each_record(config_dir, session)
        .into_iter()
        .filter(|(_, rec)| matches!(rec.stage, Stage::Dispatched | Stage::Unknown))
        .map(|(_, rec)| Record {
            tool: rec.tool,
            stage: Stage::Unknown,
            at_ms: rec.at_ms,
        })
        .collect();
    out.sort_by_key(|r| r.at_ms);
    out
}

/// True when any Dispatched or Unknown record remains for this chat.
pub fn has_unresolved(config_dir: &Path, session: &str) -> bool {
    !unresolved(config_dir, session).is_empty()
}

/// The resume note for these records.
pub fn reconcile_note(records: &[Record]) -> String {
    let names: Vec<&str> = records.iter().map(|r| r.tool.as_str()).collect();
    format!("{RECONCILE_HEAD} {}. {RECONCILE_TAIL}", names.join(", "))
}

/// Mark every Dispatched or Unknown record for this chat reconciled, after
/// the note has been delivered.
pub fn mark_reconciled(config_dir: &Path, session: &str) {
    let dir = ledger(config_dir);
    let scope = scope_of(config_dir, session);
    for (key, rec) in each_record(config_dir, session) {
        if matches!(rec.stage, Stage::Dispatched | Stage::Unknown) {
            write(&dir, &key, &rec.tool, Stage::Reconciled, &scope);
        }
    }
}

/// Removes desktop journal files older than the send ledger's keep window.
pub fn prune(config_dir: &Path) {
    let Ok(entries) = fs::read_dir(ledger(config_dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= side_effects::KEEP);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
#[path = "desktop_journal_tests.rs"]
mod tests;
