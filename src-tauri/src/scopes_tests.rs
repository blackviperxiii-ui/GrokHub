use super::*;
use nyx_agent::harness::{use_key_store_for, MemoryKeyStore};
use std::path::PathBuf;
use std::sync::Arc;

struct Dir(PathBuf, Arc<MemoryKeyStore>);

impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let root = std::env::temp_dir().join(format!(
        "grokhub-scopes-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("dir");
    let keys = Arc::new(MemoryKeyStore::new());
    use_key_store_for(&root, keys.clone());
    Dir(root, keys)
}

fn row<'a>(v: &'a ScopesView, kind: &str) -> &'a ScopeRow {
    v.rows.iter().find(|r| r.kind == kind).expect("row")
}

#[test]
fn every_scope_but_system_state_starts_off() {
    let config = dir("off");
    let v = view(&config, 1_000);
    let kinds: Vec<&str> = v.rows.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "files",
            "apps",
            "browser_history",
            "calendar",
            "mail",
            "system_state"
        ]
    );
    assert!(v
        .rows
        .iter()
        .filter(|r| r.kind != "system_state")
        .all(|r| r.granted.is_empty() && r.add.is_some()));
    let system = row(&v, "system_state");
    assert_eq!(system.add, None);
    assert_eq!(system.granted.len(), 1);
    assert_eq!(system.granted[0].id, "default-system-state");
    assert_eq!(system.granted[0].title, "System state");
    assert_eq!(
        system.granted[0].hint,
        "On by default. Disk, services, logs and updates. Read only."
    );
    let apps = row(&v, "apps").add.clone().expect("allow row");
    assert_eq!(apps.title, "Installed apps");
    assert_eq!(
        apps.hint,
        "Off. Installed apps and how often you open them."
    );
    assert_eq!(v.locked, None);
}

#[test]
fn an_allowed_scope_round_trips_and_revokes() {
    let config = dir("apps");
    let home = Path::new("/home/you");
    assert_eq!(
        allow(&config, Some(home), "apps", ""),
        format!(
            "Installed apps allowed. {} learns from it on this computer. Revoke it here any time.",
            nyx_core::brand::product_name()
        )
    );
    assert_eq!(
        allow(&config, Some(home), "apps", ""),
        "Installed apps is already allowed."
    );
    let v = view(&config, nyx_core::now_ms());
    let apps = row(&v, "apps");
    assert_eq!(apps.granted.len(), 1);
    assert_eq!(apps.granted[0].title, "Installed apps");
    assert!(apps.granted[0]
        .hint
        .ends_with(". Installed apps and how often you open them."));
    assert_eq!(apps.add, None);
    let id = apps.granted[0].id.clone();
    assert_eq!(
        revoke(&config, &id),
        "Installed apps revoked. It's off until you allow it again."
    );
    assert_eq!(revoke(&config, &id), "That grant is already gone.");
    assert!(row(&view(&config, 1), "apps").granted.is_empty());
}

#[test]
fn system_state_on_by_default_can_be_turned_off_and_back_on() {
    let config = dir("system-state");
    assert_eq!(
        allow(&config, None, "system_state", ""),
        "System state is already allowed."
    );
    assert_eq!(
        revoke(&config, "default-system-state"),
        "System state revoked. It's off until you allow it again."
    );
    let v = view(&config, 1);
    let system = row(&v, "system_state");
    assert!(system.granted.is_empty());
    assert_eq!(
        system.add.as_ref().map(|a| a.hint.as_str()),
        Some("Off. Disk, services, logs and updates. Read only.")
    );
    assert_eq!(
        revoke(&config, "default-system-state"),
        "That grant is already gone."
    );
    assert!(ConsentLedger::load(&config)
        .scope_grant(&hx::Scope::SystemState)
        .is_none());
    assert_eq!(
        allow(&config, None, "system_state", ""),
        format!(
            "System state allowed. {} learns from it on this computer. Revoke it here any time.",
            nyx_core::brand::product_name()
        )
    );
    let after = view(&config, nyx_core::now_ms());
    assert_eq!(row(&after, "system_state").granted.len(), 1);
    assert_ne!(
        row(&after, "system_state").granted[0].id,
        "default-system-state"
    );
}

#[test]
fn a_folder_is_named_by_its_last_part_and_more_can_be_added() {
    let config = dir("files");
    let home = Path::new("/home/you");
    assert_eq!(
        allow(&config, Some(home), "files", "/srv/notes/"),
        format!(
            "Files in notes allowed. {} learns from it on this computer. Revoke it here any time.",
            nyx_core::brand::product_name()
        )
    );
    let v = view(&config, nyx_core::now_ms());
    let files = row(&v, "files");
    assert_eq!(files.granted[0].title, "Files in notes");
    assert_eq!(files.granted[0].detail.as_deref(), Some("/srv/notes"));
    assert!(files.granted[0].hint.ends_with(". /srv/notes"));
    assert_eq!(
        files.add.as_ref().map(|a| a.title.as_str()),
        Some("Add a folder")
    );
    assert_eq!(folder_name("C:\\Users\\you\\Notes"), "Notes");
    assert_eq!(folder_name("/"), "/");
    assert_eq!(
        scope_label("browser_history:brave"),
        "Browser history (Brave)"
    );
}

#[test]
fn the_home_folder_and_a_relative_path_are_refused() {
    let config = dir("refuse");
    let home = Path::new("/home/you");
    assert_eq!(
        allow(&config, Some(home), "files", "/home/you"),
        "Not allowed: files: one folder at a time, never all of your home folder"
    );
    assert_eq!(
        allow(&config, Some(home), "files", "notes"),
        "Not allowed: files: needs one absolute folder"
    );
    assert_eq!(
        allow(&config, Some(home), "files", "/home/you/.ssh"),
        "Not allowed: files: that folder is always excluded"
    );
    assert!(row(&view(&config, 1), "files").granted.is_empty());
}

#[test]
fn mail_has_no_reader_and_says_so() {
    let config = dir("mail");
    let v = view(&config, 1);
    assert_eq!(
        row(&v, "mail").add.as_ref().map(|a| a.hint.clone()),
        Some(format!(
            "Off. Not read yet: {} has no mail reader, so allowing it reads nothing today.",
            nyx_core::brand::product_name()
        ))
    );
    assert_eq!(
        allow(&config, None, "mail", ""),
        "Mail allowed. Nothing reads it yet. Revoke it here any time."
    );
}

#[test]
fn a_browser_grant_names_the_browser_and_offers_another() {
    let config = dir("browser");
    assert_eq!(
        allow(&config, None, "browser_history", "brave"),
        format!(
            "Browser history (Brave) allowed. {} learns from it on this computer. Revoke it here any time.",
            nyx_core::brand::product_name()
        )
    );
    let v = view(&config, nyx_core::now_ms());
    let b = row(&v, "browser_history");
    assert_eq!(b.granted[0].title, "Browser history (Brave)");
    assert_eq!(
        b.add.as_ref().map(|a| a.title.as_str()),
        Some("Add a browser")
    );
    assert_eq!(
        allow(&config, None, "nope", ""),
        "Not allowed: that isn't a scope."
    );
}

#[test]
fn a_long_path_keeps_both_ends() {
    let long = std::env::temp_dir()
        .join("gh-scopes-shots")
        .join("home")
        .join("Documents")
        .join("Projects")
        .join("2026")
        .join("clients")
        .join("hale")
        .join("notes");
    let text = long.to_string_lossy();
    assert!(text.chars().count() > 32, "{text}");
    let shown = middle_ellipsis(&text, 32);
    assert_eq!(shown.chars().count(), 32);
    let (head, tail) = shown.split_once('…').expect("ellipsis");
    assert!(text.starts_with(head), "{shown}");
    assert!(text.ends_with(tail), "{shown}");
    assert_eq!(middle_ellipsis("/srv/notes", 32), "/srv/notes");
}

#[test]
fn a_locked_ledger_grants_nothing() {
    let config = dir("locked");
    assert!(allow(&config, None, "apps", "").starts_with("Installed apps allowed."));
    config.1.set_available(false);
    use_key_store_for(&config, config.1.clone());
    let v = view(&config, 1);
    assert_eq!(v.lock_hover.as_deref(), Some("Private data is unavailable"));
    assert!(v
        .locked
        .as_deref()
        .unwrap_or("")
        .contains("Nothing was deleted."));
    assert_eq!(allow(&config, None, "mail", ""), v.locked.clone().unwrap());
}

fn fact(id: &str, line: &str) -> nyx_agent::indexers::IndexedFact {
    nyx_agent::indexers::IndexedFact {
        id: id.into(),
        line: line.into(),
    }
}

#[test]
fn learned_lists_three_facts_then_and_n_more_with_forget_these() {
    let facts = [
        fact("scope-000000000001", "Notes: a.md"),
        fact("scope-000000000002", "Notes: b.md"),
        fact("scope-000000000003", "Notes: c.md"),
        fact("scope-000000000004", "Notes: d.md"),
        fact("scope-000000000005", "Notes: e.md"),
    ];
    let l = learned("files:/srv/notes", &facts);
    assert_eq!(
        l.head.as_deref(),
        Some("Learned 5 things, sealed on this computer:")
    );
    assert_eq!(l.lines, ["Notes: a.md", "Notes: b.md", "Notes: c.md"]);
    assert_eq!(l.more.as_deref(), Some("and 2 more"));
    assert_eq!(l.note, None);
    assert!(l.can_forget);
    let one = learned("apps", &facts[..1]);
    assert_eq!(
        one.head.as_deref(),
        Some("Learned 1 thing, sealed on this computer:")
    );
    assert_eq!(one.more, None);
    assert_eq!(FORGET_THESE, "Forget these");
}

#[test]
fn learned_says_why_nothing_shows() {
    let product = nyx_core::brand::product_name();
    // No reader: the row's hint says so, nothing more under it.
    assert_eq!(learned("mail", &[]), Learned::default());
    assert_eq!(
        learned("calendar", &[fact("scope-000000000001", "x")]),
        Learned::default()
    );
    let empty = learned("apps", &[]);
    assert_eq!(
        empty.note,
        Some(format!("Nothing learned to show. {product} reads it on a heartbeat, never on battery or in quiet hours."))
    );
    assert_eq!(empty.head, None);
    assert!(!empty.can_forget);
}

#[test]
fn a_new_grant_shows_nothing_learned_and_forget_keeps_it_allowed() {
    let config = dir("forget");
    let home = Path::new("/home/you");
    allow(&config, Some(home), "apps", "");
    let v = view(&config, 2_000);
    let g = row(&v, "apps").granted[0].clone();
    assert_eq!(g.learned.lines, Vec::<String>::new());
    assert!(!g.learned.can_forget);
    assert_eq!(
        forget(&config, &g.id),
        "Forgot 0 things learned from Installed apps. It stays allowed; revoke it to stop reading."
    );
    assert_eq!(row(&view(&config, 3_000), "apps").granted.len(), 1);
    assert_eq!(forget(&config, "nope"), "That grant is already gone.");
}

/// "Forget these" tombstones every fact the scope taught, a fact the user
/// paused on Personal too, so resuming that line later brings nothing back
/// to the model. The row lists the paused fact while it is there.
#[test]
fn forget_these_takes_a_paused_fact_too_and_resume_brings_nothing_back() {
    use nyx_core::amr::{pause_node, NodeDraft, NodeType, Sensitivity};
    let config = dir("forget-paused");
    allow(&config, Some(Path::new("/home/you")), "apps", "");
    let g = row(&view(&config, 2_000), "apps").granted[0].clone();
    let store = idx::scope_store(&config);
    store.init().unwrap();
    for (item, name) in [
        ("aion", "Installed app: AION 2"),
        ("arc", "Installed app: ARC Raiders"),
    ] {
        store
            .remember(&NodeDraft {
                id: format!("scope-apps-{item}"),
                node_type: NodeType::Fact,
                created: "2026-10-12T12:00:00Z".into(),
                updated: "2026-10-12T12:00:00Z".into(),
                source: "scope:apps".into(),
                confidence: 0.7,
                tags: vec!["scope:apps".into()],
                body: format!("{name}\n"),
                sensitivity: Sensitivity::Personal,
                consent_ref: g.id.clone(),
            })
            .unwrap();
    }
    // Personal: Pause ("Keep a line but stop using it").
    pause_node(&store, "scope-apps-arc", true).unwrap();
    let learned = row(&view(&config, 3_000), "apps").granted[0]
        .learned
        .clone();
    assert_eq!(
        learned.head.as_deref(),
        Some("Learned 2 things, sealed on this computer:")
    );
    assert_eq!(
        learned.lines,
        ["Installed app: AION 2", "Installed app: ARC Raiders"]
    );
    assert_eq!(
        forget(&config, &g.id),
        "Forgot 2 things learned from Installed apps. It stays allowed; revoke it to stop reading."
    );
    assert_eq!(
        (
            store.is_forgotten("scope-apps-aion"),
            store.is_forgotten("scope-apps-arc")
        ),
        (true, true)
    );
    pause_node(&store, "scope-apps-arc", false).unwrap();
    assert_eq!(
        ScopeIndex::recallable(&config).for_scope("apps"),
        &[] as &[IndexedFact]
    );
    assert_eq!(
        ScopeIndex::load(&config).for_scope("apps"),
        &[] as &[IndexedFact]
    );
    assert_eq!(
        row(&view(&config, 4_000), "apps").granted[0].learned.lines,
        Vec::<String>::new()
    );
}
