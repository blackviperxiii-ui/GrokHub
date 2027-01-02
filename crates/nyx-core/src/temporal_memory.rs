//! Durable bi-temporal memory. `valid_from`/`valid_to` describe when a claim is
//! true; `recorded_at`/`recorded_to` describe when the store believed a version.
//! Corrections add versions. Only an explicit forget deletes claims.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::amr::Sealer;

pub const DAY_MS: i64 = 86_400_000;
type Result<T> = std::result::Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    Fact,
    Preference,
    Event,
    Goal,
}

impl Aspect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Preference => "preference",
            Self::Event => "event",
            Self::Goal => "goal",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "fact" => Ok(Self::Fact),
            "preference" => Ok(Self::Preference),
            "event" => Ok(Self::Event),
            "goal" => Ok(Self::Goal),
            _ => Err(format!("unknown memory aspect `{s}`")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    /// Stable across revisions of the same claim.
    pub id: String,
    pub content: String,
    pub topic: String,
    pub aspect_type: Aspect,
    pub valid_from: i64,
    pub valid_to: Option<i64>,
    pub recorded_at: i64,
    pub recorded_to: Option<i64>,
    pub source_message_ids_json: String,
    pub superseded_by: Option<String>,
    pub explicit: bool,
    pub temporary: bool,
    pub derived: bool,
    #[serde(default)]
    pub private_sensitive: bool,
}

impl Memory {
    pub fn sources(&self) -> Vec<String> {
        serde_json::from_str(&self.source_message_ids_json).unwrap_or_default()
    }

    pub fn valid_at(&self, at: i64) -> bool {
        self.valid_from <= at && self.valid_to.is_none_or(|end| at < end)
    }

    pub fn is_private_sensitive(&self) -> bool {
        self.private_sensitive
            || crate::text_quality::classify_sensitivity(&self.content)
                == crate::text_quality::Sensitivity::PersonalSensitive
            || crate::text_quality::classify_sensitivity(&self.topic)
                == crate::text_quality::Sensitivity::PersonalSensitive
    }
}

#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub content: String,
    pub topic: Option<String>,
    pub aspect: Option<Aspect>,
    pub valid_from: Option<i64>,
    pub valid_to: Option<i64>,
    pub sources: Vec<String>,
    pub explicit: bool,
    pub private_sensitive: bool,
    pub replaces: Option<String>,
    pub derived_from: Vec<String>,
    /// Wipe generation observed before background reflection started.
    pub wipe_generation: Option<String>,
}

impl Draft {
    pub fn new(content: impl Into<String>, sources: Vec<String>) -> Self {
        Self {
            content: content.into(),
            sources,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub text: String,
    pub valid_at: Option<i64>,
    pub known_at: Option<i64>,
    pub include_history: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUp {
    pub id: String,
    pub text: String,
    pub due_at: Option<i64>,
    pub created_at: i64,
    pub status: String,
    pub source_message_ids_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDraft {
    pub id: String,
    pub target: String,
    pub content: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Forgotten {
    pub removed: Vec<String>,
    pub contents: Vec<String>,
}

pub struct Store<'a> {
    path: PathBuf,
    sealer: Option<&'a dyn Sealer>,
}

const SCHEMA: &str = "
CREATE TABLE memories (
 version INTEGER PRIMARY KEY AUTOINCREMENT,
 id TEXT NOT NULL,
 content TEXT NOT NULL,
 topic TEXT NOT NULL,
 aspect_type TEXT NOT NULL CHECK(aspect_type IN ('fact','preference','event','goal')),
 valid_from INTEGER NOT NULL,
 valid_to INTEGER,
 recorded_at INTEGER NOT NULL,
 recorded_to INTEGER,
 source_message_ids_json TEXT NOT NULL,
 superseded_by TEXT,
 explicit INTEGER NOT NULL,
 temporary INTEGER NOT NULL,
 derived INTEGER NOT NULL,
 sealed INTEGER NOT NULL,
 private_sensitive INTEGER NOT NULL DEFAULT 0,
 CHECK(valid_to IS NULL OR valid_to >= valid_from)
) STRICT;
CREATE INDEX memories_id ON memories(id);
CREATE INDEX memories_current ON memories(recorded_to);
CREATE TABLE lineage (
 child TEXT NOT NULL,
 parent TEXT NOT NULL,
 PRIMARY KEY(child, parent)
) STRICT;
CREATE TABLE forgotten (hash TEXT PRIMARY KEY) STRICT;
CREATE TABLE processed (hash TEXT PRIMARY KEY) STRICT;
CREATE TABLE followups (
 id TEXT PRIMARY KEY,
 text TEXT NOT NULL,
 due_at INTEGER,
 created_at INTEGER NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('pending','done','cancelled')),
 source_message_ids_json TEXT NOT NULL,
 sealed INTEGER NOT NULL
) STRICT;
CREATE TABLE local_drafts (
 id TEXT PRIMARY KEY,
 target TEXT NOT NULL UNIQUE,
 content TEXT NOT NULL,
 created_at INTEGER NOT NULL,
 sealed INTEGER NOT NULL
) STRICT;
CREATE TABLE links (
 owner TEXT NOT NULL,
 dependency TEXT NOT NULL,
 PRIMARY KEY(owner, dependency)
) STRICT;
PRAGMA user_version = 2;
";

pub fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(['.', '!', ';'])
        .to_lowercase()
}

fn hash(kind: &str, text: &str) -> String {
    let mut h = Sha256::new();
    h.update(kind.as_bytes());
    h.update([0u8]);
    h.update(text.as_bytes());
    hex::encode(h.finalize())
}

fn new_id(prefix: &str) -> Result<String> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(err)?;
    Ok(format!("{prefix}-{}", hex::encode(bytes)))
}

pub fn wipe_message_digest(text: &str) -> String {
    hash("wipe-message", text)
}

fn union(a: &[String], b: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for s in a.iter().chain(b) {
        if !s.trim().is_empty() && !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}

fn json(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

pub fn check_text(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("memory text is empty".into());
    }
    if text.chars().count() > 2000 {
        return Err("memory text is too long (maximum 2000 characters)".into());
    }
    if let Some(why) = crate::amr::unsafe_to_learn(text) {
        return Err(format!("nothing was saved: this text {why}"));
    }
    if crate::amr::skip_remember_line(text) {
        return Err("nothing was saved: the user asked not to remember this".into());
    }
    if crate::adult_guard::check(text) != crate::adult_guard::Risk::Clean {
        return Err("nothing was saved: this text is not suitable for memory".into());
    }
    Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn has_phrase(text: &str, phrase: &str) -> bool {
    let hay = format!(" {} ", words(text).join(" "));
    hay.contains(&format!(" {phrase} "))
}

/// Infer single-valued topics. Multi-valued preferences keep separate topics.
pub fn infer_topic(text: &str) -> String {
    let lower = normalize(text);
    for (prefixes, topic) in [
        (
            &["my name is ", "name: ", "call me ", "the user's name is "][..],
            "user:name",
        ),
        (
            &[
                "i live in ",
                "lives in ",
                "the user lives in ",
                "user lives in ",
                "location: ",
            ][..],
            "user:location",
        ),
        (
            &[
                "i work at ",
                "works at ",
                "the user works at ",
                "user works at ",
            ][..],
            "user:employer",
        ),
        (
            &[
                "i work as ",
                "works as ",
                "my job is ",
                "job: ",
                "the user works as ",
            ][..],
            "user:job",
        ),
        (
            &["my timezone is ", "my time zone is ", "timezone: "][..],
            "user:timezone",
        ),
    ] {
        if prefixes.iter().any(|p| lower.starts_with(p)) {
            return topic.into();
        }
    }
    for prefix in ["my favorite ", "my favourite ", "favorite ", "favourite "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if let Some((key, _)) = rest.split_once(" is ") {
                return format!("user:favorite:{}", key.trim());
            }
        }
    }
    String::new()
}

fn civil_days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse a UTC date or an RFC 3339 timestamp into Unix milliseconds.
pub fn parse_time(value: &str) -> Result<i64> {
    let s = value.trim();
    let bad = || format!("invalid time `{s}`; use YYYY-MM-DD or an RFC 3339 timestamp");
    if !s.is_ascii() || s.len() < 10 {
        return Err(bad());
    }
    let num = |a: usize, b: usize| -> Result<i64> {
        let part = s.get(a..b).ok_or_else(bad)?;
        if part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return Err(bad());
        }
        part.parse().map_err(|_| bad())
    };
    if &s[4..5] != "-" || &s[7..8] != "-" {
        return Err(bad());
    }
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(bad()),
    };
    if d < 1 || d > days {
        return Err(bad());
    }
    let date = civil_days(y, m, d) * DAY_MS;
    if s.len() == 10 {
        return Ok(date);
    }
    if s.len() < 20
        || !matches!(&s[10..11], "T" | "t" | " ")
        || &s[13..14] != ":"
        || &s[16..17] != ":"
    {
        return Err(bad());
    }
    let (hh, mm, ss) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if hh > 23 || mm > 59 || ss > 59 {
        return Err(bad());
    }
    let mut pos = 19;
    let mut fraction = 0;
    if s.as_bytes().get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while s.as_bytes().get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == start {
            return Err(bad());
        }
        let digits = &s[start..pos];
        for i in 0..3 {
            fraction = fraction * 10 + digits.as_bytes().get(i).map_or(0, |c| i64::from(c - b'0'));
        }
    }
    let zone = &s[pos..];
    let offset = if matches!(zone, "Z" | "z") {
        0
    } else {
        if zone.len() != 6 || &zone[3..4] != ":" {
            return Err(bad());
        }
        let sign = match &zone[..1] {
            "+" => 1,
            "-" => -1,
            _ => return Err(bad()),
        };
        let oh = num(pos + 1, pos + 3)?;
        let om = num(pos + 4, pos + 6)?;
        if oh > 23 || om > 59 {
            return Err(bad());
        }
        sign * (oh * 60 + om) * 60_000
    };
    Ok(date + (hh * 3600 + mm * 60 + ss) * 1000 + fraction - offset)
}

pub fn format_time(ms: i64) -> String {
    crate::oauth::unix_ms_to_rfc3339(ms.max(0) as u64)
}

pub fn temporary_bounds(text: &str, now: i64) -> Option<(i64, i64)> {
    inferred_bounds(text, now)
}

fn inferred_bounds(text: &str, now: i64) -> Option<(i64, i64)> {
    let day = now.div_euclid(DAY_MS) * DAY_MS;
    let lower = text.to_ascii_lowercase();
    for marker in ["until ", "through "] {
        if let Some((_, rest)) = lower.split_once(marker) {
            if let Some(date) = rest.get(..10) {
                if let Ok(end) = parse_time(date) {
                    let end = if marker == "through " {
                        end + DAY_MS
                    } else {
                        end
                    };
                    if end > now {
                        return Some((now, end));
                    }
                }
            }
        }
    }
    if has_phrase(text, "yesterday") {
        return Some((day - DAY_MS, day));
    }
    if has_phrase(text, "tomorrow") {
        return Some((day + DAY_MS, day + 2 * DAY_MS));
    }
    if [
        "today",
        "tonight",
        "this morning",
        "this afternoon",
        "this evening",
    ]
    .iter()
    .any(|p| has_phrase(text, p))
    {
        return Some((now, day + DAY_MS));
    }
    if has_phrase(text, "this weekend") {
        return Some((now, now + 2 * DAY_MS));
    }
    if has_phrase(text, "this week") {
        return Some((now, now + 7 * DAY_MS));
    }
    if has_phrase(text, "this month") {
        return Some((now, now + 30 * DAY_MS));
    }
    if [
        "right now",
        "currently",
        "temporarily",
        "for now",
        "at the moment",
    ]
    .iter()
    .any(|p| has_phrase(text, p))
    {
        return Some((now, now + DAY_MS));
    }
    None
}

fn overlaps(a: &Memory, b: &Memory) -> bool {
    let a_end = a.valid_to.unwrap_or(i64::MAX);
    let b_end = b.valid_to.unwrap_or(i64::MAX);
    a.valid_from < b_end && b.valid_from < a_end
}

fn marked(conn: &Connection, table: &str, key: &str) -> Result<bool> {
    // Table names are internal constants.
    conn.query_row(
        &format!("SELECT 1 FROM {table} WHERE hash = ?1"),
        [key],
        |_| Ok(()),
    )
    .optional()
    .map(|v| v.is_some())
    .map_err(err)
}

fn mark(conn: &Connection, table: &str, key: &str) -> Result<()> {
    conn.execute(
        &format!("INSERT OR IGNORE INTO {table}(hash) VALUES (?1)"),
        [key],
    )
    .map_err(err)?;
    Ok(())
}

fn clock(conn: &Connection, now: i64) -> Result<i64> {
    let last: Option<i64> = conn
        .query_row(
            "SELECT MAX(t) FROM (SELECT MAX(recorded_at) AS t FROM memories
             UNION ALL SELECT MAX(recorded_to) AS t FROM memories)",
            [],
            |r| r.get(0),
        )
        .map_err(err)?;
    Ok(last.map_or(now, |last| now.max(last)))
}

impl<'a> Store<'a> {
    pub fn at(config_dir: &Path) -> Self {
        Self {
            path: config_dir.join("memory").join("temporal.sqlite"),
            sealer: None,
        }
    }

    pub fn with_sealer(mut self, sealer: &'a dyn Sealer) -> Self {
        self.sealer = Some(sealer);
        self
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    fn connect(&self, create: bool) -> Result<Option<Connection>> {
        if !create && !self.exists() {
            return Ok(None);
        }
        if create {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent).map_err(err)?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .mode(0o600)
                    .open(&self.path)
                    .map_err(err)?;
            }
        }
        let mut conn = Connection::open(&self.path).map_err(err)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(err)?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;")
            .map_err(err)?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(err)?;
        if version > 2 {
            return Err("temporal memory was created by a newer version of the app".into());
        }
        if version < 2 {
            conn.execute_batch("PRAGMA journal_mode = WAL;")
                .map_err(err)?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(err)?;
            let version: i64 = tx
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .map_err(err)?;
            if version == 0 {
                tx.execute_batch(SCHEMA).map_err(err)?;
            } else if version == 1 {
                tx.execute_batch(
                    "ALTER TABLE memories ADD COLUMN private_sensitive INTEGER NOT NULL DEFAULT 0;
                     PRAGMA user_version = 2;",
                )
                .map_err(err)?;
            }
            tx.commit().map_err(err)?;
        }
        Ok(Some(conn))
    }

    fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut conn = self
            .connect(true)?
            .ok_or_else(|| "temporal memory is unavailable".to_string())?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let out = f(&tx)?;
        tx.commit().map_err(err)?;
        Ok(out)
    }

    fn read<T: Default>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        match self.connect(false)? {
            Some(conn) => f(&conn),
            None => Ok(T::default()),
        }
    }

    fn encode(&self, id: &str, content: &str, topic: &str) -> Result<(String, String, bool)> {
        if crate::pii::redact_pii(content).1 > 0 || crate::pii::redact_pii(topic).1 > 0 {
            let sealer = self.sealer.ok_or_else(|| {
                "private memory could not be sealed; nothing was saved".to_string()
            })?;
            let plain = serde_json::to_string(&(content, topic)).map_err(err)?;
            let sealed = sealer.seal(&format!("temporal-memory:{id}"), &plain)?;
            Ok((sealed, String::new(), true))
        } else {
            Ok((content.into(), topic.into(), false))
        }
    }

    fn decode(
        &self,
        id: &str,
        content: String,
        topic: String,
        sealed: bool,
    ) -> Result<(String, String)> {
        if !sealed {
            return Ok((content, topic));
        }
        let sealer = self
            .sealer
            .ok_or_else(|| "private memory is locked".to_string())?;
        let plain = sealer.open(&format!("temporal-memory:{id}"), &content)?;
        serde_json::from_str(&plain).map_err(err)
    }

    fn all(&self, conn: &Connection) -> Result<Vec<Memory>> {
        let mut stmt = conn
            .prepare(
                "SELECT id, content, topic, aspect_type, valid_from, valid_to, recorded_at,
                 recorded_to, source_message_ids_json, superseded_by, explicit, temporary,
                 derived, sealed, private_sensitive FROM memories ORDER BY version",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    Memory {
                        id: r.get(0)?,
                        content: r.get(1)?,
                        topic: r.get(2)?,
                        aspect_type: Aspect::Fact,
                        valid_from: r.get(4)?,
                        valid_to: r.get(5)?,
                        recorded_at: r.get(6)?,
                        recorded_to: r.get(7)?,
                        source_message_ids_json: r.get(8)?,
                        superseded_by: r.get(9)?,
                        explicit: r.get(10)?,
                        temporary: r.get(11)?,
                        derived: r.get(12)?,
                        private_sensitive: r.get(14)?,
                    },
                    r.get::<_, String>(3)?,
                    r.get::<_, bool>(13)?,
                ))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (mut m, aspect, sealed) = row.map_err(err)?;
            m.aspect_type = Aspect::parse(&aspect)?;
            let (content, topic) = self.decode(&m.id, m.content, m.topic, sealed)?;
            m.content = content;
            m.topic = topic;
            out.push(m);
        }
        Ok(out)
    }

    fn current(&self, conn: &Connection) -> Result<Vec<Memory>> {
        Ok(self
            .all(conn)?
            .into_iter()
            .filter(|m| m.recorded_to.is_none())
            .collect())
    }

    fn insert(&self, conn: &Connection, m: &Memory) -> Result<()> {
        let (content, topic, sealed) = self.encode(&m.id, &m.content, &m.topic)?;
        conn.execute(
            "INSERT INTO memories(id, content, topic, aspect_type, valid_from, valid_to,
             recorded_at, recorded_to, source_message_ids_json, superseded_by, explicit,
             temporary, derived, sealed, private_sensitive)
             VALUES (?1,?2,?3,?4,?5,?6,?7,NULL,?8,?9,?10,?11,?12,?13,?14)",
            params![
                m.id,
                content,
                topic,
                m.aspect_type.as_str(),
                m.valid_from,
                m.valid_to,
                m.recorded_at,
                m.source_message_ids_json,
                m.superseded_by,
                m.explicit,
                m.temporary,
                m.derived,
                sealed,
                m.private_sensitive
            ],
        )
        .map_err(err)?;
        Ok(())
    }

    fn retire(&self, conn: &Connection, id: &str, now: i64) -> Result<()> {
        conn.execute(
            "UPDATE memories SET recorded_to = ?2 WHERE id = ?1 AND recorded_to IS NULL",
            params![id, now],
        )
        .map_err(err)?;
        Ok(())
    }

    fn revise(&self, conn: &Connection, mut m: Memory, now: i64) -> Result<Memory> {
        self.retire(conn, &m.id, now)?;
        m.recorded_at = now;
        m.recorded_to = None;
        self.insert(conn, &m)?;
        Ok(m)
    }

    fn blocked(conn: &Connection, content: &str, sources: &[String]) -> Result<bool> {
        if marked(conn, "forgotten", &hash("content", &normalize(content)))? {
            return Ok(true);
        }
        for source in sources {
            if marked(conn, "forgotten", &hash("source", source))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn is_forgotten(&self, content: &str, sources: &[String]) -> Result<bool> {
        self.read(|conn| Self::blocked(conn, content, sources))
    }

    /// Those of `sources` that a forget or a wipe marked, read at once.
    pub fn forgotten_sources(&self, sources: &[String]) -> Result<BTreeSet<String>> {
        self.read(|conn| {
            let mut out = BTreeSet::new();
            for source in sources {
                if marked(conn, "forgotten", &hash("source", source))? {
                    out.insert(source.clone());
                }
            }
            Ok(out)
        })
    }

    /// Record tombstones for memories removed from the older memory stores.
    pub fn record_forgotten(&self, contents: &[String]) -> Result<()> {
        self.write(|conn| {
            for content in contents {
                mark(conn, "forgotten", &hash("content", &normalize(content)))?;
            }
            Ok(())
        })
    }

    /// Resolve an active turn that was saved after a Personal wipe.
    pub fn resolve_pending_wipe(&self, session: &str, exchanges: &[(u32, &str)]) -> Result<()> {
        let key = format!("pending_wipe:{session}");
        let pending: Option<String> = self.read(|conn| {
            if wipe_generation_in(conn)?.is_empty() {
                return Ok(None);
            }
            conn.query_row("SELECT value FROM metadata WHERE key = ?1", [&key], |r| {
                r.get(0)
            })
            .optional()
            .map_err(err)
        })?;
        let Some(pending) = pending else {
            return Ok(());
        };
        let (turn, digests): (u32, Vec<String>) = serde_json::from_str(&pending).map_err(err)?;
        let Some((_, text)) = exchanges.iter().find(|(n, _)| *n == turn) else {
            return Ok(());
        };
        self.write(|conn| {
            if digests.contains(&hash("wipe-message", text)) {
                mark(
                    conn,
                    "forgotten",
                    &hash("source", &format!("chat:{session}#{turn}")),
                )?;
            }
            conn.execute(
                "DELETE FROM metadata WHERE key = ?1 AND value = ?2",
                params![key, pending],
            )
            .map_err(err)?;
            Ok(())
        })
    }

    pub fn is_processed(&self, source: &str) -> Result<bool> {
        self.read(|conn| marked(conn, "processed", &hash("source", source)))
    }

    pub fn mark_processed(&self, sources: &[String]) -> Result<()> {
        if sources.is_empty() {
            return Ok(());
        }
        self.write(|conn| {
            for source in sources {
                mark(conn, "processed", &hash("source", source))?;
            }
            Ok(())
        })
    }

    /// Save a claim. Background writes return `None` when the user forgot it.
    pub fn remember(&self, draft: Draft, now: i64) -> Result<Option<Memory>> {
        self.write(|conn| self.remember_in(conn, draft, now))
    }

    fn remember_in(&self, conn: &Connection, draft: Draft, now: i64) -> Result<Option<Memory>> {
        let now = clock(conn, now)?;
        let content = check_text(&draft.content)?;
        if crate::text_quality::contains_tier_a_secret(&content)
            || draft
                .topic
                .as_deref()
                .is_some_and(crate::text_quality::contains_tier_a_secret)
        {
            return Err("nothing was saved: secrets cannot be stored in memory".into());
        }
        let mut sources = union(&[], &draft.sources);
        let current = self.current(conn)?;
        let mut parents = Vec::new();
        for id in &draft.derived_from {
            let parent = current
                .iter()
                .find(|m| &m.id == id)
                .ok_or_else(|| format!("source memory `{id}` is no longer available"))?;
            if crate::text_quality::contains_tier_a_secret(&parent.content)
                || crate::text_quality::contains_tier_a_secret(&parent.topic)
            {
                return Err(
                    "nothing was saved: secrets cannot be carried into derived memories".into(),
                );
            }
            parents.push(parent.clone());
            sources = union(&sources, &parent.sources());
        }
        if let Some(expected) = &draft.wipe_generation {
            if &wipe_generation_in(conn)? != expected {
                return Ok(None);
            }
        }
        if Self::blocked(conn, &content, &sources)? {
            if !draft.explicit {
                return Ok(None);
            }
            conn.execute(
                "DELETE FROM forgotten WHERE hash = ?1",
                [hash("content", &normalize(&content))],
            )
            .map_err(err)?;
        }

        let inferred = inferred_bounds(&content, draft.valid_from.unwrap_or(now));
        let mut aspect = draft.aspect.unwrap_or(Aspect::Fact);
        let temporary = aspect == Aspect::Event
            || draft.valid_to.is_some()
            || inferred.is_some()
            || parents.iter().any(|p| p.temporary);
        let mut valid_from = draft.valid_from.unwrap_or(now);
        let mut valid_to = draft.valid_to;
        if let Some((start, end)) = inferred {
            if draft.valid_from.is_none() {
                valid_from = start;
            }
            if valid_to.is_none() {
                valid_to = Some(end);
            }
        }
        if !parents.is_empty() {
            let start = parents.iter().map(|p| p.valid_from).max().unwrap_or(now);
            let end = parents.iter().filter_map(|p| p.valid_to).min();
            valid_from = draft.valid_from.map_or(start, |v| v.max(start));
            valid_to = match (valid_to, end) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        if temporary && valid_to.is_none() {
            valid_to = Some(valid_from + DAY_MS);
        }
        if temporary && matches!(aspect, Aspect::Fact) {
            aspect = Aspect::Event;
        }
        if let Some(end) = valid_to {
            if end <= valid_from {
                return Err("valid_to must be later than valid_from".into());
            }
        }
        let topic = match draft.topic.as_deref().map(str::trim) {
            Some(t) if !t.is_empty() => normalize(&check_text(t)?),
            _ => infer_topic(&content),
        };
        let sensitive = draft.private_sensitive
            || parents.iter().any(Memory::is_private_sensitive)
            || crate::text_quality::classify_sensitivity(&content)
                == crate::text_quality::Sensitivity::PersonalSensitive
            || crate::text_quality::classify_sensitivity(&topic)
                == crate::text_quality::Sensitivity::PersonalSensitive;
        if !draft.explicit && sensitive {
            return Err("nothing was saved: sensitive memory is not auto-saved".into());
        }
        let derived = !parents.is_empty();
        let incoming_key = crate::text_quality::dedup_key(&content);

        if let Some(existing) = current.iter().find(|m| {
            let same_content = normalize(&m.content) == normalize(&content)
                || (!draft.explicit
                    && !incoming_key.is_empty()
                    && crate::text_quality::dedup_key(&m.content) == incoming_key);
            same_content
                && m.aspect_type == aspect
                && m.topic == topic
                && m.temporary == temporary
                && m.superseded_by.is_none()
                && derived == m.derived
                && if temporary {
                    m.valid_from == valid_from && m.valid_to == valid_to
                        || (m.valid_at(now)
                            && draft.valid_from.is_none()
                            && draft.valid_to.is_none()
                            && m.sources() == sources)
                } else {
                    m.valid_at(valid_from)
                }
        }) {
            let merged = union(&existing.sources(), &sources);
            let mut next = existing.clone();
            next.source_message_ids_json = json(&merged);
            next.explicit |= draft.explicit;
            next.private_sensitive |= sensitive;
            for p in &parents {
                if p.id != existing.id {
                    link(conn, &existing.id, &p.id)?;
                }
            }
            if next == *existing {
                return Ok(Some(next));
            }
            return self.revise(conn, next, now).map(Some);
        }

        let mut new = Memory {
            id: new_id("mem")?,
            content,
            topic,
            aspect_type: aspect,
            valid_from,
            valid_to,
            recorded_at: now,
            recorded_to: None,
            source_message_ids_json: json(&sources),
            superseded_by: None,
            explicit: draft.explicit,
            temporary,
            derived,
            private_sensitive: sensitive,
        };
        if let Some(id) = &draft.replaces {
            if !current.iter().any(|m| &m.id == id) {
                return Err(format!("memory `{id}` was not found"));
            }
        }

        if !derived {
            let mut conflicts = Vec::new();
            for old in &current {
                if old.derived {
                    continue;
                }
                let explicit_replace = draft.replaces.as_deref() == Some(old.id.as_str());
                let same_topic = !new.topic.is_empty()
                    && old.topic == new.topic
                    && old.temporary == new.temporary;
                if !(explicit_replace || same_topic) {
                    continue;
                }
                if normalize(&old.content) == normalize(&new.content) {
                    continue;
                }
                // Superseded claims can still describe a historical interval.
                // Only the current belief is considered; retired transaction
                // versions remain unchanged.
                if !overlaps(old, &new) {
                    continue;
                }
                if !draft.explicit && old.explicit && !explicit_replace {
                    // Preserve user-saved explicit memories from automatic supersession.
                    return Ok(Some(old.clone()));
                }
                conflicts.push(old);
            }
            // An incoming claim about an earlier period ends where the next
            // recorded claim begins.
            for old in &conflicts {
                if old.valid_from > new.valid_from {
                    new.valid_to = Some(
                        new.valid_to
                            .map_or(old.valid_from, |end| end.min(old.valid_from)),
                    );
                }
            }
            for old in conflicts {
                if old.valid_from <= new.valid_from && overlaps(old, &new) {
                    self.supersede(conn, old, &new, now)?;
                }
            }
        }
        // A historical claim can end before a later claim; its bounds remain valid.
        if new.valid_to.is_some_and(|end| end <= new.valid_from) {
            return Err("the memory overlaps conflicting time ranges".into());
        }
        self.insert(conn, &new)?;
        for p in &parents {
            link(conn, &new.id, &p.id)?;
        }
        Ok(Some(new))
    }

    fn supersede(&self, conn: &Connection, old: &Memory, new: &Memory, now: i64) -> Result<()> {
        let mut ended = old.clone();
        ended.superseded_by = Some(new.id.clone());
        if old.valid_from < new.valid_from {
            ended.valid_to = Some(new.valid_from);
            self.revise(conn, ended, now)?;
        } else {
            // Keep the earlier belief in transaction history.
            ended.valid_to = Some(old.valid_from);
            self.revise(conn, ended, now)?;
        }
        // A bounded replacement only interrupts the previous claim.
        if let Some(end) = new.valid_to {
            if old.valid_to.is_none_or(|old_end| old_end > end) {
                let mut rest = old.clone();
                rest.id = new_id("mem")?;
                rest.valid_from = end;
                rest.recorded_at = now;
                rest.recorded_to = None;
                rest.superseded_by = None;
                self.insert(conn, &rest)?;
                // The remainder is the same information, so forgetting either removes both.
                link(conn, &rest.id, &old.id)?;
            }
        }
        self.invalidate_derived(conn, &old.id, new.valid_from, now)
    }

    fn invalidate_derived(&self, conn: &Connection, parent: &str, at: i64, now: i64) -> Result<()> {
        let children = descendants(conn, parent)?;
        for m in self.current(conn)? {
            if !children.contains(&m.id) || !m.derived {
                continue;
            }
            if m.valid_to.is_some_and(|end| end <= at) {
                continue;
            }
            let mut ended = m.clone();
            ended.valid_to = Some(at.max(m.valid_from));
            ended.superseded_by = Some(parent.to_string());
            self.revise(conn, ended, now)?;
        }
        Ok(())
    }

    pub fn query(&self, q: &Query, now: i64) -> Result<Vec<Memory>> {
        self.read(|conn| {
            let all = self.all(conn)?;
            let at = q.valid_at.unwrap_or(now);
            let terms: Vec<String> = words(&q.text)
                .into_iter()
                .filter(|w| w.chars().count() > 2 && !STOP.contains(&w.as_str()))
                .collect();
            let mut scored = Vec::new();
            for (i, m) in all.into_iter().enumerate() {
                let known = match q.known_at {
                    Some(k) => m.recorded_at <= k && m.recorded_to.is_none_or(|end| k < end),
                    None => m.recorded_to.is_none(),
                };
                if !q.include_history && (!known || !m.valid_at(at)) {
                    continue;
                }
                let hay = words(&format!("{} {}", m.content, m.topic));
                let score = terms.iter().filter(|t| hay.contains(t)).count();
                if !q.text.trim().is_empty() && score == 0 && m.id != q.text.trim() {
                    continue;
                }
                scored.push((score, i, m));
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
            Ok(scored.into_iter().map(|(_, _, m)| m).collect())
        })
    }

    /// Delete a claim, every revision of it, and all claims derived from it.
    pub fn forget(&self, selector: &str) -> Result<Forgotten> {
        let selector = selector.trim();
        if selector.is_empty() {
            return Err("specify a memory id or the fact to forget".into());
        }
        if !self.exists() {
            return Ok(Forgotten::default());
        }
        let result = self.write(|conn| {
            let all = self.all(conn)?;
            let target = normalize(selector);
            let mut selected: BTreeSet<String> = all
                .iter()
                .filter(|m| m.id == selector)
                .map(|m| m.id.clone())
                .collect();
            if selected.is_empty() {
                selected = all
                    .iter()
                    .filter(|m| normalize(&m.content) == target)
                    .map(|m| m.id.clone())
                    .collect();
            }
            if selected.is_empty() {
                let partial: BTreeSet<String> = all
                    .iter()
                    .filter(|m| normalize(&m.content).contains(&target))
                    .map(|m| m.id.clone())
                    .collect();
                // Several versions or derived copies of one claim are one choice.
                let roots: Vec<String> = partial
                    .iter()
                    .filter(|id| {
                        !partial.iter().any(|other| {
                            other != *id && descendants(conn, other).is_ok_and(|d| d.contains(*id))
                        })
                    })
                    .cloned()
                    .collect();
                if roots.len() > 1 {
                    let choices = all
                        .iter()
                        .filter(|m| roots.contains(&m.id) && m.recorded_to.is_none())
                        .map(|m| format!("{}: {}", m.id, crate::pii::redact_recall(&m.content).0))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(format!("several memories match; choose an id. {choices}"));
                }
                selected.extend(roots);
            }
            if selected.is_empty() {
                return Ok(Forgotten::default());
            }
            // Remove identical copies as well, including historical ones.
            let contents: BTreeSet<String> = all
                .iter()
                .filter(|m| selected.contains(&m.id))
                .map(|m| normalize(&m.content))
                .collect();
            for m in &all {
                if contents.contains(&normalize(&m.content)) {
                    selected.insert(m.id.clone());
                }
            }
            let mut removed = selected.clone();
            for id in &selected {
                removed.extend(descendants(conn, id)?);
            }
            let mut out = Forgotten::default();
            for m in &all {
                if !removed.contains(&m.id) {
                    continue;
                }
                mark(conn, "forgotten", &hash("content", &normalize(&m.content)))?;
                if selected.contains(&m.id) {
                    for source in m.sources() {
                        if source.starts_with("chat:") {
                            mark(conn, "forgotten", &hash("source", &source))?;
                        }
                    }
                }
                if !out.contents.contains(&m.content) {
                    out.contents.push(m.content.clone());
                }
            }
            let mut owners: BTreeSet<String> = BTreeSet::new();
            {
                let mut stmt = conn
                    .prepare("SELECT owner, dependency FROM links")
                    .map_err(err)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(err)?;
                for row in rows {
                    let (owner, dep) = row.map_err(err)?;
                    if removed.contains(&dep) {
                        owners.insert(owner);
                    }
                }
            }
            let forgotten_sources: BTreeSet<String> = all
                .iter()
                .filter(|m| selected.contains(&m.id))
                .flat_map(Memory::sources)
                .filter(|s| s.starts_with("chat:"))
                .collect();
            for f in self.followups_in(conn)? {
                let text = normalize(&f.text);
                let sources: Vec<String> =
                    serde_json::from_str(&f.source_message_ids_json).unwrap_or_default();
                if out.contents.iter().any(|c| text.contains(&normalize(c)))
                    || sources.iter().any(|s| forgotten_sources.contains(s))
                {
                    owners.insert(f.id);
                }
            }
            // Drafts may depend on follow-ups that are being removed.
            let initial: Vec<String> = owners.iter().cloned().collect();
            for id in initial {
                let mut stmt = conn
                    .prepare("SELECT owner FROM links WHERE dependency = ?1")
                    .map_err(err)?;
                let rows = stmt
                    .query_map([id], |r| r.get::<_, String>(0))
                    .map_err(err)?;
                for row in rows {
                    owners.insert(row.map_err(err)?);
                }
            }
            for d in self.drafts_in(conn)? {
                let text = normalize(&d.content);
                if out.contents.iter().any(|c| text.contains(&normalize(c))) {
                    owners.insert(d.id);
                }
            }
            for id in &removed {
                conn.execute("DELETE FROM memories WHERE id = ?1", [id])
                    .map_err(err)?;
                conn.execute("DELETE FROM lineage WHERE child = ?1 OR parent = ?1", [id])
                    .map_err(err)?;
                conn.execute(
                    "UPDATE memories SET superseded_by = NULL WHERE superseded_by = ?1",
                    [id],
                )
                .map_err(err)?;
            }
            for id in &owners {
                conn.execute("DELETE FROM followups WHERE id = ?1", [id])
                    .map_err(err)?;
                conn.execute("DELETE FROM local_drafts WHERE id = ?1", [id])
                    .map_err(err)?;
                conn.execute(
                    "DELETE FROM links WHERE owner = ?1 OR dependency = ?1",
                    [id],
                )
                .map_err(err)?;
            }
            out.removed = removed.into_iter().collect();
            Ok(out)
        })?;
        if !result.removed.is_empty() {
            if let Some(conn) = self.connect(false)? {
                conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                    .map_err(err)?;
            }
        }
        Ok(result)
    }

    /// Identifier of the latest Personal wipe; empty before the first one.
    pub fn wipe_generation(&self) -> Result<String> {
        self.read(wipe_generation_in)
    }

    /// Delete all temporal memories, their history, derived claims, and local
    /// drafts as part of the user's confirmed Personal wipe.
    pub fn wipe(&self) -> Result<usize> {
        self.wipe_with_sources(&[])
    }

    /// Wipe memory and prevent background reflection from learning again from
    /// the chat turns that existed when the user wiped it.
    pub fn wipe_with_sources(&self, previous_sources: &[String]) -> Result<usize> {
        self.wipe_with_pending(previous_sources, &[])
    }

    /// Wipe memory and retain hashed identifiers for active turns that have
    /// not yet been saved. Each entry is `(session, turn, hashed messages)`.
    pub fn wipe_with_pending(
        &self,
        previous_sources: &[String],
        pending: &[(String, u32, Vec<String>)],
    ) -> Result<usize> {
        // Create the database even when it is absent so a reflection already
        // in flight sees that a wipe happened.
        let removed = self.write(|conn| {
            for source in previous_sources {
                mark(conn, "forgotten", &hash("source", source))?;
            }
            let rows = {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, content, topic, sealed, source_message_ids_json FROM memories",
                    )
                    .map_err(err)?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })
                    .map_err(err)?;
                rows.collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(err)?
            };
            let mut ids = BTreeSet::new();
            let mut contents = BTreeSet::new();
            let mut sources = BTreeSet::new();
            for (id, content, topic, sealed, source_json) in rows {
                ids.insert(id.clone());
                if let Ok((plain, _)) = self.decode(&id, content, topic, sealed) {
                    let plain = normalize(&plain);
                    mark(conn, "forgotten", &hash("content", &plain))?;
                    contents.insert(plain);
                }
                let list: Vec<String> = serde_json::from_str(&source_json).unwrap_or_default();
                for source in list {
                    if source.starts_with("chat:") {
                        mark(conn, "forgotten", &hash("source", &source))?;
                        sources.insert(source);
                    }
                }
            }
            let linked: BTreeSet<String> = {
                let mut stmt = conn
                    .prepare("SELECT owner, dependency FROM links")
                    .map_err(err)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(err)?;
                let mut out = BTreeSet::new();
                for row in rows {
                    let (owner, dependency) = row.map_err(err)?;
                    if ids.contains(&dependency) {
                        out.insert(owner);
                    }
                }
                out
            };
            let followups = {
                let mut stmt = conn
                    .prepare("SELECT id, text, source_message_ids_json, sealed FROM followups")
                    .map_err(err)?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    })
                    .map_err(err)?;
                rows.collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(err)?
            };
            for (id, text, source_json, sealed) in followups {
                let list: Vec<String> = serde_json::from_str(&source_json).unwrap_or_default();
                let contains = self
                    .decode(&id, text, String::new(), sealed)
                    .map(|(plain, _)| {
                        let plain = normalize(&plain);
                        contents.iter().any(|c| plain.contains(c))
                    })
                    .unwrap_or(true);
                if linked.contains(&id)
                    || contains
                    || list.iter().any(|source| sources.contains(source))
                {
                    conn.execute("DELETE FROM followups WHERE id = ?1", [&id])
                        .map_err(err)?;
                }
            }
            conn.execute_batch(
                "DELETE FROM memories;
                 DELETE FROM lineage;
                 DELETE FROM local_drafts;
                 DELETE FROM links WHERE owner NOT IN (SELECT id FROM followups);
                 CREATE TABLE IF NOT EXISTS metadata (
                   key TEXT PRIMARY KEY,
                   value TEXT NOT NULL
                 ) STRICT;",
            )
            .map_err(err)?;
            conn.execute(
                "INSERT OR REPLACE INTO metadata(key, value) VALUES ('wipe_generation', ?1)",
                [new_id("wipe")?],
            )
            .map_err(err)?;
            conn.execute("DELETE FROM metadata WHERE key LIKE 'pending_wipe:%'", [])
                .map_err(err)?;
            for (session, turn, digests) in pending {
                let value = serde_json::to_string(&(turn, digests)).map_err(err)?;
                conn.execute(
                    "INSERT INTO metadata(key, value) VALUES (?1, ?2)",
                    params![format!("pending_wipe:{session}"), value],
                )
                .map_err(err)?;
            }
            Ok(ids.len())
        })?;
        if let Some(conn) = self.connect(false)? {
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(err)?;
        }
        Ok(removed)
    }

    /// Build local summaries from related claims with compatible time bounds.
    /// Original claims remain available as evidence.
    pub fn consolidate(&self, now: i64) -> Result<usize> {
        if !self.exists() {
            return Ok(0);
        }
        self.write(|conn| {
            let now = clock(conn, now)?;
            let current = self.current(conn)?;
            let mut groups: BTreeMap<String, Vec<Memory>> = BTreeMap::new();
            for m in current.iter().filter(|m| {
                !m.derived
                    && m.superseded_by.is_none()
                    && m.valid_at(now)
                    && !m.is_private_sensitive()
                    && !crate::text_quality::contains_tier_a_secret(&m.content)
                    && !crate::text_quality::contains_tier_a_secret(&m.topic)
            }) {
                let session = m
                    .sources()
                    .first()
                    .map(|s| s.split('#').next().unwrap_or(s).to_string())
                    .unwrap_or_default();
                let bounds = if m.temporary {
                    format!("{}:{:?}", m.valid_from, m.valid_to)
                } else {
                    "permanent".into()
                };
                let key = format!("{}|{}|{}", m.aspect_type.as_str(), session, bounds);
                groups.entry(key).or_default().push(m.clone());
            }
            let mut created = 0;
            for group in groups.values() {
                for chunk in group.chunks(5) {
                    if chunk.len() < 2 {
                        continue;
                    }
                    let ids: BTreeSet<String> = chunk.iter().map(|m| m.id.clone()).collect();
                    let mut existing = false;
                    for d in current
                        .iter()
                        .filter(|m| m.derived && m.superseded_by.is_none())
                    {
                        if parents_of(conn, &d.id)? == ids {
                            existing = true;
                            break;
                        }
                    }
                    if existing {
                        continue;
                    }
                    let content = chunk
                        .iter()
                        .map(|m| m.content.as_str())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if content.chars().count() > 2000
                        || crate::text_quality::contains_tier_a(&content)
                        || crate::text_quality::classify_sensitivity(&content)
                            == crate::text_quality::Sensitivity::PersonalSensitive
                    {
                        continue;
                    }
                    let sources = chunk
                        .iter()
                        .fold(Vec::new(), |acc, m| union(&acc, &m.sources()));
                    if Self::blocked(conn, &content, &sources)? {
                        continue;
                    }
                    // Replace an earlier summary that overlaps this group.
                    for d in self.current(conn)? {
                        if d.derived && d.superseded_by.is_none() {
                            let p = parents_of(conn, &d.id)?;
                            if !p.is_empty()
                                && p.is_subset(&ids)
                                && d.content == join_contents(&current, &p)
                            {
                                self.retire(conn, &d.id, now)?;
                            }
                        }
                    }
                    let first = &chunk[0];
                    let m = Memory {
                        id: new_id("mem")?,
                        content,
                        topic: String::new(),
                        aspect_type: first.aspect_type,
                        valid_from: chunk.iter().map(|m| m.valid_from).max().unwrap_or(now),
                        valid_to: chunk.iter().filter_map(|m| m.valid_to).min(),
                        recorded_at: now,
                        recorded_to: None,
                        source_message_ids_json: json(&sources),
                        superseded_by: None,
                        explicit: false,
                        temporary: chunk.iter().any(|m| m.temporary),
                        derived: true,
                        private_sensitive: false,
                    };
                    self.insert(conn, &m)?;
                    for id in ids {
                        link(conn, &m.id, &id)?;
                    }
                    created += 1;
                }
            }
            Ok(created)
        })
    }

    fn followups_in(&self, conn: &Connection) -> Result<Vec<FollowUp>> {
        let mut stmt = conn
            .prepare(
                "SELECT id, text, due_at, created_at, status, source_message_ids_json, sealed
                 FROM followups ORDER BY due_at IS NULL, due_at, created_at",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    FollowUp {
                        id: r.get(0)?,
                        text: r.get(1)?,
                        due_at: r.get(2)?,
                        created_at: r.get(3)?,
                        status: r.get(4)?,
                        source_message_ids_json: r.get(5)?,
                    },
                    r.get::<_, bool>(6)?,
                ))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (mut f, sealed) = row.map_err(err)?;
            f.text = self.decode(&f.id, f.text, String::new(), sealed)?.0;
            out.push(f);
        }
        Ok(out)
    }

    pub fn add_followup(
        &self,
        text: &str,
        due_at: Option<i64>,
        sources: &[String],
        memory_id: Option<&str>,
        now: i64,
    ) -> Result<FollowUp> {
        let text = check_text(text)?;
        if crate::text_quality::contains_tier_a_secret(&text) {
            return Err("nothing was saved: secrets cannot be stored in follow-ups".into());
        }
        self.write(|conn| {
            if let Some(existing) = self.followups_in(conn)?.into_iter().find(|f| {
                f.status == "pending" && normalize(&f.text) == normalize(&text) && f.due_at == due_at
            }) {
                return Ok(existing);
            }
            if let Some(id) = memory_id {
                if !self.current(conn)?.iter().any(|m| m.id == id) {
                    return Err(format!("memory `{id}` was not found"));
                }
            }
            let f = FollowUp {
                id: new_id("follow")?,
                text,
                due_at,
                created_at: now,
                status: "pending".into(),
                source_message_ids_json: json(&union(&[], sources)),
            };
            let (encoded, _, sealed) = self.encode(&f.id, &f.text, "")?;
            conn.execute(
                "INSERT INTO followups(id,text,due_at,created_at,status,source_message_ids_json,sealed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    f.id,
                    encoded,
                    f.due_at,
                    f.created_at,
                    f.status,
                    f.source_message_ids_json,
                    sealed
                ],
            )
            .map_err(err)?;
            if let Some(id) = memory_id {
                conn.execute(
                    "INSERT INTO links(owner,dependency) VALUES (?1,?2)",
                    params![f.id, id],
                )
                .map_err(err)?;
            }
            Ok(f)
        })
    }

    pub fn followups(&self, include_closed: bool) -> Result<Vec<FollowUp>> {
        self.read(|conn| {
            Ok(self
                .followups_in(conn)?
                .into_iter()
                .filter(|f| include_closed || f.status == "pending")
                .collect())
        })
    }

    pub fn close_followup(&self, id: &str, status: &str) -> Result<FollowUp> {
        if !matches!(status, "done" | "cancelled") {
            return Err("follow-up status must be done or cancelled".into());
        }
        self.write(|conn| {
            let mut f = self
                .followups_in(conn)?
                .into_iter()
                .find(|f| f.id == id)
                .ok_or_else(|| format!("follow-up `{id}` was not found"))?;
            conn.execute(
                "UPDATE followups SET status = ?2 WHERE id = ?1",
                params![id, status],
            )
            .map_err(err)?;
            let mut stmt = conn
                .prepare("SELECT owner FROM links WHERE dependency = ?1")
                .map_err(err)?;
            let drafts = stmt
                .query_map([id], |r| r.get::<_, String>(0))
                .map_err(err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(err)?;
            drop(stmt);
            for d in drafts {
                conn.execute("DELETE FROM local_drafts WHERE id = ?1", [&d])
                    .map_err(err)?;
                conn.execute("DELETE FROM links WHERE owner = ?1", [&d])
                    .map_err(err)?;
            }
            f.status = status.into();
            Ok(f)
        })
    }

    fn drafts_in(&self, conn: &Connection) -> Result<Vec<LocalDraft>> {
        let mut stmt = conn
            .prepare("SELECT id,target,content,created_at,sealed FROM local_drafts ORDER BY created_at,id")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    LocalDraft {
                        id: r.get(0)?,
                        target: r.get(1)?,
                        content: r.get(2)?,
                        created_at: r.get(3)?,
                    },
                    r.get::<_, bool>(4)?,
                ))
            })
            .map_err(err)?;
        let mut out = Vec::new();
        for row in rows {
            let (mut d, sealed) = row.map_err(err)?;
            d.content = self.decode(&d.id, d.content, String::new(), sealed)?.0;
            out.push(d);
        }
        Ok(out)
    }

    pub fn local_drafts(&self) -> Result<Vec<LocalDraft>> {
        self.read(|conn| self.drafts_in(conn))
    }

    /// Prepare private local drafts only. This function has no delivery or
    /// external-action capability and leaves follow-ups and Pulse unchanged.
    pub fn prepare_drafts(&self, now: i64) -> Result<usize> {
        if !self.exists() {
            return Ok(0);
        }
        self.write(|conn| {
            let memories = self.current(conn)?;
            let mut wanted: Vec<(String, String, Vec<String>)> = Vec::new();
            for f in self.followups_in(conn)? {
                if f.status != "pending"
                    || f.due_at.is_some_and(|due| due > now + DAY_MS)
                    || crate::text_quality::contains_tier_a(&f.text)
                    || crate::text_quality::classify_sensitivity(&f.text)
                        == crate::text_quality::Sensitivity::PersonalSensitive
                {
                    continue;
                }
                let related: Vec<&Memory> = memories
                    .iter()
                    .filter(|m| {
                        !m.derived
                            && m.valid_at(now)
                            && !m.is_private_sensitive()
                            && !crate::text_quality::contains_tier_a(&m.content)
                    })
                    .filter(|m| relevance(&f.text, &m.content) > 0)
                    .take(3)
                    .collect();
                let mut content = format!("Draft follow-up: {}", f.text);
                let mut deps = vec![f.id.clone()];
                for m in related {
                    content.push_str(&format!("\nContext: {}", m.content));
                    deps.push(m.id.clone());
                }
                wanted.push((f.id, content, deps));
            }
            for m in memories.iter().filter(|m| {
                !m.derived
                    && m.superseded_by.is_none()
                    && (m.aspect_type == Aspect::Event || m.aspect_type == Aspect::Goal)
                    && m.valid_from <= now + DAY_MS
                    && m.valid_to.is_none_or(|end| end > now)
                    && !m.is_private_sensitive()
                    && !crate::text_quality::contains_tier_a(&m.content)
            }) {
                wanted.push((
                    m.id.clone(),
                    format!("Draft preparation: {}", m.content),
                    vec![m.id.clone()],
                ));
            }
            wanted.truncate(20);
            let existing = self.drafts_in(conn)?;
            for d in &existing {
                if !wanted
                    .iter()
                    .any(|(target, content, _)| target == &d.target && content == &d.content)
                {
                    conn.execute("DELETE FROM local_drafts WHERE id = ?1", [&d.id])
                        .map_err(err)?;
                    conn.execute("DELETE FROM links WHERE owner = ?1", [&d.id])
                        .map_err(err)?;
                }
            }
            let mut created = 0;
            for (target, content, deps) in wanted {
                let id = if let Some(d) = existing
                    .iter()
                    .find(|d| d.target == target && d.content == content)
                {
                    d.id.clone()
                } else {
                    let id = new_id("draft")?;
                    let (encoded, _, sealed) = self.encode(&id, &content, "")?;
                    conn.execute(
                        "INSERT INTO local_drafts(id,target,content,created_at,sealed)
                         VALUES (?1,?2,?3,?4,?5)",
                        params![id, target, encoded, now, sealed],
                    )
                    .map_err(err)?;
                    created += 1;
                    id
                };
                conn.execute("DELETE FROM links WHERE owner = ?1", [&id])
                    .map_err(err)?;
                for dep in deps {
                    conn.execute(
                        "INSERT OR IGNORE INTO links(owner,dependency) VALUES (?1,?2)",
                        params![id, dep],
                    )
                    .map_err(err)?;
                }
            }
            Ok(created)
        })
    }
}

fn wipe_generation_in(conn: &Connection) -> Result<String> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'metadata')",
            [],
            |r| r.get(0),
        )
        .map_err(err)?;
    if !exists {
        return Ok(String::new());
    }
    Ok(conn
        .query_row(
            "SELECT value FROM metadata WHERE key = 'wipe_generation'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?
        .unwrap_or_default())
}

const STOP: &[&str] = &[
    "the", "and", "that", "this", "with", "what", "you", "your", "for", "are", "was", "have",
    "about", "from", "can", "please", "does", "did", "how", "who", "when", "where", "user",
];

fn relevance(a: &str, b: &str) -> usize {
    let a = words(a);
    let b = words(b);
    a.iter()
        .filter(|w| w.chars().count() > 3 && !STOP.contains(&w.as_str()) && b.contains(w))
        .count()
}

fn link(conn: &Connection, child: &str, parent: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO lineage(child,parent) VALUES (?1,?2)",
        params![child, parent],
    )
    .map_err(err)?;
    Ok(())
}

fn descendants(conn: &Connection, id: &str) -> Result<BTreeSet<String>> {
    let mut stmt = conn
        .prepare(
            "WITH RECURSIVE d(id) AS (
               SELECT child FROM lineage WHERE parent = ?1
               UNION
               SELECT lineage.child FROM lineage JOIN d ON lineage.parent = d.id
             ) SELECT id FROM d",
        )
        .map_err(err)?;
    let rows = stmt
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(err)?;
    let mut out = BTreeSet::new();
    for row in rows {
        let child = row.map_err(err)?;
        if child != id {
            out.insert(child);
        }
    }
    Ok(out)
}

fn parents_of(conn: &Connection, id: &str) -> Result<BTreeSet<String>> {
    let mut stmt = conn
        .prepare("SELECT parent FROM lineage WHERE child = ?1")
        .map_err(err)?;
    let rows = stmt
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(err)?;
    rows.map(|r| r.map_err(err)).collect()
}

fn join_contents(all: &[Memory], ids: &BTreeSet<String>) -> String {
    all.iter()
        .filter(|m| ids.contains(&m.id))
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "temporal_memory_tests.rs"]
mod tests;
