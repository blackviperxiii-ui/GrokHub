//! Heuristic name resolution: same file, then import, then unique workspace hit.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{params, Connection};

use super::extract::{self, Lang};

#[derive(Clone)]
struct Sym {
    id: i64,
    file_id: i64,
    name: String,
    kind: String,
}

pub fn resolve_all(conn: &Connection, workspace: &Path) -> Result<(), String> {
    let symbols = load_symbols(conn)?;
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_file_name: HashMap<(i64, String), Vec<usize>> = HashMap::new();
    for (i, s) in symbols.iter().enumerate() {
        by_name.entry(s.name.clone()).or_default().push(i);
        by_file_name
            .entry((s.file_id, s.name.clone()))
            .or_default()
            .push(i);
    }
    let files = load_files(conn)?;
    let imports = load_imports(workspace, &files);

    let mut stmt = conn
        .prepare("SELECT id, src_file, dst_name, kind FROM edges WHERE kind != 'contains'")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(i64, i64, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    for (edge_id, src_file, dst_name, kind) in rows {
        let target = pick(
            &dst_name,
            &kind,
            src_file,
            &symbols,
            &by_name,
            &by_file_name,
            &files,
            &imports,
        );
        conn.execute(
            "UPDATE edges SET dst_symbol = ?1 WHERE id = ?2",
            params![target, edge_id],
        )
        .map_err(|e| e.to_string())?;
    }

    let mut cstmt = conn
        .prepare("SELECT id, src_file, src_symbol, dst_name FROM edges WHERE kind = 'contains'")
        .map_err(|e| e.to_string())?;
    let crows: Vec<(i64, i64, Option<i64>, String)> = cstmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    drop(cstmt);

    let parents = load_parents(conn)?;
    for (edge_id, src_file, src_symbol, dst_name) in crows {
        let child = symbols.iter().find(|s| {
            s.file_id == src_file
                && s.name == dst_name
                && parents.get(&s.id).copied().flatten() == src_symbol
        });
        if let Some(child) = child {
            conn.execute(
                "UPDATE edges SET dst_symbol = ?1 WHERE id = ?2",
                params![child.id, edge_id],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn pick(
    dst_name: &str,
    kind: &str,
    src_file: i64,
    symbols: &[Sym],
    by_name: &HashMap<String, Vec<usize>>,
    by_file_name: &HashMap<(i64, String), Vec<usize>>,
    files: &HashMap<i64, String>,
    imports: &HashMap<i64, Vec<(String, String)>>,
) -> Option<i64> {
    if let Some(idxs) = by_file_name.get(&(src_file, dst_name.to_string()))
        && let Some(id) = best_kind(idxs, symbols, kind)
    {
        return Some(id);
    }
    if let Some(imps) = imports.get(&src_file) {
        for (local, path) in imps {
            if local == dst_name
                && let Some(file_id) = map_import(src_file, path, files)
                && let Some(idxs) = by_file_name.get(&(file_id, dst_name.to_string()))
                && let Some(id) = best_kind(idxs, symbols, kind)
            {
                return Some(id);
            }
            // Imported name may differ from the defining file's symbol when
            // the import names the module; still try unique name in that file.
            if local == dst_name
                && let Some(file_id) = map_import(src_file, path, files)
                && let Some(idxs) = by_name.get(dst_name)
            {
                let in_file: Vec<usize> = idxs
                    .iter()
                    .copied()
                    .filter(|&i| symbols[i].file_id == file_id)
                    .collect();
                if let Some(id) = best_kind(&in_file, symbols, kind) {
                    return Some(id);
                }
            }
        }
    }
    if let Some(idxs) = by_name.get(dst_name)
        && idxs.len() == 1
    {
        return Some(symbols[idxs[0]].id);
    }
    if let Some(idxs) = by_name.get(dst_name) {
        let fitted: Vec<usize> = idxs
            .iter()
            .copied()
            .filter(|&i| kind_fits(&symbols[i].kind, kind))
            .collect();
        if fitted.len() == 1 {
            return Some(symbols[fitted[0]].id);
        }
    }
    None
}

fn best_kind(idxs: &[usize], symbols: &[Sym], kind: &str) -> Option<i64> {
    if idxs.is_empty() {
        return None;
    }
    let fitted: Vec<usize> = idxs
        .iter()
        .copied()
        .filter(|&i| kind_fits(&symbols[i].kind, kind))
        .collect();
    if let Some(&i) = fitted.first() {
        return Some(symbols[i].id);
    }
    Some(symbols[idxs[0]].id)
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

fn map_import(src_file: i64, import_path: &str, files: &HashMap<i64, String>) -> Option<i64> {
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

fn find_path(norm: &str, files: &HashMap<i64, String>) -> Option<i64> {
    let stem = norm.trim_end_matches('/').trim_start_matches("./");
    let candidates = [
        stem.to_string(),
        format!("{stem}.rs"),
        format!("{stem}.ts"),
        format!("{stem}.tsx"),
        format!("{stem}.js"),
        format!("{stem}.py"),
        format!("{stem}.go"),
        format!("{stem}/mod.rs"),
        format!("{stem}/index.ts"),
        format!("{stem}/index.js"),
        format!("{stem}/__init__.py"),
        format!("src/{stem}.rs"),
        format!("src/{stem}/mod.rs"),
    ];
    for (id, path) in files {
        for c in &candidates {
            if path == c || path.ends_with(&format!("/{c}")) {
                return Some(*id);
            }
        }
    }
    None
}

fn find_mod(rest: &str, files: &HashMap<i64, String>) -> Option<i64> {
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return None;
    }
    find_path(rest, files)
}

fn load_symbols(conn: &Connection) -> Result<Vec<Sym>, String> {
    let mut stmt = conn
        .prepare("SELECT id, file_id, name, kind FROM symbols")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Sym {
                id: r.get(0)?,
                file_id: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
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

fn load_imports(
    workspace: &Path,
    files: &HashMap<i64, String>,
) -> HashMap<i64, Vec<(String, String)>> {
    let mut out: HashMap<i64, Vec<(String, String)>> = HashMap::new();
    for (id, rel) in files {
        let abs = workspace.join(rel);
        let Ok(src) = std::fs::read_to_string(&abs) else {
            continue;
        };
        let Some(lang) = Lang::from_path(&abs) else {
            continue;
        };
        let Some(parsed) = extract::parse_file_quiet(&src, lang) else {
            continue;
        };
        for edge in parsed.edges {
            if edge.kind == "imports" {
                let path = edge.import_path.unwrap_or_else(|| edge.dst_name.clone());
                out.entry(*id).or_default().push((edge.dst_name, path));
            }
        }
    }
    out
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
