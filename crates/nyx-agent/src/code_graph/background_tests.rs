//! Indexing in the background: early answers, cancelling and resuming.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::background::{self, Budget};
use super::extract::{self, Lang};
use super::{cancel_indexing, db_path, explore, is_indexing, warm_up, ExploreMode, ExploreRequest};

struct Fixture {
    base: PathBuf,
    ws: PathBuf,
    cfg: PathBuf,
}

impl Fixture {
    /// `n` files `m0000.rs`.. each defining `step{i}` and calling the next.
    fn new(tag: &str, n: usize) -> Self {
        let base = std::env::temp_dir().join(format!(
            "grokhub-codeindex-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let f = Self {
            ws: base.join("ws"),
            cfg: base.join("cfg"),
            base,
        };
        std::fs::create_dir_all(f.ws.join("src")).unwrap();
        std::fs::create_dir_all(&f.cfg).unwrap();
        for i in 0..n {
            f.write(
                &format!("src/m{i:04}.rs"),
                &format!("pub fn step{i}() -> u32 {{\n    step{}() + 1\n}}\n", i + 1),
            );
        }
        f
    }

    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.ws.join(rel), text).unwrap();
    }

    fn count(&self, sql: &str) -> i64 {
        Connection::open(db_path(&self.ws, &self.cfg))
            .unwrap()
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    fn files(&self) -> i64 {
        self.count("SELECT count(*) FROM files")
    }

    fn hold(&self) {
        background::hold(&self.ws, &self.cfg, 1);
        warm_up(&self.ws, &self.cfg);
        background::wait_held(&self.ws, &self.cfg);
    }

    fn finish(&self) {
        background::release(&self.ws, &self.cfg);
        let until = Instant::now() + Duration::from_secs(120);
        while is_indexing(&self.ws, &self.cfg) {
            assert!(Instant::now() < until, "indexing never finished");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn ask(&self, req: &ExploreRequest, budget: Budget) -> String {
        let root = self.ws.canonicalize().unwrap();
        background::answer(&root, &self.cfg, req, &[], budget, &|| false).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        cancel_indexing(&self.ws, &self.cfg);
        background::release(&self.ws, &self.cfg);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn req(query: &str) -> ExploreRequest {
    ExploreRequest {
        query: query.into(),
        ..ExploreRequest::default()
    }
}

const QUICK: Budget = Budget {
    wait: Duration::from_millis(20),
    scan: Duration::from_secs(60),
    wanted: Duration::from_millis(20),
};

#[test]
fn the_first_answer_on_3000_files_comes_within_five_seconds() {
    let f = Fixture::new("large", 3000);
    background::hold(&f.ws, &f.cfg, 1);
    let start = Instant::now();
    let out = f.ask(&req("step2999"), background::BUDGET);
    let took = start.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(out.starts_with("Index: "), "{out}");
    assert!(out.contains(" of 3000 files covered ("), "{out}");
    assert!(
        out.contains("src/m2999.rs:1-3  function  step2999"),
        "{out}"
    );
    assert!(is_indexing(&f.ws, &f.cfg));
}

#[test]
fn an_early_answer_mixes_the_index_and_a_scan_and_indexing_goes_on() {
    let f = Fixture::new("early", 100);
    f.hold();

    // In the indexed part, with its callers resolved.
    let out = f.ask(&req("step5"), QUICK);
    assert!(
        out.starts_with("Index: 24 of 100 files covered (24%); the rest is still being indexed in the background. Scanned 76 of 76 other files for `step5`.\n"),
        "{out}"
    );
    assert!(
        out.contains("Callers:\nsrc/m0004.rs:2  step4  step5() + 1\n"),
        "{out}"
    );

    // Past the indexed part.
    let out = f.ask(&req("step90"), QUICK);
    assert!(out.contains("src/m0090.rs:1-3  function  step90"), "{out}");
    assert!(out.contains("Callers:\nsrc/m0089.rs:2  step89"), "{out}");

    let out = f.ask(
        &ExploreRequest {
            mode: ExploreMode::Outline,
            path: Some("src/m0080.rs".into()),
            ..ExploreRequest::default()
        },
        QUICK,
    );
    assert!(out.contains("src/m0080.rs:1-3  function  step80"), "{out}");

    let out = f.ask(&req("nowhere_at_all"), QUICK);
    assert!(out.contains("No symbol matched `nowhere_at_all`"), "{out}");

    f.finish();
    assert_eq!(f.files(), 100);
    let out = explore(&f.ws, &f.cfg, &req("step90")).unwrap();
    assert!(
        out.starts_with("Sync: indexed 100, changed 0, removed 0\n"),
        "{out}"
    );
    assert!(out.contains("Callers:\nsrc/m0089.rs:2  step89"), "{out}");
}

#[test]
fn scan_hits_beyond_those_read_are_listed_inside_the_budget() {
    let f = Fixture::new("hits", 80);
    for i in 30..70 {
        f.write(&format!("src/m{i:04}.rs"), "pub fn shared_name() {}\n");
    }
    f.hold();
    let out = f.ask(&req("shared_name"), QUICK);
    assert!(
        out.contains(
            "Found by scanning files not indexed yet:\nsrc/m0046.rs:1  pub fn shared_name() {}\n"
        ),
        "{out}"
    );
    let out = f.ask(
        &ExploreRequest {
            max_chars: Some(600),
            ..req("shared_name")
        },
        QUICK,
    );
    assert!(out.len() <= 600, "{}", out.len());
    assert!(
        out.starts_with("Index: 24 of 80 files covered (30%)"),
        "{out}"
    );
}

#[test]
fn cancelling_keeps_finished_batches_and_the_next_sync_resumes() {
    let f = Fixture::new("cancel", 100);
    assert!(!cancel_indexing(&f.ws, &f.cfg));
    f.hold();
    assert!(cancel_indexing(&f.ws, &f.cfg));
    assert!(!is_indexing(&f.ws, &f.cfg));
    assert_eq!(f.files(), 24);
    background::release(&f.ws, &f.cfg);

    let out = explore(&f.ws, &f.cfg, &req("step10")).unwrap();
    assert!(
        out.starts_with("Sync: indexed 76, changed 0, removed 0\n"),
        "{out}"
    );
    assert_eq!(f.files(), 100);
    // Every call but the last file's found its target.
    assert_eq!(
        f.count("SELECT count(*) FROM edges WHERE kind = 'calls' AND dst_symbol IS NOT NULL"),
        99
    );
}

#[test]
fn a_stopped_query_returns_and_leaves_indexing_running() {
    let f = Fixture::new("stop", 60);
    f.hold();
    let err = super::explore_until(&f.ws, &f.cfg, &req("step1"), &|| true).unwrap_err();
    assert_eq!(err, "stopped while the code index was building");
    assert!(is_indexing(&f.ws, &f.cfg));
    f.finish();
    assert_eq!(f.files(), 60);
}

#[test]
fn warm_up_builds_the_index_and_a_later_query_sees_edits() {
    let f = Fixture::new("warm", 60);
    warm_up(&f.ws, &f.cfg);
    f.finish();
    assert_eq!(f.files(), 60);
    f.write("src/m0003.rs", "pub fn renamed_step() {}\n");
    let out = explore(&f.ws, &f.cfg, &req("renamed_step")).unwrap();
    assert!(
        out.starts_with("Sync: indexed 60, changed 1, removed 0\n"),
        "{out}"
    );
    assert!(
        out.contains("src/m0003.rs:1-1  function  renamed_step"),
        "{out}"
    );
    let again = explore(&f.ws, &f.cfg, &req("renamed_step")).unwrap();
    assert!(again.starts_with("Matches:\n"), "{again}");
}

#[test]
fn a_query_joining_a_running_sync_sees_an_edit_made_after_it_began() {
    let f = Fixture::new("join", 60);
    f.hold();
    f.write("src/m0000.rs", "pub fn edited_later() {}\n");
    let (ws, cfg) = (f.ws.clone(), f.cfg.clone());
    let asking = std::thread::spawn(move || {
        let root = ws.canonicalize().unwrap();
        let patient = Budget {
            wait: Duration::from_secs(120),
            ..QUICK
        };
        background::answer(&root, &cfg, &req("edited_later"), &[], patient, &|| false).unwrap()
    });
    std::thread::sleep(Duration::from_millis(100));
    f.finish();
    let out = asking.join().unwrap();
    assert!(
        out.contains("src/m0000.rs:1-1  function  edited_later"),
        "{out}"
    );
}

#[test]
fn an_edge_belongs_to_the_innermost_symbol_around_it() {
    let src = "mod outer {\n    fn first() { one(); }\n    impl Thing {\n        fn second(&self) { two(); }\n    }\n    fn third() { three(); }\n}\nfn last() { four(); }\n";
    let parsed = extract::parse_file(src, Lang::Rust).unwrap();
    let calls: Vec<(&str, &str)> = parsed
        .edges
        .iter()
        .filter(|e| e.kind == "calls")
        .map(|e| {
            (
                parsed.symbols[e.src_symbol.unwrap()].name.as_str(),
                e.dst_name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("first", "one"),
            ("second", "two"),
            ("third", "three"),
            ("last", "four")
        ]
    );
    let kinds: Vec<&str> = parsed.symbols.iter().map(|s| s.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["module", "function", "impl", "method", "function", "function"]
    );
}

#[test]
fn a_signature_ends_before_a_windows_line_break() {
    let parsed = extract::parse_file("def greet(name)\r\n  name\r\nend\r\n", Lang::Ruby).unwrap();
    assert_eq!(parsed.symbols[0].signature, "def greet(name)");
}

/// The walk visits only listed kinds, so a match arm missing from the
/// lists would silently find nothing.
#[test]
fn every_kind_extraction_reads_is_visited() {
    let src = include_str!("extract.rs");
    let arms = |from: &str, to: &str| {
        let start = src.find(from).unwrap();
        let body = &src[start..start + src[start..].find(to).unwrap()];
        let mut kinds = Vec::new();
        let mut arm = String::new();
        for line in body.lines() {
            let t = line.trim();
            if (line.starts_with("        \"")) || (!arm.is_empty() && t.starts_with('|')) {
                arm.push_str(t);
                if let Some((head, _)) = arm.split_once("=>") {
                    kinds.extend(head.split('"').skip(1).step_by(2).map(str::to_string));
                    arm.clear();
                }
            } else {
                arm.clear();
            }
        }
        kinds
    };
    let defs = arms("fn rust_def(", "fn fill_qualified(");
    let edges = arms("fn rust_edges(", "fn contains_edges(");
    assert!(defs.len() > 40 && edges.len() > 40);
    for kind in defs {
        assert!(extract::DEF_KINDS.contains(&kind.as_str()), "{kind}");
    }
    for kind in edges {
        assert!(extract::EDGE_KINDS.contains(&kind.as_str()), "{kind}");
    }
}
