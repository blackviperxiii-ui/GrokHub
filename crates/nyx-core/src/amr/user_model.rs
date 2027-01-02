//! Spike-5a view, edit and forget for the learned user model, plus the
//! reflect diff. `/memory` and Settings → Permissions read [`memory_rows`];
//! every row says why GrokHub thinks it ([`SourceLink`]).
//!
//! Edit writes a user-authored node that supersedes the old one. Forget is a
//! tombstone, leaves `index.sqlite`, is noted in `dreams/forget-<date>.md`
//! (id only, never the text), and [`strip_forgotten`] keeps it out of the
//! next hub snapshot. Only a [`UserForget`] (the user's click or typing) can
//! forget here; a forget the agent starts is a hard delete card in the
//! harness. Reflect returns a diff for the user to see; it writes nothing.

use std::fs::{self, OpenOptions};
use std::io::Write;

use super::schema::{Category, EdgeRel, Node, NodeDraft, NodeType, Sensitivity};
use super::store::AmrStore;
use super::write::line_id;
use super::AmrError;

/// Lowest confidence reflect proposes for USER.md.
pub const REFLECT_MIN_CONFIDENCE: f32 = 0.7;

/// An older build's background guess, waiting for an approve that no longer
/// exists. Recall still skips it. Nothing new is written with this tag: a
/// guess goes live at or over the calibrated threshold or is not written.
pub const PROPOSED_TAG: &str = "proposed";

/// Two facts in one category whose lines encode this close are one fact.
pub const NEAR_DUP_COSINE: f32 = 0.92;

/// Set when a person approves a proposed line.
const APPROVED_TAG: &str = "approved";

/// Personal card the user pinned so dialogue reflection must not overwrite it.
pub const PINNED_TAG: &str = "pinned";

/// Tag prefix for rolling Personal slot keys (`slot:<key>`).
pub const SLOT_TAG_PREFIX: &str = "slot:";

/// Source prefix for dialogue-reflect Personal writes.
pub const DIALOGUE_REFLECT_SOURCE: &str = "reflect:dialogue";

/// One approve or reject, with the confidence the line had.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ApprovalSample {
    pub confidence: f32,
    pub approved: bool,
}

/// Approved live rows, and rejected rows that are still tagged `proposed`.
/// Forgetting a line that was already approved is not a rejection.
pub fn approval_samples(store: &AmrStore) -> Vec<ApprovalSample> {
    let mut out = Vec::new();
    for node in store.load_live().nodes {
        let approved = node.tags.iter().any(|tag| tag == APPROVED_TAG);
        let proposed = node.tags.iter().any(|tag| tag == PROPOSED_TAG);
        if approved && !proposed {
            out.push(ApprovalSample {
                confidence: node.confidence,
                approved: true,
            });
        }
    }
    for node in store.load_forgotten().nodes {
        if node.tags.iter().any(|tag| tag == PROPOSED_TAG) {
            out.push(ApprovalSample {
                confidence: node.confidence,
                approved: false,
            });
        }
    }
    out
}

/// Lowest approved confidence that sits strictly above every rejection.
/// No such approval, or no history, keeps [`REFLECT_MIN_CONFIDENCE`].
pub fn calibrate_reflect_min(samples: &[ApprovalSample]) -> f32 {
    let mut max_rejected = f32::NEG_INFINITY;
    let mut approved = Vec::new();
    for sample in samples {
        if !sample.confidence.is_finite() {
            continue;
        }
        if sample.approved {
            approved.push(sample.confidence);
        } else if sample.confidence > max_rejected {
            max_rejected = sample.confidence;
        }
    }
    approved.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    approved
        .into_iter()
        .find(|confidence| *confidence > max_rejected)
        .unwrap_or(REFLECT_MIN_CONFIDENCE)
}

/// The morning-summary line for the threshold [`calibrate_reflect_min`] chose.
pub fn reflect_threshold_log(threshold: f32) -> String {
    format!("reflect_min_confidence {threshold:.2}")
}

/// Where a node came from, parsed from its `source`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceLink {
    /// `chat:<thread>#<turn>` (old notes may have no turn).
    Chat { thread: String, turn: Option<u32> },
    /// `span:<session>:<ms>` or another span ref.
    Span(String),
    /// `pulse:<date>` or `pulse:card:<id>`.
    Pulse(String),
    /// `scope:<grant>`: read under a consent grant.
    Scope(String),
    /// Typed or edited by the user.
    User,
    /// An older source (`learning_state`, `chips`, …).
    Other(String),
}

impl SourceLink {
    pub fn parse(source: &str) -> Self {
        let source = source.trim();
        if let Some(rest) = source.strip_prefix("chat:") {
            return match rest.rsplit_once('#') {
                Some((thread, turn)) => match turn.parse() {
                    Ok(turn) => Self::Chat {
                        thread: thread.to_string(),
                        turn: Some(turn),
                    },
                    Err(_) => Self::Chat {
                        thread: rest.to_string(),
                        turn: None,
                    },
                },
                None => Self::Chat {
                    thread: rest.to_string(),
                    turn: None,
                },
            };
        }
        if let Some(rest) = source.strip_prefix("span:") {
            return Self::Span(rest.to_string());
        }
        if let Some(rest) = source.strip_prefix("pulse:") {
            return Self::Pulse(rest.to_string());
        }
        if let Some(rest) = source.strip_prefix("scope:") {
            return Self::Scope(rest.to_string());
        }
        if source == "user" {
            return Self::User;
        }
        Self::Other(source.to_string())
    }

    /// The "why I think this" words.
    pub fn label(&self) -> String {
        match self {
            Self::Chat {
                turn: Some(turn), ..
            } => format!("you said it in chat (turn {turn})"),
            Self::Chat { turn: None, .. } => "you said it in chat".into(),
            Self::Span(_) => "from what you approved, denied or undid".into(),
            Self::Pulse(_) => "from a card you reacted to".into(),
            Self::Scope(grant) => format!("read under your grant {grant}"),
            Self::User => "you wrote it".into(),
            Self::Other(source) if source == super::REACTIONS_ROLLUP_SOURCE => {
                "from how you reacted to replies".into()
            }
            Self::Other(source) => format!("imported from {source}"),
        }
    }

    /// Link target the cabin opens: `chat:`, `span:` or `pulse:` as stored.
    pub fn target(&self) -> String {
        match self {
            Self::Chat {
                thread,
                turn: Some(turn),
            } => format!("chat:{thread}#{turn}"),
            Self::Chat { thread, turn: None } => format!("chat:{thread}"),
            Self::Span(rest) => format!("span:{rest}"),
            Self::Pulse(rest) => format!("pulse:{rest}"),
            Self::Scope(grant) => format!("scope:{grant}"),
            Self::User => "user".into(),
            Self::Other(source) => source.clone(),
        }
    }
}

/// One learned row for `/memory` and Settings → Permissions.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRow {
    pub id: String,
    pub node_type: NodeType,
    /// First body line.
    pub text: String,
    pub source: SourceLink,
    pub confidence: f32,
    pub sensitivity: Sensitivity,
    pub updated: String,
    /// A guess an older build left unapproved. Recall skips it.
    pub proposed: bool,
    /// The user paused it on Personal. Recall, the USER block and dreams skip it.
    pub paused: bool,
    /// Claims this row corrects or contradicts, in edge order.
    pub beside: Vec<String>,
    /// What the fact is about (`about` for older nodes).
    pub category: Category,
    /// Preserved category string (e.g. `"games"`, `"workflow"`, `"preferences"`).
    pub category_label: String,
    /// How many times it was seen.
    pub evidence: u32,
    /// When it was last seen.
    pub last_seen: String,
    /// Other names search finds it by ("wow" for "World of Warcraft").
    pub aliases: Vec<String>,
    /// Why this contextual insight was saved (distinct from SOUL/MEMORY/USER).
    pub why_saved: String,
    /// What was learned about the user, workflow, or environment.
    pub learned: String,
    /// What to keep watching, validating, or improving going forward.
    pub continue_learning: String,
    /// User pinned this card so auto-reflection must leave it alone.
    pub pinned: bool,
    /// Typed or edited by the user (`source: user` or `added`/`edited` tags).
    pub user_edited: bool,
    /// Rolling summary slot key when this row came from dialogue reflection.
    pub slot_key: Option<String>,
    /// True when tagged `private:sensitive` or classified as Tier B sensitive on read.
    pub private_sensitive: bool,
}

impl MemoryRow {
    /// `- <text> · why: [<label>](<target>) · <updated>`.
    /// A correction adds `· corrects: …`. A guess an older build left
    /// unapproved adds `· a guess, not used`.
    pub fn line(&self) -> String {
        let mut out = format!(
            "- {} · why: [{}]({}) · {}",
            self.text,
            self.source.label(),
            self.source.target(),
            self.updated
        );
        if !self.beside.is_empty() {
            out.push_str(" · corrects: ");
            out.push_str(&self.beside.join("; "));
        }
        if self.proposed {
            out.push_str(" · a guess, not used");
        }
        if self.paused {
            out.push_str(" · paused");
        }
        if self.pinned {
            out.push_str(" · pinned");
        }
        out
    }

    /// Whether the agent may use this row: approved and not paused.
    pub fn in_use(&self) -> bool {
        !self.proposed && !self.paused
    }

    /// Which Personal group the row shows under.
    pub fn group(&self) -> PersonalGroup {
        match self.node_type {
            NodeType::Preference => PersonalGroup::Likes,
            NodeType::Routine => PersonalGroup::Routines,
            NodeType::Need => PersonalGroup::Needs,
            NodeType::MindPrior => PersonalGroup::Thinking,
            _ => PersonalGroup::About,
        }
    }
}

/// The groups on Personal, in page order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PersonalGroup {
    About,
    Likes,
    Routines,
    Needs,
    Thinking,
}

impl PersonalGroup {
    pub const ALL: [Self; 5] = [
        Self::About,
        Self::Likes,
        Self::Routines,
        Self::Needs,
        Self::Thinking,
    ];

    /// The heading Personal shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::About => "About you",
            Self::Likes => "What you like",
            Self::Routines => "Your routines",
            Self::Needs => "What you need",
            Self::Thinking => "How you like things done",
        }
    }

    /// The kind of line a fact the user adds under this group becomes.
    pub fn node_type(self) -> NodeType {
        match self {
            Self::Likes => NodeType::Preference,
            Self::Routines => NodeType::Routine,
            Self::Needs => NodeType::Need,
            Self::Thinking => NodeType::MindPrior,
            Self::About => NodeType::Fact,
        }
    }
}

/// Rows whose text or source holds `query`, ignoring case.
pub fn search_rows<'a>(rows: &'a [MemoryRow], query: &str) -> Vec<&'a MemoryRow> {
    let q = query.trim().to_lowercase();
    rows.iter()
        .filter(|r| {
            q.is_empty()
                || r.text.to_lowercase().contains(&q)
                || r.source.label().to_lowercase().contains(&q)
        })
        .collect()
}

/// A fact the user adds on Personal, in their words: `source: user`,
/// confidence 1, active at once. Returns the new id.
pub fn add_fact(
    store: &AmrStore,
    text: &str,
    group: PersonalGroup,
    now_ms: u64,
) -> Result<String, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    let text = text.trim();
    if text.is_empty() || text.contains(['\n', '\r']) {
        return Err(AmrError::BadFrontmatter("body".into()));
    }
    if super::signal::unsafe_to_learn(text).is_some() {
        return Err(AmrError::Refused(super::admit::Reject::TierASecret));
    }
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let mut tags = vec!["added".into()];
    if crate::text_quality::classify_sensitivity(text)
        == crate::text_quality::Sensitivity::PersonalSensitive
    {
        tags.push(crate::text_quality::PRIVATE_SENSITIVE_TAG.into());
    }
    let draft = NodeDraft {
        id: line_id(text),
        node_type: group.node_type(),
        created: stamp.clone(),
        updated: stamp,
        source: "user".into(),
        confidence: 1.0,
        tags,
        body: format!("{text}\n"),
        sensitivity: super::write::sensitivity_for(text),
        consent_ref: String::new(),
    };
    let id = match store.remember(&draft) {
        Ok(id) => id.as_str().to_string(),
        Err(AmrError::DuplicateId(id)) => {
            store.revive(&id)?;
            store.set_paused(&id, false)?;
            id
        }
        Err(err) => return Err(err),
    };
    supersede_same_topic(store, &id)?;
    Ok(id)
}

/// Pause a row so the agent stops using it, or use it again.
pub fn pause_node(store: &AmrStore, id: &str, paused: bool) -> Result<(), AmrError> {
    store.set_paused(id, paused)
}

/// Pin or unpin a Personal card. Pinned cards survive later dialogue reflection.
pub fn pin_node(store: &AmrStore, id: &str, pinned: bool) -> Result<(), AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    let mut node = store
        .live_node(id)
        .ok_or_else(|| AmrError::MissingNode(id.to_string()))?;
    let has = node.tags.iter().any(|t| t == PINNED_TAG);
    if has == pinned {
        return Ok(());
    }
    if pinned {
        node.tags.push(PINNED_TAG.to_string());
    } else {
        node.tags.retain(|t| t != PINNED_TAG);
    }
    store.resave(&node)
}

/// Tag string for a Personal slot key.
pub fn slot_tag(slot_key: &str) -> String {
    format!("{SLOT_TAG_PREFIX}{}", slot_key.trim())
}

/// Stable node id for a Personal rolling slot (`personal-<12 hex>`).
pub fn personal_slot_id(slot_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("personal-slot\n{}", slot_key.trim()).as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("personal-{hex}")
}

/// True when the node was typed or edited by the user.
pub fn node_is_user_edited(node: &Node) -> bool {
    node.source == "user"
        || node
            .tags
            .iter()
            .any(|t| matches!(t.as_str(), "explicit" | "added" | "edited"))
}

/// True when the node was explicitly edited by the user or pinned.
/// Automatic reflection and dedup must never overwrite or supersede these.
pub fn node_is_edited_or_pinned(node: &Node) -> bool {
    node.tags.iter().any(|t| t == "edited" || t == PINNED_TAG)
}

/// True when the node carries the Personal pin tag.
pub fn node_is_pinned(node: &Node) -> bool {
    node.tags.iter().any(|t| t == PINNED_TAG)
}

/// True when dialogue reflection must leave this node alone.
pub fn node_is_protected(node: &Node) -> bool {
    node_is_user_edited(node) || node_is_pinned(node)
}

/// True when a node is tagged `private:sensitive` OR classifies as Tier B
/// sensitive on read (handling legacy untagged memories without deleting them).
pub fn node_is_private_sensitive(node: &Node) -> bool {
    node.tags
        .iter()
        .any(|t| t == crate::text_quality::PRIVATE_SENSITIVE_TAG)
        || [
            node.body.as_str(),
            node.why_saved.as_str(),
            node.learned.as_str(),
            node.continue_learning.as_str(),
        ]
        .into_iter()
        .any(|field| {
            crate::text_quality::classify_sensitivity(field)
                == crate::text_quality::Sensitivity::PersonalSensitive
        })
}

/// True when any field of a node holds a Tier A secret (so it must never be
/// fed into new generated memories, dreams, or ambient surfaces).
pub fn node_contains_tier_a_secret(node: &Node) -> bool {
    [
        node.body.as_str(),
        node.why_saved.as_str(),
        node.learned.as_str(),
        node.continue_learning.as_str(),
    ]
    .into_iter()
    .any(crate::text_quality::contains_tier_a_secret)
}

/// Slot key from a `slot:` tag, when present.
pub fn node_slot_key(node: &Node) -> Option<String> {
    node.tags.iter().find_map(|t| {
        t.strip_prefix(SLOT_TAG_PREFIX)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// What [`upsert_personal_slot`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotUpsert {
    /// Wrote or refreshed the rolling summary for this slot.
    Applied { id: String },
    /// An edited or pinned card already owns this slot.
    SkippedProtected { id: String },
    /// Nothing to write.
    SkippedEmpty,
}

/// Maintain one rolling Personal summary keyed by `slot_key`. Never overwrites
/// a user-edited or pinned row. Updates evidence, last_seen, and confidence on
/// the stable slot id; supersedes any older unprotected same-slot duplicates.
pub fn upsert_personal_slot(
    store: &AmrStore,
    group: PersonalGroup,
    slot_key: &str,
    summary: &str,
    confidence: f32,
    source: &str,
    now_ms: u64,
) -> Result<SlotUpsert, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    let slot_key = slot_key.trim();
    let summary = summary.trim();
    if slot_key.is_empty() || summary.is_empty() || summary.contains(['\n', '\r']) {
        return Ok(SlotUpsert::SkippedEmpty);
    }
    if !store.memory_writes() {
        return Err(AmrError::WritesOff);
    }
    let tag = slot_tag(slot_key);
    let id = personal_slot_id(slot_key);
    if store.is_forgotten(&id) || store.is_paused(&id) {
        return Ok(SlotUpsert::SkippedProtected { id });
    }
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let confidence = confidence.clamp(0.0, 1.0);

    let superseded = store.superseded_ids();
    let loaded = store.load_live();
    for other in loaded.nodes.iter().filter(|n| {
        n.id != id
            && !superseded.contains(&n.id)
            && n.node_type.is_user_model()
            && n.tags.iter().any(|t| t == &tag)
    }) {
        if node_is_protected(other) || store.is_paused(&other.id) {
            return Ok(SlotUpsert::SkippedProtected {
                id: other.id.clone(),
            });
        }
    }

    if let Some(existing) = store.live_node(&id) {
        if node_is_protected(&existing) {
            return Ok(SlotUpsert::SkippedProtected { id });
        }
        let mut node = existing;
        node.body = format!("{summary}\n");
        node.node_type = group.node_type();
        node.updated = stamp.clone();
        node.source = source.to_string();
        node.confidence = confidence.max(node.confidence);
        if !node.tags.iter().any(|t| t == &tag) {
            node.tags.push(tag);
        }
        if !node.tags.iter().any(|t| t == "dialogue_reflect") {
            node.tags.push("dialogue_reflect".into());
        }
        node.add_evidence(1);
        node.profile.last_seen = stamp;
        store.rewrite(&node)?;
        supersede_same_topic(store, &id)?;
        return Ok(SlotUpsert::Applied { id });
    }

    let draft = NodeDraft {
        id: id.clone(),
        node_type: group.node_type(),
        created: stamp.clone(),
        updated: stamp.clone(),
        source: source.to_string(),
        confidence,
        tags: vec![tag, "dialogue_reflect".into()],
        body: format!("{summary}\n"),
        sensitivity: super::write::sensitivity_for(summary),
        consent_ref: String::new(),
    };
    match store.remember(&draft) {
        Ok(_) => {}
        // A concurrent write or a tombstone won the slot. Do not revive or
        // unpause it; a later reflection can inspect the current card again.
        Err(AmrError::DuplicateId(_)) => return Ok(SlotUpsert::SkippedProtected { id }),
        Err(err) => return Err(err),
    }
    // Supersede any unprotected same-slot or same-topic leftovers.
    let loaded = store.load_live();
    let superseded = store.superseded_ids();
    for other in loaded.nodes.iter().filter(|n| {
        n.id != id
            && !superseded.contains(&n.id)
            && n.tags.iter().any(|t| t == &slot_tag(slot_key))
            && !node_is_protected(n)
    }) {
        let _ = store.link(&id, &other.id, EdgeRel::Supersedes);
    }
    supersede_same_topic(store, &id)?;
    Ok(SlotUpsert::Applied { id })
}

/// Everything Personal shows, as one readable Markdown file, grouped, with
/// where each line came from and when. Nothing is sent anywhere.
pub fn personal_export(store: &AmrStore, now_ms: u64) -> String {
    let (rows, locked) = memory_rows(store);
    let mut out = format!(
        "# What {} knows about you\n\nSaved {}.\n",
        crate::brand::product_name(),
        crate::oauth::unix_ms_to_rfc3339(now_ms)
    );
    for group in PersonalGroup::ALL {
        let mine: Vec<&MemoryRow> = rows.iter().filter(|r| r.group() == group).collect();
        if mine.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}\n\n", group.label()));
        for r in mine {
            let paused = if r.paused {
                " (paused)"
            } else if r.proposed {
                " (a guess, not used)"
            } else {
                ""
            };
            out.push_str(&format!(
                "- {}{paused} · {} · {}\n",
                r.text,
                r.source.label(),
                r.updated
            ));
        }
    }
    if rows.is_empty() {
        out.push_str("\nNothing learned yet.\n");
    }
    if locked > 0 {
        out.push_str(&format!(
            "\n{locked} private notes are locked and not listed.\n"
        ));
    }
    out
}

/// The first line of the generated USER.md. A USER.md that starts with it
/// was written by [`user_md_view`]; any other was written by hand.
pub const USER_MD_HEAD: &str =
    "Generated from About you. Change a fact on Personal; edits here are replaced.";

/// True when text looks like an assistant persona/SOUL/MEMORY directive or
/// steering prompt rather than a fact about the user.
fn is_soul_or_memory_directive(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let stripped = lower.trim_start_matches(['-', '*', ' ']);
    stripped.starts_with("tone:")
        || stripped.starts_with("persona:")
        || stripped.starts_with("identity:")
        || stripped.starts_with("voice:")
        || stripped.starts_with("soul:")
        || stripped.starts_with("memory:")
        || lower.contains("soul.md")
        || lower.contains("memory.md")
        || lower.contains("don't just plan")
        || lower.contains("dont just plan")
        || lower.contains("do not just plan")
        || lower.contains("summarize when done")
        || lower.contains("drive the desktop")
        || lower.contains("actually investigate")
}

fn is_user_md_row_safe(row: &MemoryRow) -> bool {
    let text = row.text.trim();
    if text.is_empty() || is_soul_or_memory_directive(text) {
        return false;
    }
    if row.source == SourceLink::User {
        return true;
    }
    super::admit::is_clean_fact_body(text)
}

/// USER.md as a read-only view of the facts: [`USER_MD_HEAD`], then each
/// category's facts under its heading, in [`Category::ALL`] order. Only rows
/// in use go in, and never a sealed one: the file is plain text on disk.
/// Assistant SOUL/MEMORY directives and raw chat noise are kept out.
pub fn user_md_view(rows: &[MemoryRow]) -> String {
    let mut out = format!("{USER_MD_HEAD}\n\n# User\n");
    let shown: Vec<&MemoryRow> = rows
        .iter()
        .filter(|r| r.in_use() && !r.sensitivity.sealed() && is_user_md_row_safe(r))
        .collect();
    for category in Category::ALL {
        let mut lines: Vec<&str> = Vec::new();
        for row in shown.iter().filter(|r| r.category == category) {
            let text = row.text.trim();
            if !lines.contains(&text) {
                lines.push(text);
            }
        }
        if lines.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}\n\n", category.label()));
        for line in lines {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if shown.is_empty() {
        out.push_str("\nNothing learned yet.\n");
    }
    out
}

/// What Wipe removed and what it couldn't open.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WipeReport {
    pub removed: usize,
    pub locked: usize,
}

/// Delete readable learned lines about the user from active memory: facts, likes,
/// routines, needs and how they like things done, forgotten ones too. Other
/// memory (projects, game scans, lessons) stays, and `index.sqlite` starts
/// over from it, so no wiped line's text is left in the index's file. The
/// wiki loses the page and index line of every node no longer on disk. The
/// dream reports lose every Merged or Retired line that names a node no
/// longer on disk, and every proposed USER.md line (each one quoted a
/// preference, and those all go), so a second Wipe after one that stopped
/// part way, or after an older Wipe, finishes the job. Only the user's
/// confirmed click or typing can wipe. Close automatic cleanup restore
/// paths; this is not a secure erase of independently retained backups.
pub fn wipe_user_model(store: &AmrStore, _ask: UserForget) -> Result<WipeReport, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    // A dream that read the lines first writes its report first.
    let _held = store.hold_reports()?;
    let (ids, locked) = store.user_model_ids_on_disk();
    let now = crate::now_ms();
    super::migrate::invalidate_undo(store, now)?;
    if let Some(mut record) = read_noise_record(store)
        && record.undone_ms.is_none()
    {
        record.undone_ms = Some(now);
        write_noise_record(store, &record)?;
    }
    purge_cleanup_backup_nodes(store, &ids)?;
    for id in &ids {
        store.purge(id)?;
    }
    store.drop_wiki_pages(&|id| !store.has_node_file(id))?;
    store.drop_dream_lines(&|id| !store.has_node_file(id), &|_| true)?;
    store.start_index_over()?;
    Ok(WipeReport {
        removed: ids.len(),
        locked,
    })
}

// A cleanup backup may include projects and locked nodes. Remove only the
// exact user-model IDs selected by Wipe. The backup directory and its index
// snapshots are not a secure-erase target; their app restore has been closed.
fn purge_cleanup_backup_nodes(store: &AmrStore, ids: &[String]) -> Result<(), AmrError> {
    let Some(folder) = super::migrate::backups_dir(store) else {
        return Ok(());
    };
    match fs::symlink_metadata(&folder) {
        Ok(metadata) if !metadata.is_dir() => return Ok(()),
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(AmrError::Io(err.to_string())),
    }
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(AmrError::Io(err.to_string())),
    };
    for entry in entries {
        let entry = entry.map_err(|err| AmrError::Io(err.to_string()))?;
        let name = entry.file_name();
        let own = name.to_str().is_some_and(|name| {
            let name = name.strip_suffix(".partial").unwrap_or(name);
            name.strip_prefix("amr-")
                .or_else(|| name.strip_prefix(NOISE_BACKUP_PREFIX))
                .is_some_and(|stamp| !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit()))
        });
        if !own
            || !entry
                .file_type()
                .map_err(|err| AmrError::Io(err.to_string()))?
                .is_dir()
        {
            continue;
        }
        let nodes = entry.path().join("nodes");
        let Ok(metadata) = fs::symlink_metadata(&nodes) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        for id in ids {
            let id = super::schema::NodeId::parse(id)?;
            for ext in ["md", "sealed", "tombstone", "paused"] {
                match fs::remove_file(nodes.join(format!("{}.{ext}", id.as_str()))) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(AmrError::Io(err.to_string())),
                }
            }
        }
    }
    Ok(())
}

/// Learned user-model rows (fact, preference, routine, need, mind prior),
/// newest first. Forgotten, superseded and stale nodes are left out; sealed
/// ones show only while they open. The count is sealed nodes that stayed shut.
pub fn memory_rows(store: &AmrStore) -> (Vec<MemoryRow>, usize) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    rows_where(store, &|n| !n.is_stale(now))
}

/// The Stale filter: rows [`memory_rows`] leaves out because they went
/// stale by `now_ms` (past `expires`, or long unseen for their category).
/// Nothing is deleted by going stale.
pub fn stale_rows(store: &AmrStore, now_ms: u64) -> Vec<MemoryRow> {
    rows_where(store, &|n| n.is_stale(now_ms)).0
}

fn rows_where(store: &AmrStore, keep: &dyn Fn(&Node) -> bool) -> (Vec<MemoryRow>, usize) {
    let loaded = store.load_live();
    let superseded = store.superseded_ids();
    let edges = store.edges().unwrap_or_default();
    let text_of = |id: &str| -> String {
        loaded
            .nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| first_line(&n.body))
            .unwrap_or_default()
    };
    let mut rows: Vec<MemoryRow> = loaded
        .nodes
        .iter()
        .filter(|n| {
            n.node_type.is_user_model()
                && !superseded.contains(&n.id)
                && !super::is_profile_excluded_source(&n.source)
                && keep(n)
        })
        .map(|n| {
            let mut beside = Vec::new();
            for edge in edges.iter().filter(|e| {
                e.from == n.id && matches!(e.rel, EdgeRel::Supersedes | EdgeRel::Contradicts)
            }) {
                let line = text_of(&edge.to);
                if !line.is_empty() && !beside.contains(&line) {
                    beside.push(line);
                }
            }
            row_of(n, store.is_paused(&n.id), beside)
        })
        .collect();
    rows.sort_by(|a, b| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
    (rows, loaded.locked)
}

fn row_of(n: &Node, paused: bool, beside: Vec<String>) -> MemoryRow {
    MemoryRow {
        text: first_line(&n.body),
        source: SourceLink::parse(&n.source),
        id: n.id.clone(),
        node_type: n.node_type,
        confidence: n.confidence,
        sensitivity: n.sensitivity,
        updated: n.updated.clone(),
        proposed: n.tags.iter().any(|t| t == PROPOSED_TAG),
        paused,
        beside,
        category: n.category(),
        category_label: n.category_name().to_string(),
        evidence: n.profile.evidence(),
        last_seen: n.last_seen().to_string(),
        aliases: n.profile.aliases.clone(),
        why_saved: n.why_saved.clone(),
        learned: n.learned.clone(),
        continue_learning: n.continue_learning.clone(),
        pinned: node_is_pinned(n),
        user_edited: node_is_user_edited(n),
        slot_key: node_slot_key(n),
        private_sensitive: node_is_private_sensitive(n),
    }
}

impl AmrStore {
    /// The row [`memory_rows`] would show once `draft` is remembered, without
    /// writing it. `None` when remembering it would be refused.
    pub fn preview_row(&self, draft: &NodeDraft) -> Option<MemoryRow> {
        super::admit::admit(&draft.source, &draft.tags, &draft.body).ok()?;
        let mut profile = super::schema::Profile::default();
        super::lexicon::fill(&mut profile, &draft.body, &[]);
        let node = Node {
            id: draft.id.clone(),
            node_type: draft.node_type,
            created: draft.created.clone(),
            updated: draft.updated.clone(),
            source: draft.source.clone(),
            confidence: draft.confidence,
            tags: draft.tags.clone(),
            body: crate::redact::redact_secrets(&draft.body),
            sensitivity: draft.sensitivity,
            profile,
            ..Node::default()
        };
        Some(row_of(&node, false, Vec::new()))
    }
}

/// `/memory` in chat: one line per row, or a plain empty line.
pub fn memory_text(store: &AmrStore) -> String {
    let (rows, locked) = memory_rows(store);
    let mut out: Vec<String> = rows.iter().map(MemoryRow::line).collect();
    if out.is_empty() {
        out.push("Nothing learned yet.".into());
    }
    if locked > 0 {
        out.push(format!("{locked} private notes are locked."));
    }
    out.join("\n")
}

/// Proof the user asked to forget: their click on Forget or their typing.
/// A forget the agent starts goes through the harness as a hard delete card
/// and never builds one of these.
#[derive(Debug)]
pub struct UserForget(());

impl UserForget {
    pub fn from_click() -> Self {
        Self(())
    }

    pub fn from_typing() -> Self {
        Self(())
    }
}

/// Edit a learned row: a new node in the user's words (`source: user`,
/// confidence 1) that supersedes the old one. Returns the new id.
pub fn edit_node(store: &AmrStore, id: &str, text: &str, now_ms: u64) -> Result<String, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    let text = text.trim();
    if text.is_empty() || text.contains(['\n', '\r']) {
        return Err(AmrError::BadFrontmatter("body".into()));
    }
    if super::signal::unsafe_to_learn(text).is_some() {
        return Err(AmrError::Refused(super::admit::Reject::TierASecret));
    }
    let loaded = store.load_live();
    let superseded = store.superseded_ids();
    let old = loaded
        .nodes
        .into_iter()
        .find(|n| n.id == id && !superseded.contains(&n.id))
        .ok_or_else(|| AmrError::MissingNode(id.to_string()))?;
    // A no-op neither approves a guess nor changes a paused/locked row.
    if old.body.trim() == text {
        return Ok(id.to_string());
    }
    // Pause is a sidecar tied to the row ID. A new replacement ID would
    // otherwise become recallable before the existing pause was transferred.
    if store.is_paused(id) {
        return Err(AmrError::Paused(
            "this note is paused; resume it before editing".into(),
        ));
    }
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let mut tags = super::task_pref::edited_tags(&old.tags);
    if crate::text_quality::classify_sensitivity(text)
        == crate::text_quality::Sensitivity::PersonalSensitive
        && !tags
            .iter()
            .any(|t| t == crate::text_quality::PRIVATE_SENSITIVE_TAG)
    {
        tags.push(crate::text_quality::PRIVATE_SENSITIVE_TAG.into());
    }
    let draft = NodeDraft {
        id: line_id(text),
        node_type: old.node_type,
        created: stamp.clone(),
        updated: stamp,
        source: "user".into(),
        confidence: 1.0,
        tags,
        body: format!("{text}\n"),
        sensitivity: if old.sensitivity.sealed() {
            old.sensitivity
        } else {
            super::write::sensitivity_for(text)
        },
        consent_ref: String::new(),
    };
    if draft.id == id {
        // Case/space corrections share an ID with the current row. Only
        // rewrite this row in its existing storage tier; don't touch a
        // different duplicate or change storage tiers in place.
        if draft.sensitivity != old.sensitivity {
            return Err(AmrError::DuplicateId(id.to_string()));
        }
        super::admit::admit(&draft.source, &draft.tags, &draft.body).map_err(AmrError::Refused)?;
        let mut node = old;
        node.body = crate::redact::redact_secrets(&draft.body);
        node.updated = draft.updated;
        node.source = draft.source;
        node.confidence = draft.confidence;
        node.tags = draft.tags;
        node.why_saved.clear();
        node.learned.clear();
        node.continue_learning.clear();
        store.rewrite(&node)?;
        return Ok(id.to_string());
    }
    let profile = super::schema::Profile {
        category: old.profile.category,
        ..Default::default()
    };
    let meta = super::store::ContextMeta {
        category: old.category,
        ..Default::default()
    };
    // Identical text may already belong to a different source, visibility
    // tier, paused row, or tombstone. An edit is not authorization to revive
    // that other node or replace this row's privacy with its stored tier.
    let new_id = store
        .remember_with_meta(&draft, &profile, &meta)?
        .as_str()
        .to_string();
    if new_id != id {
        store.link(&new_id, id, EdgeRel::Supersedes)?;
    }
    supersede_same_topic(store, &new_id)?;
    Ok(new_id)
}

/// Approve a proposed row. It becomes active, and any other active line on
/// the same topic is superseded. Approving twice leaves the row as it is.
pub fn approve_node(store: &AmrStore, id: &str, now_ms: u64) -> Result<String, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    let loaded = store.load_live();
    let Some(old) = loaded.nodes.into_iter().find(|n| n.id == id) else {
        return Err(AmrError::MissingNode(id.to_string()));
    };
    if !old.tags.iter().any(|t| t == PROPOSED_TAG) {
        return Ok(id.to_string());
    }
    if !store.memory_writes() {
        return Err(AmrError::WritesOff);
    }
    let mut node = old;
    node.tags.retain(|t| t != PROPOSED_TAG);
    if !node.tags.iter().any(|t| t == APPROVED_TAG) {
        node.tags.push(APPROVED_TAG.to_string());
    }
    node.updated = crate::oauth::unix_ms_to_rfc3339(now_ms);
    if node.confidence < REFLECT_MIN_CONFIDENCE {
        node.confidence = REFLECT_MIN_CONFIDENCE;
    }
    store.resave(&node)?;
    supersede_same_topic(store, id)?;
    Ok(id.to_string())
}

/// Drop a proposed row. A row that is not proposed is left as it is.
pub fn reject_node(
    store: &AmrStore,
    id: &str,
    ask: UserForget,
    now_ms: u64,
) -> Result<(), AmrError> {
    let loaded = store.load_live();
    let Some(node) = loaded.nodes.iter().find(|n| n.id == id) else {
        return Err(AmrError::MissingNode(id.to_string()));
    };
    if !node.tags.iter().any(|t| t == PROPOSED_TAG) {
        return Ok(());
    }
    forget_node(store, id, ask, now_ms)
}

/// One active user-model line per fact. The user's nicknames are given to
/// the new line first (see `apply_nicknames`). Then `new_id` supersedes every other
/// active line in its category that is the same fact in other words: the
/// same [`canonical_topic`] (`WoW` and `World of Warcraft` match), or, while
/// the store has an encoder, a cosine at or over [`NEAR_DUP_COSINE`]. The
/// newer text wins and keeps the sum of the evidence and the higher
/// confidence. Returns the ids it superseded.
pub fn supersede_same_topic(store: &AmrStore, new_id: &str) -> Result<Vec<String>, AmrError> {
    apply_nicknames(store, new_id);
    let (nodes, _) = store.recallable();
    let Some(new_node) = nodes.iter().find(|n| n.id == new_id) else {
        return Ok(Vec::new());
    };
    let topic = canonical_topic(&new_node.body);
    let new_body = norm_line(&new_node.body);
    let new_dk = crate::text_quality::dedup_key(&first_line(&new_node.body));
    let new_is_user = node_is_user_edited(new_node);
    let category = new_node.category();
    let encode = |text: &str| store.encoder().and_then(|e| e(first_line(text).as_str()));
    let new_vec = encode(&new_node.body);
    let same_fact = |other: &Node| {
        (!topic.is_empty() && canonical_topic(&other.body) == topic)
            || crate::text_quality::dedup_key(&first_line(&other.body)) == new_dk
            || new_vec.as_ref().is_some_and(|v| {
                encode(&other.body)
                    .is_some_and(|o| crate::static_embed::cosine(v, &o) >= NEAR_DUP_COSINE)
            })
    };
    let edges = store.edges().unwrap_or_default();
    let mut merged = new_node.clone();
    let mut out = Vec::new();
    for other in nodes.iter().filter(|n| {
        n.id != new_id
            && n.node_type.is_user_model()
            && n.category() == category
            && norm_line(&n.body) != new_body
            // Automatic anti-echo must never supersede edited, pinned, or
            // explicitly saved memories. Bare source:user seeds may still be
            // corrected when the user updates the fact in a later chat.
            && (new_is_user
                || !(node_is_edited_or_pinned(n)
                    || n.tags
                        .iter()
                        .any(|t| matches!(t.as_str(), "explicit" | "added"))))
            && same_fact(n)
    }) {
        let already = edges
            .iter()
            .any(|e| e.from == new_id && e.to == other.id && e.rel == EdgeRel::Supersedes);
        if already {
            continue;
        }
        store.link(new_id, &other.id, EdgeRel::Supersedes)?;
        merged.confidence = merged.confidence.max(other.confidence);
        merged.add_evidence(other.profile.evidence());
        out.push(other.id.clone());
    }
    if merged != *new_node {
        store.rewrite(&merged)?;
    }
    Ok(out)
}

/// [`topic_slug`] after known short names are spelled out, so "Plays WoW"
/// and "Plays World of Warcraft" share a topic.
pub fn canonical_topic(text: &str) -> String {
    let spelled: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            super::lexicon::spelled_out(w)
                .map(str::to_string)
                .unwrap_or_else(|| w.to_string())
        })
        .collect();
    topic_slug(&spelled.join(" "))
}

/// The user's own names ("X is my name for Y") as aliases. A new nickname
/// line gives X to every live fact that says Y; any other new fact gets the
/// nicknames for what it says. Runs on every user-model write that goes
/// through [`supersede_same_topic`]. Best effort: a fact that can't be
/// rewritten (a locked keyring) keeps the aliases it had.
fn apply_nicknames(store: &AmrStore, new_id: &str) {
    let (nodes, _) = store.recallable();
    let Some(new_node) = nodes.iter().find(|n| n.id == new_id) else {
        return;
    };
    if !new_node.node_type.is_user_model() {
        return;
    }
    let pairs: Vec<(String, String)> = nodes
        .iter()
        .filter(|n| n.node_type.is_user_model())
        .filter_map(|n| super::lexicon::nickname(&n.body))
        .collect();
    if pairs.is_empty() {
        return;
    }
    let targets: Vec<&Node> = match super::lexicon::nickname(&new_node.body) {
        Some(_) => nodes
            .iter()
            .filter(|n| n.id != new_id && n.node_type.is_user_model())
            .collect(),
        None => vec![new_node],
    };
    for node in targets {
        if super::lexicon::nickname(&node.body).is_some() {
            continue;
        }
        let mut profile = node.profile.clone();
        super::lexicon::fill(&mut profile, &node.body, &pairs);
        if profile != node.profile {
            let mut node = node.clone();
            node.profile = profile;
            let _ = store.rewrite(&node);
        }
    }
}

/// Facts recalled into a turn that its reply used ([`super::reply_uses`]):
/// each one's `last_seen` moves to `now_ms`, so a fact in use never goes
/// stale. `injected` is the recalled lines; a fact counts when one of its
/// body lines is among them. Best effort per fact (a locked keyring leaves
/// that one). Returns the ids it marked.
pub fn mark_recall_used(
    store: &AmrStore,
    injected: &[String],
    reply: &str,
    now_ms: u64,
) -> Vec<String> {
    if reply.trim().is_empty() || injected.is_empty() || !store.memory_writes() {
        return Vec::new();
    }
    let injected: Vec<String> = injected.iter().map(|l| norm_line(l)).collect();
    let (nodes, _) = store.recallable();
    let mut out = Vec::new();
    for node in nodes.iter().filter(|n| n.node_type.is_user_model()) {
        let recalled = node
            .body
            .lines()
            .map(norm_line)
            .any(|line| !line.is_empty() && injected.contains(&line));
        let mut aliases = node.profile.aliases.clone();
        aliases.extend(super::lexicon::aliases_for(&node.body));
        if recalled
            && super::lexicon::reply_uses(&node.body, &aliases, reply)
            && store.mark_seen(&node.id, now_ms).is_ok()
        {
            out.push(node.id.clone());
        }
    }
    out
}

/// Most facts of one category the USER block holds.
pub const USER_PER_CATEGORY: usize = 5;

/// The USER block's facts: in each category the best `per_category` rows by
/// confidence × recency (recency halves every `half_life_secs` since the row
/// was last seen), then taken round robin across categories, best first, so
/// one busy category never crowds the others out. Rows not in use are left
/// out.
pub fn best_per_category(
    rows: Vec<MemoryRow>,
    now_ms: u64,
    half_life_secs: f64,
    per_category: usize,
) -> Vec<MemoryRow> {
    let score = |row: &MemoryRow| {
        let seen = crate::pulse_sources::parse_date_ms(&row.last_seen).unwrap_or(0);
        let age = now_ms.saturating_sub(seen) as f64 / 1000.0;
        let recency = if half_life_secs > 0.0 {
            0.5f64.powf(age / half_life_secs)
        } else {
            1.0
        };
        f64::from(row.confidence) * recency
    };
    let mut by_category: Vec<Vec<(f64, MemoryRow)>> = Category::ALL
        .iter()
        .map(|category| {
            let mut group: Vec<(f64, MemoryRow)> = rows
                .iter()
                .filter(|r| r.in_use() && r.category == *category)
                .map(|r| (score(r), r.clone()))
                .collect();
            group.sort_by(|a, b| {
                b.0.total_cmp(&a.0)
                    .then_with(|| b.1.last_seen.cmp(&a.1.last_seen))
                    .then_with(|| a.1.id.cmp(&b.1.id))
            });
            group.truncate(per_category);
            group
        })
        .collect();
    let mut out = Vec::new();
    for round in 0..per_category {
        let mut this_round: Vec<(f64, MemoryRow)> = by_category
            .iter_mut()
            .filter_map(|group| group.get(round).cloned())
            .collect();
        this_round.sort_by(|a, b| b.0.total_cmp(&a.0));
        out.extend(this_round.into_iter().map(|(_, row)| row));
    }
    out
}

/// Topic key for a line. Times, weekdays and stopwords drop out, so
/// "lunch on Monday" and "lunch on Friday" share `lunch`.
pub fn topic_slug(text: &str) -> String {
    const STOP: &[&str] = &[
        "the", "and", "not", "but", "you", "your", "are", "was", "for", "with", "that", "this",
        "its", "it's", "is", "at", "on", "a", "an", "my", "to", "of", "in", "it", "be", "do", "me",
        "we",
    ];
    const WHEN: &[&str] = &[
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
        "noon",
        "midnight",
        "today",
        "tomorrow",
        "am",
        "pm",
    ];
    let mut kept = Vec::new();
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if word.len() <= 2 || STOP.contains(&word) || WHEN.contains(&word) {
            continue;
        }
        if word.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        kept.push(word.to_string());
    }
    kept.join("-")
}

fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Forget one node because the user asked: tombstone, out of
/// `index.sqlite`, and one line (id only) in `dreams/forget-<date>.md`.
pub fn forget_node(
    store: &AmrStore,
    id: &str,
    _ask: UserForget,
    now_ms: u64,
) -> Result<(), AmrError> {
    store.forget(id)?;
    let date: String = crate::oauth::unix_ms_to_rfc3339(now_ms)
        .chars()
        .take(10)
        .collect();
    let dir = store.root().join("dreams");
    fs::create_dir_all(&dir).map_err(|err| AmrError::Io(err.to_string()))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("forget-{date}.md")))
        .map_err(|err| AmrError::Io(err.to_string()))?;
    writeln!(file, "- forgot {id} (you asked)").map_err(|err| AmrError::Io(err.to_string()))
}

/// Undo [`forget_node`]: lift the node's tombstone, re-index it if needed, and
/// remove its `- forgot <id> (you asked)` note from `dreams/forget-*.md`.
pub fn undo_forget_node(store: &AmrStore, id: &str) -> Result<(), AmrError> {
    store.unforget(id)?;
    let dir = store.root().join("dreams");
    if dir.is_dir() {
        let marker = format!("- forgot {id} (you asked)");
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !name.starts_with("forget-") || !name.ends_with(".md") {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else {
                    continue;
                };
                let kept: Vec<&str> = text.lines().filter(|line| line.trim() != marker).collect();
                if kept.len() == text.lines().count() {
                    continue;
                }
                if kept.is_empty() {
                    let _ = fs::remove_file(&path);
                } else {
                    let mut out = kept.join("\n");
                    out.push('\n');
                    fs::write(&path, out).map_err(|err| AmrError::Io(err.to_string()))?;
                }
            }
        }
    }
    Ok(())
}

/// The marker files beside nodes in `nodes/`, as `(id, extension)`.
fn node_markers(store: &AmrStore) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(store.root().join("nodes")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let ext = path.extension()?.to_str()?;
            matches!(ext, "tombstone" | "paused")
                .then(|| Some((path.file_stem()?.to_str()?.to_string(), ext.to_string())))?
        })
        .collect()
}

/// User-model nodes the user forgot. Nodes that retention, a dream or a
/// cleanup retired say so in a `by:` line and are left out.
fn user_forgotten(store: &AmrStore) -> Vec<Node> {
    let asked: std::collections::BTreeSet<String> = node_markers(store)
        .into_iter()
        .filter(|(_, ext)| ext == "tombstone")
        .map(|(id, _)| id)
        .filter(|id| {
            let marker = store.root().join("nodes").join(format!("{id}.tombstone"));
            fs::read_to_string(marker)
                .is_ok_and(|text| !text.lines().any(|l| l.starts_with("by: ")))
        })
        .collect();
    if asked.is_empty() {
        return Vec::new();
    }
    store
        .load_forgotten()
        .nodes
        .into_iter()
        .filter(|n| asked.contains(&n.id) && n.node_type.is_user_model())
        .collect()
}

impl AmrStore {
    /// The `chat:<thread>#<turn>` sources of cards the user forgot and has
    /// not restored. Reflect learns nothing more from those turns.
    pub fn forgotten_turns(&self) -> std::collections::BTreeSet<String> {
        user_forgotten(self)
            .iter()
            .map(|n| SourceLink::parse(&n.source))
            .filter(|s| matches!(s, SourceLink::Chat { turn: Some(_), .. }))
            .map(|s| s.target())
            .collect()
    }

    /// Cards the user took out of use, and the cards still in use. The first
    /// list holds forgotten and paused cards, then cards the user's own edit
    /// replaced. Both are empty when the user took nothing out of use.
    pub fn cards_set_aside(&self) -> (Vec<Node>, Vec<Node>) {
        let mut aside = user_forgotten(self);
        let live = self.load_live().nodes;
        let superseded = self.superseded_ids();
        let edited: std::collections::BTreeSet<String> = if superseded.is_empty() {
            Default::default()
        } else {
            let by_user: std::collections::BTreeSet<&str> = live
                .iter()
                .filter(|n| n.tags.iter().any(|t| t == "edited"))
                .map(|n| n.id.as_str())
                .collect();
            self.edges()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| {
                    e.rel == EdgeRel::Supersedes
                        && by_user.contains(e.from.as_str())
                        && superseded.contains(&e.to)
                })
                .map(|e| e.to)
                .collect()
        };
        let mut in_use = Vec::new();
        for mut node in live {
            if !node.node_type.is_user_model() {
                continue;
            }
            if edited.contains(&node.id) {
                // The edit keeps the slot; only the old words are set aside.
                node.tags.retain(|t| !t.starts_with(SLOT_TAG_PREFIX));
                aside.push(node);
            } else if superseded.contains(&node.id) {
                continue;
            } else if self.is_paused(&node.id) {
                aside.push(node);
            } else if !node.tags.iter().any(|t| t == PROPOSED_TAG) {
                in_use.push(node);
            }
        }
        if aside.is_empty() {
            in_use.clear();
        }
        (aside, in_use)
    }
}

/// Drop every line that repeats a forgotten node from a memory document body.
/// Bullets and case don't matter.
pub fn strip_forgotten(store: &AmrStore, content: &str) -> String {
    let forgotten = forgotten_lines(store);
    if forgotten.is_empty() {
        return content.to_string();
    }
    let kept: Vec<&str> = content
        .lines()
        .filter(|l| !forgotten.contains(&norm_line(l)))
        .collect();
    let mut out = kept.join("\n");
    if content.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Lines of forgotten nodes that no live node still holds: a dream merge
/// tombstones one copy of a line another node keeps, and that is not a forget.
fn forgotten_lines(store: &AmrStore) -> Vec<String> {
    let live: std::collections::BTreeSet<String> = store
        .recallable()
        .0
        .iter()
        .flat_map(|n| n.body.lines().map(norm_line).collect::<Vec<_>>())
        .collect();
    store
        .load_forgotten()
        .nodes
        .iter()
        .flat_map(|n| n.body.lines().map(norm_line).collect::<Vec<_>>())
        .filter(|l| !l.is_empty() && !live.contains(l))
        .collect()
}

fn norm_line(line: &str) -> String {
    let t = line.trim();
    let t = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .unwrap_or(t);
    t.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// What reflect would change in USER.md. Shown to the user; never written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReflectDiff {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl ReflectDiff {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    /// `+ line` / `- line`, removals first.
    pub fn render(&self) -> String {
        let mut out: Vec<String> = self.remove.iter().map(|l| format!("- {l}")).collect();
        out.extend(self.add.iter().map(|l| format!("+ {l}")));
        out.join("\n")
    }
}

/// Plain learned rows at or over [`REFLECT_MIN_CONFIDENCE`] that USER.md
/// lacks, and USER.md lines a forgotten or superseded node still holds.
/// Sealed nodes are never proposed: USER.md is plain text.
pub fn reflect_diff(store: &AmrStore, user_md: &str) -> ReflectDiff {
    let have: Vec<String> = user_md.lines().map(norm_line).collect();
    let (nodes, _) = store.recallable();
    let mut diff = ReflectDiff::default();
    for node in nodes.iter().filter(|n| proposable(n)) {
        let line = node
            .body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if !line.is_empty()
            && !have.contains(&norm_line(line))
            && !diff.add.iter().any(|l| l == line)
        {
            diff.add.push(line.to_string());
        }
    }
    let superseded = store.superseded_ids();
    let live: std::collections::BTreeSet<String> = nodes
        .iter()
        .flat_map(|n| n.body.lines().map(norm_line).collect::<Vec<_>>())
        .collect();
    let mut stale = forgotten_lines(store);
    stale.extend(
        store
            .load_live()
            .nodes
            .into_iter()
            .filter(|n| superseded.contains(&n.id))
            .flat_map(|n| n.body.lines().map(norm_line).collect::<Vec<_>>())
            .filter(|l| !l.is_empty() && !live.contains(l)),
    );
    for line in user_md.lines() {
        if stale.contains(&norm_line(line)) {
            diff.remove.push(line.trim().to_string());
        }
    }
    diff
}

fn proposable(node: &Node) -> bool {
    matches!(
        node.node_type,
        NodeType::Fact | NodeType::Preference | NodeType::Routine | NodeType::Need
    ) && !node.sensitivity.sealed()
        && node.confidence >= REFLECT_MIN_CONFIDENCE
        && !node.source.starts_with("pulse:")
        && !is_soul_or_memory_directive(&node.body)
        && (node.source == "user" || super::admit::is_clean_fact_body(&node.body))
}

const NOISE_RECORD: &str = "noise_cleanup.json";
const NOISE_BACKUP_PREFIX: &str = "noise-";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct NoiseCleanupRecord {
    backup: String,
    done_ms: Option<u64>,
    archived_ids: Vec<String>,
    undone_ms: Option<u64>,
}

/// Outcome of [`purge_raw_chat_noise`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NoiseCleanupReport {
    /// Node ids archived/tombstoned by this cleanup pass.
    pub archived_ids: Vec<String>,
    /// Number of noisy nodes archived.
    pub cleaned: usize,
    /// Sealed nodes that could not be opened and were left untouched.
    pub locked: usize,
    /// Timestamp of the pre-cleanup backup under `{config}/backups/noise-<ms>`.
    pub backup_ms: Option<u64>,
}

fn noise_record_path(store: &AmrStore) -> std::path::PathBuf {
    store.root().join(NOISE_RECORD)
}

fn read_noise_record(store: &AmrStore) -> Option<NoiseCleanupRecord> {
    let text = fs::read_to_string(noise_record_path(store)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_noise_record(store: &AmrStore, record: &NoiseCleanupRecord) -> Result<(), AmrError> {
    let text = serde_json::to_string_pretty(record).map_err(|e| AmrError::Io(e.to_string()))?;
    let path = noise_record_path(store);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{text}\n")).map_err(|e| AmrError::Io(e.to_string()))?;
    fs::rename(&tmp, &path).map_err(|e| AmrError::Io(e.to_string()))
}

/// True when `node` is a legacy verbatim chat/command/chitchat card that does
/// not belong in Personal memory. Explicit user-authored nodes (`source == "user"`
/// or tagged `explicit`/`added`/`edited`) and structured internal scope/pulse
/// nodes are never flagged.
pub fn is_raw_chat_noise_node(node: &Node) -> bool {
    if !node.node_type.is_user_model() || super::is_profile_excluded_source(&node.source) {
        return false;
    }
    if node.source == "user"
        || node
            .tags
            .iter()
            .any(|t| matches!(t.as_str(), "explicit" | "added" | "edited"))
    {
        return false;
    }
    if node.source.starts_with("scope-summary:")
        || node.source.starts_with("pulse:")
        || node.source.starts_with("span:")
        || node.source == "chips"
    {
        return false;
    }
    if is_soul_or_memory_directive(&node.body) {
        return true;
    }
    super::admit::admit(&node.source, &node.tags, &node.body).is_err()
}

/// Safely archive (tombstone) legacy verbatim chat, chitchat, QA check, and
/// imperative command cards from `store`, writing a backup first so
/// [`undo_raw_chat_noise_cleanup`] can restore them cleanly.
pub fn purge_raw_chat_noise(store: &AmrStore, now_ms: u64) -> Result<NoiseCleanupReport, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    super::migrate::prune_backups_with_prefix(store, NOISE_BACKUP_PREFIX, now_ms)?;
    if !store.is_initialized() {
        return Ok(NoiseCleanupReport::default());
    }
    let _held = store.hold_reports()?;
    let loaded = store.load_live();
    let mut doomed: Vec<Node> = loaded
        .nodes
        .into_iter()
        .filter(is_raw_chat_noise_node)
        .collect();
    if doomed.is_empty() {
        return Ok(NoiseCleanupReport {
            archived_ids: Vec::new(),
            cleaned: 0,
            locked: loaded.locked,
            backup_ms: None,
        });
    }
    doomed.sort_by(|a, b| a.id.cmp(&b.id));
    let backup_name = format!("{NOISE_BACKUP_PREFIX}{now_ms}");
    let backup_dir = super::migrate::backups_dir(store)
        .ok_or_else(|| AmrError::Io("no folder for the backup".into()))?
        .join(&backup_name);
    if !backup_dir.is_dir() {
        super::migrate::write_backup(store.root(), &backup_dir)?;
    }

    let date: String = crate::oauth::unix_ms_to_rfc3339(now_ms)
        .chars()
        .take(10)
        .collect();
    let mut archived_ids = Vec::with_capacity(doomed.len());
    let mut quotes = std::collections::BTreeSet::new();
    for node in &doomed {
        let id = super::schema::NodeId::parse(&node.id)?;
        if !node.sensitivity.sealed() {
            quotes.insert(super::dream::report_quote(node));
        }
        store.write_tombstone(
            &id,
            now_ms,
            &format!("by: noise_cleanup {date}\nreason: raw_chat_noise\n"),
        )?;
        archived_ids.push(node.id.clone());
    }
    let archived_set: std::collections::BTreeSet<&str> =
        archived_ids.iter().map(String::as_str).collect();
    store.drop_dream_lines(&|id| archived_set.contains(id), &|line| {
        quotes.contains(line)
    })?;
    store.start_index_over()?;
    write_noise_record(
        store,
        &NoiseCleanupRecord {
            backup: backup_name,
            done_ms: Some(now_ms),
            archived_ids: archived_ids.clone(),
            undone_ms: None,
        },
    )?;
    let cleaned = archived_ids.len();
    Ok(NoiseCleanupReport {
        archived_ids,
        cleaned,
        locked: loaded.locked,
        backup_ms: Some(now_ms),
    })
}

/// Undo the most recent [`purge_raw_chat_noise`] run within
/// [`super::BACKUP_KEEP_DAYS`], lifting its tombstones and rebuilding the index.
pub fn undo_raw_chat_noise_cleanup(store: &AmrStore, now_ms: u64) -> Result<bool, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    if read_noise_record(store).is_none() {
        return Ok(false);
    }
    let _held = store.hold_reports()?;
    let Some(mut record) = read_noise_record(store) else {
        return Ok(false);
    };
    let Some(done_ms) = record.done_ms else {
        return Ok(false);
    };
    if record.undone_ms.is_some()
        || record.archived_ids.is_empty()
        || now_ms >= done_ms + super::BACKUP_KEEP_DAYS * DAY_MS
    {
        return Ok(false);
    }
    if let Some(backup_dir) = super::migrate::backups_dir(store).map(|d| d.join(&record.backup)) {
        if backup_dir.join("nodes").is_dir() {
            for id in &record.archived_ids {
                for ext in ["md", "sealed"] {
                    let src = backup_dir.join("nodes").join(format!("{id}.{ext}"));
                    let dst = store.root().join("nodes").join(format!("{id}.{ext}"));
                    if src.is_file() && !dst.is_file() {
                        fs::copy(&src, &dst).map_err(|e| AmrError::Io(e.to_string()))?;
                    }
                }
            }
        }
    }
    for id in &record.archived_ids {
        store.revive(id)?;
    }
    if store.index_path().is_file() {
        store.start_index_over()?;
    }
    record.undone_ms = Some(now_ms);
    write_noise_record(store, &record)?;
    Ok(true)
}
