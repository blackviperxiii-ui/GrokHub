//! How the user wants a kind of task handled, learned from asking them in
//! chat. One answer per kind: how to do it, or whether to do it at all. The
//! answers are ordinary `MindPrior` nodes, so Personal shows them under "How
//! you like things done" and backup, edit, forget and undo already work.
//!
//! [`decide`] is the whole policy: a stored "no" skips, a stored how or "yes"
//! runs, a kind done before runs, and only a truly new case asks. Safety
//! never reaches this module.

use super::{AmrError, AmrStore, EdgeRel, Node, NodeDraft, NodeType, Sensitivity};

const PREF_TAG: &str = "task-pref";
const KIND_PREFIX: &str = "pref-";
const KIND_MAX: usize = 48;

/// A kind of task, as a slug: `tidy-downloads`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskKind(String);

impl TaskKind {
    pub fn parse(raw: &str) -> Option<Self> {
        let slug = raw.trim().to_ascii_lowercase();
        let ok = !slug.is_empty()
            && slug.len() <= KIND_MAX
            && !slug.starts_with('-')
            && !slug.ends_with('-')
            && slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        // A tag that reads like a key (`desk-...` holds `sk-`) is redacted on
        // write and would never be found again.
        let tag = format!("{KIND_PREFIX}{slug}");
        (ok && crate::redact::redact_secrets(&tag) == tag).then_some(Self(slug))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn tag(&self) -> String {
        format!("{KIND_PREFIX}{}", self.0)
    }
}

/// What the user said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    How(String),
    Yes,
    No,
}

/// What the agent doesn't know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsure {
    /// How the user wants it done.
    How,
    /// Whether the user wants it done at all.
    Whether,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    Run { how: Option<String> },
    Skip,
    Ask(Unsure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: TaskKind,
    pub answer: Answer,
    pub id: String,
}

/// Why an answer wasn't saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// The text holds something never learned (a secret, a credential).
    Unsafe(&'static str),
    Store(AmrError),
}

impl From<AmrError> for SaveError {
    fn from(err: AmrError) -> Self {
        Self::Store(err)
    }
}

/// Run, skip or ask. A "yes" says whether, not how, so it doesn't settle a
/// how question.
pub fn decide(unsure: Unsure, entry: Option<&Entry>, done_before: bool) -> Next {
    match (entry.map(|e| &e.answer), unsure) {
        (Some(Answer::No), _) => Next::Skip,
        (Some(Answer::How(how)), _) => Next::Run {
            how: Some(how.clone()),
        },
        (Some(Answer::Yes), Unsure::Whether) => Next::Run { how: None },
        (Some(Answer::Yes), Unsure::How) => Next::Ask(Unsure::How),
        (None, _) if done_before => Next::Run { how: None },
        (None, u) => Next::Ask(u),
    }
}

/// Live answers for `kind`, newest first. Forgotten, superseded and paused
/// rows are already left out by the store.
pub fn entries(store: &AmrStore, kind: &TaskKind) -> Vec<Entry> {
    let tag = kind.tag();
    let (nodes, _) = store.recallable();
    let mut mine: Vec<Node> = nodes
        .into_iter()
        .filter(|n| n.tags.iter().any(|t| t == PREF_TAG) && n.tags.contains(&tag))
        .collect();
    mine.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
    mine.into_iter()
        .map(|n| Entry {
            kind: kind.clone(),
            answer: answer_of(&n),
            id: n.id,
        })
        .collect()
}

/// A row with no answer tag is one the user edited: follow their words.
fn answer_of(node: &Node) -> Answer {
    let has = |t: &str| node.tags.iter().any(|x| x == t);
    if has("no") {
        Answer::No
    } else if has("yes") {
        Answer::Yes
    } else {
        let body = node.body.trim();
        let how = body
            .split_once(": ")
            .filter(|_| has("how"))
            .map_or(body, |(_, how)| how);
        Answer::How(how.to_string())
    }
}

/// Save the user's answer about `kind` and retire the older ones. `doing` is
/// what the agent was going to do, in its own words.
pub fn save(
    store: &AmrStore,
    kind: &TaskKind,
    doing: &str,
    answer: Answer,
    source: &str,
    now_ms: u64,
) -> Result<String, SaveError> {
    let doing = one_line(doing);
    let (body, answer_tag) = match &answer {
        Answer::How(how) => (format!("When I {doing}: {}", one_line(how)), "how"),
        Answer::Yes => (format!("Go ahead and {doing} without asking"), "yes"),
        Answer::No => (format!("Don't {doing}"), "no"),
    };
    if let Some(why) = super::unsafe_to_learn(&body) {
        return Err(SaveError::Unsafe(why));
    }
    let older = entries(store, kind);
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let draft = NodeDraft {
        id: super::line_id(&format!("{} {body}", kind.tag())),
        node_type: NodeType::MindPrior,
        created: stamp.clone(),
        updated: stamp,
        source: source.to_string(),
        confidence: 1.0,
        tags: vec![
            PREF_TAG.into(),
            kind.tag(),
            answer_tag.into(),
            "explicit".into(),
        ],
        body: format!("{body}\n"),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    let id = match store.remember(&draft) {
        Ok(id) => id.as_str().to_string(),
        Err(AmrError::DuplicateId(id)) => {
            store.revive(&id)?;
            store.set_paused(&id, false)?;
            id
        }
        Err(err) => return Err(err.into()),
    };
    for old in older.iter().filter(|e| e.id != id) {
        store.link(&id, &old.id, EdgeRel::Supersedes)?;
    }
    Ok(id)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const HOW_TAIL: &str = "but I'm not sure how you want me to handle it — want to tell me?";
const WHETHER_TAIL: &str = "at all — do you want me to?";

/// The plain chat line the agent ends its turn with.
pub fn question(unsure: Unsure, doing: &str) -> String {
    let doing = one_line(doing);
    match unsure {
        Unsure::How => format!("I was going to {doing}, {HOW_TAIL}"),
        Unsure::Whether => format!("Not sure you'd want me to {doing} {WHETHER_TAIL}"),
    }
}

/// Whether `text` ends with one of the two questions.
pub fn is_question(text: &str) -> bool {
    let text = text.trim_end();
    text.ends_with(HOW_TAIL) || text.ends_with(WHETHER_TAIL)
}

/// Keep a task kind's tags when the user edits its row, so the edited line
/// is still the answer for that kind. Also keep Personal pin and slot tags
/// so a later reflection cannot overwrite an edited or pinned card. The
/// answer tag goes: an edited row is followed as written.
pub(super) fn edited_tags(old: &[String]) -> Vec<String> {
    let mut tags: Vec<String> = old
        .iter()
        .filter(|t| {
            t.as_str() == PREF_TAG
                || t.as_str() == super::user_model::PINNED_TAG
                || t.as_str() == crate::text_quality::PRIVATE_SENSITIVE_TAG
                || t.starts_with(KIND_PREFIX)
                || t.starts_with(super::user_model::SLOT_TAG_PREFIX)
        })
        .cloned()
        .collect();
    tags.push("edited".into());
    tags
}

#[cfg(test)]
#[path = "task_pref_tests.rs"]
mod tests;
