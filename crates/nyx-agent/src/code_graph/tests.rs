use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use rusqlite::Connection;

use super::extract::PARSE_COUNT;
use super::query::{ExploreMode, ExploreRequest};
use super::{db_path, explore};

fn temp_pair(tag: &str) -> (PathBuf, PathBuf, crate::perm::ConfigGuard) {
    let base = std::env::temp_dir().join(format!(
        "grokhub-codegraph-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let ws = base.join("ws");
    let cfg = base.join("cfg");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    let guard = crate::perm::ConfigGuard::set(&cfg);
    (ws, cfg, guard)
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn open_db(ws: &Path, cfg: &Path) -> Connection {
    Connection::open(db_path(ws, cfg)).unwrap()
}

fn req(query: &str) -> ExploreRequest {
    ExploreRequest {
        query: query.into(),
        ..ExploreRequest::default()
    }
}

#[test]
fn extract_rust_symbols_have_ranges_and_parents() {
    let (ws, cfg, _g) = temp_pair("rust-range");
    write_file(
        &ws,
        "src/lib.rs",
        "pub struct Engine { x: i32 }\nimpl Engine {\n    pub fn run(&self) -> i32 {\n        self.x\n    }\n}\n",
    );
    explore(&ws, &cfg, &req("Engine")).unwrap();
    let conn = open_db(&ws, &cfg);
    let mut stmt = conn
        .prepare(
            "SELECT s.name, s.kind, s.start_line, s.end_line, p.name
             FROM symbols s LEFT JOIN symbols p ON p.id = s.parent_id
             ORDER BY s.start_line, s.name",
        )
        .unwrap();
    let rows: Vec<(String, String, i64, i64, Option<String>)> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let engine = rows
        .iter()
        .find(|r| r.0 == "Engine" && r.1 == "struct")
        .unwrap();
    assert_eq!(engine.2, 1);
    assert_eq!(engine.3, 1);
    let run = rows.iter().find(|r| r.0 == "run").unwrap();
    assert_eq!(run.1, "method");
    assert_eq!(run.2, 3);
    assert_eq!(run.3, 5);
    assert!(
        run.4.as_deref() == Some("Engine") || run.4.as_deref() == Some("Engine"),
        "{rows:?}"
    );
    assert!(run.4.is_some(), "method parent: {rows:?}");
}

#[test]
fn extract_calls_imports_extends_typescript() {
    let (ws, cfg, _g) = temp_pair("ts-edges");
    write_file(
        &ws,
        "src/dep.ts",
        "export function helper(): number { return 1; }\nexport class Base {}\n",
    );
    write_file(
        &ws,
        "src/app.ts",
        "import { helper } from './dep';\nimport { Base } from './dep';\nexport class Child extends Base {\n  run() { return helper(); }\n}\n",
    );
    explore(&ws, &cfg, &req("Child")).unwrap();
    let conn = open_db(&ws, &cfg);
    let kinds: Vec<String> = conn
        .prepare("SELECT DISTINCT kind FROM edges")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(kinds.contains(&"imports".into()), "{kinds:?}");
    assert!(kinds.contains(&"extends".into()), "{kinds:?}");
    assert!(kinds.contains(&"calls".into()), "{kinds:?}");
}

#[test]
fn extract_python_calls_and_bases() {
    let (ws, cfg, _g) = temp_pair("py");
    write_file(
        &ws,
        "app.py",
        "class Base:\n    pass\nclass Child(Base):\n    def run(self):\n        helper()\ndef helper():\n    return 1\n",
    );
    explore(&ws, &cfg, &req("Child")).unwrap();
    let conn = open_db(&ws, &cfg);
    let calls: i64 = conn
        .query_row(
            "SELECT count(*) FROM edges WHERE kind = 'calls' AND dst_name = 'helper'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let ext: i64 = conn
        .query_row(
            "SELECT count(*) FROM edges WHERE kind = 'extends' AND dst_name = 'Base'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(calls >= 1, "calls={calls}");
    assert!(ext >= 1, "extends={ext}");
}

#[test]
fn extract_go_definitions_and_calls() {
    let (ws, cfg, _g) = temp_pair("go");
    write_file(
        &ws,
        "main.go",
        "package main\nfunc helper() int { return 1 }\nfunc Start() int { return helper() }\n",
    );
    explore(&ws, &cfg, &req("Start")).unwrap();
    let conn = open_db(&ws, &cfg);
    let names: Vec<String> = conn
        .prepare("SELECT name FROM symbols ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(names.contains(&"helper".into()), "{names:?}");
    assert!(names.contains(&"Start".into()), "{names:?}");
    let calls: i64 = conn
        .query_row(
            "SELECT count(*) FROM edges WHERE kind = 'calls' AND dst_name = 'helper'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(calls >= 1);
}

#[test]
fn resolve_prefers_same_file_then_import_then_unique() {
    let (ws, cfg, _g) = temp_pair("resolve");
    write_file(
        &ws,
        "src/a.rs",
        "pub fn shared() -> i32 { 1 }\npub fn local_caller() -> i32 { shared() }\n",
    );
    write_file(&ws, "src/b.rs", "pub fn shared() -> i32 { 2 }\n");
    write_file(
        &ws,
        "src/c.rs",
        "use crate::b::shared;\npub fn imported() -> i32 { shared() }\n",
    );
    write_file(&ws, "src/d.rs", "pub fn only_here() -> i32 { 3 }\n");
    write_file(
        &ws,
        "src/e.rs",
        "pub fn uses_unique() -> i32 { only_here() }\n",
    );
    explore(&ws, &cfg, &req("shared")).unwrap();
    let conn = open_db(&ws, &cfg);

    let local_dst: String = conn
        .query_row(
            "SELECT f.path FROM edges e
             JOIN symbols s ON s.id = e.dst_symbol
             JOIN files f ON f.id = s.file_id
             JOIN symbols src ON src.id = e.src_symbol
             WHERE e.kind = 'calls' AND src.name = 'local_caller'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(local_dst, "src/a.rs");

    let imported_dst: String = conn
        .query_row(
            "SELECT f.path FROM edges e
             JOIN symbols s ON s.id = e.dst_symbol
             JOIN files f ON f.id = s.file_id
             JOIN symbols src ON src.id = e.src_symbol
             WHERE e.kind = 'calls' AND src.name = 'imported'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(imported_dst, "src/b.rs");

    let unique_dst: String = conn
        .query_row(
            "SELECT f.path FROM edges e
             JOIN symbols s ON s.id = e.dst_symbol
             JOIN files f ON f.id = s.file_id
             JOIN symbols src ON src.id = e.src_symbol
             WHERE e.kind = 'calls' AND src.name = 'uses_unique'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unique_dst, "src/d.rs");
}

#[test]
fn contains_edges_link_parent_to_children() {
    let (ws, cfg, _g) = temp_pair("contains");
    write_file(
        &ws,
        "src/lib.rs",
        "pub struct Engine { x: i32 }\nimpl Engine {\n    pub fn run(&self) -> i32 { self.x }\n}\n",
    );
    explore(&ws, &cfg, &req("Engine")).unwrap();
    let conn = open_db(&ws, &cfg);
    let n: i64 = conn
        .query_row(
            "SELECT count(*) FROM edges e
             JOIN symbols child ON child.id = e.dst_symbol
             JOIN symbols parent ON parent.id = e.src_symbol
             WHERE e.kind = 'contains' AND child.name = 'run' AND parent.kind = 'impl'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(n >= 1, "contains run under impl");
}

#[test]
fn sync_first_build_indexes_all_files() {
    let (ws, cfg, _g) = temp_pair("first");
    write_file(&ws, "a.rs", "pub fn a() {}\n");
    write_file(&ws, "b.rs", "pub fn b() {}\n");
    let out = explore(&ws, &cfg, &req("a")).unwrap();
    assert!(out.contains("Sync:"), "{out}");
    let conn = open_db(&ws, &cfg);
    let n: i64 = conn
        .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2);
}

#[test]
fn sync_unchanged_reparses_nothing() {
    let (ws, cfg, _g) = temp_pair("unchanged");
    write_file(&ws, "a.rs", "pub fn a() {}\n");
    explore(&ws, &cfg, &req("a")).unwrap();
    let before = PARSE_COUNT.load(Ordering::SeqCst);
    explore(&ws, &cfg, &req("a")).unwrap();
    let after = PARSE_COUNT.load(Ordering::SeqCst);
    assert_eq!(after, before, "unchanged sync must not parse");
}

#[test]
fn sync_changed_file_replaces_only_its_rows() {
    let (ws, cfg, _g) = temp_pair("changed");
    write_file(&ws, "a.rs", "pub fn keep_me() {}\n");
    write_file(&ws, "b.rs", "pub fn old_name() {}\n");
    explore(&ws, &cfg, &req("keep_me")).unwrap();
    write_file(&ws, "b.rs", "pub fn new_name() {}\n");
    explore(&ws, &cfg, &req("new_name")).unwrap();
    let conn = open_db(&ws, &cfg);
    let names: Vec<String> = conn
        .prepare("SELECT name FROM symbols ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(names.contains(&"keep_me".into()), "{names:?}");
    assert!(names.contains(&"new_name".into()), "{names:?}");
    assert!(!names.contains(&"old_name".into()), "{names:?}");
}

#[test]
fn sync_deleted_file_removes_rows_and_unresolves_incoming_edges() {
    let (ws, cfg, _g) = temp_pair("deleted");
    write_file(&ws, "lib.rs", "pub fn target() {}\n");
    write_file(&ws, "use.rs", "pub fn caller() { target(); }\n");
    explore(&ws, &cfg, &req("target")).unwrap();
    std::fs::remove_file(ws.join("lib.rs")).unwrap();
    explore(&ws, &cfg, &req("caller")).unwrap();
    let conn = open_db(&ws, &cfg);
    let files: i64 = conn
        .query_row(
            "SELECT count(*) FROM files WHERE path = 'lib.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(files, 0);
    let unresolved: i64 = conn
        .query_row(
            "SELECT count(*) FROM edges WHERE kind = 'calls' AND dst_name = 'target' AND dst_symbol IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(unresolved >= 1, "incoming call should stay unresolved");
}

#[test]
fn sync_respects_gitignore_and_skips_target_node_modules() {
    let (ws, cfg, _g) = temp_pair("ignore");
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&ws)
        .status()
        .unwrap();
    write_file(&ws, ".gitignore", "ignored.rs\n");
    write_file(&ws, "keep.rs", "pub fn keep() {}\n");
    write_file(&ws, "ignored.rs", "pub fn ignored() {}\n");
    write_file(&ws, "target/gen.rs", "pub fn generated() {}\n");
    write_file(&ws, "node_modules/pkg.rs", "pub fn packaged() {}\n");
    explore(&ws, &cfg, &req("keep")).unwrap();
    let conn = open_db(&ws, &cfg);
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM files ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(paths, vec!["keep.rs".to_string()]);
}

#[test]
fn sync_indexes_more_than_400_files() {
    let (ws, cfg, _g) = temp_pair("cap");
    for i in 0..450 {
        write_file(
            &ws,
            &format!("f{i:03}.rs"),
            &format!("pub fn f{i}() {{}}\n"),
        );
    }
    explore(&ws, &cfg, &req("f0")).unwrap();
    let conn = open_db(&ws, &cfg);
    let n: i64 = conn
        .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 450);
}

#[test]
fn corrupt_or_old_schema_db_rebuilds() {
    let (ws, cfg, _g) = temp_pair("corrupt");
    write_file(&ws, "a.rs", "pub fn alive() {}\n");
    let db = db_path(&ws, &cfg);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    std::fs::write(&db, b"not a sqlite database").unwrap();
    let out = explore(&ws, &cfg, &req("alive")).unwrap();
    assert!(out.contains("alive"), "{out}");
    let conn = open_db(&ws, &cfg);
    conn.execute(
        "UPDATE meta SET value = '0' WHERE key = 'schema_version'",
        [],
    )
    .unwrap();
    drop(conn);
    let out = explore(&ws, &cfg, &req("alive")).unwrap();
    assert!(out.contains("alive"), "{out}");
}

#[test]
fn db_lives_under_config_dir_not_workspace() {
    let (ws, cfg, _g) = temp_pair("location");
    write_file(&ws, "a.rs", "pub fn a() {}\n");
    let before: Vec<_> = std::fs::read_dir(&ws)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    explore(&ws, &cfg, &req("a")).unwrap();
    let after: Vec<_> = std::fs::read_dir(&ws)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
    assert!(db_path(&ws, &cfg).starts_with(&cfg));
    assert!(db_path(&ws, &cfg).exists());
}

#[test]
fn explore_symbol_returns_line_numbered_definition() {
    let (ws, cfg, _g) = temp_pair("def");
    write_file(&ws, "a.rs", "pub fn alpha() -> i32 {\n    7\n}\n");
    let mut r = req("alpha");
    r.mode = ExploreMode::Symbol;
    let out = explore(&ws, &cfg, &r).unwrap();
    assert!(out.contains("Definition:"), "{out}");
    assert!(out.contains("   1| pub fn alpha() -> i32 {"), "{out}");
}

#[test]
fn explore_callers_lists_call_sites_with_lines() {
    let (ws, cfg, _g) = temp_pair("callers");
    write_file(&ws, "lib.rs", "pub fn target() {}\n");
    write_file(&ws, "use.rs", "pub fn caller() {\n    target();\n}\n");
    let mut r = req("target");
    r.mode = ExploreMode::Callers;
    let out = explore(&ws, &cfg, &r).unwrap();
    assert!(out.contains("Callers:"), "{out}");
    assert!(out.contains("use.rs:2"), "{out}");
}

#[test]
fn explore_callees_lists_called_symbols() {
    let (ws, cfg, _g) = temp_pair("callees");
    write_file(
        &ws,
        "lib.rs",
        "pub fn helper() {}\npub fn target() { helper(); }\n",
    );
    let mut r = req("target");
    r.mode = ExploreMode::Callees;
    let out = explore(&ws, &cfg, &r).unwrap();
    assert!(out.contains("Callees:"), "{out}");
    assert!(out.contains("helper"), "{out}");
}

#[test]
fn explore_impact_depth_limits_transitive_callers() {
    let (ws, cfg, _g) = temp_pair("impact");
    write_file(&ws, "a.rs", "pub fn leaf() {}\n");
    write_file(&ws, "b.rs", "pub fn mid() { leaf(); }\n");
    write_file(&ws, "c.rs", "pub fn top() { mid(); }\n");
    let mut d1 = req("leaf");
    d1.mode = ExploreMode::Impact;
    d1.depth = 1;
    let out1 = explore(&ws, &cfg, &d1).unwrap();
    assert!(out1.contains("b.rs"), "{out1}");
    assert!(!out1.contains("c.rs"), "depth 1 should stop at mid: {out1}");
    let mut d2 = req("leaf");
    d2.mode = ExploreMode::Impact;
    d2.depth = 2;
    let out2 = explore(&ws, &cfg, &d2).unwrap();
    assert!(out2.contains("c.rs"), "{out2}");
}

#[test]
fn explore_ambiguous_name_lists_all_matches() {
    let (ws, cfg, _g) = temp_pair("ambig");
    write_file(&ws, "a.rs", "pub fn dup() {}\n");
    write_file(&ws, "b.rs", "fn dup() {}\n");
    let out = explore(&ws, &cfg, &req("dup")).unwrap();
    assert!(out.contains("a.rs"), "{out}");
    assert!(out.contains("b.rs"), "{out}");
    assert!(out.contains("Ambiguous:"), "{out}");
}

#[test]
fn explore_unknown_symbol_suggests_grep() {
    let (ws, cfg, _g) = temp_pair("miss");
    write_file(&ws, "a.rs", "pub fn known() {}\n");
    let out = explore(&ws, &cfg, &req("no_such_symbol_xyz")).unwrap();
    assert!(out.to_ascii_lowercase().contains("grep"), "{out}");
}

#[test]
fn budget_scales_with_file_count() {
    let (ws, cfg, _g) = temp_pair("budget-small");
    write_file(
        &ws,
        "a.rs",
        "pub fn alpha() {\n    let x = 1;\n    let y = 2;\n}\n",
    );
    let out = explore(&ws, &cfg, &req("alpha")).unwrap();
    assert!(out.len() <= 4_000, "small repo budget, got {}", out.len());

    let (ws2, cfg2, _g2) = temp_pair("budget-large");
    for i in 0..2_000 {
        write_file(
            &ws2,
            &format!("n{i:04}.rs"),
            &format!("pub fn n{i}() {{}}\n"),
        );
    }
    write_file(&ws2, "hub.rs", "pub fn hub() { n0(); }\n");
    let out2 = explore(&ws2, &cfg2, &req("hub")).unwrap();
    assert!(
        out2.len() <= 20_000,
        "large repo budget, got {}",
        out2.len()
    );
}

#[test]
fn max_chars_cannot_exceed_ceiling() {
    let (ws, cfg, _g) = temp_pair("maxchars");
    let mut body = String::from("pub fn wide() {\n");
    for i in 0..400 {
        body.push_str(&format!("    let v{i} = {i};\n"));
    }
    body.push_str("}\n");
    write_file(&ws, "a.rs", &body);
    let mut r = req("wide");
    r.max_chars = Some(100_000);
    let out = explore(&ws, &cfg, &r).unwrap();
    assert!(out.len() <= 20_000, "ceiling, got {}", out.len());
}

fn resolved_call_path(conn: &Connection, caller: &str) -> Option<String> {
    conn.query_row(
        "SELECT f.path FROM edges e
         JOIN symbols src ON src.id = e.src_symbol
         JOIN symbols dst ON dst.id = e.dst_symbol
         JOIN files f ON f.id = dst.file_id
         WHERE e.kind = 'calls' AND src.name = ?1",
        [caller],
        |r| r.get(0),
    )
    .ok()
}

#[test]
fn clip_truncates_on_utf8_char_boundary() {
    let (ws, cfg, _g) = temp_pair("utf8-clip");
    let mut body = String::from("pub fn wide() {\n");
    for i in 0..80 {
        body.push_str(&format!("    let v{i} = \"{}\";\n", "é".repeat(12)));
    }
    body.push_str("}\n");
    write_file(&ws, "a.rs", &body);
    let full = explore(&ws, &cfg, &req("wide")).unwrap();
    assert!(full.contains('é'), "fixture must include non-ASCII: {full}");
    let marker = "... truncated: more; narrow with path=\n";
    let mut panicked = None;
    for budget in 80..full.len().min(400) {
        let mut r = req("wide");
        r.max_chars = Some(budget);
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| explore(&ws, &cfg, &r))) {
            Ok(Ok(out)) => {
                assert!(
                    out.is_char_boundary(out.len()),
                    "truncated output must stay valid UTF-8"
                );
                assert!(out.len() <= budget, "len {} budget {budget}", out.len());
                if out.len() < full.len() {
                    assert!(out.contains("truncated"), "{out}");
                }
            }
            Ok(Err(e)) => panic!("explore failed: {e}"),
            Err(_) => {
                panicked = Some(budget);
                break;
            }
        }
    }
    assert!(
        panicked.is_none(),
        "clip panicked at max_chars={panicked:?}; marker_len={}",
        marker.len()
    );
}

#[test]
fn one_file_sync_does_not_reparse_every_indexed_file() {
    let (ws, cfg, _g) = temp_pair("reparse");
    write_file(
        &ws,
        "src/dep.ts",
        "export function helper(): number { return 1; }\n",
    );
    write_file(
        &ws,
        "src/other.ts",
        "export function helper(): number { return 2; }\n",
    );
    write_file(
        &ws,
        "src/app.ts",
        "import { helper } from './dep';\nexport function run() { return helper(); }\n",
    );
    explore(&ws, &cfg, &req("run")).unwrap();
    let before = PARSE_COUNT.load(Ordering::SeqCst);
    write_file(
        &ws,
        "src/app.ts",
        "import { helper } from './dep';\nexport function run() { return helper(); }\n// touch\n",
    );
    explore(&ws, &cfg, &req("run")).unwrap();
    let after = PARSE_COUNT.load(Ordering::SeqCst);
    assert_eq!(
        after - before,
        1,
        "one changed file must parse once, not reparse the rest"
    );
    let conn = open_db(&ws, &cfg);
    assert_eq!(
        resolved_call_path(&conn, "run").as_deref(),
        Some("src/dep.ts")
    );
}

#[test]
fn generic_call_records_callee_not_type_argument() {
    let (ws, cfg, _g) = temp_pair("generic-call");
    write_file(
        &ws,
        "src/lib.rs",
        "pub struct Payload;\npub fn helper<T>() -> i32 { 1 }\npub fn run() -> i32 { helper::<Payload>() }\n",
    );
    explore(&ws, &cfg, &req("run")).unwrap();
    let conn = open_db(&ws, &cfg);
    let names: Vec<String> = conn
        .prepare(
            "SELECT e.dst_name FROM edges e
             JOIN symbols src ON src.id = e.src_symbol
             WHERE e.kind = 'calls' AND src.name = 'run'",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(names, vec!["helper".to_string()], "{names:?}");
    let dst: String = conn
        .query_row(
            "SELECT dst.name FROM edges e
             JOIN symbols src ON src.id = e.src_symbol
             JOIN symbols dst ON dst.id = e.dst_symbol
             WHERE e.kind = 'calls' AND src.name = 'run'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(dst, "helper");
}

#[test]
fn import_prefers_exact_path_over_suffix_match() {
    let mut wrong = Vec::new();
    for i in 0..16 {
        let (ws, cfg, _g) = temp_pair(&format!("exact-path-{i}"));
        write_file(
            &ws,
            "src/dep.ts",
            "export function helper(): number { return 1; }\n",
        );
        write_file(
            &ws,
            "nested/src/dep.ts",
            "export function helper(): number { return 2; }\n",
        );
        write_file(
            &ws,
            "src/app.ts",
            "import { helper } from './dep';\nexport function run() { return helper(); }\n",
        );
        explore(&ws, &cfg, &req("run")).unwrap();
        let conn = open_db(&ws, &cfg);
        let path = resolved_call_path(&conn, "run");
        if path.as_deref() != Some("src/dep.ts") {
            wrong.push(path);
        }
    }
    assert!(
        wrong.is_empty(),
        "exact src/dep.ts must win over nested/src/dep.ts, got {wrong:?}"
    );
}

#[test]
fn aliased_import_resolves_call_to_original_name() {
    let (ws, cfg, _g) = temp_pair("alias");
    write_file(
        &ws,
        "src/dep.ts",
        "export function helper(): number { return 1; }\n",
    );
    write_file(
        &ws,
        "src/other.ts",
        "export function helper(): number { return 2; }\n",
    );
    write_file(
        &ws,
        "src/app.ts",
        "import { helper as renamed } from './dep';\nexport function run() { return renamed(); }\n",
    );
    explore(&ws, &cfg, &req("run")).unwrap();
    let conn = open_db(&ws, &cfg);
    assert_eq!(
        resolved_call_path(&conn, "run").as_deref(),
        Some("src/dep.ts"),
        "renamed() must resolve to helper in src/dep.ts"
    );
}

fn set_mtime(path: &Path, time: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn symbol_names(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT name FROM symbols ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

#[test]
fn edits_with_same_size_and_mtime_update_symbols() {
    let (ws, cfg, _g) = temp_pair("same-size-edit");
    write_file(&ws, "a.rs", "pub fn alpha() {}\n");
    let path = ws.join("a.rs");
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    set_mtime(&path, old);
    explore(&ws, &cfg, &req("alpha")).unwrap();

    let ctx = crate::tools::ToolCtx {
        workspace: &ws,
        desktop: None,
        stop: &|| false,
        tasks: None,
        owner: None,
        session: None,
        live: None,
    };
    let out = crate::tools::dispatch(
        &ctx,
        "write",
        r#"{"path":"a.rs","content":"pub fn bravo() {}\n"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    set_mtime(&path, old);
    let found = explore(&ws, &cfg, &req("bravo")).unwrap();
    assert!(found.contains("bravo"), "{found}");
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["bravo"]);

    let out = crate::tools::dispatch(
        &ctx,
        "search_replace",
        r#"{"file_path":"a.rs","old_string":"bravo","new_string":"delta"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    set_mtime(&path, old);
    let found = explore(&ws, &cfg, &req("delta")).unwrap();
    assert!(found.contains("delta"), "{found}");
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["delta"]);
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

fn expire_hash(ws: &Path, cfg: &Path) {
    open_db(ws, cfg)
        .execute(
            "UPDATE meta SET value = '0' WHERE key = 'last_full_hash_ms'",
            [],
        )
        .unwrap();
}

#[test]
fn external_same_size_rewrite_is_detected_after_ttl() {
    let (ws, cfg, _g) = temp_pair("ttl");
    write_file(&ws, "a.rs", "pub fn alpha() {}\n");
    let path = ws.join("a.rs");
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    set_mtime(&path, old);
    super::sync::sync_workspace(&ws, &cfg).unwrap();

    write_file(&ws, "a.rs", "pub fn bravo() {}\n");
    set_mtime(&path, old);
    let last_hash = || -> String {
        open_db(&ws, &cfg)
            .query_row(
                "SELECT value FROM meta WHERE key = 'last_full_hash_ms'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let initial_hash = (last_hash().parse::<i64>().unwrap() - 1_000).to_string();
    open_db(&ws, &cfg)
        .execute(
            "UPDATE meta SET value = ?1 WHERE key = 'last_full_hash_ms'",
            [&initial_hash],
        )
        .unwrap();
    let (_, before) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(before.changed, 0);
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["alpha"]);
    // A sync that skipped hashing must not postpone the next full hash.
    assert_eq!(last_hash(), initial_hash);

    expire_hash(&ws, &cfg);
    let (_, after) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(after.changed, 1);
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["bravo"]);
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn successful_edits_mark_dirty_and_sync_only_those_files() {
    let (ws, cfg, _g) = temp_pair("dirty-only");
    write_file(&ws, "a.rs", "pub fn alpha() {}\n");
    write_file(&ws, "b.rs", "pub fn other() {}\n");
    super::sync::sync_workspace(&ws, &cfg).unwrap();
    let ctx = crate::tools::ToolCtx {
        workspace: &ws,
        desktop: None,
        stop: &|| false,
        tasks: None,
        owner: None,
        session: None,
        live: None,
    };

    let failed = crate::tools::dispatch(
        &ctx,
        "search_replace",
        r#"{"file_path":"a.rs","old_string":"missing","new_string":"bravo"}"#,
    );
    assert!(failed.failed);
    assert!(!super::sync::is_dirty(&ws, Path::new("a.rs")));

    let out = crate::tools::dispatch(
        &ctx,
        "write",
        r#"{"path":"a.rs","content":"pub fn bravo() {}\n"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    assert!(super::sync::is_dirty(&ws, Path::new("a.rs")));

    // A stale row for b.rs: a sync that looked at b.rs would index it again.
    let b_hash = || -> String {
        open_db(&ws, &cfg)
            .query_row("SELECT hash FROM files WHERE path = 'b.rs'", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    open_db(&ws, &cfg)
        .execute(
            "UPDATE files SET hash = 'stale', mtime_ns = 0 WHERE path = 'b.rs'",
            [],
        )
        .unwrap();
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.changed, 1);
    assert_eq!(b_hash(), "stale");
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["bravo", "other"]);
    assert!(!super::sync::is_dirty(&ws, Path::new("a.rs")));

    let out = crate::tools::dispatch(
        &ctx,
        "search_replace",
        r#"{"file_path":"a.rs","old_string":"bravo","new_string":"delta"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    assert!(super::sync::is_dirty(&ws, Path::new("a.rs")));
    std::fs::remove_file(ws.join("a.rs")).unwrap();
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.removed, 1);
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["other"]);

    // With nothing marked, the next sync looks at every file.
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.changed, 1);
    assert_ne!(b_hash(), "stale");
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["other"]);

    let out = crate::tools::dispatch(
        &ctx,
        "write",
        r#"{"path":"new.rs","content":"pub fn created() {}\n"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.indexed, 1);
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["created", "other"]);

    // The workspace watch sees an edit made outside the agent, beside one of
    // the agent's own.
    let out = crate::tools::dispatch(
        &ctx,
        "write",
        r#"{"path":"new.rs","content":"pub fn created_again() {}\n"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    write_file(&ws, "b.rs", "pub fn external_change() {}\n");
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.changed, 2);
    assert_eq!(
        symbol_names(&open_db(&ws, &cfg)),
        vec!["created_again", "external_change"]
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

fn edge_snapshot(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT f.path, e.kind, e.dst_name, e.line, COALESCE(df.path, ''), COALESCE(d.name, ''), e.soft
         FROM edges e
         JOIN files f ON f.id = e.src_file
         LEFT JOIN symbols d ON d.id = e.dst_symbol
         LEFT JOIN files df ON df.id = d.file_id
         ORDER BY 1, 2, 3, 4, 5, 6, 7",
    )
    .unwrap()
    .query_map([], |r| {
        Ok(format!(
            "{}|{}|{}|{}|{}|{}|{}",
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)?
        ))
    })
    .unwrap()
    .map(|r| r.unwrap())
    .collect()
}

fn assert_matches_full_resolution(ws: &Path, cfg: &Path) {
    let conn = open_db(ws, cfg);
    let incremental = edge_snapshot(&conn);
    super::resolve::resolve_all(&conn).unwrap();
    assert_eq!(incremental, edge_snapshot(&conn));
}

#[test]
fn incremental_resolution_updates_dependent_edges_only() {
    let (ws, cfg, _g) = temp_pair("incremental-resolve");
    write_file(&ws, "dep.ts", "export function helper() {}\n");
    write_file(
        &ws,
        "app.ts",
        "import { helper as renamed } from './dep';\nexport function run() { renamed(); }\n",
    );
    write_file(&ws, "x.ts", "export function unrelated() {}\n");
    write_file(&ws, "y.ts", "export function caller() { unrelated(); }\n");
    super::sync::sync_workspace(&ws, &cfg).unwrap();

    let conn = open_db(&ws, &cfg);
    conn.execute_batch(
        "CREATE TABLE touched (path TEXT);
         CREATE TRIGGER record_edge_update AFTER UPDATE OF dst_symbol ON edges
         BEGIN
           INSERT INTO touched SELECT path FROM files WHERE id = NEW.src_file;
         END;",
    )
    .unwrap();

    write_file(&ws, "dep.ts", "// moved\nexport function helper() {}\n");
    super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(resolved_call_path(&conn, "run").as_deref(), Some("dep.ts"));
    let touched: Vec<String> = conn
        .prepare("SELECT DISTINCT path FROM touched ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(touched.contains(&"app.ts".to_string()), "{touched:?}");
    assert!(!touched.contains(&"y.ts".to_string()), "{touched:?}");
    assert_matches_full_resolution(&ws, &cfg);

    write_file(&ws, "duplicate.ts", "export function helper() {}\n");
    super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_matches_full_resolution(&ws, &cfg);

    std::fs::remove_file(ws.join("dep.ts")).unwrap();
    super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(resolved_call_path(&conn, "run"), None);
    assert_matches_full_resolution(&ws, &cfg);

    write_file(&ws, "dep.ts", "export function different() {}\n");
    super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_matches_full_resolution(&ws, &cfg);
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn generic_references_require_local_or_imported_symbols() {
    let (ws, cfg, _g) = temp_pair("ambient");
    write_file(
        &ws,
        "dep.ts",
        "export class imported {}\nexport class ambient {}\n",
    );
    write_file(
        &ws,
        "app.ts",
        "import { imported } from './dep';\nclass local {}\nconst values = [imported, ambient, local];\n",
    );
    super::sync::sync_workspace(&ws, &cfg).unwrap();
    let conn = open_db(&ws, &cfg);
    let target = |name: &str| -> Option<String> {
        conn.query_row(
            "SELECT df.path FROM edges e
             JOIN files f ON f.id = e.src_file
             JOIN symbols d ON d.id = e.dst_symbol
             JOIN files df ON df.id = d.file_id
             WHERE f.path = 'app.ts' AND e.kind = 'references' AND e.dst_name = ?1",
            [name],
            |r| r.get(0),
        )
        .ok()
    };
    let refs: Vec<String> = edge_snapshot(&conn)
        .into_iter()
        .filter(|e| e.starts_with("app.ts|references|"))
        .collect();
    let src = std::fs::read_to_string(ws.join("app.ts")).unwrap();
    let parsed = super::extract::parse_file(&src, super::extract::Lang::TypeScript).unwrap();
    assert!(
        parsed
            .edges
            .iter()
            .any(|e| e.kind == "references" && e.dst_name == "ambient"),
        "fixture must contain an ambient reference"
    );
    // A reference that can never resolve isn't stored.
    assert!(!refs.iter().any(|e| e.contains("|ambient|")), "{refs:?}");
    assert_eq!(target("imported").as_deref(), Some("dep.ts"), "{refs:?}");
    assert_eq!(target("ambient"), None, "{refs:?}");
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn graph_cap_keeps_focused_ui_files_and_reports_truncation() {
    let (ws, cfg, _g) = temp_pair("ranked-graph");
    write_file(&ws, "a.rs", "pub fn first() {}\n");
    write_file(&ws, "b.rs", "pub fn second() {}\n");
    write_file(&ws, "ui/view.ts", "export function view() {}\n");
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for rel in ["a.rs", "b.rs", "ui/view.ts"] {
        set_mtime(&ws.join(rel), old);
    }
    let focus = vec!["ui/view.ts".to_string()];
    let (conn, stats) = super::sync::sync_focused(&ws, &cfg, &focus, 2).unwrap();
    assert!(stats.capped);
    assert_eq!(stats.files, 2);
    assert_eq!(stats.total_files, 3);
    assert_eq!(symbol_names(&conn), vec!["first", "view"]);
    let out = super::query::render(&conn, &ws, &req("view"), &stats).unwrap();
    assert!(out.contains("truncated to 2 of 3 files"), "{out}");

    super::mark_dirty(&ws, &[ws.join("ui/view.ts")]);
    let (conn, stats) = super::sync::sync_focused(&ws, &cfg, &focus, 2).unwrap();
    assert!(stats.capped);
    assert_eq!(symbol_names(&conn), vec!["first", "view"]);

    let (conn, _) = super::sync::sync_focused(&ws, &cfg, &["b.rs".to_string()], 1).unwrap();
    assert_eq!(symbol_names(&conn), vec!["second"]);
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn extract_js_ts_arrow_export_const_and_default() {
    let (ws, cfg, _g) = temp_pair("js-arrow-default");
    write_file(
        &ws,
        "src/math.ts",
        r#"
const internalValue = 10;
const localArrow = (n: number): number => n + internalValue;
export const MAX_RETRIES = 3;
export const computeScore = (x: number): number => {
  return localArrow(x) * MAX_RETRIES;
};
export default function() {
  return computeScore(2);
}
"#,
    );
    write_file(
        &ws,
        "src/default_arrow.ts",
        "export default (v: number): number => v * 2;\n",
    );
    write_file(
        &ws,
        "src/default_obj.js",
        "export default { timeout: 5000 };\n",
    );
    write_file(
        &ws,
        "src/default_named.ts",
        "export default function NamedDefault(): number { return 1; }\n",
    );

    explore(&ws, &cfg, &req("computeScore")).unwrap();
    let conn = open_db(&ws, &cfg);
    let rows: Vec<(String, String, String, bool)> = conn
        .prepare(
            "SELECT f.path, s.name, s.kind, s.exported
             FROM symbols s JOIN files f ON f.id = s.file_id
             ORDER BY f.path, s.start_line, s.name",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? != 0,
            ))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert!(
        !rows.iter().any(|r| r.1 == "internalValue"),
        "non-exported plain const should not be indexed: {rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/math.ts".into(),
            "localArrow".into(),
            "function".into(),
            false
        )),
        "{rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/math.ts".into(),
            "MAX_RETRIES".into(),
            "const".into(),
            true
        )),
        "{rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/math.ts".into(),
            "computeScore".into(),
            "function".into(),
            true
        )),
        "{rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/math.ts".into(),
            "default".into(),
            "function".into(),
            true
        )),
        "{rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/default_arrow.ts".into(),
            "default".into(),
            "function".into(),
            true
        )),
        "{rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/default_obj.js".into(),
            "default".into(),
            "const".into(),
            true
        )),
        "{rows:?}"
    );
    assert!(
        rows.contains(&(
            "src/default_named.ts".into(),
            "NamedDefault".into(),
            "function".into(),
            true
        )),
        "{rows:?}"
    );
    assert_eq!(
        resolved_call_path(&conn, "computeScore").as_deref(),
        Some("src/math.ts"),
        "arrow function computeScore must record call to localArrow"
    );
    let default_calls_compute: i64 = conn
        .query_row(
            "SELECT count(*) FROM edges e
             JOIN symbols src ON src.id = e.src_symbol
             JOIN symbols dst ON dst.id = e.dst_symbol
             WHERE e.kind = 'calls' AND src.name = 'default' AND dst.name = 'computeScore'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        default_calls_compute, 1,
        "export default fn must call computeScore"
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn extract_additional_tree_sitter_languages() {
    let (ws, cfg, _g) = temp_pair("extra-langs");
    write_file(
        &ws,
        "App.java",
        "public class App extends BaseApp {\n  public void runJava() { helperJava(); }\n  private void helperJava() {}\n}\n",
    );
    write_file(
        &ws,
        "core.c",
        "struct Packet { int len; };\nstatic int helper_c(void) { return 1; }\nint entry_c(void) { return helper_c(); }\n",
    );
    write_file(
        &ws,
        "engine.cpp",
        "class EngineCpp : public BaseCpp {\npublic:\n  int startCpp() { return helperCpp(); }\n};\nint helperCpp() { return 2; }\n",
    );
    write_file(
        &ws,
        "Program.cs",
        "public class ServiceCs : IService {\n  public void RunCs() { HelperCs(); }\n  private void HelperCs() {}\n}\n",
    );
    write_file(
        &ws,
        "worker.rb",
        "class WorkerRb < BaseRb\n  def run_rb\n    helper_rb\n  end\nend\ndef helper_rb\n  1\nend\n",
    );
    write_file(
        &ws,
        "index.php",
        "<?php\nclass ControllerPhp extends BasePhp {\n  public function handlePhp() { return helper_php(); }\n}\nfunction helper_php() { return 1; }\n",
    );
    write_file(
        &ws,
        "deploy.sh",
        "#!/usr/bin/env bash\nhelper_sh() {\n  echo ok\n}\nrun_sh() {\n  helper_sh\n}\n",
    );

    explore(&ws, &cfg, &req("entry_c")).unwrap();
    let conn = open_db(&ws, &cfg);
    let names = symbol_names(&conn);
    for expected in [
        "App",
        "runJava",
        "helperJava",
        "Packet",
        "helper_c",
        "entry_c",
        "EngineCpp",
        "startCpp",
        "helperCpp",
        "ServiceCs",
        "RunCs",
        "HelperCs",
        "WorkerRb",
        "run_rb",
        "helper_rb",
        "ControllerPhp",
        "handlePhp",
        "helper_php",
        "helper_sh",
        "run_sh",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "missing symbol {expected} in {names:?}"
        );
    }

    for (caller, callee) in [
        ("runJava", "helperJava"),
        ("entry_c", "helper_c"),
        ("startCpp", "helperCpp"),
        ("RunCs", "HelperCs"),
        ("run_rb", "helper_rb"),
        ("handlePhp", "helper_php"),
        ("run_sh", "helper_sh"),
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM edges e
                 JOIN symbols src ON src.id = e.src_symbol
                 JOIN symbols dst ON dst.id = e.dst_symbol
                 WHERE e.kind = 'calls' AND src.name = ?1 AND dst.name = ?2",
                [caller, callee],
                |r| r.get(0),
            )
            .unwrap();
        assert!(count >= 1, "expected call edge {caller} -> {callee}");
    }
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn ambiguous_names_soft_match_same_dir_and_keep_unresolved_callers() {
    let (ws, cfg, _g) = temp_pair("ambig-callers");
    write_file(&ws, "pkg_a/def.rs", "pub fn compute() -> i32 { 1 }\n");
    write_file(
        &ws,
        "pkg_a/caller.rs",
        "pub fn run_a() -> i32 {\n    compute()\n}\n",
    );
    write_file(&ws, "pkg_b/def.rs", "pub fn compute() -> i32 { 2 }\n");
    write_file(
        &ws,
        "pkg_c/caller.rs",
        "pub fn run_c() -> i32 {\n    compute()\n}\n",
    );

    let mut r = req("compute");
    r.mode = ExploreMode::Callers;
    r.path = Some("pkg_a/def.rs".into());
    let out = explore(&ws, &cfg, &r).unwrap();

    let conn = open_db(&ws, &cfg);
    assert_eq!(
        resolved_call_path(&conn, "run_a").as_deref(),
        Some("pkg_a/def.rs"),
        "same-directory caller must soft-match pkg_a/def.rs"
    );
    assert_eq!(
        resolved_call_path(&conn, "run_c"),
        None,
        "cross-directory ambiguous caller must remain unresolved"
    );
    assert!(
        out.contains("pkg_a/caller.rs:2") && out.contains("[same-dir]"),
        "expected same-dir soft caller marker in:\n{out}"
    );
    assert!(
        out.contains("pkg_c/caller.rs:2") && out.contains("[unresolved]"),
        "expected unresolved caller with marker in:\n{out}"
    );
    assert_matches_full_resolution(&ws, &cfg);
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn fts_fallback_exact_then_or_then_prefix_ranked_by_callers() {
    let (ws, cfg, _g) = temp_pair("fts-fallback");
    write_file(&ws, "src/hot.rs", "fn render_widget_panel() -> i32 { 1 }\n");
    write_file(
        &ws,
        "src/cold.rs",
        "pub fn render_widget_summary() -> i32 { 2 }\n",
    );
    write_file(
        &ws,
        "src/c1.rs",
        "pub fn c1() -> i32 { render_widget_panel() }\n",
    );
    write_file(
        &ws,
        "src/c2.rs",
        "pub fn c2() -> i32 { render_widget_panel() }\n",
    );
    write_file(
        &ws,
        "src/c3.rs",
        "pub fn c3() -> i32 { render_widget_panel() }\n",
    );
    write_file(
        &ws,
        "src/tok.rs",
        "pub fn tokenize_payload() -> i32 { 3 }\n",
    );

    // Stage 1 (FTS AND quoted): matches both, ranks by callers first (hot > cold despite pub).
    let out_and = explore(&ws, &cfg, &req("render widget")).unwrap();
    let hot_pos = out_and
        .find("render_widget_panel")
        .expect("hot match in AND FTS");
    let cold_pos = out_and
        .find("render_widget_summary")
        .expect("cold match in AND FTS");
    assert!(
        hot_pos < cold_pos,
        "symbol with more callers must rank ahead of unused pub symbol:\n{out_and}"
    );

    // Stage 2 (FTS OR quoted): one valid token + one missing token falls back to OR.
    let out_or = explore(&ws, &cfg, &req("render_widget_panel nonexistent_zebra")).unwrap();
    assert!(
        out_or.contains("render_widget_panel"),
        "OR quoted fallback should match render_widget_panel:\n{out_or}"
    );

    // Stage 3 (FTS prefix on longest token): neither AND nor OR matches whole token.
    let out_prefix = explore(&ws, &cfg, &req("ab tokeniz")).unwrap();
    assert!(
        out_prefix.contains("tokenize_payload"),
        "prefix fallback on longest token should match tokenize_payload:\n{out_prefix}"
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn outline_requires_path_and_allows_empty_query() {
    let (ws, cfg, _g) = temp_pair("outline-path");
    write_file(&ws, "src/lib.rs", "pub fn alpha() {}\npub fn beta() {}\n");

    let mut missing = req("src/lib.rs");
    missing.mode = ExploreMode::Outline;
    missing.path = None;
    let err = explore(&ws, &cfg, &missing).unwrap_err();
    assert!(
        err.to_ascii_lowercase().contains("path"),
        "outline without path must error mentioning path, got: {err}"
    );

    let mut ok_req = req("");
    ok_req.mode = ExploreMode::Outline;
    ok_req.path = Some("src/lib.rs".into());
    let out = explore(&ws, &cfg, &ok_req).unwrap();
    assert!(out.contains("alpha") && out.contains("beta"), "{out}");
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn sync_skips_unparseable_file_counts_it_and_continues() {
    let (ws, cfg, _g) = temp_pair("parse-skip");
    write_file(&ws, "src/good.rs", "pub fn healthy() -> i32 { 42 }\n");
    write_file(&ws, "src/broken.rs", "fn {{{ @@@ not valid rust\n");
    std::fs::write(ws.join("src/corrupt.rs"), b"\x00\xff\xfe\xfd").unwrap();

    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.indexed, 1, "good.rs should be indexed: {stats:?}");
    assert_eq!(
        stats.skipped, 2,
        "broken.rs and corrupt.rs should be counted as skipped: {stats:?}"
    );

    let (ws2, cfg2, _g2) = temp_pair("parse-skip-render");
    write_file(&ws2, "src/good.rs", "pub fn healthy() -> i32 { 42 }\n");
    write_file(&ws2, "src/broken.rs", "fn {{{ @@@ not valid rust\n");
    let out = explore(&ws2, &cfg2, &req("healthy")).unwrap();
    assert!(out.contains("healthy"), "{out}");
    assert!(
        out.contains("skipped 1"),
        "expected skipped count in:\n{out}"
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    let _ = std::fs::remove_dir_all(ws2.parent().unwrap());
}

#[test]
fn external_file_edit_triggers_watch_mark_dirty_within_ttl() {
    let (ws, cfg, _g) = temp_pair("watch-dirty");
    write_file(&ws, "src/lib.rs", "pub fn alpha_watch_v1() -> i32 { 1 }\n");

    // Initial sync establishes the DB and workspace file_watch baseline.
    let out1 = explore(&ws, &cfg, &req("alpha_watch_v1")).unwrap();
    assert!(out1.contains("alpha_watch_v1"), "{out1}");

    // Modify file directly on disk (bypassing agent write tools and mark_dirty)
    // and ensure mtime/size changes within HASH_TTL_MS.
    write_file(
        &ws,
        "src/lib.rs",
        "pub fn alpha_watch_v1() -> i32 { 1 }\npub fn beta_watch_v2_external() -> i32 { 2 }\n",
    );

    // Syncing again polls file_watch -> mark_dirty and re-indexes the changed file.
    let out2 = explore(&ws, &cfg, &req("beta_watch_v2_external")).unwrap();
    assert!(
        out2.contains("beta_watch_v2_external"),
        "file_watch should mark externally edited file dirty and re-index it:\n{out2}"
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

fn match_lines(out: &str) -> Vec<&str> {
    let Some(start) = out.find("Matches:\n") else {
        return Vec::new();
    };
    out[start + "Matches:\n".len()..]
        .lines()
        .take_while(|line| {
            !line.is_empty()
                && !line.starts_with("... truncated:")
                && !line.starts_with("Ambiguous:")
                && !line.starts_with("Definition:")
                && !line.starts_with("Callers:")
                && !line.starts_with("Callees:")
                && !line.starts_with("Impact:")
                && !line.starts_with("Imports/Extends:")
        })
        .collect()
}

#[test]
fn path_score_ranks_matching_file_in_top_five_of_matches() {
    let (ws, cfg, _g) = temp_pair("path-rank-ac1");
    for name in ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"] {
        write_file(
            &ws,
            &format!("src/{name}/service.ts"),
            "export function load() { return 1; }\nexport function save() { return 2; }\n",
        );
    }
    write_file(
        &ws,
        "src/channel-pairing/pairingStore.ts",
        "export function load() { return 1; }\nexport function save() { return 2; }\n",
    );

    let out = explore(&ws, &cfg, &req("channel pairing")).unwrap();
    let matches = match_lines(&out);
    assert!(
        matches
            .iter()
            .take(5)
            .any(|l| l.contains("src/channel-pairing/pairingStore.ts")),
        "expected pairingStore.ts in first 5 matches:\n{out}"
    );

    let mut filtered_miss = req("channel pairing");
    filtered_miss.path = Some("src/alpha".into());
    let out_miss = explore(&ws, &cfg, &filtered_miss).unwrap();
    assert!(
        out_miss.contains("No symbol matched"),
        "path= filter should exclude non-matching directory:\n{out_miss}"
    );

    let mut filtered_hit = req("channel pairing");
    filtered_hit.path = Some("src/channel-pairing".into());
    let out_hit = explore(&ws, &cfg, &filtered_hit).unwrap();
    assert!(
        match_lines(&out_hit)
            .iter()
            .any(|l| l.contains("src/channel-pairing/pairingStore.ts")),
        "path= filter should keep matching directory:\n{out_hit}"
    );

    // Ensure render() lets path relevance lift a hit ahead of higher-caller distractors.
    let (ws2, cfg2, _g2) = temp_pair("path-rank-callers");
    for i in 0..6 {
        write_file(
            &ws2,
            &format!("src/other{i}/service.ts"),
            "export function fetch_state() { return 1; }\n",
        );
        for c in 0..3 {
            write_file(
                &ws2,
                &format!("src/other{i}/caller{c}.ts"),
                "import { fetch_state } from './service';\nexport function run() { return fetch_state(); }\n",
            );
        }
    }
    write_file(
        &ws2,
        "src/channel-pairing/pairingStore.ts",
        "export function fetch_state() { return 0; }\n",
    );

    let out2 = explore(
        &ws2,
        &cfg2,
        &req("channel pairing fetch_state missing_extra_word"),
    )
    .unwrap();
    assert!(
        match_lines(&out2)
            .iter()
            .take(5)
            .any(|l| l.contains("src/channel-pairing/pairingStore.ts")),
        "expected path match to outrank higher-caller distractors in top 5:\n{out2}"
    );

    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    let _ = std::fs::remove_dir_all(ws2.parent().unwrap());
}

#[test]
fn path_token_splitting_handles_separators_and_camel_case() {
    let (ws, cfg, _g) = temp_pair("path-split-ac2");
    for i in 0..4 {
        write_file(
            &ws,
            &format!("src/d{i}.ts"),
            "export function noop() { return 0; }\n",
        );
    }
    write_file(
        &ws,
        "src/channel-pairing/pairingStore.ts",
        "export function load() { return 1; }\nexport function save() { return 2; }\n",
    );
    write_file(
        &ws,
        "src/audio_pipeline/voice.bridge.ts",
        "export function run() { return 3; }\n",
    );
    write_file(
        &ws,
        "src/http/HTTPServer.ts",
        "export function serve() { return 4; }\n",
    );

    for (query, expected) in [
        ("pairing store", "src/channel-pairing/pairingStore.ts"),
        ("pairing", "src/channel-pairing/pairingStore.ts"),
        ("pairingStore", "src/channel-pairing/pairingStore.ts"),
        ("audio pipeline", "src/audio_pipeline/voice.bridge.ts"),
        ("voice bridge", "src/audio_pipeline/voice.bridge.ts"),
        ("http server", "src/http/HTTPServer.ts"),
        (
            r"src\channel-pairing\pairingStore.ts",
            "src/channel-pairing/pairingStore.ts",
        ),
    ] {
        let out = explore(&ws, &cfg, &req(query)).unwrap();
        assert!(
            match_lines(&out).iter().any(|l| l.contains(expected)),
            "query `{query}` should match `{expected}`:\n{out}"
        );
    }

    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn exact_symbol_name_keeps_priority_over_path_matches() {
    let (ws, cfg, _g) = temp_pair("path-exact-ac3");
    write_file(
        &ws,
        "src/unrelated/impl.ts",
        "export function pairing() { return 1; }\n",
    );
    write_file(
        &ws,
        "src/channel-pairing/pairingStore.ts",
        "export function load() { return 1; }\nexport function save() { return 2; }\n",
    );

    let out = explore(&ws, &cfg, &req("pairing")).unwrap();
    let matches = match_lines(&out);
    let first = matches.first().copied().unwrap_or("");
    assert!(
        first.contains("src/unrelated/impl.ts") && first.contains("pairing"),
        "exact symbol match must stay first:\n{out}"
    );

    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn migrates_v3_index_in_place_and_backfills_unchanged_files() {
    let (ws, cfg, _g) = temp_pair("path-migrate-ac4");
    for i in 0..5 {
        write_file(
            &ws,
            &format!("src/m{i}.ts"),
            "export function load() { return 1; }\n",
        );
    }
    write_file(
        &ws,
        "src/channel-pairing/pairingStore.ts",
        "export function load() { return 1; }\nexport function save() { return 2; }\n",
    );

    // Populate a valid index with current file hashes/mtimes/symbols/edges.
    explore(&ws, &cfg, &req("load")).unwrap();

    // Downgrade DB to beta schema v3 (no path_tokens column, 3-column FTS5).
    let conn = open_db(&ws, &cfg);
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP TRIGGER IF EXISTS symbols_fts_ai;
         DROP TRIGGER IF EXISTS symbols_fts_ad;
         DROP TRIGGER IF EXISTS symbols_fts_au;
         DROP TABLE IF EXISTS symbols_fts;
         CREATE TABLE symbols_v3 (
           id         INTEGER PRIMARY KEY,
           file_id    INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
           name       TEXT NOT NULL,
           qualified  TEXT NOT NULL,
           kind       TEXT NOT NULL,
           signature  TEXT NOT NULL,
           start_line INTEGER NOT NULL,
           end_line   INTEGER NOT NULL,
           parent_id  INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
           exported   INTEGER NOT NULL DEFAULT 0
         );
         INSERT INTO symbols_v3(id, file_id, name, qualified, kind, signature, start_line, end_line, parent_id, exported)
           SELECT id, file_id, name, qualified, kind, signature, start_line, end_line, parent_id, exported FROM symbols;
         DROP TABLE symbols;
         ALTER TABLE symbols_v3 RENAME TO symbols;
         CREATE INDEX symbols_name ON symbols(name);
         CREATE INDEX symbols_file ON symbols(file_id);
         CREATE VIRTUAL TABLE symbols_fts USING fts5(name, qualified, signature, content='symbols', content_rowid='id');
         CREATE TRIGGER symbols_fts_ai AFTER INSERT ON symbols BEGIN
           INSERT INTO symbols_fts(rowid, name, qualified, signature)
           VALUES (new.id, new.name, new.qualified, new.signature);
         END;
         CREATE TRIGGER symbols_fts_ad AFTER DELETE ON symbols BEGIN
           INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified, signature)
           VALUES ('delete', old.id, old.name, old.qualified, old.signature);
         END;
         CREATE TRIGGER symbols_fts_au AFTER UPDATE ON symbols BEGIN
           INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified, signature)
           VALUES ('delete', old.id, old.name, old.qualified, old.signature);
           INSERT INTO symbols_fts(rowid, name, qualified, signature)
           VALUES (new.id, new.name, new.qualified, new.signature);
         END;
         INSERT INTO symbols_fts(symbols_fts) VALUES('rebuild');
         INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', '3');
         DELETE FROM meta WHERE key = 'path_tokens_version';
         INSERT OR REPLACE INTO meta(key, value) VALUES ('v3_sentinel', 'preserved');
         PRAGMA foreign_keys = ON;",
    )
    .unwrap();
    drop(conn);

    // Without changing any file on disk, explore migrates in-place and backfills.
    let out = explore(&ws, &cfg, &req("channel pairing")).unwrap();
    assert!(
        match_lines(&out)
            .iter()
            .take(5)
            .any(|l| l.contains("src/channel-pairing/pairingStore.ts")),
        "expected backfilled pairingStore.ts in first 5 matches:\n{out}"
    );
    assert!(
        !out.contains("Sync: indexed"),
        "expected in-place migration without re-indexing unchanged files:\n{out}"
    );

    let conn = open_db(&ws, &cfg);
    let schema_ver: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(schema_ver, "4");
    let sentinel: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'v3_sentinel'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sentinel, "preserved", "v3 DB must be migrated in-place");
    let fk_issues: i64 = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(1i64))
        .unwrap()
        .count() as i64;
    assert_eq!(fk_issues, 0, "expected no foreign key violations");
    conn.execute(
        "INSERT INTO symbols_fts(symbols_fts) VALUES('integrity-check')",
        [],
    )
    .unwrap();

    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

#[test]
fn incremental_sync_updates_path_search_on_rename_and_delete() {
    let (ws, cfg, _g) = temp_pair("path-rename-delete-ac5");
    write_file(
        &ws,
        "src/legacy-billing/oldLedger.ts",
        "export function record() { return 1; }\n",
    );
    write_file(
        &ws,
        "src/other/keep.ts",
        "export function keep() { return 2; }\n",
    );

    let out1 = explore(&ws, &cfg, &req("legacy billing")).unwrap();
    assert!(
        match_lines(&out1)
            .iter()
            .any(|l| l.contains("src/legacy-billing/oldLedger.ts")),
        "expected initial path match:\n{out1}"
    );

    std::fs::create_dir_all(ws.join("src/modern-payments")).unwrap();
    std::fs::rename(
        ws.join("src/legacy-billing/oldLedger.ts"),
        ws.join("src/modern-payments/newLedger.ts"),
    )
    .unwrap();

    let out_new = explore(&ws, &cfg, &req("modern payments")).unwrap();
    assert!(
        match_lines(&out_new)
            .iter()
            .any(|l| l.contains("src/modern-payments/newLedger.ts")),
        "expected renamed path match:\n{out_new}"
    );
    let out_old = explore(&ws, &cfg, &req("legacy billing")).unwrap();
    assert!(
        out_old.contains("No symbol matched"),
        "old path should not match after rename:\n{out_old}"
    );

    std::fs::remove_file(ws.join("src/modern-payments/newLedger.ts")).unwrap();
    let out_del = explore(&ws, &cfg, &req("modern payments")).unwrap();
    assert!(
        out_del.contains("No symbol matched"),
        "deleted file path should not match:\n{out_del}"
    );
    let out_keep = explore(&ws, &cfg, &req("keep")).unwrap();
    assert!(
        match_lines(&out_keep)
            .iter()
            .any(|l| l.contains("src/other/keep.ts")),
        "unrelated file should remain indexed:\n{out_keep}"
    );

    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}
