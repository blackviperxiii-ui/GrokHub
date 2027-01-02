//! Todo evidence in a project chat: `update` means a file write unless the
//! step names something outside the project, and steps closed together take
//! their evidence in the order the work happened.

use serde_json::{json, Value};

use super::{has_word, infer_required_kind, EvidenceKind, EvidenceRecord, RunEvidence, TodoItem};

/// The `kind` a project chat is offered.
pub(super) fn kind_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["read", "write", "test", "connector", "text", "any"],
        "description": "What closes the step: read (a file read or search), write (a file edit), test (a passing test or build), connector (a change in an outside service), text (your reply), any (any tool result)."
    })
}

pub(super) fn scoped(session: &str) -> bool {
    crate::code_guard::is_project_chat(session)
}

/// Whether the step names a place outside the project.
fn names_outside(item: &TodoItem) -> bool {
    let text = format!("{} {}", item.content, item.how.as_deref().unwrap_or("")).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| has_word(&text, w));
    has(&[
        "notion",
        "jira",
        "linear",
        "slack",
        "trello",
        "asana",
        "clickup",
        "discord",
        "github",
        "gitlab",
        "connector",
        "mcp",
        "ticket",
        "pr",
        "board",
        "workboard",
        "kanban",
        "email",
    ]) || [
        "pull request",
        "merge request",
        "the card",
        "this card",
        "that card",
        "card status",
        "card to",
        "issue #",
        "issue status",
        "close the issue",
        "close issue",
        "on the issue",
        "on issue",
        "the issue to",
        "comment on",
        "post a comment",
        "leave a comment",
    ]
    .iter()
    .any(|p| text.contains(p))
}

fn is_update(item: &TodoItem) -> bool {
    item.kind
        .as_deref()
        .is_some_and(|k| k.trim().eq_ignore_ascii_case("update"))
}

/// [`infer_required_kind`] for a project chat.
pub(super) fn required(item: &TodoItem, project: bool) -> EvidenceKind {
    let kind = infer_required_kind(item);
    if !project {
        return kind;
    }
    if is_update(item) {
        return if names_outside(item) {
            EvidenceKind::ConnectorUpdate
        } else {
            EvidenceKind::CreateWrite
        };
    }
    if kind == EvidenceKind::ConnectorUpdate
        && !item
            .kind
            .as_deref()
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("connector"))
        && !names_outside(item)
    {
        // "Update the code that fixes the issue": read it without that word.
        let plain = |s: &str| {
            s.split(' ')
                .filter(|w| {
                    let w = w.to_lowercase();
                    !["card", "issue", "comment"].iter().any(|n| has_word(&w, n))
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        return infer_required_kind(&TodoItem {
            content: plain(&item.content),
            how: item.how.as_deref().map(plain),
            ..item.clone()
        });
    }
    kind
}

/// `todo_write` arguments with the old `update` kind spelled as the kind it
/// means, so the local schema check takes them. `None` when nothing changed.
pub(crate) fn legacy_kind(session: &str, arguments: &str) -> Option<String> {
    if !arguments.to_ascii_lowercase().contains("update") || !scoped(session) {
        return None;
    }
    let mut value: Value = serde_json::from_str(arguments).ok()?;
    let mut changed = false;
    for row in value.get_mut("todos")?.as_array_mut()? {
        let text = |k: &str| row.get(k).and_then(Value::as_str).map(str::to_string);
        let mut item = TodoItem {
            id: text("id").unwrap_or_default(),
            content: text("content").unwrap_or_default(),
            how: text("how"),
            kind: text("kind"),
            ..TodoItem::default()
        };
        if !is_update(&item) {
            continue;
        }
        if item.content.is_empty() {
            if let Some(prior) = super::todos_for(session)
                .into_iter()
                .find(|t| t.id == item.id.trim())
            {
                item.content = prior.content;
                item.how = item.how.or(prior.how);
            }
        }
        row["kind"] = json!(if names_outside(&item) {
            "connector"
        } else {
            "write"
        });
        changed = true;
    }
    changed.then(|| value.to_string())
}

/// The order to check rows closing in one call: rows that need one kind of
/// work first, in list order, then rows any work closes.
pub(super) fn order(rows: &[TodoItem], project: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    if project {
        order.sort_by_key(|&i| required(&rows[i], true) == EvidenceKind::Other);
    }
    order
}

/// The record that closes a typed step: the earliest unused one of its kind.
/// A test must follow the write this call closed before it, and the last
/// test of the call must follow the latest write.
pub(super) fn pick(
    evidence: &RunEvidence,
    required: EvidenceKind,
    usable: impl Fn(&EvidenceRecord) -> bool,
) -> Option<usize> {
    let floor = match evidence.batch.wrote {
        Some(wrote) if evidence.batch.tests_left > 1 => wrote,
        _ => evidence.latest_write_seq,
    };
    let free = |r: &EvidenceRecord| r.ok && r.consumed_by.is_none();
    if required == EvidenceKind::Other {
        // The next unused work after the step closed before it.
        let last = evidence.batch.last;
        let records = || evidence.records.iter().enumerate();
        return records()
            .find(|(_, r)| free(r) && r.seq > last)
            .or_else(|| records().find(|(_, r)| free(r)))
            .or_else(|| records().find(|(_, r)| usable(r)))
            .map(|(i, _)| i);
    }
    evidence.records.iter().position(|r| {
        r.ok && r.consumed_by.is_none()
            && r.kind == required
            && match required {
                EvidenceKind::TestBuild => r.seq >= floor,
                _ => usable(r),
            }
    })
}

/// What one `todo_write` call has closed so far.
#[derive(Debug, Default)]
pub(super) struct Batch {
    wrote: Option<u64>,
    last: u64,
    tests_left: usize,
}

impl Batch {
    pub(super) fn of(rows: &[TodoItem], before: &[TodoItem]) -> Self {
        let tests_left = rows
            .iter()
            .filter(|r| {
                r.status == "completed"
                    && !before
                        .iter()
                        .any(|b| b.id == r.id && b.status == "completed")
                    && required(r, true) == EvidenceKind::TestBuild
            })
            .count();
        Self {
            wrote: None,
            last: 0,
            tests_left,
        }
    }

    pub(super) fn closed(&mut self, required: EvidenceKind, seq: Option<u64>) {
        if let Some(seq) = seq {
            self.last = seq;
        }
        match required {
            EvidenceKind::CreateWrite if seq.is_some() => self.wrote = seq,
            EvidenceKind::TestBuild => self.tests_left = self.tests_left.saturating_sub(1),
            _ => {}
        }
    }
}
