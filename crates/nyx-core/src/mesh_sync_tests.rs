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
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A peer reached by direct calls into its half of the protocol, recording
/// every page that crossed, and able to drop after a number of pages.
struct Direct<'a> {
    peer: &'a Device,
    now: u64,
    pulled: Vec<AmrDelta>,
    pushed: Vec<AmrDelta>,
    fail_after_pulls: Option<usize>,
}

impl<'a> Direct<'a> {
    fn to(peer: &'a Device, now: u64) -> Self {
        Self {
            peer,
            now,
            pulled: Vec::new(),
            pushed: Vec::new(),
            fail_after_pulls: None,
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

    fn push(&mut self, page: &SyncPage) -> Result<(), MeshError> {
        apply_page(&self.peer.store, &self.peer.dir, &page.delta, self.now)?;
        self.pushed.push(page.delta.clone());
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
