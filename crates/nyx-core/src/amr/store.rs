//! Filesystem store. `at` does not create directories. `recall` never does either.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use nyx_proto::hub_sync::{
    AmrDelta, AmrMergeSummary, AmrSyncEdge, AmrSyncNode, AmrSyncTombstone, AMR_DELTA_CHUNK_ID,
    AMR_DELTA_VERSION,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::index::{AmrIndex, INDEX_FILE};
use super::schema::{
    check_confidence, Edge, EdgeRel, Node, NodeDraft, NodeHit, NodeId, Profile, Sensitivity,
};
use super::{AmrError, Sealer};
use crate::fleet_sync_crypto::{SyncChunkAad, SyncEnvelope, SyncRootKey};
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

/// How long pre-merge AMR snapshots stay in `sync-backups/`.
pub const SYNC_BACKUP_KEEP_DAYS: u64 = 7;
const SYNC_DAY_MS: u64 = 24 * 60 * 60 * 1000;
const SYNC_BACKUPS_DIR: &str = "sync-backups";
const SYNC_BACKUP_PREFIX: &str = "sync-";
const SYNC_META_FILE: &str = "sync-meta.json";

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static ROOT_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn normalize_root_key(path: &Path) -> PathBuf {
    let resolved = if path.exists() {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        let mut tail = Vec::new();
        let mut cur = path;
        let base = loop {
            if cur.exists() {
                break fs::canonicalize(cur).unwrap_or_else(|_| cur.to_path_buf());
            }
            if let Some(name) = cur.file_name() {
                tail.push(name.to_os_string());
            } else {
                break path.to_path_buf();
            }
            match cur.parent() {
                Some(p) if !p.as_os_str().is_empty() => cur = p,
                _ => break path.to_path_buf(),
            }
        };
        let mut out = base;
        for seg in tail.into_iter().rev() {
            out.push(seg);
        }
        out
    };
    let mut clean = PathBuf::new();
    for comp in resolved.components() {
        match comp {
            Component::CurDir => {}
            _ => clean.push(comp.as_os_str()),
        }
    }
    #[cfg(windows)]
    {
        PathBuf::from(clean.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    clean
}

fn root_mutex(root: &Path) -> Arc<Mutex<()>> {
    let key = normalize_root_key(root);
    let mut map = ROOT_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

impl AmrStore {
    fn with_root_lock<R>(&self, f: impl FnOnce() -> R) -> R {
        let m = root_mutex(&self.root);
        let _guard = m.lock().unwrap_or_else(|e| e.into_inner());
        f()
    }
}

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
pub(crate) struct Loaded {
    pub(crate) nodes: Vec<Node>,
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

    /// Seal `plain` with the store's sealer when configured (returns `(ciphertext, true)`),
    /// otherwise returns `(plain, false)` for test stores without a sealer.
    pub fn seal_optional(&self, aad: &str, plain: &str) -> Result<(String, bool), AmrError> {
        match &self.sealer {
            Some(sealer) => Ok((sealer.seal(aad, plain).map_err(AmrError::Paused)?, true)),
            None => Ok((plain.to_string(), false)),
        }
    }

    /// Open a value produced by [`Self::seal_optional`].
    pub fn open_optional(&self, aad: &str, stored: &str, sealed: bool) -> Result<String, AmrError> {
        if !sealed {
            return Ok(stored.to_string());
        }
        let Some(sealer) = &self.sealer else {
            return Err(AmrError::Paused("private memory sealer unavailable".into()));
        };
        sealer.open(aad, stored).map_err(AmrError::Paused)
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

    /// True while a locked sealed node is waiting to export after unlock.
    pub fn has_sealed_deferred(&self) -> bool {
        !read_sealed_deferred(&self.root).is_empty()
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
        let _ = crate::amr::edge_orset::tombstone_incident(&self.root, id.as_str());
        self.unindex(id.as_str())?;
        crate::sync_signal::local_write();
        Ok(())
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
            self.unindex(id.as_str())?;
            crate::sync_signal::local_write();
            return Ok(());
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
        crate::sync_signal::local_write();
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
        self.unindex(id.as_str())?;
        crate::sync_signal::local_write();
        Ok(())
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
            Ok(()) => {
                crate::sync_signal::local_write();
                Ok(())
            }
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
    pub(crate) fn load_live(&self) -> Loaded {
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
    /// never goes in it. Refuses scratch. Routes confirmed runtime corruption
    /// (`SQLITE_CORRUPT` / `SQLITE_NOTADB`) through quarantine + rebuild.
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
        let db_path = self.index_path();
        let build_once = || -> rusqlite::Result<AmrIndex> {
            let index = AmrIndex::open_checked(&db_path)?;
            index.replace_all_checked(&plain)?;
            Ok(index)
        };
        match build_once() {
            Ok(index) => Ok(index),
            Err(err) if crate::sqlite_wal::is_corruption_error(&err) => {
                let config_dir = self.root.parent().unwrap_or(&self.root);
                let summary = format!("runtime index error: {err}");
                let rebuilt = std::cell::RefCell::new(None);
                crate::sqlite_wal::recover_corrupt_sqlite_runtime(
                    config_dir,
                    &db_path,
                    "amr/index.sqlite",
                    crate::now_ms(),
                    &summary,
                    || {
                        let idx = build_once().map_err(|e| e.to_string())?;
                        *rebuilt.borrow_mut() = Some(idx);
                        Ok(())
                    },
                )
                .map_err(AmrError::Io)?;
                rebuilt
                    .into_inner()
                    .ok_or_else(|| AmrError::Io("index rebuild produced no handle".into()))
            }
            Err(err) => Err(AmrError::Io(format!("index: {err}"))),
        }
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
        self.with_root_lock(|| self.remember_unchecked_with_meta_locked(draft, profile, meta))
    }

    fn remember_unchecked_with_meta_locked(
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
        let tmp = write_unique_temp(&path, bytes.as_bytes(), draft.sensitivity.sealed())?;
        publish_new_node(&tmp, &path).inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })?;
        if !draft.sensitivity.sealed() && self.index_path().is_file() && !is_proposed(&node) {
            AmrIndex::open(&self.index_path())?.add(&node)?;
        }
        crate::sync_signal::local_write();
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
        self.with_root_lock(|| self.rewrite_locked(node))
    }

    fn rewrite_locked(&self, node: &Node) -> Result<(), AmrError> {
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
        let is_sealed = path.extension().and_then(|e| e.to_str()) == Some(SEALED_EXT);
        write_atomic_file(&path, bytes.as_bytes(), is_sealed)?;
        if !node.sensitivity.sealed()
            && self.index_path().is_file()
            && !is_proposed(node)
            && !path.with_extension(TOMBSTONE_EXT).is_file()
            && !path.with_extension(PAUSED_EXT).is_file()
        {
            AmrIndex::open(&self.index_path())?.add(node)?;
        }
        crate::sync_signal::local_write();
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

    /// Incorporate new evidence only into an eligible inferred card. A
    /// repeated inference cannot reopen a correction or write the metadata
    /// of a private observation into a less restricted existing card. Says
    /// whether the card took it in.
    pub(super) fn touch_context(
        &self,
        id: &str,
        meta: &ContextMeta,
        sensitivity: Sensitivity,
        now_ms: u64,
    ) -> Result<bool, AmrError> {
        self.with_root_lock(|| {
            let mut node = self
                .live_node(id)
                .ok_or_else(|| AmrError::MissingNode(id.to_string()))?;
            if node.source == "user"
                || node
                    .tags
                    .iter()
                    .any(|t| matches!(t.as_str(), "edited" | "pinned"))
                || self.is_paused(id)
                || self.superseded_ids().contains(id)
                || sensitivity_rank(sensitivity) > sensitivity_rank(node.sensitivity)
            {
                return Ok(false);
            }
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
            self.rewrite_locked(&node)?;
            Ok(true)
        })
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
        let tag = format!("{}:{}", crate::now_ms(), &sha256_hex(line.as_bytes())[..12]);
        let _ = crate::amr::edge_orset::add_local(
            &self.root,
            edge.from.as_str(),
            edge.rel.as_str(),
            edge.to.as_str(),
            &tag,
        );
        crate::sync_signal::local_write();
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

    /// Directory holding rolling pre-merge snapshots (`sync-<ms>`).
    pub fn sync_backups_dir(&self) -> PathBuf {
        self.root.join(SYNC_BACKUPS_DIR)
    }

    /// Current local incremental sync cursor (`0` when no sync metadata exists yet).
    pub fn sync_cursor(&self) -> u64 {
        read_or_recover_sync_meta(&self.root, crate::now_ms())
            .map(|(m, _, _)| m.cursor)
            .unwrap_or(0)
    }

    /// Persistent random UUID `logId` for this AMR sync log.
    /// Creates and persists one on first read/migration if missing.
    pub fn sync_log_id(&self) -> Result<String, AmrError> {
        self.sync_cursor_and_log_id().map(|(_, id)| id)
    }

    /// Current `(cursor, logId)` for this AMR sync log, migrating or recovering
    /// `sync-meta.json` under the root lock if needed.
    pub fn sync_cursor_and_log_id(&self) -> Result<(u64, String), AmrError> {
        self.with_root_lock(|| {
            let (meta, migrated, recovered) =
                read_or_recover_sync_meta(&self.root, crate::now_ms())?;
            if (migrated || recovered) && !self.scratch {
                write_sync_meta(&self.root, &meta)?;
            }
            Ok((meta.cursor, meta.log_id))
        })
    }

    /// Rotate this AMR sync log's `logId` to a fresh UUID v4 (e.g. after a
    /// local backup restore), forcing peers to take an explicit snapshot reset.
    pub fn rotate_sync_log_id(&self) -> Result<String, AmrError> {
        self.with_root_lock(|| {
            let (mut meta, _, _) = read_or_recover_sync_meta(&self.root, crate::now_ms())?;
            meta.log_id = crate::sync_recovery::new_uuid_v4();
            if !self.scratch {
                write_sync_meta(&self.root, &meta)?;
            }
            Ok(meta.log_id)
        })
    }

    /// Sorted pre-merge backup folder names in `sync-backups/`.
    pub fn list_sync_backups(&self) -> Vec<String> {
        let Ok(read) = fs::read_dir(self.sync_backups_dir()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = read
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| sync_backup_ms(name).is_some())
            .collect();
        names.sort();
        names
    }

    /// Remove `sync-backups/sync-<ms>` snapshots older than [`SYNC_BACKUP_KEEP_DAYS`] days.
    pub fn prune_sync_backups(&self, now_ms: u64) -> Result<(), AmrError> {
        let dir = self.sync_backups_dir();
        let Ok(read) = fs::read_dir(&dir) else {
            return Ok(());
        };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(at_ms) = sync_backup_ms(&name) else {
                continue;
            };
            if now_ms.saturating_sub(at_ms) > SYNC_BACKUP_KEEP_DAYS * SYNC_DAY_MS {
                fs::remove_dir_all(entry.path()).map_err(io_err)?;
            }
        }
        Ok(())
    }

    fn sync_config_dir(&self) -> &Path {
        if self.root.file_name().and_then(|n| n.to_str()) == Some("amr") {
            self.root.parent().unwrap_or(&self.root)
        } else {
            &self.root
        }
    }

    /// Restore AMR `nodes/` and `edges/edges.jsonl` from a `sync-backups/<backup_name>`
    /// snapshot and rebuild `index.sqlite`. Returns `false` if the snapshot is missing.
    pub fn restore_sync_backup(&self, backup_name: &str) -> Result<bool, AmrError> {
        self.with_root_lock(|| self.restore_sync_backup_locked(backup_name))
    }

    fn restore_sync_backup_locked(&self, backup_name: &str) -> Result<bool, AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        if !backup_name.starts_with(SYNC_BACKUP_PREFIX)
            || backup_name.contains(['/', '\\', '\0'])
            || backup_name.contains("..")
            || sync_backup_ms(backup_name).is_none()
        {
            return Err(AmrError::BadId(backup_name.to_string()));
        }
        let backup_dir = self.sync_backups_dir().join(backup_name);
        if !backup_dir.is_dir() {
            return Ok(false);
        }
        let nodes_dst = self.root.join("nodes");
        fs::create_dir_all(&nodes_dst).map_err(io_err)?;
        let backup_nodes = backup_dir.join("nodes");
        let mut keep_names = BTreeSet::new();
        if let Ok(read) = fs::read_dir(&backup_nodes) {
            for entry in read.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_file()) {
                    keep_names.insert(entry.file_name());
                }
            }
        }
        if let Ok(read) = fs::read_dir(&nodes_dst) {
            for entry in read.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_file())
                    && !keep_names.contains(&entry.file_name())
                {
                    fs::remove_file(entry.path()).map_err(io_err)?;
                }
            }
        }
        if backup_nodes.is_dir() {
            super::migrate::copy_dir(&backup_nodes, &nodes_dst)?;
        }
        let edges_dir = self.root.join("edges");
        fs::create_dir_all(&edges_dir).map_err(io_err)?;
        let backup_edges = backup_dir.join("edges").join("edges.jsonl");
        let dst_edges = edges_dir.join("edges.jsonl");
        if backup_edges.is_file() {
            fs::copy(&backup_edges, &dst_edges).map_err(io_err)?;
        } else if dst_edges.is_file() {
            fs::remove_file(&dst_edges).map_err(io_err)?;
        }
        self.rebuild_sync_index()?;
        self.refresh_sync_meta_locked(wall_ms(), &BTreeMap::new(), &[])?;
        let keep: BTreeSet<String> = self
            .plain_recallable()
            .into_iter()
            .map(|node| node.id)
            .collect();
        self.drop_wiki_pages(&|named| !keep.contains(named))?;
        Ok(true)
    }

    /// Export every AMR node/tombstone/pause/edge changed after `since_cursor`.
    /// Sealed nodes are decrypted in memory when `sealer` is present (and omitted
    /// when locked), with secrets redacted and zero keyring credentials included.
    pub fn export_delta_since(
        &self,
        since_cursor: u64,
        source_device_id: &str,
    ) -> Result<AmrDelta, AmrError> {
        self.export_delta_since_at(since_cursor, source_device_id, wall_ms())
    }

    /// Deterministic-clock variant of [`Self::export_delta_since`].
    pub fn export_delta_since_at(
        &self,
        since_cursor: u64,
        source_device_id: &str,
        now_ms: u64,
    ) -> Result<AmrDelta, AmrError> {
        self.with_root_lock(|| {
            let meta = self.refresh_sync_meta_locked(now_ms, &BTreeMap::new(), &[])?;
            self.export_delta_since_at_with_meta(since_cursor, source_device_id, meta)
        })
    }

    /// One page of [`Self::export_delta_since_at`]: nodes and edges with a rev
    /// above `since_cursor`, in rev order, until their JSON size reaches
    /// `max_bytes` (at least one item is always included). Returns the page and
    /// whether later revs remain; the page's `next_cursor` is the last rev it
    /// carries, or the store cursor when nothing remains.
    pub fn export_delta_page_at(
        &self,
        since_cursor: u64,
        source_device_id: &str,
        now_ms: u64,
        max_bytes: usize,
    ) -> Result<(AmrDelta, bool), AmrError> {
        self.export_delta_page_for(since_cursor, source_device_id, now_ms, max_bytes, None)
    }

    /// Page export that skips AMR nodes this device received from `for_peer`.
    pub fn export_delta_page_for(
        &self,
        since_cursor: u64,
        source_device_id: &str,
        now_ms: u64,
        max_bytes: usize,
        for_peer: Option<&str>,
    ) -> Result<(AmrDelta, bool), AmrError> {
        self.with_root_lock(|| {
            let meta = self.refresh_sync_meta_locked(now_ms, &BTreeMap::new(), &[])?;
            self.export_delta_page_with_meta(
                since_cursor,
                source_device_id,
                meta,
                max_bytes,
                for_peer,
            )
        })
    }

    fn export_delta_since_at_with_meta(
        &self,
        since_cursor: u64,
        source_device_id: &str,
        meta: SyncMeta,
    ) -> Result<AmrDelta, AmrError> {
        self.export_delta_page_with_meta(since_cursor, source_device_id, meta, usize::MAX, None)
            .map(|(delta, _)| delta)
    }

    fn export_delta_page_with_meta(
        &self,
        since_cursor: u64,
        source_device_id: &str,
        meta: SyncMeta,
        max_bytes: usize,
        for_peer: Option<&str>,
    ) -> Result<(AmrDelta, bool), AmrError> {
        enum Change<'a> {
            Node(&'a str, &'a SyncNodeMeta),
            Edge(&'a str),
        }
        let mut changes: Vec<(u64, Change<'_>)> = meta
            .nodes
            .iter()
            .filter(|(_, m)| m.rev > since_cursor)
            .map(|(id, m)| (m.rev, Change::Node(id, m)))
            .chain(
                meta.edges
                    .iter()
                    .filter(|(_, rev)| **rev > since_cursor)
                    .map(|(key, rev)| (*rev, Change::Edge(key))),
            )
            .collect();
        changes.sort_by_key(|(rev, _)| *rev);

        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        let mut used = 0usize;
        let mut last_rev = since_cursor;
        let mut more = false;
        let mut sealed_floor: Option<u64> = None;
        for (rev, change) in changes {
            let taken = !nodes.is_empty() || !edges.is_empty();
            match change {
                Change::Node(id_str, node_meta) => {
                    let Ok(id) = NodeId::parse(id_str) else {
                        last_rev = rev;
                        continue;
                    };
                    let local = self.read_local_sync_state(&id);
                    if local.sealed_locked {
                        // Keep the public cursor behind this sealed node so it
                        // is re-exported after unlock. Later public nodes still
                        // travel on this page.
                        mark_sealed_deferred(&self.root, id_str);
                        sealed_floor = Some(sealed_floor.map_or(rev, |f| f.min(rev)));
                        continue;
                    }
                    if for_peer.is_some_and(|p| node_meta.held_by.contains(p)) {
                        last_rev = rev;
                        continue;
                    }
                    let markdown = local
                        .node
                        .as_ref()
                        .map(|n| redact_node(n.clone()).to_markdown())
                        .unwrap_or_default();
                    let sealed = local.has_sealed
                        || local.node.as_ref().is_some_and(|n| n.sensitivity.sealed());
                    let node = AmrSyncNode {
                        id: id_str.to_string(),
                        markdown,
                        sealed,
                        updated_ms: node_meta.updated_ms,
                        paused: local.paused,
                        paused_at_ms: node_meta.paused_at_ms,
                        tombstone: local.tombstone,
                        rev: node_meta.rev,
                        hlc: Some(nyx_proto::hub_sync::SyncHlc::from_ms(node_meta.updated_ms)),
                        vv: node_meta.vv.clone(),
                        resolution_for: node_meta.resolution_for.clone(),
                    };
                    let len = json_len(&node);
                    if taken && used.saturating_add(len) > max_bytes {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    nodes.push(node);
                }
                Change::Edge(key) => {
                    if let Some(edge) = decode_edge_key(key) {
                        let len = json_len(&edge);
                        if taken && used.saturating_add(len) > max_bytes {
                            more = true;
                            break;
                        }
                        used = used.saturating_add(len);
                        edges.push(edge);
                    }
                }
            }
            last_rev = rev;
        }
        if let Some(floor) = sealed_floor {
            let cap = floor.saturating_sub(1).max(since_cursor);
            last_rev = last_rev.min(cap);
            if last_rev == since_cursor {
                more = false;
            }
        }
        nodes.sort_by(|a, b| a.rev.cmp(&b.rev).then_with(|| a.id.cmp(&b.id)));
        edges.sort_by(|a, b| {
            a.from
                .cmp(&b.from)
                .then_with(|| a.rel.cmp(&b.rel))
                .then_with(|| a.to.cmp(&b.to))
        });

        if let Ok(local_edges) = self.edges() {
            let triples: Vec<(String, String, String)> = local_edges
                .iter()
                .map(|e| (e.from.clone(), e.rel.as_str().to_string(), e.to.clone()))
                .collect();
            let _ = crate::amr::edge_orset::ensure_legacy(&self.root, &triples);
        }
        let (or_edges, edge_tombstones) = crate::amr::edge_orset::export_edges(&self.root);
        let edges = if or_edges.is_empty() {
            edges
        } else {
            or_edges
                .into_iter()
                .filter(|e| {
                    let key = format!("{}|{}|{}", e.from, e.rel, e.to);
                    meta.edges.get(&key).copied().unwrap_or(u64::MAX) > since_cursor
                })
                .collect()
        };
        let edge_tombstones: Vec<_> = edge_tombstones
            .into_iter()
            .filter(|t| {
                let key = format!("tomb|{}|{}|{}|{}", t.from, t.rel, t.to, t.tag);
                meta.edge_tombs.get(&key).copied().unwrap_or(u64::MAX) > since_cursor
            })
            .collect();

        Ok((
            AmrDelta {
                version: AMR_DELTA_VERSION,
                source_device_id: source_device_id.trim().to_string(),
                since_cursor,
                next_cursor: if more || sealed_floor.is_some() {
                    last_rev
                } else {
                    meta.cursor
                },
                amr_log_id: Some(meta.log_id),
                items_log_id: None,
                snapshot: false,
                nodes,
                edges,
                skills: Vec::new(),
                prefs: Vec::new(),
                chats: Vec::new(),
                attachments: Vec::new(),
                edge_tombstones,
                ..AmrDelta::default()
            },
            more,
        ))
    }

    /// Seal an [`AmrDelta`] for E2EE transport using `root_key` at `epoch`.
    pub fn seal_delta(
        &self,
        delta: &AmrDelta,
        root_key: &SyncRootKey,
        epoch: u64,
        hub_id: &str,
        sender_id: &str,
        recipient_id: &str,
    ) -> Result<SyncEnvelope, AmrError> {
        let peer_id = if sender_id == hub_id {
            recipient_id
        } else {
            sender_id
        };
        let epoch_key = root_key
            .derive_epoch_key(epoch, hub_id, peer_id)
            .map_err(|e| AmrError::Paused(e.to_string()))?;
        let bytes =
            Zeroizing::new(serde_json::to_vec(delta).map_err(|e| AmrError::Io(e.to_string()))?);
        let aad = SyncChunkAad {
            hub_id: hub_id.to_string(),
            sender_id: sender_id.to_string(),
            recipient_id: recipient_id.to_string(),
            chunk_id: AMR_DELTA_CHUNK_ID.to_string(),
            seq: delta.next_cursor,
        };
        epoch_key
            .seal_chunk(&aad, &bytes)
            .map_err(|e| AmrError::Paused(e.to_string()))
    }

    /// Open and authenticate an E2EE [`SyncEnvelope`] into an [`AmrDelta`] without applying it.
    pub fn open_sealed_delta(
        &self,
        envelope: &SyncEnvelope,
        root_key: &SyncRootKey,
        min_epoch: u64,
        expected_aad: &SyncChunkAad,
    ) -> Result<AmrDelta, AmrError> {
        let peer_id = if expected_aad.sender_id == expected_aad.hub_id {
            &expected_aad.recipient_id
        } else {
            &expected_aad.sender_id
        };
        let epoch_key = root_key
            .derive_epoch_key(envelope.epoch, &expected_aad.hub_id, peer_id)
            .map_err(|e| AmrError::Paused(e.to_string()))?;
        let plain = epoch_key
            .open_chunk(min_epoch, expected_aad, envelope)
            .map_err(|e| AmrError::Paused(e.to_string()))?;
        serde_json::from_slice(&plain).map_err(|e| AmrError::BadFrontmatter(e.to_string()))
    }

    /// Open an E2EE [`SyncEnvelope`] carrying an [`AmrDelta`] and CRDT-merge it.
    pub fn merge_sealed_delta(
        &self,
        envelope: &SyncEnvelope,
        root_key: &SyncRootKey,
        min_epoch: u64,
        expected_aad: &SyncChunkAad,
        now_ms: u64,
    ) -> Result<AmrMergeSummary, AmrError> {
        let delta = self.open_sealed_delta(envelope, root_key, min_epoch, expected_aad)?;
        self.merge_delta(&delta, now_ms)
    }

    /// Conflict-safe CRDT merge of `delta` into this local [`AmrStore`].
    ///
    /// - Explicit `Forget` tombstones always dominate offline edits and never resurrect.
    /// - Live edits converge deterministically via `(updated_ms, sha256(canonical_markdown))`
    ///   with monotonic `sensitivity`, `observed`, `last_seen`, and `evidence`.
    /// - `.paused` converges via LWW `(paused_at_ms, paused)`.
    /// - `edges/edges.jsonl` merges as a deduplicated set union.
    /// - Sealed records are re-sealed under this device's local `sealer`.
    /// - Rolling pre-merge snapshots land in `sync-backups/` (7-day retention).
    /// - Local `index.sqlite` is rebuilt after any node/tombstone/pause change.
    pub fn merge_delta(&self, delta: &AmrDelta, now_ms: u64) -> Result<AmrMergeSummary, AmrError> {
        self.with_root_lock(|| self.merge_delta_locked(delta, now_ms))
    }

    fn merge_delta_locked(
        &self,
        delta: &AmrDelta,
        now_ms: u64,
    ) -> Result<AmrMergeSummary, AmrError> {
        if self.scratch {
            return Err(AmrError::Scratch);
        }
        if !self.writes {
            return Err(AmrError::WritesOff);
        }
        if delta.version != AMR_DELTA_VERSION {
            return Err(AmrError::BadFrontmatter(format!(
                "unsupported amr delta version {}",
                delta.version
            )));
        }
        self.prune_sync_backups(now_ms)?;
        if delta.is_empty() {
            return Ok(AmrMergeSummary::default());
        }

        let (current_meta, _, _) = read_or_recover_sync_meta(&self.root, now_ms)?;
        let mut plan = MergePlan::default();
        let mut paused_overrides: BTreeMap<String, u64> = BTreeMap::new();
        let mut bump_tombstone_revs: Vec<String> = Vec::new();
        let mut merged_vvs: BTreeMap<
            String,
            (Option<nyx_proto::hub_sync::VersionVector>, Option<String>),
        > = BTreeMap::new();
        let mut seen_node_ids: BTreeMap<String, AmrSyncNode> = BTreeMap::new();

        for remote in &delta.nodes {
            let id = NodeId::parse(&remote.id)?;
            seen_node_ids
                .entry(id.as_str().to_string())
                .and_modify(|existing| *existing = coalesce_remote_node(existing, remote))
                .or_insert_with(|| remote.clone());
        }

        for (id_str, remote) in &seen_node_ids {
            let id = NodeId::parse(id_str)?;
            let local = self.read_local_sync_state(&id);
            let local_paused_at = current_meta.nodes.get(id_str).map_or(0, |m| m.paused_at_ms);

            let remote_node = if remote.markdown.trim().is_empty() {
                None
            } else {
                let parsed = Node::from_markdown(&remote.markdown)?;
                if parsed.id != id.as_str() {
                    return Err(AmrError::BadId(parsed.id));
                }
                let mut clean = redact_node(parsed);
                if remote.sealed && !clean.sensitivity.sealed() {
                    clean.sensitivity = Sensitivity::Personal;
                }
                Some(clean)
            };

            if local.tombstone.is_some() {
                // Tombstone-dominant: offline edits or stale records never resurrect a forgotten node.
                if remote.tombstone.is_none() {
                    bump_tombstone_revs.push(id_str.clone());
                }
                continue;
            }

            if let Some(ts) = &remote.tombstone {
                if local.node.is_none()
                    && let Some(r_node) = &remote_node
                {
                    let sealed_bytes = if r_node.sensitivity.sealed() || remote.sealed {
                        let sealer = self.sealer.as_ref().ok_or_else(|| {
                            AmrError::Paused("private memory has no key store".into())
                        })?;
                        let text = sealer
                            .seal(&node_aad(id.as_str()), &r_node.to_markdown())
                            .map_err(AmrError::Paused)?;
                        Some(format!("{text}\n"))
                    } else {
                        None
                    };
                    plan.nodes.push(PlannedNodeWrite {
                        id: id.clone(),
                        plain: sealed_bytes.is_none().then(|| r_node.to_markdown()),
                        sealed: sealed_bytes,
                        remove_other_tier: false,
                        is_new: true,
                    });
                }
                let raw = normalize_tombstone_raw(ts, now_ms);
                plan.tombstones.push((id, raw));
                continue;
            }

            let Some(r_node) = remote_node else {
                continue;
            };
            if local.sealed_locked {
                return Err(AmrError::Paused("private memory is locked".into()));
            }

            let (merged, is_new, changed) = match &local.node {
                Some(l_node) => {
                    let local_md = l_node.to_markdown();
                    let remote_md = r_node.to_markdown();
                    let local_meta = current_meta.nodes.get(id_str);
                    let local_vv = local_meta.and_then(|m| m.vv.clone());
                    let remote_vv = remote.vv.clone();
                    let mut out_vv = local_vv.clone();
                    if let Some(rvv) = &remote_vv {
                        let slot =
                            out_vv.get_or_insert_with(nyx_proto::hub_sync::VersionVector::default);
                        slot.merge(rvv);
                    }
                    let out_res = remote
                        .resolution_for
                        .clone()
                        .or_else(|| local_meta.and_then(|m| m.resolution_for.clone()));
                    if let Some(res_cid) = &remote.resolution_for {
                        let cfg = self.sync_config_dir();
                        let _ = crate::sync_conflicts::mark_conflict_resolved_remote(
                            cfg,
                            res_cid,
                            remote.hlc.clone(),
                            out_vv.clone(),
                        );
                    }
                    if let (Some(lvv), Some(rvv)) = (&local_vv, &remote_vv) {
                        match lvv.compare(rvv) {
                            nyx_proto::hub_sync::CausalOrder::Before => {
                                merged_vvs.insert(id_str.clone(), (out_vv, out_res));
                                let mut out = r_node;
                                out.created = earlier_timestamp(&l_node.created, &out.created);
                                out.sensitivity =
                                    max_sensitivity(l_node.sensitivity, out.sensitivity);
                                let content_differs = out.to_markdown() != local_md
                                    || out.sensitivity.sealed() != local.has_sealed;
                                (out, false, content_differs)
                            }
                            nyx_proto::hub_sync::CausalOrder::After => {
                                merged_vvs.insert(id_str.clone(), (out_vv, out_res));
                                let mut out = l_node.clone();
                                out.created = earlier_timestamp(&l_node.created, &r_node.created);
                                out.sensitivity =
                                    max_sensitivity(l_node.sensitivity, r_node.sensitivity);
                                let content_differs = out.to_markdown() != local_md
                                    || out.sensitivity.sealed() != local.has_sealed;
                                (out, false, content_differs)
                            }
                            nyx_proto::hub_sync::CausalOrder::Equal => {
                                merged_vvs.insert(id_str.clone(), (out_vv, out_res));
                                if local_md == remote_md && l_node.sensitivity == r_node.sensitivity
                                {
                                    (l_node.clone(), false, false)
                                } else {
                                    let merged =
                                        merge_live_nodes(l_node, &r_node, remote.updated_ms);
                                    let content_differs = merged.to_markdown() != local_md
                                        || merged.sensitivity.sealed() != local.has_sealed;
                                    (merged, false, content_differs)
                                }
                            }
                            nyx_proto::hub_sync::CausalOrder::Concurrent => {
                                let local_hash = crate::sync_conflicts::body_hash(&local_md);
                                let remote_hash = crate::sync_conflicts::body_hash(&remote_md);
                                let l_ms = parse_node_updated_ms(l_node).unwrap_or(0);
                                let r_ms = parse_node_updated_ms(&r_node)
                                    .unwrap_or(0)
                                    .max(remote.updated_ms);
                                let l_digest = sha256_bytes(&local_md);
                                let r_digest = sha256_bytes(&remote_md);
                                let remote_wins = (r_ms, r_digest) > (l_ms, l_digest);
                                let local_hlc = crate::sync_clock::Hlc::from_ms(
                                    local_meta.map_or(l_ms, |m| m.updated_ms),
                                    "local",
                                );
                                let remote_hlc = remote
                                    .hlc
                                    .as_ref()
                                    .map(crate::sync_clock::Hlc::from)
                                    .unwrap_or_else(|| {
                                        crate::sync_clock::Hlc::from_ms(
                                            remote.updated_ms,
                                            &delta.source_device_id,
                                        )
                                    });
                                let winner = merge_live_nodes(l_node, &r_node, remote.updated_ms);
                                if local_hash != remote_hash
                                    && remote.resolution_for.is_none()
                                    && local_meta
                                        .and_then(|m| m.resolution_for.as_deref())
                                        .is_none()
                                {
                                    let cfg = self.sync_config_dir();
                                    let (
                                        loser_body,
                                        loser_hash,
                                        loser_device,
                                        loser_ms,
                                        loser_hlc,
                                        loser_vv,
                                    ) = if remote_wins {
                                        (
                                            local_md.clone(),
                                            local_hash.clone(),
                                            crate::sync_clock::local_vv_node_id(cfg, ""),
                                            local_meta.map_or(l_ms, |m| m.updated_ms),
                                            nyx_proto::hub_sync::SyncHlc::from(&local_hlc),
                                            lvv.clone(),
                                        )
                                    } else {
                                        (
                                            remote_md.clone(),
                                            remote_hash.clone(),
                                            delta.source_device_id.clone(),
                                            remote.updated_ms,
                                            nyx_proto::hub_sync::SyncHlc::from(&remote_hlc),
                                            rvv.clone(),
                                        )
                                    };
                                    let cid = crate::sync_conflicts::stable_conflict_id(
                                        "amr_node",
                                        id_str,
                                        &local_hash,
                                        &remote_hash,
                                    );
                                    let _ = crate::sync_conflicts::record_version_history(
                                        cfg,
                                        "amr_node",
                                        id_str,
                                        &loser_body,
                                        &loser_hash,
                                        &loser_device,
                                        now_ms,
                                    );
                                    let _ = crate::sync_conflicts::record_conflict_copy(
                                        cfg,
                                        nyx_proto::hub_sync::SyncConflictCopy {
                                            conflict_id: cid,
                                            kind: "amr_node".into(),
                                            item_id: id_str.clone(),
                                            title: l_node.body.chars().take(80).collect(),
                                            other_body: loser_body,
                                            other_hash: loser_hash,
                                            other_device: loser_device,
                                            other_updated_ms: loser_ms,
                                            other_hlc: Some(loser_hlc),
                                            other_vv: Some(loser_vv),
                                            blob_refs: Vec::new(),
                                            resolved: false,
                                            resolved_hlc: None,
                                            resolved_vv: None,
                                        },
                                    );
                                    let content_differs = winner.to_markdown() != local_md
                                        || winner.sensitivity.sealed() != local.has_sealed;
                                    merged_vvs.insert(id_str.clone(), (out_vv, out_res));
                                    (winner, false, content_differs)
                                } else {
                                    // Identical concurrent content or concurrent resolution: converge cleanly.
                                    let content_differs = winner.to_markdown() != local_md
                                        || winner.sensitivity.sealed() != local.has_sealed;
                                    merged_vvs.insert(id_str.clone(), (out_vv, out_res));
                                    (winner, false, content_differs)
                                }
                            }
                        }
                    } else {
                        let merged = merge_live_nodes(l_node, &r_node, remote.updated_ms);
                        let content_differs = merged.to_markdown() != local_md
                            || merged.sensitivity.sealed() != local.has_sealed;
                        merged_vvs.insert(id_str.clone(), (out_vv, out_res));
                        (merged, false, content_differs)
                    }
                }
                None => {
                    merged_vvs.insert(
                        id_str.clone(),
                        (remote.vv.clone(), remote.resolution_for.clone()),
                    );
                    (r_node, true, true)
                }
            };

            if changed {
                if merged.sensitivity.sealed() {
                    let sealer = self.sealer.as_ref().ok_or_else(|| {
                        AmrError::Paused("private memory has no key store".into())
                    })?;
                    let text = sealer
                        .seal(&node_aad(id.as_str()), &merged.to_markdown())
                        .map_err(AmrError::Paused)?;
                    plan.nodes.push(PlannedNodeWrite {
                        id: id.clone(),
                        plain: None,
                        sealed: Some(format!("{text}\n")),
                        remove_other_tier: local.has_plain,
                        is_new,
                    });
                } else {
                    plan.nodes.push(PlannedNodeWrite {
                        id: id.clone(),
                        plain: Some(merged.to_markdown()),
                        sealed: None,
                        remove_other_tier: local.has_sealed,
                        is_new,
                    });
                }
            }

            let remote_wins_pause = (remote.paused_at_ms > local_paused_at)
                || (remote.paused_at_ms == local_paused_at && remote.paused && !local.paused);
            if remote.paused_at_ms > local_paused_at
                || (remote.paused != local.paused && remote_wins_pause)
            {
                paused_overrides.insert(id_str.clone(), remote.paused_at_ms);
            }
            if remote.paused != local.paused && remote_wins_pause {
                plan.pauses.push((id, remote.paused));
            }
        }

        let edges_added =
            crate::amr::edge_orset::merge_remote(&self.root, &delta.edges, &delta.edge_tombstones)
                .map_err(AmrError::Io)?;

        let mut summary = AmrMergeSummary::default();
        if plan.is_empty() && edges_added == 0 && delta.edge_tombstones.is_empty() {
            if !bump_tombstone_revs.is_empty() || !paused_overrides.is_empty() {
                let _ =
                    self.refresh_sync_meta_locked(now_ms, &paused_overrides, &bump_tombstone_revs)?;
            }
            self.mark_nodes_from_peer(
                &delta.source_device_id,
                delta.nodes.iter().map(|n| n.id.as_str()),
            )?;
            return Ok(summary);
        }

        let had_existing_state =
            self.root.join("nodes").is_dir() || self.root.join("edges").is_dir();
        if !self.is_initialized() {
            self.init()?;
        }
        if had_existing_state && crate::mesh_sync_pass::take_amr_backup_slot() {
            summary.backup_dir = Some(self.create_sync_backup(now_ms)?);
            crate::mesh_sync_pass::note_amr_backup();
        }

        let mut index_dirty = false;
        for write in plan.nodes {
            let plain_path = self.node_path(&write.id)?;
            let sealed_path = plain_path.with_extension(SEALED_EXT);
            if let Some(sealed_bytes) = write.sealed {
                write_atomic_file(&sealed_path, sealed_bytes.as_bytes(), true)?;
                if write.remove_other_tier && plain_path.is_file() {
                    let _ = fs::remove_file(&plain_path);
                }
                self.drop_wiki_pages(&|named| named == write.id.as_str())?;
            } else if let Some(plain_bytes) = write.plain {
                write_atomic_file(&plain_path, plain_bytes.as_bytes(), false)?;
                if write.remove_other_tier && sealed_path.is_file() {
                    let _ = fs::remove_file(&sealed_path);
                }
            }
            if write.is_new {
                summary.added += 1;
            } else {
                summary.updated += 1;
            }
            index_dirty = true;
        }

        for (id, raw) in plan.tombstones {
            let marker = self.node_path(&id)?.with_extension(TOMBSTONE_EXT);
            write_atomic_file(&marker, raw.as_bytes(), false)?;
            self.drop_wiki_pages(&|named| named == id.as_str())?;
            summary.tombstoned += 1;
            index_dirty = true;
        }

        for (id, paused) in plan.pauses {
            let marker = self.node_path(&id)?.with_extension(PAUSED_EXT);
            if paused {
                write_atomic_file(&marker, b"paused: you asked\n", false)?;
                self.drop_wiki_pages(&|named| named == id.as_str())?;
            } else if marker.is_file() {
                fs::remove_file(&marker).map_err(io_err)?;
            }
            summary.paused_updated += 1;
            index_dirty = true;
        }

        if edges_added > 0 {
            summary.edges_added = edges_added;
        }

        if index_dirty {
            self.rebuild_sync_index()?;
        }
        self.refresh_sync_meta_locked(now_ms, &paused_overrides, &bump_tombstone_revs)?;
        if !merged_vvs.is_empty()
            && let Ok((mut post_meta, _, _)) =
                read_or_recover_sync_meta(&self.root, crate::now_ms())
        {
            let mut dirty = false;
            for (nid, (vv, res)) in &merged_vvs {
                if let Some(entry) = post_meta.nodes.get_mut(nid) {
                    if let Some(v) = vv {
                        entry.vv = Some(v.clone());
                        dirty = true;
                    }
                    if res.is_some() {
                        entry.resolution_for = res.clone();
                        dirty = true;
                    }
                }
            }
            if dirty {
                let _ = write_sync_meta(&self.root, &post_meta);
            }
        }
        self.mark_nodes_from_peer(
            &delta.source_device_id,
            delta.nodes.iter().map(|n| n.id.as_str()),
        )?;
        Ok(summary)
    }

    fn mark_nodes_from_peer<'a>(
        &self,
        peer_id: &str,
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<(), AmrError> {
        if peer_id.trim().is_empty() {
            return Ok(());
        }
        let (mut meta, _, _) = read_or_recover_sync_meta(&self.root, crate::now_ms())?;
        let mut dirty = false;
        for id in ids {
            if let Some(entry) = meta.nodes.get_mut(id) {
                entry.origin_node = Some(peer_id.to_string());
                dirty |= entry.held_by.insert(peer_id.to_string());
            }
        }
        if dirty {
            write_sync_meta(&self.root, &meta)?;
        }
        Ok(())
    }

    fn rebuild_sync_index(&self) -> Result<(), AmrError> {
        if self.index_path().is_file() {
            self.start_index_over()
        } else {
            self.rebuild_index().map(|_| ())
        }
    }

    fn create_sync_backup(&self, now_ms: u64) -> Result<String, AmrError> {
        let dir = self.sync_backups_dir();
        fs::create_dir_all(&dir).map_err(io_err)?;
        let base = format!("{SYNC_BACKUP_PREFIX}{now_ms}");
        let mut name = base.clone();
        let mut seq = 1u64;
        while dir.join(&name).exists() {
            name = format!("{base}-{seq}");
            seq += 1;
        }
        super::migrate::write_backup(&self.root, &dir.join(&name))?;
        Ok(name)
    }

    fn read_local_sync_state(&self, id: &NodeId) -> LocalNodeDiskState {
        let Ok(plain_path) = self.node_path(id) else {
            return LocalNodeDiskState::default();
        };
        let sealed_path = plain_path.with_extension(SEALED_EXT);
        let paused_path = plain_path.with_extension(PAUSED_EXT);
        let tombstone_path = plain_path.with_extension(TOMBSTONE_EXT);

        let has_plain = plain_path.is_file();
        let has_sealed = sealed_path.is_file();
        let paused = paused_path.is_file();
        let tombstone = if tombstone_path.is_file() {
            let raw = fs::read_to_string(&tombstone_path).unwrap_or_default();
            let forgotten_at_ms = parse_tombstone_ms(&raw, &tombstone_path);
            Some(AmrSyncTombstone {
                forgotten_at_ms,
                raw,
                hlc: Some(nyx_proto::hub_sync::SyncHlc::from_ms(forgotten_at_ms)),
            })
        } else {
            None
        };

        let mut sealed_locked = false;
        let node = if has_sealed {
            match fs::read_to_string(&sealed_path) {
                Ok(raw) => match &self.sealer {
                    Some(sealer) => match sealer.open(&node_aad(id.as_str()), raw.trim()) {
                        Ok(plain) => match Node::from_markdown(&plain) {
                            Ok(mut n) => {
                                if !n.sensitivity.sealed() {
                                    n.sensitivity = Sensitivity::Personal;
                                }
                                Some(n)
                            }
                            Err(_) => None,
                        },
                        Err(_) => {
                            sealed_locked = true;
                            None
                        }
                    },
                    None => {
                        sealed_locked = true;
                        None
                    }
                },
                Err(_) => {
                    sealed_locked = true;
                    None
                }
            }
        } else if has_plain {
            fs::read_to_string(&plain_path)
                .ok()
                .and_then(|text| Node::from_markdown(&text).ok())
        } else {
            None
        };

        LocalNodeDiskState {
            has_plain,
            has_sealed,
            paused,
            tombstone,
            node,
            sealed_locked,
        }
    }

    fn refresh_sync_meta_locked(
        &self,
        now_ms: u64,
        paused_overrides: &BTreeMap<String, u64>,
        bump_tombstones: &[String],
    ) -> Result<SyncMeta, AmrError> {
        let (mut meta, migrated, recovered) = read_or_recover_sync_meta(&self.root, now_ms)?;
        let mut changed = migrated || recovered;

        let mut ids = BTreeSet::new();
        match fs::read_dir(self.root.join("nodes")) {
            Ok(read) => {
                for entry in read.flatten() {
                    let path = entry.path();
                    if matches!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("md" | SEALED_EXT | TOMBSTONE_EXT)
                    ) && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                        && NodeId::parse(stem).is_ok()
                    {
                        ids.insert(stem.to_string());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(e)),
        }

        for id_str in &ids {
            let Ok(id) = NodeId::parse(id_str) else {
                continue;
            };
            let local = self.read_local_sync_state(&id);
            if local.sealed_locked {
                mark_sealed_deferred(&self.root, id_str);
                continue;
            }
            if take_sealed_deferred(&self.root, id_str) {
                // Unlock: bump so peers that already advanced still pull it.
                if let Some(prev) = meta.nodes.get_mut(id_str) {
                    meta.cursor = meta.cursor.saturating_add(1);
                    prev.rev = meta.cursor;
                    changed = true;
                }
            }
            let canonical_md = local
                .node
                .as_ref()
                .map(|n| redact_node(n.clone()).to_markdown())
                .unwrap_or_default();
            let updated_ms = local
                .node
                .as_ref()
                .and_then(parse_node_updated_ms)
                .unwrap_or_else(|| local.tombstone.as_ref().map_or(0, |t| t.forgotten_at_ms));
            let sealed =
                local.has_sealed || local.node.as_ref().is_some_and(|n| n.sensitivity.sealed());
            let fingerprint = sync_node_fingerprint(
                sealed,
                local.paused,
                local.tombstone.as_ref(),
                &canonical_md,
            );
            let tombstone_at_ms = local.tombstone.as_ref().map(|t| t.forgotten_at_ms);

            let prev = meta.nodes.get(id_str).cloned();
            if prev.as_ref().is_none_or(|p| p.fingerprint != fingerprint) {
                meta.cursor = meta.cursor.saturating_add(1);
                let paused_at_ms = if let Some(&override_ms) = paused_overrides.get(id_str) {
                    override_ms
                } else if let Some(ref p) = prev {
                    if p.paused != local.paused {
                        now_ms.max(p.paused_at_ms.saturating_add(1))
                    } else {
                        p.paused_at_ms
                    }
                } else if local.paused {
                    file_mtime_ms(
                        &self
                            .node_path(&id)
                            .map(|p| p.with_extension(PAUSED_EXT))
                            .unwrap_or_default(),
                    )
                    .unwrap_or(now_ms)
                    .max(1)
                } else {
                    0
                };
                let mut vv = prev.as_ref().and_then(|p| p.vv.clone()).unwrap_or_default();
                let node_id = crate::sync_clock::local_vv_node_id(self.sync_config_dir(), "");
                vv.bump(&node_id);
                meta.nodes.insert(
                    id_str.clone(),
                    SyncNodeMeta {
                        fingerprint,
                        rev: meta.cursor,
                        updated_ms,
                        paused: local.paused,
                        paused_at_ms,
                        tombstone_at_ms,
                        origin_node: None,
                        held_by: BTreeSet::new(),
                        vv: Some(vv),
                        resolution_for: prev.as_ref().and_then(|p| p.resolution_for.clone()),
                    },
                );
                changed = true;
            } else if let Some(&override_ms) = paused_overrides.get(id_str)
                && let Some(entry) = meta.nodes.get_mut(id_str)
                && override_ms > entry.paused_at_ms
            {
                meta.cursor = meta.cursor.saturating_add(1);
                entry.rev = meta.cursor;
                entry.paused_at_ms = override_ms;
                changed = true;
            }
        }

        let before_nodes = meta.nodes.len();
        meta.nodes.retain(|k, _| ids.contains(k));
        if meta.nodes.len() != before_nodes {
            changed = true;
        }

        for id_str in bump_tombstones {
            if let Some(entry) = meta.nodes.get_mut(id_str)
                && entry.tombstone_at_ms.is_some()
            {
                meta.cursor = meta.cursor.saturating_add(1);
                entry.rev = meta.cursor;
                changed = true;
            }
        }

        let mut live_edges = BTreeSet::new();
        for edge in self.edges()? {
            let key = edge_key(&edge);
            live_edges.insert(key.clone());
            if !meta.edges.contains_key(&key) {
                meta.cursor = meta.cursor.saturating_add(1);
                meta.edges.insert(key, meta.cursor);
                changed = true;
            }
        }
        let before_edges = meta.edges.len();
        meta.edges.retain(|k, _| live_edges.contains(k));
        if meta.edges.len() != before_edges {
            changed = true;
        }
        let (_, tombs) = crate::amr::edge_orset::export_edges(&self.root);
        for tomb in tombs {
            let key = format!("tomb|{}|{}|{}|{}", tomb.from, tomb.rel, tomb.to, tomb.tag);
            if !meta.edge_tombs.contains_key(&key) {
                meta.cursor = meta.cursor.saturating_add(1);
                meta.edge_tombs.insert(key, meta.cursor);
                changed = true;
            }
        }

        if changed
            && !self.scratch
            && (self.root.join("nodes").is_dir() || self.root.join("edges").is_dir())
        {
            write_sync_meta(&self.root, &meta)?;
        }
        Ok(meta)
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SyncMeta {
    #[serde(rename = "logId", skip_serializing_if = "String::is_empty")]
    log_id: String,
    cursor: u64,
    nodes: BTreeMap<String, SyncNodeMeta>,
    edges: BTreeMap<String, u64>,
    #[serde(default)]
    edge_tombs: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SyncNodeMeta {
    fingerprint: String,
    rev: u64,
    updated_ms: u64,
    paused: bool,
    paused_at_ms: u64,
    tombstone_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin_node: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    held_by: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vv: Option<nyx_proto::hub_sync::VersionVector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution_for: Option<String>,
}

#[derive(Default)]
struct LocalNodeDiskState {
    has_plain: bool,
    has_sealed: bool,
    paused: bool,
    tombstone: Option<AmrSyncTombstone>,
    node: Option<Node>,
    sealed_locked: bool,
}

#[derive(Default)]
struct MergePlan {
    nodes: Vec<PlannedNodeWrite>,
    tombstones: Vec<(NodeId, String)>,
    pauses: Vec<(NodeId, bool)>,
}

impl MergePlan {
    fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.tombstones.is_empty() && self.pauses.is_empty()
    }
}

struct PlannedNodeWrite {
    id: NodeId,
    plain: Option<String>,
    sealed: Option<String>,
    remove_other_tier: bool,
    is_new: bool,
}

/// Read `amr/sync-meta.json`, distinguishing OS/permission errors (returned
/// without quarantining) from empty/invalid JSON (quarantined to
/// `sync-meta.json.corrupt.<ts>` and replaced with a fresh `logId`).
/// Returns `(meta, migrated_log_id, recovered_from_corrupt)`.
fn read_or_recover_sync_meta(root: &Path, now_ms: u64) -> Result<(SyncMeta, bool, bool), AmrError> {
    let path = root.join(SYNC_META_FILE);
    match crate::sync_recovery::read_json_checked::<SyncMeta>(&path) {
        Ok(None) => Ok((
            SyncMeta {
                log_id: crate::sync_recovery::new_uuid_v4(),
                ..SyncMeta::default()
            },
            true,
            false,
        )),
        Ok(Some(mut meta)) => {
            let migrated = meta.log_id.trim().is_empty();
            if migrated {
                meta.log_id = crate::sync_recovery::new_uuid_v4();
            }
            Ok((meta, migrated, false))
        }
        Err(crate::sync_recovery::StoreReadError::Io(err)) => Err(io_err(err)),
        Err(crate::sync_recovery::StoreReadError::Corrupt(why)) => {
            let quarantined =
                crate::sync_recovery::quarantine_file(&path, now_ms).map_err(AmrError::Io)?;
            let q_name = quarantined
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            let fresh = SyncMeta {
                log_id: crate::sync_recovery::new_uuid_v4(),
                ..SyncMeta::default()
            };
            write_sync_meta(root, &fresh)?;
            if let Some(config_dir) = root.parent() {
                crate::sync_recovery::record_store_repaired(
                    config_dir,
                    "amr/sync-meta.json",
                    &q_name,
                    now_ms,
                    crate::sync_recovery::RecoveryPhase::Recovering,
                    Some(why),
                    true,
                );
            }
            Ok((fresh, true, true))
        }
    }
}

fn write_sync_meta(root: &Path, meta: &SyncMeta) -> Result<(), AmrError> {
    fs::create_dir_all(root).map_err(io_err)?;
    let path = root.join(SYNC_META_FILE);
    let json = serde_json::to_string_pretty(meta).map_err(|e| AmrError::Io(e.to_string()))?;
    write_atomic_file(&path, format!("{json}\n").as_bytes(), false)
}

fn write_unique_temp(path: &Path, bytes: &[u8], private_mode: bool) -> Result<PathBuf, AmrError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io_err)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("amr"),
        std::process::id(),
        seq,
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if private_mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private_mode;
    let mut file = opts.open(&tmp).map_err(io_err)?;
    file.write_all(bytes).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        io_err(err)
    })?;
    file.sync_all().map_err(|err| {
        let _ = fs::remove_file(&tmp);
        io_err(err)
    })?;
    drop(file);
    Ok(tmp)
}

fn retry_windows_sharing<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    #[cfg(windows)]
    {
        for attempt in 0..5 {
            match op() {
                Err(err) if attempt < 4 && err.kind() == std::io::ErrorKind::PermissionDenied => {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                other => return other,
            }
        }
    }
    op()
}

fn write_atomic_file(path: &Path, bytes: &[u8], private_mode: bool) -> Result<(), AmrError> {
    let tmp = write_unique_temp(path, bytes, private_mode)?;
    retry_windows_sharing(|| fs::rename(&tmp, path)).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        io_err(err)
    })
}

fn sync_backup_ms(name: &str) -> Option<u64> {
    let rest = name.strip_prefix(SYNC_BACKUP_PREFIX)?;
    let ms_part = rest.split('-').next()?;
    ms_part.parse().ok()
}

fn redact_node(mut node: Node) -> Node {
    node.source = redact_secrets(&node.source);
    node.tags = node.tags.into_iter().map(|t| redact_secrets(&t)).collect();
    node.body = redact_secrets(&node.body);
    node.consent_ref = redact_secrets(&node.consent_ref);
    node.profile.context = redact_secrets(&node.profile.context);
    node.profile.aliases = node
        .profile
        .aliases
        .into_iter()
        .map(|a| redact_secrets(&a))
        .collect();
    node.why_saved = redact_secrets(&node.why_saved);
    node.learned = redact_secrets(&node.learned);
    node.continue_learning = redact_secrets(&node.continue_learning);
    node.category = redact_secrets(&node.category);
    node
}

fn parse_node_updated_ms(node: &Node) -> Option<u64> {
    crate::pulse_sources::parse_date_ms(&node.updated)
}

fn parse_tombstone_ms(raw: &str, path: &Path) -> u64 {
    for line in raw.lines() {
        if let Some(rest) = line.trim().strip_prefix("forgotten:")
            && let Some(ms) = crate::pulse_sources::parse_date_ms(rest.trim())
        {
            return ms;
        }
    }
    file_mtime_ms(path).unwrap_or(0)
}

fn file_mtime_ms(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn normalize_tombstone_raw(ts: &AmrSyncTombstone, now_ms: u64) -> String {
    let trimmed = ts.raw.trim();
    if trimmed.starts_with("forgotten:") {
        format!("{trimmed}\n")
    } else {
        let stamp_ms = if ts.forgotten_at_ms > 0 {
            ts.forgotten_at_ms
        } else {
            now_ms
        };
        let stamp = crate::oauth::unix_ms_to_rfc3339(stamp_ms);
        format!("forgotten: {stamp}\n")
    }
}

fn sync_node_fingerprint(
    sealed: bool,
    paused: bool,
    tombstone: Option<&AmrSyncTombstone>,
    canonical_md: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update([
        u8::from(sealed),
        u8::from(paused),
        u8::from(tombstone.is_some()),
    ]);
    if let Some(ts) = tombstone {
        hasher.update(ts.raw.as_bytes());
    }
    hasher.update(canonical_md.as_bytes());
    hex::encode(hasher.finalize())
}

fn sha256_bytes(text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().into()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

const SEALED_DEFERRED_FILE: &str = "mesh-sealed-cursors.json";

fn sealed_deferred_path(root: &Path) -> PathBuf {
    root.join(SEALED_DEFERRED_FILE)
}

fn read_sealed_deferred(root: &Path) -> BTreeSet<String> {
    fs::read_to_string(sealed_deferred_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_sealed_deferred(root: &Path, ids: &BTreeSet<String>) {
    let body = serde_json::to_vec_pretty(ids).unwrap_or_else(|_| b"[]".to_vec());
    let _ = crate::work_file::write_private_atomic(&sealed_deferred_path(root), &body);
}

fn mark_sealed_deferred(root: &Path, id: &str) {
    let mut ids = read_sealed_deferred(root);
    if ids.insert(id.to_string()) {
        write_sealed_deferred(root, &ids);
    }
}

fn take_sealed_deferred(root: &Path, id: &str) -> bool {
    let mut ids = read_sealed_deferred(root);
    if ids.remove(id) {
        write_sealed_deferred(root, &ids);
        true
    } else {
        false
    }
}

fn sensitivity_rank(s: Sensitivity) -> u8 {
    match s {
        Sensitivity::Plain => 0,
        Sensitivity::Personal => 1,
        Sensitivity::Sensitive => 2,
    }
}

fn max_sensitivity(a: Sensitivity, b: Sensitivity) -> Sensitivity {
    if sensitivity_rank(a) >= sensitivity_rank(b) {
        a
    } else {
        b
    }
}

fn earlier_timestamp(a: &str, b: &str) -> String {
    match (
        (!a.trim().is_empty()).then(|| crate::pulse_sources::parse_date_ms(a)),
        (!b.trim().is_empty()).then(|| crate::pulse_sources::parse_date_ms(b)),
    ) {
        (Some(Some(ta)), Some(Some(tb))) => {
            if ta <= tb {
                a.to_string()
            } else {
                b.to_string()
            }
        }
        (Some(_), None) => a.to_string(),
        (None, Some(_)) => b.to_string(),
        _ => {
            if !a.is_empty() && (b.is_empty() || a <= b) {
                a.to_string()
            } else {
                b.to_string()
            }
        }
    }
}

fn later_timestamp(a: &str, b: &str) -> String {
    match (
        (!a.trim().is_empty()).then(|| crate::pulse_sources::parse_date_ms(a)),
        (!b.trim().is_empty()).then(|| crate::pulse_sources::parse_date_ms(b)),
    ) {
        (Some(Some(ta)), Some(Some(tb))) => {
            if ta >= tb {
                a.to_string()
            } else {
                b.to_string()
            }
        }
        (Some(_), None) => a.to_string(),
        (None, Some(_)) => b.to_string(),
        _ => {
            if a >= b {
                a.to_string()
            } else {
                b.to_string()
            }
        }
    }
}

/// Deterministic, commutative, associative LWW CRDT merge for two live versions
/// of the same node (`L` vs `R`), tie-broken by canonical SHA-256 digest.
fn merge_live_nodes(local: &Node, remote: &Node, remote_updated_ms: u64) -> Node {
    let l_ms = parse_node_updated_ms(local).unwrap_or(0);
    let r_ms = parse_node_updated_ms(remote)
        .unwrap_or(0)
        .max(remote_updated_ms);
    let l_digest = sha256_bytes(&local.to_markdown());
    let r_digest = sha256_bytes(&remote.to_markdown());
    let winner = if (r_ms, r_digest) > (l_ms, l_digest) {
        remote
    } else {
        local
    };
    let mut out = winner.clone();
    out.created = earlier_timestamp(&local.created, &remote.created);
    out.updated = later_timestamp(&local.updated, &remote.updated);
    out.sensitivity = max_sensitivity(local.sensitivity, remote.sensitivity);
    out.profile.observed = earlier_timestamp(&local.profile.observed, &remote.profile.observed);
    out.profile.last_seen = later_timestamp(&local.profile.last_seen, &remote.profile.last_seen);
    out.profile.evidence = local.profile.evidence.max(remote.profile.evidence);
    out
}

/// Coalesce duplicate entries for the same `id` inside a single [`AmrDelta`]
/// while keeping tombstone dominance intact.
fn coalesce_remote_node(a: &AmrSyncNode, b: &AmrSyncNode) -> AmrSyncNode {
    match (&a.tombstone, &b.tombstone) {
        (Some(_), None) => a.clone(),
        (None, Some(_)) => b.clone(),
        (Some(ta), Some(tb)) => {
            if tb.forgotten_at_ms >= ta.forgotten_at_ms {
                b.clone()
            } else {
                a.clone()
            }
        }
        (None, None) => {
            let a_dig = sha256_bytes(&a.markdown);
            let b_dig = sha256_bytes(&b.markdown);
            if (b.updated_ms, b_dig) > (a.updated_ms, a_dig) {
                b.clone()
            } else {
                a.clone()
            }
        }
    }
}

fn json_len(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).map_or(0, |v| v.len())
}

fn edge_key(edge: &Edge) -> String {
    format!("{}|{}|{}", edge.from, edge.rel.as_str(), edge.to)
}

fn decode_edge_key(key: &str) -> Option<AmrSyncEdge> {
    let mut parts = key.splitn(3, '|');
    let from = parts.next()?.to_string();
    let rel = parts.next()?.to_string();
    let to = parts.next()?.to_string();
    if from.is_empty() || rel.is_empty() || to.is_empty() {
        return None;
    }
    Some(AmrSyncEdge {
        from,
        to,
        rel,
        tag: None,
        removed: false,
    })
}

/// How long a node file must sit untouched before a parse failure counts as damage.
/// `remember` publishes via temp+rename/hard_link, so a visible node is complete; settle
/// still guards against a torn write from an older cabin or a crash mid-index.
const NODE_SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

fn is_proposed(node: &Node) -> bool {
    node.tags.iter().any(|tag| tag == "proposed")
}

/// Publish `tmp` as `path` only when `path` does not already exist.
fn publish_new_node(tmp: &Path, path: &Path) -> Result<(), AmrError> {
    #[cfg(any(unix, windows))]
    {
        // hard_link fails with AlreadyExists on both POSIX and Windows NTFS if `path`
        // exists; fs::rename replaces an existing file on Windows too and would hide races.
        match retry_windows_sharing(|| fs::hard_link(tmp, path)) {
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
