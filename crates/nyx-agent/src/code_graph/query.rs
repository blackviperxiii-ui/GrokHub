//! Lookup, callers, callees, blast radius, snippets, and output budget.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use rusqlite::Connection;

use super::sync::SyncStats;

const CEILING: usize = 20_000;
const GREP_BYTES: usize = 40_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExploreMode {
    Auto,
    Symbol,
    Callers,
    Callees,
    Impact,
    Outline,
}

impl ExploreMode {
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "symbol" => Self::Symbol,
            "callers" => Self::Callers,
            "callees" => Self::Callees,
            "impact" => Self::Impact,
            "outline" => Self::Outline,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExploreRequest {
    pub query: String,
    pub mode: ExploreMode,
    pub path: Option<String>,
    pub depth: u8,
    pub include_source: bool,
    pub max_chars: Option<usize>,
}

impl Default for ExploreRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            mode: ExploreMode::Auto,
            path: None,
            depth: 2,
            include_source: true,
            max_chars: None,
        }
    }
}

#[derive(Clone)]
struct Hit {
    id: i64,
    path: String,
    kind: String,
    name: String,
    qualified: String,
    signature: String,
    start_line: i64,
    end_line: i64,
    exported: bool,
    callers: i64,
}

pub fn render(
    conn: &Connection,
    workspace: &Path,
    req: &ExploreRequest,
    stats: &SyncStats,
) -> Result<String, String> {
    let budget = budget_chars(stats.files, req.max_chars);
    let match_cap = match_cap(stats.files);
    let snippet_lines = snippet_cap(stats.files);
    let mut out = String::new();

    if stats.indexed + stats.changed + stats.removed > 0 {
        out.push_str(&format!(
            "Sync: indexed {}, changed {}, removed {}\n",
            stats.indexed, stats.changed, stats.removed
        ));
    }
    if stats.capped {
        out.push_str(&format!(
            "Sync: truncated to {} of {} files, ranked by focus, modification time, and Git history.\n",
            stats.files, stats.total_files
        ));
    }

    if req.mode == ExploreMode::Outline {
        return outline(conn, req, budget, &mut out);
    }

    let mut hits = lookup(conn, &req.query, req.path.as_deref())?;
    if hits.is_empty() {
        out.push_str(&format!(
            "No symbol matched `{}`. Try grep with that query.\n",
            req.query.trim()
        ));
        return Ok(clip(out, budget));
    }
    hits.sort_by(|a, b| {
        b.exported
            .cmp(&a.exported)
            .then(b.callers.cmp(&a.callers))
            .then(a.path.cmp(&b.path))
            .then(a.start_line.cmp(&b.start_line))
    });

    out.push_str("Matches:\n");
    let extra = hits.len().saturating_sub(match_cap);
    for hit in hits.iter().take(match_cap) {
        out.push_str(&format!(
            "{}:{}-{}  {}  {}  {}\n",
            hit.path, hit.start_line, hit.end_line, hit.kind, hit.qualified, hit.signature
        ));
    }
    if extra > 0 {
        out.push_str(&format!("... truncated: {extra} more; narrow with path=\n"));
    }
    if hits.len() > 1 {
        out.push_str(&format!(
            "Ambiguous: {} other definition(s) share this name.\n",
            hits.len() - 1
        ));
    }

    let best = &hits[0];
    let mode = req.mode;
    if matches!(mode, ExploreMode::Auto | ExploreMode::Symbol) && req.include_source {
        if let Some(snip) = snippet(workspace, best, snippet_lines) {
            out.push_str("Definition:\n");
            out.push_str(&snip);
        }
    }
    if matches!(mode, ExploreMode::Auto | ExploreMode::Callers) {
        let block = callers(conn, workspace, best.id)?;
        if !block.is_empty() {
            out.push_str("Callers:\n");
            out.push_str(&block);
        }
    }
    if matches!(mode, ExploreMode::Auto | ExploreMode::Callees) {
        let block = callees(conn, best.id)?;
        if !block.is_empty() {
            out.push_str("Callees:\n");
            out.push_str(&block);
        }
    }
    if matches!(mode, ExploreMode::Auto | ExploreMode::Impact) {
        let depth = req.depth.clamp(1, 3);
        let block = impact(conn, best.id, depth)?;
        if !block.is_empty() {
            out.push_str("Impact:\n");
            out.push_str(&block);
        }
    }
    if matches!(mode, ExploreMode::Auto | ExploreMode::Symbol) {
        let block = imports_extends(conn, best.id)?;
        if !block.is_empty() {
            out.push_str("Imports/Extends:\n");
            out.push_str(&block);
        }
    }
    Ok(clip(out, budget))
}

fn lookup(conn: &Connection, query: &str, path: Option<&str>) -> Result<Vec<Hit>, String> {
    let q = query.trim();
    let mut hits = lookup_exact(conn, q)?;
    if hits.is_empty() {
        hits = lookup_fts(conn, q)?;
    }
    if let Some(p) = path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = p.replace('\\', "/");
        hits.retain(|h| {
            h.path == p || h.path.starts_with(&format!("{p}/")) || h.path.starts_with(&p)
        });
    }
    Ok(hits)
}

fn lookup_exact(conn: &Connection, q: &str) -> Result<Vec<Hit>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.id, f.path, s.kind, s.name, s.qualified, s.signature, s.start_line, s.end_line, s.exported,
                    (SELECT count(*) FROM edges e WHERE e.dst_symbol = s.id AND e.kind = 'calls')
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 OR s.qualified = ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([q], row_hit).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn lookup_fts(conn: &Connection, q: &str) -> Result<Vec<Hit>, String> {
    let terms: Vec<String> = q
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 2)
        .map(|t| format!("\"{t}\""))
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let match_q = terms.join(" ");
    let mut stmt = conn
        .prepare(
            "SELECT s.id, f.path, s.kind, s.name, s.qualified, s.signature, s.start_line, s.end_line, s.exported,
                    (SELECT count(*) FROM edges e WHERE e.dst_symbol = s.id AND e.kind = 'calls')
             FROM symbols_fts
             JOIN symbols s ON s.id = symbols_fts.rowid
             JOIN files f ON f.id = s.file_id
             WHERE symbols_fts MATCH ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([&match_q], row_hit)
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn row_hit(r: &rusqlite::Row<'_>) -> rusqlite::Result<Hit> {
    Ok(Hit {
        id: r.get(0)?,
        path: r.get(1)?,
        kind: r.get(2)?,
        name: r.get(3)?,
        qualified: r.get(4)?,
        signature: r.get(5)?,
        start_line: r.get(6)?,
        end_line: r.get(7)?,
        exported: r.get::<_, i64>(8)? != 0,
        callers: r.get(9)?,
    })
}

fn snippet(workspace: &Path, hit: &Hit, max_lines: usize) -> Option<String> {
    let src = std::fs::read_to_string(workspace.join(&hit.path)).ok()?;
    let lines: Vec<&str> = src.lines().collect();
    let start = (hit.start_line as usize).saturating_sub(1);
    let end = (hit.end_line as usize).min(lines.len());
    if start >= lines.len() {
        return None;
    }
    let mut out = String::new();
    let cap_end = (start + max_lines).min(end).min(start + 60);
    for (i, line) in lines.iter().enumerate().take(cap_end).skip(start) {
        out.push_str(&format!("{:>4}| {}\n", i + 1, line));
    }
    let _ = hit.name;
    Some(out)
}

fn callers(conn: &Connection, workspace: &Path, id: i64) -> Result<String, String> {
    let mut stmt = conn
        .prepare(
            "SELECT f.path, e.line, COALESCE(s.qualified, ''), e.src_file
             FROM edges e
             JOIN files f ON f.id = e.src_file
             LEFT JOIN symbols s ON s.id = e.src_symbol
             WHERE e.dst_symbol = ?1 AND e.kind = 'calls'
             ORDER BY f.path, e.line",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = String::new();
    for row in rows {
        let (path, line, enclosing) = row.map_err(|e| e.to_string())?;
        let src_line = read_line(workspace, &path, line as usize).unwrap_or_default();
        let who = if enclosing.is_empty() {
            path.clone()
        } else {
            enclosing
        };
        out.push_str(&format!("{path}:{line}  {who}  {src_line}\n"));
    }
    Ok(out)
}

fn callees(conn: &Connection, id: i64) -> Result<String, String> {
    let mut stmt = conn
        .prepare(
            "SELECT COALESCE(f.path, ''), COALESCE(s.start_line, 0), e.dst_name, COALESCE(s.qualified, e.dst_name)
             FROM edges e
             LEFT JOIN symbols s ON s.id = e.dst_symbol
             LEFT JOIN files f ON f.id = s.file_id
             WHERE e.src_symbol = ?1 AND e.kind = 'calls'
             ORDER BY e.line",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = String::new();
    let mut seen = HashSet::new();
    for row in rows {
        let (path, start, name, qualified) = row.map_err(|e| e.to_string())?;
        if !seen.insert(qualified.clone()) {
            continue;
        }
        if path.is_empty() {
            out.push_str(&format!("{name}\n"));
        } else {
            out.push_str(&format!("{path}:{start}  {qualified}\n"));
        }
    }
    Ok(out)
}

fn impact(conn: &Connection, id: i64, depth: u8) -> Result<String, String> {
    let mut frontier = vec![id];
    let mut seen = HashSet::from([id]);
    let mut by_file: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..depth {
        let mut next = Vec::new();
        for cur in &frontier {
            let mut stmt = conn
                .prepare(
                    "SELECT e.src_symbol, f.path
                     FROM edges e JOIN files f ON f.id = e.src_file
                     WHERE e.dst_symbol = ?1 AND e.kind IN ('calls','imports')",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([*cur], |r| {
                    Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (src, path) = row.map_err(|e| e.to_string())?;
                *by_file.entry(path).or_insert(0) += 1;
                if let Some(sid) = src
                    && seen.insert(sid)
                {
                    next.push(sid);
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    let mut out = String::new();
    for (path, n) in by_file {
        out.push_str(&format!("{path}  {n}\n"));
    }
    Ok(out)
}

fn imports_extends(conn: &Connection, id: i64) -> Result<String, String> {
    let mut stmt = conn
        .prepare(
            "SELECT kind, dst_name FROM edges
             WHERE src_symbol = ?1 AND kind IN ('imports','extends')
             ORDER BY kind, dst_name",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut out = String::new();
    for row in rows {
        let (kind, name) = row.map_err(|e| e.to_string())?;
        out.push_str(&format!("{kind}  {name}\n"));
    }
    Ok(out)
}

fn outline(
    conn: &Connection,
    req: &ExploreRequest,
    budget: usize,
    out: &mut String,
) -> Result<String, String> {
    let path = req
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(req.query.trim());
    let mut stmt = conn
        .prepare(
            "SELECT f.path, s.start_line, s.end_line, s.kind, s.qualified, s.signature
             FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE f.path = ?1 OR f.path LIKE ?2
             ORDER BY f.path, s.start_line",
        )
        .map_err(|e| e.to_string())?;
    let like = format!("{}/%", path.trim_end_matches('/'));
    let rows = stmt
        .query_map(rusqlite::params![path, like], |r| {
            Ok(format!(
                "{}:{}-{}  {}  {}  {}\n",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut n = 0usize;
    out.push_str("Matches:\n");
    for row in rows {
        out.push_str(&row.map_err(|e| e.to_string())?);
        n += 1;
    }
    if n == 0 {
        out.push_str(&format!(
            "No symbol matched `{}`. Try grep with that query.\n",
            req.query.trim()
        ));
    }
    Ok(clip(out.clone(), budget))
}

fn read_line(workspace: &Path, rel: &str, line: usize) -> Option<String> {
    let src = std::fs::read_to_string(workspace.join(rel)).ok()?;
    src.lines()
        .nth(line.saturating_sub(1))
        .map(|s| s.trim().to_string())
}

pub fn budget_chars(files: usize, max_chars: Option<usize>) -> usize {
    let tier = if files < 50 {
        4_000
    } else if files < 300 {
        8_000
    } else if files < 2_000 {
        14_000
    } else {
        20_000
    };
    let ceiling = crate::tools::output_budget::current_chars()
        .min(CEILING)
        .min(GREP_BYTES);
    let mut budget = tier.min(ceiling);
    if let Some(n) = max_chars {
        budget = budget.min(n);
    }
    budget
}

fn match_cap(files: usize) -> usize {
    if files < 50 {
        5
    } else if files < 300 {
        10
    } else if files < 2_000 {
        15
    } else {
        20
    }
}

fn snippet_cap(files: usize) -> usize {
    if files < 50 {
        25
    } else if files < 300 {
        40
    } else {
        60
    }
}

fn clip(mut text: String, budget: usize) -> String {
    if text.len() <= budget {
        return text;
    }
    let marker = "... truncated: more; narrow with path=\n";
    let keep = floor_char_boundary(&text, budget.saturating_sub(marker.len()));
    text.truncate(keep);
    if let Some(i) = text.rfind('\n') {
        text.truncate(i + 1);
    }
    text.push_str(marker);
    if text.len() > budget {
        let end = floor_char_boundary(&text, budget);
        text.truncate(end);
    }
    text
}

fn floor_char_boundary(text: &str, mut idx: usize) -> usize {
    if idx >= text.len() {
        return text.len();
    }
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}
