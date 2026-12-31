//! Agent Memory Repo, milestone 0.
//!
//! Local files under `{config}/amr`. Nothing here is synced: do not add `amr/`
//! to hub sync in M0. A node is plain markdown you can `cat` or commit yourself.
//! `remember` redacts secrets before the file is written. There is no network
//! and no daemon. Spike-5a adds `index.sqlite`, an FTS5 index rebuilt from the
//! plain node files ([`AmrStore::rebuild_index`]); the files stay the truth.
//!
//! ```text
//! amr/
//!   README.md          amr_schema: 1, plus the conventions
//!   nodes/<id>.md      one preference, fact, decision, trail, person, or project
//!   edges/edges.jsonl  one JSON edge per line
//!   dreams/            reports, such as the one-time import-<date>.md
//! ```
//!
//! `/recall` stays on SOUL/USER/MEMORY when `app.json` omits `memory_backend`
//! or sets `"legacy"`. A missing `app.json` is a new install: `load` picks
//! `"memory_backend": "amr"` and still reads the legacy files. A default
//! `AppConfig` save omits the key. `memory_migrated` records that choice and
//! does not override an omitted key. M0 does not migrate old files, does not
//! dream, and does not take writes from `/learn`, `/memory`, or the Pulse ledger.
//!
//! M1–M2 (only when the backend is `amr`): new remembers go here instead of
//! MEMORY.md ([`remember_line`]), `/recall` reads this store and the legacy
//! files together, `forget` leaves a tombstone (`nodes/<id>.tombstone`, the
//! node stays on disk), and [`import_legacy`] copies LearningState insights
//! and durable chip preferences in once, with deterministic ids.
//! Scratch is a flag on [`AmrStore`]: `remember` and `link` then return
//! [`AmrError::Scratch`] and write nothing.
//!
//! Spike-4b tiers: a [`Sensitivity::Plain`] node stays `nodes/<id>.md`. A
//! personal or sensitive node is sealed at rest as `nodes/<id>.sealed` by the
//! store's [`Sealer`] (AEAD, key in the OS keyring; nyx-agent provides
//! it). No sealer, or a locked one, means [`AmrError::Paused`] and no write.
//! This crate stays free of crypto: it only calls the trait.
//!
//! Spike-5a user model: `fact`, `preference`, `routine`, `need` and
//! `mind_prior` nodes, written by rule-based signal writers ([`note_chat`],
//! corrections with `supersedes` / `contradicts` edges, edits, Pulse ledger
//! lines, card signals, usage), listed with their source by [`memory_rows`],
//! edited by [`edit_node`] and forgotten by [`forget_node`]. Reflect returns a
//! [`ReflectDiff`]; nothing writes USER.md on its own.

mod admit;
mod dream;
mod dream_model;
pub(crate) mod edge_orset;
mod graph;
mod import;
mod index;
mod lexicon;
mod migrate;
mod rollup;
mod schema;
mod signal;
mod store;
mod task_pref;
mod user_model;
mod wiki;
mod write;

pub use crate::text_quality::PRIVATE_SENSITIVE_TAG;
pub use admit::{is_clean_fact_body, is_explicit, profile_admit, Reject};
pub use dream::{
    dream_report_path, latest_dream, DreamMerge, DreamOpts, DreamReport, DreamRetire, PruneReport,
    DREAM_DUP_JACCARD, DREAM_PROPOSE_CONFIDENCE, DREAM_RECENT_DAYS, DREAM_STALE_BELOW,
    DREAM_TAG_JACCARD, DREAM_TTL_DAYS,
};
pub use dream_model::{
    allows_direct_core_write, allows_lesson_write, morning_text, stage_core_line, CoreWriter,
    DreamPhase, DreamPhaseError, DreamStep, ModelDreamOpts, ModelDreamReport, MorningNote,
    StagedCore, MODEL_DREAM_OUTPUT_TOKEN_CAP, MORNING_CARD_SOURCE,
};
pub use graph::{GraphEdge, GraphNode, MemoryGraph, GRAPH_NODE_CAP};
pub use import::{
    durable_chip_prefs, import_legacy, write_import_report, ImportReport, ImportTally,
};
pub use index::{AmrIndex, NodeIndexMeta, INDEX_FILE};
pub use lexicon::{aliases_for, category_for, nickname, reply_uses, ALIAS_CAP};
pub use migrate::{
    migrate_profile, migration_notice, undo_profile_migration, CleanupNotice, MigrateOutcome,
    BACKUP_KEEP_DAYS,
};
pub use rollup::{
    drive_label, files_rollup_line, game_title, history_rollup, library_rollup, reactions_rollup,
    scope_node_id, write_rollups, RollupFact, RollupWrite, FILES_ROLLUP_SOURCE,
    HISTORY_ROLLUP_SOURCE, LIBRARY_ROLLUP_KEY, LIBRARY_ROLLUP_SOURCE, REACTIONS_ROLLUP_KEY,
    REACTIONS_ROLLUP_SOURCE, ROLLUP_SLOTS,
};
pub use schema::{
    Category, Edge, EdgeRel, Node, NodeDraft, NodeHit, NodeId, NodeType, Profile, Sensitivity,
    AMR_SCHEMA, EVIDENCE_CAP, EVIDENCE_STEP,
};
pub use signal::{
    detect_correction, guess_line, import_pulse_ledger, note_card_signal, note_chat, note_context,
    note_usage, note_user_edit, propose_line, pulse_ledger_dual, skip_remember_line,
    unsafe_to_learn, user_model_type, ChatLine, Correction, Noted, Usage, GUESS_CONFIDENCE,
};
pub use store::{
    AmrStore, ContextMeta, Encoder, ForgetReport, Meaning, RecallOpts, RecallReport,
    SYNC_BACKUP_KEEP_DAYS,
};
pub use task_pref::{
    decide as decide_task, entries as task_entries, is_question as is_task_question,
    question as task_question, save as save_task_pref, Answer as TaskAnswer, Entry as TaskEntry,
    Next as TaskNext, SaveError as TaskSaveError, TaskKind, Unsure as TaskUnsure,
};
pub use user_model::{
    add_fact, approval_samples, approve_node, best_per_category, calibrate_reflect_min,
    canonical_topic, edit_node, forget_node, is_raw_chat_noise_node, mark_recall_used, memory_rows,
    memory_text, node_contains_tier_a_secret, node_is_edited_or_pinned, node_is_pinned,
    node_is_private_sensitive, node_is_protected, node_is_user_edited, node_slot_key, pause_node,
    personal_export, personal_slot_id, pin_node, purge_raw_chat_noise, reflect_diff,
    reflect_threshold_log, reject_node, search_rows, slot_tag, stale_rows, strip_forgotten,
    supersede_same_topic, topic_slug, undo_forget_node, undo_raw_chat_noise_cleanup,
    upsert_personal_slot, user_md_view, wipe_user_model, ApprovalSample, MemoryRow,
    NoiseCleanupReport, PersonalGroup, ReflectDiff, SlotUpsert, SourceLink, UserForget, WipeReport,
    DIALOGUE_REFLECT_SOURCE, NEAR_DUP_COSINE, PINNED_TAG, PROPOSED_TAG, REFLECT_MIN_CONFIDENCE,
    SLOT_TAG_PREFIX, USER_MD_HEAD, USER_PER_CATEGORY,
};
pub use wiki::{WikiReport, WIKI_DIR};
pub use write::{
    line_id, node_type_for, remember_context, remember_line, sensitivity_for, trail_id,
    ContextCard, LineWrite, Remembered,
};

/// `source` of a node a local indexer wrote (Spike-8a): `scope:<scope key>`.
/// The dream leaves these alone; "Forget these" in Settings retires them.
pub const SCOPE_SOURCE_PREFIX: &str = "scope:";

/// A node from this source never shows on Personal or enters the agent's
/// `<user>` profile block: installed apps, folder files, per-site browsing
/// lines and machine state are not facts about who the user is.
/// Settings > Permissions still lists them ("Forget these" retires them)
/// and on-demand library queries still read `ScopeIndex::recallable`.
pub fn is_profile_excluded_source(source: &str) -> bool {
    source.starts_with("scope:apps") || is_raw_grant_source(source)
}

/// A grant whose lines are never stored as memory: folder files, per-site
/// browsing and machine state. Installed apps are stored (library queries
/// read them) but kept off the profile by [`is_profile_excluded_source`].
pub fn is_raw_grant_source(source: &str) -> bool {
    source.starts_with("scope:files:")
        || source.starts_with("scope:browser_history:")
        || source.starts_with("scope:system_state")
}

/// Seals and opens personal and sensitive nodes. `aad` binds a node to its id.
/// Errors are plain sentences for the user and never carry key material.
pub trait Sealer: Send + Sync {
    fn seal(&self, aad: &str, plain: &str) -> Result<String, String>;
    fn open(&self, aad: &str, sealed: &str) -> Result<String, String>;
}

/// Why a schema, store, or adapter call refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmrError {
    /// The markdown did not open and close a `---` frontmatter block.
    MissingFrontmatter,
    /// `type:` was not one of the six schema types.
    UnknownType(String),
    /// A frontmatter line was missing, repeated, or not `key: value`.
    BadFrontmatter(String),
    /// `confidence` was missing, not a number, or outside 0.0–1.0.
    ConfidenceOutOfRange,
    /// The id was empty, too long, started with `-`, or left `[a-z0-9-]`.
    BadId(String),
    /// `nodes/<id>.md` is already there. Remember does not overwrite.
    DuplicateId(String),
    /// `link` names a node file that is not in the store.
    MissingNode(String),
    /// Scratch is on. Nothing was written.
    Scratch,
    /// This backend does not take that write. Legacy keeps its own files.
    Unsupported,
    /// A node file or the edge log could not be read or written.
    Io(String),
    /// One `edges.jsonl` line was not an edge object.
    BadEdge(String),
    /// A personal or sensitive node can't be sealed right now (no keyring,
    /// missing key). Learning pauses; nothing was written.
    Paused(String),
    /// Memory writes are off. Nothing was written.
    WritesOff,
    /// Not a fact about the user ([`profile_admit`]). Nothing was written.
    Refused(Reject),
}

impl std::fmt::Display for AmrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingFrontmatter => write!(f, "missing amr frontmatter"),
            Self::UnknownType(kind) => write!(f, "unknown amr node type: {kind}"),
            Self::BadFrontmatter(detail) => write!(f, "bad amr frontmatter: {detail}"),
            Self::ConfidenceOutOfRange => write!(f, "amr confidence must be from 0.0 to 1.0"),
            Self::BadId(id) => write!(f, "bad amr node id: {id}"),
            Self::DuplicateId(id) => write!(f, "amr node already exists: {id}"),
            Self::MissingNode(id) => write!(f, "amr node is missing: {id}"),
            Self::Scratch => write!(f, "scratch: amr writes are off"),
            Self::Unsupported => write!(f, "this memory backend does not support that write"),
            Self::Io(detail) => write!(f, "amr io: {detail}"),
            Self::BadEdge(detail) => write!(f, "bad amr edge: {detail}"),
            Self::Paused(why) => write!(f, "learning paused: {why}"),
            Self::WritesOff => write!(f, "memory writes are off"),
            Self::Refused(why) => write!(f, "not a fact about the user: {why}"),
        }
    }
}

impl std::error::Error for AmrError {}

/// Which store `/recall` reads. Missing settings stay [`Legacy`](Self::Legacy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryBackend {
    /// SOUL.md, USER.md, MEMORY.md, and learned insights.
    #[default]
    Legacy,
    /// `{config}/amr` nodes.
    Amr,
}

impl MemoryBackend {
    /// Default saves skip the settings key when this is true.
    pub fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy)
    }
}

/// Host-facing memory seam (harness design §9.4).
///
/// `recall`, `note`, `reflect`, `forget` and `scratch` (Spike-5a), plus the
/// M0 `remember` and `link`. Scratch is set on [`AmrStore`]; `scratch` reads
/// it, and every write then refuses.
pub trait MemoryEngine {
    /// Display lines for `/recall`. An empty store is an empty vec.
    fn recall(&self, query: &str) -> Vec<String>;

    /// Note one chat line during the chat (a correction supersedes).
    /// Legacy returns [`AmrError::Unsupported`].
    fn note(&self, line: &ChatLine<'_>, now_ms: u64) -> Result<Noted, AmrError>;

    /// What reflect would change in USER.md. Never writes.
    fn reflect(&self, user_md: &str) -> ReflectDiff;

    /// Write one node. Legacy returns [`AmrError::Unsupported`].
    fn remember(&self, draft: &NodeDraft) -> Result<NodeId, AmrError>;

    /// Record one edge. Legacy returns [`AmrError::Unsupported`].
    fn link(&self, from: &str, to: &str, rel: EdgeRel) -> Result<(), AmrError>;

    /// Tombstone one node so recall stops returning it. Legacy returns
    /// [`AmrError::Unsupported`].
    fn forget(&self, id: &str) -> Result<(), AmrError>;

    /// True when this chat is scratch: nothing is written.
    fn scratch(&self) -> bool;
}

impl MemoryEngine for AmrStore {
    fn recall(&self, query: &str) -> Vec<String> {
        AmrStore::recall(self, query)
            .into_iter()
            .map(|hit| hit.display())
            .collect()
    }

    fn note(&self, line: &ChatLine<'_>, now_ms: u64) -> Result<Noted, AmrError> {
        note_chat(self, line, now_ms)
    }

    fn reflect(&self, user_md: &str) -> ReflectDiff {
        reflect_diff(self, user_md)
    }

    fn remember(&self, draft: &NodeDraft) -> Result<NodeId, AmrError> {
        AmrStore::remember(self, draft)
    }

    fn link(&self, from: &str, to: &str, rel: EdgeRel) -> Result<(), AmrError> {
        AmrStore::link(self, from, to, rel)
    }

    fn forget(&self, id: &str) -> Result<(), AmrError> {
        AmrStore::forget(self, id)
    }

    fn scratch(&self) -> bool {
        self.is_scratch()
    }
}

/// Today's files. `recall` is [`crate::host_safety::recall_hits`]. Writes stay
/// where they already are; this adapter does not move them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMemory {
    corpus: Vec<(String, String)>,
}

impl LegacyMemory {
    pub fn new(corpus: Vec<(String, String)>) -> Self {
        Self { corpus }
    }
}

impl MemoryEngine for LegacyMemory {
    fn recall(&self, query: &str) -> Vec<String> {
        let refs: Vec<(&str, &str)> = self
            .corpus
            .iter()
            .map(|(name, body)| (name.as_str(), body.as_str()))
            .collect();
        crate::host_safety::recall_hits(query, &refs)
    }

    fn note(&self, _line: &ChatLine<'_>, _now_ms: u64) -> Result<Noted, AmrError> {
        Err(AmrError::Unsupported)
    }

    fn reflect(&self, _user_md: &str) -> ReflectDiff {
        ReflectDiff::default()
    }

    fn remember(&self, _draft: &NodeDraft) -> Result<NodeId, AmrError> {
        Err(AmrError::Unsupported)
    }

    fn link(&self, _from: &str, _to: &str, _rel: EdgeRel) -> Result<(), AmrError> {
        Err(AmrError::Unsupported)
    }

    fn forget(&self, _id: &str) -> Result<(), AmrError> {
        Err(AmrError::Unsupported)
    }

    fn scratch(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod recall_tests;
#[cfg(test)]
mod user_model_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_MD: &str = "\
---
id: pref-composer-glow
type: preference
created: 2026-10-06T11:00:00-05:00
updated: 2026-10-06T16:00:00Z
source: chat:thread-1
confidence: 0.75
tags: [ui, composer]
---
Glow stays white.
Second line.
";

    fn fixture_node() -> Node {
        Node {
            id: "pref-composer-glow".into(),
            node_type: NodeType::Preference,
            created: "2026-10-06T11:00:00-05:00".into(),
            updated: "2026-10-06T16:00:00Z".into(),
            source: "chat:thread-1".into(),
            confidence: 0.75,
            tags: vec!["ui".into(), "composer".into()],
            body: "Glow stays white.\nSecond line.\n".into(),
            consent_ref: String::new(),
            sensitivity: Sensitivity::Plain,
            profile: crate::amr::Profile::default(),
            ..Node::default()
        }
    }

    fn draft(id: &str, body: &str) -> NodeDraft {
        NodeDraft {
            id: id.into(),
            node_type: NodeType::Fact,
            created: "2026-10-07T00:00:00Z".into(),
            updated: "2026-10-07T00:00:00Z".into(),
            source: "user".into(),
            confidence: 0.9,
            tags: vec!["dock".into()],
            body: body.into(),
            sensitivity: Sensitivity::Plain,
            consent_ref: String::new(),
        }
    }

    struct Tmp {
        path: std::path::PathBuf,
    }

    impl Tmp {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("grokhub-amr-{label}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            Self { path }
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn schema_round_trip_matches_the_literal_markdown_and_edge_line() {
        let node = fixture_node();
        assert_eq!(node.to_markdown(), FIXTURE_MD);
        assert_eq!(Node::from_markdown(FIXTURE_MD).unwrap(), node);
        assert_eq!(Node::from_markdown(&node.to_markdown()).unwrap(), node);
        assert_eq!(
            Node::from_markdown(FIXTURE_MD).unwrap().to_markdown(),
            FIXTURE_MD
        );

        let edge = Edge {
            from: "pref-composer-glow".into(),
            to: "fact-harbor".into(),
            rel: EdgeRel::LearnedFromSpan,
        };
        let line = serde_json::to_string(&edge).unwrap();
        assert_eq!(
            line,
            "{\"from\":\"pref-composer-glow\",\"to\":\"fact-harbor\",\"rel\":\"learned_from_span\"}"
        );
        let back: Edge = serde_json::from_str(&line).unwrap();
        assert_eq!(back, edge);
        assert_eq!(NodeType::Fact.as_str(), "fact");
        assert_eq!(NodeType::Decision.as_str(), "decision");
        assert_eq!(NodeType::Trail.as_str(), "trail");
        assert_eq!(NodeType::Person.as_str(), "person");
        assert_eq!(NodeType::Project.as_str(), "project");
        assert_eq!(NodeType::parse("project").unwrap(), NodeType::Project);
        assert_eq!(AMR_SCHEMA, 2);

        // Schema 2 keys are written only when set and read back as written.
        let mut v2 = fixture_node();
        v2.category = "habits".into();
        v2.profile = Profile {
            category: Some(Category::Habits),
            context: "said in chat".into(),
            observed: "2026-06-01T00:00:00Z".into(),
            last_seen: "2026-10-06T16:00:00Z".into(),
            evidence: 4,
            expires: "2027-01-01".into(),
            aliases: vec!["wow".into(), "world of warcraft".into()],
        };
        let md = v2.to_markdown();
        assert!(
            md.contains(
                "category: habits\ncontext: said in chat\nobserved: 2026-06-01T00:00:00Z\nlast_seen: 2026-10-06T16:00:00Z\nevidence: 4\nexpires: 2027-01-01\naliases: [wow, \"world of warcraft\"]\n---\n"
            ),
            "{md}"
        );
        assert_eq!(Node::from_markdown(&md).unwrap(), v2);
        let v1 = Node::from_markdown(FIXTURE_MD).unwrap();
        assert_eq!(v1.profile, Profile::default());
        assert_eq!(v1.profile.category(), Category::About);
        assert_eq!(v1.profile.evidence(), 1);
        assert_eq!(v1.last_seen(), "2026-10-06T16:00:00Z");
    }

    #[test]
    fn parse_errors_are_unknown_type_missing_fence_bad_confidence_and_bad_id() {
        let unknown = "\
---
id: pref-composer-glow
type: widget
created: 2026-10-06T11:00:00-05:00
updated: 2026-10-06T16:00:00Z
source: chat:thread-1
confidence: 0.75
tags: [ui, composer]
---
Glow stays white.
";
        assert_eq!(
            Node::from_markdown(unknown).unwrap_err(),
            AmrError::UnknownType("widget".into())
        );
        assert_eq!(
            Node::from_markdown("id: pref-composer-glow\ntype: fact\n").unwrap_err(),
            AmrError::MissingFrontmatter
        );
        let confident = "\
---
id: pref-composer-glow
type: preference
created: 2026-10-06T11:00:00-05:00
updated: 2026-10-06T16:00:00Z
source: chat:thread-1
confidence: 1.5
tags: [ui, composer]
---
Glow stays white.
";
        assert_eq!(
            Node::from_markdown(confident).unwrap_err(),
            AmrError::ConfidenceOutOfRange
        );
        let traversed = "\
---
id: ../etc
type: preference
created: 2026-10-06T11:00:00-05:00
updated: 2026-10-06T16:00:00Z
source: chat:thread-1
confidence: 0.75
tags: [ui, composer]
---
Glow stays white.
";
        assert_eq!(
            Node::from_markdown(traversed).unwrap_err(),
            AmrError::BadId("../etc".into())
        );
    }

    #[test]
    fn node_ids_reject_separators_dots_and_a_leading_dash() {
        assert_eq!(
            NodeId::parse("pref-composer-1").unwrap().as_str(),
            "pref-composer-1"
        );
        assert_eq!(NodeId::parse("a").unwrap().as_str(), "a");
        assert_eq!(NodeId::parse(&"a".repeat(96)).unwrap().as_str().len(), 96);
        for bad in [
            "../etc",
            "..",
            ".",
            "foo/bar",
            "foo\\bar",
            "-abc",
            "",
            "HasUpper",
            "has space",
            "has.dot",
            &"a".repeat(97),
        ] {
            assert_eq!(
                NodeId::parse(bad).unwrap_err(),
                AmrError::BadId(bad.to_string()),
                "{bad}"
            );
        }
    }

    #[test]
    fn empty_store_recall_creates_nothing_and_init_is_idempotent() {
        let tmp = Tmp::new("empty");
        let store = AmrStore::at(&tmp.path);
        assert!(store.recall("x").is_empty());
        assert!(!tmp.path.exists(), "recall must not create the store");
        assert!(!store.is_initialized());
        assert_eq!(store.schema_version(), None);

        store.init().unwrap();
        assert!(tmp.path.join("nodes").is_dir());
        assert!(tmp.path.join("edges").is_dir());
        assert!(tmp.path.join("dreams").is_dir());
        let readme = std::fs::read_to_string(tmp.path.join("README.md")).unwrap();
        assert!(
            readme.lines().any(|line| line.trim() == "amr_schema: 2"),
            "{readme}"
        );
        assert_eq!(store.schema_version(), Some(2));
        assert!(store.is_initialized());
        assert!(store.recall("x").is_empty());

        let id = store
            .remember(&draft("fact-harbor", "harbor light\n"))
            .unwrap();
        let node_path = tmp.path.join("nodes").join(format!("{}.md", id.as_str()));
        let before = std::fs::read(&node_path).unwrap();
        std::fs::write(tmp.path.join("README.md"), "amr_schema: 1\nkeep me\n").unwrap();
        store.init().unwrap();
        assert_eq!(std::fs::read(&node_path).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(tmp.path.join("README.md")).unwrap(),
            "amr_schema: 1\nkeep me\n"
        );
        assert_eq!(store.schema_version(), Some(1));
    }

    #[test]
    fn adapter_contract_remembers_links_and_refuses_scratch_and_duplicates() {
        let tmp = Tmp::new("adapter");
        let mut store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        let harbor = draft("fact-harbor", "harbor light\nshared token\n");
        let keel = NodeDraft {
            id: "pref-keel".into(),
            node_type: NodeType::Preference,
            body: "keel stays white\nshared token\n".into(),
            ..draft("pref-keel", "")
        };
        assert_eq!(
            MemoryEngine::remember(&store, &harbor).unwrap().as_str(),
            "fact-harbor"
        );
        assert_eq!(
            MemoryEngine::remember(&store, &keel).unwrap().as_str(),
            "pref-keel"
        );
        assert_eq!(
            MemoryEngine::recall(&store, "harbor"),
            vec!["amr:fact-harbor: harbor light".to_string()]
        );
        assert_eq!(
            MemoryEngine::recall(&store, "shared"),
            vec![
                "amr:fact-harbor: shared token".to_string(),
                "amr:pref-keel: shared token".to_string(),
            ]
        );
        let hits = store.recall("harbor");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "fact-harbor");
        assert_eq!(hits[0].line, "harbor light");
        assert_eq!(hits[0].display(), "amr:fact-harbor: harbor light");
        let lamp = NodeDraft {
            id: "fact-lighthouse".into(),
            body: "beacon\n".into(),
            tags: vec!["nav".into()],
            ..harbor.clone()
        };
        MemoryEngine::remember(&store, &lamp).unwrap();
        assert_eq!(
            MemoryEngine::recall(&store, "lighthouse"),
            vec!["amr:fact-lighthouse: fact-lighthouse".to_string()]
        );
        assert_eq!(
            MemoryEngine::recall(&store, "nav"),
            vec!["amr:fact-lighthouse: nav".to_string()]
        );

        let missing = store.link("fact-harbor", "missing-node", EdgeRel::Contradicts);
        assert_eq!(missing, Err(AmrError::MissingNode("missing-node".into())));
        assert!(!tmp.path.join("edges").join("edges.jsonl").exists());

        MemoryEngine::link(&store, "fact-harbor", "pref-keel", EdgeRel::References).unwrap();
        let raw = std::fs::read_to_string(tmp.path.join("edges").join("edges.jsonl")).unwrap();
        assert_eq!(
            raw,
            "{\"from\":\"fact-harbor\",\"to\":\"pref-keel\",\"rel\":\"references\"}\n"
        );
        assert_eq!(
            store.edges().unwrap(),
            vec![Edge {
                from: "fact-harbor".into(),
                to: "pref-keel".into(),
                rel: EdgeRel::References,
            }]
        );

        let dup = store.remember(&harbor).unwrap_err();
        assert_eq!(dup, AmrError::DuplicateId("fact-harbor".into()));
        let node_bytes = std::fs::read(tmp.path.join("nodes").join("fact-harbor.md")).unwrap();

        store.set_scratch(true);
        let blocked = NodeDraft {
            id: "fact-scratch".into(),
            body: "must not land\n".into(),
            ..harbor.clone()
        };
        assert_eq!(store.remember(&blocked).unwrap_err(), AmrError::Scratch);
        assert_eq!(
            store
                .link("fact-harbor", "pref-keel", EdgeRel::Supersedes)
                .unwrap_err(),
            AmrError::Scratch
        );
        assert!(!tmp.path.join("nodes").join("fact-scratch.md").exists());
        assert_eq!(
            std::fs::read(tmp.path.join("nodes").join("fact-harbor.md")).unwrap(),
            node_bytes
        );
        assert_eq!(
            std::fs::read_to_string(tmp.path.join("edges").join("edges.jsonl")).unwrap(),
            raw
        );
    }

    #[test]
    fn scratch_on_a_missing_store_writes_nothing() {
        let tmp = Tmp::new("scratch");
        let mut store = AmrStore::at(&tmp.path);
        store.set_scratch(true);
        assert_eq!(
            store.remember(&draft("fact-harbor", "nope\n")).unwrap_err(),
            AmrError::Scratch
        );
        assert_eq!(
            store
                .link("fact-harbor", "pref-keel", EdgeRel::References)
                .unwrap_err(),
            AmrError::Scratch
        );
        assert!(!tmp.path.exists());
    }

    #[test]
    fn legacy_memory_recall_matches_literal_lines_and_writes_are_unsupported() {
        let corpus = vec![
            ("SOUL.md".into(), "soul line\n".into()),
            ("USER.md".into(), "editor: nvim\n".into()),
            ("MEMORY.md".into(), "no match\n".into()),
            ("learned".into(), "learned nvim tip\n".into()),
        ];
        let engine = LegacyMemory::new(corpus.clone());
        let refs: Vec<(&str, &str)> = corpus
            .iter()
            .map(|(name, body)| (name.as_str(), body.as_str()))
            .collect();
        let expect = vec![
            "USER.md:1: editor: nvim".to_string(),
            "learned:1: learned nvim tip".to_string(),
        ];
        assert_eq!(engine.recall("nvim"), expect);
        assert_eq!(crate::host_safety::recall_hits("nvim", &refs), expect);
        assert_eq!(
            engine
                .remember(&draft("fact-harbor", "nope\n"))
                .unwrap_err(),
            AmrError::Unsupported
        );
        assert_eq!(
            engine
                .link("fact-harbor", "pref-keel", EdgeRel::References)
                .unwrap_err(),
            AmrError::Unsupported
        );
    }

    #[test]
    fn remember_publishes_a_complete_node_and_leaves_no_temp() {
        let tmp = Tmp::new("complete");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        store
            .remember(&draft("fact-complete", "full body line\n"))
            .unwrap();
        let path = tmp.path.join("nodes").join("fact-complete.md");
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(
            md.contains("full body line\n"),
            "readers must never see an empty shell: {md}"
        );
        assert!(
            md.starts_with("---\n"),
            "frontmatter must be present on first read: {md}"
        );
        let temps: Vec<_> = std::fs::read_dir(tmp.path.join("nodes"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .map(|e| e.file_name())
            .collect();
        assert!(
            temps.is_empty(),
            "temp must not survive remember: {temps:?}"
        );
        assert_eq!(
            store
                .remember(&draft("fact-complete", "again\n"))
                .unwrap_err(),
            AmrError::DuplicateId("fact-complete".into())
        );
    }

    #[test]
    fn remember_redacts_a_secret_in_the_body_source_and_tags() {
        let tmp = Tmp::new("redact");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        let secret = "sk-abcdefghijklmnopqrstuv";
        let written = store
            .remember(&NodeDraft {
                id: "fact-key".into(),
                node_type: NodeType::Fact,
                created: "2026-10-07T00:00:00Z".into(),
                updated: "2026-10-07T00:00:00Z".into(),
                source: format!("note {secret}"),
                confidence: 1.0,
                tags: vec!["plain".into(), secret.into()],
                body: format!("see {secret} now\n"),
                sensitivity: Sensitivity::Plain,
                consent_ref: String::new(),
            })
            .unwrap();
        assert_eq!(written.as_str(), "fact-key");
        let disk = std::fs::read_to_string(tmp.path.join("nodes").join("fact-key.md")).unwrap();
        assert!(
            !disk.contains(secret),
            "secret landed in the node file: {disk}"
        );
        let node = Node::from_markdown(&disk).unwrap();
        assert_eq!(node.body, "see [redacted] now\n");
        assert_eq!(node.source, "note [redacted]");
        assert_eq!(
            node.tags,
            vec!["plain".to_string(), "[redacted]".to_string()]
        );
        assert_eq!(
            store.recall("see"),
            vec![NodeHit {
                id: "fact-key".into(),
                line: "see [redacted] now".into(),
            }]
        );
    }

    #[test]
    fn recall_skips_a_malformed_node_and_caps_at_twenty() {
        let tmp = Tmp::new("cap");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        std::fs::write(tmp.path.join("nodes").join("broken.md"), "not a node\n").unwrap();
        for n in 0..21 {
            store
                .remember(&draft(&format!("n{n:02}"), "capword\n"))
                .unwrap();
        }
        let hits = MemoryEngine::recall(&store, "capword");
        assert_eq!(hits.len(), 20);
        assert_eq!(hits[0], "amr:n00: capword");
        assert_eq!(hits[19], "amr:n19: capword");
        assert!(!hits
            .iter()
            .any(|hit| hit.contains("n20") || hit.contains("broken")));
        assert!(store.recall("not a node").is_empty());
    }

    /// 2026-11-08T00:00:00Z, 30 days after the newest test node.
    const NOV_8_MS: u64 = 1_794_441_600_000;
    const DAYS_30: f64 = 30.0 * 24.0 * 60.0 * 60.0;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    fn by_words(half_life_secs: f64, cap: usize) -> RecallOpts<'static> {
        RecallOpts {
            now_ms: NOV_8_MS,
            half_life_secs,
            cap,
            meaning: None,
        }
    }

    fn lines(hits: Vec<NodeHit>) -> Vec<String> {
        hits.into_iter().map(|hit| hit.line).collect()
    }

    #[test]
    fn hybrid_recall_puts_more_matched_words_first_then_newer() {
        let tmp = Tmp::new("ranked");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        // "a-" sorts first by id, so id order alone would put it on top.
        store
            .remember(&draft("a-mode", "ranked mode at ten\n"))
            .unwrap();
        store
            .remember(&draft("z-partner", "Kestrel duo partner ranked\n"))
            .unwrap();
        store
            .remember(&NodeDraft {
                updated: "2026-10-09T00:00:00Z".into(),
                ..draft("m-queue", "ranked queue at nine\n")
            })
            .unwrap();
        let ask = words(&["ranked", "duo", "partner"]);
        assert_eq!(
            lines(store.recall_hybrid(&ask, &by_words(DAYS_30, 20))),
            vec![
                "Kestrel duo partner ranked".to_string(),
                "ranked queue at nine".to_string(),
                "ranked mode at ten".to_string(),
            ]
        );
        assert_eq!(
            lines(store.recall_hybrid(&ask, &by_words(DAYS_30, 1))),
            vec!["Kestrel duo partner ranked".to_string()]
        );
        assert!(store.recall_hybrid(&[], &by_words(DAYS_30, 20)).is_empty());
        assert!(store.recall_hybrid(&ask, &by_words(DAYS_30, 0)).is_empty());
    }

    #[test]
    fn a_year_old_closer_match_falls_behind_a_fresh_one() {
        let tmp = Tmp::new("decay");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        store
            .remember(&NodeDraft {
                updated: "2025-11-08T00:00:00Z".into(),
                ..draft("old-pier", "pier nine berth\n")
            })
            .unwrap();
        store
            .remember(&NodeDraft {
                updated: "2026-11-07T00:00:00Z".into(),
                ..draft("new-pier", "the boat sleeps at pier nine tonight\n")
            })
            .unwrap();
        let ask = words(&["pier", "berth"]);
        assert_eq!(
            lines(store.recall_hybrid(&ask, &by_words(DAYS_30, 20))),
            vec![
                "the boat sleeps at pier nine tonight".to_string(),
                "pier nine berth".to_string(),
            ]
        );
        // With decay off, the closer word match wins.
        assert_eq!(
            lines(store.recall_hybrid(&ask, &by_words(0.0, 20))),
            vec![
                "pier nine berth".to_string(),
                "the boat sleeps at pier nine tonight".to_string(),
            ]
        );
    }

    /// Toy meanings for [`AmrStore::recall_hybrid`]: "gpu" and "graphics"
    /// share one direction, "ram" and "memory" another.
    fn toy_encode(text: &str) -> Option<Vec<f32>> {
        let t = text.to_ascii_lowercase();
        let gpu = (t.contains("gpu") || t.contains("graphics")) as u8 as f32;
        let ram = (t.contains("ram") || t.contains("memory")) as u8 as f32;
        let n = (gpu * gpu + ram * ram).sqrt();
        (n > 0.0).then(|| vec![gpu / n, ram / n])
    }

    fn by_meaning<'a>(query: &'a [f32], cap: usize) -> RecallOpts<'a> {
        RecallOpts {
            now_ms: NOV_8_MS,
            half_life_secs: DAYS_30,
            cap,
            meaning: Some(Meaning {
                query,
                encode: &toy_encode,
                floor: 0.5,
                weight: 0.5,
                only_cap: 2,
            }),
        }
    }

    #[test]
    fn hybrid_recall_finds_lines_by_meaning_and_skips_superseded_facts() {
        let tmp = Tmp::new("semantic");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        store
            .remember(&draft(
                "rig-card",
                "Rig notes\ngraphics card is an RTX 4080\n",
            ))
            .unwrap();
        store
            .remember(&draft("rig-ram", "the PC has 64 GB of RAM\n"))
            .unwrap();
        store
            .remember(&draft("old-card", "graphics card is a GTX 1080\n"))
            .unwrap();
        store
            .link("rig-card", "old-card", EdgeRel::Supersedes)
            .unwrap();
        let q = toy_encode("which GPU do I have").unwrap();
        let hits = store.recall_hybrid(&[], &by_meaning(&q, 5));
        assert_eq!(
            hits.iter().map(|h| h.line.as_str()).collect::<Vec<_>>(),
            vec!["graphics card is an RTX 4080"],
            "the replaced card stays on disk but is never recalled"
        );
        assert!(tmp.path.join("nodes").join("old-card.md").is_file());
        assert!(store.recall_hybrid(&[], &by_meaning(&q, 0)).is_empty());
        assert!(store.recall_hybrid(&[], &by_meaning(&[], 5)).is_empty());
        let q = toy_encode("how much memory").unwrap();
        assert_eq!(
            store.recall_hybrid(&[], &by_meaning(&q, 5))[0].id,
            "rig-ram"
        );
        // A word match keeps its own line, and meaning adds to its score:
        // the shorter card-game line wins on words alone, the GPU one with
        // meaning on.
        store
            .remember(&draft("card-game", "card game night is friday\n"))
            .unwrap();
        let q = toy_encode("which GPU do I have").unwrap();
        assert_eq!(
            lines(store.recall_hybrid(&words(&["card"]), &by_words(DAYS_30, 5))),
            vec![
                "card game night is friday".to_string(),
                "graphics card is an RTX 4080".to_string(),
            ]
        );
        assert_eq!(
            lines(store.recall_hybrid(&words(&["card"]), &by_meaning(&q, 5))),
            vec![
                "graphics card is an RTX 4080".to_string(),
                "card game night is friday".to_string(),
            ]
        );
    }

    /// A node file that sat untouched and still won't parse is moved aside and noted for
    /// a Home card. One written seconds ago may be mid-write, so it stays put.
    #[test]
    fn a_settled_malformed_node_is_moved_aside_and_noted() {
        let tmp = Tmp::new("corrupt");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        store.remember(&draft("good", "keepword\n")).unwrap();
        let old = tmp.path.join("nodes").join("broken.md");
        let fresh = tmp.path.join("nodes").join("writing.md");
        std::fs::write(&old, "not a node\n").unwrap();
        std::fs::write(&fresh, "").unwrap();
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(hour_ago)
            .unwrap();

        assert_eq!(store.recall("keepword").len(), 1);
        assert!(!old.exists(), "the damaged node is moved out of nodes/*.md");
        assert!(fresh.exists(), "a file still being written is left alone");
        let noted: Vec<_> = crate::recovered::drain()
            .into_iter()
            .filter(|r| r.path == old)
            .collect();
        assert_eq!(noted.len(), 1);
        assert_eq!(noted[0].restored, crate::recovered::LEFT_OUT);
        assert_eq!(
            std::fs::read_to_string(&noted[0].aside).unwrap(),
            "not a node\n"
        );
        let card = crate::recovered_card(&noted[0], 7);
        assert_eq!(card.title, "Memory note broken.md was unreadable");
        assert!(
            card.body
                .as_deref()
                .unwrap_or("")
                .starts_with("Left it out of memory, kept a copy at "),
            "{:?}",
            card.body
        );
    }

    /// A stand-in sealer for core tests (the real one is ChaCha20-Poly1305 in
    /// nyx-agent): hex with a label, refusing a wrong label or when "locked".
    struct FakeSealer {
        locked: std::sync::atomic::AtomicBool,
    }

    impl Sealer for FakeSealer {
        fn seal(&self, aad: &str, plain: &str) -> Result<String, String> {
            if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("Private data is locked".into());
            }
            Ok(format!("fake:{}:{}", hex::encode(aad), hex::encode(plain)))
        }
        fn open(&self, aad: &str, sealed: &str) -> Result<String, String> {
            if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("Private data is locked".into());
            }
            let rest = sealed
                .strip_prefix(&format!("fake:{}:", hex::encode(aad)))
                .ok_or("wrong node")?;
            String::from_utf8(hex::decode(rest).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        }
    }

    #[test]
    fn personal_nodes_are_sealed_and_a_locked_sealer_writes_nothing() {
        let tmp = Tmp::new("sealed");
        let sealer = std::sync::Arc::new(FakeSealer {
            locked: false.into(),
        });
        let store = AmrStore::at(&tmp.path).with_sealer(sealer.clone());
        store.init().unwrap();
        let personal = NodeDraft {
            sensitivity: Sensitivity::Personal,
            ..draft("fact-home", "Home harbor is Pier 9.")
        };
        store.remember(&personal).unwrap();
        store
            .remember(&draft("fact-dock", "Dock layout is plain."))
            .unwrap();
        let sealed = tmp.path.join("nodes/fact-home.sealed");
        let text = std::fs::read_to_string(&sealed).unwrap();
        assert!(
            !text.contains("Pier 9") && !text.contains("harbor"),
            "{text}"
        );
        assert!(!tmp.path.join("nodes/fact-home.md").exists());
        assert!(
            tmp.path.join("nodes/fact-dock.md").exists(),
            "plain nodes stay plain"
        );
        let hits = store.recall("pier");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "fact-home");
        assert_eq!(
            store.remember(&personal),
            Err(AmrError::DuplicateId("fact-home".into()))
        );
        assert_eq!(
            store.remember(&NodeDraft {
                sensitivity: Sensitivity::Plain,
                ..personal.clone()
            }),
            Err(AmrError::DuplicateId("fact-home".into())),
            "a sealed id can't be shadowed by a plain one"
        );
        store
            .link("fact-home", "fact-dock", EdgeRel::References)
            .unwrap();

        // Locked: recall skips sealed nodes and says so; writes pause and leave no file.
        sealer
            .locked
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let report = store.recall_report("pier");
        assert!(report.hits.is_empty());
        assert_eq!(report.locked, 1);
        assert_eq!(report.why.as_deref(), Some("Private data is locked"));
        assert_eq!(store.recall("layout").len(), 1, "plain nodes still recall");
        let more = NodeDraft {
            sensitivity: Sensitivity::Sensitive,
            ..draft("fact-card", "Card ends 4242.")
        };
        assert_eq!(
            store.remember(&more),
            Err(AmrError::Paused("Private data is locked".into()))
        );
        assert!(!tmp.path.join("nodes/fact-card.sealed").exists());
        assert!(
            !tmp.path.join("nodes/fact-card.md").exists(),
            "never a plaintext fallback"
        );

        // No sealer at all (a store opened without one): same, fail closed.
        let bare = AmrStore::at(&tmp.path);
        assert_eq!(bare.recall_report("pier").locked, 1);
        assert!(matches!(bare.remember(&more), Err(AmrError::Paused(_))));
        assert_eq!(
            std::fs::read_to_string(&sealed).unwrap(),
            text,
            "nothing dropped"
        );
    }

    fn node_files(root: &std::path::Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(root.join("nodes"))
            .map(|read| {
                read.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    #[test]
    fn forget_leaves_a_tombstone_that_recall_skips_and_scratch_blocks() {
        let tmp = Tmp::new("forget");
        let mut store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        store
            .remember(&draft("fact-harbor", "harbor light\n"))
            .unwrap();
        store
            .remember(&draft("fact-quay", "quay harbor lamp\n"))
            .unwrap();
        store
            .remember(&draft("fact-keel", "keel stays white\n"))
            .unwrap();
        let before = std::fs::read(tmp.path.join("nodes/fact-harbor.md")).unwrap();

        MemoryEngine::forget(&store, "fact-harbor").unwrap();
        assert!(store.is_forgotten("fact-harbor"));
        assert_eq!(
            std::fs::read(tmp.path.join("nodes/fact-harbor.md")).unwrap(),
            before,
            "the node stays on disk"
        );
        let marker = std::fs::read_to_string(tmp.path.join("nodes/fact-harbor.tombstone")).unwrap();
        assert!(
            marker.starts_with("forgotten: ") && marker.ends_with("Z\n"),
            "{marker}"
        );
        assert_eq!(
            MemoryEngine::recall(&store, "harbor"),
            vec!["amr:fact-quay: quay harbor lamp".to_string()]
        );
        // A second forget is a no-op, a missing id is an error.
        store.forget("fact-harbor").unwrap();
        assert_eq!(
            store.forget("fact-nope"),
            Err(AmrError::MissingNode("fact-nope".into()))
        );
        assert_eq!(
            store.forget("../etc"),
            Err(AmrError::BadId("../etc".into()))
        );

        // forget_matching tombstones every live match and says which.
        let report = store.forget_matching("HARBOR").unwrap();
        assert_eq!(
            report,
            ForgetReport {
                forgotten: vec!["fact-quay".into()],
                locked: 0
            }
        );
        assert!(store.recall("harbor").is_empty());
        assert_eq!(store.recall("keel").len(), 1);
        assert_eq!(store.node_file_count(), 3);

        // Revive lifts it again.
        store.revive("fact-quay").unwrap();
        assert_eq!(store.recall("quay").len(), 1);

        store.set_scratch(true);
        assert_eq!(store.forget("fact-keel"), Err(AmrError::Scratch));
        assert_eq!(store.forget_matching("keel"), Err(AmrError::Scratch));
        assert_eq!(store.revive("fact-harbor"), Err(AmrError::Scratch));
        assert!(!tmp.path.join("nodes/fact-keel.tombstone").exists());
        assert!(tmp.path.join("nodes/fact-harbor.tombstone").exists());
        assert_eq!(
            LegacyMemory::new(Vec::new()).forget("fact-keel"),
            Err(AmrError::Unsupported)
        );
    }

    #[test]
    fn a_merged_line_remembered_again_comes_back_and_an_edit_back_hides_one() {
        let tmp = Tmp::new("supersede");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        let live = |store: &AmrStore| {
            let mut ids: Vec<String> = store.recallable().0.into_iter().map(|n| n.id).collect();
            ids.sort();
            ids
        };
        // The dream merged A into B (edge B→A, A tombstoned), then B was forgotten.
        store
            .remember(&draft("fact-old", "dark theme in the editor\n"))
            .unwrap();
        store
            .remember(&draft("fact-new", "the dark theme in the editor\n"))
            .unwrap();
        store
            .link("fact-new", "fact-old", EdgeRel::Supersedes)
            .unwrap();
        store.forget("fact-old").unwrap();
        store.forget("fact-new").unwrap();
        assert!(live(&store).is_empty());
        // Remembering A again revives it, and it is recallable.
        store.revive("fact-old").unwrap();
        assert_eq!(live(&store), vec!["fact-old".to_string()]);

        // Edit tabs → spaces (spaces supersedes tabs), then back to tabs.
        store
            .remember(&draft("fact-tabs", "I prefer tabs\n"))
            .unwrap();
        store
            .remember(&draft("fact-spaces", "I prefer spaces\n"))
            .unwrap();
        store
            .link("fact-spaces", "fact-tabs", EdgeRel::Supersedes)
            .unwrap();
        assert_eq!(
            live(&store),
            vec!["fact-old".to_string(), "fact-spaces".to_string()]
        );
        store
            .link("fact-tabs", "fact-spaces", EdgeRel::Supersedes)
            .unwrap();
        assert_eq!(
            live(&store),
            vec!["fact-old".to_string(), "fact-tabs".to_string()],
            "the edit back leaves tabs, not nothing"
        );
    }

    #[test]
    fn remember_line_is_one_node_per_line_redacts_and_pauses_personal() {
        let tmp = Tmp::new("line");
        let store = AmrStore::at(&tmp.path);
        let line = |text: &'static str, revive: bool| LineWrite {
            text,
            source: "chat:thread-7",
            tags: vec!["reflect".into()],
            confidence: 0.7,
            revive,
        };
        let first = remember_line(
            &store,
            &line("I prefer the harbor light on", false),
            1_791_331_200_000,
        )
        .unwrap();
        let id = line_id("I prefer the harbor light on");
        assert_eq!(id.len(), "mem-".len() + 12);
        assert!(id.starts_with("mem-"), "{id}");
        assert_eq!(first, Remembered::New(id.clone()));
        assert_eq!(line_id("  i PREFER the   harbor light on "), id);
        let again = remember_line(
            &store,
            &line("i prefer the harbor light on", false),
            1_791_331_300_000,
        )
        .unwrap();
        assert_eq!(again, Remembered::Known(id.clone()));
        assert_eq!(node_files(&tmp.path), vec![format!("{id}.md")]);
        let node = Node::from_markdown(
            &std::fs::read_to_string(tmp.path.join(format!("nodes/{id}.md"))).unwrap(),
        )
        .unwrap();
        assert_eq!(node.node_type, NodeType::Preference);
        assert_eq!(node.source, "chat:thread-7");
        assert_eq!(node.created, "2026-10-07T00:00:00Z");
        assert_eq!(node.tags, vec!["reflect".to_string()]);
        assert_eq!(node.body, "I prefer the harbor light on\n");

        // Forgotten stays forgotten for reflect; an explicit remember revives it.
        store.forget(&id).unwrap();
        remember_line(&store, &line("I prefer the harbor light on", false), 1).unwrap();
        assert!(store.recall("harbor").is_empty());
        remember_line(&store, &line("I prefer the harbor light on", true), 1).unwrap();
        assert_eq!(store.recall("harbor").len(), 1);

        let secret = "sk-abcdefghijklmnopqrstuv";
        let keyed = remember_line(
            &store,
            &LineWrite {
                text: "the dock key is sk-abcdefghijklmnopqrstuv",
                ..line("", false)
            },
            1,
        )
        .unwrap();
        let disk =
            std::fs::read_to_string(tmp.path.join(format!("nodes/{}.md", keyed.id()))).unwrap();
        assert!(!disk.contains(secret), "{disk}");
        assert!(disk.contains("the dock key is [redacted]\n"), "{disk}");
        assert_eq!(keyed.id(), line_id("the dock key is [redacted]"));

        // Personal with no sealer: paused, and no file of either kind.
        let personal = LineWrite {
            text: "my email is ada@example.com",
            ..line("", false)
        };
        assert_eq!(sensitivity_for(personal.text), Sensitivity::Personal);
        assert!(matches!(
            remember_line(&store, &personal, 1),
            Err(AmrError::Paused(_))
        ));
        let pid = line_id(personal.text);
        assert!(!tmp.path.join(format!("nodes/{pid}.md")).exists());
        assert!(!tmp.path.join(format!("nodes/{pid}.sealed")).exists());
        assert_eq!(
            node_files(&tmp.path).len(),
            2,
            "{:?}",
            node_files(&tmp.path)
        );
        assert_eq!(
            remember_line(
                &store,
                &LineWrite {
                    text: "  ",
                    ..line("", false)
                },
                1
            ),
            Err(AmrError::BadFrontmatter("body".into()))
        );
        assert_eq!(node_type_for("the ferry leaves at nine"), NodeType::Fact);
    }

    fn import_fixture() -> (
        Vec<crate::learning::LearningInsight>,
        crate::chips::ChipMemory,
    ) {
        let insight = |key: &str, text: &str, hits: u32| crate::learning::LearningInsight {
            key: key.into(),
            text: text.into(),
            hits,
        };
        let insights = vec![
            insight("pref:editor", "prefer nvim for quick edits", 3),
            insight("fact:ferry", "the harbor ferry leaves at nine", 1),
            insight("fact:dock", "dock seven holds the spare sails", 1),
            insight("pref:style:short", "They want short replies.", 2),
            insight("fact:quay", "the quay lantern is kept in the shed", 1),
            insight("project:keel", "project keel ships on fridays", 1),
            insight("fact:tide", "high tide is the best time to launch", 9),
        ];
        let chips: crate::chips::ChipMemory = serde_json::from_value(serde_json::json!({
            "version": 1,
            "hits": [
                {"key": "chat:plan", "label": "Plan the week", "value": "typed words stay out", "kind": "chat", "uses": 4, "picks": 3},
                {"key": "chat:once", "label": "Once only", "value": "x", "kind": "chat", "uses": 1, "picks": 1},
                {"key": "chat:nope", "label": "Dismissed", "value": "y", "kind": "chat", "uses": 3, "picks": 3, "dismisses": 1},
                {"key": "chat:typed", "label": "Typed", "value": "z", "kind": "chat", "uses": 5, "typedUses": 5, "picks": 0}
            ],
            "transitions": {"chat:plan": {"chat:once": 2}},
            "lastChipKey": "chat:plan",
            "lastSlash": "/imagine",
            "lastSurface": "skills",
            "totalEvents": 14,
            "updatedAt": 1791331200000u64
        }))
        .unwrap();
        (insights, chips)
    }

    #[test]
    fn import_turns_seven_insights_and_three_chip_fields_into_ten_nodes_once() {
        let tmp = Tmp::new("import");
        let store = AmrStore::at(&tmp.path);
        store.init().unwrap();
        let (insights, chips) = import_fixture();
        assert_eq!(
            durable_chip_prefs(&chips),
            vec![
                (
                    "last_slash".to_string(),
                    "From home they reach for /imagine.".to_string()
                ),
                (
                    "last_surface".to_string(),
                    "From home they come back to skills.".to_string()
                ),
                (
                    "pick:chat:plan".to_string(),
                    "They pick the \"Plan the week\" chip.".to_string()
                ),
            ]
        );
        let report = import_legacy(&store, &insights, &chips, 1_791_331_200_000);
        assert_eq!(report.imported(), 10);
        assert_eq!(report.skipped(), 0);
        assert_eq!(report.learning_state.imported, 7);
        assert_eq!(report.chips.imported, 3);
        assert_eq!(
            report.status_line(),
            "Memory import: 10 imported, 0 skipped (learning_state 7, chips 3)."
        );
        let files = node_files(&tmp.path);
        assert_eq!(files.len(), 10, "{files:?}");
        assert!(
            files
                .iter()
                .all(|f| f.starts_with("import-") && f.len() == "import-".len() + 12 + ".md".len()),
            "{files:?}"
        );
        let path = write_import_report(&store, &report).unwrap();
        assert_eq!(path, tmp.path.join("dreams").join("import-2026-10-07.md"));
        let md = std::fs::read_to_string(&path).unwrap();
        assert!(
            md.starts_with("# Import 2026-10-07\n\n10 imported, 0 skipped.\n"),
            "{md}"
        );
        assert!(
            md.contains("## learning_state\n\n7 imported, 0 skipped.\n"),
            "{md}"
        );
        assert!(md.contains("## chips\n\n3 imported, 0 skipped.\n"), "{md}");
        assert!(
            !md.contains("nvim") && !md.contains("typed words"),
            "the report carries counts, not notes: {md}"
        );

        let pref = store.recall("nvim");
        assert_eq!(pref.len(), 1);
        let node = Node::from_markdown(
            &std::fs::read_to_string(tmp.path.join(format!("nodes/{}.md", pref[0].id))).unwrap(),
        )
        .unwrap();
        assert_eq!(node.node_type, NodeType::Preference);
        assert_eq!(node.source, "learning_state");
        assert_eq!(node.body, "prefer nvim for quick edits\n");
        let tide = &store.recall("high tide")[0];
        let tide = Node::from_markdown(
            &std::fs::read_to_string(tmp.path.join(format!("nodes/{}.md", tide.id))).unwrap(),
        )
        .unwrap();
        assert_eq!(tide.node_type, NodeType::Fact);
        assert_eq!(tide.confidence, 0.9);
        let chip = &store.recall("plan the week")[0];
        let chip = Node::from_markdown(
            &std::fs::read_to_string(tmp.path.join(format!("nodes/{}.md", chip.id))).unwrap(),
        )
        .unwrap();
        assert_eq!(chip.source, "chips");
        assert_eq!(chip.node_type, NodeType::Preference);
        assert!(
            store.recall("typed words").is_empty(),
            "hit values never become nodes"
        );

        let second = import_legacy(&store, &insights, &chips, 1_791_331_300_000);
        assert_eq!(second.imported(), 0);
        assert_eq!(second.skipped(), 10);
        assert_eq!(
            second.learning_state.skipped.get("already imported"),
            Some(&7)
        );
        assert_eq!(node_files(&tmp.path).len(), 10);

        // Habit lines are rebuilt from chips, so they are skipped with a reason.
        let habits = vec![crate::learning::LearningInsight {
            key: "habit:21:chat:plan".into(),
            text: "Around 21:00 they use Plan the week.".into(),
            hits: 1,
        }];
        let third = import_legacy(&store, &habits, &crate::chips::ChipMemory::default(), 1);
        assert_eq!(third.imported(), 0);
        assert_eq!(
            third
                .learning_state
                .skipped
                .get("chip habit, rebuilt from chips each night"),
            Some(&1)
        );
    }

    #[test]
    fn node_contextual_metadata_json_compat_and_sqlite_migration() {
        // Legacy JSON missing new contextual fields deserializes cleanly via #[serde(default)].
        let legacy_json = r#"{
            "id": "fact-legacy",
            "node_type": "fact",
            "created": "2026-10-01T00:00:00Z",
            "updated": "2026-10-01T00:00:00Z",
            "source": "chat:t1#1",
            "confidence": 0.8,
            "tags": ["reflect"],
            "body": "Prefers PowerShell on Windows\n"
        }"#;
        let parsed: Node = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.id, "fact-legacy");
        assert_eq!(parsed.why_saved, "");
        assert_eq!(parsed.learned, "");
        assert_eq!(parsed.continue_learning, "");
        assert_eq!(parsed.category, "");

        // Markdown round-trip preserves structured contextual metadata and custom category.
        let mut ctx_node = fixture_node();
        ctx_node.category = "workflow".into();
        ctx_node.why_saved = "Explains terminal preference for automation scripts".into();
        ctx_node.learned = "User runs PowerShell 5.1 on Windows with Cargo isolation".into();
        ctx_node.continue_learning = "Watch whether pwsh 7 becomes the default shell later".into();
        let md = ctx_node.to_markdown();
        assert!(md.contains("category: workflow\n"), "{md}");
        assert!(md.contains("why_saved: "), "{md}");
        assert!(md.contains("learned: "), "{md}");
        assert!(md.contains("continue_learning: "), "{md}");
        let round = Node::from_markdown(&md).unwrap();
        assert_eq!(round, ctx_node);
        assert_eq!(round.category_name(), "workflow");
        assert!(round.has_context_fields());

        // Legacy 3-column index.sqlite migrates cleanly to v2 with nodes_meta and 7-col FTS5.
        let tmp = Tmp::new("sqlite-mig");
        let db_path = tmp.path.join(INDEX_FILE);
        std::fs::create_dir_all(&tmp.path).unwrap();
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE VIRTUAL TABLE nodes_fts USING fts5(id UNINDEXED, body, tags);\
                 INSERT INTO nodes_fts (id, body, tags) VALUES ('old-1', 'Uses helix editor', 'reflect');",
            )
            .unwrap();
        }
        let index = AmrIndex::open(&db_path).unwrap();
        assert_eq!(index.ids().unwrap(), vec!["old-1".to_string()]);
        index.add(&ctx_node).unwrap();
        assert_eq!(
            index.search("PowerShell").unwrap(),
            vec![ctx_node.id.clone()]
        );
        assert_eq!(
            index.search("pwsh").unwrap(),
            vec![ctx_node.id.clone()],
            "FTS5 searches continue_learning too"
        );
        let meta = index.meta(&ctx_node.id).unwrap().unwrap();
        assert_eq!(meta.category, "workflow");
        assert_eq!(meta.why_saved, ctx_node.why_saved);
        assert_eq!(meta.learned, ctx_node.learned);
        assert_eq!(meta.continue_learning, ctx_node.continue_learning);
    }

    struct KeyedTestSealer {
        tag: &'static str,
    }

    impl Sealer for KeyedTestSealer {
        fn seal(&self, aad: &str, plain: &str) -> Result<String, String> {
            Ok(format!(
                "{}:{}:{}",
                self.tag,
                hex::encode(aad),
                hex::encode(plain)
            ))
        }

        fn open(&self, aad: &str, sealed: &str) -> Result<String, String> {
            let prefix = format!("{}:{}:", self.tag, hex::encode(aad));
            let rest = sealed.strip_prefix(&prefix).ok_or("wrong device key")?;
            let bytes = hex::decode(rest).map_err(|e| e.to_string())?;
            String::from_utf8(bytes).map_err(|e| e.to_string())
        }
    }

    fn sync_draft(id: &str, updated: &str, body: &str, sensitivity: Sensitivity) -> NodeDraft {
        NodeDraft {
            id: id.into(),
            node_type: NodeType::Fact,
            created: "2026-10-07T00:00:00Z".into(),
            updated: updated.into(),
            source: "user".into(),
            confidence: 0.9,
            tags: vec!["sync".into()],
            body: body.into(),
            sensitivity,
            consent_ref: String::new(),
        }
    }

    fn seed_concurrent_node(store: &AmrStore, id: &str, updated: &str, body: &str) {
        let mut node = Node {
            id: id.into(),
            node_type: NodeType::Fact,
            created: "2026-10-07T00:00:00Z".into(),
            updated: updated.into(),
            source: "user".into(),
            confidence: 0.9,
            tags: vec!["sync".into()],
            body: format!("{body}\n"),
            ..Node::default()
        };
        node.profile.evidence = 1;
        let path = store.root().join("nodes").join(format!("{id}.md"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, node.to_markdown()).unwrap();
    }

    #[test]
    fn amr_sync_concurrent_edits_converge_and_preserve_pre_merge_backup() {
        let dir_a = Tmp::new("sync-peer-a");
        let dir_b = Tmp::new("sync-peer-b");
        let store_a = AmrStore::at(&dir_a.path);
        let store_b = AmrStore::at(&dir_b.path);
        store_a.init().unwrap();
        store_b.init().unwrap();

        // Both peers start with shared v0 and an equal-timestamp tie node.
        seed_concurrent_node(
            &store_a,
            "n-shared",
            "2026-10-07T00:05:00Z",
            "Prefers green tea from Kyoto",
        );
        seed_concurrent_node(
            &store_b,
            "n-shared",
            "2026-10-07T00:02:00Z",
            "Prefers black tea",
        );

        // Equal-timestamp conflict tie broken deterministically by content digest.
        seed_concurrent_node(
            &store_a,
            "n-tie",
            "2026-10-07T00:03:00Z",
            "Tie version alpha",
        );
        seed_concurrent_node(
            &store_b,
            "n-tie",
            "2026-10-07T00:03:00Z",
            "Tie version omega",
        );

        store_a
            .remember(&sync_draft(
                "n-only-a",
                "2026-10-07T00:04:00Z",
                "Peer A created node",
                Sensitivity::Plain,
            ))
            .unwrap();
        store_a
            .link("n-only-a", "n-shared", EdgeRel::References)
            .unwrap();

        store_b
            .remember(&sync_draft(
                "n-only-b",
                "2026-10-07T00:04:30Z",
                "Peer B paused node",
                Sensitivity::Plain,
            ))
            .unwrap();
        store_b.set_paused("n-only-b", true).unwrap();
        store_b.rebuild_index().unwrap();

        let now = 1_791_500_000_000u64;
        let delta_a = store_a.export_delta_since_at(0, "peer-a", now).unwrap();
        let delta_b = store_b.export_delta_since_at(0, "peer-b", now).unwrap();

        let sum_b = store_b.merge_delta(&delta_a, now + 10).unwrap();
        let sum_a = store_a.merge_delta(&delta_b, now + 10).unwrap();
        assert!(sum_b.backup_dir.is_some());
        assert!(sum_a.backup_dir.is_some());

        // Both peers converge deterministically on content, tie winner, pause state, and edges.
        let shared_a = store_a.live_node("n-shared").unwrap();
        let shared_b = store_b.live_node("n-shared").unwrap();
        assert_eq!(shared_a.body, "Prefers green tea from Kyoto\n");
        assert_eq!(shared_a.body, shared_b.body);

        let tie_a = store_a.live_node("n-tie").unwrap();
        let tie_b = store_b.live_node("n-tie").unwrap();
        assert_eq!(tie_a.body, tie_b.body);

        assert!(store_a.is_paused("n-only-b"));
        assert!(store_b.is_paused("n-only-b"));
        assert!(store_a.recall("Kyoto").iter().any(|h| h.id == "n-shared"));
        assert!(store_b.recall("Kyoto").iter().any(|h| h.id == "n-shared"));
        assert!(store_a.recall("Peer B paused").is_empty());
        assert_eq!(store_a.edges().unwrap(), store_b.edges().unwrap());

        // Index on B was rebuilt after merge.
        {
            let idx_b = AmrIndex::open(&store_b.index_path()).unwrap();
            assert_eq!(idx_b.search("Kyoto").unwrap(), vec!["n-shared".to_string()]);
            assert!(idx_b.search("Peer B paused").unwrap().is_empty());
        }

        // Pre-merge backup on B captured the overwritten "Prefers black tea" version.
        let backup_name = sum_b.backup_dir.as_ref().unwrap();
        let backed_raw = std::fs::read_to_string(
            store_b
                .sync_backups_dir()
                .join(backup_name)
                .join("nodes/n-shared.md"),
        )
        .unwrap();
        assert!(backed_raw.contains("Prefers black tea"), "{backed_raw}");

        // Restoring the pre-merge backup recovers the prior local version cleanly.
        assert!(store_b.restore_sync_backup(backup_name).unwrap());
        assert_eq!(
            store_b.live_node("n-shared").unwrap().body,
            "Prefers black tea\n"
        );

        // 7-day rolling pruning removes expired sync-backups while keeping recent ones.
        let old_dir = store_a.sync_backups_dir().join("sync-1000");
        std::fs::create_dir_all(&old_dir).unwrap();
        store_a
            .prune_sync_backups(now + (SYNC_BACKUP_KEEP_DAYS + 1) * 24 * 60 * 60 * 1000)
            .unwrap();
        assert!(!old_dir.exists());
    }

    #[test]
    fn amr_sync_forget_tombstone_wins_and_never_resurrects_offline_edit() {
        let dir_a = Tmp::new("tomb-a");
        let dir_b = Tmp::new("tomb-b");
        let store_a = AmrStore::at(&dir_a.path);
        let store_b = AmrStore::at(&dir_b.path);
        store_a.init().unwrap();
        store_b.init().unwrap();

        let initial = sync_draft(
            "n-laptop",
            "2026-10-07T00:00:00Z",
            "Uses old laptop",
            Sensitivity::Plain,
        );
        store_a.remember(&initial).unwrap();
        store_b.remember(&initial).unwrap();
        store_a.rebuild_index().unwrap();
        store_b.rebuild_index().unwrap();

        let base_cursor_a = store_a
            .export_delta_since_at(0, "peer-a", 1_791_500_000_000)
            .unwrap()
            .next_cursor;
        let base_cursor_b = store_b
            .export_delta_since_at(0, "peer-b", 1_791_500_000_000)
            .unwrap()
            .next_cursor;

        // Peer A edits offline with a LATER timestamp; Peer B forgets offline earlier.
        seed_concurrent_node(
            &store_a,
            "n-laptop",
            "2026-10-07T04:00:00Z",
            "Uses upgraded workstation",
        );
        store_b.forget("n-laptop").unwrap();

        // Peer A reconnects and pushes its newer offline edit to Peer B first:
        // Peer B MUST NOT resurrect n-laptop.
        let offline_delta_a = store_a
            .export_delta_since_at(base_cursor_a, "peer-a", 1_791_500_005_000)
            .unwrap();
        let push_on_b = store_b
            .merge_delta(&offline_delta_a, 1_791_500_006_000)
            .unwrap();
        assert_eq!(push_on_b.added + push_on_b.updated, 0);
        assert!(store_b.is_forgotten("n-laptop"));
        assert!(store_b.recall("laptop").is_empty());

        // Peer A pulls Peer B's tombstone delta: n-laptop is deleted on Peer A,
        // its offline edit is preserved in Peer A's sync-backups/, and index.sqlite drops it.
        let delta_b = store_b
            .export_delta_since_at(base_cursor_b, "peer-b", 1_791_500_007_000)
            .unwrap();
        let pull_on_a = store_a.merge_delta(&delta_b, 1_791_500_008_000).unwrap();
        assert_eq!(pull_on_a.tombstoned, 1);
        assert!(store_a.is_forgotten("n-laptop"));
        assert!(store_a.recall("workstation").is_empty());
        assert!(AmrIndex::open(&store_a.index_path())
            .unwrap()
            .search("workstation")
            .unwrap()
            .is_empty());
        let backed = std::fs::read_to_string(
            store_a
                .sync_backups_dir()
                .join(pull_on_a.backup_dir.unwrap())
                .join("nodes/n-laptop.md"),
        )
        .unwrap();
        assert!(backed.contains("Uses upgraded workstation"), "{backed}");

        // Reconnecting later again never resurrects the forgotten node.
        let post_delta_a = store_a
            .export_delta_since_at(base_cursor_a, "peer-a", 1_791_500_010_000)
            .unwrap();
        store_b
            .merge_delta(&post_delta_a, 1_791_500_011_000)
            .unwrap();
        assert!(store_a.is_forgotten("n-laptop"));
        assert!(store_b.is_forgotten("n-laptop"));
    }

    #[test]
    fn amr_sync_sealed_nodes_reencrypt_under_receiver_key_and_redact_secrets() {
        let dir_a = Tmp::new("sealed-a");
        let dir_b = Tmp::new("sealed-b");
        let sealer_a = std::sync::Arc::new(KeyedTestSealer { tag: "peerA" });
        let sealer_b = std::sync::Arc::new(KeyedTestSealer { tag: "peerB" });
        let store_a = AmrStore::at(&dir_a.path).with_sealer(sealer_a.clone());
        let store_b = AmrStore::at(&dir_b.path).with_sealer(sealer_b.clone());
        let store_b_locked = AmrStore::at(&dir_b.path);
        store_a.init().unwrap();
        store_b.init().unwrap();

        let personal = sync_draft(
            "p-private",
            "2026-10-07T00:00:00Z",
            "Personal note about dentist and sk-secret-1234567890abcdef1234",
            Sensitivity::Personal,
        );
        store_a.remember(&personal).unwrap();

        let root_key = crate::fleet_sync_crypto::SyncRootKey::from_bytes([0x5Au8; 32]);
        let delta = store_a
            .export_delta_since_at(0, "peer-a", 1_791_500_000_000)
            .unwrap();
        assert_eq!(delta.nodes.len(), 1);
        assert!(delta.nodes[0].sealed);
        assert!(!delta.nodes[0].markdown.contains("sk-secret-1234567890"));

        let env = store_a
            .seal_delta(&delta, &root_key, 1, "hub-1", "peer-a", "hub-1")
            .unwrap();
        let aad = crate::fleet_sync_crypto::SyncChunkAad {
            hub_id: "hub-1".into(),
            sender_id: "peer-a".into(),
            recipient_id: "hub-1".into(),
            chunk_id: nyx_proto::hub_sync::AMR_DELTA_CHUNK_ID.into(),
            seq: delta.next_cursor,
        };

        // Locked receiver fails closed without writing plaintext .md on disk.
        assert!(matches!(
            store_b_locked.merge_sealed_delta(&env, &root_key, 1, &aad, 1_791_500_001_000),
            Err(AmrError::Paused(_))
        ));
        assert!(!dir_b.path.join("nodes/p-private.md").exists());

        // Unlocked receiver decrypts E2EE delta and re-seals under its own local at_rest key.
        let merged = store_b
            .merge_sealed_delta(&env, &root_key, 1, &aad, 1_791_500_002_000)
            .unwrap();
        assert_eq!(merged.added, 1);
        assert!(!dir_b.path.join("nodes/p-private.md").exists());
        let raw_b = std::fs::read_to_string(dir_b.path.join("nodes/p-private.sealed")).unwrap();
        assert!(raw_b.starts_with("peerB:"), "{raw_b}");
        assert!(sealer_a
            .open("grokhub:amr-node:v1:p-private", raw_b.trim())
            .is_err());
        assert!(store_b
            .recall("dentist")
            .iter()
            .any(|h| h.id == "p-private"));
        assert!(
            AmrIndex::open(&store_b.index_path())
                .unwrap()
                .ids()
                .unwrap()
                .is_empty(),
            "sealed nodes must never enter disk index.sqlite"
        );
    }

    #[test]
    fn duplicate_id_fails_without_overwriting_and_concurrent_stores_never_collide() {
        let dir = Tmp::new("amr-dup-and-conc");
        let a = AmrStore::at(&dir.path);
        let b = AmrStore::at(&dir.path);
        let first = sync_draft(
            "fact-unique-1",
            "2026-10-08T00:00:00Z",
            "Original fact line.",
            Sensitivity::Plain,
        );
        a.remember(&first).unwrap();

        let dup = sync_draft(
            "fact-unique-1",
            "2026-10-09T00:00:00Z",
            "Overwrite attempt.",
            Sensitivity::Plain,
        );
        assert!(matches!(
            b.remember(&dup),
            Err(AmrError::DuplicateId(ref id)) if id == "fact-unique-1"
        ));
        let loaded = std::fs::read_to_string(dir.path.join("nodes/fact-unique-1.md")).unwrap();
        assert!(loaded.contains("Original fact line."), "{loaded}");

        let t1 = std::thread::spawn({
            let a = a.clone();
            move || {
                for i in 0..8 {
                    let d = sync_draft(
                        &format!("conc-a-{i}"),
                        "2026-10-08T00:00:00Z",
                        &format!("Line a-{i}"),
                        Sensitivity::Plain,
                    );
                    a.remember(&d).unwrap();
                    let _ = a
                        .export_delta_since_at(0, "dev-a", 1_791_500_000_000)
                        .unwrap();
                }
            }
        });
        let t2 = std::thread::spawn({
            let b = b.clone();
            move || {
                for i in 0..8 {
                    let d = sync_draft(
                        &format!("conc-b-{i}"),
                        "2026-10-08T00:00:00Z",
                        &format!("Line b-{i}"),
                        Sensitivity::Plain,
                    );
                    b.remember(&d).unwrap();
                    let _ = b
                        .export_delta_since_at(0, "dev-b", 1_791_500_000_000)
                        .unwrap();
                }
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
        assert!(a.recall("Line b-7").iter().any(|h| h.id == "conc-b-7"));
    }

    #[test]
    fn merge_delta_advances_equal_bool_pause_timestamp_and_restore_prunes_meta() {
        let dir = Tmp::new("amr-pause-prune");
        let store = AmrStore::at(&dir.path);
        let d1 = sync_draft(
            "fact-pause-1",
            "2026-10-08T00:00:00Z",
            "Track pause clock.",
            Sensitivity::Plain,
        );
        store.remember(&d1).unwrap();
        std::fs::write(
            dir.path.join("nodes/fact-pause-1.paused"),
            "paused: you asked\n",
        )
        .unwrap();
        let initial = store
            .export_delta_since_at(0, "dev-a", 1_791_500_000_000)
            .unwrap();
        assert!(initial.nodes[0].paused);

        // Same paused bool (`true`) but higher timestamp must advance local `paused_at_ms`.
        let mut remote_node = initial.nodes[0].clone();
        let bumped_pause_ms = initial.nodes[0].paused_at_ms.saturating_add(50_000);
        remote_node.paused_at_ms = bumped_pause_ms;
        let delta = nyx_proto::hub_sync::AmrDelta {
            version: nyx_proto::hub_sync::AMR_DELTA_VERSION,
            source_device_id: "dev-b".into(),
            since_cursor: 0,
            next_cursor: 10,
            nodes: vec![remote_node],
            edges: vec![],
            skills: vec![],
            prefs: vec![],
            chats: vec![],
            attachments: vec![],
            ..nyx_proto::hub_sync::AmrDelta::default()
        };
        store.merge_delta(&delta, bumped_pause_ms + 1_000).unwrap();
        let exported = store
            .export_delta_since_at(0, "dev-a", bumped_pause_ms + 2_000)
            .unwrap();
        assert_eq!(exported.nodes[0].paused_at_ms, bumped_pause_ms);

        // Adding a node during a second merge and restoring backup must prune removed entries from sync-meta.
        let dir_remote = Tmp::new("amr-pause-prune-remote");
        let remote_store = AmrStore::at(&dir_remote.path);
        let post_backup = sync_draft(
            "fact-post-backup",
            "2026-10-09T00:00:00Z",
            "Post backup node.",
            Sensitivity::Plain,
        );
        remote_store.remember(&post_backup).unwrap();
        let remote_delta = remote_store
            .export_delta_since_at(0, "dev-b", bumped_pause_ms + 5_000)
            .unwrap();
        let merged2 = store
            .merge_delta(&remote_delta, bumped_pause_ms + 6_000)
            .unwrap();
        let backup_name = merged2.backup_dir.unwrap();
        assert!(store.restore_sync_backup(&backup_name).unwrap());
        let after_restore = store
            .export_delta_since_at(0, "dev-a", bumped_pause_ms + 7_000)
            .unwrap();
        assert!(after_restore
            .nodes
            .iter()
            .all(|n| n.id != "fact-post-backup"));
    }
}
