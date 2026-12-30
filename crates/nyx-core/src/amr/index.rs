//! `amr/index.sqlite`: an FTS5 index over plain nodes (Spike-5a). The node
//! files are the truth; the index is rebuilt from them at any time and holds
//! no sealed text. Sealed nodes get [`AmrIndex::in_memory`] once they are
//! opened, which never touches disk.

use std::path::Path;

use rusqlite::{params, Connection, Transaction, TransactionBehavior};

use super::schema::Node;
use super::AmrError;

/// File name under the store root.
pub const INDEX_FILE: &str = "index.sqlite";

const INDEX_SCHEMA_VERSION: i32 = 2;

const CREATE_TABLES: &str = "
    CREATE VIRTUAL TABLE IF NOT EXISTS nodes_fts USING fts5(
        id UNINDEXED, body, tags, why_saved, learned, continue_learning, category
    );
    CREATE TABLE IF NOT EXISTS nodes_meta (
        id TEXT PRIMARY KEY,
        node_type TEXT NOT NULL DEFAULT '',
        category TEXT NOT NULL DEFAULT '',
        why_saved TEXT NOT NULL DEFAULT '',
        learned TEXT NOT NULL DEFAULT '',
        continue_learning TEXT NOT NULL DEFAULT '',
        updated TEXT NOT NULL DEFAULT ''
    );";

/// Structured metadata mirrored in `nodes_meta` inside `index.sqlite`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NodeIndexMeta {
    pub id: String,
    pub node_type: String,
    pub category: String,
    pub why_saved: String,
    pub learned: String,
    pub continue_learning: String,
    pub updated: String,
}

/// One FTS5 table, `nodes_fts(id UNINDEXED, body, tags, why_saved, learned,
/// continue_learning, category)`, plus `nodes_meta` for structured contextual
/// fields. The `tags` column holds a node's tags and its aliases, so word
/// search finds a fact by another name for what it is about.
pub struct AmrIndex {
    conn: Connection,
}

impl AmrIndex {
    /// Open (or create) `index.sqlite` at `path`.
    pub fn open(path: &Path) -> Result<Self, AmrError> {
        Self::open_checked(path).map_err(db_err)
    }

    /// Open (or create) `index.sqlite` returning the raw `rusqlite::Error` so
    /// callers can distinguish `SQLITE_CORRUPT` / `SQLITE_NOTADB` from I/O.
    pub(super) fn open_checked(path: &Path) -> rusqlite::Result<Self> {
        let conn = crate::sqlite_wal::open_wal(path)?;
        let index = Self { conn };
        index.create_checked()?;
        Ok(index)
    }

    /// An index that lives in memory only, for sealed nodes opened at unlock.
    pub fn in_memory(nodes: &[Node]) -> Result<Self, AmrError> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        let index = Self { conn };
        index.create()?;
        index.replace_all(nodes)?;
        Ok(index)
    }

    /// Create the tables, moving an older index up to the current schema. The
    /// move is one transaction with the version bump last, so an error or a
    /// crash leaves the old rows and the old version in place.
    fn create(&self) -> Result<(), AmrError> {
        self.create_checked().map_err(db_err)
    }

    fn create_checked(&self) -> rusqlite::Result<()> {
        if self.schema_version_checked()? >= INDEX_SCHEMA_VERSION {
            return self.conn.execute_batch(CREATE_TABLES);
        }
        let tx = self.write_tx_checked()?;
        // Another connection may have moved it while this one waited its turn.
        if self.schema_version_checked()? < INDEX_SCHEMA_VERSION {
            let old = self.v1_rows_checked()?;
            tx.execute_batch("DROP TABLE IF EXISTS nodes_fts; DROP TABLE IF EXISTS nodes_meta;")?;
            tx.execute_batch(CREATE_TABLES)?;
            for (id, body, tags) in old {
                tx.execute(
                    "INSERT INTO nodes_fts (id, body, tags, why_saved, learned, continue_learning, category) \
                     VALUES (?1, ?2, ?3, '', '', '', '')",
                    params![id, body, tags],
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO nodes_meta (id) VALUES (?1)",
                    params![id],
                )?;
            }
            tx.pragma_update(None, "user_version", INDEX_SCHEMA_VERSION)?;
        }
        tx.commit()
    }

    fn schema_version_checked(&self) -> rusqlite::Result<i32> {
        self.conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
    }

    /// `(id, body, tags)` of every row in an older index, none when it is new.
    fn v1_rows_checked(&self) -> rusqlite::Result<Vec<(String, String, String)>> {
        let had_fts: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='nodes_fts')",
            [],
            |row| row.get(0),
        )?;
        if !had_fts {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare("SELECT id, body, tags FROM nodes_fts")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<Result<Vec<_>, _>>()
    }

    /// A transaction that takes the write lock now and rolls back on drop.
    /// Every write goes through one (see [`crate::sqlite_wal::open_wal`]).
    fn write_tx(&self) -> Result<Transaction<'_>, AmrError> {
        self.write_tx_checked().map_err(db_err)
    }

    fn write_tx_checked(&self) -> rusqlite::Result<Transaction<'_>> {
        Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
    }

    /// Drop every row and index `nodes` instead, all or nothing.
    pub fn replace_all(&self, nodes: &[Node]) -> Result<(), AmrError> {
        self.replace_all_checked(nodes).map_err(db_err)
    }

    pub(super) fn replace_all_checked(&self, nodes: &[Node]) -> rusqlite::Result<()> {
        let tx = self.write_tx_checked()?;
        tx.execute("DELETE FROM nodes_fts", [])?;
        tx.execute("DELETE FROM nodes_meta", [])?;
        for node in nodes {
            self.add_rows_checked(node)?;
        }
        tx.commit()
    }

    pub fn add(&self, node: &Node) -> Result<(), AmrError> {
        let tx = self.write_tx()?;
        self.add_rows_checked(node).map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    fn add_rows_checked(&self, node: &Node) -> rusqlite::Result<()> {
        self.remove_rows_checked(&node.id)?;
        let category = node.category_name();
        self.conn.execute(
            "INSERT INTO nodes_fts (id, body, tags, why_saved, learned, continue_learning, category) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                node.id,
                node.body,
                index_terms(node),
                node.why_saved,
                node.learned,
                node.continue_learning,
                category,
            ],
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO nodes_meta \
             (id, node_type, category, why_saved, learned, continue_learning, updated) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                node.id,
                node.node_type.as_str(),
                category,
                node.why_saved,
                node.learned,
                node.continue_learning,
                node.updated,
            ],
        )?;
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<(), AmrError> {
        let tx = self.write_tx()?;
        self.remove_rows_checked(id).map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    fn remove_rows_checked(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM nodes_fts WHERE id = ?1", params![id])?;
        self.conn
            .execute("DELETE FROM nodes_meta WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Read structured metadata for `id` from `nodes_meta`.
    pub fn meta(&self, id: &str) -> Result<Option<NodeIndexMeta>, AmrError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, node_type, category, why_saved, learned, continue_learning, updated \
                 FROM nodes_meta WHERE id = ?1",
            )
            .map_err(db_err)?;
        let mut rows = stmt
            .query_map(params![id], |row| {
                Ok(NodeIndexMeta {
                    id: row.get(0)?,
                    node_type: row.get(1)?,
                    category: row.get(2)?,
                    why_saved: row.get(3)?,
                    learned: row.get(4)?,
                    continue_learning: row.get(5)?,
                    updated: row.get(6)?,
                })
            })
            .map_err(db_err)?;
        match rows.next() {
            Some(row) => row.map(Some).map_err(db_err),
            None => Ok(None),
        }
    }

    /// Every indexed id, sorted.
    pub fn ids(&self) -> Result<Vec<String>, AmrError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM nodes_fts ORDER BY id")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// Ids whose body or tags hold every word of `query` (prefix match per
    /// word), best match first. Words are quoted, so FTS syntax in the query
    /// is plain text.
    pub fn search(&self, query: &str) -> Result<Vec<String>, AmrError> {
        let terms: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| format!("\"{}\"*", w.to_lowercase()))
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id FROM nodes_fts WHERE nodes_fts MATCH ?1 ORDER BY bm25(nodes_fts), id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![terms.join(" ")], |row| row.get::<_, String>(0))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    /// `(id, bm25)` for every node whose body or tags hold any of `words`
    /// (prefix match per word), best first. `bm25` is SQLite's raw value:
    /// negative, and more negative for a closer match.
    pub fn bm25_any(&self, words: &[String]) -> Result<Vec<(String, f64)>, AmrError> {
        let terms: Vec<String> = words
            .iter()
            .flat_map(|w| w.split(|c: char| !c.is_alphanumeric()))
            .filter(|w| !w.is_empty())
            .map(|w| format!("\"{}\"*", w.to_lowercase()))
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, bm25(nodes_fts) FROM nodes_fts WHERE nodes_fts MATCH ?1 ORDER BY bm25(nodes_fts), id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![terms.join(" OR ")], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }
}

/// Tags, the stored aliases, and the table's aliases for the body (a file
/// written before aliases existed still gets those).
fn index_terms(node: &Node) -> String {
    let mut terms = node.tags.clone();
    terms.extend(node.profile.aliases.iter().cloned());
    if node.node_type.is_user_model() {
        for alias in super::lexicon::aliases_for(&node.body) {
            if !terms.contains(&alias) {
                terms.push(alias);
            }
        }
    }
    terms.join(" ")
}

fn db_err(err: rusqlite::Error) -> AmrError {
    AmrError::Io(format!("index: {err}"))
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
