//! Repeat detection and stall/budget post-step checks for the agent loop.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::tools::{self, ToolOutput};
use crate::{FunctionCall, InputItem};

use super::events::{cabin_note, note_steer, stop_with_note, user_message};
use super::{strikes, LoopEvent, LoopIn, StopReason};

/// How many times the same call (name and arguments) may run before the next
/// one is refused. Refused calls and waits on a task still running don't
/// count. A change not made before (a write, a shell command that writes
/// files, a screen action, a helper started or merged) starts every count
/// over, so "edit, test, edit, test, edit, test" keeps going. A change made
/// before counts like any call and starts only the other calls' counts over,
/// so the same change made three times is refused on the third, and so are
/// two changes that undo each other in turn.
pub(super) const REPEAT_LIMIT: u32 = 2;

/// Maximum cached read entries kept in memory per run.
pub(super) const READ_CACHE_MAX: usize = 128;
/// Maximum bytes of full original output retained per cached read.
const FULL_OUTPUT_MAX_BYTES: usize = 64 * 1024;
/// Concise summary target for repeated-read responses (~60-120 tokens total).
const SUMMARY_MAX_CHARS: usize = 240;
/// Bounded excerpt returned after compaction removed the original output.
const EXCERPT_MAX_CHARS: usize = 600;
/// Required hint line returned on suppressed duplicate read-only calls.
pub(crate) use crate::compact::ALREADY_FETCHED_HINT;
/// Suppressed repeats without progress before escalating once via the ladder.
pub(super) const ESCALATE_AFTER_SUPPRESSED: u32 = 3;
/// Additional suppressed repeats after escalation (or when offline/no stronger
/// model exists) before stopping cleanly with an honest message.
pub(super) const STOP_AFTER_ESCALATE_SUPPRESSED: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReadScope {
    /// Local file read — invalidated by edits to this file or disk fingerprint mismatch.
    File(std::path::PathBuf),
    /// Directory/search/shell inspection of workspace — invalidated by any local file edit.
    Workspace,
    /// Connector/MCP read scoped to one server name (e.g. `notion`).
    Connector(String),
    /// Read whose side-effect scope is general (e.g. web fetch, memory, board_cards).
    General,
}

#[derive(Debug, Clone)]
pub(super) struct CachedRead {
    pub(super) key: String,
    pub(super) fuzzy_key: Option<String>,
    pub(super) tool: String,
    pub(super) target_label: String,
    pub(super) scope: ReadScope,
    pub(super) full_output: String,
    /// The call that made the read, and its [`repeat_key`].
    call_id: String,
    repeat: String,
    pub(super) summary: String,
    pub(super) excerpt: String,
    pub(super) compacted_since: bool,
    pub(super) hit_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PersistentLoopAction {
    None,
    Escalate,
    StopHonest,
}

#[derive(Debug, Default)]
struct FailedReadState {
    attempts: u32,
    transient_retried: bool,
    not_found: bool,
    not_found_hinted: bool,
    target_label: String,
}

/// How often each call ran (by [`repeat_key`] for [`REPEAT_LIMIT`]), plus the
/// per-run read-only duplicate guard cache. Isolated per `TurnState` (run/chat/subagent).
#[derive(Debug, Default)]
pub(super) struct Repeats {
    counts: HashMap<String, u32>,
    /// The changes made so far.
    changes: HashSet<String>,
    /// Bounded in-memory cache of successful read-only calls for this run.
    read_cache: Vec<CachedRead>,
    /// Failed read-only call attempts by canonical key.
    failed_reads: HashMap<String, FailedReadState>,
    /// Suppressed duplicate reads since the last real progress (`Changed`/`Worked`).
    suppressed_since_progress: u32,
    /// True once escalation was attempted for the current repeat loop.
    repeat_escalated: bool,
    /// Suppressed duplicate reads since escalation attempt (or offline fallback).
    suppressed_after_escalation: u32,
    /// Pending escalation signal to consume after the tool batch finishes.
    pending_escalate: bool,
    /// Whether the most recent suppressed repeat was a blocked failed read.
    last_suppressed_was_blocked: bool,
    /// Latest user steer text received during this run.
    latest_steer: Option<String>,
    /// When the latest user steer explicitly requested a refresh/recheck,
    /// allow fresh reads until satisfied (cleared once a fresh read executes).
    allow_fresh_read: bool,
    /// Short descriptions of real work completed this run (for honest loop stop).
    done_notes: Vec<String>,
}

impl Repeats {
    pub(super) fn count(&self, key: &str) -> u32 {
        self.counts.get(key).copied().unwrap_or(0)
    }

    /// Clear only write-repeat counts on model handoff while preserving the
    /// read cache, latest steer, and repeat-loop counters.
    pub(super) fn clear_write_counts_for_handoff(&mut self) {
        self.counts.clear();
        self.changes.clear();
    }

    /// Latest user steering instruction seen in this run.
    pub(super) fn latest_steer(&self) -> Option<&str> {
        self.latest_steer.as_deref()
    }

    /// Compact summary of already-fetched reads for compaction and escalation context.
    pub(super) fn already_read_summary(&self) -> Vec<String> {
        self.read_cache
            .iter()
            .rev()
            .take(10)
            .rev()
            .map(|entry| {
                let fact = clip_chars(&entry.summary, 100);
                if entry.target_label.is_empty() {
                    format!("{}: {}", entry.tool, fact)
                } else {
                    format!("{} ({}): {}", entry.tool, entry.target_label, fact)
                }
            })
            .collect()
    }

    /// Record a user steer while retaining cached reads and repeat tracking.
    pub(super) fn on_steer(&mut self, note: &str) {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            return;
        }
        self.latest_steer = Some(trimmed.to_string());
        if steer_requests_refresh(trimmed) {
            self.allow_fresh_read = true;
        }
        // Let the user's new instruction trigger fresh write attempts if needed,
        // without wiping the read cache or loop suppression history.
        self.counts.retain(|k, _| self.changes.contains(k));
    }

    /// Concise top-priority steer reminder listing already-fetched data and the
    /// current open step, or `None` when nothing has been cached yet.
    pub(super) fn steer_context_note(&self, session: &str) -> Option<String> {
        let steer = self.latest_steer.as_deref()?;
        if self.read_cache.is_empty() && !self.allow_fresh_read {
            return None;
        }
        let mut lines = vec![format!(
            "Top priority — follow the latest user instruction: {steer}"
        )];
        if !self.read_cache.is_empty() {
            lines
                .push("Already fetched this turn (do not re-read unless asked to refresh):".into());
            for item in self.already_read_summary().into_iter().take(6) {
                lines.push(format!("- {item}"));
            }
        }
        if let Some((id, content)) = crate::session_tools::current_open_step(session) {
            lines.push(format!("Next open step: Step {id} ({content})."));
        }
        Some(lines.join("\n"))
    }

    /// Mark all cached reads as compacted so subsequent hits return bounded
    /// excerpts with useful facts rather than only a brief pointer.
    pub(super) fn mark_compacted(&mut self) {
        for entry in &mut self.read_cache {
            entry.compacted_since = true;
        }
    }

    /// Forget each cached read whose output `history` no longer holds whole
    /// (compacted, trimmed or folded away), so the next read of it runs.
    pub(super) fn drop_lost_reads(&mut self, history: &[InputItem]) {
        if self.read_cache.is_empty() {
            return;
        }
        let outputs: HashMap<&str, &str> = history
            .iter()
            .filter_map(|item| match item {
                InputItem::FunctionCallOutput { call_id, output } => {
                    Some((call_id.as_str(), output.as_str()))
                }
                _ => None,
            })
            .collect();
        let counts = &mut self.counts;
        self.read_cache.retain(|entry| {
            let whole = outputs
                .get(entry.call_id.as_str())
                .is_some_and(|now| now.contains(entry.full_output.trim()));
            if !whole {
                counts.remove(&entry.repeat);
            }
            whole
        });
    }

    #[cfg(test)]
    pub(super) fn has_cached_reads(&self) -> bool {
        !self.read_cache.is_empty()
    }

    /// Return the canonical read key if `call` is a cacheable read-only tool.
    pub(super) fn canonical_read_key_for(workspace: &Path, call: &FunctionCall) -> Option<String> {
        classify_read(workspace, call).map(|spec| spec.key)
    }

    fn specs_match_cached(entry: &CachedRead, spec: &ReadSpec) -> bool {
        if entry.key == spec.key {
            return true;
        }
        if entry.fuzzy_key.is_some() || spec.fuzzy_key.is_some() {
            let ek = entry.fuzzy_key.as_deref().unwrap_or(&entry.key);
            let sk = spec.fuzzy_key.as_deref().unwrap_or(&spec.key);
            return ek == sk;
        }
        false
    }

    fn find_cached_index(&self, spec: &ReadSpec) -> Option<usize> {
        self.read_cache
            .iter()
            .position(|entry| Self::specs_match_cached(entry, spec))
    }

    fn is_entry_stale_on_disk(&self, session: &str, entry: &CachedRead) -> bool {
        if let ReadScope::File(ref path) = entry.scope {
            if !session.is_empty() && tools::seen::changed_on_disk(Some(session), path) {
                return true;
            }
        }
        false
    }

    /// True if executing `call` would be suppressed by the read cache (used by
    /// parallel batching to fall back to the sequential path).
    pub(super) fn would_suppress_read(
        &self,
        session: &str,
        workspace: &Path,
        call: &FunctionCall,
    ) -> bool {
        if self.allow_fresh_read {
            return false;
        }
        let Some(spec) = classify_read(workspace, call) else {
            return false;
        };
        if let Some(idx) = self.find_cached_index(&spec) {
            return !self.is_entry_stale_on_disk(session, &self.read_cache[idx]);
        }
        if let Some(fail) = self.failed_reads.get(&spec.key) {
            if fail.attempts >= 2 {
                return true;
            }
        }
        false
    }

    /// Whether the most recent suppressed repeat was a blocked failed read.
    pub(super) fn last_suppressed_was_blocked(&self) -> bool {
        self.last_suppressed_was_blocked
    }

    /// Check the per-run read-only cache before dispatching `call`. Returns
    /// `Some(ToolOutput)` when the call should be suppressed without hitting the
    /// tool/connector again.
    pub(super) fn check_cached_read(
        &mut self,
        session: &str,
        workspace: &Path,
        call: &FunctionCall,
    ) -> Option<ToolOutput> {
        let spec = classify_read(workspace, call)?;
        if self.allow_fresh_read {
            // Let this fresh read execute and clear the matching cached copy first.
            self.read_cache
                .retain(|entry| !Self::specs_match_cached(entry, &spec));
            self.failed_reads.remove(&spec.key);
            return None;
        }
        if let Some(idx) = self.find_cached_index(&spec) {
            if self.is_entry_stale_on_disk(session, &self.read_cache[idx]) {
                self.read_cache.remove(idx);
                return None;
            }
            self.read_cache[idx].hit_count = self.read_cache[idx].hit_count.saturating_add(1);
            let entry = self.read_cache[idx].clone();
            self.last_suppressed_was_blocked = false;
            self.record_suppressed();
            let text = format_cached_hint(
                &entry,
                session,
                self.latest_steer.as_deref(),
                self.suppressed_since_progress,
            );
            return Some(ToolOutput::ok(text));
        }
        let open = crate::session_tools::current_open_step(session)
            .map(|(id, content)| format!(" Current open step: Step {id} ({content})."))
            .unwrap_or_default();
        let (is_not_found, first_hint, target_label) = {
            let fail = self.failed_reads.get_mut(&spec.key)?;
            if fail.attempts < 2 {
                return None;
            }
            if fail.not_found && !fail.not_found_hinted {
                fail.not_found_hinted = true;
                (true, true, fail.target_label.clone())
            } else {
                (fail.not_found, false, fail.target_label.clone())
            }
        };
        if is_not_found {
            let target = if target_label.is_empty() {
                "that file"
            } else {
                target_label.as_str()
            };
            let msg = format!(
                "not run: `{target}` does not exist on disk (this read already failed twice). \
                 Ignore stale mentions from earlier summaries; use list_dir or glob to inspect real files on disk, \
                 or create the file before reading it.{open}"
            );
            // Give the model one clear corrective hint before counting a nonexistent-file
            // repeat as a model capability failure.
            if !first_hint {
                self.last_suppressed_was_blocked = true;
                self.record_suppressed();
            }
            return Some(ToolOutput::err(msg));
        }
        self.last_suppressed_was_blocked = true;
        self.record_suppressed();
        Some(ToolOutput::err(format!(
            "not run: this exact read already failed twice. Fix the arguments or move to the next step.{open}"
        )))
    }

    fn record_suppressed(&mut self) {
        self.suppressed_since_progress = self.suppressed_since_progress.saturating_add(1);
        if self.repeat_escalated {
            self.suppressed_after_escalation = self.suppressed_after_escalation.saturating_add(1);
        } else if self.suppressed_since_progress == ESCALATE_AFTER_SUPPRESSED {
            self.pending_escalate = true;
        }
    }

    /// Check whether the persistent-loop guard should escalate once or stop cleanly.
    pub(super) fn persistent_loop_action(&mut self) -> PersistentLoopAction {
        if self.pending_escalate && !self.repeat_escalated {
            self.pending_escalate = false;
            self.repeat_escalated = true;
            self.suppressed_after_escalation = 0;
            return PersistentLoopAction::Escalate;
        }
        if self.repeat_escalated
            && self.suppressed_after_escalation >= STOP_AFTER_ESCALATE_SUPPRESSED
        {
            return PersistentLoopAction::StopHonest;
        }
        PersistentLoopAction::None
    }

    /// Honest chat message when a persistent repeat loop cannot progress further.
    pub(super) fn honest_loop_stop_message(&self, session: &str) -> String {
        let done = if !self.done_notes.is_empty() {
            self.done_notes.join(", ")
        } else if !self.read_cache.is_empty() {
            let tools: Vec<String> = self
                .read_cache
                .iter()
                .take(4)
                .map(|r| {
                    if r.target_label.is_empty() {
                        r.tool.clone()
                    } else {
                        format!("{} ({})", r.tool, r.target_label)
                    }
                })
                .collect();
            format!("fetched {}", tools.join(", "))
        } else {
            "checked the available context".to_string()
        };
        let remaining = match crate::session_tools::current_open_step(session) {
            Some((id, content)) => format!("Step {id} ({content}) is still open."),
            None => "The remaining work is still open.".to_string(),
        };
        let cause = if self.last_suppressed_was_blocked {
            "I kept hitting the same blocked or missing-file tool call"
        } else {
            "I kept repeating the same already-fetched read"
        };
        format!(
            "I stopped because {cause} without making progress. \
             So far I {done}. {remaining} Send a follow-up hint if you'd like me to continue."
        )
    }

    /// Record the outcome of a real (non-suppressed) tool call: cache successful
    /// reads, track failed reads, invalidate affected reads on writes, and reset
    /// loop counters on real progress.
    pub(super) fn note_tool_outcome(
        &mut self,
        workspace: &Path,
        call: &FunctionCall,
        output: &ToolOutput,
        did: crate::stall::Did,
    ) {
        if crate::drive::is_session_tool(&call.name) {
            return;
        }
        if !output.failed && matches!(did, crate::stall::Did::Changed | crate::stall::Did::Worked) {
            self.suppressed_since_progress = 0;
            self.repeat_escalated = false;
            self.suppressed_after_escalation = 0;
            self.pending_escalate = false;
            self.last_suppressed_was_blocked = false;
            self.allow_fresh_read = false;
            if self.done_notes.len() < 8 {
                let target = short_target_label(&call.name, &call.arguments);
                let note = if target.is_empty() {
                    call.name.clone()
                } else {
                    format!("{} ({})", call.name, target)
                };
                if !self.done_notes.contains(&note) {
                    self.done_notes.push(note);
                }
            }
            self.invalidate_on_change(workspace, call);
            return;
        }
        if let Some(spec) = classify_read(workspace, call) {
            if output.failed {
                let is_transient = output.error_kind == Some(tools::ToolErrorKind::Transient);
                let low = output.text.to_ascii_lowercase();
                let not_found = output.error_kind == Some(tools::ToolErrorKind::NotFound)
                    || low.contains("no such file")
                    || low.contains("cannot find the file")
                    || low.contains("cannot find the path")
                    || low.contains("[not_found]");
                let target_label = spec.target_label.clone();
                let entry = self.failed_reads.entry(spec.key).or_default();
                entry.not_found |= not_found;
                if !target_label.is_empty() {
                    entry.target_label = target_label;
                }
                if is_transient && !entry.transient_retried {
                    // Allow one real retry after a transient error.
                    entry.transient_retried = true;
                    entry.attempts = entry.attempts.max(1);
                } else {
                    entry.attempts = entry.attempts.saturating_add(1);
                }
            } else {
                self.failed_reads.remove(&spec.key);
                self.allow_fresh_read = false;
                if is_early_answer(call, output) {
                    return;
                }
                let mut entry = build_cached_read(spec, &output.text);
                entry.call_id.clone_from(&call.call_id);
                entry.repeat = repeat_key(call);
                if let Some(existing) = self.read_cache.iter().position(|r| r.key == entry.key) {
                    self.read_cache[existing] = entry;
                } else {
                    if self.read_cache.len() >= READ_CACHE_MAX {
                        self.read_cache.remove(0);
                    }
                    self.read_cache.push(entry);
                }
            }
            return;
        }
        if !output.failed {
            // Unknown non-session successful call may have side effects.
            self.invalidate_on_change(workspace, call);
        }
    }

    /// Invalidate cached reads affected by a write, edit, connector update,
    /// shell command with possible side effects, or checkpoint restore.
    pub(super) fn invalidate_on_change(&mut self, workspace: &Path, call: &FunctionCall) {
        if crate::drive::is_session_tool(&call.name) {
            return;
        }
        if let Some(mcp) = crate::mcp::classify_call(&call.name, &call.arguments) {
            if !mcp.read_only {
                let server = mcp
                    .target
                    .split_once("__")
                    .map(|(s, _)| s.to_ascii_lowercase());
                if let Some(srv) = server {
                    self.read_cache.retain(|entry| match &entry.scope {
                        ReadScope::Connector(other) => other != &srv,
                        ReadScope::General => !entry.tool.to_ascii_lowercase().contains(&srv),
                        _ => true,
                    });
                } else {
                    self.read_cache
                        .retain(|entry| !matches!(entry.scope, ReadScope::Connector(_)));
                }
            }
            return;
        }
        let changed_paths = tools::file_ops::changed_paths_in(&call.name, &call.arguments);
        if !changed_paths.is_empty() {
            let resolved: Vec<std::path::PathBuf> = changed_paths
                .iter()
                .filter_map(|raw| tools::reach(workspace, raw).ok())
                .collect();
            self.read_cache.retain(|entry| match &entry.scope {
                ReadScope::File(path) => !resolved.iter().any(|changed| changed == path),
                ReadScope::Workspace => false,
                ReadScope::Connector(_) | ReadScope::General => true,
            });
            return;
        }
        if call.name == "run_terminal_command" {
            let cmd = serde_json::from_str::<serde_json::Value>(&call.arguments)
                .ok()
                .and_then(|v| {
                    v.get("command")
                        .and_then(|c| c.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            if crate::perm::shell_is_readonly(&cmd) && !crate::file_checkpoint::changes_files(&cmd)
            {
                return;
            }
            self.read_cache.clear();
            return;
        }
        if call.name == "restore_point" || call.name == "repair_step" || call.name == "merge_work" {
            self.read_cache.clear();
            return;
        }
        // Any other unknown side-effecting tool invalidates all cached reads.
        self.read_cache.clear();
    }
}

fn steer_requests_refresh(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    [
        "refresh",
        "recheck",
        "re-check",
        "re-read",
        "reread",
        "fetch again",
        "read again",
        "check again",
        "look again",
        "reload",
        "latest version",
        "fresh copy",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

fn clip_chars(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max).collect();
    out.push('…');
    out
}

fn build_cached_read(spec: ReadSpec, output: &str) -> CachedRead {
    let full_output = if output.len() > FULL_OUTPUT_MAX_BYTES {
        let mut end = FULL_OUTPUT_MAX_BYTES;
        while end > 0 && !output.is_char_boundary(end) {
            end -= 1;
        }
        output[..end].to_string()
    } else {
        output.to_string()
    };
    let summary = clip_chars(output, SUMMARY_MAX_CHARS);
    let excerpt = clip_chars(output, EXCERPT_MAX_CHARS);
    CachedRead {
        key: spec.key,
        fuzzy_key: spec.fuzzy_key,
        tool: spec.tool,
        target_label: spec.target_label,
        scope: spec.scope,
        full_output,
        call_id: String::new(),
        repeat: String::new(),
        summary,
        excerpt,
        compacted_since: false,
        hit_count: 0,
    }
}

fn format_cached_hint(
    entry: &CachedRead,
    session: &str,
    latest_steer: Option<&str>,
    suppressed_since_progress: u32,
) -> String {
    let body = if entry.compacted_since {
        &entry.excerpt
    } else {
        &entry.summary
    };
    let mut out = format!("{ALREADY_FETCHED_HINT}\n");
    if let Some(steer) = latest_steer.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(
            "Follow latest instruction: {}\n",
            clip_chars(steer, 120)
        ));
    }
    if let Some((id, content)) = crate::session_tools::current_open_step(session) {
        out.push_str(&format!(
            "Open step: Step {id} ({}).\n",
            clip_chars(&content, 80)
        ));
    }
    if suppressed_since_progress >= 2 {
        out.push_str("Do not call this read again — act on the current step now.\n");
    }
    out.push_str(&format!("Cached summary: {body}"));
    out
}

#[derive(Debug, Clone)]
struct ReadSpec {
    key: String,
    fuzzy_key: Option<String>,
    tool: String,
    target_label: String,
    scope: ReadScope,
}

fn is_volatile_status_read(name: &str) -> bool {
    if matches!(
        name,
        "print3d_status"
            | "print3d_printers"
            | "print3d_preflight"
            | "home_get_state"
            | "local_ai_status"
            | "models_check"
            | "cad_status"
            | "pulse_read"
    ) {
        return true;
    }
    if let Some((_, leaf)) = name.split_once("__") {
        let leaf = leaf.to_ascii_lowercase();
        if matches!(
            leaf.as_str(),
            "status" | "health" | "get_async_task" | "get-async-task"
        ) || leaf.ends_with("_status")
            || leaf.ends_with("-status")
            || leaf.ends_with("_state")
            || leaf.ends_with("-state")
            || leaf.ends_with("_health")
            || leaf.ends_with("-health")
            || leaf.ends_with("_telemetry")
            || leaf.ends_with("-telemetry")
        {
            return true;
        }
    }
    false
}

fn is_cacheable_native_read(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "list_dir"
            | "grep"
            | "glob"
            | "lsp"
            | "repo_map"
            | "code_explore"
            | "board_cards"
            | "web_search"
            | "web_fetch"
            | "recall_memory"
            | "session_search"
            | "scheduler_list"
            | "tool_search"
            | "search_tool"
            | "mods_search"
            | "mods_detail"
            | "mods_installed"
            | "home_list_entities"
            | "home_list_devices"
            | "home_list_services"
            | "print3d_ledger_read"
            | "print3d_history"
            | "print3d_inspect"
            | "print3d_profiles"
            | "print_lab_models"
            | "blender_inspect_scene"
    )
}

fn is_never_cached(name: &str) -> bool {
    is_volatile_status_read(name)
        || matches!(
            name,
            "todo_write"
                | "ask_user_question"
                | "report_findings"
                | "preference"
                | "restore_point"
                | "repair_step"
                | "show_panel"
                | "get_command_or_subagent_output"
                | "spawn_subagent"
                | "send_subagent_message"
                | "merge_work"
                | "merge_subagent_work"
        )
        || tools::file_ops::is_file_change(name)
}

fn canonical_tool_alias(name: &str) -> &str {
    match name {
        "search_tool" => "tool_search",
        other => other,
    }
}

fn is_hex_uuid_32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_uuid_str(s: &str) -> String {
    let trimmed = s.trim();
    // Direct 32-hex ID (no hyphens) or 36-char hyphenated UUID.
    let stripped: String = trimmed.chars().filter(|c| *c != '-').collect();
    if is_hex_uuid_32(&stripped)
        && (trimmed.len() == 32
            || (trimmed.len() == 36
                && trimmed.as_bytes()[8] == b'-'
                && trimmed.as_bytes()[13] == b'-'
                && trimmed.as_bytes()[18] == b'-'
                && trimmed.as_bytes()[23] == b'-'))
    {
        return stripped.to_ascii_lowercase();
    }
    // Notion page URL or collection:// URL containing a 32-hex or hyphenated UUID.
    if let Some(rest) = trimmed.strip_prefix("collection://") {
        let stripped: String = rest.chars().filter(|c| *c != '-').collect();
        if is_hex_uuid_32(&stripped) {
            return format!("collection://{}", stripped.to_ascii_lowercase());
        }
    }
    if trimmed.contains("notion.so/") || trimmed.contains("notion.com/") {
        if let Some(tail) = trimmed.split('?').next().and_then(|u| u.rsplit('/').next()) {
            let candidate = tail.rsplit('-').next().unwrap_or(tail);
            let stripped: String = candidate.chars().filter(|c| *c != '-').collect();
            if is_hex_uuid_32(&stripped) {
                return stripped.to_ascii_lowercase();
            }
        }
    }
    trimmed.to_string()
}

fn is_search_field(key: &str) -> bool {
    matches!(key, "query" | "q" | "search" | "text" | "keywords")
}

fn is_case_sensitive_field(key: &str) -> bool {
    matches!(
        key,
        "pattern"
            | "regex"
            | "path"
            | "file_path"
            | "target_file"
            | "old_string"
            | "new_string"
            | "command"
    )
}

fn canonicalize_json(
    value: &serde_json::Value,
    key_hint: Option<&str>,
    fuzzy_search: bool,
) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                let v = &map[k];
                if v.is_null() {
                    continue;
                }
                // Drop known false default on board_cards so omitting and false match.
                if k == "with_body" && v.as_bool() == Some(false) {
                    continue;
                }
                let child = canonicalize_json(v, Some(k.as_str()), fuzzy_search);
                sorted.insert(k.clone(), child);
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|v| canonicalize_json(v, key_hint, fuzzy_search))
                .collect(),
        ),
        serde_json::Value::String(s) => {
            let k = key_hint.unwrap_or("");
            if is_case_sensitive_field(k) {
                return serde_json::Value::String(s.trim().to_string());
            }
            let norm_id = normalize_uuid_str(s);
            if norm_id != s.trim() {
                return serde_json::Value::String(norm_id);
            }
            if is_search_field(k) {
                let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
                if fuzzy_search {
                    let tokens: Vec<String> = collapsed
                        .to_ascii_lowercase()
                        .split(|c: char| !c.is_alphanumeric())
                        .filter(|t| {
                            !t.is_empty()
                                && !matches!(
                                    *t,
                                    "the"
                                        | "a"
                                        | "an"
                                        | "please"
                                        | "for"
                                        | "of"
                                        | "to"
                                        | "in"
                                        | "my"
                                )
                        })
                        .map(str::to_string)
                        .collect();
                    return serde_json::Value::String(tokens.join(" "));
                }
                return serde_json::Value::String(collapsed);
            }
            serde_json::Value::String(s.trim().to_string())
        }
        other => other.clone(),
    }
}

fn normalize_path_arg(
    workspace: &Path,
    tool: &str,
    args: &serde_json::Value,
) -> Option<std::path::PathBuf> {
    let raw = tools::tool_path_arg(tool, args)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let resolved = tools::reach(workspace, trimmed).unwrap_or_else(|_| {
        let p = Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            workspace.join(p)
        }
    });
    // Lexical cleanup if path doesn't exist on disk yet.
    let mut clean = std::path::PathBuf::new();
    for comp in resolved.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other),
        }
    }
    Some(clean)
}

fn short_target_label(tool: &str, arguments: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return String::new();
    };
    let (inner_tool, inner_args) = if tool == "use_tool" {
        let target = v.get("name").and_then(|n| n.as_str()).unwrap_or("").trim();
        let inner = v.get("arguments").unwrap_or(&v);
        (target, inner)
    } else {
        (tool, &v)
    };
    for key in [
        "id",
        "page_id",
        "target_file",
        "file_path",
        "path",
        "url",
        "query",
        "command",
    ] {
        if let Some(s) = inner_args.get(key).and_then(|x| x.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return clip_chars(trimmed, 48);
            }
        }
    }
    if inner_tool != tool && !inner_tool.is_empty() {
        return inner_tool.to_string();
    }
    String::new()
}

fn classify_read(workspace: &Path, call: &FunctionCall) -> Option<ReadSpec> {
    if is_never_cached(&call.name) {
        return None;
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&call.arguments).unwrap_or_else(|_| serde_json::json!({}));

    // Check MCP metadata first (handles both direct `server__tool` and `use_tool` wrapper).
    if let Some(mcp) = crate::mcp::classify_call(&call.name, &call.arguments) {
        if !mcp.read_only || is_volatile_status_read(&mcp.target) {
            return None;
        }
        let inner_args = if call.name == "use_tool" {
            parsed
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}))
        } else {
            parsed
        };
        let canon = canonicalize_json(&inner_args, None, false);
        let fuzzy_val = canonicalize_json(&inner_args, None, true);
        let key = format!("{}\n{}", mcp.target, canon);
        let fuzzy_key = (fuzzy_val != canon).then(|| format!("{}\n{}", mcp.target, fuzzy_val));
        let server = mcp
            .target
            .split_once("__")
            .map(|(s, _)| s.to_ascii_lowercase())
            .unwrap_or_else(|| mcp.target.to_ascii_lowercase());
        return Some(ReadSpec {
            key,
            fuzzy_key,
            tool: mcp.target,
            target_label: short_target_label(&call.name, &call.arguments),
            scope: ReadScope::Connector(server),
        });
    }

    if call.name == "run_terminal_command" {
        let cmd = parsed
            .get("command")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .trim();
        if cmd.is_empty()
            || !crate::perm::shell_is_readonly(cmd)
            || crate::file_checkpoint::changes_files(cmd)
        {
            return None;
        }
        let mut norm = parsed.clone();
        if let Some(obj) = norm.as_object_mut() {
            obj.insert(
                "command".into(),
                serde_json::Value::String(cmd.split_whitespace().collect::<Vec<_>>().join(" ")),
            );
        }
        let canon = canonicalize_json(&norm, None, false);
        return Some(ReadSpec {
            key: format!("run_terminal_command\n{canon}"),
            fuzzy_key: None,
            tool: "run_terminal_command".into(),
            target_label: clip_chars(cmd, 48),
            scope: ReadScope::Workspace,
        });
    }

    if !is_cacheable_native_read(&call.name) {
        return None;
    }
    let tool = canonical_tool_alias(&call.name).to_string();
    let mut norm_args = parsed.clone();
    let scope = if tool == "read_file" {
        if let Some(path) = normalize_path_arg(workspace, &tool, &parsed) {
            if let Some(obj) = norm_args.as_object_mut() {
                for k in ["target_file", "file_path", "path"] {
                    if obj.contains_key(k) {
                        obj.insert(
                            k.into(),
                            serde_json::Value::String(path.to_string_lossy().into_owned()),
                        );
                    }
                }
            }
            ReadScope::File(path)
        } else {
            ReadScope::Workspace
        }
    } else if matches!(
        tool.as_str(),
        "list_dir" | "grep" | "glob" | "lsp" | "repo_map" | "code_explore"
    ) {
        if let Some(path) = normalize_path_arg(workspace, &tool, &parsed) {
            if let Some(obj) = norm_args.as_object_mut() {
                if obj.contains_key("path") {
                    obj.insert(
                        "path".into(),
                        serde_json::Value::String(path.to_string_lossy().into_owned()),
                    );
                }
            }
        }
        ReadScope::Workspace
    } else {
        ReadScope::General
    };
    let canon = canonicalize_json(&norm_args, None, false);
    let has_search = matches!(
        tool.as_str(),
        "web_search" | "tool_search" | "recall_memory" | "session_search" | "mods_search"
    );
    let fuzzy_val = if has_search {
        canonicalize_json(&norm_args, None, true)
    } else {
        canon.clone()
    };
    let fuzzy_key = (has_search && fuzzy_val != canon).then(|| format!("{tool}\n{fuzzy_val}"));
    Some(ReadSpec {
        key: format!("{tool}\n{canon}"),
        fuzzy_key,
        target_label: short_target_label(&tool, &call.arguments),
        tool,
        scope,
    })
}

pub(super) fn repeat_key(call: &FunctionCall) -> String {
    format!("{}\n{}", call.name, call.arguments)
}

/// A `code_explore` answer given while the code index was still building.
/// The same call later may know more, so it is neither reused nor counted.
fn is_early_answer(call: &FunctionCall, output: &ToolOutput) -> bool {
    call.name == "code_explore"
        && !output.failed
        && output
            .text
            .lines()
            .next()
            .is_some_and(|head| head.starts_with("Index: ") && head.contains(" files covered"))
}

/// Count a call that ran and did `did`. A read of a task still running never
/// counts: it reads what is new, and the next one may bring the result. A
/// change not made before clears every count, so the next test run of new
/// code isn't a repeat. A change made before counts itself and clears only
/// the counts of calls that are not changes, so the same change made three
/// times is refused like any repeat. An edit refused because its file changed
/// on disk drops the counts of that file's reads: the read it asks for sees
/// new text.
pub(super) fn note_repeat(
    repeats: &mut Repeats,
    workspace: &Path,
    call: &FunctionCall,
    output: &ToolOutput,
    did: crate::stall::Did,
) {
    if call.name == crate::stall::TASK_READ
        && crate::stall::still_running(&call.arguments, &output.text)
    {
        return;
    }
    if is_early_answer(call, output) {
        return;
    }
    let key = repeat_key(call);
    match did {
        crate::stall::Did::Waited => return,
        crate::stall::Did::Changed => {
            let Repeats {
                counts, changes, ..
            } = repeats;
            if changes.insert(key.clone()) {
                counts.clear();
            } else {
                counts.retain(|k, _| changes.contains(k));
            }
        }
        crate::stall::Did::Nothing | crate::stall::Did::Looked | crate::stall::Did::Worked => {}
    }
    if tools::seen::is_refusal(&output.text) {
        for raw in tools::file_ops::changed_paths_in(&call.name, &call.arguments) {
            if let Ok(file) = tools::reach(workspace, &raw) {
                repeats
                    .counts
                    .retain(|key, _| !reads_file(key, workspace, &file));
                repeats
                    .read_cache
                    .retain(|entry| !matches!(&entry.scope, ReadScope::File(p) if p == &file));
            }
        }
    }
    let seen = repeats.counts.entry(key).or_insert(0);
    *seen = seen.saturating_add(1);
}

/// Programs a shell reports it could not find or read, by their output.
const NOT_RUN_SIGNS: &[&str] = &[
    "command not found",
    "is not recognized as",
    "CommandNotFoundException",
    "ParserError",
];

/// A shell command that failed, yet ran its check to the end: one command
/// alone (another before it, such as a `cd`, may be the one that failed),
/// ended by its own exit code, and found and read by the shell (not exit 126,
/// 127 or 9009). When unsure, it did not.
pub(super) fn failed_check_ran(ran: &crate::post_check::Ran) -> bool {
    use crate::tools::ToolErrorKind;
    // Prefer the structured kind when present (same answers as the prose signs).
    if matches!(
        ran.error_kind,
        Some(ToolErrorKind::NotFound | ToolErrorKind::Denied)
    ) {
        return false;
    }
    let code = ran
        .ended()
        .strip_prefix("exit ")
        .and_then(|code| code.trim().parse::<i64>().ok());
    code.is_some_and(|code| !matches!(code, 0 | 126 | 127 | 9009))
        && !NOT_RUN_SIGNS.iter().any(|sign| ran.output.contains(sign))
        && crate::file_checkpoint::one_command(&ran.command)
}

/// Whether repeat key `key` is a `read_file` of `file`.
fn reads_file(key: &str, workspace: &Path, file: &Path) -> bool {
    let Some(arguments) = key.strip_prefix("read_file\n") else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|args| tools::tool_path_arg("read_file", &args))
        .and_then(|raw| tools::reach(workspace, &raw).ok())
        .is_some_and(|read| read == file)
}

/// Stall step 4 really switches route (Order 0.1292): a stronger model takes
/// the rest of the turn, or the ladder goes straight to step 5 when none exists.
pub(super) fn escalate_on_stall(
    tracker: &mut crate::stall::StallTracker,
    step: crate::stall::RecoveryStep,
    input: &LoopIn<'_>,
    history: &[InputItem],
    step_model: &mut Option<String>,
) -> crate::stall::RecoveryStep {
    if !matches!(step, crate::stall::RecoveryStep::EscalateOnline(_)) {
        return step;
    }
    let current = step_model.as_deref().unwrap_or(input.model).to_string();
    match crate::route::escalate::stronger_route_for_history(
        input.conversation_id,
        &current,
        history,
    ) {
        Some(model) => {
            if input.depth == 0 {
                crate::route::escalate::hold(input.conversation_id, &model);
            }
            let step = tracker.escalated_to(&model);
            *step_model = Some(model);
            step
        }
        None => tracker.no_stronger_route(&current),
    }
}

/// True-match configured MCP server name if any `tool_search` / `search_tool`
/// call in `batch` missed on a query naming that server.
pub(super) fn missed_mcp_in_batch(batch: &[crate::post_check::Ran]) -> Option<String> {
    let servers = crate::mcp::connected_service_names();
    if servers.is_empty() {
        return None;
    }
    batch.iter().rev().find_map(|r| {
        let is_search = r.name == crate::tools::registry::TOOL_SEARCH || r.name == "search_tool";
        let missed = r.output.contains("No deferred tools matched")
            || r.output.contains("No matching MCP tools");
        if !(is_search && missed) {
            return None;
        }
        let query = serde_json::from_str::<serde_json::Value>(&r.args)
            .ok()
            .and_then(|v| v.get("query").and_then(|q| q.as_str()).map(str::to_string))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if query.is_empty() {
            return None;
        }
        servers.iter().find_map(|srv| {
            let low = srv.to_ascii_lowercase();
            (query.contains(&low) || low.contains(&query)).then(|| srv.clone())
        })
    })
}

/// Append a note to the result already pushed for `call_id`.
fn add_to_output(history: &mut [InputItem], call_id: &str, note: &str) {
    if let Some(InputItem::FunctionCallOutput { output, .. }) = history.iter_mut().rev().find(
        |item| matches!(item, InputItem::FunctionCallOutput { call_id: id, .. } if id == call_id),
    ) {
        output.push('\n');
        output.push_str(note);
    }
}

/// Post-batch accounting: denial breaker, checkpoint reminder, stall/budget/todo
/// checks, progress thoughts, and mid-turn steers.
#[allow(clippy::too_many_arguments)]
pub(super) fn after_tool_batch(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    calls_len: usize,
    denied_in_reply: Option<String>,
    batch_schema_repair: bool,
    batch_schema_plain: bool,
    step_ran_start: usize,
    kept: &super::Kept,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<StopReason> {
    let step_ran = &kept.ran[step_ran_start.min(kept.ran.len())..];
    state.last_step_failed = step_ran.iter().any(|r| !r.ok);
    state.missed_mcp_server = missed_mcp_in_batch(step_ran);
    let struck = if strikes::counts(state) {
        let replies: Vec<(&crate::post_check::Ran, &str)> = step_ran
            .iter()
            .map(|r| (r, strikes::output_of(history, r)))
            .collect();
        let finished = crate::post_check::finished_commands(&kept.ran, step_ran_start);
        let schema_miss = if batch_schema_repair || batch_schema_plain {
            Some(strikes::last_schema_miss(history))
        } else if state.step_on_free {
            strikes::misfit(&replies, &state.last_tools)
        } else {
            None
        };
        let switch_note =
            strikes::note_edit_outcomes(input, state, &replies, denied_in_reply.is_some());
        let repaired = state
            .step_on_device
            .then(|| crate::local_harness::repair::take(input.conversation_id))
            .flatten();
        // A miss that ends the turn can't be asked again.
        let open = state
            .strikes
            .after_repair(repaired.filter(|_| !batch_schema_plain));
        let reask = (open && schema_miss.is_none())
            .then(|| strikes::reask_note(&replies))
            .flatten();
        let mut struck_why =
            state
                .strikes
                .note_reply(&replies, &finished, schema_miss, denied_in_reply.is_some());
        if repaired.is_some() && switch_note.is_some() {
            struck_why = state.strikes.format_switched(struck_why);
        }
        // A second miss that ends the turn is reason enough to hand it on.
        let struck_why = struck_why.or(batch_schema_plain.then_some(strikes::CALLS));
        drop(replies);
        for note in [reask, switch_note].into_iter().flatten() {
            history.push(cabin_note(&note));
        }
        struck_why
    } else {
        None
    };
    if batch_schema_repair {
        state.schema_repairs = state.schema_repairs.saturating_add(1);
        state.coding_tokens.tracker.note_retry();
    }
    let handed_off = struck
        .is_some_and(|why| strikes::hand_off(input, history, &kept.modified_paths, why, state));
    if batch_schema_plain && !handed_off {
        return Some(state.end(super::EndCause::SchemaGaveUp, StopReason::EndTurn));
    }
    if let Some(trip) = state.breaker.record(denied_in_reply.is_some()) {
        if let Some(id) = &denied_in_reply {
            add_to_output(history, id, crate::denials::DONT_WORK_AROUND);
        }
        stop_with_note(
            history,
            on_event,
            crate::denials::stop_note(trip == crate::denials::Trip::InARow),
        );
        return Some(state.end(super::EndCause::DenialBreaker, StopReason::EndTurn));
    }
    if state.drive.is_some()
        && state.evidence >= state.checkpoint_at + crate::checkpoint::CHECKPOINT_EVERY
    {
        // A checkpoint between phases: name the Brief's done items still uncovered, once per change.
        state.checkpoint_at = state.evidence;
        let due = if input.depth == 0
            && (crate::session_tools::self_update::active(input.conversation_id)
                || crate::plan_run::no_playbook_todos(input.conversation_id))
        {
            Vec::new()
        } else {
            let todos = crate::session_tools::todos_for(input.conversation_id);
            let mut gaps = crate::checkpoint::Gaps {
                uncovered: crate::checkpoint::uncovered(
                    state.brief.as_ref(),
                    &todos,
                    state.evidence,
                ),
                ..Default::default()
            };
            if let Some(drive) = state.drive.as_mut() {
                drive.note_cancelled(state.brief.as_ref(), &todos, "");
                drive.settle(&mut gaps);
                if !gaps.uncovered.is_empty() && gaps.uncovered != state.checkpoint_due {
                    drive.remind(&todos);
                }
            }
            gaps.uncovered
        };
        if !due.is_empty() && due != state.checkpoint_due {
            let gaps = crate::checkpoint::Gaps {
                uncovered: due.clone(),
                ..Default::default()
            };
            history.push(cabin_note(&format!("Checkpoint: {}", gaps.note())));
        }
        state.checkpoint_due = due;
    }
    let mut step_redirected = false;
    if let Some(note) = state.stall_tracker.take_pending_hint() {
        history.push(cabin_note(&note));
        step_redirected = true;
    }
    let calls_ran = u32::try_from(calls_len).unwrap_or(u32::MAX);
    if let Some(note) = state.turn_budget.after_steps(calls_ran) {
        if !step_redirected {
            history.push(cabin_note(&note));
            step_redirected = true;
        }
    }
    let todos_snapshot = crate::session_tools::todos_for(input.conversation_id);
    let open_todos = todos_snapshot
        .iter()
        .filter(|t| matches!(t.status.as_str(), "pending" | "in_progress"))
        .count();
    let completed_todos = todos_snapshot
        .iter()
        .filter(|t| t.status == "completed")
        .count();
    let recovery = if crate::compact::is_coding_session(input.conversation_id) {
        state.stall_tracker.note_working_round_todos(
            state.stall.compactions(),
            open_todos,
            completed_todos,
        )
    } else {
        state
            .stall_tracker
            .note_round_todos(open_todos, completed_todos)
    };
    if let Some(recovery) = recovery {
        match escalate_on_stall(
            &mut state.stall_tracker,
            recovery,
            input,
            history,
            &mut state.step_model,
        ) {
            crate::stall::RecoveryStep::Blocked(_msg) => {
                stop_with_note(history, on_event, nyx_core::FRIENDLY_BLOCKED.to_string());
                return Some(state.end(super::EndCause::StallBlocked, StopReason::MaxTurns));
            }
            step => {
                if !step_redirected {
                    history.push(cabin_note(step.message()));
                    step_redirected = true;
                }
            }
        }
    }
    match state.stall.after_step(calls_len) {
        crate::stall::Verdict::Go => {}
        crate::stall::Verdict::Redirect(note) => {
            if !step_redirected {
                history.push(cabin_note(crate::stall::redirect_for(
                    input.conversation_id,
                    note,
                )));
            }
        }
        crate::stall::Verdict::Stop => {
            stop_with_note(history, on_event, crate::stall::STOP_NOTE.into());
            return Some(state.end(super::EndCause::Stalled, StopReason::MaxTurns));
        }
    }
    if let Some(note) = state.progress.as_mut().and_then(|p| {
        p.check(
            &crate::session_tools::todos_for(input.conversation_id),
            state.evidence,
        )
    }) {
        // A status line from the app, not the model's words: it shows as a
        // thought, stays out of the saved reply and never goes back to the
        // model.
        on_event(LoopEvent::Thought(note.into()));
    }
    match state.repeats.persistent_loop_action() {
        PersistentLoopAction::Escalate => {
            let why = if state.repeats.last_suppressed_was_blocked() {
                "a repeated blocked tool loop"
            } else {
                "repeated already-fetched reads"
            };
            if !strikes::hand_off(input, history, &kept.modified_paths, why, state) {
                let dir = crate::perm::config_dir();
                let stay_local = crate::route::escalate::local_only(&dir, input.conversation_id)
                    || crate::route::action_escalate::stay_local_from_history(history);
                if stay_local {
                    let msg = state
                        .repeats
                        .honest_loop_stop_message(input.conversation_id);
                    stop_with_note(history, on_event, msg);
                    return Some(state.end(super::EndCause::RepeatCut, StopReason::EndTurn));
                }
                let current = state
                    .step_model
                    .as_deref()
                    .unwrap_or(input.model)
                    .to_string();
                if let Some(model) = crate::route::escalate::stronger_route_for_history(
                    input.conversation_id,
                    &current,
                    history,
                ) {
                    if !input.conversation_id.is_empty() {
                        crate::route::escalate::hold(input.conversation_id, &model);
                    }
                    state.step_model = Some(model);
                }
            }
        }
        PersistentLoopAction::StopHonest => {
            let msg = state
                .repeats
                .honest_loop_stop_message(input.conversation_id);
            stop_with_note(history, on_event, msg);
            return Some(state.end(super::EndCause::RepeatCut, StopReason::EndTurn));
        }
        PersistentLoopAction::None => {}
    }
    let drained_steers = input.steer.drain();
    for note in &drained_steers {
        note_steer(input, note);
        state.repeats.on_steer(note);
        crate::session_tools::reopen_steps_for_steer(input.conversation_id, note);
        state.stall_tracker.reset();
        state.strikes.reset();
        history.push(user_message(note, None));
    }
    if !drained_steers.is_empty() {
        if let Some(summary) = state.repeats.steer_context_note(input.conversation_id) {
            history.push(cabin_note(&summary));
        }
    }
    crate::compact::set_run_context(
        input.conversation_id,
        state.repeats.latest_steer(),
        state.repeats.already_read_summary(),
    );
    None
}

#[cfg(test)]
mod failed_check_ran_tests {
    use super::failed_check_ran;
    use crate::post_check::Ran;
    use crate::tools::ToolErrorKind;

    fn shell(command: &str, output: &str, kind: Option<ToolErrorKind>) -> Ran {
        Ran::new(
            "run_terminal_command",
            &serde_json::json!({ "command": command }).to_string(),
            false,
            output,
            kind,
        )
    }

    #[test]
    fn prose_and_kind_agree_on_command_not_found() {
        let prose = shell(
            "ruff check .",
            "exit 127\nbash: ruff: command not found",
            None,
        );
        let typed = shell(
            "ruff check .",
            "[not_found] Install the command or fix its path.\nexit 127\nbash: ruff: command not found",
            Some(ToolErrorKind::NotFound),
        );
        assert!(!failed_check_ran(&prose));
        assert!(!failed_check_ran(&typed));
        assert_eq!(failed_check_ran(&prose), failed_check_ran(&typed));
    }

    #[test]
    fn prose_and_kind_agree_on_a_real_check_failure() {
        let prose = shell(
            "cargo test -p app",
            "exit 101\ntest result: FAILED. 1 failed",
            None,
        );
        let typed = shell(
            "cargo test -p app",
            "exit 101\ntest result: FAILED. 1 failed",
            Some(ToolErrorKind::Other),
        );
        assert!(failed_check_ran(&prose));
        assert!(failed_check_ran(&typed));
        assert_eq!(failed_check_ran(&prose), failed_check_ran(&typed));
    }

    #[test]
    fn denied_kind_means_the_check_did_not_run() {
        let ran = shell(
            "./blocked",
            "[denied] Make the file executable or choose another command.\nexit 126\nPermission denied",
            Some(ToolErrorKind::Denied),
        );
        assert!(!failed_check_ran(&ran));
    }
}

#[cfg(test)]
mod read_repeat_guard_tests {
    use super::*;
    use crate::mcp::ResolvedMcp;
    use crate::stall::Did;
    use crate::tools::ToolErrorKind;

    fn fn_call(id: &str, name: &str, args: &str) -> FunctionCall {
        FunctionCall {
            call_id: id.into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nyx-repeats-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello world\n").unwrap();
        dir
    }

    #[test]
    fn canonical_keys_match_json_order_whitespace_and_aliases() {
        let ws = temp_ws("canon");
        let a = fn_call(
            "1",
            "tool_search",
            r#"{ "limit": 5, "query": "  find   docs " }"#,
        );
        let b = fn_call("2", "search_tool", r#"{"query":"find docs","limit":5}"#);
        assert_eq!(
            Repeats::canonical_read_key_for(&ws, &a),
            Repeats::canonical_read_key_for(&ws, &b)
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn canonical_keys_normalize_equivalent_notion_ids_and_urls() {
        let _guard = crate::mcp::set_test_classifier(|name, args| {
            let target = if name == "use_tool" {
                serde_json::from_str::<serde_json::Value>(args)
                    .ok()
                    .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string))?
            } else {
                name.to_string()
            };
            if target.starts_with("notion__") {
                return Some(ResolvedMcp {
                    target,
                    read_only: !name.contains("update") && !args.contains("update"),
                });
            }
            None
        });
        let ws = temp_ws("notion-ids");
        let raw = fn_call(
            "1",
            "notion__fetch",
            r#"{"id":"4463a07c31a28118a88fce02b488d1a3"}"#,
        );
        let dashed = fn_call(
            "2",
            "notion__fetch",
            r#"{"id":"4463a07c-31a2-8118-a88f-ce02b488d1a3"}"#,
        );
        let url = fn_call(
            "3",
            "notion__fetch",
            r#"{"id":"https://app.notion.com/p/Sample-Card-4463a07c31a28118a88fce02b488d1a3?source=copy"}"#,
        );
        let wrapped = fn_call(
            "4",
            "use_tool",
            r#"{"name":"notion__fetch","arguments":{"id":"4463a07c-31a2-8118-a88f-ce02b488d1a3"}}"#,
        );
        let k_raw = Repeats::canonical_read_key_for(&ws, &raw).expect("raw key");
        assert_eq!(
            Some(k_raw.clone()),
            Repeats::canonical_read_key_for(&ws, &dashed)
        );
        assert_eq!(
            Some(k_raw.clone()),
            Repeats::canonical_read_key_for(&ws, &url)
        );
        assert_eq!(Some(k_raw), Repeats::canonical_read_key_for(&ws, &wrapped));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn near_identical_search_queries_suppress_but_distinct_filters_do_not() {
        let _guard = crate::mcp::set_test_classifier(|name, _| {
            name.starts_with("notion__").then(|| ResolvedMcp {
                target: name.to_string(),
                read_only: true,
            })
        });
        let ws = temp_ws("fuzzy-search");
        let mut repeats = Repeats::default();
        let c1 = fn_call("1", "notion__search", r#"{"query":"the  Ready Card"}"#);
        let c2 = fn_call("2", "notion__search", r#"{"query":"ready card"}"#);
        let c3 = fn_call(
            "3",
            "notion__search",
            r#"{"query":"ready card","cursor":"page-2"}"#,
        );

        repeats.note_tool_outcome(&ws, &c1, &ToolOutput::ok("card-1 found"), Did::Looked);
        assert!(repeats.check_cached_read("s1", &ws, &c2).is_some());
        assert!(repeats.check_cached_read("s1", &ws, &c3).is_none());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn writes_session_tools_and_background_polling_are_never_cached() {
        let _guard = crate::mcp::set_test_classifier(|name, _| {
            if name == "notion__update_page" {
                return Some(ResolvedMcp {
                    target: name.to_string(),
                    read_only: false,
                });
            }
            None
        });
        let ws = temp_ws("never-cache");
        for c in [
            fn_call(
                "1",
                "write_file",
                r#"{"target_file":"a.txt","content":"x"}"#,
            ),
            fn_call("2", "todo_write", r#"{"todos":[]}"#),
            fn_call("3", "ask_user_question", r#"{"question":"ok?"}"#),
            fn_call("4", "get_command_or_subagent_output", r#"{"id":"bg-1"}"#),
            fn_call("5", "notion__update_page", r#"{"id":"abc"}"#),
        ] {
            assert!(
                Repeats::canonical_read_key_for(&ws, &c).is_none(),
                "must never cache {}",
                c.name
            );
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn invalidation_handles_file_writes_connector_writes_shell_restore_and_disk_change() {
        let _guard = crate::mcp::set_test_classifier(|name, _| match name {
            "notion__fetch" => Some(ResolvedMcp {
                target: name.into(),
                read_only: true,
            }),
            "notion__update_page" => Some(ResolvedMcp {
                target: name.into(),
                read_only: false,
            }),
            "github__get_issue" => Some(ResolvedMcp {
                target: name.into(),
                read_only: true,
            }),
            _ => None,
        });
        let ws = temp_ws("invalidate");
        let file_path = ws.join("a.txt");
        let mut r = Repeats::default();
        let read_a = fn_call("1", "read_file", r#"{"target_file":"a.txt"}"#);
        let read_notion = fn_call("2", "notion__fetch", r#"{"id":"p1"}"#);
        let read_gh = fn_call("3", "github__get_issue", r#"{"id":"10"}"#);

        tools::seen::note(Some("inv-s"), &file_path, b"hello world\n");
        r.note_tool_outcome(&ws, &read_a, &ToolOutput::ok("hello world"), Did::Looked);
        r.note_tool_outcome(
            &ws,
            &read_notion,
            &ToolOutput::ok("notion body"),
            Did::Looked,
        );
        r.note_tool_outcome(&ws, &read_gh, &ToolOutput::ok("gh body"), Did::Looked);

        // Connector write invalidates only that server.
        let upd = fn_call("4", "notion__update_page", r#"{"id":"p1"}"#);
        r.note_tool_outcome(&ws, &upd, &ToolOutput::ok("updated"), Did::Changed);
        assert!(r.check_cached_read("inv-s", &ws, &read_notion).is_none());
        assert!(r.check_cached_read("inv-s", &ws, &read_gh).is_some());

        // External disk fingerprint change invalidates file read via tools::seen.
        std::fs::write(&file_path, "changed on disk\n").unwrap();
        assert!(r.check_cached_read("inv-s", &ws, &read_a).is_none());

        // Restore point clears all cached reads.
        r.note_tool_outcome(&ws, &read_gh, &ToolOutput::ok("gh body"), Did::Looked);
        let restore = fn_call("5", "restore_point", r#"{}"#);
        r.note_tool_outcome(&ws, &restore, &ToolOutput::ok("restored"), Did::Changed);
        assert!(!r.has_cached_reads());

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn transient_failed_read_retries_once_then_suppresses() {
        let ws = temp_ws("transient");
        let mut r = Repeats::default();
        let c = fn_call("1", "read_file", r#"{"target_file":"a.txt"}"#);
        let mut transient = ToolOutput::err("timeout");
        transient.error_kind = Some(ToolErrorKind::Transient);
        r.note_tool_outcome(&ws, &c, &transient, Did::Nothing);
        assert!(
            r.check_cached_read("t1", &ws, &c).is_none(),
            "first transient failure allows one retry"
        );
        r.note_tool_outcome(&ws, &c, &transient, Did::Nothing);
        let blocked = r
            .check_cached_read("t1", &ws, &c)
            .expect("second failure suppresses");
        assert!(blocked.failed);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn runs_are_isolated_and_alternating_loops_escalate_then_stop() {
        let ws = temp_ws("alt-loop");
        let mut r1 = Repeats::default();
        let r2 = Repeats::default();
        let a = fn_call("1", "read_file", r#"{"target_file":"a.txt"}"#);
        let b = fn_call("2", "list_dir", r#"{"path":"."}"#);

        r1.note_tool_outcome(&ws, &a, &ToolOutput::ok("file a"), Did::Looked);
        r1.note_tool_outcome(&ws, &b, &ToolOutput::ok("dir ."), Did::Looked);
        assert!(!r2.has_cached_reads(), "separate run must not share cache");

        // Alternating A, B, A hits 3 suppressed repeats -> Escalate.
        assert!(r1.check_cached_read("iso", &ws, &a).is_some());
        assert_eq!(r1.persistent_loop_action(), PersistentLoopAction::None);
        assert!(r1.check_cached_read("iso", &ws, &b).is_some());
        assert_eq!(r1.persistent_loop_action(), PersistentLoopAction::None);
        assert!(r1.check_cached_read("iso", &ws, &a).is_some());
        assert_eq!(r1.persistent_loop_action(), PersistentLoopAction::Escalate);

        // Two more suppressed repeats -> StopHonest.
        assert!(r1.check_cached_read("iso", &ws, &b).is_some());
        assert_eq!(r1.persistent_loop_action(), PersistentLoopAction::None);
        assert!(r1.check_cached_read("iso", &ws, &a).is_some());
        assert_eq!(
            r1.persistent_loop_action(),
            PersistentLoopAction::StopHonest
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn volatile_status_reads_are_never_cached() {
        let _guard = crate::mcp::set_test_classifier(|name, _| match name {
            "notion__get_session_status" | "notion__fetch" => Some(ResolvedMcp {
                target: name.into(),
                read_only: true,
            }),
            _ => None,
        });
        let ws = temp_ws("volatile-status");
        let mut r = Repeats::default();

        for (i, (name, args)) in [
            ("print3d_status", r#"{}"#),
            ("print3d_printers", r#"{}"#),
            ("print3d_preflight", r#"{"file":"benchy.3mf"}"#),
            ("home_get_state", r#"{"entity_id":"light.desk"}"#),
            ("local_ai_status", r#"{}"#),
            ("models_check", r#"{}"#),
            ("cad_status", r#"{}"#),
            ("pulse_read", r#"{}"#),
            ("notion__get_session_status", r#"{"id":"s1"}"#),
            (
                "use_tool",
                r#"{"name":"notion__get_session_status","arguments":{"id":"s1"}}"#,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let call = fn_call(&format!("v-{i}"), name, args);
            assert!(
                Repeats::canonical_read_key_for(&ws, &call).is_none(),
                "must never cache live status read {name}"
            );
            r.note_tool_outcome(&ws, &call, &ToolOutput::ok("live status"), Did::Looked);
            assert!(
                r.check_cached_read("vol-s", &ws, &call).is_none(),
                "subsequent live status read {name} must still execute fresh"
            );
        }

        // Static reads remain cached and suppressed on repeat.
        let file_read = fn_call("s-1", "read_file", r#"{"target_file":"card.md"}"#);
        let notion_fetch = fn_call("s-2", "notion__fetch", r#"{"id":"p1"}"#);
        r.note_tool_outcome(&ws, &file_read, &ToolOutput::ok("card body"), Did::Looked);
        r.note_tool_outcome(
            &ws,
            &notion_fetch,
            &ToolOutput::ok("page body"),
            Did::Looked,
        );
        assert!(r.check_cached_read("vol-s", &ws, &file_read).is_some());
        assert!(r.check_cached_read("vol-s", &ws, &notion_fetch).is_some());

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn nonexistent_file_read_injects_hint_before_counting_and_stop_message_is_honest() {
        let ws = temp_ws("missing-hint");
        let mut r = Repeats::default();
        let read_missing = fn_call("m-1", "read_file", r#"{"target_file":"placeholder.txt"}"#);
        let not_found = ToolOutput::err_kind(
            "read placeholder.txt: No such file or directory",
            ToolErrorKind::NotFound,
            "Check the path or create the file.",
        );

        r.note_tool_outcome(&ws, &read_missing, &not_found, Did::Nothing);
        r.note_tool_outcome(&ws, &read_missing, &not_found, Did::Nothing);

        // First suppressed repeat injects the corrective hint without counting toward escalation.
        let hinted = r
            .check_cached_read("miss-s", &ws, &read_missing)
            .expect("first repeat should return corrective hint");
        assert!(hinted.failed);
        assert!(
            hinted.text.contains("does not exist on disk"),
            "{}",
            hinted.text
        );
        assert!(hinted.text.contains("placeholder.txt"), "{}", hinted.text);
        assert_eq!(r.suppressed_since_progress, 0);
        assert_eq!(r.persistent_loop_action(), PersistentLoopAction::None);

        // Subsequent repeats count toward escalation and mark the cause as blocked/missing-file.
        for _ in 0..2 {
            let blocked = r
                .check_cached_read("miss-s", &ws, &read_missing)
                .expect("subsequent repeat blocked");
            assert!(blocked.failed);
            assert!(r.last_suppressed_was_blocked());
            assert_eq!(r.persistent_loop_action(), PersistentLoopAction::None);
        }
        let third = r
            .check_cached_read("miss-s", &ws, &read_missing)
            .expect("third counted repeat escalates");
        assert!(third.failed);
        assert_eq!(r.persistent_loop_action(), PersistentLoopAction::Escalate);
        assert!(r.last_suppressed_was_blocked());
        assert!(
            r.honest_loop_stop_message("miss-s")
                .contains("blocked or missing-file tool call"),
            "{}",
            r.honest_loop_stop_message("miss-s")
        );

        // After real progress and an already-fetched repeat, stop message describes cached reads.
        let real = fn_call("r-1", "read_file", r#"{"target_file":"a.txt"}"#);
        r.note_tool_outcome(&ws, &real, &ToolOutput::ok("hello"), Did::Looked);
        let write = fn_call(
            "w-1",
            "write_file",
            r#"{"target_file":"a.txt","content":"updated"}"#,
        );
        r.note_tool_outcome(&ws, &write, &ToolOutput::ok("wrote"), Did::Changed);
        assert!(!r.last_suppressed_was_blocked());
        r.note_tool_outcome(&ws, &real, &ToolOutput::ok("updated"), Did::Looked);
        assert!(r.check_cached_read("miss-s", &ws, &real).is_some());
        assert!(!r.last_suppressed_was_blocked());
        assert!(
            r.honest_loop_stop_message("miss-s")
                .contains("already-fetched read"),
            "{}",
            r.honest_loop_stop_message("miss-s")
        );

        let _ = std::fs::remove_dir_all(&ws);
    }
}
