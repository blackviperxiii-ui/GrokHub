//! Concept search: doc comments, split identifiers and ranking.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::background::{self, Budget};
use super::extract::{self, Lang};
use super::search;
use super::{cancel_indexing, db_path, explore, ExploreMode, ExploreRequest};

struct Fixture {
    base: PathBuf,
    ws: PathBuf,
    cfg: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "grokhub-search-{tag}-{}-{}",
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
        std::fs::create_dir_all(&f.ws).unwrap();
        std::fs::create_dir_all(&f.cfg).unwrap();
        f
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.ws.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn ask(&self, query: &str) -> String {
        explore(&self.ws, &self.cfg, &req(query)).unwrap()
    }

    fn db(&self) -> Connection {
        Connection::open(db_path(&self.ws, &self.cfg)).unwrap()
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
        mode: ExploreMode::Search,
        include_source: false,
        max_chars: Some(20_000),
        ..ExploreRequest::default()
    }
}

/// Files in the order their first match is listed.
fn files(out: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for line in out.lines().skip_while(|l| *l != "Matches:").skip(1) {
        if line.starts_with(' ') || !line.contains("  ") {
            continue;
        }
        let file = line.split(':').next().unwrap().to_string();
        if !seen.contains(&file) {
            seen.push(file);
        }
    }
    seen
}

/// One function in the language its path names.
fn source(path: &str, doc: &str, name: &str, body: &str) -> String {
    let doc_in = |mark: &str| {
        if doc.is_empty() {
            String::new()
        } else {
            format!("{mark} {doc}\n")
        }
    };
    let words: Vec<&str> = body.split(' ').collect();
    let calls = |sep: &str| {
        words
            .iter()
            .map(|w| format!("    {w}();{sep}\n"))
            .collect::<String>()
    };
    match path.rsplit('.').next().unwrap() {
        "rs" => format!("{}pub fn {name}() {{\n{}}}\n", doc_in("///"), calls(";")),
        "py" => {
            let doc = if doc.is_empty() {
                String::new()
            } else {
                format!("    \"\"\"{doc}\"\"\"\n")
            };
            format!("def {name}():\n{doc}{}", calls(""))
        }
        "go" => format!(
            "package app\n\n{}func {name}() {{\n{}}}\n",
            doc_in("//"),
            calls("")
        ),
        _ => format!(
            "{}export function {name}() {{\n{}}}\n",
            doc_in("//"),
            calls(";")
        ),
    }
}

/// (path, doc, name, calls in the body, the query that should find it)
const LABELED: &[(&str, &str, &str, &str, &str)] = &[
    (
        "server/auth.rs",
        "Validates the session credential sent with each request.",
        "check_token",
        "decode verify",
        "session credential validation",
    ),
    (
        "server/throttle.rs",
        "",
        "enforce_rate_limit",
        "take_token refill_bucket",
        "rate limiting",
    ),
    (
        "server/net.rs",
        "Waits longer after each failed attempt before trying again.",
        "backoff_delay",
        "pow jitter",
        "retry backoff",
    ),
    (
        "server/store.rs",
        "Writes pending changes to disk in one transaction.",
        "flush",
        "begin commit",
        "flush pending changes to disk",
    ),
    (
        "server/pool.rs",
        "",
        "acquire_connection",
        "lock wait_idle",
        "acquiring a database connection",
    ),
    (
        "server/crypto.rs",
        "Derives a salted hash from a password.",
        "kdf",
        "argon2 salt",
        "password hashing",
    ),
    (
        "server/mail.rs",
        "Sends the weekly digest email to subscribers.",
        "deliver",
        "render_template smtp_send",
        "send digest email",
    ),
    (
        "server/gc.rs",
        "Removes expired entries from the cache.",
        "sweep",
        "retain is_expired",
        "expired cache cleanup",
    ),
    (
        "server/img.rs",
        "",
        "resize_thumbnail",
        "decode_png scale_bilinear",
        "resizing thumbnails",
    ),
    (
        "server/audit.rs",
        "Records who changed a setting and when.",
        "record",
        "insert_row now",
        "audit log of setting changes",
    ),
    (
        "web/cart.ts",
        "",
        "calculateShippingCost",
        "lookupZone weightTotal",
        "shipping cost calculation",
    ),
    (
        "web/forms.ts",
        "Checks that an email address is well formed.",
        "validate",
        "matchPattern trim",
        "email address validation",
    ),
    (
        "web/hooks.ts",
        "Delays calling the handler until typing stops.",
        "useDebounce",
        "setTimeout clearTimeout",
        "debounce typing",
    ),
    (
        "web/i18n.ts",
        "",
        "translateMessage",
        "loadCatalog formatPlural",
        "translate messages",
    ),
    (
        "web/theme.ts",
        "Switches between light and dark appearance.",
        "toggle",
        "applyPalette persist",
        "dark mode toggle",
    ),
    (
        "web/upload.ts",
        "",
        "uploadFileInChunks",
        "sliceBlob postChunk",
        "chunked file upload",
    ),
    (
        "web/money.ts",
        "Formats an amount in the customer's currency.",
        "fmt",
        "numberFormat locale",
        "currency formatting",
    ),
    (
        "web/nav.ts",
        "",
        "buildBreadcrumbTrail",
        "matchRoute parentLink",
        "breadcrumbs",
    ),
    (
        "web/poll.ts",
        "Fetches new notifications every thirty seconds.",
        "start",
        "setInterval getUnread",
        "polling notifications",
    ),
    (
        "web/guard.ts",
        "Redirects signed-out visitors to the login page.",
        "requireUser",
        "navigate readCookie",
        "redirect to login",
    ),
    (
        "jobs/report.py",
        "",
        "export_monthly_invoice",
        "render_pdf sum_lines",
        "monthly invoice export",
    ),
    (
        "jobs/geo.py",
        "Computes the great-circle distance between two coordinates.",
        "haversine",
        "radians atan2",
        "distance between coordinates",
    ),
    (
        "jobs/ingest.py",
        "",
        "parse_csv_rows",
        "open_reader strip_header",
        "parsing csv",
    ),
    (
        "jobs/dedupe.py",
        "Drops duplicate customers that share a phone number.",
        "merge",
        "group_by keep_newest",
        "duplicate customer detection",
    ),
    (
        "jobs/forecast.py",
        "",
        "moving_average",
        "window rolling_sum",
        "moving average forecast",
    ),
    (
        "svc/health.go",
        "Reports whether dependencies are reachable.",
        "Probe",
        "pingDatabase pingQueue",
        "health check",
    ),
    (
        "svc/queue.go",
        "",
        "PublishOrderEvent",
        "marshal send",
        "publish order events",
    ),
    (
        "svc/shutdown.go",
        "Drains in-flight requests before the server stops.",
        "Graceful",
        "closeListener waitGroup",
        "graceful shutdown",
    ),
    (
        "svc/compress.go",
        "",
        "GzipResponseBody",
        "newWriter copyStream",
        "compress response",
    ),
    (
        "svc/metrics.go",
        "Counts requests per status code.",
        "Observe",
        "incCounter label",
        "request count metrics",
    ),
];

fn labeled_fixture(tag: &str) -> Fixture {
    let f = Fixture::new(tag);
    for (path, doc, name, body, _) in LABELED {
        f.write(path, &source(path, doc, name, body));
    }
    // Other code that shares single words with the queries.
    let verbs = [
        "load", "save", "update", "list", "build", "check", "send", "parse", "format", "count",
    ];
    let nouns = [
        "user", "order", "file", "request", "cache", "server", "event", "message", "session",
        "customer", "status", "page",
    ];
    let exts = ["rs", "ts", "py", "go"];
    for i in 0..120 {
        let (v, n) = (verbs[i % 10], nouns[(i / 10) % 12]);
        let other = nouns[(i * 7 + 3) % 12];
        let path = format!("misc/part{i}.{}", exts[i % 4]);
        let doc = format!("Handles the {n} for one {other}.");
        let mut text = source(&path, &doc, &format!("{v}_{n}_{i}"), "helper_call");
        let more = source(&path, "", &format!("get_{other}_id{i}"), "lookup");
        text.push_str(more.trim_start_matches("package app\n\n"));
        f.write(&path, &text);
    }
    f
}

#[test]
fn labeled_queries_find_their_file_in_the_top_five() {
    let f = labeled_fixture("labeled");
    f.ask("warm");
    let mut misses = Vec::new();
    let mut slowest = Duration::ZERO;
    for (path, _, _, _, query) in LABELED {
        let start = Instant::now();
        let out = f.ask(query);
        let mut took = start.elapsed();
        // A busy machine can delay one call; the best of three counts.
        for _ in 0..2 {
            if took < Duration::from_millis(300) {
                break;
            }
            let start = Instant::now();
            f.ask(query);
            took = took.min(start.elapsed());
        }
        slowest = slowest.max(took);
        if !files(&out).iter().take(5).any(|p| p == path) {
            misses.push(format!("{query} -> {path}\n{out}"));
        }
    }
    eprintln!("found {} of 30, slowest {slowest:?}", 30 - misses.len());
    assert!(misses.len() <= 6, "{}", misses.join("\n"));
    assert!(slowest < Duration::from_millis(300), "{slowest:?}");
}

#[test]
fn identifiers_split_and_word_forms_meet() {
    assert_eq!(
        search::split("parseHTTPResponse_v2 now"),
        ["parse", "http", "response", "v2", "now"]
    );
    for group in [
        &[
            "validate",
            "validates",
            "validated",
            "validating",
            "validation",
        ][..],
        &["retry", "retries"],
        &["stop", "stopped", "stopping", "stops"],
        &["cache", "cached", "caching", "caches"],
        &["notify", "notification", "notifications"],
        &["serialize", "serialization"],
        &["parse", "parsing", "parsed"],
    ] {
        for w in group {
            assert_eq!(search::stem(w), search::stem(group[0]), "{w}");
        }
    }
}

#[test]
fn doc_comments_are_read_in_each_language() {
    let cases: &[(Lang, &str, &str, &str)] = &[
        (
            Lang::Rust,
            "// stray\n\n/// Opens the\n/// door.\n#[derive(\n    Debug,\n)]\npub struct Door;\n",
            "Door",
            "Opens the door.",
        ),
        (
            Lang::TypeScript,
            "/**\n * Loads the cart.\n */\nexport const loadCart = () => 1;\n",
            "loadCart",
            "Loads the cart.",
        ),
        (
            Lang::Python,
            "def f(\n    a,\n):\n    \"\"\"Adds tax.\n\n    Twice.\n    \"\"\"\n    return a\n",
            "f",
            "Adds tax. Twice.",
        ),
        (
            Lang::Go,
            "package a\n\n// Server holds state.\ntype Server struct{}\n",
            "Server",
            "Server holds state.",
        ),
        (
            Lang::Java,
            "class A {\n  /** Runs it. */\n  @Override\n  public void run() {}\n}\n",
            "run",
            "Runs it.",
        ),
        (
            Lang::CSharp,
            "class A {\n  /// <summary>Saves it.</summary>\n  public void Save() {}\n}\n",
            "Save",
            "Saves it.",
        ),
        (
            Lang::Ruby,
            "# Greets people.\ndef greet\nend\n",
            "greet",
            "Greets people.",
        ),
        (Lang::Rust, "// unrelated\n\npub fn bare() {}\n", "bare", ""),
    ];
    for (lang, src, name, want) in cases {
        let parsed = extract::parse_file(src, *lang).unwrap();
        let sym = parsed.symbols.iter().find(|s| s.name == *name).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let got = extract::doc_comment(&lines, *lang, &sym.kind, sym.start_line, sym.end_line);
        assert_eq!(got, *want, "{src}");
    }
}

#[test]
fn search_follows_edits_and_the_path_filter() {
    let f = Fixture::new("edits");
    f.write(
        "a/one.ts",
        "/** Encrypts the payload. */\nexport function sealBox() {}\n",
    );
    f.write("b/two.ts", "export function openBox() {}\n");
    assert_eq!(
        f.ask("where is the payload encrypted?"),
        "Sync: indexed 2, changed 0, removed 0\nMatches:\na/one.ts:2-2  function  sealBox  function sealBox()\n    Encrypts the payload.\n"
    );
    let elsewhere = ExploreRequest {
        path: Some("b".into()),
        ..req("payload")
    };
    assert_eq!(
        explore(&f.ws, &f.cfg, &elsewhere).unwrap(),
        "No symbol matched `payload`. Try grep with that query.\n"
    );
    // The default mode falls back to search; symbol lookup does not.
    let auto = ExploreRequest {
        mode: ExploreMode::Auto,
        ..req("payload")
    };
    assert_eq!(files(&explore(&f.ws, &f.cfg, &auto).unwrap()), ["a/one.ts"]);
    let symbol = ExploreRequest {
        mode: ExploreMode::Symbol,
        ..req("payload")
    };
    assert_eq!(
        explore(&f.ws, &f.cfg, &symbol).unwrap(),
        "No symbol matched `payload`. Try grep with that query.\n"
    );

    f.write(
        "a/one.ts",
        "/** Signs the manifest. */\nexport function sealBox() {}\n",
    );
    assert_eq!(files(&f.ask("manifest")), ["a/one.ts"]);
    assert!(files(&f.ask("payload")).is_empty());
    f.db()
        .execute(
            "INSERT INTO symbols_fts(symbols_fts) VALUES('integrity-check')",
            [],
        )
        .unwrap();
}

#[test]
fn an_older_cache_gains_search_without_reindexing() {
    let f = Fixture::new("older");
    f.write("one.rs", "/// Encrypts the payload.\npub fn seal() {}\n");
    f.ask("seal");
    f.db()
        .execute_batch(
            "DROP TRIGGER symbols_fts_ai; DROP TRIGGER symbols_fts_ad; DROP TRIGGER symbols_fts_au;
             DROP TABLE symbols_fts; DROP TABLE search_backfill;
             ALTER TABLE symbols DROP COLUMN terms; ALTER TABLE symbols DROP COLUMN doc;
             ALTER TABLE symbols DROP COLUMN body; ALTER TABLE symbols DROP COLUMN place;
             CREATE VIRTUAL TABLE symbols_fts USING fts5(name, qualified, signature, path_tokens, content='symbols', content_rowid='id');
             DELETE FROM meta WHERE key = 'search_version';",
        )
        .unwrap();
    assert_eq!(
        f.ask("payload"),
        "Matches:\none.rs:2-2  function  seal  pub fn seal()\n    Encrypts the payload.\n"
    );
}

#[test]
fn an_early_search_mixes_indexed_and_scanned_files() {
    let f = Fixture::new("early");
    for i in 0..80 {
        f.write(&format!("m{i:02}.rs"), &format!("pub fn part{i}() {{}}\n"));
    }
    f.write(
        "m00.rs",
        "/// Rotates the signing key.\npub fn rotate() {}\n",
    );
    f.write("zz.rs", "/// Revokes a signing key.\npub fn revoke() {}\n");
    background::hold(&f.ws, &f.cfg, 1);
    super::warm_up(&f.ws, &f.cfg);
    background::wait_held(&f.ws, &f.cfg);
    let quick = Budget {
        wait: Duration::from_millis(20),
        scan: Duration::from_secs(60),
        wanted: Duration::from_millis(20),
    };
    let root = f.ws.canonicalize().unwrap();
    let out =
        background::answer(&root, &f.cfg, &req("signing key"), &[], quick, &|| false).unwrap();
    assert!(
        out.starts_with("Index: 24 of 81 files covered (29%)"),
        "{out}"
    );
    let mut got = files(&out);
    got.sort();
    assert_eq!(got, ["m00.rs", "zz.rs"], "{out}");
}
