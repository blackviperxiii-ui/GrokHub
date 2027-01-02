//! Concept search: the words of each symbol's name, doc comment, body and
//! path, and keyword ranking over them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use rusqlite::{params, Connection};

use super::extract::{self, Lang};

/// Most words kept from one symbol's body.
const BODY_TERMS: usize = 40;
/// Most lines of one body read for words.
const BODY_LINES: usize = 200;
const CANDIDATES: usize = 300;
const PER_FILE: usize = 3;

/// The words stored for one symbol.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Words {
    pub terms: String,
    pub doc: String,
    pub body: String,
}

/// What [`words_for`] needs to know of a symbol.
pub struct Span<'a> {
    pub name: &'a str,
    pub qualified: &'a str,
    pub kind: &'a str,
    pub start_line: usize,
    pub end_line: usize,
}

const STOP: &[&str] = &[
    "a", "about", "all", "am", "an", "and", "any", "are", "as", "at", "be", "been", "being", "but",
    "by", "can", "could", "did", "do", "does", "done", "each", "for", "from", "had", "has", "have",
    "how", "i", "if", "in", "into", "is", "it", "its", "me", "my", "no", "not", "of", "on", "one",
    "or", "our", "out", "over", "should", "so", "some", "such", "than", "that", "the", "their",
    "them", "then", "there", "these", "they", "this", "those", "to", "up", "us", "was", "we",
    "were", "what", "when", "where", "whether", "which", "while", "who", "why", "will", "with",
    "would", "you", "your",
];

/// Words that only frame a question about code.
const FRAMING: &[&str] = &[
    "code",
    "codebase",
    "defined",
    "definition",
    "does",
    "find",
    "function",
    "functions",
    "happen",
    "happens",
    "handled",
    "handles",
    "handling",
    "implemented",
    "implementation",
    "locate",
    "located",
    "logic",
    "method",
    "place",
    "responsible",
    "show",
    "somewhere",
];

/// Keywords and very common names that say little about a body.
const NOISE: &[&str] = &[
    "abstract",
    "arg",
    "args",
    "async",
    "await",
    "bool",
    "boolean",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "clone",
    "const",
    "continue",
    "crate",
    "def",
    "default",
    "defer",
    "elif",
    "else",
    "enum",
    "err",
    "except",
    "export",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "fn",
    "func",
    "function",
    "i32",
    "i64",
    "impl",
    "implements",
    "import",
    "int",
    "interface",
    "iter",
    "lambda",
    "len",
    "let",
    "map",
    "match",
    "mut",
    "new",
    "nil",
    "none",
    "null",
    "ok",
    "option",
    "pass",
    "private",
    "protected",
    "pub",
    "public",
    "raise",
    "ref",
    "result",
    "return",
    "self",
    "some",
    "static",
    "str",
    "string",
    "struct",
    "super",
    "switch",
    "throw",
    "throws",
    "trait",
    "true",
    "try",
    "type",
    "typeof",
    "u32",
    "u64",
    "u8",
    "undefined",
    "unwrap",
    "usize",
    "val",
    "var",
    "vec",
    "void",
    "yield",
];

/// Words code and questions use for the same thing.
const ALIKE: &[&[&str]] = &[
    &["auth", "authentication", "authenticate", "authorization"],
    &["config", "configuration", "configure", "cfg", "settings"],
    &["db", "database"],
    &["delete", "remove", "erase", "destroy"],
    &["init", "initialize", "initialization", "setup"],
    &["msg", "message"],
    &["repo", "repository"],
    &["env", "environment"],
    &["dir", "directory", "folder"],
    &["doc", "docs", "document", "documentation"],
    &["err", "error", "failure"],
    &["calc", "calculate", "compute"],
    // `fetch` goes second: the offline guard reads a leading one as a git call.
    &["retrieve", "fetch"],
    &["validate", "validation", "verify", "check"],
    &["create", "make", "build"],
    &["serialize", "encode", "marshal"],
    &["deserialize", "decode", "unmarshal"],
    &["img", "image", "picture"],
    &["btn", "button"],
    &["ctx", "context"],
    &["req", "request"],
    &["res", "resp", "response", "reply"],
    &["util", "utils", "utility", "helper"],
    &["admin", "administrator"],
    &["stats", "statistics"],
    &["sync", "synchronize", "synchronization"],
    &["temp", "tmp", "temporary"],
    &["num", "number", "count"],
    &["len", "length", "size"],
    &["str", "string", "text"],
    &["login", "signin", "logon"],
    &["pwd", "passwd", "password"],
    &["param", "params", "parameter", "argument", "arg"],
    &["addr", "address"],
    &["info", "information"],
    &["spec", "specification"],
    &["pkg", "package"],
    &["cmd", "command"],
    &["exec", "execute", "run"],
    &["alloc", "allocate", "allocation"],
    &["gen", "generate", "generation"],
    &["src", "source"],
    &["dst", "dest", "destination"],
    &["prev", "previous"],
    &["cur", "curr", "current"],
    &["idx", "index"],
    &["attr", "attribute"],
    &["prop", "props", "property"],
    &["obj", "object"],
    &["cb", "callback", "handler"],
    &["tx", "txn", "transaction"],
    &["buf", "buffer"],
    &["mgr", "manager"],
    &["ctrl", "controller"],
    &["nav", "navigation", "navigate"],
    &["i18n", "internationalization", "localization"],
    &["perm", "perms", "permission"],
    &["desc", "description"],
    &["decrypt", "encrypt", "encryption", "crypto"],
    &["start", "begin", "launch"],
    &["stop", "halt", "terminate"],
    &["send", "deliver", "dispatch"],
    &["notify", "notification"],
    &["schedule", "scheduler", "cron"],
    &["log", "logging", "logger"],
    &["parse", "parser", "parsing"],
    &["search", "query", "lookup"],
    &["save", "store", "persist", "write"],
    &["update", "modify", "edit"],
    &["user", "account"],
    &["email", "mail"],
    &["ui", "interface"],
    &["api", "endpoint"],
    &["bg", "background"],
    &["async", "asynchronous"],
    &["mutex", "lock"],
];

/// Lowercased words of `text`, identifiers split at `_` and case changes.
pub fn split(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in text.split(|c: char| !c.is_alphanumeric()) {
        if !seg.is_empty() && seg.len() <= 60 {
            split_into(seg, &mut out);
        }
    }
    out
}

fn split_into(seg: &str, out: &mut Vec<String>) {
    let b = seg.as_bytes();
    if !seg.is_ascii() {
        out.extend(
            super::schema::split_camel_case(seg)
                .into_iter()
                .map(str::to_lowercase),
        );
        return;
    }
    let mut start = 0;
    for i in 1..b.len() {
        let (prev, cur) = (b[i - 1], b[i]);
        if cur.is_ascii_uppercase()
            && (!prev.is_ascii_uppercase() || b.get(i + 1).is_some_and(u8::is_ascii_lowercase))
        {
            out.push(seg[start..i].to_ascii_lowercase());
            start = i;
        }
    }
    out.push(seg[start..].to_ascii_lowercase());
}

/// A rough stem, the same for the usual forms of one word.
pub fn stem(word: &str) -> String {
    if word.len() <= 3 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return word.to_string();
    }
    let mut w = word.to_string();
    let cut = |w: &mut String, suffix: &str, keep: usize| -> bool {
        if w.len() >= suffix.len() + keep && w.ends_with(suffix) {
            w.truncate(w.len() - suffix.len());
            true
        } else {
            false
        }
    };
    if w.ends_with("ies") && w.len() > 4 {
        w.truncate(w.len() - 3);
        w.push('y');
    } else if w.ends_with("sses")
        || w.ends_with("ches")
        || w.ends_with("shes")
        || w.ends_with("xes")
    {
        w.truncate(w.len() - 2);
    } else if !w.ends_with("ss") && !w.ends_with("us") && !w.ends_with("is") {
        cut(&mut w, "s", 3);
    }
    let mut inflected = false;
    if cut(&mut w, "ication", 3) {
        w.push('y');
    } else if cut(&mut w, "ization", 3) || cut(&mut w, "isation", 3) {
        w.push_str("iz");
    } else if !cut(&mut w, "ation", 4) && !cut(&mut w, "ment", 4) {
        inflected = cut(&mut w, "ing", 3) || cut(&mut w, "ed", 3);
    }
    if inflected {
        let b = w.as_bytes();
        let n = b.len();
        if n > 3 && b[n - 1] == b[n - 2] && !matches!(b[n - 1], b'l' | b's' | b'z') {
            w.pop();
        }
    }
    if w.len() > 3 && w.ends_with('e') && !w.ends_with("ee") {
        w.pop();
    }
    cut(&mut w, "at", 4);
    if w.len() > 3 && w.ends_with('y') {
        w.pop();
        w.push('i');
    }
    w
}

fn meaningful(word: &str) -> bool {
    word.len() >= 2 && !STOP_SET.contains(word) && !word.bytes().all(|b| b.is_ascii_digit())
}

/// Stems of the meaningful words in `text`, each once, in order.
fn terms(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    split(text)
        .into_iter()
        .filter(|w| meaningful(w))
        .map(|w| stem(&w))
        .filter(|w| seen.insert(w.clone()))
        .collect()
}

/// Stems of a file's path, without its extension or names every project has.
pub fn place(rel: &str) -> String {
    let bare = rel.rsplit_once('.').map_or(rel, |(head, _)| head);
    let mut words = terms(bare);
    words.retain(|w| {
        !matches!(
            w.as_str(),
            "src" | "lib" | "mod" | "index" | "main" | "init"
        )
    });
    words.join(" ")
}

fn word_set(list: &'static [&'static str]) -> HashSet<&'static str> {
    list.iter().copied().collect()
}

static STOP_SET: LazyLock<HashSet<&'static str>> = LazyLock::new(|| word_set(STOP));
static NOISE_SET: LazyLock<HashSet<&'static str>> = LazyLock::new(|| word_set(NOISE));

/// The words of each symbol in `spans`, read from the file's text.
pub fn words_for(src: &str, lang: Lang, spans: &[Span]) -> Vec<Words> {
    let lines: Vec<&str> = src.lines().collect();
    let mut about = terms(&extract::file_doc(&lines, lang));
    about.truncate(24);
    // The innermost symbol around each line.
    let mut owner = vec![usize::MAX; lines.len()];
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&i| (spans[i].start_line, std::cmp::Reverse(spans[i].end_line)));
    for &i in &order {
        let s = &spans[i];
        let from = s.start_line.saturating_sub(1).min(lines.len());
        let to = s.end_line.min(lines.len());
        for o in owner.iter_mut().take(to).skip(from) {
            *o = i;
        }
    }
    let mut cache: HashMap<&str, Vec<String>> = HashMap::new();
    spans
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut all = terms(s.name);
            if s.qualified != s.name {
                for t in terms(s.qualified) {
                    if !all.contains(&t) {
                        all.push(t);
                    }
                }
            }
            let mut doc = terms(&extract::doc_comment(
                &lines,
                lang,
                s.kind,
                s.start_line,
                s.end_line,
            ));
            doc.truncate(60);
            let mut body: Vec<&str> = Vec::new();
            let from = s.start_line.saturating_sub(1).min(lines.len());
            let to = s.end_line.min(lines.len());
            let mut read = 0;
            'lines: for n in from..to {
                if owner[n] != i || lines[n].len() > 400 {
                    continue;
                }
                read += 1;
                if read > BODY_LINES {
                    break;
                }
                for seg in lines[n].split(|c: char| !c.is_alphanumeric()) {
                    if seg.len() < 3 || seg.len() > 60 {
                        continue;
                    }
                    if !cache.contains_key(seg) {
                        let mut parts = Vec::new();
                        split_into(seg, &mut parts);
                        let found = parts
                            .into_iter()
                            .filter(|w| {
                                w.len() >= 3 && meaningful(w) && !NOISE_SET.contains(w.as_str())
                            })
                            .map(|w| stem(&w))
                            .collect();
                        cache.insert(seg, found);
                    }
                    body.push(seg);
                    if body.len() >= 300 {
                        break 'lines;
                    }
                }
            }
            let mut kept: Vec<&str> = Vec::new();
            let known = |t: &str| all.iter().any(|a| a == t) || doc.iter().any(|d| d == t);
            'segs: for seg in body {
                for t in &cache[seg] {
                    if !known(t) && !kept.contains(&t.as_str()) {
                        kept.push(t);
                        if kept.len() >= BODY_TERMS {
                            break 'segs;
                        }
                    }
                }
            }
            for t in &about {
                if !known(t) && !kept.contains(&t.as_str()) {
                    kept.push(t);
                }
            }
            Words {
                terms: all.join(" "),
                doc: doc.join(" "),
                body: kept.join(" "),
            }
        })
        .collect()
}

/// One thing a query asks about.
#[derive(Debug, Clone)]
struct Concept {
    word: String,
    stem: String,
    alike: Vec<String>,
}

fn concepts(query: &str) -> Vec<Concept> {
    let words: Vec<String> = split(query).into_iter().filter(|w| meaningful(w)).collect();
    let framed = words.iter().any(|w| !FRAMING.contains(&w.as_str()));
    let mut out: Vec<Concept> = Vec::new();
    for word in words {
        if framed && FRAMING.contains(&word.as_str()) {
            continue;
        }
        let s = stem(&word);
        if out.iter().any(|c| c.stem == s) {
            continue;
        }
        let mut alike: Vec<String> = Vec::new();
        for group in ALIKE {
            if group.iter().any(|g| stem(g) == s) {
                for g in group.iter() {
                    let g = stem(g);
                    if g != s && !alike.contains(&g) {
                        alike.push(g);
                    }
                }
            }
        }
        out.push(Concept {
            word,
            stem: s,
            alike,
        });
        if out.len() == 12 {
            break;
        }
    }
    out
}

const COLUMNS: &str = "{terms doc body place}";

fn any_of(list: &[String]) -> String {
    let alts: Vec<String> = list.iter().map(|t| format!("\"{t}\"")).collect();
    format!("({})", alts.join(" OR "))
}

fn forms(c: &Concept) -> Vec<String> {
    let mut all = vec![c.stem.clone()];
    all.extend(c.alike.iter().cloned());
    all
}

#[derive(Debug, Clone)]
pub struct Found {
    pub id: i64,
    pub path: String,
    pub kind: String,
    pub name: String,
    pub qualified: String,
    pub signature: String,
    pub start_line: i64,
    pub end_line: i64,
    pub exported: bool,
    pub score: f64,
    /// Share of the query's weight this symbol covers.
    pub covered: f64,
}

fn under(rel: &str, path: Option<&str>) -> bool {
    path.map(str::trim)
        .filter(|p| !p.is_empty())
        .is_none_or(|p| {
            let p = p.replace('\\', "/");
            rel.starts_with(p.trim_start_matches("./"))
        })
}

fn is_test(path: &str, qualified: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.contains("test")
        || p.contains(".spec.")
        || p.contains("fixture")
        || p.contains("mock")
        || qualified.contains("tests::")
        || qualified.starts_with("test_")
}

fn err(e: rusqlite::Error) -> String {
    e.to_string()
}

fn frequency(conn: &Connection, expr: &str) -> Result<f64, String> {
    conn.prepare_cached("SELECT count(*) FROM symbols_fts WHERE symbols_fts MATCH ?1")
        .and_then(|mut s| s.query_row([expr], |r| r.get::<_, i64>(0)))
        .map(|n| n as f64)
        .map_err(err)
}

/// Symbols that best match `query`, best first, a few per file.
pub fn find(conn: &Connection, query: &str, path: Option<&str>) -> Result<Vec<Found>, String> {
    let asked = concepts(query);
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    let total: f64 = conn
        .query_row("SELECT count(*) FROM symbols", [], |r| r.get::<_, i64>(0))
        .map_err(err)? as f64;
    if total == 0.0 {
        return Ok(Vec::new());
    }
    let mut weights = Vec::new();
    let mut exprs = Vec::new();
    for c in &asked {
        let expr = format!("{COLUMNS} : {}", any_of(&forms(c)));
        let n = frequency(conn, &expr)?;
        if n > 0.0 {
            weights.push(((total - n + 0.5) / (n + 0.5) + 1.0).ln());
            exprs.push((c, expr));
        }
    }
    if exprs.is_empty() {
        return Ok(Vec::new());
    }
    let whole: f64 = weights.iter().sum();
    let wants_tests = asked
        .iter()
        .any(|c| matches!(c.stem.as_str(), "test" | "spec" | "mock" | "fixtur"));

    let prefix = path
        .map(str::trim)
        .unwrap_or("")
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    let mut stmt = conn
        .prepare(
            "SELECT s.id, f.path, s.kind, s.name, s.qualified, s.signature, s.start_line, s.end_line,
                    s.exported, s.terms, s.doc, s.body, s.place
             FROM (SELECT rowid AS id, bm25(symbols_fts, 0.0, 0.0, 0.0, 0.0, 5.0, 3.0, 1.0, 2.0) AS r
                   FROM symbols_fts WHERE symbols_fts MATCH ?1
                   AND (?2 = '' OR rowid IN (SELECT s2.id FROM symbols s2 JOIN files f2 ON f2.id = s2.file_id
                                             WHERE substr(f2.path, 1, length(?2)) = ?2))
                   ORDER BY r LIMIT ?3) m
             JOIN symbols s ON s.id = m.id JOIN files f ON f.id = s.file_id",
        )
        .map_err(err)?;
    let mut searches = Vec::new();
    if exprs.len() > 1 {
        let all: Vec<&str> = exprs.iter().map(|(_, e)| e.as_str()).collect();
        searches.push(all.join(" AND "));
    }
    let any: Vec<String> = exprs.iter().flat_map(|(c, _)| forms(c)).collect();
    searches.push(format!("{COLUMNS} : {}", any_of(&any)));

    let exact = query.trim();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for expr in searches {
        let mut rows = stmt
            .query(params![expr, prefix, CANDIDATES as i64])
            .map_err(err)?;
        while let Some(r) = rows.next().map_err(err)? {
            let id: i64 = r.get(0).map_err(err)?;
            if !seen.insert(id) {
                continue;
            }
            let mut hit = Found {
                id,
                path: r.get(1).map_err(err)?,
                kind: r.get(2).map_err(err)?,
                name: r.get(3).map_err(err)?,
                qualified: r.get(4).map_err(err)?,
                signature: r.get(5).map_err(err)?,
                start_line: r.get(6).map_err(err)?,
                end_line: r.get(7).map_err(err)?,
                exported: r.get::<_, i64>(8).map_err(err)? != 0,
                score: 0.0,
                covered: 0.0,
            };
            if !under(&hit.path, path) {
                continue;
            }
            let field = |i: usize| -> Result<HashSet<String>, String> {
                let text: String = r.get(i).map_err(err)?;
                Ok(text
                    .split(' ')
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .collect())
            };
            let (owner, doc, body, place) = (field(9)?, field(10)?, field(11)?, field(12)?);
            let own: HashSet<String> = terms(&hit.name).into_iter().collect();
            let strength = |t: &str| -> f64 {
                let mut best: f64 = 0.0;
                let mut sum = 0.0;
                for (set, w) in [
                    (&own, 3.0),
                    (&doc, 2.2),
                    (&owner, 1.5),
                    (&place, 1.3),
                    (&body, 0.9),
                ] {
                    if set.contains(t) {
                        best = best.max(w);
                        sum += w;
                    }
                }
                best + 0.2 * (sum - best)
            };
            let (mut score, mut covered, mut named) = (0.0, 0.0, 0usize);
            let mut direct_hit = false;
            for ((c, _), w) in exprs.iter().zip(&weights) {
                let direct = strength(&c.stem);
                let near = c.alike.iter().map(|a| strength(a)).fold(0.0, f64::max) * 0.6;
                let s = direct.max(near);
                if s > 0.0 {
                    score += s * w;
                    covered += if direct > 0.0 { *w } else { w * 0.8 };
                }
                let speaks = |t: &String| own.contains(t) || doc.contains(t);
                direct_hit |= speaks(&c.stem) || c.alike.iter().any(speaks);
                if own.contains(&c.stem) || c.alike.iter().any(|a| own.contains(a)) {
                    named += 1;
                }
            }
            if score == 0.0 {
                continue;
            }
            hit.covered = covered / whole;
            if !direct_hit {
                // Only the path or the body speaks for it.
                score *= 0.6;
            }
            score *= 0.4 + hit.covered * hit.covered;
            if !own.is_empty() {
                score *= 1.0 + 0.25 * named as f64 / own.len() as f64;
            }
            if hit.name.eq_ignore_ascii_case(exact) || hit.qualified == exact {
                score *= 1.5;
            }
            score *= match hit.kind.as_str() {
                "impl" => 0.6,
                "field" | "const" | "variable" => 0.85,
                "module" | "namespace" => 0.8,
                _ => 1.0,
            };
            if hit.exported {
                score *= 1.1;
            }
            if !wants_tests && is_test(&hit.path, &hit.qualified) {
                score *= 0.6;
            }
            hit.score = score;
            found.push(hit);
        }
    }
    Ok(merge(found))
}

/// Best first, a few per file, without weak leftovers.
pub fn merge(mut found: Vec<Found>) -> Vec<Found> {
    found.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(a.path.cmp(&b.path))
            .then(a.start_line.cmp(&b.start_line))
    });
    let top = found.first().map_or(0.0, |f| f.score);
    let mut per_file: HashMap<String, usize> = HashMap::new();
    found.retain(|f| {
        let n = per_file.entry(f.path.clone()).or_default();
        *n += 1;
        *n <= PER_FILE && f.score >= top * 0.3
    });
    found
}

/// The first sentence or so of a symbol's doc comment, read from disk.
pub fn summary(root: &Path, hit: &Found) -> String {
    let file = root.join(&hit.path);
    let (Some(lang), Ok(src)) = (Lang::from_path(&file), std::fs::read_to_string(&file)) else {
        return String::new();
    };
    let lines: Vec<&str> = src.lines().collect();
    let doc = extract::doc_comment(
        &lines,
        lang,
        &hit.kind,
        hit.start_line as usize,
        hit.end_line as usize,
    );
    if doc.chars().count() > 140 {
        let cut: String = doc.chars().take(140).collect();
        format!("{}...", cut.trim_end())
    } else {
        doc
    }
}

/// Lowercase pieces a plain scan looks for before the index is built.
pub fn scan_words(query: &str) -> Vec<Vec<String>> {
    concepts(query)
        .into_iter()
        .map(|c| {
            let mut list = vec![c.stem.clone()];
            if c.stem.ends_with('i') {
                list.push(c.word.clone());
                list.push(format!("{}y", &c.stem[..c.stem.len() - 1]));
            }
            list.extend(c.alike.into_iter().filter(|a| a.len() >= 4));
            list
        })
        .collect()
}
