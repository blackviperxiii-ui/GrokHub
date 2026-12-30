//! Completion drive: a run does not end while its goal checklist (the
//! session's `todo_write` list) has open items. When the model stops calling
//! tools, [`Drive::check`] names what is left and the loop goes on. An item
//! marked completed this run counts only once a real tool result exists.
//! A model that stops again and again without progress ends with the open
//! items named as blocked. A checklist left open by an earlier run drives
//! nothing until this run changes it, so it can't take over an unrelated ask.
//! An item seen open or cancelled at one stop counts as completed at a later
//! stop only when a tool result ran in between, so a run can't flip a blocked
//! item to done on its say-so. Swapping in new items without finishing any
//! counts as a re-plan, the same as stopping with nothing new.

use crate::brain::Brief;
use crate::checkpoint::{Dropped, Gaps};
use crate::session_tools::TodoItem;

/// Re-plans in a row (a stop with no new tool result and the same open items,
/// or new items added with none finished) before the run ends with the open
/// items named as blocked.
pub const STALL_LIMIT: u32 = 3;

/// Times one run is sent back over what its Brief asks of it (done items, a
/// findings card), counted however much tool work follows each one, so a
/// list that does not fit the ask cannot hold the run open.
pub const RUBRIC_LIMIT: u32 = 3;

/// Tools that change the checklist or the session, not the task.
const SESSION_TOOLS: &[&str] = &[
    "todo_write",
    "ask_user_question",
    "report_findings",
    "preference",
];

pub fn is_session_tool(name: &str) -> bool {
    SESSION_TOOLS.contains(&name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing open: the run may end.
    End,
    /// Send this note as a user message and keep going.
    Push(String),
    /// No progress after [`STALL_LIMIT`] pushes: end, saying this.
    Blocked(String),
}

pub struct Drive {
    /// The checklist as the run found it.
    start: Vec<TodoItem>,
    /// Items (id and text) completed before this run, so a "continue"
    /// keeps earlier work but a replaced list reusing an id does not.
    done_at_start: Vec<(String, String)>,
    last_left: Vec<String>,
    evidence_at_push: usize,
    stalls: u32,
    /// Ids seen pending, in progress or cancelled at an earlier stop, with the
    /// evidence count then. Completing one needs a tool result after that.
    unresolved_at: Vec<(String, usize)>,
    /// Ids completed (with proof) or cancelled at the last stop.
    resolved: Vec<String>,
    /// The person said go on ("continue"): the checklist the earlier run
    /// left open is this run's work, so it drives from the first stop.
    resumed: bool,
    /// Sends over the Brief so far, against [`RUBRIC_LIMIT`].
    rubric_pushes: u32,
    /// Done items the run dropped by cancelling them.
    dropped: Dropped,
    /// Rows already cancelled when the first reminder about the Brief went
    /// out; `None` before any.
    cancelled_before: Option<Vec<(String, String)>>,
}

impl Drive {
    pub fn new(start: &[TodoItem]) -> Self {
        Self {
            start: start.to_vec(),
            done_at_start: start
                .iter()
                .filter(|t| t.status == "completed")
                .map(|t| (t.id.clone(), t.content.clone()))
                .collect(),
            last_left: Vec::new(),
            evidence_at_push: 0,
            stalls: 0,
            unresolved_at: Vec::new(),
            resolved: Vec::new(),
            resumed: false,
            rubric_pushes: 0,
            dropped: Dropped::default(),
            cancelled_before: None,
        }
    }

    /// A run for "continue" (or another go-on): the earlier run's open items
    /// drive it even before it touches the list, so a reply that only says
    /// what it will do next doesn't end the turn.
    pub fn resumed(start: &[TodoItem]) -> Self {
        Self {
            resumed: true,
            ..Self::new(start)
        }
    }

    /// The run hasn't changed the list it found, and wasn't told to go on with it.
    fn untouched(&self, now: &[TodoItem]) -> bool {
        !self.resumed && now == self.start.as_slice()
    }

    /// Notes the Brief's done items this run cancelled. `reply` is the
    /// reply being checked, or empty mid-run.
    pub fn note_cancelled(&mut self, brief: Option<&Brief>, now: &[TodoItem], reply: &str) {
        if self.dropped.all {
            return;
        }
        let is_new = |t: &TodoItem| {
            t.status == "cancelled"
                && t.order.is_none()
                && t.worker.is_none()
                && !self
                    .start
                    .iter()
                    .any(|s| s.status == "cancelled" && s.id == t.id && s.content == t.content)
        };
        let cancelled: Vec<&TodoItem> = now.iter().filter(|t| is_new(t)).collect();
        let reminded = self.cancelled_before.as_ref().is_some_and(|before| {
            cancelled.iter().any(|t| {
                !before
                    .iter()
                    .any(|(id, content)| *id == t.id && *content == t.content)
            })
        });
        self.dropped = Dropped::of(brief, &cancelled, reply, reminded);
    }

    /// The done items this run dropped.
    pub fn dropped(&self) -> &Dropped {
        &self.dropped
    }

    /// Takes what the run dropped off what it still owes.
    pub fn settle(&self, gaps: &mut Gaps) {
        gaps.uncovered.retain(|item| !self.dropped.covers(item));
        if self.dropped.all {
            gaps.findings = false;
        }
    }

    /// Whether a reminder about the Brief has gone out this run.
    pub fn rubric_pressed(&self) -> bool {
        self.cancelled_before.is_some()
    }

    /// Notes a send-back over the Brief's done list, so rows cancelled after
    /// it read as an answer to that list.
    pub fn remind(&mut self, now: &[TodoItem]) {
        self.cancelled_before.get_or_insert_with(|| {
            now.iter()
                .filter(|t| t.status == "cancelled")
                .map(|t| (t.id.clone(), t.content.clone()))
                .collect()
        });
    }

    /// `now` is the checklist as the model left it; `evidence` counts tool
    /// calls (not [`is_session_tool`]) that ran without failing this run.
    #[cfg(test)]
    pub fn check(&mut self, now: &[TodoItem], evidence: usize) -> Verdict {
        self.check_with(now, evidence, &Gaps::default())
    }

    /// Pending or in-progress ids this run changed. An untouched list is empty,
    /// the same rule [`Drive::check_with`] uses so an earlier checklist cannot
    /// take over the next ask.
    pub fn open_ids(&self, now: &[TodoItem]) -> Vec<String> {
        if self.untouched(now) {
            return Vec::new();
        }
        now.iter()
            .filter(|item| matches!(item.status.as_str(), "pending" | "in_progress"))
            .map(|item| item.id.clone())
            .collect()
    }

    /// [`Drive::check`] plus what the run still owes beyond its checklist
    /// ([`crate::checkpoint`]): an unchecked change, the Brief's done items, a backup.
    pub fn check_with(&mut self, now: &[TodoItem], evidence: usize, gaps: &Gaps) -> Verdict {
        let untouched = self.untouched(now);
        let open: Vec<&TodoItem> = if untouched {
            Vec::new()
        } else {
            now.iter()
                .filter(|t| matches!(t.status.as_str(), "pending" | "in_progress"))
                .collect()
        };
        let unproven: Vec<&TodoItem> = if untouched {
            Vec::new()
        } else {
            now.iter()
                .filter(|t| {
                    t.status == "completed"
                        && !self
                            .done_at_start
                            .iter()
                            .any(|(id, content)| *id == t.id && *content == t.content)
                        && (evidence == 0
                            || self
                                .unresolved_at
                                .iter()
                                .any(|(id, seen)| *id == t.id && evidence <= *seen))
                })
                .collect()
        };
        if !untouched {
            // A completion pushed back as unproven also needs a result after this stop.
            for t in now
                .iter()
                .filter(|t| matches!(t.status.as_str(), "pending" | "in_progress" | "cancelled"))
                .chain(unproven.iter().copied())
            {
                match self.unresolved_at.iter_mut().find(|(id, _)| *id == t.id) {
                    Some(row) => row.1 = evidence,
                    None => self.unresolved_at.push((t.id.clone(), evidence)),
                }
            }
        }
        let resolved: Vec<String> = now
            .iter()
            .filter(|t| matches!(t.status.as_str(), "completed" | "cancelled"))
            .filter(|t| !unproven.iter().any(|u| u.id == t.id))
            .map(|t| t.id.clone())
            .collect();
        let finished_any = resolved.iter().any(|id| !self.resolved.contains(id));
        self.resolved = resolved;
        if open.is_empty() && unproven.is_empty() && gaps.is_empty() {
            return Verdict::End;
        }
        let only_rubric = open.is_empty()
            && unproven.is_empty()
            && gaps.unchecked.is_empty()
            && gaps.unbacked.is_none();
        let mut left: Vec<String> = open
            .iter()
            .chain(unproven.iter())
            .map(|t| t.id.clone())
            .collect();
        left.extend(gaps.keys());
        let stalled = left == self.last_left && evidence == self.evidence_at_push;
        // New items with none finished since the last stop: the plan churned.
        let churned = !self.last_left.is_empty()
            && !finished_any
            && left.iter().any(|id| !self.last_left.contains(id));
        if stalled || churned {
            self.stalls += 1;
        } else {
            self.stalls = 0;
        }
        self.last_left = left;
        self.evidence_at_push = evidence;
        if self.stalls >= STALL_LIMIT {
            let mut names: Vec<String> = open
                .iter()
                .chain(unproven.iter())
                .map(|t| format!("\"{}\"", t.content))
                .collect();
            names.extend(gaps.names());
            return Verdict::Blocked(format!(
                "Not done: {} {} still open. I stopped after {STALL_LIMIT} re-plans without progress, so none of it is marked done. \
If this needs something {product} can't do yet, I can note it as a feature request instead.",
                names.join(", "),
                if names.len() == 1 { "is" } else { "are" }, product = nyx_core::brand::product_name()
            ));
        }
        if only_rubric && self.rubric_pushes >= RUBRIC_LIMIT {
            let names = gaps.names();
            return Verdict::Blocked(format!(
                "Not done: {} {} still open. I stopped after asking for {} {RUBRIC_LIMIT} times, so none of it is marked done.",
                names.join(", "),
                if names.len() == 1 { "is" } else { "are" },
                if names.len() == 1 { "it" } else { "them" },
            ));
        }
        if !gaps.uncovered.is_empty() || gaps.findings {
            self.remind(now);
        }
        if only_rubric {
            self.rubric_pushes += 1;
        }
        let mut note = String::new();
        if self.stalls > 0 {
            let first = open
                .first()
                .or(unproven.first())
                .map(|t| t.content.clone())
                .or_else(|| gaps.names().into_iter().next())
                .unwrap_or_default();
            let first = first.trim_matches('"');
            note.push_str(&format!(
                "You stopped again without progress. Take a different approach for \"{first}\" (another tool, another route or a smaller sub-step), or mark it cancelled with the reason. \
If {product} has no way to do it, mark it cancelled, say so once in plain words and offer a next step. Don't add checklist items for tools the ask doesn't need. ", product = nyx_core::brand::product_name()
            ));
        }
        if !open.is_empty() {
            note.push_str(&format!(
                "Not done yet: {}. Continue with the next open item. Mark an item completed only after a tool result shows it. If one is truly blocked (a hard step was refused, hardware or access is missing, or every approach failed), mark it cancelled and say why.",
                list(open.iter().copied())
            ));
        }
        if !unproven.is_empty() {
            if !open.is_empty() {
                note.push(' ');
            }
            note.push_str(&format!(
                "Marked completed without any check this run: {}. Run a check that shows each one before you finish.",
                list(unproven.iter().copied())
            ));
        }
        if !gaps.is_empty() {
            if !open.is_empty() || !unproven.is_empty() {
                note.push(' ');
            }
            note.push_str(&gaps.note());
        }
        Verdict::Push(note)
    }
}

/// The app's note, once per run, when a change request's reply claims the
/// work is done but [`unbacked_done`] finds nothing ran: the model gets one
/// more step to do it or say it isn't done.
pub const UNBACKED_DONE_NOTE: &str = "You said this is done, but no tool ran this turn to make or check the change. Do it now and check the result with a tool, or say plainly that it isn't done and why.";

/// Status line when a reply repeats an unbacked announcement after already
/// being reminded once.
pub const UNBACKED_ANNOUNCED_LINE: &str =
    "Nothing ran this turn: no tool was called to do what was announced.";

/// One automatic repair, once, when that status line would fire again and the
/// goal is still unfinished. The model is told to call a tool and nothing else.
pub const ANNOUNCED_REPAIR_NOTE: &str =
    "Make the tool call now. Reply with the tool call only, no text.";

/// Cabin note when a tool fails and the model immediately asks the user a
/// question instead of retrying or using another tool.
pub const HANDBACK_NOTE: &str =
    "A tool failed. Retry it, use another tool, or use what the card and chat already show. Don't ask the user for what you can get.";

/// Present-progressive verbs that announce an action currently being started
/// when paired with no tool call in that same model step.
const PRESENT_ACTION_VERBS: &[(&str, &str)] = &[
    ("rerunning", "rerun it"),
    ("re-running", "rerun it"),
    ("running", "run it"),
    ("scanning", "scan it"),
    ("checking", "check it"),
    ("moving", "move it"),
    ("deleting", "delete it"),
    ("fixing", "fix it"),
    ("trying", "try again"),
    ("retrying", "retry it"),
    ("reloading", "reload it"),
    ("searching", "search for it"),
    ("looking", "look into it"),
];

/// Action verbs following `"let me"`, `"i'll"`, `"i will"`, `"i'm going to"`,
/// or `"on it"`.
const INTENT_ACTION_VERBS: &[(&str, &str)] = &[
    ("rerun", "rerun it"),
    ("re-run", "rerun it"),
    ("rescan", "rescan it"),
    ("run", "run it"),
    ("scan", "scan it"),
    ("check", "check it"),
    ("move", "move it"),
    ("delete", "delete it"),
    ("fix", "fix it"),
    ("try", "try again"),
    ("retry", "retry it"),
    ("reload", "reload it"),
    ("read", "read it"),
    ("look", "look into it"),
    ("search", "search for it"),
    ("test", "test it"),
    ("inspect", "inspect it"),
    ("open", "open it"),
    ("fetch", "fetch it"),
    ("get", "get it"),
    ("list", "list it"),
    ("find", "find it"),
    ("do", "do it"),
    ("work", "work on it"),
    ("finish", "finish it"),
    ("build", "build it"),
    ("create", "create it"),
    ("start", "start it"),
    ("implement", "implement it"),
    ("complete", "complete it"),
    ("handle", "handle it"),
];

const NON_ANNOUNCEMENT_PREV: &[&str] = &[
    "was", "were", "been", "being", "without", "instead", "after", "before", "if", "whether",
    "unless", "would", "finished", "done", "stopped",
];

const GERUND_LINKING: &[&str] = &[
    "is", "are", "was", "were", "can", "cannot", "takes", "helps",
];

const ACK_PREFIXES: &[&str] = &[
    "fair",
    "ok",
    "okay",
    "sure",
    "alright",
    "yes",
    "yep",
    "right",
    "understood",
];

fn has_negator(words: &[&str], at: usize) -> bool {
    words[..at]
        .iter()
        .any(|w| NEGATORS.contains(w) || w.ends_with("n't") || NON_ANNOUNCEMENT_PREV.contains(w))
}

fn match_announced_clause(clause: &str) -> Option<&'static str> {
    let words = words_of(clause);
    if words.is_empty() {
        return None;
    }
    let has_timing = words.iter().any(|w| matches!(*w, "now" | "again"));

    for (at, word) in words.iter().enumerate() {
        if has_negator(&words, at) {
            continue;
        }
        if let Some((_, phrase)) = PRESENT_ACTION_VERBS.iter().find(|(v, _)| v == word) {
            let first_person = at > 0
                && (matches!(words[at - 1], "i'm" | "im" | "we're")
                    || (at >= 2
                        && matches!(words[at - 1], "just" | "now" | "currently")
                        && matches!(words[at - 2], "i'm" | "im" | "we're" | "am" | "are"))
                    || (at >= 2
                        && matches!((words[at - 2], words[at - 1]), ("i", "am") | ("we", "are"))));
            let fragment_start = (at == 0 || (at == 1 && ACK_PREFIXES.contains(&words[0])))
                && !words[at + 1..]
                    .iter()
                    .any(|tail| GERUND_LINKING.contains(tail));
            if first_person || fragment_start || has_timing {
                return Some(*phrase);
            }
        }
    }

    // `"let me <verb>"`, `"i'll <verb>"`, `"i will <verb>"`, `"i'm going to <verb>"`, `"on it ..."`
    for at in 0..words.len() {
        if has_negator(&words, at) {
            continue;
        }
        let rest_start = if words[at..].starts_with(&["i'm", "going", "to"])
            || words[at..].starts_with(&["im", "going", "to"])
            || words[at..].starts_with(&["we're", "going", "to"])
        {
            Some(at + 3)
        } else if words[at..].starts_with(&["let", "me"])
            || words[at..].starts_with(&["i", "will"])
            || words[at..].starts_with(&["we", "will"])
            || words[at..].starts_with(&["on", "it"])
        {
            Some(at + 2)
        } else if matches!(words[at], "i'll" | "we'll") {
            Some(at + 1)
        } else {
            None
        };
        let Some(next) = rest_start else {
            continue;
        };
        if words[at..].starts_with(&["on", "it"]) && (next == words.len() || has_timing) {
            return Some("handle it");
        }
        if let Some(verb) = words.get(next) {
            if let Some((_, phrase)) = INTENT_ACTION_VERBS.iter().find(|(v, _)| v == verb) {
                return Some(*phrase);
            }
        }
        if has_timing && words.get(next).is_some() {
            return Some("do that");
        }
    }
    None
}

/// Catches present-progressive or near-future action announcements (`"Rerunning
/// the scan now"`, `"Let me run it again"`, `"I'll rescan"`) when no tool ran
/// in that step (`ran_this_step == false`). Past tense (`"I reran it"`) and
/// statements backed by a tool call return `None`.
pub fn announced_not_done(reply: &str, ran_this_step: bool) -> Option<&'static str> {
    if ran_this_step || reply.trim().is_empty() || nyx_core::recap::split_recap(reply).is_some() {
        return None;
    }
    let text = reply
        .to_lowercase()
        .replace('\u{2019}', "'")
        .replace(" - ", " — ");
    for sentence in sentences(&text) {
        let bare = sentence.trim_end_matches(['*', '_', ')', '"', '\'', '`']);
        let clauses: Vec<&str> = bare.split([',', ';', ':', '—', '–']).collect();
        let said = if bare.ends_with('?') {
            clauses
                .iter()
                .position(|clause| asks(clause))
                .unwrap_or(clauses.len().saturating_sub(1))
        } else {
            clauses.len()
        };
        for clause in &clauses[..said] {
            if let Some(phrase) = match_announced_clause(clause) {
                return Some(phrase);
            }
        }
    }
    None
}

/// True when the reply ends with or poses a question asking the user to supply
/// files/info after a failed tool call (`"Which files do you mean?"`).
pub fn is_handback_question(reply: &str) -> bool {
    let text = reply
        .to_lowercase()
        .replace('\u{2019}', "'")
        .replace(" - ", " — ");
    sentences(&text).into_iter().any(|sentence| {
        let bare = sentence.trim_end_matches(['*', '_', ')', '"', '\'', '`']);
        bare.ends_with('?')
            && bare
                .split([',', ';', ':', '—', '–'])
                .any(|clause| asks(clause.trim()))
    })
}

/// Literal hand-back phrases after a missed `tool_search` / `search_tool` naming
/// a configured MCP server.
pub fn asks_for_manual_mcp_action(reply: &str) -> bool {
    let text = reply.to_lowercase().replace('\u{2019}', "'");
    [
        "paste the",
        "start a fresh chat",
        "start a new chat",
        "toggle the connector",
        "reconnect it",
        "restart the app",
        "sign in again",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

/// True when the user pushes back on an incomplete/non-responsive reply.
pub fn is_pushback(text: &str) -> bool {
    let low = text.to_lowercase().replace('\u{2019}', "'");
    [
        "you gave me the card",
        "you still aren't",
        "that's not it",
        "still not done",
    ]
    .iter()
    .any(|phrase| low.contains(phrase))
}

/// Phrases that claim nothing further is required (a completion claim even
/// when tools already ran).
const NO_FURTHER_ACTION: &[&str] = &[
    "no further action is needed",
    "no further action needed",
    "nothing further to do",
    "no further action is required",
    "no further action required",
];

/// True when the reply claims the work is finished (including "no further
/// action is needed"). Used by [`unbacked_done`] and by a terminal
/// [`Verdict::Blocked`] so a false "The task is done!" draft is dropped.
pub fn claims_completion(reply: &str) -> bool {
    let text = reply.to_lowercase();
    if NO_FURTHER_ACTION.iter().any(|p| text.contains(p)) {
        return true;
    }
    // Legitimate no-ops are not completion claims for a blocked turn either
    // when they are the whole story — but "done" / "fixed" still are.
    reply_claims_done(reply)
}

/// The line a change request's reply gets when it claims the work is done
/// but no tool ran this run: nothing backs the claim, so the turn says so.
pub fn unbacked_done(reply: &str, evidence: usize) -> Option<&'static str> {
    // A Finished recap sums up earlier turns' work, and the line would also
    // break the recap card. A reply that says nothing needed doing claims
    // no change at all.
    if evidence > 0 || nyx_core::recap::split_recap(reply).is_some() {
        return None;
    }
    let text = reply.to_lowercase();
    if [
        "no fix needed",
        "no fix is needed",
        "nothing to fix",
        "no change needed",
        "no changes needed",
        "nothing needed",
        "no action needed",
    ]
    .iter()
    .any(|p| text.contains(p))
    {
        return None;
    }
    if NO_FURTHER_ACTION.iter().any(|p| text.contains(p)) {
        return Some(
            "That isn't done yet: nothing ran this turn to make or check the change.",
        );
    }
    reply_claims_done(reply)
        .then_some("That isn't done yet: nothing ran this turn to make or check the change.")
}

/// Only a statement claims: a question asks, and "it isn't done" or
/// "nothing was updated" says the opposite.
fn reply_claims_done(reply: &str) -> bool {
    let text = reply
        .to_lowercase()
        .replace('\u{2019}', "'")
        .replace(" - ", " — ");
    sentences(&text).into_iter().any(|sentence| {
        // `**Which file?**` asks too.
        let bare = sentence.trim_end_matches(['*', '_', ')', '"', '\'', '`']);
        let clauses: Vec<&str> = bare.split([',', ';', ':', '—', '–']).collect();
        // A question's asking part claims nothing, but what comes before it
        // does: `Fixed it, want me to commit?` says it is fixed.
        let said = if bare.ends_with('?') {
            clauses
                .iter()
                .position(|clause| asks(clause))
                .unwrap_or(clauses.len() - 1)
        } else {
            clauses.len()
        };
        clauses[..said].iter().any(|clause| {
            let words = words_of(clause);
            (0..words.len()).any(|at| {
                CLAIMS.iter().any(|claim| words[at..].starts_with(claim))
                    && !words[..at]
                        .iter()
                        .any(|w| NEGATORS.contains(w) || w.ends_with("n't"))
            })
        })
    })
}

/// Words that, earlier in a clause, turn its claim around: `I couldn't get
/// it fixed`, `None of the files were updated`.
const NEGATORS: &[&str] = &["not", "never", "nothing", "no", "none", "nobody", "unable"];

/// Words a clause opens with when it asks.
const QUESTION_WORDS: &[&str] = &[
    "what", "which", "who", "whom", "whose", "when", "where", "why", "how", "is", "are", "am",
    "was", "were", "do", "does", "did", "can", "could", "should", "shall", "will", "would", "may",
    "might", "must", "have", "has", "had", "want", "anything", "any",
];

/// `clause` opens with a question word: `want me to commit it?`.
fn asks(clause: &str) -> bool {
    words_of(clause)
        .first()
        .is_some_and(|w| QUESTION_WORDS.contains(w))
}

/// `clause`'s words, letters and digits with their apostrophes.
fn words_of(clause: &str) -> Vec<&str> {
    clause
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

/// The words that claim a change is made.
const CLAIMS: &[&[&str]] = &[
    &["done"],
    &["updated"],
    &["fixed"],
    &["completed"],
    &["finished"],
    &["all", "set"],
    &["error", "gone"],
    &["error", "is", "gone"],
    &["works", "again"],
    &["it", "works", "now"],
];

/// `text`'s sentences, trimmed, each with its end mark: cut at `.`, `!` or
/// `?` before a space or the end, and at line ends. A dot inside a word
/// (`app.toml`) ends nothing.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let ends = c == '\n'
            || (matches!(c, '.' | '!' | '?')
                && chars.peek().is_none_or(|(_, n)| n.is_whitespace()));
        if ends {
            let end = if c == '\n' { i } else { i + c.len_utf8() };
            out.push(text[start..end].trim());
            start = i + c.len_utf8();
        }
    }
    out.push(text[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

fn list<'a>(items: impl Iterator<Item = &'a TodoItem>) -> String {
    items
        .map(|t| format!("\"{}\"", t.content))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, status: &str) -> TodoItem {
        TodoItem {
            id: id.into(),
            content: format!("check {id}"),
            status: status.into(),
            ..TodoItem::default()
        }
    }

    #[test]
    fn open_items_are_pushed_and_a_covered_list_ends() {
        let mut drive = Drive::new(&[]);
        let now = [
            item("a", "completed"),
            item("b", "pending"),
            item("c", "in_progress"),
        ];
        assert_eq!(
            drive.check(&now, 2),
            Verdict::Push("Not done yet: \"check b\", \"check c\". Continue with the next open item. Mark an item completed only after a tool result shows it. If one is truly blocked (a hard step was refused, hardware or access is missing, or every approach failed), mark it cancelled and say why.".into())
        );
        let now = [
            item("a", "completed"),
            item("b", "completed"),
            item("c", "cancelled"),
        ];
        assert_eq!(drive.check(&now, 4), Verdict::End);
    }

    #[test]
    fn completed_without_a_tool_result_is_not_done() {
        let mut drive = Drive::new(&[item("old", "completed")]);
        let now = [item("old", "completed"), item("new", "completed")];
        assert_eq!(
            drive.check(&now, 0),
            Verdict::Push("Marked completed without any check this run: \"check new\". Run a check that shows each one before you finish.".into())
        );
        assert_eq!(drive.check(&now, 1), Verdict::End);
        // Work finished in an earlier run needs no new check.
        assert_eq!(
            Drive::new(&[item("old", "completed")]).check(&[item("old", "completed")], 0),
            Verdict::End
        );
        // A replaced list that reuses an id for new work needs a check.
        let reused = TodoItem {
            id: "old".into(),
            content: "firewall".into(),
            status: "completed".into(),
            ..TodoItem::default()
        };
        assert_eq!(
            Drive::new(&[item("old", "completed")]).check(&[reused], 0),
            Verdict::Push("Marked completed without any check this run: \"firewall\". Run a check that shows each one before you finish.".into())
        );
    }

    #[test]
    fn continue_picks_up_the_earlier_open_checklist_and_acts() {
        let earlier = [item("a", "completed"), item("b", "pending")];
        // The run only said what it would do: the open item sends it back.
        assert_eq!(
            Drive::resumed(&earlier).check(&earlier, 0),
            Verdict::Push("Not done yet: \"check b\". Continue with the next open item. Mark an item completed only after a tool result shows it. If one is truly blocked (a hard step was refused, hardware or access is missing, or every approach failed), mark it cancelled and say why.".into())
        );
        // Earlier work stays done, and finishing the rest ends the run.
        let finished = [item("a", "completed"), item("b", "completed")];
        let mut drive = Drive::resumed(&earlier);
        assert!(matches!(drive.check(&earlier, 0), Verdict::Push(_)));
        assert_eq!(drive.check(&finished, 1), Verdict::End);
    }

    #[test]
    fn a_checklist_left_open_by_an_earlier_run_does_not_drive_a_new_ask() {
        let earlier = [item("a", "completed"), item("b", "pending")];
        // The new run never touches the list: it ends, with no evidence needed.
        assert_eq!(Drive::new(&earlier).check(&earlier, 0), Verdict::End);
        // Once the run works the list, its open items drive it again.
        let worked = [item("a", "completed"), item("b", "in_progress")];
        assert_eq!(
            Drive::new(&earlier).check(&worked, 1),
            Verdict::Push("Not done yet: \"check b\". Continue with the next open item. Mark an item completed only after a tool result shows it. If one is truly blocked (a hard step was refused, hardware or access is missing, or every approach failed), mark it cancelled and say why.".into())
        );
    }

    #[test]
    fn stopping_without_progress_replans_then_ends_blocked() {
        let mut drive = Drive::new(&[]);
        let now = [item("ports", "pending")];
        assert!(matches!(drive.check(&now, 1), Verdict::Push(n) if n.starts_with("Not done yet")));
        for _ in 0..STALL_LIMIT - 1 {
            assert!(
                matches!(drive.check(&now, 1), Verdict::Push(n) if n.starts_with("You stopped again without progress. Take a different approach for \"check ports\""))
            );
        }
        assert_eq!(
            drive.check(&now, 1),
            Verdict::Blocked("Not done: \"check ports\" is still open. I stopped after 3 re-plans without progress, so none of it is marked done. If this needs something Nyx Agent can't do yet, I can note it as a feature request instead.".into())
        );
    }

    #[test]
    fn an_item_seen_open_needs_a_new_tool_result_to_count_as_completed() {
        let mut drive = Drive::new(&[]);
        assert!(matches!(
            drive.check(&[item("pulse", "pending")], 2),
            Verdict::Push(_)
        ));
        // Earlier tool work doesn't back a completion made with no new result.
        assert!(matches!(
            drive.check(&[item("pulse", "completed")], 2),
            Verdict::Push(n) if n.ends_with("Marked completed without any check this run: \"check pulse\". Run a check that shows each one before you finish.")
        ));
        assert_eq!(drive.check(&[item("pulse", "completed")], 3), Verdict::End);
    }

    #[test]
    fn a_cancelled_item_cannot_flip_to_completed_without_a_new_tool_result() {
        let mut drive = Drive::new(&[]);
        let blocked = [item("a", "completed"), item("pulse", "cancelled")];
        assert!(matches!(
            drive.check(&[item("a", "pending"), item("pulse", "pending")], 1),
            Verdict::Push(_)
        ));
        assert_eq!(drive.check(&blocked, 2), Verdict::End);
        // Said blocked, then "error gone" with nothing new run: pushed back.
        let flipped = [item("a", "completed"), item("pulse", "completed")];
        assert_eq!(
            drive.check(&flipped, 2),
            Verdict::Push("Marked completed without any check this run: \"check pulse\". Run a check that shows each one before you finish.".into())
        );
    }

    #[test]
    fn adding_new_items_without_finishing_any_counts_as_a_re_plan() {
        let mut drive = Drive::new(&[]);
        let mut verdicts = Vec::new();
        // Each stop swaps in a new probe and runs one tool: busy, but nothing finishes.
        for (n, probe) in [
            "skill_list",
            "scheduler_list",
            "automation_list",
            "diagnose",
        ]
        .iter()
        .enumerate()
        {
            let now = [item("pulse", "pending"), item(probe, "pending")];
            verdicts.push(drive.check(&now, n + 1));
        }
        assert!(matches!(&verdicts[0], Verdict::Push(n) if n.starts_with("Not done yet")));
        assert!(
            matches!(&verdicts[1], Verdict::Push(n) if n.contains("Don't add checklist items for tools the ask doesn't need."))
        );
        assert!(matches!(&verdicts[2], Verdict::Push(n) if n.starts_with("You stopped again")));
        assert_eq!(
            verdicts[3],
            Verdict::Blocked("Not done: \"check pulse\", \"check diagnose\" are still open. I stopped after 3 re-plans without progress, so none of it is marked done. If this needs something Nyx Agent can't do yet, I can note it as a feature request instead.".into())
        );
        // Finishing one item while adding another is progress, not churn.
        let mut drive = Drive::new(&[]);
        assert!(matches!(
            drive.check(&[item("a", "pending")], 1),
            Verdict::Push(_)
        ));
        assert!(matches!(
            drive.check(&[item("a", "completed"), item("b", "pending")], 2),
            Verdict::Push(n) if n.starts_with("Not done yet")
        ));
    }

    #[test]
    fn claims_completion_catches_done_and_no_further_action() {
        assert!(claims_completion(
            "The task is done! The local test repo has been found. No further action is needed at this time."
        ));
        assert!(claims_completion("No further action is needed."));
        assert!(claims_completion("All set. Done."));
        assert!(!claims_completion(
            "Found the bluetooth stack in syslog. Still investigating the crash."
        ));
        assert!(!claims_completion("Not done yet: the checklist is still open."));
        // Even after tools ran, the claim is still a completion claim.
        assert!(claims_completion("The task is done!"));
        assert_eq!(unbacked_done("The task is done!", 1), None);
    }

    #[test]
    fn a_done_claim_with_no_tool_run_gets_an_honest_line() {
        let line = "That isn't done yet: nothing ran this turn to make or check the change.";
        assert_eq!(
            unbacked_done("Pulse feed updated. <b>Done.</b> ✨", 0),
            Some(line)
        );
        assert_eq!(unbacked_done("Error gone, all good.", 0), Some(line));
        assert_eq!(unbacked_done("Pulse feed updated. Done.", 1), None);
        assert_eq!(
            unbacked_done(
                "Pulse can't read your Steam library yet. Want me to note it as a feature?",
                0
            ),
            None
        );
        // "undone" is not "done".
        assert_eq!(unbacked_done("That change is undone.", 0), None);
        // A question, or a claim word said in the negative, claims nothing.
        for reply in [
            "Which config file should be updated: app.toml or local.toml?",
            "Understood, I left the file alone, so nothing was updated.",
            "It isn't done: I could not reach the file.",
            "It isn\u{2019}t done yet.",
            "Not done. I need the folder first.",
            "No files updated.",
            "This was never fixed upstream.",
            "**Which file should be updated?**",
            "I couldn't get it fixed.",
            "I wasn't able to get the config updated.",
            "Nothing has been updated yet.",
            "None of the files were updated.",
            "The file has not yet been updated.",
        ] {
            assert_eq!(unbacked_done(reply, 0), None, "{reply}");
        }
        // A claim next to a question or a negation elsewhere still claims.
        for reply in [
            "Updated the config. Want me to restart it?",
            "No problem, done.",
            "Done, but not tested.",
            "Fixed app.toml for you.",
            "Fixed the typo in app.toml, want me to commit it?",
            "Done \u{2014} anything else?",
            "I've updated the config; should I restart the service?",
            "No problem \u{2014} done.",
            "Sure, no problem - fixed it.",
        ] {
            assert_eq!(unbacked_done(reply, 0), Some(line), "{reply}");
        }
        // A Do all summary recaps earlier turns, and a no-op says nothing changed.
        let recap = "All four fixes are through.\n\nFinished\n- Done: Restart stopped services\n- Done: Clear temp files";
        assert!(nyx_core::recap::split_recap(recap).is_some());
        assert_eq!(unbacked_done(recap, 0), None);
        assert_eq!(
            unbacked_done("No fix needed: those warnings are harmless. Done.", 0),
            None
        );
    }

    #[test]
    fn progress_resets_the_stall_count() {
        let mut drive = Drive::new(&[]);
        let now = [item("ports", "pending")];
        for evidence in 1..=(STALL_LIMIT as usize + 2) {
            assert!(
                matches!(drive.check(&now, evidence), Verdict::Push(n) if n.starts_with("Not done yet")),
                "{evidence}"
            );
        }
    }

    #[test]
    fn only_task_tools_count_as_evidence() {
        assert!(is_session_tool("todo_write"));
        assert!(is_session_tool("report_findings"));
        assert!(!is_session_tool("exit_plan_mode"));
        assert!(!is_session_tool("enter_plan_mode"));
        assert!(!is_session_tool("shell"));
        assert!(!is_session_tool("read_file"));
    }

    #[test]
    fn announced_not_done_catches_unbacked_present_and_future_actions_and_skips_ran_or_past() {
        assert!(announced_not_done("Fair. Rerunning the scan now.", false).is_some());
        assert_eq!(
            announced_not_done("Fair. Rerunning the scan now.", true),
            None
        );
        assert_eq!(
            announced_not_done("I reran it and found nothing.", false),
            None
        );
        for reply in [
            "Rerunning the scan now.",
            "Let me run it again.",
            "I'll rescan Downloads.",
            "I'm going to check the logs now.",
            "I'm scanning Downloads again.",
            "On it now.",
            "Checking the folder now, want me to clean it?",
            "Fair. Trying a different command.",
            "I'll work on that card next.",
            "I'll finish up this task for you.",
        ] {
            assert!(
                announced_not_done(reply, false).is_some(),
                "expected match for: {reply}"
            );
            assert_eq!(
                announced_not_done(reply, true),
                None,
                "ran_this_step=true must clear: {reply}"
            );
        }
        for safe in [
            "Which files do you mean?",
            "Found 2 files: OldAppSetup.exe (120 MB) and ToolInstaller.msi (47 MB).",
            "I ran the scan earlier and it failed.",
            "I couldn't run it because access was denied.",
            "I'm not running that right now.",
            "Running tests is slow on cold cache.",
            "Want me to rerun the scan?",
        ] {
            assert_eq!(
                announced_not_done(safe, false),
                None,
                "expected None for: {safe}"
            );
        }
    }

    #[test]
    fn handback_and_pushback_helpers_match_expected_phrases() {
        assert!(is_handback_question("Which files do you mean?"));
        assert!(is_handback_question(
            "The command failed. Could you paste the output?"
        ));
        assert!(!is_handback_question("Cleaned both installers."));

        for phrase in [
            "Please paste the card text.",
            "Try to start a fresh chat and run again.",
            "Please start a new chat for this.",
            "You can toggle the connector in Settings.",
            "Please reconnect it and retry.",
            "You may need to restart the app.",
            "Could you sign in again first?",
            "Paste the card text, or start a fresh chat or toggle the connector.",
        ] {
            assert!(
                asks_for_manual_mcp_action(phrase),
                "expected manual MCP handback: {phrase}"
            );
        }
        assert!(!asks_for_manual_mcp_action("Loaded 3 Notion tools."));

        for p in [
            "you gave me the card already",
            "and you still aren't doing it",
            "That\u{2019}s not it — check Downloads",
            "still not done!",
        ] {
            assert!(is_pushback(p), "expected pushback: {p}");
        }
        assert!(!is_pushback("Looks good, thanks!"));
    }
}
