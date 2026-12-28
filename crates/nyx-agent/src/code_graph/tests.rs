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

    write_file(&ws, "b.rs", "pub fn external_change() {}\n");
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.changed, 1);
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

    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.changed, 1);
    assert_eq!(symbol_names(&open_db(&ws, &cfg)), vec!["external_change"]);

    let out = crate::tools::dispatch(
        &ctx,
        "write",
        r#"{"path":"new.rs","content":"pub fn created() {}\n"}"#,
    );
    assert!(!out.failed, "{}", out.text);
    let (_, stats) = super::sync::sync_workspace(&ws, &cfg).unwrap();
    assert_eq!(stats.indexed, 1);
    assert_eq!(
        symbol_names(&open_db(&ws, &cfg)),
        vec!["created", "external_change"]
    );
    let _ = std::fs::remove_dir_all(ws.parent().unwrap());
}

fn edge_snapshot(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT f.path, e.kind, e.dst_name, e.line, COALESCE(df.path, ''), COALESCE(d.name, '')
         FROM edges e
         JOIN files f ON f.id = e.src_file
         LEFT JOIN symbols d ON d.id = e.dst_symbol
         LEFT JOIN files df ON df.id = d.file_id
         ORDER BY 1, 2, 3, 4, 5, 6",
    )
    .unwrap()
    .query_map([], |r| {
        Ok(format!(
            "{}|{}|{}|{}|{}|{}",
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?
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
    assert!(
        refs.iter().any(|e| e.contains("|ambient|")),
        "fixture must contain an ambient reference: {refs:?}"
    );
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
