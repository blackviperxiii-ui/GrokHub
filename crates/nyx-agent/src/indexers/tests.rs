//! Spike-8a acceptance tests (design P5). Every path is built with
//! `std::path` and every fixture is written by the test, so they run the
//! same on Linux and Windows.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::fs::{Entry, IndexFs, RealFs};
use super::paths::{HostOs, PlatformDirs};
use super::power::PowerSource;
use super::system_state::SystemProbe;
use super::*;
use crate::harness::{grant_scope, revoke_grant, use_key_store_for, MemoryKeyStore, UserClick};

/// 2026-10-07T12:00:00Z
const NOW: u64 = 1_791_374_400_000;

/// Real disk, but every call is counted and every path remembered.
#[derive(Default)]
struct CountingFs {
    calls: AtomicUsize,
    touched: Mutex<Vec<PathBuf>>,
}

impl CountingFs {
    fn note(&self, p: &Path) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.touched.lock().unwrap().push(p.to_path_buf());
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn touched_text(&self) -> String {
        self.touched
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl IndexFs for CountingFs {
    fn list(&self, dir: &Path) -> std::io::Result<Vec<Entry>> {
        self.note(dir);
        RealFs.list(dir)
    }
    fn stat(&self, path: &Path) -> Option<Entry> {
        self.note(path);
        RealFs.stat(path)
    }
    fn read_head(&self, path: &Path, cap: u64) -> std::io::Result<Vec<u8>> {
        self.note(path);
        RealFs.read_head(path, cap)
    }
    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
        self.note(from);
        RealFs.copy(from, to)
    }
}

struct Power(bool);
impl PowerSource for Power {
    fn on_battery(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct CountingProbe(AtomicUsize);
impl SystemProbe for CountingProbe {
    fn disk(&self, _path: &Path) -> Option<(u64, u64)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Some((100_000_000_000, 40_000_000_000))
    }
    fn lines(&self, _program: &str, _args: &[&str]) -> Option<Vec<String>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
}

struct Fixture {
    cfg: PathBuf,
    src: PathBuf,
    keys: Arc<MemoryKeyStore>,
    fs: CountingFs,
    probe: CountingProbe,
    dirs: PlatformDirs,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cfg);
        let _ = std::fs::remove_dir_all(&self.src);
    }
}

impl Fixture {
    fn new(label: &str) -> Self {
        let cfg = crate::harness::test_dir(&format!("idx-{label}-cfg"));
        let src = crate::harness::test_dir(&format!("idx-{label}-src"));
        let keys = Arc::new(MemoryKeyStore::new());
        use_key_store_for(&cfg, keys.clone());
        let home = src.join("home");
        let dirs = PlatformDirs {
            os: HostOs::Linux,
            home: Some(home.clone()),
            appdata: None,
            local_appdata: None,
            program_data: None,
            config_home: Some(home.join(".config")),
            data_home: Some(home.join(".local").join("share")),
            system_data: Vec::new(),
        };
        Self {
            cfg,
            src,
            keys,
            fs: CountingFs::default(),
            probe: CountingProbe::default(),
            dirs,
        }
    }

    fn home(&self) -> PathBuf {
        self.src.join("home")
    }

    fn env<'a>(&'a self, now_ms: u64, quiet: bool, power: &'a Power) -> TickEnv<'a> {
        TickEnv {
            config_dir: &self.cfg,
            now_ms,
            quiet,
            power,
            fs: &self.fs,
            probe: &self.probe,
            dirs: &self.dirs,
        }
    }

    fn grant(&self, scope: &Scope) -> String {
        grant_scope(
            &self.cfg,
            scope,
            Some(&self.home()),
            UserClick::from_click(),
        )
        .unwrap()
        .id
    }

    fn nodes(&self) -> usize {
        scope_store(&self.cfg).node_file_count()
    }

    /// Every byte the cabin wrote under its config dir, as lossy text.
    fn config_bytes(&self) -> String {
        let mut out = String::new();
        let mut stack = vec![self.cfg.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push_str(&p.display().to_string());
                    out.push('\n');
                    out.push_str(&String::from_utf8_lossy(
                        &std::fs::read(&p).unwrap_or_default(),
                    ));
                    out.push('\n');
                }
            }
        }
        out
    }

    fn assert_no_egress(&self) {
        assert!(
            !hx::egress_path(&self.cfg).exists(),
            "indexers never write an egress line"
        );
    }
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn desktop_app(fx: &Fixture, file: &str, name: &str) {
    write(
        &fx.home()
            .join(".local")
            .join("share")
            .join("applications")
            .join(file),
        &format!("[Desktop Entry]\nType=Application\nName={name}\n"),
    );
}

fn ran(out: &TickOutcome) -> (usize, usize) {
    match out {
        TickOutcome::Ran { written, known, .. } => (*written, *known),
        other => panic!("expected Ran, got {other:?}"),
    }
}

/// P5: every scope is off on boot, so the indexers read nothing at all.
#[test]
fn all_scopes_off_on_boot_reads_nothing() {
    let fx = Fixture::new("boot");
    write(&fx.home().join("Documents").join("notes.md"), "# Plan\n");
    let mut sched = Scheduler::default();
    let power = Power(false);
    for i in 0..5 {
        assert_eq!(
            sched.tick(&fx.env(NOW + i * RESCAN_MS, false, &power)),
            TickOutcome::Idle
        );
    }
    assert_eq!(
        fx.fs.calls(),
        0,
        "zero indexer reads: {}",
        fx.fs.touched_text()
    );
    assert_eq!(fx.probe.0.load(Ordering::SeqCst), 0);
    assert!(!fx.cfg.join("amr").exists(), "nothing written");
    fx.assert_no_egress();
}

/// Bodies of the summary nodes from `source`, sorted.
fn summaries(fx: &Fixture, source: &str) -> Vec<String> {
    let mut out: Vec<String> = scope_store(&fx.cfg)
        .nodes_from(source)
        .into_iter()
        .map(|n| n.body)
        .collect();
    out.sort();
    out
}

/// No listed path ends in a file name: the walk lists folders, opens no file.
fn assert_no_file_read(fx: &Fixture, names: &[&str]) {
    let touched = fx.fs.touched_text();
    for never in names {
        assert!(
            !touched
                .lines()
                .any(|l| l.ends_with(never) || l.contains(".ssh")),
            "{never} was touched:\n{touched}"
        );
    }
}

/// AC-1: a folder of 320 game files writes one sealed summary fact, "Has
/// Call of Duty HQ and World of Warcraft installed on this computer", and
/// no per-file memory; the rescan bumps its evidence and adds no row. The
/// `.ssh` key inside is never listed or read.
#[test]
fn a_folder_grant_writes_one_games_summary_and_reads_no_file() {
    let fx = Fixture::new("files");
    let lib = fx.home().join("Library");
    let wow = lib.join("World of Warcraft").join("Data").join("data");
    for k in 0..200 {
        write(&wow.join(format!("{k:04}.idx")), "fixture idx\n");
    }
    let cod = lib
        .join("SteamLibrary")
        .join("steamapps")
        .join("common")
        .join("Call of Duty HQ")
        .join("zone");
    for k in 0..120 {
        write(&cod.join(format!("f{k}.ff")), "fixture ff\n");
    }
    write(
        &lib.join(".ssh").join("id_ed25519"),
        "FIXTURE-PRIVATE-KEY-MATERIAL\n",
    );
    let scope = Scope::Files(lib.display().to_string());
    fx.grant(&scope);

    let mut sched = Scheduler::default();
    let out = sched.tick(&fx.env(NOW, false, &Power(false)));
    match &out {
        TickOutcome::Ran { kind, written, .. } => {
            assert_eq!((*kind, *written), ("files", 1), "{out:?}")
        }
        other => panic!("expected Ran, got {other:?}"),
    }
    assert_eq!(fx.nodes(), 1);
    assert_eq!(ScopeIndex::load(&fx.cfg).for_scope(&scope.key()).len(), 0);
    let store = scope_store(&fx.cfg);
    assert_eq!(store.live_from_source("scope:files:").0.len(), 0);
    let drive = nyx_core::amr::drive_label(&lib.display().to_string());
    assert_eq!(
        summaries(&fx, nyx_core::amr::FILES_ROLLUP_SOURCE),
        vec![format!(
            "Has Call of Duty HQ and World of Warcraft installed on {drive}\n"
        )]
    );
    assert_no_file_read(&fx, &[".idx", ".ff", "id_ed25519"]);
    let disk = fx.config_bytes();
    for plain in [
        ".idx",
        ".ff",
        "SteamLibrary",
        "World of Warcraft",
        "FIXTURE-PRIVATE-KEY",
    ] {
        assert!(!disk.contains(plain), "{plain} is on disk");
    }
    let spans = hx::read_spans(&fx.cfg, INDEXER_TRACE).unwrap();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].args_redacted, r#"{"scope":"files","tables":[]}"#);
    assert_eq!(spans[0].result, "wrote 1, known 0");
    fx.assert_no_egress();

    let again = sched.tick(&fx.env(NOW + RESCAN_MS, false, &Power(false)));
    assert_eq!(ran(&again), (0, 1));
    assert_eq!(fx.nodes(), 1);
    let node = &store.nodes_from(nyx_core::amr::FILES_ROLLUP_SOURCE)[0];
    assert_eq!(node.profile.evidence, 2);
    assert_eq!(
        node.profile.category,
        Some(nyx_core::amr::Category::Games)
    );
    assert_eq!(node.confidence, 0.95, "0.9 plus one evidence step");
}

/// AC-2: a folder of documents and photos teaches nothing: no node at all,
/// and no file name, title or heading anywhere on disk.
#[test]
fn a_documents_grant_writes_no_memory() {
    let fx = Fixture::new("docs");
    let docs = fx.home().join("Documents");
    write(&docs.join("taxes-2025.pdf"), "fixture pdf\n");
    write(&docs.join("resume.docx"), "fixture docx\n");
    for k in 0..40 {
        write(
            &docs.join("notes").join(format!("note{k}.md")),
            "# Private Heading\n\nbody\n",
        );
    }
    for k in 0..8 {
        write(&docs.join("photos").join(format!("img{k}.jpg")), "jpg\n");
    }
    let scope = Scope::Files(docs.display().to_string());
    fx.grant(&scope);
    let mut sched = Scheduler::default();
    for now in [NOW, NOW + RESCAN_MS] {
        let out = sched.tick(&fx.env(now, false, &Power(false)));
        assert_eq!(ran(&out), (0, 0), "{out:?}");
        assert_eq!(fx.nodes(), 0);
    }
    assert_no_file_read(&fx, &[".pdf", ".docx", ".md", ".jpg"]);
    let disk = fx.config_bytes();
    for plain in ["taxes", "resume", "Private Heading", ".jpg", "note1"] {
        assert!(!disk.contains(plain), "{plain} is on disk");
    }
    fx.assert_no_egress();
}

fn firefox_fixture(db: &Path) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let c = rusqlite::Connection::open(db).unwrap();
    c.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, hidden INTEGER, last_visit_date INTEGER);
         CREATE TABLE moz_cookies (name TEXT, value TEXT);
         CREATE TABLE moz_formhistory (fieldname TEXT, value TEXT);
         INSERT INTO moz_places (url, title, visit_count, hidden, last_visit_date) VALUES
           ('https://fixture-docs.test/private/path?token=FIXTURE-QUERY-TOKEN', 'Fixture Page Title', 7, 0, 1791300000000000),
           ('https://www.fixture-docs.test/other', 'Other', 3, 0, 1791200000000000),
           ('https://fixture-news.test/', 'News', 2, 0, 1791100000000000),
           ('https://hidden-fixture.test/', 'Hidden', 9, 1, 1791100000000000);
         INSERT INTO moz_cookies VALUES ('sid', 'FIXTURE-COOKIE-VALUE');
         INSERT INTO moz_formhistory VALUES ('email', 'FIXTURE-FORM-VALUE');",
    )
    .unwrap();
}

fn chromium_fixture(db: &Path) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let c = rusqlite::Connection::open(db).unwrap();
    // 13_390_000_000_000_000 µs since 1601 ≈ 2025-04.
    c.execute_batch(
        "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, hidden INTEGER, last_visit_time INTEGER);
         CREATE TABLE logins (origin_url TEXT, password_value BLOB);
         CREATE TABLE cookies (host_key TEXT, value TEXT);
         INSERT INTO urls (url, title, visit_count, hidden, last_visit_time) VALUES
           ('https://fixture-chat.test/c/123', 'Chat', 11, 0, 13390000000000000);
         INSERT INTO logins VALUES ('https://fixture-chat.test', 'FIXTURE-PASSWORD');
         INSERT INTO cookies VALUES ('fixture-chat.test', 'FIXTURE-CHROME-COOKIE');",
    )
    .unwrap();
}

/// The history reader reads `moz_places` only, never a cookie or login
/// table, and only from a temp copy: the original's mtime is unchanged. Each
/// grant's tick reads its one history table and writes no per-site memory.
#[test]
fn browser_history_reads_history_tables_from_a_temp_copy_only() {
    let fx = Fixture::new("browser");
    let profile = fx
        .home()
        .join(".mozilla")
        .join("firefox")
        .join("abcd.default-release");
    let places = profile.join("places.sqlite");
    firefox_fixture(&places);
    write(&profile.join("logins.json"), "{\"FIXTURE-LOGINS\":1}");
    write(&profile.join("cookies.sqlite"), "FIXTURE-COOKIE-FILE");
    let chrome_default = fx
        .home()
        .join(".config")
        .join("google-chrome")
        .join("Default");
    let history = chrome_default.join("History");
    chromium_fixture(&history);
    write(&chrome_default.join("Cookies"), "FIXTURE-COOKIES-FILE");
    write(&chrome_default.join("Login Data"), "FIXTURE-LOGIN-DATA");
    let mtime = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
    let (places_before, history_before) = (mtime(&places), mtime(&history));
    let places_bytes = std::fs::read(&places).unwrap();

    // Instrumented connection: the one read the indexer makes.
    let tmp = fx.cfg.join(INDEXERS_DIR).join("tmp");
    let read =
        browser_history::read_history(&fx.fs, &places, paths::BrowserKind::Firefox, &tmp).unwrap();
    assert_eq!(read.tables_read, vec!["moz_places".to_string()]);
    assert_eq!(read.denied, 0);
    assert_eq!(read.hosts.get("fixture-docs.test").map(|h| h.0), Some(10));
    assert_eq!(read.hosts.get("hidden-fixture.test"), None);
    assert_eq!(
        std::fs::read_dir(&tmp).unwrap().count(),
        0,
        "the temp copy is gone"
    );

    fx.grant(&Scope::BrowserHistory("firefox".into()));
    fx.grant(&Scope::BrowserHistory("chrome".into()));
    let mut sched = Scheduler::default();
    let power = Power(false);
    // Keys sort chrome first. Each tick reads its browser's one history
    // table and writes only "Uses <browser>": no site has 10 topic visits.
    for (want, table) in [("chrome", "urls"), ("firefox", "moz_places")] {
        match sched.tick(&fx.env(NOW, false, &power)) {
            TickOutcome::Ran {
                kind: "browser_history",
                written: 1,
                tables,
                ..
            } => assert_eq!(tables, vec![table.to_string()], "{want}"),
            other => panic!("{want}: {other:?}"),
        }
    }
    let index = ScopeIndex::load(&fx.cfg);
    assert_eq!(index.for_scope("browser_history:firefox").len(), 0);
    assert_eq!(index.for_scope("browser_history:chrome").len(), 0);
    assert_eq!(
        summaries(&fx, nyx_core::amr::HISTORY_ROLLUP_SOURCE),
        vec!["Uses Chrome\n".to_string(), "Uses Firefox\n".to_string()]
    );
    assert_eq!(fx.nodes(), 2);

    assert_eq!(
        mtime(&places),
        places_before,
        "the original is never opened"
    );
    assert_eq!(mtime(&history), history_before);
    assert_eq!(
        std::fs::read(&places).unwrap(),
        places_bytes,
        "not even the WAL header changes"
    );
    let touched = fx.fs.touched_text();
    for never in ["logins.json", "cookies.sqlite", "Cookies", "Login Data"] {
        assert!(
            !touched.lines().any(|l| l.ends_with(never)),
            "{never} was touched:\n{touched}"
        );
    }
    let disk = fx.config_bytes();
    for plain in [
        "FIXTURE-COOKIE",
        "FIXTURE-PASSWORD",
        "FIXTURE-FORM-VALUE",
        "FIXTURE-QUERY-TOKEN",
        "FIXTURE-LOGIN",
        "fixture-docs.test",
        "Fixture Page Title",
        "private/path",
    ] {
        assert!(!disk.contains(plain), "{plain} is on disk in plain text");
    }
    for never in ["Visited", "fixture-chat.test"] {
        assert!(!disk.contains(never), "{never} is on disk");
    }
    fx.assert_no_egress();
}

/// AC-1b: a history grant over 50 sites writes at most three summary facts
/// (topics and the browser), never a host, URL or visit line, and the
/// rescan adds no row.
#[test]
fn a_history_grant_writes_topic_summaries_and_no_site() {
    let fx = Fixture::new("history-50");
    let places = fx
        .home()
        .join(".mozilla")
        .join("firefox")
        .join("abcd.default-release")
        .join("places.sqlite");
    std::fs::create_dir_all(places.parent().unwrap()).unwrap();
    let c = rusqlite::Connection::open(&places).unwrap();
    c.execute_batch(
        "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER, hidden INTEGER, last_visit_date INTEGER);",
    )
    .unwrap();
    let mut hosts: Vec<(String, u32)> = vec![
        ("tomshardware.test".into(), 20),
        ("anandtech.test".into(), 15),
        ("pcgamer.test".into(), 10),
    ];
    hosts.extend((0..47).map(|n| (format!("site{n:02}-fixture.test"), 1)));
    assert_eq!(hosts.len(), 50);
    for (host, visits) in &hosts {
        c.execute(
            "INSERT INTO moz_places (url, title, visit_count, hidden, last_visit_date) VALUES (?1, 'Fixture', ?2, 0, 1791300000000000)",
            rusqlite::params![format!("https://{host}/page?q=FIXTURE-QUERY"), visits],
        )
        .unwrap();
    }
    drop(c);
    fx.grant(&Scope::BrowserHistory("firefox".into()));
    let mut sched = Scheduler::default();
    let power = Power(false);
    let want = vec![
        "Often reads PC gaming news\n".to_string(),
        "Often reads PC hardware news\n".to_string(),
        "Uses Firefox\n".to_string(),
    ];
    for (now, counts) in [(NOW, (3, 0)), (NOW + RESCAN_MS, (0, 3))] {
        let out = sched.tick(&fx.env(now, false, &power));
        assert_eq!(ran(&out), counts, "{out:?}");
        assert_eq!(fx.nodes(), 3);
        assert_eq!(
            summaries(&fx, nyx_core::amr::HISTORY_ROLLUP_SOURCE),
            want
        );
    }
    assert_eq!(
        ScopeIndex::load(&fx.cfg)
            .for_scope("browser_history:firefox")
            .len(),
        0
    );
    let disk = fx.config_bytes();
    for never in [
        "Visited",
        "FIXTURE-QUERY",
        "https://",
        "tomshardware",
        "pcgamer",
    ] {
        assert!(!disk.contains(never), "{never} is on disk");
    }
    for (host, _) in &hosts {
        assert!(!disk.contains(host.as_str()), "{host} is on disk");
    }
    let spans = hx::read_spans(&fx.cfg, INDEXER_TRACE).unwrap();
    assert_eq!(
        spans.iter().map(|s| s.result.as_str()).collect::<Vec<_>>(),
        vec!["wrote 3, known 0", "wrote 0, known 3"]
    );
    fx.assert_no_egress();
}

/// Revoke: the next tick writes nothing, even with new files to read.
#[test]
fn revoke_means_no_new_nodes_after_one_tick() {
    let fx = Fixture::new("revoke");
    desktop_app(&fx, "a.desktop", "Alpha Fixture");
    let id = fx.grant(&Scope::Apps);
    let mut sched = Scheduler::default();
    let power = Power(false);
    assert_eq!(ran(&sched.tick(&fx.env(NOW, false, &power))), (1, 0));
    // Control: a new app is picked up on the next due tick while granted.
    desktop_app(&fx, "b.desktop", "Beta Fixture");
    assert_eq!(
        ran(&sched.tick(&fx.env(NOW + RESCAN_MS, false, &power))),
        (1, 1)
    );
    let before = fx.nodes();
    assert_eq!(before, 2);

    desktop_app(&fx, "c.desktop", "Gamma Fixture");
    assert_eq!(revoke_grant(&fx.cfg, &id), Ok(true));
    let reads = fx.fs.calls();
    assert_eq!(
        sched.tick(&fx.env(NOW + 2 * RESCAN_MS, false, &power)),
        TickOutcome::Idle
    );
    assert_eq!(fx.nodes(), before, "0 new nodes after one tick");
    assert_eq!(fx.fs.calls(), reads, "and nothing read");
    fx.assert_no_egress();
}

/// No keyring: Paused, and no node is written (never plaintext).

#[test]
fn no_keyring_pauses_and_writes_nothing() {
    let fx = Fixture::new("locked");
    desktop_app(&fx, "a.desktop", "Locked Fixture");
    fx.grant(&Scope::Apps);
    fx.keys.set_available(false);
    use_key_store_for(&fx.cfg, fx.keys.clone());
    let mut sched = Scheduler::default();
    match sched.tick(&fx.env(NOW, false, &Power(false))) {
        TickOutcome::Paused(why) => {
            assert!(
                why.starts_with("Your private data is locked because"),
                "{why}"
            )
        }
        other => panic!("expected Paused, got {other:?}"),
    }
    assert_eq!(fx.nodes(), 0);
    assert_eq!(fx.fs.calls(), 0, "nothing read while locked");
    assert!(!fx.config_bytes().contains("Locked Fixture"));

    // Unlock: the next tick indexes and the in-memory index is rebuilt.
    fx.keys.set_available(true);
    use_key_store_for(&fx.cfg, fx.keys.clone());
    assert_eq!(ran(&sched.tick(&fx.env(NOW, false, &Power(false)))), (1, 0));
    assert_eq!(
        ScopeIndex::load(&fx.cfg)
            .facts
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        1
    );
}

/// On battery or in quiet hours a tick does no work (fake power, fake clock),
/// and a system-state grant never probes.
#[test]
fn battery_and_quiet_hours_mean_no_tick_work() {
    let fx = Fixture::new("pace");
    fx.grant(&Scope::SystemState);
    let mut sched = Scheduler::default();
    assert_eq!(
        sched.tick(&fx.env(NOW, false, &Power(true))),
        TickOutcome::OnBattery
    );
    let quiet = nyx_core::organs::quiet_hours_active("23:30", "22:00", "07:00");
    assert!(quiet);
    assert_eq!(
        sched.tick(&fx.env(NOW, quiet, &Power(false))),
        TickOutcome::QuietHours
    );
    assert_eq!(fx.probe.0.load(Ordering::SeqCst), 0);
    assert_eq!(fx.nodes(), 0);
    let day = nyx_core::organs::quiet_hours_active("12:00", "22:00", "07:00");
    // Machine state is not a fact about the user: the grant's tick probes
    // nothing and writes nothing.
    let out = sched.tick(&fx.env(NOW, day, &Power(false)));
    assert_eq!(ran(&out), (0, 0), "{out:?}");
    assert_eq!(fx.probe.0.load(Ordering::SeqCst), 0);
    assert_eq!(fx.nodes(), 0);
    assert_eq!(ScopeIndex::load(&fx.cfg).for_scope("system_state").len(), 0);
}

/// "Forget these": the listed facts are tombstoned, drop out of the index,
/// and the indexer never writes them again.
#[test]
fn forget_these_purges_and_stays_forgotten() {
    let fx = Fixture::new("forget");
    desktop_app(&fx, "a.desktop", "Alpha Fixture");
    desktop_app(&fx, "b.desktop", "Beta Fixture");
    fx.grant(&Scope::Apps);
    let key = Scope::Apps.key();
    let mut sched = Scheduler::default();
    let power = Power(false);
    assert_eq!(ran(&sched.tick(&fx.env(NOW, false, &power))), (2, 0));
    let ids: Vec<String> = ScopeIndex::load(&fx.cfg)
        .for_scope(&key)
        .iter()
        .map(|f| f.id.clone())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(forget_facts(&fx.cfg, &ids), Ok(2));
    assert_eq!(
        ScopeIndex::load(&fx.cfg).for_scope(&key),
        &[] as &[IndexedFact]
    );
    assert_eq!(
        forget_facts(&fx.cfg, &["mem-000000000000".to_string()]),
        Ok(0),
        "only scope facts"
    );
    assert_eq!(
        ran(&sched.tick(&fx.env(NOW + RESCAN_MS, false, &power))),
        (0, 2),
        "forgotten stays forgotten"
    );
    assert_eq!(ScopeIndex::load(&fx.cfg).for_scope(&key).len(), 0);
}

/// Apps: `.desktop` names (hidden ones skipped) with the cabin's own launch counts.
#[test]
fn apps_index_desktop_entries_with_launch_counts() {
    let fx = Fixture::new("apps");
    let apps = fx.home().join(".local").join("share").join("applications");
    write(
        &apps.join("firefox.desktop"),
        "[Desktop Entry]\nType=Application\nName=Firefox\n",
    );
    write(
        &apps.join("helper.desktop"),
        "[Desktop Entry]\nType=Application\nName=Helper\nNoDisplay=true\n",
    );
    write(
        &fx.cfg.join(INDEXERS_DIR).join(apps::APP_LAUNCH_LOG),
        "{\"app\":\"firefox.desktop\"}\n{\"app\":\"firefox.desktop\"}\n",
    );
    fx.grant(&Scope::Apps);
    let mut sched = Scheduler::default();
    assert_eq!(ran(&sched.tick(&fx.env(NOW, false, &Power(false)))), (1, 0));
    let index = ScopeIndex::load(&fx.cfg);
    assert_eq!(
        index
            .for_scope("apps")
            .iter()
            .map(|f| f.line.as_str())
            .collect::<Vec<_>>(),
        vec!["Installed app: Firefox · opened 2 times from Nyx Agent"]
    );
}

/// Windows: Start-menu `.lnk` names, nested folders, uninstallers skipped.
#[test]
fn windows_start_menu_apps() {
    let fx = Fixture::new("winapps");
    let roaming = fx.src.join("AppData").join("Roaming");
    let programs = roaming
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs");
    write(&programs.join("Notepad++.lnk"), "x");
    write(&programs.join("7-Zip").join("7-Zip File Manager.lnk"), "x");
    write(&programs.join("7-Zip").join("Uninstall 7-Zip.lnk"), "x");
    let dirs = PlatformDirs {
        os: HostOs::Windows,
        appdata: Some(roaming),
        ..fx.dirs.clone()
    };
    let facts = apps::index_apps(&fx.fs, &dirs, &BTreeMap::new());
    let names: Vec<&str> = facts.iter().map(|f| f.line.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "Installed app: Notepad++",
            "Installed app: 7-Zip File Manager"
        ]
    );
}

#[test]
fn hard_excludes_cover_password_managers_and_key_files() {
    let auth_file = format!("/home/me/project/{}", concat!("auth", ".json"));
    let grok_config = format!("/home/me/.grok/{}", concat!("config", ".toml"));
    for p in [
        "/home/me/Documents/.ssh/id_ed25519",
        "/home/me/.password-store/bank.gpg",
        "/home/me/Documents/vault.kdbx",
        "/home/me/Documents/id_rsa.pub",
        "/home/me/project/.env.local",
        auth_file.as_str(),
        "/home/me/.config/GrokHub/consent.jsonl",
        "C:\\Users\\me\\AppData\\Local\\Google\\Chrome\\User Data\\Default\\Login Data",
        "/home/me/.local/share/keyrings/login.keyring",
        grok_config.as_str(),
        // Windows paths are case-blind.
        "C:\\Users\\me\\.SSH\\known_hosts",
        "C:\\Users\\me\\Documents\\ID_RSA",
        "C:\\Users\\me\\AppData\\Roaming\\1PASSWORD\\data.sqlite",
        "C:\\Users\\me\\AppData\\Local\\Google\\Chrome\\User Data\\Default\\COOKIES",
        "C:\\Users\\me\\Documents\\Vault.KDBX",
    ] {
        assert!(index_excluded(p), "{p}");
    }
    for p in [
        "/home/me/Documents/notes.md",
        "/home/me/Documents/keynote.txt",
        "/home/me/env/readme.md",
    ] {
        assert!(!index_excluded(p), "{p}");
    }
    assert_eq!(node_id("files:/a", "x.md"), node_id("files:/a", "x.md"));
    assert_ne!(node_id("files:/a", "x.md"), node_id("files:/b", "x.md"));
    assert!(node_id("apps", "x").starts_with("scope-") && node_id("apps", "x").len() == 18);
    assert!(!has_reader(&Scope::Calendar) && !has_reader(&Scope::Mail) && has_reader(&Scope::Apps));
}

/// The agent can ask for a scope; asking never writes a grant.
#[test]
fn a_scope_ask_queues_a_card_and_grants_nothing() {
    let fx = Fixture::new("ask");
    let ledger = ConsentLedger::load(&fx.cfg);
    let mut asks = ScopeAsks::default();
    assert!(asks.ask(
        Scope::Apps,
        "  To suggest the right app I'd read your installed apps. ",
        &ledger,
        NOW
    ));
    assert!(
        !asks.ask(Scope::Apps, "again", &ledger, NOW + 1),
        "one card per scope"
    );
    assert!(
        !asks.ask(Scope::Calendar, "work hours", &ledger, NOW),
        "no calendar reader, no card"
    );
    assert_eq!(
        asks.first().map(|a| a.why.as_str()),
        Some("To suggest the right app I'd read your installed apps.")
    );
    assert_eq!(
        ConsentLedger::load(&fx.cfg).active().count(),
        0,
        "asking grants nothing"
    );
    assert!(!hx::consent_path(&fx.cfg).exists());
    fx.grant(&Scope::SystemState);
    let ledger = ConsentLedger::load(&fx.cfg);
    assert!(
        !asks.ask(Scope::SystemState, "disk", &ledger, NOW),
        "already allowed"
    );
    asks.expire(NOW + hx::APPROVAL_TTL.as_millis() as u64);
    assert!(asks.is_empty(), "timeout is Not now");
    assert!(asks.ask(Scope::Apps, "apps", &ledger, NOW));
    assert!(asks.ask(
        Scope::BrowserHistory("firefox".into()),
        "sites",
        &ledger,
        NOW
    ));
    asks.promote(1);
    let order: Vec<String> = asks.all().iter().map(|a| a.scope.key()).collect();
    assert_eq!(
        order,
        ["browser_history:firefox", "apps"],
        "the inbox jump puts its ask on the card"
    );
    asks.promote(5);
    assert_eq!(asks.len(), 2);
    asks.remove(&Scope::Apps);
    asks.remove(&Scope::BrowserHistory("firefox".into()));
    assert_eq!(asks.len(), 0);
}

/// "Forget these" on a folder grant lists its rollup slot (source
/// `scope-summary:files`), tombstones it, and the rescan never writes it
/// back. A rollup of another grant is not listed.
#[test]
fn forget_these_lists_a_grants_rollup_slot_and_it_stays_forgotten() {
    let fx = Fixture::new("forget-rollup");
    let lib = fx.home().join("Games");
    write(
        &lib.join("World of Warcraft").join("Data").join("a.idx"),
        "fixture idx\n",
    );
    let scope = Scope::Files(lib.display().to_string());
    fx.grant(&scope);
    let mut sched = Scheduler::default();
    let power = Power(false);
    assert_eq!(ran(&sched.tick(&fx.env(NOW, false, &power))), (1, 0));
    let listed = ScopeIndex::load(&fx.cfg).for_grant(&scope.key());
    let lines: Vec<&str> = listed.iter().map(|f| f.line.as_str()).collect();
    let drive = nyx_core::amr::drive_label(&lib.display().to_string());
    assert_eq!(
        lines,
        vec![format!("Has World of Warcraft installed on {drive}")]
    );
    assert_eq!(listed[0].id, scope_node_id(&scope.key(), "rollup-1"));
    assert_eq!(
        ScopeIndex::load(&fx.cfg).for_grant("files:/somewhere/else"),
        Vec::new()
    );
    let ids: Vec<String> = listed.iter().map(|f| f.id.clone()).collect();
    assert_eq!(forget_facts(&fx.cfg, &ids), Ok(1));
    assert_eq!(
        ScopeIndex::load(&fx.cfg).for_grant(&scope.key()),
        Vec::new()
    );
    assert_eq!(
        ran(&sched.tick(&fx.env(NOW + RESCAN_MS, false, &power))),
        (0, 0),
        "forgotten stays forgotten"
    );
    assert_eq!(
        ScopeIndex::load(&fx.cfg).for_grant(&scope.key()),
        Vec::new()
    );
}

fn steam_game(name: &str, hours: u64, days_ago: u64) -> nyx_core::steam::SteamGame {
    nyx_core::steam::SteamGame {
        app_id: 7,
        name: name.into(),
        last_played: (NOW - days_ago * 86_400_000) / 1000,
        playtime_min: hours * 60,
    }
}

/// Library playtime facts: the three most played games of the last year are
/// "Plays <title>" rows under Games on Personal; the same library again only
/// bumps evidence; the games signal off empties the slots; off on a computer
/// that never had a store makes none.
#[test]
fn library_playtime_writes_plays_facts_and_off_empties_them() {
    let fx = Fixture::new("library");
    let games = [
        steam_game("Hades", 40, 3),
        steam_game("Dota 2", 900, 20),
        steam_game("Stardew Valley", 2, 1),
        steam_game("Balatro", 25, 2),
        steam_game("Celeste", 15, 9),
    ];
    assert_eq!(
        write_library_facts(&fx.cfg, &[], false, NOW),
        Ok(RollupWrite::default())
    );
    assert!(!fx.cfg.join("amr").exists(), "nothing to write, no store");
    assert_eq!(
        write_library_facts(&fx.cfg, &games, true, NOW),
        Ok(RollupWrite {
            written: 3,
            seen: 0
        })
    );
    let rows = |fx: &Fixture| -> Vec<(String, &'static str)> {
        let mut out: Vec<(String, &'static str)> =
            nyx_core::amr::memory_rows(&scope_store(&fx.cfg))
                .0
                .into_iter()
                .map(|r| (r.text, r.category.as_str()))
                .collect();
        out.sort();
        out
    };
    assert_eq!(
        rows(&fx),
        vec![
            ("Plays Balatro".to_string(), "games"),
            ("Plays Dota 2".to_string(), "games"),
            ("Plays Hades".to_string(), "games"),
        ]
    );
    assert_eq!(
        summaries(&fx, nyx_core::amr::LIBRARY_ROLLUP_SOURCE).len(),
        3
    );
    assert_eq!(
        write_library_facts(&fx.cfg, &games, true, NOW + RESCAN_MS),
        Ok(RollupWrite {
            written: 0,
            seen: 3
        })
    );
    assert_eq!(fx.nodes(), 3);
    assert_eq!(
        write_library_facts(&fx.cfg, &games, false, NOW + 2 * RESCAN_MS),
        Ok(RollupWrite::default())
    );
    assert_eq!(rows(&fx), Vec::new());
    assert_eq!(fx.nodes(), 0);
}

/// Reaction tone (card 0.123 S4): the How to help lines from chat reactions
/// land under How to help on Personal with their own source; the same lines
/// again only bump evidence, a changed line replaces its slot in place, and
/// no lines left empties the slots. Nothing to write makes no store.
#[test]
fn reaction_tone_writes_how_to_help_lines_and_empties_them() {
    let fx = Fixture::new("reactions");
    let fact = |line: &str| RollupFact {
        line: line.to_string(),
        category: nyx_core::amr::Category::HowToHelp,
        aliases: Vec::new(),
    };
    assert_eq!(
        write_reaction_facts(&fx.cfg, &[], NOW),
        Ok(RollupWrite::default())
    );
    assert!(!fx.cfg.join("amr").exists(), "nothing to write, no store");
    let facts = [
        fact("Code-first answers land well"),
        fact("A bit of humor lands well"),
    ];
    assert_eq!(
        write_reaction_facts(&fx.cfg, &facts, NOW),
        Ok(RollupWrite {
            written: 2,
            seen: 0
        })
    );
    let rows = |fx: &Fixture| -> Vec<(String, &'static str, String)> {
        let mut out: Vec<(String, &'static str, String)> =
            nyx_core::amr::memory_rows(&scope_store(&fx.cfg))
                .0
                .into_iter()
                .map(|r| (r.text, r.category.as_str(), r.source.label()))
                .collect();
        out.sort();
        out
    };
    let row = |text: &str| {
        (
            text.to_string(),
            "how_to_help",
            "from how you reacted to replies".to_string(),
        )
    };
    assert_eq!(
        rows(&fx),
        vec![
            row("A bit of humor lands well"),
            row("Code-first answers land well"),
        ]
    );
    assert_eq!(
        write_reaction_facts(&fx.cfg, &facts, NOW + RESCAN_MS),
        Ok(RollupWrite {
            written: 0,
            seen: 2
        })
    );
    assert_eq!(
        write_reaction_facts(
            &fx.cfg,
            &[fact("Code-heavy answers tend to miss")],
            NOW + 2 * RESCAN_MS
        ),
        Ok(RollupWrite {
            written: 1,
            seen: 0
        })
    );
    assert_eq!(rows(&fx), vec![row("Code-heavy answers tend to miss")]);
    assert_eq!(fx.nodes(), 1);
    assert_eq!(
        write_reaction_facts(&fx.cfg, &[], NOW + 3 * RESCAN_MS),
        Ok(RollupWrite::default())
    );
    assert_eq!(rows(&fx), Vec::new());
    assert_eq!(fx.nodes(), 0);
}
