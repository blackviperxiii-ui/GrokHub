use super::*;
use crate::amr::{EdgeRel, MemoryEngine, NodeDraft, NodeType, Sensitivity};
use std::sync::atomic::{AtomicU64, Ordering};

const SECRET: &str = "sk-abcdefghijklmnopqrstuv";

struct Device {
    dir: PathBuf,
    store: AmrStore,
    id: String,
}

impl Device {
    fn new(id: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("grokhub-mesh-{id}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let store = AmrStore::at(dir.join("amr"));
        store.init().unwrap();
        Self {
            dir,
            store,
            id: id.to_string(),
        }
    }

    fn remember(&self, id: &str, body: &str, updated: &str) {
        let draft = NodeDraft {
            id: id.into(),
            node_type: NodeType::Fact,
            created: "2026-12-01T00:00:00Z".into(),
            updated: updated.into(),
            source: "user".into(),
            confidence: 0.9,
            tags: vec!["mesh".into()],
            body: body.into(),
            sensitivity: Sensitivity::Plain,
            consent_ref: String::new(),
        };
        MemoryEngine::remember(&self.store, &draft).unwrap();
    }

    fn node_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .store
            .export_delta_since(0, &self.id)
            .unwrap()
            .nodes
            .into_iter()
            .filter(|n| n.tombstone.is_none() && !n.markdown.is_empty())
            .map(|n| n.id)
            .collect();
        ids.sort();
        ids
    }

    fn body_of(&self, id: &str) -> String {
        self.store
            .export_delta_since(0, &self.id)
            .unwrap()
            .nodes
            .into_iter()
            .find(|n| n.id == id)
            .map(|n| n.markdown)
            .unwrap_or_default()
    }

    fn write_skill(&self, name: &str, body: &str) {
        let dir = self.dir.join("skills").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} helper\n---\n{body}\n"),
        )
        .unwrap();
    }

    fn skill_text(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.dir.join("skills").join(name).join("SKILL.md")).ok()
    }

    fn write_app_json(&self, value: serde_json::Value) {
        fs::write(
            self.dir.join("app.json"),
            serde_json::to_string_pretty(&value).unwrap(),
        )
        .unwrap();
    }

    fn app_json(&self) -> serde_json::Value {
        fs::read_to_string(self.dir.join("app.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    fn replica(&self) -> Replica<'_> {
        Replica {
            config_dir: &self.dir,
            store: &self.store,
            device_id: &self.id,
        }
    }

    fn write_chat(
        &self,
        id: &str,
        title: &str,
        created: u64,
        cwd: &str,
        renamed: bool,
        title_updated_ms: u64,
        turns: &[(&str, &str, u64)],
    ) {
        let path = mesh_chat::session_path(&self.dir, id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut head = serde_json::json!({
            "id": id,
            "title": title,
            "created": created,
            "cwd": cwd,
            "model": "grok-4.7",
            "engine": "native",
            "renamed": renamed,
        });
        if title_updated_ms > 0 {
            head["titleUpdatedMs"] = serde_json::json!(title_updated_ms);
        }
        let mut out = format!("{head}\n");
        for (ask, answer, at) in turns {
            out.push_str(&format!(
                "{}\n{}\n{}\n",
                serde_json::json!({
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": ask}],
                }),
                serde_json::json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "input_text", "text": answer}],
                }),
                serde_json::json!({
                    "type": "usage",
                    "input_tokens": 10,
                    "output_tokens": 20,
                    "reasoning_tokens": 0,
                    "cost_in_usd_ticks": 0,
                    "cached_tokens": 0,
                    "meter": "",
                    "at": at,
                }),
            ));
        }
        fs::write(&path, out).unwrap();
    }

    fn append_chat_turn(&self, id: &str, ask: &str, answer: &str, at: u64) {
        use std::io::Write as _;
        let path = mesh_chat::session_path(&self.dir, id);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        write!(
            file,
            "{}\n{}\n{}\n",
            serde_json::json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": ask}],
            }),
            serde_json::json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "input_text", "text": answer}],
            }),
            serde_json::json!({
                "type": "usage",
                "input_tokens": 5,
                "output_tokens": 7,
                "reasoning_tokens": 0,
                "cost_in_usd_ticks": 0,
                "cached_tokens": 0,
                "meter": "",
                "at": at,
            }),
        )
        .unwrap();
    }

    fn rename_chat(&self, id: &str, title: &str, title_updated_ms: u64) {
        let path = mesh_chat::session_path(&self.dir, id);
        let raw = fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
        let mut head: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        head["title"] = serde_json::json!(title);
        head["renamed"] = serde_json::json!(true);
        head["titleUpdatedMs"] = serde_json::json!(title_updated_ms);
        lines[0] = head.to_string();
        fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    }

    fn read_chat_title(&self, id: &str) -> Option<String> {
        let raw = fs::read_to_string(mesh_chat::session_path(&self.dir, id)).ok()?;
        let head: serde_json::Value = serde_json::from_str(raw.lines().next()?).ok()?;
        head["title"].as_str().map(str::to_string)
    }

    fn read_chat_texts(&self, id: &str) -> Vec<String> {
        let Ok(raw) = fs::read_to_string(mesh_chat::session_path(&self.dir, id)) else {
            return Vec::new();
        };
        raw.lines()
            .skip(1)
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["type"] == "message")
            .filter_map(|v| v["content"][0]["text"].as_str().map(str::to_string))
            .collect()
    }

    fn write_attach(&self, session_id: &str, name: &str, bytes: &[u8]) {
        let path = mesh_chat::attach_file_path(&self.dir, session_id, name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
    }

    fn read_attach(&self, session_id: &str, name: &str) -> Option<Vec<u8>> {
        fs::read(mesh_chat::attach_file_path(&self.dir, session_id, name)).ok()
    }

    fn search_sessions(&self, query: &str) -> Vec<(String, String)> {
        let db_path = self.dir.join("session_search.sqlite");
        if !db_path.is_file() {
            return Vec::new();
        }
        let db = rusqlite::Connection::open(db_path).unwrap();
        let phrase = format!("\"{}\"", query.replace('"', "\"\""));
        let mut stmt = db
            .prepare("SELECT chat, text FROM said WHERE said MATCH ?1 ORDER BY chat, line")
            .unwrap();
        stmt.query_map([phrase], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A peer reached by direct calls into its half of the protocol, recording
/// every page and blob chunk that crossed, and able to drop mid-sync.
struct Direct<'a> {
    peer: &'a Device,
    now: u64,
    pulled: Vec<AmrDelta>,
    pushed: Vec<AmrDelta>,
    blob_pulls: usize,
    blob_pushes: usize,
    fail_after_pulls: Option<usize>,
    fail_after_blob_pulls: Option<usize>,
}

impl<'a> Direct<'a> {
    fn to(peer: &'a Device, now: u64) -> Self {
        Self {
            peer,
            now,
            pulled: Vec::new(),
            pushed: Vec::new(),
            blob_pulls: 0,
            blob_pushes: 0,
            fail_after_pulls: None,
            fail_after_blob_pulls: None,
        }
    }
}

impl PeerLink for Direct<'_> {
    fn pull(&mut self, since: SyncCursor, max_bytes: usize) -> Result<PulledPage, MeshError> {
        if self.fail_after_pulls == Some(self.pulled.len()) {
            return Err(MeshError::Failed("link dropped".into()));
        }
        let page = export_page(
            &self.peer.store,
            &self.peer.dir,
            since,
            &self.peer.id,
            self.now,
            max_bytes,
        )?;
        self.pulled.push(page.delta.clone());
        Ok(PulledPage {
            delta: page.delta,
            next: page.next,
            more: page.more,
        })
    }

    fn push(&mut self, page: &SyncPage) -> Result<PushReceipt, MeshError> {
        let report = apply_page(&self.peer.store, &self.peer.dir, &page.delta, self.now)?;
        self.pushed.push(page.delta.clone());
        Ok(PushReceipt {
            missing_blobs: report.missing_blobs,
        })
    }

    fn pull_blob_chunk(
        &mut self,
        sha256: &str,
        offset: u64,
        max_bytes: usize,
    ) -> Result<BlobChunk, MeshError> {
        if self.fail_after_blob_pulls == Some(self.blob_pulls) {
            return Err(MeshError::Failed("blob link dropped".into()));
        }
        let chunk = mesh_chat::read_local_blob_chunk(&self.peer.dir, sha256, offset, max_bytes)
            .map_err(MeshError::Failed)?
            .ok_or_else(|| MeshError::Unavailable("blob not found".into()))?;
        self.blob_pulls += 1;
        Ok(chunk)
    }

    fn push_blob_chunk(&mut self, chunk: &BlobChunk) -> Result<(), MeshError> {
        apply_blob_chunk(&self.peer.dir, chunk)?;
        self.blob_pushes += 1;
        Ok(())
    }
}

/// Each device's cursors for each peer, as `fleet-sync-cursors.json` keeps them.
#[derive(Default)]
struct Cursors(BTreeMap<(String, String), PeerCursors>);

impl Cursors {
    fn sync(&mut self, me: &Device, peer: &Device, now: u64) -> SyncRun {
        let mut link = Direct::to(peer, now);
        self.sync_over(me, peer, &mut link, PAGE_BYTES).unwrap()
    }

    fn sync_over(
        &mut self,
        me: &Device,
        peer: &Device,
        link: &mut Direct<'_>,
        page_bytes: usize,
    ) -> Result<SyncRun, MeshError> {
        let key = (me.id.clone(), peer.id.clone());
        let mut cursors = self.0.get(&key).copied().unwrap_or_default();
        let mut saved = cursors;
        let now = link.now;
        let out = sync_with_peer(
            &me.replica(),
            link,
            &mut cursors,
            now,
            page_bytes,
            &mut |c, _| saved = *c,
        );
        self.0.insert(key, saved);
        out
    }
}

#[test]
fn three_devices_converge_with_a_relayed_update_while_its_author_is_offline() {
    let now = crate::now_ms();
    let (a, b, c) = (Device::new("a"), Device::new("b"), Device::new("c"));
    let mut cur = Cursors::default();

    a.remember("fact-from-a", "laptop note\n", "2026-12-20T00:00:00Z");
    // A and B are online; C is off. B starts the sync with A.
    cur.sync(&b, &a, now);
    assert_eq!(b.node_ids(), vec!["fact-from-a"]);

    // A goes offline. C comes online and only reaches B, which relays A's note.
    c.remember("fact-from-c", "desktop note\n", "2026-12-21T00:00:00Z");
    cur.sync(&c, &b, now);
    assert_eq!(c.node_ids(), vec!["fact-from-a", "fact-from-c"]);
    assert_eq!(b.node_ids(), vec!["fact-from-a", "fact-from-c"]);

    // A comes back and C starts the sync: no device is a primary hub.
    cur.sync(&c, &a, now);
    assert_eq!(a.node_ids(), vec!["fact-from-a", "fact-from-c"]);

    // Concurrent edits of one note converge to the newer one everywhere.
    a.remember("fact-shared", "old wording\n", "2026-12-21T01:00:00Z");
    cur.sync(&b, &a, now);
    b.store.forget("fact-shared").ok();
    a.remember("fact-late", "after\n", "2026-12-21T02:00:00Z");
    for _ in 0..2 {
        cur.sync(&a, &b, now);
        cur.sync(&b, &c, now);
        cur.sync(&c, &a, now);
    }
    let expected = vec!["fact-from-a", "fact-from-c", "fact-late"];
    assert_eq!(a.node_ids(), expected);
    assert_eq!(b.node_ids(), expected);
    assert_eq!(c.node_ids(), expected);

    // A fourth device paired only with C catches up on everything through it.
    let d = Device::new("d");
    cur.sync(&d, &c, now);
    assert_eq!(d.node_ids(), expected);
    assert!(d.body_of("fact-from-a").contains("laptop note"));
}

#[test]
fn edges_and_tombstones_relay_and_a_quiet_sync_moves_nothing() {
    let now = crate::now_ms();
    let (a, b, c) = (Device::new("a"), Device::new("b"), Device::new("c"));
    let mut cur = Cursors::default();
    a.remember("fact-one", "one\n", "2026-12-20T00:00:00Z");
    a.remember("fact-two", "two\n", "2026-12-20T00:00:00Z");
    a.store
        .link("fact-one", "fact-two", EdgeRel::References)
        .unwrap();
    cur.sync(&b, &a, now);
    cur.sync(&c, &b, now);
    assert_eq!(c.store.edges().unwrap().len(), 1);

    a.store.forget("fact-two").unwrap();
    cur.sync(&b, &a, now);
    cur.sync(&c, &b, now);
    assert_eq!(c.node_ids(), vec!["fact-one"]);

    let mut link = Direct::to(&b, now);
    let run = cur.sync_over(&c, &b, &mut link, PAGE_BYTES).unwrap();
    assert_eq!(run.pages_pulled, 1);
    assert_eq!(run.pages_pushed, 0);
    assert!(link.pulled[0].is_empty());
    assert!(link.pushed.is_empty());
}

#[test]
fn a_large_first_sync_crosses_in_pages_and_resumes_after_a_dropped_link() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let filler = "x".repeat(600);
    for i in 0..40 {
        a.remember(
            &format!("fact-bulk-{i:02}"),
            &format!("{filler} {i}\n"),
            "2026-12-20T00:00:00Z",
        );
    }
    let mut cur = Cursors::default();

    let mut link = Direct::to(&a, now);
    link.fail_after_pulls = Some(3);
    let err = cur
        .sync_over(&b, &a, &mut link, MIN_PAGE_BYTES)
        .unwrap_err();
    assert_eq!(err, MeshError::Failed("link dropped".into()));
    let got = b.node_ids().len();
    assert!(
        (3..40).contains(&got),
        "three pages landed before the drop: {got}"
    );
    let resume_from = cur.0[&(b.id.clone(), a.id.clone())].pulled;
    assert!(resume_from.amr > 0);

    let mut link = Direct::to(&a, now);
    let run = cur.sync_over(&b, &a, &mut link, MIN_PAGE_BYTES).unwrap();
    assert!(run.pages_pulled > 5, "pages: {}", run.pages_pulled);
    assert_eq!(link.pulled[0].since_cursor, resume_from.amr);
    for page in &link.pulled {
        let len = serde_json::to_vec(page).unwrap().len();
        assert!(len < MIN_PAGE_BYTES + 2048, "page of {len} bytes");
    }
    assert_eq!(b.node_ids().len(), 40);
    assert!(b.body_of("fact-bulk-39").contains(" 39"));
}

#[test]
fn skills_and_prefs_sync_incrementally_with_tombstones() {
    let now = crate::now_ms();
    let (a, b, c) = (Device::new("a"), Device::new("b"), Device::new("c"));
    let mut cur = Cursors::default();
    a.write_skill("alpha", "Say alpha.");
    a.write_skill("beta", "Say beta.");
    a.write_app_json(serde_json::json!({ "theme": "dark", "textSize": 14 }));

    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let names: Vec<&str> = link.pulled[0]
        .skills
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, vec!["alpha", "beta"]);
    assert_eq!(link.pulled[0].prefs.len(), 2);
    assert!(b.skill_text("beta").unwrap().contains("Say beta."));
    assert_eq!(b.app_json()["theme"], "dark");
    cur.sync(&c, &b, now);
    assert!(c.skill_text("alpha").unwrap().contains("Say alpha."));
    assert_eq!(c.app_json()["textSize"], 14);

    // Nothing changed: nothing is sent.
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    assert!(link.pulled[0].skills.is_empty());
    assert!(link.pulled[0].prefs.is_empty());

    // One edited skill and one pref: only they are sent.
    std::thread::sleep(std::time::Duration::from_millis(20));
    a.write_skill("alpha", "Say alpha twice.");
    a.write_app_json(serde_json::json!({ "theme": "light", "textSize": 14 }));
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let sent: Vec<&str> = link.pulled[0]
        .skills
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(sent, vec!["alpha"]);
    let prefs: Vec<&str> = link.pulled[0]
        .prefs
        .iter()
        .map(|p| p.key.as_str())
        .collect();
    assert_eq!(prefs, vec!["theme"]);
    assert!(b.skill_text("alpha").unwrap().contains("Say alpha twice."));
    assert_eq!(b.app_json()["theme"], "light");

    // A deleted skill travels as a tombstone and is archived (never deleted)
    // on B, then relayed to C.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::remove_dir_all(a.dir.join("skills").join("beta")).unwrap();
    let later = crate::now_ms();
    let mut link = Direct::to(&a, later);
    let run = cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let tomb = &link.pulled[0].skills;
    assert_eq!(tomb.len(), 1);
    assert_eq!(tomb[0].name, "beta");
    assert!(tomb[0].archived);
    assert!(tomb[0].skill_md.is_empty());
    assert_eq!(run.applied.skills_archived, 1);
    assert!(b.skill_text("beta").is_none());
    assert!(b.dir.join("skills/.archived/beta/SKILL.md").is_file());
    cur.sync(&c, &b, crate::now_ms());
    assert!(c.skill_text("beta").is_none());
    assert!(c.skill_text("alpha").unwrap().contains("Say alpha twice."));
    assert_eq!(c.app_json()["theme"], "light");
}

#[test]
fn api_keys_tokens_paths_and_hardware_settings_never_leave_the_device() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_app_json(serde_json::json!({
        "theme": "dark",
        "xaiApiKey": SECRET,
        "preferred_model": "grok-local",
        "modelsDir": "/home/user/models",
        "gpuLayers": 44,
        "AccessMode": "full",
        "personality": format!("calm {SECRET}"),
    }));
    a.remember(
        "fact-key",
        &format!("my key is {SECRET}\n"),
        "2026-12-20T00:00:00Z",
    );
    a.write_skill("leaky", &format!("Use token {SECRET} for calls."));
    fs::write(
        a.dir.join("hub-join.json"),
        format!(r#"{{"token":"{SECRET}"}}"#),
    )
    .unwrap();
    fs::write(
        a.dir.join("fleet-sync-cursors.json"),
        format!(r#"{{"x":"{SECRET}"}}"#),
    )
    .unwrap();

    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let wire = serde_json::to_string(&link.pulled).unwrap();
    for needle in [
        SECRET,
        "xaiApiKey",
        "preferred_model",
        "/home/user/models",
        "gpuLayers",
        "AccessMode",
        "leaky",
    ] {
        assert!(!wire.contains(needle), "{needle} crossed the wire");
    }
    assert!(wire.contains("fact-key"));
    let app = b.app_json();
    assert_eq!(app["theme"], "dark");
    assert!(app.get("xaiApiKey").is_none());
    assert!(!app.to_string().contains(SECRET));
    assert!(!b.dir.join("hub-join.json").exists());
    assert!(!b.body_of("fact-key").contains(SECRET));
}

#[test]
fn item_log_survives_a_restart_and_only_bumps_on_change() {
    let now = crate::now_ms();
    let a = Device::new("a");
    a.write_skill("alpha", "Say alpha.");
    let (first, _) = refresh_items(&a.dir, now).unwrap();
    let (again, _) = refresh_items(&a.dir, now).unwrap();
    assert_eq!(first, again);
    assert_eq!(first.cursor, 1);
    let page = export_page(
        &a.store,
        &a.dir,
        SyncCursor { amr: 0, items: 1 },
        &a.id,
        now,
        PAGE_BYTES,
    )
    .unwrap();
    assert!(page.delta.skills.is_empty());
    assert_eq!(
        page.next,
        SyncCursor {
            amr: page.next.amr,
            items: 1
        }
    );
    assert!(!page.more);
}

#[test]
fn a_skill_that_stops_exporting_is_never_tombstoned_while_its_folder_is_there() {
    let now = crate::now_ms();
    let a = Device::new("a");
    // Folder name and frontmatter name differ; the export key is `my-helper`.
    let dir = a.dir.join("skills").join("My Helper");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: My Helper\ndescription: helper\n---\nSay hi.\n",
    )
    .unwrap();
    let (log, live) = refresh_items(&a.dir, now).unwrap();
    assert!(
        live.skills.contains_key("skill:my-helper"),
        "{:?}",
        live.skills.keys()
    );
    let rev = log.items["skill:my-helper"].rev;
    // It grows past the size cap and stops exporting, but its folder is
    // still there.
    fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: My Helper\ndescription: helper\n---\n{}\n",
            "Say hi. ".repeat(200_000)
        ),
    )
    .unwrap();
    let (log, live) = refresh_items(&a.dir, now).unwrap();
    assert!(!live.skills.contains_key("skill:my-helper"));
    let meta = &log.items["skill:my-helper"];
    assert_eq!(meta.gone_at_ms, None);
    assert_eq!(meta.rev, rev);
    // Only a missing folder is a tombstone.
    fs::remove_dir_all(&dir).unwrap();
    let (log, _) = refresh_items(&a.dir, now).unwrap();
    assert_eq!(log.items["skill:my-helper"].gone_at_ms, Some(now));
}

#[test]
fn an_older_peer_gets_the_newest_item_changes_that_fit_one_legacy_page() {
    let now = crate::now_ms();
    let a = Device::new("a");
    let body = "Step. ".repeat(1200);
    for i in 0..12 {
        a.write_skill(&format!("bulk-{i:02}"), &body);
        refresh_items(&a.dir, now).unwrap();
    }
    a.write_skill("fresh-edit", "Say fresh.");
    let page = export_legacy_page(&a.store, &a.dir, 0, &a.id, now).unwrap();
    let names: Vec<&str> = page.delta.skills.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names.first(), Some(&"fresh-edit"));
    assert!(
        names.len() < 13,
        "a legacy page is bounded: {}",
        names.len()
    );
    let len = serde_json::to_vec(&page.delta).unwrap().len();
    assert!(len <= LEGACY_PAGE_BYTES, "legacy page of {len} bytes");
}

#[test]
fn three_device_chat_and_attachment_sync_converges_concurrent_edits_and_rebuilds_search() {
    let now = crate::now_ms();
    let (a, b, c) = (Device::new("a"), Device::new("b"), Device::new("c"));
    let mut cur = Cursors::default();

    a.write_chat(
        "shell-trip-1",
        "Trip draft",
        1000,
        "/work/laptop",
        false,
        0,
        &[("plan the harbor ferry", "Ferry leaves at seven.", 2000)],
    );
    a.write_attach("shell-trip-1", "notes.txt", b"pack raincoat");

    // A -> B syncs chat, attachment, and rebuilds session_search.sqlite on B.
    let run_ba = cur.sync(&b, &a, now);
    assert_eq!(run_ba.applied.chats_applied, 1);
    assert_eq!(run_ba.applied.attachments_applied, 1);
    assert_eq!(
        b.read_attach("shell-trip-1", "notes.txt").unwrap(),
        b"pack raincoat"
    );
    assert_eq!(b.search_sessions("harbor ferry").len(), 1);

    // A goes offline. B and C edit/append concurrently and B renames.
    b.append_chat_turn(
        "shell-trip-1",
        "add coffee stop",
        "Espresso at pier two.",
        3000,
    );
    b.rename_chat("shell-trip-1", "Harbor weekend", 4000);
    // C syncs from B (relays A's original turn + B's turn + B's rename + attachment).
    cur.sync(&c, &b, now);
    assert_eq!(
        c.read_chat_title("shell-trip-1").as_deref(),
        Some("Harbor weekend")
    );
    assert_eq!(
        c.read_attach("shell-trip-1", "notes.txt").unwrap(),
        b"pack raincoat"
    );
    assert_eq!(c.search_sessions("Espresso").len(), 1);

    // A comes back with its own concurrent turn appended while offline.
    a.append_chat_turn(
        "shell-trip-1",
        "check sunset tide",
        "Low tide at six.",
        3500,
    );
    for _ in 0..2 {
        cur.sync(&a, &b, now);
        cur.sync(&b, &c, now);
        cur.sync(&c, &a, now);
    }

    let texts_a = a.read_chat_texts("shell-trip-1");
    let texts_b = b.read_chat_texts("shell-trip-1");
    let texts_c = c.read_chat_texts("shell-trip-1");
    assert_eq!(texts_a, texts_b);
    assert_eq!(texts_b, texts_c);
    assert_eq!(texts_a.len(), 6);
    assert_eq!(
        a.read_chat_title("shell-trip-1").as_deref(),
        Some("Harbor weekend")
    );
    assert_eq!(
        b.read_chat_title("shell-trip-1").as_deref(),
        Some("Harbor weekend")
    );
    assert_eq!(
        c.read_chat_title("shell-trip-1").as_deref(),
        Some("Harbor weekend")
    );
    assert_eq!(a.search_sessions("sunset tide").len(), 1);
    assert_eq!(c.search_sessions("sunset tide").len(), 1);

    // Local cwd on A stays intact.
    let head_a: serde_json::Value = serde_json::from_str(
        fs::read_to_string(mesh_chat::session_path(&a.dir, "shell-trip-1"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(head_a["cwd"], "/work/laptop");
}

#[test]
fn chat_and_attachment_deletes_propagate_and_offline_peer_catches_up() {
    let t0 = 1_795_000_000_000u64;
    let (a, b, c, d) = (
        Device::new("a"),
        Device::new("b"),
        Device::new("c"),
        Device::new("d"),
    );
    let mut cur = Cursors::default();

    a.write_chat(
        "shell-del-chat",
        "Temp chat",
        t0,
        "/work/a",
        false,
        0,
        &[("ephemeral pelican topic", "Got it.", t0 + 100)],
    );
    a.write_chat(
        "shell-keep-chat",
        "Keep chat",
        t0,
        "/work/a",
        false,
        0,
        &[("keep dolphin note", "Saved.", t0 + 100)],
    );
    a.write_attach("shell-keep-chat", "remove-me.txt", b"old attachment");
    a.write_attach("shell-keep-chat", "stay.txt", b"kept attachment");

    cur.sync(&b, &a, t0 + 200);
    cur.sync(&d, &a, t0 + 200);
    assert_eq!(b.search_sessions("pelican").len(), 1);
    assert_eq!(d.search_sessions("pelican").len(), 1);

    // Delete one chat and one attachment on A at a later time.
    let t_del = crate::now_ms().max(t0 + 10_000);
    mesh_chat::remove_session_files(&a.dir, "shell-del-chat").unwrap();
    mesh_chat::remove_attachment_file(&a.dir, "shell-keep-chat", "remove-me.txt").unwrap();
    cur.sync(&b, &a, t_del);
    assert!(!mesh_chat::session_path(&b.dir, "shell-del-chat").exists());
    assert!(b.search_sessions("pelican").is_empty());
    assert!(b.read_attach("shell-keep-chat", "remove-me.txt").is_none());
    assert_eq!(
        b.read_attach("shell-keep-chat", "stay.txt").unwrap(),
        b"kept attachment"
    );

    // A goes offline; C catches up from B and never gets deleted items.
    cur.sync(&c, &b, t_del + 100);
    assert!(!mesh_chat::session_path(&c.dir, "shell-del-chat").exists());
    assert!(c.read_attach("shell-keep-chat", "remove-me.txt").is_none());
    assert_eq!(
        c.read_attach("shell-keep-chat", "stay.txt").unwrap(),
        b"kept attachment"
    );
    assert_eq!(c.search_sessions("dolphin").len(), 1);

    // D (which held stale pre-delete copies) syncs with C: C rejects resurrection and D deletes both.
    cur.sync(&d, &c, t_del + 200);
    assert!(!mesh_chat::session_path(&c.dir, "shell-del-chat").exists());
    assert!(c.read_attach("shell-keep-chat", "remove-me.txt").is_none());
    assert!(!mesh_chat::session_path(&d.dir, "shell-del-chat").exists());
    assert!(d.search_sessions("pelican").is_empty());
    assert!(d.read_attach("shell-keep-chat", "remove-me.txt").is_none());
    assert_eq!(
        d.read_attach("shell-keep-chat", "stay.txt").unwrap(),
        b"kept attachment"
    );
}

#[test]
fn large_attachment_transfers_in_chunks_skips_existing_blobs_and_resumes() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let mut cur = Cursors::default();

    a.write_chat(
        "shell-big",
        "Big file",
        1000,
        "/work/a",
        false,
        0,
        &[("attached archive", "Received.", 1100)],
    );
    // 600 KiB deterministic binary payload -> 5 chunks at 128 KiB default chunk size.
    let big: Vec<u8> = (0..600 * 1024)
        .map(|i| ((i * 73 + 19) % 251) as u8)
        .collect();
    a.write_attach("shell-big", "bundle.bin", &big);

    // Drop after 2 chunks on pull, then resume from partial blob on disk.
    let mut link1 = Direct::to(&a, now);
    link1.fail_after_blob_pulls = Some(2);
    let err = cur.sync_over(&b, &a, &mut link1, PAGE_BYTES).unwrap_err();
    assert_eq!(err, MeshError::Failed("blob link dropped".into()));
    assert_eq!(link1.blob_pulls, 2);
    let sha = mesh_chat::sha256_bytes(&big);
    assert_eq!(
        mesh_chat::partial_blob_len(&b.dir, &sha),
        (2 * mesh_chat::BLOB_CHUNK_BYTES) as u64
    );

    let mut link2 = Direct::to(&a, now);
    let run2 = cur.sync_over(&b, &a, &mut link2, PAGE_BYTES).unwrap();
    assert_eq!(link2.blob_pulls, 3);
    assert_eq!(run2.applied.attachments_applied, 1);
    assert_eq!(b.read_attach("shell-big", "bundle.bin").unwrap(), big);
    assert_eq!(mesh_chat::partial_blob_len(&b.dir, &sha), 0);

    // Second attachment with identical bytes must transfer 0 blob chunks (dedup by SHA-256).
    a.write_attach("shell-big", "bundle-alias.bin", &big);
    let mut link3 = Direct::to(&a, now);
    let run3 = cur.sync_over(&b, &a, &mut link3, PAGE_BYTES).unwrap();
    assert_eq!(link3.blob_pulls, 0);
    assert_eq!(link3.blob_pushes, 0);
    assert_eq!(run3.applied.attachments_applied, 1);
    assert_eq!(b.read_attach("shell-big", "bundle-alias.bin").unwrap(), big);

    // Push direction (B creates a large attachment and pushes to A in chunks).
    let big2: Vec<u8> = (0..300 * 1024)
        .map(|i| ((i * 17 + 5) % 251) as u8)
        .collect();
    b.write_attach("shell-big", "reply.bin", &big2);
    let mut link4 = Direct::to(&a, now + 10);
    cur.sync_over(&b, &a, &mut link4, PAGE_BYTES).unwrap();
    assert_eq!(link4.blob_pushes, 3);
    assert_eq!(a.read_attach("shell-big", "reply.bin").unwrap(), big2);
}

#[test]
fn chats_and_attachments_never_leak_secrets_tokens_scratch_or_local_paths() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let mesh_tok = format!("mesh_{}", "de".repeat(32));
    let local_cfg = a.dir.to_string_lossy().to_string();
    let send_line = format!(
        "File safe.txt is on this computer at {local_cfg}/sessions/shell-sec/attach/safe.txt. Read it yourself."
    );
    a.write_chat(
        "shell-sec",
        &format!("Title with {SECRET}"),
        1000,
        "/home/user/private-repo",
        true,
        1500,
        &[(
            &format!("{send_line}\nmy key is {SECRET} and {mesh_tok}"),
            &format!("path {local_cfg}/secret.json noted"),
            1600,
        )],
    );
    a.write_chat(
        "shell-scratch-local",
        "Scratch secret",
        1000,
        "/home/user/scratch",
        false,
        0,
        &[("never sync scratch chat", "ok", 1100)],
    );
    a.write_attach("shell-sec", "safe.txt", b"safe content only");
    a.write_attach("shell-sec", ".env", format!("API_KEY={SECRET}").as_bytes());
    a.write_attach(
        "shell-sec",
        "leaked.txt",
        format!("token {SECRET}").as_bytes(),
    );

    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let wire = serde_json::to_string(&link.pulled).unwrap();
    // As the wire would write it: a Windows path has its backslashes doubled.
    let as_json = |path: &str| serde_json::to_string(path).unwrap().replace('"', "");
    let wire_cfg = as_json(&local_cfg);
    for needle in [
        SECRET,
        mesh_tok.as_str(),
        "/home/user/private-repo",
        wire_cfg.as_str(),
        "shell-scratch-local",
        "never sync scratch chat",
        "leaked.txt",
        ".env",
    ] {
        assert!(!wire.contains(needle), "{needle} leaked over wire");
    }
    assert!(wire.contains("sessions/shell-sec/attach/safe.txt."));
    assert!(!mesh_chat::session_path(&b.dir, "shell-scratch-local").exists());
    assert!(b.read_attach("shell-sec", ".env").is_none());
    assert!(b.read_attach("shell-sec", "leaked.txt").is_none());
    assert_eq!(
        b.read_attach("shell-sec", "safe.txt").unwrap(),
        b"safe content only"
    );

    // Attachment send-line path on B is localized to B's config dir and re-sanitizes cleanly.
    let b_texts = b.read_chat_texts("shell-sec");
    let on_b = mesh_chat::attach_file_path(&b.dir, "shell-sec", "safe.txt");
    assert!(b_texts[0].contains(&format!("{}.", on_b.display())));
    // First pull from A -> B has no cursor yet, so B sends canonical state; A applies zero changes
    // and B's config path never crosses the wire.
    let mut rev_link = Direct::to(&b, now + 10);
    let rev_run = cur.sync_over(&a, &b, &mut rev_link, PAGE_BYTES).unwrap();
    assert_eq!(rev_run.applied.chats_applied, 0);
    assert_eq!(rev_run.applied.attachments_applied, 0);
    let rev_wire = serde_json::to_string(&rev_link.pulled).unwrap();
    assert!(!rev_wire.contains(&as_json(&b.dir.to_string_lossy())));
    assert!(!rev_wire.contains(SECRET));
    // Once both directions have cursors, a quiet sync moves zero chats or attachments.
    let mut quiet = Direct::to(&b, now + 20);
    cur.sync_over(&a, &b, &mut quiet, PAGE_BYTES).unwrap();
    assert!(quiet
        .pulled
        .iter()
        .all(|d| d.chats.is_empty() && d.attachments.is_empty()));
}

#[test]
fn chat_pagination_across_small_pages_and_quiet_sync_no_echo() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let filler = "note ".repeat(120);
    let turns: Vec<(String, String, u64)> = (0..10)
        .map(|i| {
            (
                format!("ask {i} {filler}"),
                format!("ans {i} {filler}"),
                1000 + i as u64,
            )
        })
        .collect();
    let turn_refs: Vec<(&str, &str, u64)> = turns
        .iter()
        .map(|(q, r, t)| (q.as_str(), r.as_str(), *t))
        .collect();
    a.write_chat(
        "shell-page",
        "Paged chat",
        900,
        "/work/a",
        false,
        0,
        &turn_refs,
    );

    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    let run = cur.sync_over(&b, &a, &mut link, MIN_PAGE_BYTES).unwrap();
    assert!(
        run.pages_pulled > 3,
        "expected multiple pages, got {}",
        run.pages_pulled
    );
    assert_eq!(b.read_chat_texts("shell-page").len(), 20);

    // Quiet re-sync moves zero chats, attachments, or bytes.
    let mut quiet = Direct::to(&a, now + 10);
    let run_q = cur.sync_over(&b, &a, &mut quiet, PAGE_BYTES).unwrap();
    assert_eq!(run_q.pages_pulled, 1);
    assert_eq!(run_q.pages_pushed, 0);
    assert!(quiet.pulled[0].is_empty());

    // Legacy export skips chats and attachments completely.
    let legacy = export_legacy_page(&a.store, &a.dir, 0, &a.id, now).unwrap();
    assert!(legacy.delta.chats.is_empty());
    assert!(legacy.delta.attachments.is_empty());
}
