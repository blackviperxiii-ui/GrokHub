//! Heuristic name resolution: same file, then import, then unique workspace hit.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection};

use super::extract::{ExtractedEdge, ExtractedFile, ExtractedSymbol};

#[derive(Clone)]
struct Sym {
    id: i64,
    file_id: i64,
    name: String,
    kind: String,
}

/// local name, original name, import path
type ImportBind = (String, String, String);

/// Files and symbol names affected by one sync.
#[derive(Default)]
pub struct Changes {
    pub files: HashSet<i64>,
    pub names: HashSet<String>,
    pub added_or_removed: Vec<String>,
}

#[derive(Clone)]
struct Edge {
    id: i64,
    src_file: i64,
    src_symbol: Option<i64>,
    dst_name: String,
    kind: String,
    dst_symbol: Option<i64>,
    soft: bool,
}

const EDGE_SELECT: &str =
    "SELECT id, src_file, src_symbol, dst_name, kind, dst_symbol, soft FROM edges";

fn edge_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Edge> {
    Ok(Edge {
        id: r.get(0)?,
        src_file: r.get(1)?,
        src_symbol: r.get(2)?,
        dst_name: r.get(3)?,
        kind: r.get(4)?,
        dst_symbol: r.get(5)?,
        soft: r.get::<_, i64>(6)? != 0,
    })
}

#[cfg(test)]
pub fn resolve_all(conn: &Connection) -> Result<(), String> {
    resolve_all_until(conn, &|| false).map(|_| ())
}

/// How many edge updates one transaction of a full resolution writes.
const UPDATE_BATCH: usize = 20_000;

/// Resolve every edge, writing in batches. `false` when `stop` ended it
/// early; running it again finishes the rest.
pub fn resolve_all_until(conn: &Connection, stop: &dyn Fn() -> bool) -> Result<bool, String> {
    let mut stmt = conn.prepare(EDGE_SELECT).map_err(err)?;
    let edges = stmt
        .query_map([], edge_row)
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    drop(stmt);
    let imports = load_imports(conn)?;
    let symbols = load_symbols(conn)?;
    let updates = plan(conn, &edges, &symbols, &imports)?;
    drop(edges);
    let mut update = conn
        .prepare("UPDATE edges SET dst_symbol = ?1, soft = ?2 WHERE id = ?3")
        .map_err(err)?;
    for batch in updates.chunks(UPDATE_BATCH) {
        if stop() {
            return Ok(false);
        }
        // Inside a caller's transaction the batch joins it.
        let tx = if conn.is_autocommit() {
            Some(conn.unchecked_transaction().map_err(err)?)
        } else {
            None
        };
        for (id, target, soft) in batch {
            update
                .execute(params![target, i64::from(*soft), id])
                .map_err(err)?;
        }
        if let Some(tx) = tx {
            tx.commit().map_err(err)?;
        }
    }
    Ok(!stop())
}

/// Resolve the edges into and out of the symbols called `name`, and out of
/// the symbols that call them, so one question has an answer while the
/// rest of the graph waits for [`resolve_all_until`].
pub fn resolve_around(conn: &Connection, name: &str) -> Result<(), String> {
    let mut changes = Changes::default();
    changes.names.insert(name.to_string());
    let mut stmt = conn
        .prepare(
            "SELECT file_id FROM (SELECT DISTINCT file_id FROM symbols WHERE name = ?1 LIMIT 20)
             UNION SELECT src_file FROM (SELECT DISTINCT src_file FROM edges
               WHERE dst_name = ?1 AND kind = 'calls' LIMIT 20)",
        )
        .map_err(err)?;
    for file in stmt
        .query_map([name], |r| r.get::<_, i64>(0))
        .map_err(err)?
    {
        changes.files.insert(file.map_err(err)?);
    }
    let tx = conn.unchecked_transaction().map_err(err)?;
    resolve_changed(&tx, &changes)?;
    tx.commit().map_err(err)
}

/// Re-resolve outgoing edges of changed files and incoming edges that may
/// refer to symbols or paths that were added, changed, or removed.
pub fn resolve_changed(conn: &Connection, changes: &Changes) -> Result<(), String> {
    if changes.files.is_empty() && changes.names.is_empty() && changes.added_or_removed.is_empty() {
        return Ok(());
    }
    let imports = load_imports(conn)?;
    let mut edges: HashMap<i64, Edge> = HashMap::new();

    {
        let mut by_file = conn
            .prepare(&format!("{EDGE_SELECT} WHERE src_file = ?1"))
            .map_err(err)?;
        for file in &changes.files {
            for e in by_file.query_map([file], edge_row).map_err(err)? {
                let e = e.map_err(err)?;
                edges.insert(e.id, e);
            }
        }

        let mut by_name = conn
            .prepare(&format!(
                "{EDGE_SELECT} WHERE dst_name = ?1 AND kind != 'contains'"
            ))
            .map_err(err)?;
        for name in &changes.names {
            for e in by_name.query_map([name], edge_row).map_err(err)? {
                let e = e.map_err(err)?;
                edges.insert(e.id, e);
            }
        }

        let mut modules: HashSet<String> = HashSet::new();
        let mut root_index = false;
        for path in &changes.added_or_removed {
            let p = Path::new(path);
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                modules.extend(tokens(stem));
                if matches!(stem, "index" | "mod" | "__init__") {
                    match p
                        .parent()
                        .and_then(|d| d.file_name())
                        .and_then(|s| s.to_str())
                    {
                        Some(parent) => modules.extend(tokens(parent)),
                        None => root_index = true,
                    }
                }
            }
        }

        let mut by_file_name = conn
            .prepare(&format!(
                "{EDGE_SELECT} WHERE src_file = ?1 AND dst_name = ?2 AND kind != 'contains'"
            ))
            .map_err(err)?;
        for (src_file, imps) in &imports {
            if changes.files.contains(src_file) {
                continue;
            }
            for (local, orig, path) in imps {
                let path_changed = !changes.added_or_removed.is_empty()
                    && (root_index || tokens(path).iter().any(|t| modules.contains(t)));
                if changes.names.contains(orig) || path_changed {
                    for e in by_file_name
                        .query_map(params![src_file, local], edge_row)
                        .map_err(err)?
                    {
                        let e = e.map_err(err)?;
                        edges.insert(e.id, e);
                    }
                }
            }
        }
    }

    if edges.is_empty() {
        return Ok(());
    }
    let edges: Vec<Edge> = edges.into_values().collect();

    let mut needed: HashSet<&str> = HashSet::new();
    for e in &edges {
        if e.kind != "contains" {
            needed.insert(e.dst_name.as_str());
            if let Some(imps) = imports.get(&e.src_file) {
                for (local, orig, _) in imps {
                    if local == &e.dst_name {
                        needed.insert(orig.as_str());
                    }
                }
            }
        }
    }
    // Load in row order so ties between duplicate symbols keep the same result.
    let mut symbols: Vec<Sym> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, file_id, name, kind FROM symbols WHERE name = ?1")
            .map_err(err)?;
        for name in needed {
            for s in stmt.query_map([name], sym_row).map_err(err)? {
                symbols.push(s.map_err(err)?);
            }
        }
        let mut stmt = conn
            .prepare("SELECT id, file_id, name, kind FROM symbols WHERE file_id = ?1")
            .map_err(err)?;
        let mut seen: HashSet<i64> = symbols.iter().map(|s| s.id).collect();
        for file in &changes.files {
            for s in stmt.query_map([file], sym_row).map_err(err)? {
                let s = s.map_err(err)?;
                if seen.insert(s.id) {
                    symbols.push(s);
                }
            }
        }
    }
    symbols.sort_by_key(|s| s.id);
    resolve_edges(conn, edges, symbols, &imports)
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

type Target = Option<(i64, bool)>;

fn resolve_edges(
    conn: &Connection,
    edges: Vec<Edge>,
    symbols: Vec<Sym>,
    imports: &HashMap<i64, Vec<ImportBind>>,
) -> Result<(), String> {
    let mut update = conn
        .prepare("UPDATE edges SET dst_symbol = ?1, soft = ?2 WHERE id = ?3")
        .map_err(err)?;
    for (id, target, soft) in plan(conn, &edges, &symbols, imports)? {
        update
            .execute(params![target, i64::from(soft), id])
            .map_err(err)?;
    }
    Ok(())
}

/// The edges whose target changes: edge id, new target, soft match.
type Update = (i64, Option<i64>, bool);

fn plan(
    conn: &Connection,
    edges: &[Edge],
    symbols: &[Sym],
    imports: &HashMap<i64, Vec<ImportBind>>,
) -> Result<Vec<Update>, String> {
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_file_name: HashMap<(i64, &str), Vec<usize>> = HashMap::new();
    for (i, s) in symbols.iter().enumerate() {
        by_name.entry(&s.name).or_default().push(i);
        by_file_name
            .entry((s.file_id, &s.name))
            .or_default()
            .push(i);
    }
    let files = Files::new(load_files(conn)?);
    let parents = if edges.iter().any(|e| e.kind == "contains") {
        load_parents(conn)?
    } else {
        HashMap::new()
    };
    let mut resolver = Resolver {
        symbols,
        by_name,
        by_file_name,
        files,
        imports,
        mapped: HashMap::new(),
        shared: HashMap::new(),
    };
    let mut memo: HashMap<(i64, &str, &str), Target> = HashMap::new();
    let mut updates = Vec::new();

    for e in edges {
        if e.kind == "contains" {
            let child = resolver
                .by_file_name
                .get(&(e.src_file, e.dst_name.as_str()))
                .and_then(|idxs| {
                    idxs.iter()
                        .map(|&i| &symbols[i])
                        .find(|s| parents.get(&s.id).copied().flatten() == e.src_symbol)
                });
            if let Some(child) = child
                && (e.dst_symbol != Some(child.id) || e.soft)
            {
                updates.push((e.id, Some(child.id), false));
            }
            continue;
        }
        let key = (e.src_file, e.dst_name.as_str(), e.kind.as_str());
        let found = match memo.get(&key) {
            Some(found) => *found,
            None => {
                let found = resolver.pick(&e.dst_name, &e.kind, e.src_file);
                memo.insert(key, found);
                found
            }
        };
        let (target, soft) = match found {
            Some((id, soft)) => (Some(id), soft),
            None => (None, false),
        };
        if target != e.dst_symbol || soft != e.soft {
            updates.push((e.id, target, soft));
        }
    }
    Ok(updates)
}

fn err(e: rusqlite::Error) -> String {
    e.to_string()
}

/// File paths indexed by full path and by every path suffix.
struct Files {
    by_id: HashMap<i64, String>,
    exact: HashMap<String, i64>,
    suffixes: HashMap<String, i64>,
    /// File id -> a number shared by the files in the same folder.
    dirs: HashMap<i64, usize>,
}

impl Files {
    fn new(by_id: HashMap<i64, String>) -> Self {
        let mut exact = HashMap::new();
        let mut suffixes: HashMap<String, i64> = HashMap::new();
        let mut dirs = HashMap::new();
        let mut dir_ids: HashMap<&str, usize> = HashMap::new();
        for (&id, path) in &by_id {
            exact.insert(path.clone(), id);
            let next = dir_ids.len();
            dirs.insert(id, *dir_ids.entry(parent_dir(path)).or_insert(next));
            for (idx, _) in path.match_indices('/') {
                let suffix = &path[idx + 1..];
                match suffixes.get(suffix) {
                    Some(&other) => {
                        let old = &by_id[&other];
                        if (path.len(), path.as_str(), id) < (old.len(), old.as_str(), other) {
                            suffixes.insert(suffix.to_string(), id);
                        }
                    }
                    None => {
                        suffixes.insert(suffix.to_string(), id);
                    }
                }
            }
        }
        Self {
            by_id,
            exact,
            suffixes,
            dirs,
        }
    }

    fn get(&self, id: &i64) -> Option<&String> {
        self.by_id.get(id)
    }
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

/// How many symbols of one name there are, and which fit an edge kind.
#[derive(Default, Clone, Copy)]
struct Tally {
    all: usize,
    first: i64,
    fitted: usize,
    first_fitted: i64,
}

impl Tally {
    fn add(&mut self, sym: &Sym, kind: &str) {
        if self.all == 0 {
            self.first = sym.id;
        }
        self.all += 1;
        if kind_fits(&sym.kind, kind) {
            if self.fitted == 0 {
                self.first_fitted = sym.id;
            }
            self.fitted += 1;
        }
    }

    fn only(&self) -> Option<i64> {
        if self.all == 1 {
            Some(self.first)
        } else if self.fitted == 1 {
            Some(self.first_fitted)
        } else {
            None
        }
    }
}

/// A name several symbols share, tallied once per edge kind.
enum Shared {
    One(i64),
    ByDir(HashMap<usize, Tally>),
}

struct Resolver<'a> {
    symbols: &'a [Sym],
    by_name: HashMap<&'a str, Vec<usize>>,
    by_file_name: HashMap<(i64, &'a str), Vec<usize>>,
    files: Files,
    imports: &'a HashMap<i64, Vec<ImportBind>>,
    /// (importing file, import path) -> the file it names.
    mapped: HashMap<(i64, &'a str), Option<i64>>,
    shared: HashMap<(&'a str, u8), Shared>,
}

impl<'a> Resolver<'a> {
    fn pick(&mut self, dst_name: &str, kind: &str, src_file: i64) -> Target {
        let symbols = self.symbols;
        if let Some(idxs) = self.by_file_name.get(&(src_file, dst_name))
            && let Some(id) = best_kind(idxs, symbols, kind)
        {
            return Some((id, false));
        }
        let imports = self.imports;
        if let Some(imps) = imports.get(&src_file) {
            for (local, orig, path) in imps {
                if local != dst_name {
                    continue;
                }
                let files = &self.files;
                let mapped = *self
                    .mapped
                    .entry((src_file, path))
                    .or_insert_with(|| map_import(src_file, path, files));
                if let Some(file_id) = mapped
                    && let Some(idxs) = self.by_file_name.get(&(file_id, orig.as_str()))
                    && let Some(id) = best_kind(idxs, symbols, kind)
                {
                    return Some((id, false));
                }
            }
        }
        // Generic references need a local definition or an explicit import.
        // Calls and type relationships may still use a unique workspace match
        // or a same-directory soft match when multiple files define the name.
        if kind == "references" {
            return None;
        }
        let (&name, idxs) = self.by_name.get_key_value(dst_name)?;
        if idxs.len() == 1 {
            return Some((symbols[idxs[0]].id, false));
        }
        let class = match kind {
            "calls" => 0,
            "extends" => 1,
            _ => 2,
        };
        let files = &self.files;
        let shared = self.shared.entry((name, class)).or_insert_with(|| {
            let mut tally = Tally::default();
            for &i in idxs {
                tally.add(&symbols[i], kind);
            }
            if tally.fitted == 1 {
                return Shared::One(tally.first_fitted);
            }
            let mut by_dir: HashMap<usize, Tally> = HashMap::new();
            for &i in idxs {
                if let Some(&dir) = files.dirs.get(&symbols[i].file_id) {
                    by_dir.entry(dir).or_default().add(&symbols[i], kind);
                }
            }
            by_dir.retain(|_, t| t.only().is_some());
            Shared::ByDir(by_dir)
        });
        match shared {
            Shared::One(id) => Some((*id, false)),
            Shared::ByDir(by_dir) => {
                let dir = files.dirs.get(&src_file)?;
                by_dir.get(dir)?.only().map(|id| (id, true))
            }
        }
    }
}

fn best_kind(idxs: &[usize], symbols: &[Sym], kind: &str) -> Option<i64> {
    let first = *idxs.first()?;
    let best = idxs
        .iter()
        .copied()
        .find(|&i| kind_fits(&symbols[i].kind, kind))
        .unwrap_or(first);
    Some(symbols[best].id)
}

/// What a file's own symbols settle about its edges before the rest of
/// the graph is known.
pub struct Local<'a> {
    by_name: HashMap<&'a str, Vec<usize>>,
    imported: HashSet<&'a str>,
    symbols: &'a [ExtractedSymbol],
}

impl<'a> Local<'a> {
    pub fn new(file: &'a ExtractedFile) -> Self {
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, s) in file.symbols.iter().enumerate() {
            by_name.entry(&s.name).or_default().push(i);
        }
        let imported = file
            .edges
            .iter()
            .filter(|e| e.kind == "imports")
            .map(|e| e.dst_name.as_str())
            .collect();
        Self {
            by_name,
            imported,
            symbols: &file.symbols,
        }
    }

    /// A reference to a name the file neither defines nor imports can
    /// never resolve, whatever else the workspace holds.
    pub fn keeps(&self, edge: &ExtractedEdge) -> bool {
        edge.kind != "references"
            || self.by_name.contains_key(edge.dst_name.as_str())
            || self.imported.contains(edge.dst_name.as_str())
    }

    /// The symbol in the same file that resolution picks for `edge`.
    pub fn target(&self, edge: &ExtractedEdge) -> Option<usize> {
        let idxs = self.by_name.get(edge.dst_name.as_str())?;
        if edge.kind == "contains" {
            return idxs
                .iter()
                .copied()
                .find(|&i| self.symbols[i].parent == edge.src_symbol);
        }
        idxs.iter()
            .copied()
            .find(|&i| kind_fits(&self.symbols[i].kind, edge.kind))
            .or(idxs.first().copied())
    }
}

fn kind_fits(sym_kind: &str, edge_kind: &str) -> bool {
    match edge_kind {
        "calls" => matches!(sym_kind, "function" | "method"),
        "extends" => matches!(
            sym_kind,
            "trait" | "class" | "interface" | "struct" | "type"
        ),
        _ => true,
    }
}

fn map_import(src_file: i64, import_path: &str, files: &Files) -> Option<i64> {
    let src = files.get(&src_file)?;
    let cleaned = import_path
        .trim()
        .trim_start_matches("use ")
        .trim_end_matches(';')
        .trim();
    if cleaned.starts_with('.') {
        let dir = Path::new(src).parent().unwrap_or(Path::new(""));
        let joined = dir.join(cleaned);
        let norm = normalize_rel(&joined.to_string_lossy());
        return find_path(&norm, files);
    }
    if cleaned.contains("crate::") || cleaned.starts_with("crate") {
        let rest = cleaned.trim_start_matches("crate::").replace("::", "/");
        let rest = rest
            .split('{')
            .next()
            .unwrap_or(&rest)
            .trim_end_matches('/');
        // Drop the final imported item so crate::lib_a::target maps to lib_a.
        if let Some(id) = find_mod(rest, files) {
            return Some(id);
        }
        if let Some((parent, _)) = rest.rsplit_once('/') {
            return find_mod(parent, files);
        }
        return None;
    }
    if cleaned.contains("super::") {
        let dir = Path::new(src)
            .parent()
            .and_then(|p| p.parent())
            .unwrap_or(Path::new(""));
        let rest = cleaned
            .split("super::")
            .nth(1)
            .unwrap_or("")
            .replace("::", "/");
        let rest = rest.split('{').next().unwrap_or(&rest);
        let joined = dir.join(rest);
        let norm = normalize_rel(&joined.to_string_lossy());
        if let Some(id) = find_path(&norm, files) {
            return Some(id);
        }
        if let Some((parent, _)) = norm.rsplit_once('/') {
            return find_path(parent, files);
        }
        return None;
    }
    if cleaned.contains("from ") || (cleaned.contains('.') && !cleaned.contains('/')) {
        let dotted = cleaned
            .trim_start_matches("from ")
            .split(" import")
            .next()
            .unwrap_or(cleaned)
            .trim()
            .replace('.', "/");
        if let Some(id) = find_mod(&dotted, files) {
            return Some(id);
        }
    }
    let last = cleaned
        .rsplit([':', '/', '.'])
        .find(|s| !s.is_empty() && *s != "*")
        .unwrap_or(cleaned);
    find_mod(last, files)
}

fn normalize_rel(path: &str) -> String {
    let mut parts = Vec::new();
    let normalized = path.replace('\\', "/");
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            parts.pop();
            continue;
        }
        parts.push(part);
    }
    parts.join("/")
}

const PATH_ENDS: &[&str] = &[
    "",
    ".rs",
    ".ts",
    ".tsx",
    ".js",
    ".jsx",
    ".py",
    ".go",
    ".java",
    ".c",
    ".h",
    ".cpp",
    ".hpp",
    ".cs",
    ".rb",
    ".php",
    ".sh",
    "/mod.rs",
    "/index.ts",
    "/index.tsx",
    "/index.js",
    "/__init__.py",
];

fn find_path(norm: &str, files: &Files) -> Option<i64> {
    let stem = norm.trim_end_matches('/').trim_start_matches("./");
    let mut exact = Vec::new();
    let mut suffixed = Vec::new();
    let mut candidate = String::with_capacity(stem.len() + 16);
    let mut look = |start: &str, end: &str| {
        candidate.clear();
        candidate.push_str(start);
        candidate.push_str(stem);
        candidate.push_str(end);
        exact.extend(files.exact.get(candidate.as_str()).copied());
        suffixed.extend(files.suffixes.get(candidate.as_str()).copied());
    };
    for end in PATH_ENDS {
        look("", end);
    }
    look("src/", ".rs");
    look("src/", "/mod.rs");
    let exact = exact
        .into_iter()
        .min_by(|&a, &b| files.by_id[&a].cmp(&files.by_id[&b]).then(a.cmp(&b)));
    if exact.is_some() {
        return exact;
    }
    suffixed.into_iter().min_by(|&a, &b| {
        let (pa, pb) = (&files.by_id[&a], &files.by_id[&b]);
        pa.len()
            .cmp(&pb.len())
            .then_with(|| pa.cmp(pb))
            .then(a.cmp(&b))
    })
}

fn find_mod(rest: &str, files: &Files) -> Option<i64> {
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return None;
    }
    find_path(rest, files)
}

fn sym_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Sym> {
    Ok(Sym {
        id: r.get(0)?,
        file_id: r.get(1)?,
        name: r.get(2)?,
        kind: r.get(3)?,
    })
}

fn load_symbols(conn: &Connection) -> Result<Vec<Sym>, String> {
    let mut stmt = conn
        .prepare("SELECT id, file_id, name, kind FROM symbols")
        .map_err(err)?;
    let rows = stmt.query_map([], sym_row).map_err(err)?;
    rows.collect::<Result<_, _>>().map_err(err)
}

fn load_files(conn: &Connection) -> Result<HashMap<i64, String>, String> {
    let mut stmt = conn
        .prepare("SELECT id, path FROM files")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn load_imports(conn: &Connection) -> Result<HashMap<i64, Vec<ImportBind>>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT src_file, dst_name, COALESCE(import_orig, dst_name), COALESCE(import_path, dst_name)
             FROM edges WHERE kind = 'imports'",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out: HashMap<i64, Vec<ImportBind>> = HashMap::new();
    for row in rows {
        let (src_file, local, orig, path) = row.map_err(|e| e.to_string())?;
        out.entry(src_file).or_default().push((local, orig, path));
    }
    Ok(out)
}

fn load_parents(conn: &Connection) -> Result<HashMap<i64, Option<i64>>, String> {
    let mut stmt = conn
        .prepare("SELECT id, parent_id FROM symbols")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}
