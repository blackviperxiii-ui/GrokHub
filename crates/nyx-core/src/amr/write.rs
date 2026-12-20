//! M1 writer: one remembered line becomes one node. Ids come from the text,
//! so the same line remembered twice (by reflect, an insight, or the user) is
//! one node, not two.

use sha2::{Digest, Sha256};

use super::schema::{Category, NodeDraft, NodeType, Profile, Sensitivity};
use super::store::{AmrStore, ContextMeta};
use super::AmrError;
use crate::redact::redact_secrets;

/// `<prefix>-<12 hex>` from the SHA-256 of `parts` joined by NUL.
pub(super) fn hashed_id(prefix: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            hasher.update([0u8]);
        }
        hasher.update(part.as_bytes());
    }
    let digest = hex::encode(hasher.finalize());
    format!("{prefix}-{}", &digest[..12])
}

/// `mem-<12 hex>` for a remembered line. Case and runs of whitespace don't
/// change it, and the hash is taken after secrets are redacted.
pub fn line_id(text: &str) -> String {
    let redacted = redact_secrets(text);
    let normalized = redacted
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    hashed_id("mem", &[&normalized])
}

/// `trail-<12 hex>` for one chat turn, so a turn has at most one trail node.
pub fn trail_id(chat_id: &str, turn: u32) -> String {
    hashed_id("trail", &[chat_id, &turn.to_string()])
}

/// A line with an email, phone, card, SSN or street address is personal and
/// gets sealed. Everything else stays plain markdown.
pub fn sensitivity_for(text: &str) -> Sensitivity {
    if crate::pii::redact_pii(text).1 > 0 {
        Sensitivity::Personal
    } else {
        Sensitivity::Plain
    }
}

/// `preference` when the line reads like one (the same test that sends a fact
/// to USER.md in legacy), else `fact`.
pub fn node_type_for(text: &str) -> NodeType {
    if crate::learning::looks_like_user_pref(text) {
        NodeType::Preference
    } else {
        NodeType::Fact
    }
}

/// One line to remember.
#[derive(Debug, Clone, PartialEq)]
pub struct LineWrite<'a> {
    pub text: &'a str,
    /// `chat:<thread_id>`, `user`, `learning_state`, or `chips`.
    pub source: &'a str,
    pub tags: Vec<String>,
    pub confidence: f32,
    /// An explicit user remember lifts a tombstone on the same line. Reflect
    /// and insights don't, so a forgotten line stays forgotten.
    pub revive: bool,
}

/// What [`remember_line`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remembered {
    /// A new node file was written.
    New(String),
    /// The line was already a node. Eligible repeats add evidence (and a
    /// tombstone was lifted on an explicit remember).
    Known(String),
}

impl Remembered {
    pub fn id(&self) -> &str {
        match self {
            Self::New(id) | Self::Known(id) => id,
        }
    }
}

/// Write `w.text` as one node through [`AmrStore::remember`], which redacts
/// secrets and seals personal lines (or returns [`AmrError::Paused`] and
/// writes nothing). A blank line is [`AmrError::BadFrontmatter`].
pub fn remember_line(
    store: &AmrStore,
    w: &LineWrite<'_>,
    now_ms: u64,
) -> Result<Remembered, AmrError> {
    let text = w.text.trim();
    if text.is_empty() || text.contains(['\n', '\r']) {
        return Err(AmrError::BadFrontmatter("body".into()));
    }
    let id = line_id(text);
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let draft = NodeDraft {
        id: id.clone(),
        node_type: node_type_for(text),
        created: stamp.clone(),
        updated: stamp,
        source: w.source.to_string(),
        confidence: w.confidence,
        tags: w.tags.clone(),
        body: format!("{text}\n"),
        sensitivity: sensitivity_for(text),
        consent_ref: String::new(),
    };
    match store.remember(&draft) {
        Ok(id) => {
            let id = id.as_str().to_string();
            if draft.node_type.is_user_model() {
                super::user_model::supersede_same_topic(store, &id)?;
            }
            Ok(Remembered::New(id))
        }
        Err(AmrError::DuplicateId(id)) => {
            if w.revive {
                store.revive(&id)?;
            }
            // Seen again: one more piece of evidence. Best effort, as before
            // this counted: a locked keyring or memory off leaves the count.
            let _ = store.touch(&id, now_ms);
            Ok(Remembered::Known(id))
        }
        Err(err) => Err(err),
    }
}

/// A synthesized contextual memory card (distinct from SOUL.md / MEMORY.md / USER.md).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ContextCard {
    /// Synthesized insight statement stored as the card body.
    pub summary: String,
    /// Why this contextual insight was saved (distinct from SOUL/MEMORY/USER).
    pub why_saved: String,
    /// What was learned about the user, workflow, or environment.
    pub learned: String,
    /// What to keep watching, validating, or improving going forward.
    pub continue_learning: String,
    /// Category label (e.g. "preferences", "work", "workflow", "habits", "hardware").
    pub category: String,
    /// Provenance source (`chat:<thread>#<turn>`, `reflect:...`, `dream:...`, `user`, etc.).
    pub source: String,
    /// Optional tags (`["reflect"]`, `["context"]`, etc.).
    pub tags: Vec<String>,
    /// Confidence in 0.0..=1.0 (defaults to `0.75`).
    pub confidence: f32,
    /// Optional explicit node type override; when `None`, inferred via `user_model_type`.
    pub node_type: Option<NodeType>,
    /// Whether an explicit write revives a forgotten card with the same summary.
    pub revive: bool,
}

impl Default for ContextCard {
    fn default() -> Self {
        Self {
            summary: String::new(),
            why_saved: String::new(),
            learned: String::new(),
            continue_learning: String::new(),
            category: String::new(),
            source: String::new(),
            tags: Vec::new(),
            confidence: 0.75,
            node_type: None,
            revive: false,
        }
    }
}

/// Persist a synthesized [`ContextCard`] as an AMR node with structured
/// `why_saved`, `learned`, `continue_learning`, and `category` metadata.
pub fn remember_context(
    store: &AmrStore,
    card: &ContextCard,
    now_ms: u64,
) -> Result<Remembered, AmrError> {
    let raw_summary = if card.summary.trim().is_empty() {
        card.learned.trim()
    } else {
        card.summary.trim()
    };
    let summary = raw_summary
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if summary.is_empty() {
        return Err(AmrError::BadFrontmatter("body".into()));
    }
    let source = if card.source.trim().is_empty() {
        "reflect:context"
    } else {
        card.source.trim()
    };
    let mut tags = card.tags.clone();
    if tags.is_empty() {
        tags.push("context".to_string());
    }
    let id = line_id(&summary);
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let node_type = card
        .node_type
        .unwrap_or_else(|| super::signal::user_model_type(&summary));
    let sensitivity = [
        summary.as_str(),
        card.why_saved.as_str(),
        card.learned.as_str(),
        card.continue_learning.as_str(),
    ]
    .into_iter()
    .map(sensitivity_for)
    .find(|s| s.sealed())
    .unwrap_or(Sensitivity::Plain);
    let draft = NodeDraft {
        id,
        node_type,
        created: stamp.clone(),
        updated: stamp,
        source: source.to_string(),
        confidence: card.confidence,
        tags,
        body: format!("{summary}\n"),
        sensitivity,
        consent_ref: String::new(),
    };
    let cat_trimmed = card.category.trim();
    let profile = Profile {
        category: (!cat_trimmed.is_empty())
            .then(|| Category::parse(&cat_trimmed.to_ascii_lowercase()).ok())
            .flatten(),
        ..Profile::default()
    };
    let meta = ContextMeta {
        why_saved: card.why_saved.trim().to_string(),
        learned: card.learned.trim().to_string(),
        continue_learning: card.continue_learning.trim().to_string(),
        category: cat_trimmed.to_string(),
    };
    match store.remember_with_meta(&draft, &profile, &meta) {
        Ok(id) => {
            let id = id.as_str().to_string();
            if draft.node_type.is_user_model() {
                super::user_model::supersede_same_topic(store, &id)?;
            }
            Ok(Remembered::New(id))
        }
        Err(AmrError::DuplicateId(id)) => {
            if card.revive {
                store.revive(&id)?;
            }
            let _ = store.touch_context(&id, &meta, sensitivity, now_ms);
            Ok(Remembered::Known(id))
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amr::{edit_node, pause_node};

    #[test]
    fn contextual_repeat_cannot_overwrite_a_correction_or_a_paused_or_less_private_card() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-context-repeat-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = AmrStore::at(dir.clone());
        store.init().unwrap();
        let time = 1_800_000_000_000;
        let first = ContextCard {
            summary: "Prefers tea when starting work".into(),
            learned: "Chooses tea in the morning".into(),
            category: "preferences".into(),
            ..ContextCard::default()
        };
        let old = remember_context(&store, &first, time).unwrap();
        let edited = "Prefers green tea when starting work";
        let corrected = edit_node(&store, old.id(), edited, time + 1).unwrap();
        let repeat = ContextCard {
            summary: edited.into(),
            continue_learning: "Watch which drink is chosen".into(),
            ..first.clone()
        };
        assert_eq!(
            remember_context(&store, &repeat, time + 2).unwrap().id(),
            corrected
        );
        let saved = store.live_node(&corrected).unwrap();
        assert!(saved.learned.is_empty() && saved.continue_learning.is_empty());
        assert_eq!(saved.source, "user");

        let other = ContextCard {
            summary: "Keeps a paper notebook beside the desk".into(),
            learned: "Writes ideas on paper".into(),
            ..first
        };
        let plain = remember_context(&store, &other, time + 3).unwrap();
        let using_paused = ContextCard {
            learned: "Writes every plan by hand".into(),
            ..other.clone()
        };
        pause_node(&store, plain.id(), true).unwrap();
        remember_context(&store, &using_paused, time + 4).unwrap();
        let saved = store.live_node(plain.id()).unwrap();
        assert_eq!(saved.learned, other.learned);
        assert_eq!(saved.profile.evidence(), 1);
        pause_node(&store, plain.id(), false).unwrap();

        let private = ContextCard {
            learned: "Uses notebook for sample.keeper@example.com account".into(),
            ..other
        };
        assert!(sensitivity_for(&private.learned).sealed());
        remember_context(&store, &private, time + 5).unwrap();
        let saved = store.live_node(plain.id()).unwrap();
        assert!(!saved.sensitivity.sealed());
        assert_eq!(saved.learned, "Writes ideas on paper");
        assert_eq!(saved.profile.evidence(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
