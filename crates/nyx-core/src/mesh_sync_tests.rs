use super::*;
use crate::amr::{AmrStore, EdgeRel, MemoryEngine, NodeDraft, NodeType, Sealer, Sensitivity};
use crate::sync_settings::SyncCategory as SyncCat;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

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

    fn write_tabs_store(&self, body: &str) {
        fs::write(self.dir.join(crate::chat_sync_policy::STORE_FILE), body).unwrap();
    }

    fn set_main_and_opt_out(&self, main_id: &str, opted_out: &[&str]) {
        let mut tabs = serde_json::Map::new();
        for id in opted_out {
            tabs.insert((*id).into(), serde_json::json!({ "syncDisabled": true }));
        }
        let body = serde_json::json!({
            "mainId": main_id,
            "tabs": tabs,
            "syncResumeGeneration": 0,
        });
        self.write_tabs_store(&serde_json::to_string_pretty(&body).unwrap());
    }

    fn enable_chat_sync(&self, id: &str, generation: u64) {
        let path = self.dir.join(crate::chat_sync_policy::STORE_FILE);
        let mut store: serde_json::Value = fs::read_to_string(&path)
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or_else(|| serde_json::json!({ "tabs": {} }));
        store["syncResumeGeneration"] = serde_json::json!(generation);
        store["tabs"][id] = serde_json::json!({
            "syncDisabled": false,
            "syncResumeGeneration": generation,
        });
        fs::write(&path, serde_json::to_string_pretty(&store).unwrap()).unwrap();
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
    from_id: String,
    caps: crate::hub_sync::SyncCaps,
    now: u64,
    pulled: Vec<AmrDelta>,
    pushed: Vec<AmrDelta>,
    blob_pulls: usize,
    blob_pushes: usize,
    fail_after_pulls: Option<usize>,
    fail_after_blob_pulls: Option<usize>,
    fail_push: bool,
    peer_caps: PeerCapabilities,
}

impl<'a> Direct<'a> {
    fn to(peer: &'a Device, now: u64) -> Self {
        Self {
            peer,
            from_id: String::new(),
            caps: crate::hub_sync::SyncCaps {
                chat_state: true,
                personal_locations: false,
                ..Default::default()
            },
            now,
            pulled: Vec::new(),
            pushed: Vec::new(),
            blob_pulls: 0,
            blob_pushes: 0,
            fail_after_pulls: None,
            fail_after_blob_pulls: None,
            fail_push: false,
            peer_caps: PeerCapabilities::default(),
        }
    }
}

impl PeerLink for Direct<'_> {
    fn peer_id(&self) -> &str {
        &self.peer.id
    }

    fn receiver_caps(&self) -> crate::hub_sync::SyncCaps {
        crate::app_json::local_sync_caps(&self.peer.dir)
    }

    fn peer_capabilities(&self) -> PeerCapabilities {
        self.peer_caps
    }

    fn pull(
        &mut self,
        since: SyncCursor,
        expected: &crate::hub_sync::SyncLogIds,
        max_bytes: usize,
    ) -> Result<PulledPage, MeshError> {
        if self.fail_after_pulls == Some(self.pulled.len()) {
            return Err(MeshError::Failed("link dropped".into()));
        }
        // Puller caps: Direct does not know the local device; advertise chat
        // state and honor the peer's own personal-locations opt-in only when
        // the caller set both sides. Tests that need locations opt in on both.
        let for_peer = if self.from_id.is_empty() {
            None
        } else {
            Some(self.from_id.as_str())
        };
        let exp = if expected.amr.is_some() || expected.items.is_some() {
            Some(expected)
        } else {
            None
        };
        let page = export_page_with_expected_peer(
            &self.peer.store,
            &self.peer.dir,
            since,
            exp,
            &self.peer.id,
            self.now,
            max_bytes,
            for_peer,
            &self.caps,
            self.peer_caps,
            false,
        )?;
        note_served_page(&self.peer.dir, &self.from_id, since, &page);
        self.pulled.push(page.delta.clone());
        Ok(PulledPage {
            delta: page.delta.clone(),
            next: page.next,
            more: page.more,
            amr_log_id: page.delta.amr_log_id.clone(),
            items_log_id: page.delta.items_log_id.clone(),
        })
    }

    fn push(&mut self, page: &SyncPage) -> Result<PushReceipt, MeshError> {
        if self.fail_push {
            return Err(MeshError::Failed("push dropped".into()));
        }
        let mut report = apply_page_from(
            &self.peer.store,
            &self.peer.dir,
            &page.delta,
            self.now,
            &self.from_id,
        )?;
        finish_expired_snapshot_page(
            &self.peer.dir,
            &self.from_id,
            &page.delta,
            page.more,
            self.now,
            &mut report,
        )?;
        self.pushed.push(page.delta.clone());
        Ok(PushReceipt {
            missing_blobs: report
                .missing_blobs
                .into_iter()
                .map(|sha| {
                    let (offset, bitmap) = mesh_chat::pending_blob_hashes(&self.peer.dir)
                        .into_iter()
                        .find(|h| h == &sha)
                        .map(|_| {
                            let len = mesh_chat::partial_blob_len(&self.peer.dir, &sha);
                            // Prefer bitmap resume when present.
                            if let Some(manifest) =
                                crate::mesh_blob_index::load_manifest(&self.peer.dir, &sha)
                            {
                                crate::mesh_blob_index::resume_offset(
                                    &self.peer.dir,
                                    &sha,
                                    manifest.total_size,
                                )
                            } else {
                                (len, None)
                            }
                        })
                        .unwrap_or((0, None));
                    MissingBlob {
                        sha256: sha,
                        offset,
                        bitmap,
                    }
                })
                .collect(),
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
        link.from_id = me.id.clone();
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
        let mut cursors = self.0.get(&key).cloned().unwrap_or_default();
        let mut saved = cursors.clone();
        if link.from_id.is_empty() {
            link.from_id = me.id.clone();
        }
        link.caps = crate::app_json::local_sync_caps(&me.dir);
        let now = link.now;
        let out = sync_with_peer(
            &me.replica(),
            link,
            &mut cursors,
            now,
            page_bytes,
            &mut |c, _| saved = c.clone(),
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
    a.write_app_json(serde_json::json!({ "theme": "dark", "dreamHour": 3 }));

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
    assert_eq!(c.app_json()["dreamHour"], 3);

    // Nothing changed: nothing is sent.
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    assert!(link.pulled[0].skills.is_empty());
    assert!(link.pulled[0].prefs.is_empty());

    // One edited skill and one pref: only they are sent.
    std::thread::sleep(std::time::Duration::from_millis(20));
    a.write_skill("alpha", "Say alpha twice.");
    a.write_app_json(serde_json::json!({ "theme": "light", "dreamHour": 3 }));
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
    let (first, _) = refresh_items(&a.dir, &a.id, now).unwrap();
    let (again, _) = refresh_items(&a.dir, &a.id, now).unwrap();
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
    let (log, live) = refresh_items(&a.dir, &a.id, now).unwrap();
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
    let (log, live) = refresh_items(&a.dir, &a.id, now).unwrap();
    assert!(!live.skills.contains_key("skill:my-helper"));
    let meta = &log.items["skill:my-helper"];
    assert_eq!(meta.gone_at_ms, None);
    assert_eq!(meta.rev, rev);
    // Only a missing folder is a tombstone.
    fs::remove_dir_all(&dir).unwrap();
    let (log, _) = refresh_items(&a.dir, &a.id, now).unwrap();
    assert_eq!(log.items["skill:my-helper"].gone_at_ms, Some(now));
}

#[test]
fn an_older_peer_gets_the_newest_item_changes_that_fit_one_legacy_page() {
    let now = crate::now_ms();
    let a = Device::new("a");
    let body = "Step. ".repeat(1200);
    for i in 0..12 {
        a.write_skill(&format!("bulk-{i:02}"), &body);
        refresh_items(&a.dir, &a.id, now).unwrap();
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

#[test]
fn main_chats_never_sync_in_either_direction() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.set_main_and_opt_out("shell-main-aaaa", &[]);
    b.set_main_and_opt_out("shell-main-bbbb", &[]);
    a.write_chat(
        "shell-main-aaaa",
        "Main",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("main a private", "ok", 1100)],
    );
    a.write_chat(
        "shell-main",
        "Legacy Main",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("legacy main a", "ok", 1100)],
    );
    a.write_chat(
        "shell-regular-a",
        "Shared A",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("hello from a", "hi", 1200)],
    );
    b.write_chat(
        "shell-main-bbbb",
        "Main",
        1000,
        "/home/user/b",
        true,
        1000,
        &[("main b private", "ok", 1100)],
    );
    b.write_chat(
        "shell-main",
        "Legacy Main",
        1000,
        "/home/user/b",
        true,
        1000,
        &[("legacy main b", "ok", 1100)],
    );
    b.write_chat(
        "shell-regular-b",
        "Shared B",
        1000,
        "/home/user/b",
        true,
        1000,
        &[("hello from b", "hi", 1200)],
    );

    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let wire = serde_json::to_string(&link.pulled).unwrap();
    assert!(!wire.contains("shell-main-aaaa"));
    assert!(!wire.contains("main a private"));
    assert!(!wire.contains("legacy main a"));
    assert!(mesh_chat::session_path(&b.dir, "shell-regular-a").exists());
    assert!(!mesh_chat::session_path(&b.dir, "shell-main-aaaa").exists());
    assert!(mesh_chat::session_path(&a.dir, "shell-main-aaaa").exists());

    let mut rev = Direct::to(&b, now + 10);
    cur.sync_over(&a, &b, &mut rev, PAGE_BYTES).unwrap();
    assert!(mesh_chat::session_path(&a.dir, "shell-regular-b").exists());
    assert!(!mesh_chat::session_path(&a.dir, "shell-main-bbbb").exists());

    // Old-peer payload delivered directly to apply_page is still filtered.
    let mut page = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now,
        PAGE_BYTES,
    )
    .unwrap();
    page.delta.chats.push(crate::hub_sync::ChatSyncRecord {
        id: "shell-main-oldpeer".into(),
        header: Some(crate::hub_sync::ChatSyncHeader {
            id: "shell-main-oldpeer".into(),
            title: "Main".into(),
            created: 1,
            model: String::new(),
            renamed: true,
            title_updated_ms: 1,
            forked_from: String::new(),
        }),
        messages: vec![],
        updated_ms: now,
        deleted: false,
        deleted_at_ms: 0,
    });
    apply_page(&b.store, &b.dir, &page.delta, now).unwrap();
    assert!(!mesh_chat::session_path(&b.dir, "shell-main-oldpeer").exists());
}

#[test]
fn opted_out_chat_and_attachments_do_not_sync_or_relay() {
    let now = crate::now_ms();
    let (a, b, c) = (Device::new("a"), Device::new("b"), Device::new("c"));
    a.set_main_and_opt_out("shell-main-a", &["shell-paused"]);
    b.set_main_and_opt_out("shell-main-b", &[]);
    c.set_main_and_opt_out("shell-main-c", &[]);
    a.write_chat(
        "shell-paused",
        "Paused",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("paused body", "ok", 1100)],
    );
    a.write_attach("shell-paused", "secret.bin", b"paused-bytes");
    a.write_chat(
        "shell-live",
        "Live",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("live body", "ok", 1100)],
    );
    a.write_attach("shell-live", "ok.txt", b"live-bytes");

    let mut ab = Cursors::default();
    let mut link_ab = Direct::to(&a, now);
    ab.sync_over(&b, &a, &mut link_ab, PAGE_BYTES).unwrap();
    assert!(mesh_chat::session_path(&b.dir, "shell-live").exists());
    assert!(!mesh_chat::session_path(&b.dir, "shell-paused").exists());
    assert!(b.read_attach("shell-paused", "secret.bin").is_none());
    assert_eq!(
        b.read_attach("shell-live", "ok.txt").unwrap(),
        b"live-bytes"
    );

    // Three-device relay: B must not forward the excluded chat to C.
    let mut bc = Cursors::default();
    let mut link_bc = Direct::to(&b, now + 10);
    bc.sync_over(&c, &b, &mut link_bc, PAGE_BYTES).unwrap();
    assert!(mesh_chat::session_path(&c.dir, "shell-live").exists());
    assert!(!mesh_chat::session_path(&c.dir, "shell-paused").exists());

    // Incoming tombstone for the paused chat does not alter the local copy.
    let tomb = crate::hub_sync::AmrDelta {
        version: 1,
        source_device_id: "peer".into(),
        since_cursor: 0,
        next_cursor: 1,
        nodes: vec![],
        edges: vec![],
        skills: vec![],
        prefs: vec![],
        chats: vec![crate::hub_sync::ChatSyncRecord {
            id: "shell-paused".into(),
            header: None,
            messages: vec![],
            updated_ms: now + 50,
            deleted: true,
            deleted_at_ms: now + 50,
        }],
        attachments: vec![],
        ..Default::default()
    };
    apply_page(&a.store, &a.dir, &tomb, now + 50).unwrap();
    assert!(mesh_chat::session_path(&a.dir, "shell-paused").exists());
    assert_eq!(a.read_chat_texts("shell-paused")[0], "paused body");
}

#[test]
fn excluding_previously_synced_chat_creates_no_tombstones() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    // Simulate a Main copy that landed before this policy existed.
    a.write_chat(
        "shell-main-old",
        "Main",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("was synced", "ok", 1100)],
    );
    b.write_chat(
        "shell-main-old",
        "Main",
        1000,
        "/home/user/b",
        true,
        1000,
        &[("was synced", "ok", 1100)],
    );
    a.write_chat(
        "shell-regular",
        "Regular",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("keep me", "ok", 1100)],
    );
    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    assert!(mesh_chat::session_path(&b.dir, "shell-regular").exists());

    // Seed an old item log entry for Main, then exclude both chats.
    {
        let mut log = read_item_log(&a.dir).unwrap();
        bump_item(
            &mut log,
            &ItemKind::Chat.key("shell-main-old"),
            "old".into(),
            None,
        );
        write_item_log(&a.dir, &log).unwrap();
    }
    a.set_main_and_opt_out("shell-main-old", &["shell-regular"]);
    let mut after = Direct::to(&a, now + 10);
    cur.sync_over(&b, &a, &mut after, PAGE_BYTES).unwrap();
    let wire = serde_json::to_string(&after.pulled).unwrap();
    assert!(
        !after.pulled.iter().any(|d| {
            d.chats
                .iter()
                .any(|c| (c.id == "shell-main-old" || c.id == "shell-regular") && c.deleted)
        }),
        "exclusion must not emit deletion tombstones: {wire}"
    );
    assert!(mesh_chat::session_path(&a.dir, "shell-main-old").exists());
    assert!(mesh_chat::session_path(&b.dir, "shell-main-old").exists());
    assert!(mesh_chat::session_path(&a.dir, "shell-regular").exists());
    assert!(mesh_chat::session_path(&b.dir, "shell-regular").exists());

    // Pagination still progresses past excluded log entries with a tiny budget.
    let page = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 20,
        MIN_PAGE_BYTES,
    )
    .unwrap();
    assert!(page.next.items > 0 || page.delta.is_empty() || !page.more);
}

#[test]
fn reenabled_chat_syncs_missed_changes_both_ways() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.set_main_and_opt_out("shell-main-a", &["shell-resume"]);
    b.set_main_and_opt_out("shell-main-b", &["shell-resume"]);
    a.write_chat(
        "shell-resume",
        "Resume",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("base a", "ok", 1100)],
    );
    b.write_chat(
        "shell-resume",
        "Resume",
        1000,
        "/home/user/b",
        true,
        1000,
        &[("base b", "ok", 1100)],
    );
    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    assert_eq!(
        b.read_chat_texts("shell-resume"),
        vec!["base b".to_string(), "ok".to_string()]
    );

    a.append_chat_turn("shell-resume", "missed a", "ans a", 2000);
    a.write_attach("shell-resume", "a.bin", b"attach-a");
    b.append_chat_turn("shell-resume", "missed b", "ans b", 2100);
    b.write_attach("shell-resume", "b.bin", b"attach-b");

    a.enable_chat_sync("shell-resume", 1);
    b.enable_chat_sync("shell-resume", 1);
    let mut resume = Direct::to(&a, now + 10);
    cur.sync_over(&b, &a, &mut resume, PAGE_BYTES).unwrap();
    let mut resume2 = Direct::to(&b, now + 20);
    cur.sync_over(&a, &b, &mut resume2, PAGE_BYTES).unwrap();

    let a_texts = a.read_chat_texts("shell-resume");
    let b_texts = b.read_chat_texts("shell-resume");
    assert!(a_texts.iter().any(|t| t == "missed b"), "{a_texts:?}");
    assert!(b_texts.iter().any(|t| t == "missed a"), "{b_texts:?}");
    assert_eq!(a.read_attach("shell-resume", "b.bin").unwrap(), b"attach-b");
    assert_eq!(b.read_attach("shell-resume", "a.bin").unwrap(), b"attach-a");

    let before = read_item_log(&a.dir).unwrap().cursor;
    refresh_items(&a.dir, &a.id, now + 30).unwrap();
    let after = read_item_log(&a.dir).unwrap().cursor;
    assert_eq!(before, after, "quiet refresh must not re-bump resume");
}

#[test]
fn excluded_attachment_blobs_are_not_served_or_written() {
    let now = crate::now_ms();
    let a = Device::new("a");
    a.set_main_and_opt_out("shell-main-a", &["shell-excluded"]);
    a.write_chat(
        "shell-excluded",
        "Excluded",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("x", "y", 1100)],
    );
    a.write_chat(
        "shell-allowed",
        "Allowed",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("x", "y", 1100)],
    );
    let unique = b"unique-excluded-bytes-only";
    let shared = b"shared-bytes-for-both";
    a.write_attach("shell-excluded", "only.bin", unique);
    a.write_attach("shell-excluded", "shared.bin", shared);
    a.write_attach("shell-allowed", "shared.bin", shared);
    let unique_sha = mesh_chat::sha256_bytes(unique);
    let shared_sha = mesh_chat::sha256_bytes(shared);

    assert!(
        mesh_chat::read_local_blob_chunk(&a.dir, &unique_sha, 0, 1024)
            .unwrap()
            .is_none()
    );
    assert!(
        mesh_chat::read_local_blob_chunk(&a.dir, &shared_sha, 0, 1024)
            .unwrap()
            .is_some()
    );

    mesh_chat::add_pending_attachment(
        &a.dir,
        &crate::hub_sync::AttachmentSyncRecord {
            session_id: "shell-excluded".into(),
            name: "pending.bin".into(),
            sha256: unique_sha.clone(),
            size: unique.len() as u64,
            updated_ms: now,
            deleted: false,
            deleted_at_ms: 0,
        },
    )
    .unwrap();
    mesh_chat::add_pending_attachment(
        &a.dir,
        &crate::hub_sync::AttachmentSyncRecord {
            session_id: "shell-allowed".into(),
            name: "pending.bin".into(),
            sha256: unique_sha.clone(),
            size: unique.len() as u64,
            updated_ms: now,
            deleted: false,
            deleted_at_ms: 0,
        },
    )
    .unwrap();
    // Excluded pending is ignored; allowed still listed.
    let hashes = mesh_chat::pending_blob_hashes(&a.dir);
    assert_eq!(hashes, vec![unique_sha.clone()]);
}

#[test]
fn regular_chat_titled_main_and_legacy_store_still_sync() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    // Legacy store JSON without new fields.
    a.write_tabs_store(r#"{"tabs":{}}"#);
    a.write_chat(
        "shell-named-main",
        "Main",
        1000,
        "/home/user/a",
        true,
        1000,
        &[("titled main still syncs", "ok", 1100)],
    );
    let mut cur = Cursors::default();
    let mut link = Direct::to(&a, now);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    assert!(mesh_chat::session_path(&b.dir, "shell-named-main").exists());
    assert_eq!(
        b.read_chat_texts("shell-named-main")[0],
        "titled main still syncs"
    );
}

#[test]
fn sync_blob_fsync_once_on_finalize() {
    let now = crate::now_ms();
    let a = Device::new("a");
    a.write_chat(
        "shell-fsync",
        "Fsync",
        1000,
        "/home/user/a",
        false,
        0,
        &[("hi", "there", 1100)],
    );
    let payload = vec![7u8; mesh_chat::BLOB_CHUNK_BYTES + 50];
    a.write_attach("shell-fsync", "chunk.bin", &payload);
    let sha = mesh_chat::sha256_bytes(&payload);

    let b = Device::new("b");
    mesh_chat::add_pending_attachment(
        &b.dir,
        &crate::hub_sync::AttachmentSyncRecord {
            session_id: "shell-fsync".into(),
            name: "chunk.bin".into(),
            sha256: sha.clone(),
            size: payload.len() as u64,
            updated_ms: now,
            deleted: false,
            deleted_at_ms: 0,
        },
    )
    .unwrap();

    crate::mesh_blob_index::reset_blob_io_counters();
    let chunk0 = mesh_chat::read_local_blob_chunk(&a.dir, &sha, 0, mesh_chat::BLOB_CHUNK_BYTES)
        .unwrap()
        .unwrap();
    let (done0, _) = apply_blob_chunk(&b.dir, &chunk0).unwrap();
    assert!(!done0);
    assert_eq!(
        crate::mesh_blob_index::blob_fsyncs(),
        0,
        "no fsync until finalize"
    );

    let chunk1 = mesh_chat::read_local_blob_chunk(
        &a.dir,
        &sha,
        mesh_chat::BLOB_CHUNK_BYTES as u64,
        mesh_chat::BLOB_CHUNK_BYTES,
    )
    .unwrap()
    .unwrap();
    let (done1, written) = apply_blob_chunk(&b.dir, &chunk1).unwrap();
    assert!(done1);
    assert_eq!(written, 1);
    assert_eq!(
        crate::mesh_blob_index::blob_fsyncs(),
        1,
        "exactly one fsync on finalize"
    );
    assert_eq!(b.read_attach("shell-fsync", "chunk.bin").unwrap(), payload);
}

#[test]
fn sync_lazy_blob_downloads_on_open() {
    let now = crate::now_ms();
    let a = Device::new("a");
    a.write_chat(
        "shell-lazy",
        "Lazy",
        1000,
        "/home/user/a",
        false,
        0,
        &[("attach later", "ok", 1100)],
    );
    // Larger than 1 MiB auto-pull threshold but under 8 MiB cap.
    let big = vec![3u8; (crate::mesh_blob_index::LAZY_AUTO_PULL_MAX_BYTES as usize) + 64];
    a.write_attach("shell-lazy", "big.bin", &big);
    let sha = mesh_chat::sha256_bytes(&big);

    let b = Device::new("b");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);

    // Metadata present; bytes deferred.
    assert!(mesh_chat::session_path(&b.dir, "shell-lazy").exists());
    assert!(b.read_attach("shell-lazy", "big.bin").is_none());
    assert!(mesh_chat::lazy_blob_waiting(&b.dir, &sha));
    assert!(
        !mesh_chat::pending_blob_hashes(&b.dir).contains(&sha),
        "auto pull skips lazy blobs"
    );

    assert_eq!(
        mesh_chat::ensure_attachment_bytes(&b.dir, "shell-lazy", "big.bin", true).unwrap(),
        mesh_chat::BlobFetchStatus::Pulling
    );
    assert!(mesh_chat::pending_blob_hashes_filtered(&b.dir, false).contains(&sha));
    cur.sync(&b, &a, now);
    assert_eq!(b.read_attach("shell-lazy", "big.bin").unwrap(), big);
}

#[test]
fn sync_lazy_blob_sync_now_includes_deferred_without_prior_request() {
    let now = crate::now_ms();
    let a = Device::new("a");
    a.write_chat(
        "shell-lazy-now",
        "Lazy now",
        1000,
        "/home/user/a",
        false,
        0,
        &[("hi", "ok", 1100)],
    );
    let big = vec![7u8; (crate::mesh_blob_index::LAZY_AUTO_PULL_MAX_BYTES as usize) + 32];
    a.write_attach("shell-lazy-now", "now.bin", &big);
    let b = Device::new("b");
    let mut cur = Cursors::default();
    // Background-style pass: metadata only.
    cur.sync(&b, &a, now);
    assert!(b.read_attach("shell-lazy-now", "now.bin").is_none());

    // Sync now: include_lazy pulls without request_blob_download.
    let key = (b.id.clone(), a.id.clone());
    let mut cursors = cur.0.get(&key).cloned().unwrap_or_default();
    let mut link = Direct::to(&a, now);
    sync_with_peer_opts(
        &b.replica(),
        &mut link,
        &mut cursors,
        now,
        PAGE_BYTES,
        &mut |_, _| {},
        true,
    )
    .unwrap();
    assert_eq!(b.read_attach("shell-lazy-now", "now.bin").unwrap(), big);
}

#[test]
fn sync_blob_push_resumes_from_receiver_offset() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let mut cur = Cursors::default();
    a.write_chat(
        "shell-resume",
        "Resume",
        1000,
        "/home/user/a",
        false,
        0,
        &[("x", "y", 1100)],
    );
    let payload = vec![5u8; mesh_chat::BLOB_CHUNK_BYTES + 80];
    a.write_attach("shell-resume", "r.bin", &payload);
    let sha = mesh_chat::sha256_bytes(&payload);

    // First sync: transfer metadata + start blob, then drop mid-blob.
    let mut link = Direct::to(&a, now);
    link.fail_after_blob_pulls = Some(1);
    let _ = cur.sync_over(&b, &a, &mut link, PAGE_BYTES);
    let partial = mesh_chat::partial_blob_len(&b.dir, &sha);
    assert!(partial > 0 && partial < payload.len() as u64);

    // Resume completes from receiver offset.
    cur.sync(&b, &a, now);
    assert_eq!(b.read_attach("shell-resume", "r.bin").unwrap(), payload);
}

#[test]
fn sync_pass_single_amr_backup_and_single_fts_update() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    // Seed enough AMR + chat pages that a sync crosses multiple apply_page calls.
    for i in 0..12 {
        a.remember(
            &format!("fact-backup-{i}"),
            &format!("memory row {i} with enough text"),
            "2026-12-01T00:00:00Z",
        );
    }
    for i in 0..8 {
        a.write_chat(
            &format!("shell-page-{i}"),
            &format!("Page {i}"),
            1000 + i as u64,
            "/home/user/a",
            false,
            0,
            &[(
                &format!("turn {i}"),
                &format!("body for search index {i}"),
                1100 + i as u64,
            )],
        );
    }
    // Priming sync so B has state (future merges create backups).
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);

    for i in 12..24 {
        a.remember(
            &format!("fact-backup-{i}"),
            &format!("second wave {i}"),
            "2026-12-01T01:00:00Z",
        );
    }
    for i in 0..8 {
        a.append_chat_turn(
            &format!("shell-page-{i}"),
            &format!("more {i}"),
            &format!("extra searchable {i}"),
            2000 + i as u64,
        );
    }

    crate::mesh_sync_pass::reset_pass_counters();
    let mut link = Direct::to(&a, now);
    // Tiny pages force many pull iterations within one sync_with_peer.
    cur.sync_over(&b, &a, &mut link, 4 * 1024).unwrap();
    assert!(
        crate::mesh_sync_pass::amr_backup_count() <= 1,
        "at most one AMR backup per pass, got {}",
        crate::mesh_sync_pass::amr_backup_count()
    );
    assert!(
        crate::mesh_sync_pass::fts_update_count() <= 1,
        "at most one FTS update per pass, got {}",
        crate::mesh_sync_pass::fts_update_count()
    );
}
struct LockSealer {
    locked: AtomicBool,
}

impl Sealer for LockSealer {
    fn seal(&self, aad: &str, plain: &str) -> Result<String, String> {
        if self.locked.load(Ordering::SeqCst) {
            return Err("locked".into());
        }
        Ok(format!("t:{}:{}", hex::encode(aad), hex::encode(plain)))
    }
    fn open(&self, aad: &str, sealed: &str) -> Result<String, String> {
        if self.locked.load(Ordering::SeqCst) {
            return Err("locked".into());
        }
        let rest = sealed
            .strip_prefix(&format!("t:{}:", hex::encode(aad)))
            .ok_or_else(|| "bad".to_string())?;
        String::from_utf8(hex::decode(rest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }
}

impl Device {
    fn attach_sealer(&mut self, sealer: Arc<LockSealer>) {
        self.store = AmrStore::at(self.dir.join("amr")).with_sealer(sealer);
        self.store.init().unwrap();
    }

    fn remember_personal(&self, id: &str, body: &str) {
        let draft = NodeDraft {
            id: id.into(),
            node_type: NodeType::Fact,
            created: "2026-12-01T00:00:00Z".into(),
            updated: "2026-12-20T00:00:00Z".into(),
            source: "user".into(),
            confidence: 0.9,
            tags: vec!["mesh".into()],
            body: body.into(),
            sensitivity: Sensitivity::Personal,
            consent_ref: String::new(),
        };
        MemoryEngine::remember(&self.store, &draft).unwrap();
    }
}

fn item_gone_at(dir: &std::path::Path, key: &str) -> Option<u64> {
    crate::mesh_item_log::read_item_log(dir)
        .ok()?
        .items
        .get(key)
        .and_then(|m| m.gone_at_ms)
}

fn load_item_log(dir: &std::path::Path) -> ItemLog {
    let stored = crate::mesh_item_log::read_item_log(dir).unwrap();
    ItemLog {
        log_id: stored.log_id,
        cursor: stored.cursor,
        items: stored
            .items
            .into_iter()
            .map(|(k, m)| {
                (
                    k,
                    ItemMeta {
                        rev: m.rev,
                        digest: m.digest,
                        gone_at_ms: m.gone_at_ms,
                        origin_node: m.origin_node,
                        origin_rev: m.origin_rev,
                        held_by: m.held_by,
                        gone_hlc: m.gone_hlc,
                        edit_hlc: m.edit_hlc,
                        vv: m.vv,
                        resolution_for: m.resolution_for,
                    },
                )
            })
            .collect(),
        applied_sync_resume_generation: stored.applied_sync_resume_generation,
        applied_chat_resume_generations: stored.applied_chat_resume_generations,
        applied_category_resume_generations: stored.applied_category_resume_generations,
    }
}

fn save_item_log(dir: &std::path::Path, log: &ItemLog) {
    let converted = crate::mesh_item_log::ItemLog {
        log_id: log.log_id.clone(),
        cursor: log.cursor,
        items: log
            .items
            .iter()
            .map(|(k, m)| {
                (
                    k.clone(),
                    crate::mesh_item_log::ItemMeta {
                        rev: m.rev,
                        digest: m.digest.clone(),
                        gone_at_ms: m.gone_at_ms,
                        origin_node: m.origin_node.clone(),
                        origin_rev: m.origin_rev,
                        held_by: m.held_by.clone(),
                        gone_hlc: m.gone_hlc.clone(),
                        edit_hlc: m.edit_hlc.clone(),
                        vv: m.vv.clone(),
                        resolution_for: m.resolution_for.clone(),
                    },
                )
            })
            .collect(),
        applied_sync_resume_generation: log.applied_sync_resume_generation,
        applied_chat_resume_generations: log.applied_chat_resume_generations.clone(),
        applied_category_resume_generations: log.applied_category_resume_generations.clone(),
    };
    crate::mesh_item_log::write_item_log(dir, &converted).unwrap();
}

#[test]
fn sync_sealed_amr_deferred_until_unlock() {
    let now = crate::now_ms();
    let mut a = Device::new("a");
    let sealer = Arc::new(LockSealer {
        locked: AtomicBool::new(false),
    });
    a.attach_sealer(sealer.clone());
    a.remember("fact-plain", "plain note\n", "2026-12-20T00:00:00Z");
    a.remember_personal("fact-secret", "private harbor\n");
    sealer.locked.store(true, Ordering::SeqCst);
    let page = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now,
        PAGE_BYTES,
    )
    .unwrap();
    let ids: Vec<&str> = page.delta.nodes.iter().map(|n| n.id.as_str()).collect();
    assert!(ids.contains(&"fact-plain"), "{ids:?}");
    assert!(!ids.contains(&"fact-secret"), "{ids:?}");
    let mut b = Device::new("b");
    b.attach_sealer(sealer.clone());
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.node_ids().contains(&"fact-plain".into()));
    assert!(!b.body_of("fact-secret").contains("private harbor"));
    assert!(a.store.has_sealed_deferred());
    sealer.locked.store(false, Ordering::SeqCst);
    cur.sync(&b, &a, now + 1);
    assert!(
        b.body_of("fact-secret").contains("private harbor"),
        "sealed node exports after unlock"
    );
    assert!(!a.store.has_sealed_deferred());
    assert_eq!(
        crate::sync_clock::SEALED_LOCKED_STATUS,
        "Private memory locked — some memory will sync after unlock"
    );
}

#[test]
fn sync_no_echo_to_origin_peer_but_relays_to_third_peer() {
    let now = crate::now_ms();
    let (a, b, c) = (Device::new("a"), Device::new("b"), Device::new("c"));
    let mut cur = Cursors::default();
    a.write_skill("alpha", "Say alpha.");
    a.remember("fact-from-a", "from a\n", "2026-12-20T00:00:00Z");
    cur.sync(&b, &a, now);
    assert!(b.skill_text("alpha").unwrap().contains("Say alpha."));
    let mut back = Direct::to(&a, now);
    back.from_id = b.id.clone();
    back.caps = crate::app_json::local_sync_caps(&b.dir);
    let run = cur.sync_over(&b, &a, &mut back, PAGE_BYTES).unwrap();
    let echoed = back.pushed.iter().any(|d| {
        d.skills.iter().any(|s| s.name == "alpha") || d.nodes.iter().any(|n| n.id == "fact-from-a")
    });
    assert!(
        !echoed,
        "B must not echo A's items back to A: {:?}",
        back.pushed
    );
    let _ = run;
    cur.sync(&c, &b, now);
    assert!(c.skill_text("alpha").unwrap().contains("Say alpha."));
    assert_eq!(c.node_ids(), vec!["fact-from-a"]);
}

#[test]
fn sync_blob_failure_does_not_block_outbound_push() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Say alpha.");
    b.write_chat(
        "shell-blob",
        "Blob chat",
        now,
        "/home/user/b",
        false,
        0,
        &[("see file", "ok", now + 1)],
    );
    let bytes = b"blob-bytes-unique";
    b.write_attach("shell-blob", "note.bin", bytes);
    let mut cur = Cursors::default();
    let mut link = Direct::to(&b, now);
    link.fail_after_blob_pulls = Some(0);
    let run = cur.sync_over(&a, &b, &mut link, PAGE_BYTES);
    assert!(
        b.skill_text("alpha").unwrap().contains("Say alpha."),
        "outbound skill push still runs after blob failure"
    );
    assert!(run.is_err() || run.as_ref().unwrap().pages_pushed >= 1);
    let pending = mesh_chat::pending_blob_hashes(&a.dir);
    assert!(
        !pending.is_empty() || a.read_attach("shell-blob", "note.bin").is_none(),
        "failed blob stays pending, never marked complete"
    );
}

#[test]
fn sync_device_local_prefs_and_model_ignored_both_directions() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_app_json(serde_json::json!({
        "theme": "dark",
        "textSize": 18,
        "dream_model": "local-a",
        "notifications": true
    }));
    b.write_app_json(serde_json::json!({
        "theme": "light",
        "textSize": 12,
        "dream_model": "local-b"
    }));
    a.write_chat(
        "shell-m",
        "Trip",
        now,
        "/home/user/a",
        false,
        0,
        &[("hi", "yo", now)],
    );
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert_eq!(b.app_json()["theme"], "dark");
    assert_eq!(b.app_json()["textSize"], 12);
    assert_eq!(b.app_json()["dream_model"], "local-b");
    let raw = fs::read_to_string(mesh_chat::session_path(&b.dir, "shell-m")).unwrap();
    let head: serde_json::Value = serde_json::from_str(raw.lines().next().unwrap()).unwrap();
    assert_ne!(head["model"], "grok-4.7");
    cur.sync(&a, &b, now);
    assert_eq!(a.app_json()["textSize"], 18);
    assert_eq!(a.app_json()["dream_model"], "local-a");
}

#[test]
fn sync_personal_locations_requires_opt_in() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_app_json(serde_json::json!({
        "personalLocations": [{"name": "Pier"}],
        "syncPersonalLocations": true
    }));
    b.write_app_json(serde_json::json!({ "theme": "dark" }));
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.app_json().get("personalLocations").is_none());
    b.write_app_json(serde_json::json!({
        "theme": "dark",
        "syncPersonalLocations": true
    }));
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert_eq!(b.app_json()["personalLocations"][0]["name"], "Pier");
}

#[test]
fn sync_personal_locations_late_opt_in_delivers_with_preserved_cursors() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_app_json(serde_json::json!({
        "theme": "dark",
        "personalLocations": [{"name": "Harbor"}],
        "syncPersonalLocations": true
    }));
    a.write_skill("alpha", "Say alpha.");
    b.write_app_json(serde_json::json!({ "theme": "light" }));
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(
        b.skill_text("alpha").unwrap().contains("Say alpha."),
        "skills still sync while locations are withheld"
    );
    assert!(
        b.app_json().get("personalLocations").is_none(),
        "locations withheld while B has not opted in"
    );
    let pushed_before = cur.0.get(&(a.id.clone(), b.id.clone())).cloned();
    let pulled_before = cur.0.get(&(b.id.clone(), a.id.clone())).cloned();
    assert!(pushed_before.is_some() || pulled_before.is_some());
    // Opt in on B without resetting cursors — previously withheld locations
    // must still arrive.
    b.write_app_json(serde_json::json!({
        "theme": "light",
        "syncPersonalLocations": true
    }));
    cur.sync(&b, &a, now + 1);
    assert_eq!(
        b.app_json()["personalLocations"][0]["name"],
        "Harbor",
        "late opt-in must deliver locations without a cursor reset"
    );
}

#[test]
fn sync_sanitize_windows_unc_linux_macos_paths_preserves_urls_and_local_copy() {
    let cfg = std::env::temp_dir().join(format!("sanitize-{}", std::process::id()));
    fs::create_dir_all(&cfg).unwrap();
    let input = concat!(
        "see https://example.test/docs and ",
        r"C:\Users\user\secret.txt ",
        r"\\fileserver\share\a.txt ",
        "/home/user/notes.md ",
        "/Users/user/notes.md ",
        "/Volumes/Disk/notes.md ",
        "file:///home/user/x ",
        "sessions/shell-1/attach/local.txt ",
        "tok mesh_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    let out = mesh_chat::sanitize_sync_text(input, &cfg);
    assert!(out.contains("https://example.test/docs"), "{out}");
    assert!(out.contains("sessions/shell-1/attach/local.txt"), "{out}");
    assert!(!out.contains(r"C:\Users\user"), "{out}");
    assert!(!out.contains(r"\\fileserver"), "{out}");
    assert!(!out.contains("/home/user/notes.md"), "{out}");
    assert!(!out.contains("/Users/user/notes.md"), "{out}");
    assert!(!out.contains("/Volumes/Disk"), "{out}");
    assert!(!out.contains("file:///home/user"), "{out}");
    assert!(!out.contains("mesh_aaaaaaaa"), "{out}");
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn sync_offline_pref_edit_keeps_original_edit_time() {
    let a = Device::new("a");
    crate::app_json::edit(&a.dir, |map| {
        map.insert("theme".into(), serde_json::json!("dark"));
    })
    .unwrap();
    let first = crate::app_json::export_safe_app_prefs(&a.dir, 1_000).unwrap();
    let theme = first.iter().find(|e| e.key == "theme").unwrap();
    let stamped = theme.updated_ms;
    std::thread::sleep(std::time::Duration::from_millis(15));
    let later = crate::app_json::export_safe_app_prefs(&a.dir, crate::now_ms()).unwrap();
    let theme2 = later.iter().find(|e| e.key == "theme").unwrap();
    assert_eq!(theme2.updated_ms, stamped);
}

#[test]
fn sync_pref_delete_propagates_tombstone() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    crate::app_json::edit(&a.dir, |map| {
        map.insert("theme".into(), serde_json::json!("dark"));
    })
    .unwrap();
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert_eq!(b.app_json()["theme"], "dark");
    crate::app_json::edit(&a.dir, |map| {
        map.remove("theme");
    })
    .unwrap();
    cur.sync(&b, &a, now + 5);
    assert!(b.app_json().get("theme").is_none());
}

#[test]
fn sync_skill_enabled_has_independent_hlc() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Say alpha.");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.skill_text("alpha").is_some());
    fs::write(a.dir.join("skills").join(".off"), "alpha\n").unwrap();
    cur.sync(&b, &a, now + 2);
    let off = fs::read_to_string(b.dir.join("skills").join(".off")).unwrap_or_default();
    assert!(off.contains("alpha"), "{off}");
    assert!(b.skill_text("alpha").unwrap().contains("Say alpha."));
}

#[test]
fn sync_skill_helper_files_add_update_delete() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Say alpha.");
    let helper = a.dir.join("skills/alpha/note.txt");
    fs::write(&helper, b"one").unwrap();
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert_eq!(
        fs::read_to_string(b.dir.join("skills/alpha/note.txt")).unwrap(),
        "one"
    );
    fs::write(&helper, b"two").unwrap();
    cur.sync(&b, &a, now + 2);
    assert_eq!(
        fs::read_to_string(b.dir.join("skills/alpha/note.txt")).unwrap(),
        "two"
    );
    fs::remove_file(&helper).unwrap();
    cur.sync(&b, &a, now + 3);
    assert!(!b.dir.join("skills/alpha/note.txt").exists());
}

#[test]
fn sync_skill_bundle_rejects_bad_paths() {
    let dir = Device::new("a");
    dir.write_skill("alpha", "Say alpha.");
    let rec = crate::hub_sync::SkillSyncRecord {
        name: "alpha".into(),
        skill_md: dir.skill_text("alpha").unwrap(),
        updated_ms: 1,
        enabled: true,
        helpers: Some(vec![crate::hub_sync::SkillHelperFile {
            rel_path: "../escape.txt".into(),
            size: 1,
            sha256: String::new(),
            data_b64: "YQ==".into(),
        }]),
        ..Default::default()
    };
    let report = crate::skill::merge_sync_skills(&dir.dir.join("skills"), &[rec]).unwrap();
    assert!(report.skipped_invalid >= 1);
    assert!(!dir.dir.join("escape.txt").exists());
    let rec2 = crate::hub_sync::SkillSyncRecord {
        name: "alpha".into(),
        skill_md: dir.skill_text("alpha").unwrap(),
        updated_ms: 2,
        enabled: true,
        helpers: Some(vec![crate::hub_sync::SkillHelperFile {
            rel_path: "/var/abs.txt".into(),
            size: 1,
            sha256: String::new(),
            data_b64: "YQ==".into(),
        }]),
        ..Default::default()
    };
    let report = crate::skill::merge_sync_skills(&dir.dir.join("skills"), &[rec2]).unwrap();
    assert!(report.skipped_invalid >= 1);
}

#[test]
fn sync_skill_archive_preserves_original_tombstone() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("beta", "Say beta.");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    fs::remove_dir_all(a.dir.join("skills/beta")).unwrap();
    let later = now + 50;
    let mut link = Direct::to(&a, later);
    cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
    let tomb_ms = link.pulled[0]
        .skills
        .iter()
        .find(|s| s.name == "beta")
        .map(|s| s.updated_ms)
        .unwrap();
    let gone = item_gone_at(&b.dir, "skill:beta").unwrap();
    assert_eq!(gone, tomb_ms);
    assert!(tomb_ms <= later);
}

#[test]
fn sync_causal_delete_beats_skewed_clock() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_chat(
        "shell-c",
        "Causal",
        now,
        "/home/user/a",
        false,
        0,
        &[("old", "body", now)],
    );
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    let skew = now + 86_400_000;
    b.append_chat_turn("shell-c", "future edit", "ok", skew);
    fs::remove_file(mesh_chat::session_path(&a.dir, "shell-c")).unwrap();
    let tomb = crate::hub_sync::AmrDelta {
        version: 1,
        source_device_id: "a".into(),
        since_cursor: 0,
        next_cursor: 1,
        chats: vec![crate::hub_sync::ChatSyncRecord {
            id: "shell-c".into(),
            header: None,
            messages: vec![],
            updated_ms: now + 10,
            deleted: true,
            deleted_at_ms: now + 10,
        }],
        ..Default::default()
    };
    apply_page(&b.store, &b.dir, &tomb, now + 10).unwrap();
    assert!(!mesh_chat::session_path(&b.dir, "shell-c").exists());
}

#[test]
fn sync_concurrent_delete_edit_keeps_recoverable_copy() {
    let now = crate::now_ms();
    let b = Device::new("b");
    b.write_chat(
        "shell-d",
        "Keep",
        now,
        "/home/user/b",
        false,
        0,
        &[("local", "edit", now + 20)],
    );
    let tomb = crate::hub_sync::AmrDelta {
        version: 1,
        source_device_id: "a".into(),
        chats: vec![crate::hub_sync::ChatSyncRecord {
            id: "shell-d".into(),
            deleted: true,
            deleted_at_ms: now + 5,
            updated_ms: now + 5,
            ..Default::default()
        }],
        ..Default::default()
    };
    apply_page(&b.store, &b.dir, &tomb, now + 30).unwrap();
    assert!(!mesh_chat::session_path(&b.dir, "shell-d").exists());
    let conflict = fs::read_dir(b.dir.join("sessions"))
        .unwrap()
        .flatten()
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .contains("shell-d-conflict-")
        });
    assert!(conflict, "concurrent edit kept as a recoverable copy");
}

#[test]
fn sync_tombstone_gc_waits_for_all_peers() {
    let dir = Device::new("gc");
    crate::sync_gc::note_peer(&dir.dir, "peer-a");
    crate::sync_gc::note_peer(&dir.dir, "peer-b");
    let mut items = std::collections::BTreeMap::new();
    items.insert("skill:gone".into(), (4u64, Some(1_000u64)));
    crate::sync_gc::record_ack(&dir.dir, "peer-a", 4, 0, 2_000);
    let removed = crate::sync_gc::collect_tombstones(
        &dir.dir,
        &mut items,
        1_000 + crate::sync_gc::GC_AFTER_ACK_MS + 1,
    );
    assert!(removed.is_empty(), "peer-b has not acked");
    crate::sync_gc::record_ack(&dir.dir, "peer-b", 4, 0, 2_000);
    let removed = crate::sync_gc::collect_tombstones(
        &dir.dir,
        &mut items,
        1_000 + crate::sync_gc::GC_AFTER_ACK_MS + 1,
    );
    assert_eq!(removed, vec!["skill:gone".to_string()]);
}

#[test]
fn sync_expired_cursor_returns_snapshot_without_resurrection() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Say alpha.");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    fs::remove_dir_all(a.dir.join("skills/alpha")).unwrap();
    let _ = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 1,
        PAGE_BYTES,
    )
    .unwrap();
    crate::sync_gc::note_peer(&a.dir, "b");
    let log = load_item_log(&a.dir);
    let meta = log.items.get("skill:alpha").unwrap();
    let rev = meta.rev;
    crate::sync_gc::record_ack(&a.dir, "b", rev, 0, now);
    let mut items = std::collections::BTreeMap::new();
    items.insert("skill:alpha".into(), (rev, meta.gone_at_ms));
    let later = now + crate::sync_gc::GC_FALLBACK_MS + 5;
    let removed = crate::sync_gc::collect_tombstones(&a.dir, &mut items, later);
    assert!(!removed.is_empty());
    let page = export_page(
        &a.store,
        &a.dir,
        SyncCursor { amr: 0, items: 1 },
        &a.id,
        later,
        PAGE_BYTES,
    )
    .unwrap();
    assert!(page.delta.cursor_expired);
    apply_page(&b.store, &b.dir, &page.delta, later).unwrap();
    assert!(
        b.skill_text("alpha").is_none(),
        "snapshot must not resurrect"
    );
}

#[test]
fn sync_receiver_handles_cursor_expired_without_resurrecting_gc_tombstones() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Say alpha.");
    a.write_skill("keep", "Keep me.");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.skill_text("alpha").is_some());
    assert!(b.skill_text("keep").is_some());

    // A deletes alpha; refresh stamps a tombstone, then GC removes it from the
    // item log so a full snapshot no longer carries an archive record.
    fs::remove_dir_all(a.dir.join("skills/alpha")).unwrap();
    let _ = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 1,
        PAGE_BYTES,
    )
    .unwrap();
    crate::sync_gc::note_peer(&a.dir, &b.id);
    let mut log = load_item_log(&a.dir);
    let rev = log.items.get("skill:alpha").map(|m| m.rev).unwrap();
    let gone_at = log.items.get("skill:alpha").and_then(|m| m.gone_at_ms);
    crate::sync_gc::record_ack(&a.dir, &b.id, rev, 0, now);
    let mut gc_map = std::collections::BTreeMap::new();
    gc_map.insert("skill:alpha".into(), (rev, gone_at));
    let later = now + crate::sync_gc::GC_FALLBACK_MS + 5;
    let removed = crate::sync_gc::collect_tombstones(&a.dir, &mut gc_map, later);
    assert!(removed.contains(&"skill:alpha".to_string()));
    log.items.remove("skill:alpha");
    save_item_log(&a.dir, &log);

    let page = export_page_for(
        &a.store,
        &a.dir,
        SyncCursor { amr: 0, items: 1 },
        &a.id,
        later,
        PAGE_BYTES,
        Some(b.id.as_str()),
        &crate::hub_sync::SyncCaps {
            chat_state: true,
            personal_locations: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(page.delta.cursor_expired);
    assert!(
        !page.delta.skills.iter().any(|s| s.name == "alpha"),
        "GC'd tombstone must be absent from the snapshot"
    );
    // Single complete page: apply_page reconciles after merge.
    apply_page(&b.store, &b.dir, &page.delta, later).unwrap();
    assert!(
        b.skill_text("alpha").is_none(),
        "receiver must drop GC'd remote skill on cursor_expired"
    );
    assert!(
        b.skill_text("keep").is_some_and(|t| t.contains("Keep me.")),
        "live snapshot skills stay"
    );
}

#[test]
fn sync_expired_cursor_multipage_preserves_live_items_across_pages() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let filler = "y".repeat(400);
    for i in 0..12 {
        a.write_skill(&format!("pack-{i:02}"), &format!("{filler} skill-{i}\n"));
    }
    a.write_skill("doomed", "gone soon\n");
    let mut cur = Cursors::default();
    cur.sync_over(&b, &a, &mut Direct::to(&a, now), 900)
        .unwrap();
    assert!(b.skill_text("pack-00").is_some());
    assert!(b.skill_text("doomed").is_some());

    fs::remove_dir_all(a.dir.join("skills/doomed")).unwrap();
    let _ = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 1,
        PAGE_BYTES,
    )
    .unwrap();
    crate::sync_gc::note_peer(&a.dir, &b.id);
    let mut log = load_item_log(&a.dir);
    let rev = log.items.get("skill:doomed").map(|m| m.rev).unwrap();
    let gone_at = log.items.get("skill:doomed").and_then(|m| m.gone_at_ms);
    crate::sync_gc::record_ack(&a.dir, &b.id, rev, 0, now);
    let mut gc_map = std::collections::BTreeMap::new();
    gc_map.insert("skill:doomed".into(), (rev, gone_at));
    let later = now + crate::sync_gc::GC_FALLBACK_MS + 5;
    assert!(!crate::sync_gc::collect_tombstones(&a.dir, &mut gc_map, later).is_empty());
    log.items.remove("skill:doomed");
    save_item_log(&a.dir, &log);

    // Force an expired pull with a tiny budget so the snapshot spans pages.
    let key = (b.id.clone(), a.id.clone());
    let mut stale = cur.0.get(&key).cloned().unwrap_or_default();
    stale.pulled.items = 1;
    cur.0.insert(key.clone(), stale);
    let mut link = Direct::to(&a, later);
    link.from_id = b.id.clone();
    let run = cur.sync_over(&b, &a, &mut link, 900).unwrap();
    assert!(
        run.pages_pulled >= 2,
        "expired snapshot must paginate, got {}",
        run.pages_pulled
    );
    assert!(
        link.pulled.iter().all(|d| d.cursor_expired),
        "every expired snapshot page must set cursor_expired"
    );
    // Cursors advanced past page 1 (no page-1 loop).
    let after = cur.0.get(&key).unwrap();
    assert!(
        after.pulled.items > 1,
        "pagination must advance items cursor, got {}",
        after.pulled.items
    );
    for i in 0..12 {
        assert!(
            b.skill_text(&format!("pack-{i:02}")).is_some(),
            "live skill pack-{i:02} must survive multipage expired snapshot"
        );
    }
    assert!(
        b.skill_text("doomed").is_none(),
        "GC'd skill still drops after the full snapshot"
    );
}

#[test]
fn sync_expired_cursor_keeps_sync_disabled_chat_on_receiver() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_chat(
        "shell-shared",
        "Shared",
        now,
        "/home/user/a",
        false,
        0,
        &[("hello", "hi", now + 1)],
    );
    a.write_skill("marker", "mark\n");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(mesh_chat::session_path(&b.dir, "shell-shared").is_file());

    // Sender stops syncing the chat (policy exclusion) and GC's an unrelated
    // skill so the next pull is an expired snapshot that omits the chat.
    a.set_main_and_opt_out("shell-main-a", &["shell-shared"]);
    fs::remove_dir_all(a.dir.join("skills/marker")).unwrap();
    let _ = export_page(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 2,
        PAGE_BYTES,
    )
    .unwrap();
    crate::sync_gc::note_peer(&a.dir, &b.id);
    let mut log = load_item_log(&a.dir);
    let rev = log.items.get("skill:marker").map(|m| m.rev).unwrap();
    let gone_at = log.items.get("skill:marker").and_then(|m| m.gone_at_ms);
    crate::sync_gc::record_ack(&a.dir, &b.id, rev, 0, now);
    let mut gc_map = std::collections::BTreeMap::new();
    gc_map.insert("skill:marker".into(), (rev, gone_at));
    let later = now + crate::sync_gc::GC_FALLBACK_MS + 5;
    assert!(!crate::sync_gc::collect_tombstones(&a.dir, &mut gc_map, later).is_empty());
    log.items.remove("skill:marker");
    save_item_log(&a.dir, &log);

    let key = (b.id.clone(), a.id.clone());
    let mut stale = cur.0.get(&key).cloned().unwrap_or_default();
    stale.pulled.items = 1;
    cur.0.insert(key, stale);
    cur.sync(&b, &a, later);

    assert!(
        mesh_chat::session_path(&b.dir, "shell-shared").is_file(),
        "syncDisabled omission must not delete the receiver's local chat"
    );
    assert!(
        b.skill_text("marker").is_none(),
        "unrelated GC'd skill still drops"
    );
}

/// Force-GC one skill tombstone on `owner` after peer ack; returns `now` advanced
/// past the GC fallback window.
fn force_gc_skill(owner: &Device, peer_id: &str, skill: &str, now: u64) -> u64 {
    fs::remove_dir_all(owner.dir.join(format!("skills/{skill}"))).unwrap();
    let _ = export_page(
        &owner.store,
        &owner.dir,
        SyncCursor::default(),
        &owner.id,
        now + 1,
        PAGE_BYTES,
    )
    .unwrap();
    crate::sync_gc::note_peer(&owner.dir, peer_id);
    let mut log = load_item_log(&owner.dir);
    let key = format!("skill:{skill}");
    let rev = log.items.get(&key).map(|m| m.rev).unwrap();
    let gone_at = log.items.get(&key).and_then(|m| m.gone_at_ms);
    crate::sync_gc::record_ack(&owner.dir, peer_id, rev, 0, now);
    let mut gc_map = std::collections::BTreeMap::new();
    gc_map.insert(key.clone(), (rev, gone_at));
    let later = now + crate::sync_gc::GC_FALLBACK_MS + 5;
    assert!(!crate::sync_gc::collect_tombstones(&owner.dir, &mut gc_map, later).is_empty());
    log.items.remove(&key);
    save_item_log(&owner.dir, &log);
    later
}

#[test]
fn sync_expired_cursor_keeps_flag_past_gc_watermark() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let filler = "z".repeat(400);
    for i in 0..12 {
        a.write_skill(&format!("live-{i:02}"), &format!("{filler} body-{i}\n"));
    }
    a.write_skill("early-gone", "tombstone seed\n");
    let mut cur = Cursors::default();
    cur.sync_over(&b, &a, &mut Direct::to(&a, now), 900)
        .unwrap();
    let later = force_gc_skill(&a, &b.id, "early-gone", now);
    let watermark = crate::sync_gc::gc_watermark(&a.dir);
    assert!(watermark > 0, "GC must raise the items watermark");

    let key = (b.id.clone(), a.id.clone());
    let mut stale = cur.0.get(&key).cloned().unwrap_or_default();
    stale.pulled.items = 1;
    cur.0.insert(key.clone(), stale);
    let mut link = Direct::to(&a, later);
    link.from_id = b.id.clone();
    let run = cur.sync_over(&b, &a, &mut link, 900).unwrap();
    assert!(
        run.pages_pulled >= 2,
        "expected a multi-page expired snapshot, got {}",
        run.pages_pulled
    );
    assert!(
        link.pulled.iter().all(|d| d.cursor_expired),
        "every snapshot page must keep cursor_expired after crossing the watermark ({watermark})"
    );
    let last_next = cur.0.get(&key).unwrap().pulled.items;
    assert!(
        last_next >= watermark,
        "final items cursor {last_next} should sit at/above watermark {watermark}"
    );
    for i in 0..12 {
        assert!(
            b.skill_text(&format!("live-{i:02}")).is_some(),
            "live-{i:02} must survive pages past the GC watermark"
        );
        assert!(
            a.skill_text(&format!("live-{i:02}")).is_some(),
            "sender must not archive its own live-{i:02}"
        );
    }
    assert!(b.skill_text("early-gone").is_none());
}

#[test]
fn sync_expired_cursor_interrupted_resume_archives_no_live_skills() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let filler = "w".repeat(400);
    for i in 0..12 {
        a.write_skill(&format!("keep-{i:02}"), &format!("{filler} keep-{i}\n"));
    }
    a.write_skill("doomed", "remove me\n");
    let mut cur = Cursors::default();
    cur.sync_over(&b, &a, &mut Direct::to(&a, now), 900)
        .unwrap();
    let later = force_gc_skill(&a, &b.id, "doomed", now);

    let key = (b.id.clone(), a.id.clone());
    let mut stale = cur.0.get(&key).cloned().unwrap_or_default();
    stale.pulled.items = 1;
    cur.0.insert(key.clone(), stale);

    // Drop the link after the first expired page (cursor advanced, seen-set on disk).
    let mut link = Direct::to(&a, later);
    link.from_id = b.id.clone();
    link.fail_after_pulls = Some(1);
    assert!(
        cur.sync_over(&b, &a, &mut link, 900).is_err(),
        "forced disconnect after page 1"
    );
    assert!(
        b.dir.join("mesh-sync-expired-import.json").is_file(),
        "in-progress snapshot seen-set must be durable"
    );
    for i in 0..12 {
        assert!(
            b.skill_text(&format!("keep-{i:02}")).is_some(),
            "interrupt must not archive keep-{i:02} on the receiver"
        );
        assert!(
            a.skill_text(&format!("keep-{i:02}")).is_some(),
            "interrupt must not archive keep-{i:02} on the sender"
        );
    }

    // Resume: remaining pages merge into the durable set; reconcile only at !more.
    let mut link2 = Direct::to(&a, later);
    link2.from_id = b.id.clone();
    let run = cur.sync_over(&b, &a, &mut link2, 900).unwrap();
    assert!(run.pages_pulled >= 1);
    assert!(
        !b.dir.join("mesh-sync-expired-import.json").exists(),
        "import progress clears after a complete snapshot"
    );
    for i in 0..12 {
        assert!(
            b.skill_text(&format!("keep-{i:02}")).is_some(),
            "keep-{i:02} must survive interrupted+resumed expired snapshot"
        );
    }
    assert!(b.skill_text("doomed").is_none());
}

#[test]
fn finish_expired_snapshot_page_hub_style_waits_for_more_false() {
    let now = crate::now_ms();
    let hub = Device::new("hub");
    let peer = "client-a";
    hub.write_skill("from-peer", "held\n");
    hub.write_skill("missing-remote", "gone\n");
    let _ = export_page(
        &hub.store,
        &hub.dir,
        SyncCursor::default(),
        &hub.id,
        now,
        PAGE_BYTES,
    )
    .unwrap();
    // Pretend both skills came from the peer so reconcile can consider them.
    {
        let mut log = load_item_log(&hub.dir);
        for name in ["from-peer", "missing-remote"] {
            if let Some(m) = log.items.get_mut(&format!("skill:{name}")) {
                m.origin_node = Some(peer.into());
                m.held_by.insert(peer.into());
            }
        }
        save_item_log(&hub.dir, &log);
    }

    let page1 = AmrDelta {
        cursor_expired: true,
        snapshot_start: true,
        snapshot_covers_skills: true,
        skills: vec![SkillSyncRecord {
            name: "from-peer".into(),
            skill_md: "held\n".into(),
            updated_ms: now,
            enabled: true,
            ..SkillSyncRecord::default()
        }],
        ..AmrDelta::default()
    };
    let mut report = ApplyReport::default();
    finish_expired_snapshot_page(&hub.dir, peer, &page1, true, now, &mut report).unwrap();
    assert!(
        hub.skill_text("missing-remote").is_some(),
        "more=true must not reconcile yet"
    );
    assert!(hub.dir.join("mesh-sync-expired-import.json").is_file());

    let page2 = AmrDelta {
        cursor_expired: true,
        snapshot_covers_skills: true,
        skills: vec![SkillSyncRecord {
            name: "from-peer".into(),
            skill_md: "held\n".into(),
            updated_ms: now,
            enabled: true,
            ..SkillSyncRecord::default()
        }],
        ..AmrDelta::default()
    };
    finish_expired_snapshot_page(&hub.dir, peer, &page2, false, now, &mut report).unwrap();
    assert!(
        hub.skill_text("missing-remote").is_none(),
        "more=false completes hub-side expired reconcile"
    );
    assert!(hub.skill_text("from-peer").is_some());
    assert!(!hub.dir.join("mesh-sync-expired-import.json").exists());
}

#[test]
fn sync_chat_trash_archive_restore_and_final_purge() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_chat(
        "shell-t",
        "Tabs",
        now,
        "/home/user/a",
        false,
        0,
        &[("hello", "there", now)],
    );
    a.write_tabs_store(
        &serde_json::json!({
            "tabs": { "shell-t": { "archivedAt": now + 1 } }
        })
        .to_string(),
    );
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now + 1);
    let tabs: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(b.dir.join("shell-chat-tabs.json")).unwrap())
            .unwrap();
    assert_eq!(tabs["tabs"]["shell-t"]["archivedAt"], now + 1);
    a.write_tabs_store(&serde_json::json!({ "tabs": { "shell-t": {} } }).to_string());
    cur.sync(&b, &a, now + 2);
    a.write_tabs_store(
        &serde_json::json!({
            "tabs": { "shell-t": { "deletedAt": now + 3 } }
        })
        .to_string(),
    );
    cur.sync(&b, &a, now + 3);
    let tabs: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(b.dir.join("shell-chat-tabs.json")).unwrap())
            .unwrap();
    assert_eq!(tabs["tabs"]["shell-t"]["deletedAt"], now + 3);
    fs::remove_file(mesh_chat::session_path(&a.dir, "shell-t")).unwrap();
    cur.sync(&b, &a, now + 4);
    assert!(!mesh_chat::session_path(&b.dir, "shell-t").exists());
}

#[test]
fn sync_memory_writes_off_still_syncs_other_items_and_catches_up_later() {
    let now = crate::now_ms();
    let a = Device::new("a");
    let mut b = Device::new("b");
    a.remember("fact-from-a", "later\n", "2026-12-20T00:00:00Z");
    a.write_skill("alpha", "Say alpha.");
    b.store.set_memory_writes(false);
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.skill_text("alpha").unwrap().contains("Say alpha."));
    assert!(!b.node_ids().contains(&"fact-from-a".into()));
    b.store.set_memory_writes(true);
    cur.sync(&b, &a, now + 1);
    assert!(b.node_ids().contains(&"fact-from-a".into()));
    assert_eq!(
        crate::sync_clock::MEMORY_WRITES_OFF_STATUS,
        "Memory sync is paused on this device; other data is still syncing."
    );
}

#[test]
fn sync_amr_edge_delete_and_concurrent_readd() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.remember("fact-one", "one\n", "2026-12-20T00:00:00Z");
    a.remember("fact-two", "two\n", "2026-12-20T00:00:00Z");
    MemoryEngine::link(&a.store, "fact-one", "fact-two", EdgeRel::References).unwrap();
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert_eq!(b.store.edges().unwrap().len(), 1);
    crate::amr::edge_orset::remove_observed(
        &a.dir.join("amr"),
        "fact-one",
        "references",
        "fact-two",
    )
    .unwrap();
    cur.sync(&b, &a, now + 1);
    assert!(b.store.edges().unwrap().is_empty());
    MemoryEngine::link(&b.store, "fact-one", "fact-two", EdgeRel::References).unwrap();
    cur.sync(&a, &b, now + 2);
    assert_eq!(a.store.edges().unwrap().len(), 1);
    assert_eq!(b.store.edges().unwrap().len(), 1);
}

#[test]
fn sync_pause_peer_blocks_inbound_and_outbound() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "From A");
    b.write_skill("beta", "From B");

    // Pause B on A: A must neither export to B nor apply from B.
    crate::sync_settings::set_peer_paused(&a.dir, &b.id, true).unwrap();
    let out = export_page_for(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now,
        PAGE_BYTES,
        Some(&b.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    assert!(out.delta.is_empty(), "paused peer must receive empty page");

    let from_b = export_page_for(
        &b.store,
        &b.dir,
        SyncCursor::default(),
        &b.id,
        now,
        PAGE_BYTES,
        None,
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    assert!(!from_b.delta.skills.is_empty());
    let rep = apply_page_from(&a.store, &a.dir, &from_b.delta, now, &b.id).unwrap();
    assert!(rep.paused);
    assert!(a.skill_text("beta").is_none());

    // Resume B on A: both directions immediately flow without unpairing.
    crate::sync_settings::set_peer_paused(&a.dir, &b.id, false).unwrap();
    let mut cur = Cursors::default();
    cur.sync(&a, &b, now + 1);
    assert!(a.skill_text("beta").is_some());
    assert!(b.skill_text("alpha").is_some());
}

#[test]
fn sync_category_toggle_enforced_both_directions() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Alpha text");
    a.write_chat(
        "shell-cat",
        "Category Chat",
        now,
        "/home/user/a",
        false,
        0,
        &[("hi", "there", now)],
    );
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.skill_text("alpha").is_some());

    // Disable Skills on A: no tombstones emitted, existing copy on B remains.
    crate::sync_settings::set_category_enabled(
        &a.dir,
        crate::sync_settings::SyncCategory::Skills,
        false,
    )
    .unwrap();
    a.write_skill("gamma", "Gamma blocked");
    let page = export_page_for(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 10,
        PAGE_BYTES,
        Some(&b.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    assert!(page.delta.skills.is_empty());

    // Inbound direction: B sends a new skill, A skips applying it.
    b.write_skill("from-b", "Inbound blocked");
    let b_page = export_page_for(
        &b.store,
        &b.dir,
        SyncCursor::default(),
        &b.id,
        now + 20,
        PAGE_BYTES,
        Some(&a.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    let rep = apply_page_from(&a.store, &a.dir, &b_page.delta, now + 20, &b.id).unwrap();
    assert!(rep.skipped_by_category >= 1);
    assert!(a.skill_text("from-b").is_none());
    assert!(b.skill_text("alpha").is_some(), "peer copy must remain");

    // Re-enabling catches up cleanly.
    crate::sync_settings::set_category_enabled(
        &a.dir,
        crate::sync_settings::SyncCategory::Skills,
        true,
    )
    .unwrap();
    let rep2 = apply_page_from(&a.store, &a.dir, &b_page.delta, now + 30, &b.id).unwrap();
    assert!(rep2.skills_applied >= 1);
    assert!(a.skill_text("from-b").is_some());
}

#[test]
fn sync_attachment_limit_enforced_on_export_and_import() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let big_len = 2 * 1024 * 1024usize;
    let big = vec![b'x'; big_len];
    let sha = mesh_chat::sha256_bytes(&big);

    // Lower A's max attachment size to 1 MB.
    crate::sync_settings::set_attachment_max_mb(&a.dir, 1).unwrap();
    assert_eq!(
        crate::sync_settings::effective_attachment_max_bytes(&a.dir),
        1024 * 1024
    );

    // Write a 2 MB attachment on A -> must NOT export.
    let a_attach = mesh_chat::attach_file_path(&a.dir, "shell-size", "big.bin");
    fs::create_dir_all(a_attach.parent().unwrap()).unwrap();
    fs::write(&a_attach, &big).unwrap();
    let exported = export_page_for(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now,
        PAGE_BYTES,
        Some(&b.id),
        &crate::app_json::local_sync_caps(&b.dir),
    )
    .unwrap();
    assert!(exported.delta.attachments.is_empty());

    // Import direction: incoming 2 MB attachment record on A (1 MB cap) is skipped.
    let incoming = AmrDelta {
        version: crate::hub_sync::AMR_DELTA_VERSION,
        source_device_id: b.id.clone(),
        attachments: vec![crate::hub_sync::AttachmentSyncRecord {
            session_id: "shell-size".into(),
            name: "big.bin".into(),
            sha256: sha,
            size: big_len as u64,
            updated_ms: now,
            deleted: false,
            deleted_at_ms: 0,
        }],
        ..AmrDelta::default()
    };
    let rep = apply_page_from(&a.store, &a.dir, &incoming, now, &b.id).unwrap();
    assert_eq!(rep.skipped_by_size, 1);
    assert!(mesh_chat::pending_blob_hashes(&a.dir).is_empty());

    // Raise limit to 4 MB -> export & import both allow it.
    crate::sync_settings::set_attachment_max_mb(&a.dir, 4).unwrap();
    let exported_ok = export_page_for(
        &a.store,
        &a.dir,
        SyncCursor::default(),
        &a.id,
        now + 10,
        PAGE_BYTES,
        Some(&b.id),
        &crate::app_json::local_sync_caps(&b.dir),
    )
    .unwrap();
    assert_eq!(exported_ok.delta.attachments.len(), 1);
}

#[test]
fn sync_vector_sequential_edits_no_conflict() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let _ = crate::sync_clock::local_vv_node_id(&a.dir, "dev-a");
    let _ = crate::sync_clock::local_vv_node_id(&b.dir, "dev-b");
    a.write_skill("notes", "version 1");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    assert!(b.skill_text("notes").unwrap().contains("version 1"));
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&a.dir).is_empty());
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&b.dir).is_empty());

    // Sequential edit on B after receiving A's version -> no conflict.
    b.write_skill("notes", "version 2");
    cur.sync(&a, &b, now + 1_000);
    assert!(a.skill_text("notes").unwrap().contains("version 2"));
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&a.dir).is_empty());
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&b.dir).is_empty());
}

#[test]
fn sync_vector_concurrent_edits_create_shared_conflict() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let _ = crate::sync_clock::local_vv_node_id(&a.dir, "dev-a");
    let _ = crate::sync_clock::local_vv_node_id(&b.dir, "dev-b");
    a.write_skill("shared", "base body");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);

    // Concurrent differing edits while disconnected.
    a.write_skill("shared", "edit from A");
    b.write_skill("shared", "edit from B");
    let ba = cur
        .0
        .get(&(b.id.clone(), a.id.clone()))
        .cloned()
        .unwrap_or_default();
    let page_a = export_page_for(
        &a.store,
        &a.dir,
        ba.pulled,
        &a.id,
        now + 100,
        PAGE_BYTES,
        Some(&b.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    let page_b = export_page_for(
        &b.store,
        &b.dir,
        ba.pushed,
        &b.id,
        now + 200,
        PAGE_BYTES,
        Some(&a.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    let rep_a = apply_page_from(&a.store, &a.dir, &page_b.delta, now + 300, &b.id).unwrap();
    let rep_b = apply_page_from(&b.store, &b.dir, &page_a.delta, now + 300, &a.id).unwrap();
    assert!(rep_a.conflicts_created >= 1 || rep_b.conflicts_created >= 1);

    let ca = crate::sync_conflicts::list_unresolved_conflicts(&a.dir);
    let cb = crate::sync_conflicts::list_unresolved_conflicts(&b.dir);
    assert_eq!(ca.len(), 1);
    assert_eq!(cb.len(), 1);
    assert_eq!(
        ca[0].conflict_id, cb[0].conflict_id,
        "both devices must compute the same stable conflict id"
    );

    // Identical concurrent contents must NOT create a conflict.
    let (c, d) = (Device::new("c"), Device::new("d"));
    let _ = crate::sync_clock::local_vv_node_id(&c.dir, "dev-c");
    let _ = crate::sync_clock::local_vv_node_id(&d.dir, "dev-d");
    c.write_skill("same", "identical");
    let mut cur2 = Cursors::default();
    cur2.sync(&d, &c, now);
    c.write_skill("same", "converged body");
    d.write_skill("same", "converged body");
    let pc = export_page_for(
        &c.store,
        &c.dir,
        SyncCursor::default(),
        &c.id,
        now + 50,
        PAGE_BYTES,
        Some(&d.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    let rep_d = apply_page_from(&d.store, &d.dir, &pc.delta, now + 60, &c.id).unwrap();
    assert_eq!(rep_d.conflicts_created, 0);
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&d.dir).is_empty());
}

#[test]
fn sync_conflict_keep_this_other_both() {
    let now = crate::now_ms();
    let dev = Device::new("r");
    let blob_sha = "c".repeat(64);
    let blob_dir = mesh_chat::blobs_dir(&dev.dir);
    fs::create_dir_all(&blob_dir).unwrap();
    fs::write(blob_dir.join(&blob_sha), b"keep-me").unwrap();
    fs::write(blob_dir.join("d".repeat(64)), b"drop-me").unwrap();

    // 1. KeepThis + blob GC ref preservation while unresolved.
    dev.write_skill("doc1", "mine");
    let c1 = crate::hub_sync::SyncConflictCopy {
        conflict_id: "cid-keep-this".into(),
        kind: "skill".into(),
        item_id: "doc1".into(),
        title: "doc1".into(),
        other_body: format!("---\nname: doc1\ndescription: x\n---\n\ntheirs {blob_sha}"),
        other_hash: crate::sync_conflicts::body_hash("theirs"),
        other_device: "peer-b".into(),
        other_updated_ms: now,
        other_hlc: None,
        other_vv: Some(crate::hub_sync::VersionVector::new()),
        blob_refs: vec![blob_sha.clone()],
        resolved: false,
        resolved_hlc: None,
        resolved_vv: None,
    };
    crate::sync_conflicts::record_conflict_copy(&dev.dir, c1).unwrap();
    let removed = mesh_chat::gc_unreferenced_blobs(&dev.dir);
    assert_eq!(removed, 1, "unreferenced blob removed");
    assert!(blob_dir.join(&blob_sha).is_file(), "conflict blob ref kept");

    crate::sync_conflicts::resolve_conflict(
        &dev.dir,
        &dev.store,
        "cid-keep-this",
        crate::sync_conflicts::ConflictChoice::KeepThis,
        "dev-r",
        now + 10,
    )
    .unwrap();
    assert!(dev.skill_text("doc1").unwrap().contains("mine"));
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&dev.dir).is_empty());
    assert!(!crate::sync_conflicts::list_version_history(&dev.dir, "skill", "doc1").is_empty());

    // 2. KeepOther.
    dev.write_skill("doc2", "old mine");
    let c2 = crate::hub_sync::SyncConflictCopy {
        conflict_id: "cid-keep-other".into(),
        kind: "skill".into(),
        item_id: "doc2".into(),
        title: "doc2".into(),
        other_body: "---\nname: doc2\ndescription: x\n---\n\nnew theirs\n".into(),
        other_hash: crate::sync_conflicts::body_hash("new theirs"),
        other_device: "peer-b".into(),
        other_updated_ms: now,
        other_hlc: None,
        other_vv: None,
        blob_refs: Vec::new(),
        resolved: false,
        resolved_hlc: None,
        resolved_vv: None,
    };
    crate::sync_conflicts::record_conflict_copy(&dev.dir, c2).unwrap();
    crate::sync_conflicts::resolve_conflict(
        &dev.dir,
        &dev.store,
        "cid-keep-other",
        crate::sync_conflicts::ConflictChoice::KeepOther,
        "dev-r",
        now + 20,
    )
    .unwrap();
    assert!(dev.skill_text("doc2").unwrap().contains("new theirs"));

    // 3. KeepBoth on a routine creates a disabled copy (`off: true`).
    let rdir = crate::routine::routines_dir(&dev.dir).join("daily");
    fs::create_dir_all(&rdir).unwrap();
    let routine_a = serde_json::json!({
        "version": 1,
        "name": "daily",
        "about": "version A",
        "triggers": ["chat"],
        "steps": []
    });
    let routine_b = serde_json::json!({
        "version": 1,
        "name": "daily",
        "about": "version B",
        "triggers": ["chat"],
        "steps": []
    });
    fs::write(
        rdir.join(crate::routine::FILE),
        serde_json::to_string_pretty(&routine_a).unwrap(),
    )
    .unwrap();
    let c3 = crate::hub_sync::SyncConflictCopy {
        conflict_id: "cid-routine-both".into(),
        kind: "routine".into(),
        item_id: "daily".into(),
        title: "daily".into(),
        other_body: serde_json::to_string_pretty(&routine_b).unwrap(),
        other_hash: crate::sync_conflicts::body_hash("b"),
        other_device: "peer-b".into(),
        other_updated_ms: now,
        other_hlc: None,
        other_vv: None,
        blob_refs: Vec::new(),
        resolved: false,
        resolved_hlc: None,
        resolved_vv: None,
    };
    crate::sync_conflicts::record_conflict_copy(&dev.dir, c3).unwrap();
    crate::sync_conflicts::resolve_conflict(
        &dev.dir,
        &dev.store,
        "cid-routine-both",
        crate::sync_conflicts::ConflictChoice::KeepBoth,
        "dev-r",
        now + 30,
    )
    .unwrap();
    let copy_path = crate::routine::routines_dir(&dev.dir)
        .join("daily-copy")
        .join(crate::routine::FILE);
    assert!(copy_path.is_file());
    let state_raw =
        fs::read_to_string(crate::routine::routines_dir(&dev.dir).join("state.json")).unwrap();
    let state_json: serde_json::Value = serde_json::from_str(&state_raw).unwrap();
    assert_eq!(state_json["routines"]["daily-copy"]["off"], true);
}

#[test]
fn sync_conflict_concurrent_resolutions_converge() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let _ = crate::sync_clock::local_vv_node_id(&a.dir, "dev-a");
    let _ = crate::sync_clock::local_vv_node_id(&b.dir, "dev-b");
    a.write_skill("merge-me", "base");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);

    a.write_skill("merge-me", "variant A");
    b.write_skill("merge-me", "variant B");
    let ba = cur
        .0
        .get(&(b.id.clone(), a.id.clone()))
        .cloned()
        .unwrap_or_default();
    let pa = export_page_for(
        &a.store,
        &a.dir,
        ba.pulled,
        &a.id,
        now + 10,
        PAGE_BYTES,
        Some(&b.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    let pb = export_page_for(
        &b.store,
        &b.dir,
        ba.pushed,
        &b.id,
        now + 20,
        PAGE_BYTES,
        Some(&a.id),
        &crate::hub_sync::SyncCaps::default(),
    )
    .unwrap();
    apply_page_from(&a.store, &a.dir, &pb.delta, now + 30, &b.id).unwrap();
    apply_page_from(&b.store, &b.dir, &pa.delta, now + 30, &a.id).unwrap();

    let cid = crate::sync_conflicts::list_unresolved_conflicts(&a.dir)[0]
        .conflict_id
        .clone();
    // Resolve concurrently on A (KeepThis) and B (KeepOther) while disconnected.
    crate::sync_conflicts::resolve_conflict(
        &a.dir,
        &a.store,
        &cid,
        crate::sync_conflicts::ConflictChoice::KeepThis,
        "dev-a",
        now + 100,
    )
    .unwrap();
    crate::sync_conflicts::resolve_conflict(
        &b.dir,
        &b.store,
        &cid,
        crate::sync_conflicts::ConflictChoice::KeepOther,
        "dev-b",
        now + 200,
    )
    .unwrap();

    // Sync both ways: both devices converge to the exact same resolved state with 0 open conflicts.
    let mut cur2 = Cursors::default();
    cur2.sync(&a, &b, now + 300);
    cur2.sync(&b, &a, now + 400);
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&a.dir).is_empty());
    assert!(crate::sync_conflicts::list_unresolved_conflicts(&b.dir).is_empty());
    assert_eq!(a.skill_text("merge-me"), b.skill_text("merge-me"));
}

const FIVE_SKILLS: [&str; 5] = ["one", "two", "three", "four", "five"];

fn live_skills(dev: &Device) -> Vec<&'static str> {
    FIVE_SKILLS
        .into_iter()
        .filter(|name| dev.skill_text(name).is_some())
        .collect()
}

fn set_sync(dev: &Device, cat: crate::sync_settings::SyncCategory, on: bool) {
    crate::sync_settings::set_category_enabled(&dev.dir, cat, on).unwrap();
    let mesh = match cat {
        SyncCat::Workboard => mesh_collections::SyncCategory::Workboard,
        SyncCat::Routines => mesh_collections::SyncCategory::Routines,
        _ => return,
    };
    mesh_collections::set_category(&dev.dir, mesh, on).unwrap();
}

#[test]
fn sync_resync_from_saved_cursor_after_gc_keeps_live_skills() {
    let now = crate::now_ms();
    for push_side in [false, true] {
        let (a, b) = (Device::new("a"), Device::new("b"));
        for name in FIVE_SKILLS {
            a.write_skill(name, "Keep this skill.");
        }
        a.write_skill("sixth", "Gone later.");
        let mut cur = Cursors::default();
        let (me, peer) = if push_side { (&a, &b) } else { (&b, &a) };
        cur.sync(me, peer, now);
        cur.sync(me, peer, now);
        assert!(b.skill_text("sixth").is_some());

        let later = force_gc_skill(&a, &b.id, "sixth", now);
        let saved = cur.0[&(me.id.clone(), peer.id.clone())].clone();
        let stale = if push_side {
            saved.pushed
        } else {
            saved.pulled
        };
        assert!(crate::sync_gc::cursor_expired(&a.dir, stale.items));
        assert!(load_item_log(&a.dir)
            .items
            .values()
            .any(|m| m.rev == stale.items));

        cur.sync(me, peer, later);
        cur.sync(me, peer, later + 1);
        assert_eq!(live_skills(&b), FIVE_SKILLS.to_vec());
        assert_eq!(live_skills(&a), FIVE_SKILLS.to_vec());
        assert_eq!(b.skill_text("sixth"), None);
        assert!(b.dir.join("skills/.archived/sixth/SKILL.md").is_file());
    }
}

#[test]
fn sync_expired_snapshot_without_skills_archives_nothing() {
    let now = crate::now_ms();
    for off_on_sender in [true, false] {
        let (a, b) = (Device::new("a"), Device::new("b"));
        for name in FIVE_SKILLS {
            a.write_skill(name, "Keep this skill.");
        }
        a.write_skill("sixth", "Gone later.");
        let mut cur = Cursors::default();
        cur.sync(&b, &a, now);
        let later = force_gc_skill(&a, &b.id, "sixth", now);
        set_sync(if off_on_sender { &a } else { &b }, SyncCat::Skills, false);
        cur.0
            .get_mut(&(b.id.clone(), a.id.clone()))
            .unwrap()
            .pulled
            .items = 0;

        let mut link = Direct::to(&a, later);
        let run = cur.sync_over(&b, &a, &mut link, PAGE_BYTES).unwrap();
        assert!(link.pulled[0].cursor_expired);
        assert_eq!(run.applied.skills_archived, 0);
        assert_eq!(live_skills(&b), FIVE_SKILLS.to_vec());
        assert!(b.skill_text("sixth").is_some());
    }
}

#[test]
fn sync_expired_snapshot_with_paged_memory_finishes() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let filler = "m".repeat(600);
    for i in 0..8 {
        a.remember(
            &format!("fact-{i}"),
            &format!("{filler} {i}\n"),
            "2026-12-20T00:00:00Z",
        );
    }
    for name in FIVE_SKILLS {
        a.write_skill(name, "Keep this skill.");
    }
    a.write_skill("sixth", "Gone later.");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    let later = force_gc_skill(&a, &b.id, "sixth", now);

    let run = cur
        .sync_over(&b, &a, &mut Direct::to(&a, later), MIN_PAGE_BYTES)
        .unwrap();
    assert!(
        !run.more_pending,
        "snapshot stalled after {} pages",
        run.pages_pulled
    );
    assert_eq!(live_skills(&b), FIVE_SKILLS.to_vec());
    assert_eq!(b.skill_text("sixth"), None);
}

#[test]
fn sync_failed_push_is_delivered_on_retry() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("old", "Old skill.");
    let mut cur = Cursors::default();
    cur.sync(&a, &b, now);
    cur.sync(&a, &b, now);
    assert!(b.skill_text("old").is_some());

    a.write_skill("fresh", "Fresh skill.");
    fs::remove_dir_all(a.dir.join("skills/old")).unwrap();
    let mut link = Direct::to(&b, now + 10);
    link.fail_push = true;
    assert_eq!(
        cur.sync_over(&a, &b, &mut link, PAGE_BYTES).unwrap_err(),
        MeshError::Failed("push dropped".into())
    );
    assert_eq!(b.skill_text("fresh"), None);

    cur.sync(&a, &b, now + 20);
    assert!(b.skill_text("fresh").unwrap().contains("Fresh skill."));
    assert_eq!(b.skill_text("old"), None);

    let mut quiet = Direct::to(&b, now + 30);
    let run = cur.sync_over(&a, &b, &mut quiet, PAGE_BYTES).unwrap();
    assert_eq!(run.pages_pushed, 0);
    assert!(quiet.pulled[0].skills.is_empty());
}

fn hub_page(hub: &Device, peer: &str, since: SyncCursor, now: u64, bytes: usize) -> SyncPage {
    let page = export_page_for(
        &hub.store,
        &hub.dir,
        since,
        &hub.id,
        now,
        bytes,
        Some(peer),
        &SyncCaps::default(),
    )
    .unwrap();
    note_served_page(&hub.dir, peer, since, &page);
    page
}

fn page_skills(page: &SyncPage) -> Vec<&str> {
    page.delta.skills.iter().map(|s| s.name.as_str()).collect()
}

#[test]
fn sync_discarded_hub_page_is_served_again() {
    let now = crate::now_ms();
    let hub = Device::new("hub");
    hub.write_skill("base", "Base skill.");
    let first = hub_page(&hub, "peer", SyncCursor::default(), now, PAGE_BYTES);
    hub.write_skill("next", "Next skill.");
    let lost = hub_page(&hub, "peer", first.next, now, PAGE_BYTES);
    assert_eq!(page_skills(&lost), vec!["next"]);
    let again = hub_page(&hub, "peer", first.next, now, PAGE_BYTES);
    assert_eq!(page_skills(&again), vec!["next"]);
    let held = |name: &str| load_item_log(&hub.dir).items[name].held_by.contains("peer");
    assert!(held("skill:base"));
    assert!(!held("skill:next"));
    hub_page(&hub, "peer", again.next, now, PAGE_BYTES);
    assert!(held("skill:next"));
}

#[test]
fn sync_full_resend_ignores_stale_delivery_marks_on_every_page() {
    let now = crate::now_ms();
    let a = Device::new("a");
    let filler = "s".repeat(600);
    for name in ["s1", "s2", "s3", "s4"] {
        a.write_skill(name, &filler);
    }
    let (mut log, _) = refresh_items(&a.dir, &a.id, now).unwrap();
    for meta in log.items.values_mut() {
        meta.held_by.insert("b".into());
    }
    save_item_log(&a.dir, &log);

    let mut since = SyncCursor::default();
    let mut got = Vec::new();
    loop {
        let page = hub_page(&a, "b", since, now, MIN_PAGE_BYTES);
        got.extend(page.delta.skills.iter().map(|s| s.name.clone()));
        since = page.next;
        if !page.more {
            break;
        }
    }
    assert_eq!(got, vec!["s1", "s2", "s3", "s4"]);
}

fn write_routine(dev: &Device, name: &str) {
    let dir = dev.dir.join("routines").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("routine.json"),
        serde_json::json!({
            "version": 1,
            "name": name,
            "about": "start the day",
            "triggers": [],
            "steps": [{ "id": "ping", "tool": "notify", "args": {} }]
        })
        .to_string(),
    )
    .unwrap();
}

fn routine_owner(dev: &Device, name: &str) -> Option<String> {
    mesh_collections::routine_owner_meta(&dev.dir, name).map(|m| m.owner_device_id)
}

fn write_card(dev: &Device, id: &str) {
    crate::work_file::update_board(&dev.dir.join("workboard.json"), |cards| {
        let mut card = crate::workboard::BoardCard::new("Ship sync", "detail", "med");
        card.id = id.into();
        cards.push(card);
        Ok(())
    })
    .unwrap();
}

fn card_ids(dev: &Device) -> Vec<String> {
    crate::work_file::read_board(&dev.dir.join("workboard.json"))
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.id)
        .collect()
}

#[test]
fn sync_routines_enabled_later_brings_existing_routines() {
    let now = crate::now_ms();
    for a_drives in [true, false] {
        let (a, b) = (Device::new("dev-a"), Device::new("dev-b"));
        a.write_skill("base", "Base skill.");
        b.write_skill("other", "Other skill.");
        write_routine(&a, "morning");
        set_sync(&a, SyncCat::Routines, true);
        let mut cur = Cursors::default();
        let (me, peer) = if a_drives { (&a, &b) } else { (&b, &a) };
        cur.sync(me, peer, now);
        cur.sync(me, peer, now + 1);
        assert_eq!(routine_owner(&b, "morning"), None);

        set_sync(&b, SyncCat::Routines, true);
        cur.sync(me, peer, now + 2);
        assert_eq!(routine_owner(&b, "morning").as_deref(), Some("dev-a"));

        cur.sync(me, peer, now + 3);
        let mut quiet = Direct::to(peer, now + 4);
        let run = cur.sync_over(me, peer, &mut quiet, PAGE_BYTES).unwrap();
        assert_eq!(run.pages_pushed, 0, "{:?}", quiet.pushed);
        assert!(quiet.pulled[0].is_empty(), "{:?}", quiet.pulled);
    }
}

#[test]
fn sync_workboard_reenabled_on_sender_resends_cards() {
    let now = crate::now_ms();
    for a_drives in [true, false] {
        let (a, b) = (Device::new("dev-a"), Device::new("dev-b"));
        write_card(&a, "w-1");
        refresh_items(&a.dir, &a.id, now).unwrap();
        set_sync(&a, SyncCat::Workboard, false);
        a.write_skill("later", "Moves the cursor past the card.");
        let mut cur = Cursors::default();
        let (me, peer) = if a_drives { (&a, &b) } else { (&b, &a) };
        cur.sync(me, peer, now);
        assert!(card_ids(&b).is_empty());

        set_sync(&a, SyncCat::Workboard, true);
        cur.sync(me, peer, now + 1);
        assert_eq!(card_ids(&b), vec!["w-1"]);
    }
}

#[test]
fn sync_skills_and_memory_reenabled_on_receiver_catch_up() {
    let now = crate::now_ms();
    for a_drives in [true, false] {
        let (a, b) = (Device::new("a"), Device::new("b"));
        set_sync(&b, SyncCat::Skills, false);
        set_sync(&b, SyncCat::Memory, false);
        a.write_skill("alpha", "Alpha text.");
        a.remember("fact-missed", "missed note\n", "2026-12-20T00:00:00Z");
        let mut cur = Cursors::default();
        let (me, peer) = if a_drives { (&a, &b) } else { (&b, &a) };
        cur.sync(me, peer, now);
        assert_eq!(b.skill_text("alpha"), None);
        assert!(b.node_ids().is_empty());

        set_sync(&b, SyncCat::Skills, true);
        set_sync(&b, SyncCat::Memory, true);
        cur.sync(me, peer, now + 1);
        assert!(b.skill_text("alpha").unwrap().contains("Alpha text."));
        assert_eq!(b.node_ids(), vec!["fact-missed"]);
    }
}

#[test]
fn sync_backfill_keeps_deletions_made_just_before() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Alpha text.");
    a.write_skill("beta", "Beta text.");
    a.write_chat(
        "shell-gone",
        "Gone",
        now - 5000,
        "/work/a",
        false,
        0,
        &[("q", "a", now - 4000)],
    );
    a.write_chat(
        "shell-kept",
        "Kept",
        now - 5000,
        "/work/a",
        false,
        0,
        &[("q", "a", now - 4000)],
    );
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    cur.sync(&b, &a, now);
    assert_eq!(b.read_chat_title("shell-gone").as_deref(), Some("Gone"));

    fs::remove_dir_all(b.dir.join("skills/alpha")).unwrap();
    mesh_chat::remove_session_files(&b.dir, "shell-gone").unwrap();
    b.append_chat_turn("shell-kept", "q2", "a2", now + 5);
    set_sync(&b, SyncCat::Routines, true);
    cur.sync(&b, &a, now + 60_000);
    cur.sync(&b, &a, now + 60_010);

    for dev in [&a, &b] {
        assert_eq!(dev.skill_text("alpha"), None);
        assert!(dev.skill_text("beta").is_some());
        assert_eq!(dev.read_chat_title("shell-gone"), None);
        assert_eq!(
            dev.read_chat_texts("shell-kept"),
            vec!["q", "a", "q2", "a2"]
        );
        let dir = mesh_chat::session_path(&dev.dir, "shell-kept");
        let sessions = fs::read_dir(dir.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension() == dir.extension())
            .count();
        assert_eq!(sessions, 1);
    }
}

#[test]
fn sync_rewound_pull_cursor_keeps_unsent_local_changes() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_skill("alpha", "Alpha text.");
    a.write_skill("beta", "Beta text.");
    let mut cur = Cursors::default();
    cur.sync(&b, &a, now);
    cur.sync(&b, &a, now);

    fs::remove_dir_all(b.dir.join("skills/alpha")).unwrap();
    b.write_skill("beta", "Edited on b.");
    cur.0
        .get_mut(&(b.id.clone(), a.id.clone()))
        .unwrap()
        .pulled
        .items = 0;
    cur.sync(&b, &a, now + 60_000);

    for dev in [&a, &b] {
        assert_eq!(dev.skill_text("alpha"), None);
        assert!(dev.skill_text("beta").unwrap().contains("Edited on b."));
    }
}

const CUSTOM_SOUL: &str = "Be a witty pirate captain.\n";
const DEFAULT_SOUL: &str = "Tone: direct. Short answers, the point first, no filler.\n";

impl Device {
    fn write_doc(&self, name: &str, body: &str, age_secs: u64) {
        let dir = self.dir.join("memory");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn doc(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join("memory").join(name)).unwrap_or_default()
    }

    fn conflicts(&self) -> Vec<SyncConflictCopy> {
        crate::sync_conflicts::list_unresolved_conflicts(&self.dir)
    }

    fn doc_page(&self, since: SyncCursor, now: u64) -> SyncPage {
        export_page_for_peer(
            &self.store,
            &self.dir,
            since,
            &self.id,
            now,
            PAGE_BYTES,
            None,
            &crate::app_json::local_sync_caps(&self.dir),
            PeerCapabilities::local(),
            false,
        )
        .unwrap()
    }
}

impl Cursors {
    /// Syncs like the desktop link, with memory documents on. Returns every
    /// page that crossed, as JSON.
    fn sync_docs(&mut self, me: &Device, peer: &Device, now: u64) -> String {
        let mut link = Direct::to(peer, now);
        link.peer_caps = PeerCapabilities::local();
        self.sync_over(me, peer, &mut link, PAGE_BYTES).unwrap();
        serde_json::to_string(&(link.pulled, link.pushed)).unwrap()
    }
}

#[test]
fn custom_soul_beats_a_newer_default_without_conflict() {
    let now = crate::now_ms();
    for a_drives in [true, false] {
        let (a, b) = (Device::new("a"), Device::new("b"));
        a.write_doc("SOUL.md", CUSTOM_SOUL, 600);
        b.write_doc("SOUL.md", DEFAULT_SOUL, 0);
        refresh_items(&a.dir, &a.id, now - 600_000).unwrap();
        refresh_items(&b.dir, &b.id, now).unwrap();
        let (me, peer) = if a_drives { (&a, &b) } else { (&b, &a) };
        let mut cur = Cursors::default();
        cur.sync_docs(me, peer, now + 1);
        cur.sync_docs(me, peer, now + 2);
        assert_eq!(a.doc("SOUL.md"), CUSTOM_SOUL);
        assert_eq!(b.doc("SOUL.md"), CUSTOM_SOUL);
        assert_eq!((a.conflicts().len(), b.conflicts().len()), (0, 0));
    }
}

#[test]
fn memory_doc_secrets_stay_home_on_every_path() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_doc("SOUL.md", &format!("Be calm. Key {SECRET}\n"), 60);
    b.write_doc("SOUL.md", &format!("Be loud. Key {SECRET}\n"), 0);
    refresh_items(&a.dir, &a.id, now - 60_000).unwrap();
    let mut cur = Cursors::default();
    let wire = cur.sync_docs(&a, &b, now) + &cur.sync_docs(&a, &b, now + 1);
    assert!(wire.contains("Be calm."), "{wire}");
    assert!(!wire.contains(SECRET), "{wire}");
    assert_eq!(a.conflicts().len(), 1);
    assert!(!a.conflicts()[0].other_body.contains(SECRET));
    assert!(a.doc("SOUL.md").starts_with("Be loud."));
    assert!(b.doc("SOUL.md").starts_with("Be loud."));
}

#[test]
fn memory_docs_wait_while_writes_or_memory_sync_are_off() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    a.write_doc("SOUL.md", CUSTOM_SOUL, 0);
    b.write_app_json(serde_json::json!({ "memory_writes": false }));
    let mut cur = Cursors::default();
    cur.sync_docs(&a, &b, now);
    assert_eq!(b.doc("SOUL.md"), "");
    assert!(mesh_docs::has_deferred_memory_doc(&b.dir, "SOUL.md"));
    b.write_app_json(serde_json::json!({ "memory_writes": true }));
    cur.sync_docs(&a, &b, now + 1);
    assert_eq!(b.doc("SOUL.md"), CUSTOM_SOUL);

    let c = Device::new("c");
    set_sync(&c, SyncCat::Memory, false);
    let page = a.doc_page(SyncCursor::default(), now + 2);
    apply_page_from(&c.store, &c.dir, &page.delta, now + 2, "a").unwrap();
    assert_eq!(c.doc("SOUL.md"), "");
}

#[test]
fn raw_routine_files_never_cross_to_a_peer() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("dev-a"), Device::new("dev-b"));
    for dev in [&a, &b] {
        set_sync(dev, SyncCat::Routines, true);
    }
    write_routine(&a, "morning");
    let mut cur = Cursors::default();
    cur.sync_docs(&a, &b, now);
    assert_eq!(routine_owner(&b, "morning").as_deref(), Some("dev-a"));
    assert!(!b.dir.join("routines/morning/routine.json").exists());

    // An older peer still sends the raw copies.
    let raw = fs::read_to_string(a.dir.join("routines/morning/routine.json")).unwrap();
    let item = |kind: &str, id: &str, body: &str| crate::hub_sync::EditableItemRecord {
        kind: kind.into(),
        item_id: id.into(),
        title: id.into(),
        body: body.into(),
        content_hash: crate::sync_conflicts::body_hash(body),
        updated_ms: now,
        ..Default::default()
    };
    let copy = |kind: &str, id: &str, body: &str| SyncConflictCopy {
        conflict_id: format!("cid-{kind}"),
        kind: kind.into(),
        item_id: id.into(),
        other_body: body.into(),
        other_hash: crate::sync_conflicts::body_hash(body),
        other_device: "dev-a".into(),
        other_updated_ms: now,
        ..Default::default()
    };
    let delta = AmrDelta {
        version: crate::hub_sync::AMR_DELTA_VERSION,
        source_device_id: "dev-a".into(),
        editable_items: vec![
            item("routine", "morning", &raw),
            item("memory_doc", "SOUL.md", CUSTOM_SOUL),
        ],
        conflict_copies: vec![
            copy("routine", "morning", &raw),
            copy("memory_doc", "SOUL.md", &format!("Other voice {SECRET}")),
        ],
        ..AmrDelta::default()
    };
    apply_page_from(&b.store, &b.dir, &delta, now + 1, "dev-a").unwrap();
    assert!(!b.dir.join("routines/morning/routine.json").exists());
    assert_eq!(b.doc("SOUL.md"), "");
    let kept = b.conflicts();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].kind, "memory_doc");
    assert!(!kept[0].other_body.contains(SECRET));
}

#[test]
fn concurrent_custom_soul_edits_make_one_reviewable_conflict() {
    let now = crate::now_ms();
    for a_drives in [true, false] {
        let (a, b) = (Device::new("a"), Device::new("b"));
        let mut cur = Cursors::default();
        let (me, peer) = if a_drives { (&a, &b) } else { (&b, &a) };
        a.write_doc("SOUL.md", CUSTOM_SOUL, 600);
        cur.sync_docs(me, peer, now);
        a.write_doc("SOUL.md", "Voice from A.\n", 300);
        b.write_doc("SOUL.md", "Voice from B.\n", 0);
        refresh_items(&a.dir, &a.id, now + 10).unwrap();
        refresh_items(&b.dir, &b.id, now + 20).unwrap();
        cur.sync_docs(me, peer, now + 30);
        cur.sync_docs(me, peer, now + 40);
        for dev in [&a, &b] {
            assert_eq!(dev.doc("SOUL.md"), "Voice from B.\n");
            let open = dev.conflicts();
            assert_eq!(open.len(), 1);
            assert_eq!(open[0].other_body, "Voice from A.\n");
        }

        crate::sync_conflicts::resolve_conflict(
            &a.dir,
            &a.store,
            &a.conflicts()[0].conflict_id,
            crate::sync_conflicts::ConflictChoice::KeepOther,
            "a",
            now + 50,
        )
        .unwrap();
        cur.sync_docs(me, peer, now + 60);
        cur.sync_docs(me, peer, now + 70);
        for dev in [&a, &b] {
            assert_eq!(dev.doc("SOUL.md"), "Voice from A.\n");
            assert_eq!(dev.conflicts().len(), 0);
        }
    }
}

#[test]
fn generated_user_docs_and_defaults_raise_no_review() {
    let now = crate::now_ms();
    let (a, b) = (Device::new("a"), Device::new("b"));
    let head = crate::amr::USER_MD_HEAD;
    a.write_doc("USER.md", &format!("{head}\n\n- Likes tea\n"), 0);
    b.write_doc("USER.md", &format!("{head}\n\n- Likes coffee\n"), 0);
    a.write_doc("SOUL.md", DEFAULT_SOUL, 0);
    b.write_doc("SOUL.md", "", 0);
    let mut cur = Cursors::default();
    cur.sync_docs(&a, &b, now);
    cur.sync_docs(&a, &b, now + 1);
    assert_eq!(a.doc("USER.md"), b.doc("USER.md"));
    assert_eq!((a.conflicts().len(), b.conflicts().len()), (0, 0));
}

#[test]
fn expired_snapshot_carries_memory_docs() {
    let now = crate::now_ms();
    let a = Device::new("a");
    a.write_skill("alpha", "Say alpha.");
    a.doc_page(SyncCursor::default(), now);
    fs::remove_dir_all(a.dir.join("skills/alpha")).unwrap();
    a.write_doc("SOUL.md", CUSTOM_SOUL, 0);
    a.doc_page(SyncCursor::default(), now + 1);
    crate::sync_gc::note_peer(&a.dir, "b");
    let meta = load_item_log(&a.dir).items["skill:alpha"].clone();
    crate::sync_gc::record_ack(&a.dir, "b", meta.rev, 0, now);
    let mut items = BTreeMap::from([("skill:alpha".to_string(), (meta.rev, meta.gone_at_ms))]);
    let later = now + crate::sync_gc::GC_FALLBACK_MS + 5;
    assert!(!crate::sync_gc::collect_tombstones(&a.dir, &mut items, later).is_empty());
    let page = a.doc_page(SyncCursor { amr: 0, items: 1 }, later);
    assert!(page.delta.cursor_expired);
    let docs: Vec<&str> = page
        .delta
        .memory_docs
        .iter()
        .map(|d| d.content.as_str())
        .collect();
    assert_eq!(docs, vec![CUSTOM_SOUL]);
}
