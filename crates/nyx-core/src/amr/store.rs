//! Filesystem store. `at` does not create directories. `recall` never does either.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::index::{AmrIndex, INDEX_FILE};
use super::schema::{
    check_confidence, Edge, EdgeRel, Node, NodeDraft, NodeHit, NodeId, Profile, Sensitivity,
};
use super::{AmrError, Sealer};
use crate::redact::redact_secrets;

const README: &str = "\
amr_schema: 2
Local files only. Nothing in amr/ is hub-synced.
nodes/<id>.md is one preference, fact, decision, trail, person, project, routine, need, or mind prior. You can cat it or git it.
nodes/<id>.sealed is a personal or sensitive node, sealed at rest. Its key is in your OS keyring.
edges/edges.jsonl stores one JSON edge per line.
dreams/ holds reports, such as import-<date>.md from the one-time import.
Secrets are redacted on write. forget leaves nodes/<id>.tombstone: the node stays on disk and recall skips it.
index.sqlite is a full-text index of the plain nodes. Delete it any time; it is rebuilt from nodes/.
";

const RECALL_CAP: usize = 20;

/// How [`AmrStore::recall_hybrid`] ranks.
pub struct RecallOpts<'a> {
    /// Now, in Unix milliseconds; a node's age is counted from its `updated`.
    pub now_ms: u64,
    /// A score halves every this many seconds of age (0 turns decay off).
    pub half_life_secs: f64,
    /// Most lines returned.
    pub cap: usize,
    /// Recall by meaning too, when the embedding model is on disk.
    pub meaning: Option<Meaning<'a>>,
}

/// The meaning part of [`RecallOpts`].
pub struct Meaning<'a> {
    /// The ask, encoded.
    pub query: &'a [f32],
    /// Encodes one body line; `None` skips it.
    pub encode: &'a dyn Fn(&str) -> Option<Vec<f32>>,
    /// Lowest cosine that counts.
    pub floor: f32,
    /// Share of the best word score a perfect meaning match adds.
    pub weight: f64,
    /// Most nodes that may join by meaning alone.
    pub only_cap: usize,
}
const SEALED_EXT: &str = "sealed";
const TOMBSTONE_EXT: &str = "tombstone";
/// `nodes/<id>.paused`: the user said not to use this line. It stays on disk
/// and on Personal, but recall, the USER block and dreams skip it.
const PAUSED_EXT: &str = "paused";

/// Associated data for one sealed node: it can't be renamed to another id.
fn node_aad(id: &str) -> String {
    format!("grokhub:amr-node:v1:{id}")
}

/// Encodes one line for meaning (the static embedding model).
pub type Encoder = Arc<dyn Fn(&str) -> Option<Vec<f32>> + Send + Sync>;

/// `{config}/amr`. Scratch refuses `remember` and `link` before any write.
#[derive(Clone)]
pub struct AmrStore {
    root: PathBuf,
    scratch: bool,
    /// When false, [`Self::remember`], [`Self::link`] and [`Self::resave`]
    /// return [`AmrError::WritesOff`]. Forget still works.
    writes: bool,
    sealer: Option<Arc<dyn Sealer>>,
    /// Near-duplicate facts by meaning, while the model is loaded.
    encoder: Option<Encoder>,
}

impl std::fmt::Debug for AmrStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AmrStore")
            .field("root", &self.root)
            .field("scratch", &self.scratch)
            .field("writes", &self.writes)
            .field("sealer", &self.sealer.is_some())
            .field("encoder", &self.encoder.is_some())
            .finish()
    }
}

/// What [`AmrStore::forget_matching`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForgetReport {
    /// Ids that got a tombstone, sorted.
    pub forgotten: Vec<String>,
    /// Sealed nodes that stayed shut, so they could not be matched or forgotten.
    pub locked: usize,
}

/// Every live node plus how many sealed ones stayed shut.
pub(super) struct Loaded {
    pub(super) nodes: Vec<Node>,
    pub(super) locked: usize,
    pub(super) why: Option<String>,
}

/// `/recall` hits plus how many sealed nodes could not be opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecallReport {
    pub hits: Vec<NodeHit>,
    /// Sealed nodes skipped (locked keyring, missing key, or damaged).
    pub locked: usize,
    /// The sealer's reason for the first skipped node.
    pub why: Option<String>,
}

/// Structured contextual card metadata attached to a [`Node`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ContextMeta {
    pub why_saved: String,
    pub learned: String,
    pub continue_learning: String,
    pub category: String,
}

impl AmrStore {
    /// Point at a root. Does not create it.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            scratch: false,
            writes: true,
            sealer: None,
            encoder: None,
        }
    }

    /// Merge near-duplicate facts by meaning too (cosine at or over
    /// [`super::NEAR_DUP_COSINE`]), not only by topic.
    pub fn with_encoder(mut self, encoder: Encoder) -> Self {
        self.encoder = Some(encoder);
        self
    }

    pub(super) fn encoder(&self) -> Option<&Encoder> {
        self.encoder.as_ref()
    }

    /// Seal personal and sensitive nodes with `sealer`. Without one they
    /// are refused ([`AmrError::Paused`]) and sealed files read as locked.
    pub fn with_sealer(mut self, sealer: Arc<dyn Sealer>) -> Self {
        self.sealer = Some(sealer);
        self
    }

    /// The store's directory, `{config}/amr`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_scratch(&self) -> bool {
        self.scratch
    }

    /// Incognito. Later writes return [`AmrError::Scratch`] and touch nothing.
    pub fn set_scratch(&mut self, scratch: bool) {
        self.scratch = scratch;
    }

    /// Whether notes, edits and edges may be written. On by default.
    pub fn memory_writes(&self) -> bool {
        self.writes
    }

    /// The memory off switch. Later [`Self::remember`] and [`Self::link`]
    /// calls return [`AmrError::WritesOff`] and touch nothing. Forget still
    /// works, so a person can delete a row while learning is off.
    pub fn set_memory_writes(&mut self, on: bool) {
        self.writes = on;
    }

    /// Create `nodes/`, `edges/`, `dreams/`, and `README.md` if they are missing.
    /// An existing README or node file is left as it is.
    pub fn init(&self) -> Result<(), AmrError> {
        for sub in ["nodes", "edges", "dreams"] {
            fs::create_dir_all(self.root.join(sub)).map_err(io_err)?;
        }
        let readme = self.root.join("README.md");
        if !readme.exists() {
            fs::write(&readme, README).map_err(io_err)?;
        }
        Ok(())
    }

    pub fn is_initialized(&self) -> bool {
        self.root.join("nodes").is_dir()
            && self.root.join("edges").is_dir()
            && self.root.join("dreams").is_dir()
            && self.root.join("README.md").is_file()
    }

    /// The `amr_schema:` line in README, if the file and the line are both there.
    pub fn schema_version(&self) -> Option<u32> {
        let text = fs::read_to_string(self.root.join("README.md")).ok()?;
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("amr_schema:") {
                return rest.trim().parse().ok();
            }
        }
        None
    }

    /// Case-insensitive substring over body lines, tags, and id.
    /// Sorted by id. At most 20 hits. A missing or broken store is empty.
    pub fn recall(&self, query: &str) -> Vec<NodeHit> {
        self.recall_report(query).hits
    }

    /// [`Self::recall`] plus the sealed nodes that could not be opened.
    /// Sealed nodes are opened in memory only; nothing is written.
    /// Tombstoned nodes are skipped.
    pub fn recall_report(&self, query: &str) -> RecallReport {
        let mut report = RecallReport::default();
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return report;
        }
        let loaded = self.load_live();
        report.locked = loaded.locked;
        report.why = loaded.why;
        let mut hits = Vec::new();
        for node in &self.visible(loaded.nodes) {
            hits.extend(match_lines(node, &query));
        }
        hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        hits.truncate(RECALL_CAP);
        report.hits = hits
            .into_iter()
            .map(|(id, _, line)| NodeHit { id, line })
            .collect();
        report
    }

    /// Lines for `words`, best first (M2). Each live node that isn't
    /// superseded or proposed scores `(−bm25) × decay` from an in-memory FTS5
    /// index of those nodes (sealed text never reaches disk), where decay
    /// halves the score every [`RecallOpts::half_life_secs`] since the node's
    /// `updated` stamp. With [`RecallOpts::meaning`], a node whose closest
    /// body line is at or over the floor gains `top × weight × share × decay`
    /// (`top` is the best word score, or 1 with no word match; `share` is how
    /// far the cosine is past the floor), and up to `only_cap` nodes that
    /// share no word can join that way. A fact (or its aliases, in the
    /// index's tags column) about a category the words name, such as a game
    /// for "wow", ranks above every other match. A node's matched lines come
    /// out together, most words first. Ties go to the newer node, then id.
    /// At most `cap` lines.
    pub fn recall_hybrid(&self, words: &[String], opts: &RecallOpts<'_>) -> Vec<NodeHit> {
        let words: Vec<String> = words
            .iter()
            .map(|w| w.trim().to_ascii_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        if opts.cap == 0 || (words.is_empty() && opts.meaning.is_none()) {
            return Vec::new();
        }
        let nodes = self.visible_at(self.load_live().nodes, opts.now_ms);
        let decay = |node: &Node| {
            let updated = crate::pulse_sources::parse_date_ms(&node.updated).unwrap_or(0);
            let age = opts.now_ms.saturating_sub(updated) as f64 / 1000.0;
            crate::recall_score::combine_score(-1.0, age, opts.half_life_secs)
        };
        // (score, node index, lines)
        let mut scored: Vec<(f64, usize, Vec<String>)> = Vec::new();
        let bm25 = if words.is_empty() {
            Vec::new()
        } else {
            AmrIndex::in_memory(&nodes)
                .and_then(|index| index.bm25_any(&words))
                .unwrap_or_default()
        };
        for (id, raw) in bm25 {
            let Some(at) = nodes.iter().position(|n| n.id == id) else {
                continue;
            };
            let node = &nodes[at];
            let mut lines = score_lines(node, &words);
            // Most words first; a stable sort keeps line order on ties.
            lines.sort_by_key(|line| std::cmp::Reverse(line.0));
            let mut lines: Vec<String> = lines.into_iter().map(|(_, line)| line).collect();
            if lines.is_empty() {
                // A prefix match the substring scan missed: the first line.
                lines.extend(first_line(node));
            }
            scored.push((-raw * decay(node), at, lines));
        }
        if let Some(meaning) = &opts.meaning {
            self.add_meaning(&nodes, meaning, &decay, &mut scored);
        }
        let named = named_categories(&words, &nodes);
        let in_named = |at: usize| {
            let node = &nodes[at];
            node.node_type.is_user_model() && named.contains(&node.category())
        };
        scored.sort_by(|a, b| {
            in_named(b.1)
                .cmp(&in_named(a.1))
                .then_with(|| b.0.total_cmp(&a.0))
                .then_with(|| nodes[b.1].updated.cmp(&nodes[a.1].updated))
                .then_with(|| nodes[a.1].id.cmp(&nodes[b.1].id))
        });
        let mut out: Vec<NodeHit> = Vec::new();
        for (_, at, lines) in scored {
            for line in lines {
                if out.len() >= opts.cap {
                    return out;
                }
                out.push(NodeHit {
                    id: nodes[at].id.clone(),
                    line,
                });
            }
        }
        out
    }

    /// The meaning half of [`Self::recall_hybrid`].
    fn add_meaning(
        &self,
        nodes: &[Node],
        meaning: &Meaning<'_>,
        decay: &dyn Fn(&Node) -> f64,
        scored: &mut Vec<(f64, usize, Vec<String>)>,
    ) {
        if meaning.query.is_empty() {
            return;
        }
        let top = scored.iter().map(|s| s.0).fold(0.0f64, f64::max);
        let top = if scored.is_empty() || top <= 0.0 {
            1.0
        } else {
            top
        };
        let mut near: Vec<(f32, usize, String)> = nodes
            .iter()
            .enumerate()
            .filter_map(|(at, node)| {
                node.body
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .filter_map(|line| {
                        let v = (meaning.encode)(line)?;
                        Some((crate::static_embed::cosine(meaning.query, &v), line))
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .filter(|(cos, _)| *cos >= meaning.floor)
                    .map(|(cos, line)| (cos, at, line.to_string()))
            })
            .collect();
        near.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut only = 0usize;
        for (cos, at, line) in near {
            let share = f64::from((cos - meaning.floor) / (1.0 - meaning.floor)).clamp(0.0, 1.0);
            let boost = top * meaning.weight * share * decay(&nodes[at]);
            if let Some(hit) = scored.iter_mut().find(|s| s.1 == at) {
                hit.0 += boost;
            } else if only < meaning.only_cap {
                only += 1;
                scored.push((boost, at, vec![line]));
            }
        }
    }

    /// True when `nodes/<id>.tombstone` is there.
    pub fn is_forgotten(&self, id: &str) -> bool {
        NodeId::parse(id)
            .and_then(|id| self.node_path(&id))
            .is_ok_and(|path| path.with_extension(TOMBSTONE_EXT).is_file())
    }

    /// Tombstone one node: the node file stays, `nodes/<id>.tombstone` marks it,
    /// and recall, History and the first-turn pack skip it from then on.
    /// Refuses scratch and ids with no node file. A second forget is a no-op.
    pub fn forget(&self, id: &str) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        let id = NodeId::parse(id)?;
        if !self.node_exists(&id)? {
            return Err(AmrError::MissingNode(id.as_str().to_string()));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        // A wiki export that read this line first writes its page first.
        let _held = self.hold_reports()?;
        self.write_tombstone(&id, now, "")
    }

    /// `forgotten: <stamp>` plus `extra` lines, and the id leaves
    /// `index.sqlite` and the wiki. An existing tombstone stays as it is.
    pub(super) fn write_tombstone(
        &self,
        id: &NodeId,
        now_ms: u64,
        extra: &str,
    ) -> Result<(), AmrError> {
        let marker = self.node_path(id)?.with_extension(TOMBSTONE_EXT);
        if !marker.is_file() {
            let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
            fs::write(&marker, format!("forgotten: {stamp}\n{extra}")).map_err(io_err)?;
        }
        self.drop_wiki_pages(&|named| named == id.as_str())?;
        self.unindex(id.as_str())
    }

    /// True when the node is stored sealed (`nodes/<id>.sealed`).
    pub(super) fn is_sealed(&self, id: &NodeId) -> bool {
        self.node_path(id)
            .is_ok_and(|path| path.with_extension(SEALED_EXT).is_file())
    }

    /// Tombstone every live node whose body, tags or id contains `query`
    /// (the same match as recall, with no cap). Sealed nodes that can't be
    /// opened are counted, not forgotten. Scratch refuses before any read.
    pub fn forget_matching(&self, query: &str) -> Result<ForgetReport, AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        let query = query.trim().to_ascii_lowercase();
        let mut report = ForgetReport::default();
        if query.is_empty() {
            return Ok(report);
        }
        let loaded = self.load_live();
        report.locked = loaded.locked;
        for node in &loaded.nodes {
            if match_lines(node, &query).is_empty() {
                continue;
            }
            self.forget(&node.id)?;
            report.forgotten.push(node.id.clone());
        }
        report.forgotten.sort();
        Ok(report)
    }

    /// True when the user paused this node on Personal.
    pub fn is_paused(&self, id: &str) -> bool {
        NodeId::parse(id)
            .and_then(|id| self.node_path(&id))
            .is_ok_and(|path| path.with_extension(PAUSED_EXT).is_file())
    }

    /// Pause a node (the agent stops using it) or let it be used again. The
    /// node file is not rewritten, so a sealed note pauses too. Pausing twice
    /// or resuming a live node is a no-op. Refuses scratch.
    pub fn set_paused(&self, id: &str, paused: bool) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        let id = NodeId::parse(id)?;
        if !self.node_exists(&id)? {
            return Err(AmrError::MissingNode(id.as_str().to_string()));
        }
        let marker = self.node_path(&id)?.with_extension(PAUSED_EXT);
        if paused {
            // A dream that read this line first writes its report first.
            let _held = self.hold_reports()?;
            if !marker.is_file() {
                fs::write(&marker, "paused: you asked\n").map_err(io_err)?;
            }
            // No copy of a paused line stays in a dream report: each Merged
            // or Retired line naming it, and its USER.md proposal, go.
            let quoted = fs::read_to_string(self.node_path(&id)?)
                .ok()
                .and_then(|text| Node::from_markdown(&text).ok())
                .filter(|node| !node.sensitivity.sealed())
                .map(|node| super::dream::report_quote(&node));
            self.drop_dream_lines(&|named| named == id.as_str(), &|line| {
                quoted.as_deref() == Some(line)
            })?;
            self.drop_wiki_pages(&|named| named == id.as_str())?;
            return self.unindex(id.as_str());
        }
        match fs::remove_file(&marker) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(io_err(err)),
        }
        if self.index_path().is_file() && !self.is_sealed(&id) {
            if let Some(node) = self
                .load_live()
                .nodes
                .into_iter()
                .find(|n| n.id == id.as_str())
            {
                if !is_proposed(&node) {
                    AmrIndex::open(&self.index_path())?.add(&node)?;
                }
            }
        }
        Ok(())
    }

    /// Delete a node for good: its file, sealed copy, tombstone and pause
    /// marker, and its index row. Only Personal's Wipe calls this, after the
    /// user confirmed. No file is a no-op. Refuses scratch.
    pub fn purge(&self, id: &str) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        let id = NodeId::parse(id)?;
        let path = self.node_path(&id)?;
        for ext in ["md", SEALED_EXT, TOMBSTONE_EXT, PAUSED_EXT] {
            match fs::remove_file(path.with_extension(ext)) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(io_err(err)),
            }
        }
        self.unindex(id.as_str())
    }

    /// A node recall leaves out though it is live: proposed, paused, or from
    /// a source that is not about the user (file grant, machine state).
    fn held_back(&self, node: &Node) -> bool {
        is_proposed(node)
            || self.is_paused(&node.id)
            || super::is_profile_excluded_source(&node.source)
    }

    /// Every user-model node on disk, forgotten ones too, for Wipe. Sealed
    /// nodes that can't be opened are counted, not listed.
    pub(super) fn user_model_ids_on_disk(&self) -> (Vec<String>, usize) {
        let live = self.load_live();
        let gone = self.load_forgotten();
        let ids = live
            .nodes
            .iter()
            .chain(gone.nodes.iter())
            .filter(|n| n.node_type.is_user_model())
            .map(|n| n.id.clone())
            .collect();
        (ids, live.locked + gone.locked)
    }

    /// Lift a tombstone so an explicit remember of the same line counts again.
    /// No tombstone is a no-op. Refuses scratch.
    pub fn revive(&self, id: &str) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        let id = NodeId::parse(id)?;
        let marker = self.node_path(&id)?.with_extension(TOMBSTONE_EXT);
        match fs::remove_file(&marker) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(io_err(err)),
        }
    }

    /// Undo a soft delete (`forget`): lift `nodes/<id>.tombstone` and restore
    /// the node to `index.sqlite` when plain and non-proposed. Idempotent when
    /// the node is already live; refuses scratch and missing nodes.
    pub fn unforget(&self, id: &str) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        let parsed = NodeId::parse(id)?;
        if !self.node_exists(&parsed)? {
            return Err(AmrError::MissingNode(parsed.as_str().to_string()));
        }
        self.revive(id)?;
        if let Some(node) = self.live_node(id)
            && !node.sensitivity.sealed()
            && self.index_path().is_file()
            && !is_proposed(&node)
        {
            AmrIndex::open(&self.index_path())?.add(&node)?;
        }
        Ok(())
    }

    /// Every live node whose `source` starts with `prefix` (Spike-8a: the
    /// `scope:` nodes the local indexers write), sorted by file name, plus how
    /// many sealed nodes stayed shut. A paused or superseded node is still
    /// one: it is what the scope taught, and "Forget these" tombstones it.
    /// Opens sealed nodes in memory only.
    pub fn live_from_source(&self, prefix: &str) -> (Vec<Node>, usize) {
        let loaded = self.load_live();
        let nodes = loaded
            .nodes
            .into_iter()
            .filter(|n| n.source.starts_with(prefix))
            .collect();
        (nodes, loaded.locked)
    }

    /// The nodes of [`Self::live_from_source`] that scoped recall can return: a
    /// paused, proposed, superseded or raw-grant node (`files:`,
    /// `browser_history:`, `system_state`) is left out, while unpaused
    /// `scope:apps` stays available for on-demand library queries.
    pub fn recallable_from_source(&self, prefix: &str) -> (Vec<Node>, usize) {
        let (nodes, locked) = self.live_from_source(prefix);
        let superseded = self.superseded_ids();
        let filtered = nodes
            .into_iter()
            .filter(|n| {
                !superseded.contains(&n.id)
                    && !is_proposed(n)
                    && !self.is_paused(&n.id)
                    && !(n.source.starts_with("scope:files:")
                        || n.source.starts_with("scope:browser_history:")
                        || n.source.starts_with("scope:system_state"))
            })
            .collect();
        (filtered, locked)
    }

    /// Node files on disk (`.md` and `.sealed`), tombstoned ones included.
    pub fn node_file_count(&self) -> usize {
        let Ok(read) = fs::read_dir(self.root.join("nodes")) else {
            return 0;
        };
        read.flatten()
            .filter(|entry| {
                matches!(
                    entry.path().extension().and_then(|ext| ext.to_str()),
                    Some("md" | SEALED_EXT)
                )
            })
            .count()
    }

    /// Every node that is not tombstoned, sorted by file name. Sealed nodes
    /// that can't be opened are counted in `locked`. A bad file is skipped.
    pub(super) fn load_live(&self) -> Loaded {
        self.load_nodes(false)
    }

    /// Tombstoned nodes only, so a forget can be kept out of synced files.
    pub(super) fn load_forgotten(&self) -> Loaded {
        self.load_nodes(true)
    }

    fn load_nodes(&self, tombstoned: bool) -> Loaded {
        let mut loaded = Loaded {
            nodes: Vec::new(),
            locked: 0,
            why: None,
        };
        let Ok(read) = fs::read_dir(self.root.join("nodes")) else {
            return loaded;
        };
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in read.flatten() {
            let path = entry.path();
            if matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("md" | SEALED_EXT)
            ) && path.with_extension(TOMBSTONE_EXT).is_file() == tombstoned
            {
                files.push(path);
            }
        }
        files.sort();
        for path in files {
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                quarantine_node(&path);
                continue;
            };
            let sealed = path.extension().and_then(|ext| ext.to_str()) == Some(SEALED_EXT);
            let text = if sealed {
                let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let opened = match &self.sealer {
                    Some(sealer) => sealer.open(&node_aad(id), text.trim()),
                    None => Err("private memory is locked".to_string()),
                };
                match opened {
                    Ok(plain) => plain,
                    Err(why) => {
                        loaded.locked += 1;
                        loaded.why.get_or_insert(why);
                        continue;
                    }
                }
            } else {
                text
            };
            let Ok(mut node) = Node::from_markdown(&text) else {
                quarantine_node(&path);
                continue;
            };
            // Sealed before Spike-5a wrote the tier into the frontmatter.
            if sealed && !node.sensitivity.sealed() {
                node.sensitivity = Sensitivity::Personal;
            }
            loaded.nodes.push(node);
        }
        loaded
    }

    /// Ids that a later node replaced (`supersedes` edge targets). Recall
    /// and `/memory` skip them; the files stay.
    ///
    /// Read in log order: an edit back (`A→B` after `B→A`) undoes the first
    /// edge instead of hiding both. An edge whose replacing node is forgotten
    /// no longer hides a node that is live again (the user remembered it after
    /// a dream merge).
    pub fn superseded_ids(&self) -> std::collections::BTreeSet<String> {
        let mut active: Vec<(String, String)> = Vec::new();
        for edge in self.edges().unwrap_or_default() {
            if edge.rel != EdgeRel::Supersedes {
                continue;
            }
            active.retain(|(from, to)| !(from == &edge.to && to == &edge.from));
            active.push((edge.from, edge.to));
        }
        active
            .into_iter()
            .filter(|(from, to)| !(self.is_forgotten(from) && !self.is_forgotten(to)))
            .map(|(_, to)| to)
            .collect()
    }

    /// Live nodes that recall can return: not tombstoned, superseded, paused
    /// or proposed. Sealed nodes appear only when they opened.
    pub fn recallable(&self) -> (Vec<Node>, usize) {
        let loaded = self.load_live();
        (self.visible(loaded.nodes), loaded.locked)
    }

    /// The plain nodes [`Self::recallable`] returns, read without opening or
    /// even reading a `.sealed` file: what a reader that holds no key (the
    /// hub's MCP bridge) may show. An id with a `.sealed` file beside its
    /// `.md`, and a `.md` whose frontmatter says sealed, are left out. A file
    /// that won't parse is skipped and left where it is. Sorted by file name.
    pub fn plain_recallable(&self) -> Vec<Node> {
        let Ok(read) = fs::read_dir(self.root.join("nodes")) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = read
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension().and_then(|ext| ext.to_str()) == Some("md")
                    && !path.with_extension(TOMBSTONE_EXT).is_file()
                    && !path.with_extension(SEALED_EXT).is_file()
            })
            .collect();
        files.sort();
        let nodes = files
            .iter()
            .filter_map(|path| fs::read_to_string(path).ok())
            .filter_map(|text| Node::from_markdown(&text).ok())
            .filter(|node| !node.sensitivity.sealed())
            .collect();
        self.visible(nodes)
    }

    /// `nodes` without the ones recall leaves out though they are live:
    /// superseded, proposed, paused or stale right now. Every reader that
    /// hands lines to the model or to another app goes through this one
    /// filter.
    fn visible(&self, nodes: Vec<Node>) -> Vec<Node> {
        self.visible_at(nodes, wall_ms())
    }

    /// [`Self::visible`] with staleness judged at `now_ms`.
    pub(super) fn visible_at(&self, nodes: Vec<Node>, now_ms: u64) -> Vec<Node> {
        let superseded = self.superseded_ids();
        nodes
            .into_iter()
            .filter(|n| !superseded.contains(&n.id) && !self.held_back(n) && !n.is_stale(now_ms))
            .collect()
    }

    /// `amr/index.sqlite`.
    pub fn index_path(&self) -> PathBuf {
        self.root.join(INDEX_FILE)
    }

    /// Rebuild `index.sqlite` from the plain recallable nodes. Sealed text
    /// never goes in it. Refuses scratch.
    pub fn rebuild_index(&self) -> Result<AmrIndex, AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        fs::create_dir_all(&self.root).map_err(io_err)?;
        let (nodes, _) = self.recallable();
        let plain: Vec<Node> = nodes
            .into_iter()
            .filter(|n| !n.sensitivity.sealed())
            .collect();
        let index = AmrIndex::open(&self.index_path())?;
        index.replace_all(&plain)?;
        Ok(index)
    }

    /// Replace `index.sqlite`, when there is one, with a new file built from
    /// the nodes left. A deleted row's text stays in the old file's free
    /// pages and FTS segments, so Wipe, which deletes lines for good, starts
    /// the file over rather than trusting the row deletes. No index is a
    /// no-op: the store never starts one on its own.
    pub(super) fn start_index_over(&self) -> Result<(), AmrError> {
        let path = self.index_path();
        if !path.is_file() {
            return Ok(());
        }
        for side in ["", "-journal", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_os_string();
            name.push(side);
            match fs::remove_file(PathBuf::from(name)) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(io_err(err)),
            }
        }
        self.rebuild_index().map(|_| ())
    }

    /// An in-memory index of the sealed nodes that open right now (unlock).
    pub fn sealed_index(&self) -> Result<AmrIndex, AmrError> {
        let (nodes, _) = self.recallable();
        let sealed: Vec<Node> = nodes
            .into_iter()
            .filter(|n| n.sensitivity.sealed())
            .collect();
        AmrIndex::in_memory(&sealed)
    }

    /// Drop `id` from `index.sqlite` when the file is there.
    pub(super) fn unindex(&self, id: &str) -> Result<(), AmrError> {
        let path = self.index_path();
        if !path.is_file() {
            return Ok(());
        }
        AmrIndex::open(&path)?.remove(id)
    }

    /// Write `nodes/<id>.md`. Refuses duplicates, bad ids, and scratch, and
    /// a user-model line that is not a fact about the user
    /// ([`super::profile_admit`]).
    pub fn remember(&self, draft: &NodeDraft) -> Result<NodeId, AmrError> {
        self.remember_profile(draft, &Profile::default())
    }

    /// [`Self::remember`] with schema 2 keys (category, evidence, ...).
    pub fn remember_profile(
        &self,
        draft: &NodeDraft,
        profile: &Profile,
    ) -> Result<NodeId, AmrError> {
        self.remember_with_meta(draft, profile, &ContextMeta::default())
    }

    /// [`Self::remember_profile`] with structured contextual metadata
    /// (`why_saved`, `learned`, `continue_learning`, `category`).
    pub fn remember_with_meta(
        &self,
        draft: &NodeDraft,
        profile: &Profile,
        meta: &ContextMeta,
    ) -> Result<NodeId, AmrError> {
        if draft.source.trim().is_empty() {
            return Err(AmrError::BadFrontmatter("empty source".into()));
        }
        let mut profile = profile.clone();
        if draft.node_type.is_user_model() {
            super::admit::admit(&draft.source, &draft.tags, &draft.body)
                .map_err(AmrError::Refused)?;
            super::lexicon::fill(&mut profile, &draft.body, &[]);
        }
        if !profile.context.is_empty() {
            super::admit::admit("context", &[], &profile.context).map_err(AmrError::Refused)?;
        }
        for field in [&meta.why_saved, &meta.learned, &meta.continue_learning] {
            if !field.trim().is_empty() {
                super::admit::admit("context", &draft.tags, field).map_err(AmrError::Refused)?;
            }
        }
        if profile.category.is_none() && !meta.category.trim().is_empty() {
            profile.category =
                super::schema::Category::parse(&meta.category.trim().to_ascii_lowercase()).ok();
        }
        self.remember_unchecked_with_meta(draft, &profile, meta)
    }

    /// [`Self::remember_profile`] without the collection gate: what the
    /// migration's tests seed to stand for an older build's files.
    #[cfg(test)]
    pub(super) fn remember_unchecked(
        &self,
        draft: &NodeDraft,
        profile: &Profile,
    ) -> Result<NodeId, AmrError> {
        self.remember_unchecked_with_meta(draft, profile, &ContextMeta::default())
    }

    pub(super) fn remember_unchecked_with_meta(
        &self,
        draft: &NodeDraft,
        profile: &Profile,
        meta: &ContextMeta,
    ) -> Result<NodeId, AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        if !self.writes {
            return Err(AmrError::WritesOff);
        }
        let id = NodeId::parse(&draft.id)?;
        check_confidence(draft.confidence)?;
        frontmatter_safe("created", &draft.created)?;
        frontmatter_safe("updated", &draft.updated)?;
        frontmatter_safe("source", &draft.source)?;
        frontmatter_safe("consent_ref", &draft.consent_ref)?;
        for value in [
            &profile.context,
            &profile.observed,
            &profile.last_seen,
            &profile.expires,
        ] {
            frontmatter_safe("profile", value)?;
        }
        for alias in &profile.aliases {
            frontmatter_safe("alias", alias)?;
        }
        if draft.source.trim().is_empty() {
            return Err(AmrError::BadFrontmatter("empty source".into()));
        }
        for tag in &draft.tags {
            frontmatter_safe("tag", tag)?;
        }
        let source = redact_secrets(&draft.source);
        let tags: Vec<String> = draft.tags.iter().map(|tag| redact_secrets(tag)).collect();
        let body = redact_secrets(&draft.body);
        frontmatter_safe("source", &source)?;
        for tag in &tags {
            frontmatter_safe("tag", tag)?;
        }
        let category = if !meta.category.trim().is_empty() {
            redact_secrets(meta.category.trim())
        } else {
            String::new()
        };
        let node = Node {
            id: id.as_str().to_string(),
            node_type: draft.node_type,
            created: draft.created.clone(),
            updated: draft.updated.clone(),
            source,
            confidence: draft.confidence,
            tags,
            body,
            consent_ref: redact_secrets(&draft.consent_ref),
            sensitivity: draft.sensitivity,
            profile: Profile {
                context: redact_secrets(&profile.context),
                ..profile.clone()
            },
            why_saved: redact_secrets(meta.why_saved.trim()),
            learned: redact_secrets(meta.learned.trim()),
            continue_learning: redact_secrets(meta.continue_learning.trim()),
            category,
        };
        let plain_path = self.node_path(&id)?;
        let sealed_path = plain_path.with_extension(SEALED_EXT);
        if plain_path.exists() || sealed_path.exists() {
            return Err(AmrError::DuplicateId(id.as_str().to_string()));
        }
        // Seal before any file is created: a locked keyring writes nothing.
        let (path, bytes) = if draft.sensitivity.sealed() {
            let sealer = self
                .sealer
                .as_ref()
                .ok_or_else(|| AmrError::Paused("private memory has no key store".into()))?;
            let sealed = sealer
                .seal(&node_aad(id.as_str()), &node.to_markdown())
                .map_err(AmrError::Paused)?;
            (sealed_path, format!("{sealed}\n"))
        } else {
            (plain_path, node.to_markdown())
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_err)?;
        }
        // Temp + exclusive publish: create_new+write_all left an empty file visible
        // mid-write (Windows CI read trails before the body landed).
        let tmp = path.with_file_name(format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("node.md"),
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            if draft.sensitivity.sealed() {
                opts.mode(0o600);
            }
        }
        let mut file = opts.open(&tmp).map_err(io_err)?;
        file.write_all(bytes.as_bytes()).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            io_err(err)
        })?;
        file.sync_all().map_err(|err| {
            let _ = fs::remove_file(&tmp);
            io_err(err)
        })?;
        drop(file);
        publish_new_node(&tmp, &path).inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })?;
        if !draft.sensitivity.sealed() && self.index_path().is_file() && !is_proposed(&node) {
            AmrIndex::open(&self.index_path())?.add(&node)?;
        }
        Ok(id)
    }

    /// Rewrite a plain node that is already on disk. Used when a proposed
    /// line is approved and only its tags change.
    pub(super) fn resave(&self, node: &Node) -> Result<(), AmrError> {
        let id = NodeId::parse(&node.id)?;
        if node.sensitivity.sealed() || self.is_sealed(&id) {
            return Err(AmrError::Paused(
                "a sealed note is not rewritten in place".into(),
            ));
        }
        self.rewrite(node)
    }

    /// Replace a node that is already on disk, plain or sealed, in its own
    /// tier. A sealed node is sealed again in memory: no plaintext reaches
    /// disk. A locked sealer writes nothing.
    pub(super) fn rewrite(&self, node: &Node) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        if !self.writes {
            return Err(AmrError::WritesOff);
        }
        let id = NodeId::parse(&node.id)?;
        let plain = self.node_path(&id)?;
        let sealed = plain.with_extension(SEALED_EXT);
        let (path, bytes) = if sealed.is_file() {
            let sealer = self
                .sealer
                .as_ref()
                .ok_or_else(|| AmrError::Paused("private memory has no key store".into()))?;
            let text = sealer
                .seal(&node_aad(id.as_str()), &node.to_markdown())
                .map_err(AmrError::Paused)?;
            (sealed, format!("{text}\n"))
        } else if plain.is_file() {
            (plain, node.to_markdown())
        } else {
            return Err(AmrError::MissingNode(id.as_str().to_string()));
        };
        let tmp = path.with_extension(format!(
            "{}.tmp",
            path.extension().and_then(|e| e.to_str()).unwrap_or("md")
        ));
        fs::write(&tmp, bytes).map_err(io_err)?;
        #[cfg(unix)]
        if path.extension().and_then(|e| e.to_str()) == Some(SEALED_EXT) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        replace_file(&tmp, &path)?;
        if !node.sensitivity.sealed()
            && self.index_path().is_file()
            && !is_proposed(node)
            && !path.with_extension(TOMBSTONE_EXT).is_file()
        {
            AmrIndex::open(&self.index_path())?.add(node)?;
        }
        Ok(())
    }

    /// The live node `id`, opened in memory when sealed. `None` when it is
    /// missing, forgotten, or locked.
    pub fn live_node(&self, id: &str) -> Option<Node> {
        let id = NodeId::parse(id).ok()?;
        let path = self.node_path(&id).ok()?;
        if path.with_extension(TOMBSTONE_EXT).is_file() {
            return None;
        }
        let text = if path.with_extension(SEALED_EXT).is_file() {
            let raw = fs::read_to_string(path.with_extension(SEALED_EXT)).ok()?;
            self.sealer
                .as_ref()?
                .open(&node_aad(id.as_str()), raw.trim())
                .ok()?
        } else {
            fs::read_to_string(&path).ok()?
        };
        let mut node = Node::from_markdown(&text).ok()?;
        if path.with_extension(SEALED_EXT).is_file() && !node.sensitivity.sealed() {
            node.sensitivity = Sensitivity::Personal;
        }
        Some(node)
    }

    /// The same fact seen again: `evidence` goes up by one and `last_seen`
    /// moves to `now_ms`. Returns the new count. A forgotten node is left
    /// alone ([`AmrError::MissingNode`]).
    pub fn touch(&self, id: &str, now_ms: u64) -> Result<u32, AmrError> {
        let mut node = self
            .live_node(id)
            .ok_or_else(|| AmrError::MissingNode(id.to_string()))?;
        node.add_evidence(1);
        node.profile.last_seen = crate::oauth::unix_ms_to_rfc3339(now_ms);
        self.rewrite(&node)?;
        Ok(node.profile.evidence)
    }

    /// Merge updated structured contextual metadata into an existing live node
    /// and bump its evidence count.
    pub(super) fn touch_context(
        &self,
        id: &str,
        meta: &ContextMeta,
        now_ms: u64,
    ) -> Result<u32, AmrError> {
        let mut node = self
            .live_node(id)
            .ok_or_else(|| AmrError::MissingNode(id.to_string()))?;
        node.add_evidence(1);
        let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
        node.profile.last_seen = stamp.clone();
        node.updated = stamp;
        if !meta.why_saved.trim().is_empty() {
            node.why_saved = redact_secrets(meta.why_saved.trim());
        }
        if !meta.learned.trim().is_empty() {
            node.learned = redact_secrets(meta.learned.trim());
        }
        if !meta.continue_learning.trim().is_empty() {
            node.continue_learning = redact_secrets(meta.continue_learning.trim());
        }
        if !meta.category.trim().is_empty() {
            node.category = redact_secrets(meta.category.trim());
            if node.profile.category.is_none() {
                node.profile.category =
                    super::schema::Category::parse(&node.category.to_ascii_lowercase()).ok();
            }
        }
        self.rewrite(&node)?;
        Ok(node.profile.evidence)
    }

    /// A recalled fact the reply used: `last_seen` moves to `now_ms`, and
    /// nothing else changes (being used is not new evidence that it is true).
    pub fn mark_seen(&self, id: &str, now_ms: u64) -> Result<(), AmrError> {
        let mut node = self
            .live_node(id)
            .ok_or_else(|| AmrError::MissingNode(id.to_string()))?;
        node.profile.last_seen = crate::oauth::unix_ms_to_rfc3339(now_ms);
        self.rewrite(&node)
    }

    /// Append one edge. Both node files must already exist.
    pub fn link(&self, from: &str, to: &str, rel: EdgeRel) -> Result<(), AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        if !self.writes {
            return Err(AmrError::WritesOff);
        }
        let from_id = NodeId::parse(from)?;
        let to_id = NodeId::parse(to)?;
        if !self.node_exists(&from_id)? {
            return Err(AmrError::MissingNode(from_id.as_str().to_string()));
        }
        if !self.node_exists(&to_id)? {
            return Err(AmrError::MissingNode(to_id.as_str().to_string()));
        }
        let edge = Edge {
            from: from_id.as_str().to_string(),
            to: to_id.as_str().to_string(),
            rel,
        };
        let line =
            serde_json::to_string(&edge).map_err(|err| AmrError::BadEdge(err.to_string()))?;
        let dir = self.root.join("edges");
        fs::create_dir_all(&dir).map_err(io_err)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("edges.jsonl"))
            .map_err(io_err)?;
        writeln!(file, "{line}").map_err(io_err)?;
        Ok(())
    }

    /// Every edge line, in file order. A missing log is empty.
    pub fn edges(&self) -> Result<Vec<Edge>, AmrError> {
        let path = self.root.join("edges").join("edges.jsonl");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io_err(err)),
        };
        let mut out = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let edge =
                serde_json::from_str(line).map_err(|err| AmrError::BadEdge(err.to_string()))?;
            out.push(edge);
        }
        Ok(out)
    }

    /// Live nodes whose `source` is exactly `source`, sorted by id. Sealed
    /// nodes that can't be opened are left out.
    pub fn nodes_from(&self, source: &str) -> Vec<Node> {
        let mut nodes: Vec<Node> = self
            .load_live()
            .nodes
            .into_iter()
            .filter(|n| n.source == source)
            .collect();
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        nodes
    }

    /// True when `nodes/<id>.md` or `nodes/<id>.sealed` is there.
    pub fn has_node(&self, id: &str) -> bool {
        NodeId::parse(id)
            .and_then(|id| self.node_exists(&id))
            .unwrap_or(false)
    }

    /// [`Self::link`] unless the same edge is already in the log. True when
    /// a line was written.
    pub fn link_once(&self, from: &str, to: &str, rel: EdgeRel) -> Result<bool, AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        if self
            .edges()?
            .iter()
            .any(|e| e.from == from && e.to == to && e.rel == rel)
        {
            return Ok(false);
        }
        self.link(from, to, rel).map(|()| true)
    }

    /// True while `id` has a node file (`.md` or `.sealed`), tombstoned or
    /// not: Wipe's purge is what deletes one. An id that won't parse counts
    /// as there.
    pub(super) fn has_node_file(&self, id: &str) -> bool {
        NodeId::parse(id)
            .and_then(|id| self.node_exists(&id))
            .unwrap_or(true)
    }

    fn node_exists(&self, id: &NodeId) -> Result<bool, AmrError> {
        let path = self.node_path(id)?;
        Ok(path.is_file() || path.with_extension(SEALED_EXT).is_file())
    }

    fn node_path(&self, id: &NodeId) -> Result<PathBuf, AmrError> {
        let nodes = self.root.join("nodes");
        let name = format!("{}.md", id.as_str());
        let path = nodes.join(&name);
        if path.file_name().and_then(|s| s.to_str()) != Some(name.as_str()) {
            return Err(AmrError::BadId(id.as_str().to_string()));
        }
        match path.parent() {
            Some(parent) if parent == nodes => Ok(path),
            _ => Err(AmrError::BadId(id.as_str().to_string())),
        }
    }
}

/// How long a node file must sit untouched before a parse failure counts as damage.
/// `remember` publishes via temp+rename/hard_link, so a visible node is complete; settle
/// still guards against a torn write from an older cabin or a crash mid-index.
const NODE_SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

fn is_proposed(node: &Node) -> bool {
    node.tags.iter().any(|tag| tag == "proposed")
}

/// Replace `path` with `tmp`. std's rename replaces an existing file on
/// Windows too, so there is never a moment with no file at `path`.
fn replace_file(tmp: &Path, path: &Path) -> Result<(), AmrError> {
    fs::rename(tmp, path).map_err(io_err)
}

/// Publish `tmp` as `path` only when `path` does not already exist.
fn publish_new_node(tmp: &Path, path: &Path) -> Result<(), AmrError> {
    #[cfg(unix)]
    {
        // hard_link fails if `path` exists; rename would replace and hide a race.
        match fs::hard_link(tmp, path) {
            Ok(()) => {
                let _ = fs::remove_file(tmp);
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(AmrError::DuplicateId(
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("node")
                        .to_string(),
                ))
            }
            Err(err) => Err(io_err(err)),
        }
    }
    #[cfg(windows)]
    {
        // Windows rename refuses to replace an existing destination.
        match fs::rename(tmp, path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(AmrError::DuplicateId(
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("node")
                        .to_string(),
                ))
            }
            Err(err) => Err(io_err(err)),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (tmp, path);
        Err(AmrError::Io("amr remember needs unix or windows".into()))
    }
}

/// Move a settled node file that will not parse aside (`<id>.md.corrupt-<ms>`) so it
/// stops failing every recall, and note it for the Home card. The copy is kept.
fn quarantine_node(path: &Path) {
    let settled = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= NODE_SETTLE);
    if settled {
        let _ = crate::recovered::quarantine(path, crate::recovered::LEFT_OUT);
    }
}

/// Now, in Unix milliseconds, for staleness outside a ranked recall.
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn io_err(err: std::io::Error) -> AmrError {
    AmrError::Io(err.to_string())
}

fn frontmatter_safe(label: &str, value: &str) -> Result<(), AmrError> {
    if value.contains(['\n', '\r']) {
        return Err(AmrError::BadFrontmatter(label.into()));
    }
    Ok(())
}

/// The categories `words` name: by the built-in table, or by a fact's own
/// aliases (a nickname or a rollup title) when that fact has a category
/// other than `about`.
fn named_categories(words: &[String], nodes: &[Node]) -> Vec<super::schema::Category> {
    let mut named = super::lexicon::categories_named(words);
    for node in nodes.iter().filter(|n| n.node_type.is_user_model()) {
        let category = node.category();
        if category != super::schema::Category::About
            && !named.contains(&category)
            && node
                .profile
                .aliases
                .iter()
                .any(|a| super::lexicon::named_in(words, a))
        {
            named.push(category);
        }
    }
    named
}

/// Body lines first, then tags. The id is the line only when neither matched,
/// so a body hit is not repeated as `amr:<id>: <id>`.
/// [`match_lines`] for several words at once: each matching line with the
/// number of distinct `words` it holds.
/// The node's first non-empty body line, trimmed.
fn first_line(node: &Node) -> Option<String> {
    node.body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn score_lines(node: &Node, words: &[String]) -> Vec<(usize, String)> {
    let count = |text: &str| {
        let lower = text.to_ascii_lowercase();
        words.iter().filter(|w| lower.contains(w.as_str())).count()
    };
    let mut out: Vec<(usize, String)> = Vec::new();
    for line in node.body.lines() {
        let trimmed = line.trim();
        let n = count(trimmed);
        if n > 0 {
            out.push((n, trimmed.to_string()));
        }
    }
    for tag in &node.tags {
        let n = count(tag);
        if n > 0 && !out.iter().any(|(_, line)| line == tag) {
            out.push((n, tag.clone()));
        }
    }
    if out.is_empty() {
        let n = count(&node.id);
        if n > 0 {
            out.push((n, node.id.clone()));
        }
    }
    out
}

fn match_lines(node: &Node, query: &str) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    let mut seq = 0usize;
    for line in node.body.lines() {
        let trimmed = line.trim();
        if trimmed.to_ascii_lowercase().contains(query) {
            out.push((node.id.clone(), seq, trimmed.to_string()));
            seq += 1;
        }
    }
    for tag in &node.tags {
        if tag.to_ascii_lowercase().contains(query) && !out.iter().any(|(_, _, line)| line == tag) {
            out.push((node.id.clone(), seq, tag.clone()));
            seq += 1;
        }
    }
    if out.is_empty() && node.id.to_ascii_lowercase().contains(query) {
        out.push((node.id.clone(), 0, node.id.clone()));
    }
    out
}
