//! The one-time "About you" cleanup (schema 2). On the first open after the
//! upgrade, every node a file, browsing-history or system grant wrote, and
//! every user-model line that fails [`super::profile_admit`] (unless the user
//! said it), is deleted after a full backup to `{config}/backups/amr-<ms>/`.
//! A files grant keeps one rollup of the game titles it held and a history
//! grant at most three summary facts. `index.sqlite` starts over so no
//! deleted text stays in its free pages. For [`BACKUP_KEEP_DAYS`] the user
//! can undo it: the backup comes back byte for byte and the migration never
//! runs again on its own. A locked store waits: never a partial run.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::admit::admit;
use super::rollup::{
    drive_label, files_rollup_line, game_title, history_rollup, scope_node_id, write_rollups,
    RollupFact, FILES_ROLLUP_SOURCE, HISTORY_ROLLUP_SOURCE, ROLLUP_SLOTS,
};
use super::schema::{Node, AMR_SCHEMA};
use super::store::AmrStore;
use super::AmrError;

/// How long the backup, and with it Undo, is kept.
pub const BACKUP_KEEP_DAYS: u64 = 30;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// `amr/migration.json`: what the cleanup did, and whether it was undone.
const RECORD: &str = "migration.json";
const BACKUP_PREFIX: &str = "amr-";

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Record {
    /// `amr-<ms>` under `{config}/backups`.
    backup: String,
    /// Set once every step finished.
    #[serde(default)]
    done_ms: Option<u64>,
    #[serde(default)]
    cleaned: usize,
    /// Rollup ids the cleanup wrote; Undo deletes them.
    #[serde(default)]
    rollups: Vec<String>,
    /// Set by Undo. The cleanup then never runs again on its own.
    #[serde(default)]
    migration_undone: Option<u64>,
}

/// What [`migrate_profile`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrateOutcome {
    /// No store yet, a store made at schema 2, or the cleanup already ran
    /// (or was undone).
    NotNeeded,
    /// A sealed node would not open. Nothing was touched; it runs after unlock.
    Locked(String),
    Done {
        cleaned: usize,
        rollups: usize,
        /// The backup's stamp; `None` when there was nothing to clean.
        backup_ms: Option<u64>,
    },
}

/// What Personal shows for 30 days: "Cleaned up N file entries. Undo".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupNotice {
    pub cleaned: usize,
    pub backup_ms: u64,
    /// After this, the backup is deleted and Undo is gone.
    pub undo_until_ms: u64,
}

pub(super) fn backups_dir(store: &AmrStore) -> Option<PathBuf> {
    store.root().parent().map(|config| config.join("backups"))
}

fn record_path(store: &AmrStore) -> PathBuf {
    store.root().join(RECORD)
}

fn read_record(store: &AmrStore) -> Option<Record> {
    let text = fs::read_to_string(record_path(store)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_record(store: &AmrStore, record: &Record) -> Result<(), AmrError> {
    let text = serde_json::to_string_pretty(record).map_err(|e| AmrError::Io(e.to_string()))?;
    let path = record_path(store);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{text}\n")).map_err(io_err)?;
    fs::rename(&tmp, &path).map_err(io_err)
}

fn backup_ms_for(name: &str, prefix: &str) -> Option<u64> {
    name.strip_prefix(prefix)?.parse().ok()
}

fn backup_ms(name: &str) -> Option<u64> {
    backup_ms_for(name, BACKUP_PREFIX)
}

/// Delete `<prefix><ms>` backups older than [`BACKUP_KEEP_DAYS`].
pub(super) fn prune_backups_with_prefix(
    store: &AmrStore,
    prefix: &str,
    now_ms: u64,
) -> Result<(), AmrError> {
    let Some(dir) = backups_dir(store) else {
        return Ok(());
    };
    let Ok(read) = fs::read_dir(&dir) else {
        return Ok(());
    };
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(at) = backup_ms_for(&name, prefix) else {
            continue;
        };
        if now_ms.saturating_sub(at) > BACKUP_KEEP_DAYS * DAY_MS {
            fs::remove_dir_all(entry.path()).map_err(io_err)?;
        }
    }
    Ok(())
}

/// Delete `amr-<ms>` backups older than [`BACKUP_KEEP_DAYS`].
fn prune_backups(store: &AmrStore, now_ms: u64) -> Result<(), AmrError> {
    prune_backups_with_prefix(store, BACKUP_PREFIX, now_ms)
}

/// A node the cleanup deletes: from an excluded grant, or a user-model line
/// that is not a fact about the user and that the user did not say.
fn should_purge(node: &Node) -> bool {
    super::is_raw_grant_source(&node.source)
        || (node.node_type.is_user_model() && admit(&node.source, &node.tags, &node.body).is_err())
}

/// Run the cleanup once. Safe to call on every open: it returns
/// [`MigrateOutcome::NotNeeded`] after the first finished run, and also
/// deletes backups past their 30 days. An interrupted run picks up where it
/// stopped, with the same backup.
pub fn migrate_profile(store: &AmrStore, now_ms: u64) -> Result<MigrateOutcome, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    prune_backups(store, now_ms)?;
    if !store.is_initialized() {
        return Ok(MigrateOutcome::NotNeeded);
    }
    let finished = |record: &Option<Record>| {
        record
            .as_ref()
            .is_some_and(|r| r.done_ms.is_some() || r.migration_undone.is_some())
            || (record.is_none() && store.schema_version().unwrap_or(1) >= AMR_SCHEMA)
    };
    if finished(&read_record(store)) {
        return Ok(MigrateOutcome::NotNeeded);
    }
    // Re-read rollback state and snapshot under the same lock as Wipe.
    let _held = store.hold_reports()?;
    let record = read_record(store);
    if finished(&record) {
        return Ok(MigrateOutcome::NotNeeded);
    }
    let live = store.load_live();
    let gone = store.load_forgotten();
    if live.locked + gone.locked > 0 {
        let why = live.why.or(gone.why).unwrap_or_default();
        return Ok(MigrateOutcome::Locked(why));
    }
    let doomed: Vec<Node> = live
        .nodes
        .into_iter()
        .chain(gone.nodes)
        .filter(should_purge)
        .collect();
    let backup = match &record {
        Some(r) => r.backup.clone(),
        None if doomed.is_empty() => String::new(),
        None => format!("{BACKUP_PREFIX}{now_ms}"),
    };
    if !backup.is_empty() {
        let dir = backups_dir(store)
            .ok_or_else(|| AmrError::Io("no folder for the backup".into()))?
            .join(&backup);
        if !dir.is_dir() {
            write_backup(store.root(), &dir)?;
        }
        write_record(
            store,
            &Record {
                backup: backup.clone(),
                ..Record::default()
            },
        )?;
    }
    let rollups = rollups_from(&doomed);
    for node in &doomed {
        store.purge(&node.id)?;
    }
    let mut written = Vec::new();
    for (key, (source, facts, consent_ref)) in &rollups {
        match write_rollups(store, key, source, facts, consent_ref, now_ms) {
            Ok(_) | Err(AmrError::WritesOff) => {}
            Err(err) => return Err(err),
        }
        for slot in 0..facts.len().min(ROLLUP_SLOTS) {
            let id = scope_node_id(key, &format!("rollup-{}", slot + 1));
            if store.has_node(&id) {
                written.push(id);
            }
        }
    }
    store.start_index_over()?;
    set_schema(store)?;
    write_record(
        store,
        &Record {
            backup: backup.clone(),
            done_ms: Some(now_ms),
            cleaned: doomed.len(),
            rollups: written.clone(),
            migration_undone: None,
        },
    )?;
    Ok(MigrateOutcome::Done {
        cleaned: doomed.len(),
        rollups: written.len(),
        backup_ms: backup_ms(&backup),
    })
}

/// The cleanup line for Personal, while Undo is still possible.
pub fn migration_notice(store: &AmrStore, now_ms: u64) -> Option<CleanupNotice> {
    let record = read_record(store)?;
    let done = record.done_ms?;
    let at = backup_ms(&record.backup)?;
    let until = done + BACKUP_KEEP_DAYS * DAY_MS;
    let ok = record.migration_undone.is_none()
        && record.cleaned > 0
        && now_ms < until
        && backups_dir(store)?.join(&record.backup).is_dir();
    ok.then_some(CleanupNotice {
        cleaned: record.cleaned,
        backup_ms: at,
        undo_until_ms: until,
    })
}

/// Close app-managed migration undo without deleting the mixed backup.
pub(super) fn invalidate_undo(store: &AmrStore, now_ms: u64) -> Result<(), AmrError> {
    if let Some(mut record) = read_record(store)
        && record.migration_undone.is_none()
    {
        record.migration_undone = Some(now_ms);
        write_record(store, &record)?;
    }
    Ok(())
}

/// Undo the cleanup: delete its rollups, put every backed-up node file back
/// byte for byte, rebuild the index, and record `migration_undone` so the
/// cleanup never runs again on its own. False when there is nothing to undo
/// (never ran, already undone, or past 30 days).
pub fn undo_profile_migration(store: &AmrStore, now_ms: u64) -> Result<bool, AmrError> {
    if store.is_scratch() {
        return Err(AmrError::Scratch);
    }
    if migration_notice(store, now_ms).is_none() {
        return Ok(false);
    }
    let _held = store.hold_reports()?;
    if migration_notice(store, now_ms).is_none() {
        return Ok(false);
    }
    let Some(mut record) = read_record(store) else {
        return Ok(false);
    };
    let Some(dir) = backups_dir(store).map(|d| d.join(&record.backup)) else {
        return Ok(false);
    };
    for id in &record.rollups {
        store.purge(id)?;
    }
    copy_dir(&dir.join("nodes"), &store.root().join("nodes"))?;
    if store.index_path().is_file() {
        store.start_index_over()?;
    } else if dir.join(super::INDEX_FILE).is_file() {
        store.rebuild_index()?;
    }
    record.migration_undone = Some(now_ms);
    write_record(store, &record)?;
    Ok(true)
}

/// Copy the store's nodes, edges, index files and README into `dir`,
/// through `<dir>.partial` so a cut-short copy is never taken for a backup.
/// Sealed files are copied as they are: never opened.
pub(super) fn write_backup(root: &Path, dir: &Path) -> Result<(), AmrError> {
    let mut partial = dir.as_os_str().to_os_string();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    if partial.exists() {
        fs::remove_dir_all(&partial).map_err(io_err)?;
    }
    fs::create_dir_all(&partial).map_err(io_err)?;
    for sub in ["nodes", "edges"] {
        copy_dir(&root.join(sub), &partial.join(sub))?;
    }
    let index = super::INDEX_FILE;
    for name in [
        "README.md".to_string(),
        index.to_string(),
        format!("{index}-journal"),
        format!("{index}-wal"),
        format!("{index}-shm"),
    ] {
        let from = root.join(&name);
        if from.is_file() {
            fs::copy(&from, partial.join(&name)).map_err(io_err)?;
        }
    }
    fs::rename(&partial, dir).map_err(io_err)
}

/// Copy every file in `from` (not recursive) into `to`, replacing any there.
pub(super) fn copy_dir(from: &Path, to: &Path) -> Result<(), AmrError> {
    fs::create_dir_all(to).map_err(io_err)?;
    let Ok(read) = fs::read_dir(from) else {
        return Ok(());
    };
    for entry in read.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            fs::copy(entry.path(), to.join(entry.file_name())).map_err(io_err)?;
        }
    }
    Ok(())
}

/// Rewrite README's `amr_schema:` line to the current schema.
fn set_schema(store: &AmrStore) -> Result<(), AmrError> {
    let path = store.root().join("README.md");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .map(|line| {
            if line.trim().starts_with("amr_schema:") {
                found = true;
                format!("amr_schema: {AMR_SCHEMA}")
            } else {
                line.to_string()
            }
        })
        .collect();
    if !found {
        out.insert(0, format!("amr_schema: {AMR_SCHEMA}"));
    }
    fs::write(&path, format!("{}\n", out.join("\n"))).map_err(io_err)
}

/// One grant's rollup: (rollup source, facts, consent ref), by scope key.
type Rollups = BTreeMap<String, (&'static str, Vec<RollupFact>, String)>;

/// The rollups the deleted lines still justify: game titles from a folder
/// grant's file lines, site topics from a history grant's visit lines.
fn rollups_from(doomed: &[Node]) -> Rollups {
    let mut titles: BTreeMap<String, (BTreeSet<String>, String)> = BTreeMap::new();
    let mut hosts: BTreeMap<String, (String, BTreeMap<String, u64>, String)> = BTreeMap::new();
    for node in doomed {
        let Some(key) = node.source.strip_prefix(super::SCOPE_SOURCE_PREFIX) else {
            continue;
        };
        let line = node.body.trim();
        if key.starts_with("files:") {
            let slot = titles
                .entry(key.to_string())
                .or_insert_with(|| (BTreeSet::new(), node.consent_ref.clone()));
            let rel = line
                .strip_prefix("File ")
                .and_then(|rest| rest.split(" · ").next())
                .unwrap_or("");
            let parts: Vec<&str> = rel.split(['/', '\\']).collect();
            if let Some(title) = game_title(&parts) {
                slot.0.insert(title);
            }
        } else if key.starts_with("browser_history:") {
            if let Some((host, visits, browser)) = parse_visit(line) {
                let slot = hosts
                    .entry(key.to_string())
                    .or_insert_with(|| (browser, BTreeMap::new(), node.consent_ref.clone()));
                *slot.1.entry(host).or_default() += visits;
            }
        }
    }
    let mut out = Rollups::new();
    for (key, (set, consent_ref)) in titles {
        let label = drive_label(key.strip_prefix("files:").unwrap_or(""));
        if let Some(line) = files_rollup_line(&set, &label) {
            let fact = RollupFact {
                line,
                category: super::Category::Games,
                aliases: set.into_iter().collect(),
            };
            out.insert(key, (FILES_ROLLUP_SOURCE, vec![fact], consent_ref));
        }
    }
    for (key, (browser, by_host, consent_ref)) in hosts {
        let list: Vec<(String, u64)> = by_host.into_iter().collect();
        let facts = history_rollup(&browser, &list);
        if !facts.is_empty() {
            out.insert(key, (HISTORY_ROLLUP_SOURCE, facts, consent_ref));
        }
    }
    out
}

/// `Visited <host> <n> times in <browser>, last on <date>` → host, visits, browser.
fn parse_visit(line: &str) -> Option<(String, u64, String)> {
    let rest = line.strip_prefix("Visited ")?;
    let (host, rest) = rest.split_once(' ')?;
    let (count, rest) = if let Some(after) = rest.strip_prefix("once ") {
        (1, after)
    } else {
        let (n, after) = rest.split_once(" times ")?;
        (n.parse().ok()?, after)
    };
    let browser = rest.strip_prefix("in ")?.split(',').next()?.trim();
    (!browser.is_empty()).then(|| (host.to_string(), count, browser.to_string()))
}

fn io_err(err: std::io::Error) -> AmrError {
    AmrError::Io(err.to_string())
}
