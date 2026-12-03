//! "About you" redesign, slice A: the collection gate, dedupe and evidence,
//! staleness, and the one-time cleanup with its Undo.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::*;

/// 2026-10-07T12:00:00Z
const NOW: u64 = 1_791_374_400_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grokhub-profile-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }

    fn store(&self) -> AmrStore {
        let store = AmrStore::at(self.0.join("amr")).with_sealer(Arc::new(HexSealer));
        store.init().unwrap();
        store
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct HexSealer;

impl Sealer for HexSealer {
    fn seal(&self, aad: &str, plain: &str) -> Result<String, String> {
        Ok(format!("hex:{}:{}", hex::encode(aad), hex::encode(plain)))
    }

    fn open(&self, aad: &str, sealed: &str) -> Result<String, String> {
        let rest = sealed
            .strip_prefix(&format!("hex:{}:", hex::encode(aad)))
            .ok_or("wrong node")?;
        String::from_utf8(hex::decode(rest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }
}

fn draft(id: &str, source: &str, body: &str, sensitivity: Sensitivity) -> NodeDraft {
    NodeDraft {
        id: id.into(),
        node_type: NodeType::Fact,
        created: "2026-11-24T00:00:00Z".into(),
        updated: "2026-11-24T00:00:00Z".into(),
        source: source.into(),
        confidence: 0.9,
        tags: vec![],
        body: format!("{body}\n"),
        sensitivity,
        consent_ref: String::new(),
    }
}

fn line<'a>(text: &'a str, source: &'a str) -> LineWrite<'a> {
    LineWrite {
        text,
        source,
        tags: Vec::new(),
        confidence: 0.7,
        revive: false,
    }
}

fn admit_as(source: &str, body: &str) -> Result<(), Reject> {
    profile_admit(&draft("fact-x", source, body, Sensitivity::Plain))
}

/// AC-3: raw file, path, machine-state, visit and URL lines are refused; a
/// real fact is admitted, and so is a path the user said to remember.
#[test]
fn profile_admit_refuses_raw_lines_and_admits_facts_and_the_users_own_path() {
    let chat = "chat:t1#2";
    assert_eq!(
        admit_as(
            chat,
            "File SteamLibrary/steamapps/common/Call of Duty HQ/zone/a.ff · 42 KB · modified 2026-11-24"
        ),
        Err(Reject::Path)
    );
    assert_eq!(
        admit_as(chat, "C:\\Users\\x\\Documents\\notes.txt"),
        Err(Reject::Path)
    );
    assert_eq!(
        admit_as(chat, "System on 2026-12-01: disk C: is 16% used"),
        Err(Reject::MachineState)
    );
    assert_eq!(
        admit_as(
            chat,
            "Visited fixture-docs.test 10 times in Firefox, last on 2026-10-06"
        ),
        Err(Reject::VisitLine)
    );
    assert_eq!(
        admit_as(chat, "https://example.test/path?q=1"),
        Err(Reject::Url)
    );
    assert_eq!(
        admit_as(chat, "Saved report.pdf"),
        Err(Reject::FileArtifact)
    );
    assert_eq!(
        admit_as(chat, "key 0123456789abcdef0123456789abcdef"),
        Err(Reject::Hash)
    );
    assert_eq!(
        admit_as("scope:files:/x", "Plays World of Warcraft"),
        Err(Reject::ExcludedSource)
    );
    assert_eq!(
        admit_as(chat, "Plays World of Warcraft on weekends"),
        Ok(())
    );
    assert_eq!(
        admit_as("user", "Keep my mod list at D:\\Mods\\list.txt"),
        Ok(())
    );
    assert_eq!(
        admit_as(chat, "Keep my mod list at D:\\Mods\\list.txt"),
        Err(Reject::Path)
    );
    let explicit = NodeDraft {
        tags: vec!["explicit".into()],
        ..draft(
            "fact-x",
            chat,
            "Keep my mod list at D:\\Mods\\list.txt",
            Sensitivity::Plain,
        )
    };
    assert_eq!(profile_admit(&explicit), Ok(()));

    let tmp = Tmp::new("gate");
    let store = tmp.store();
    assert_eq!(
        store.remember(&draft(
            "fact-url",
            chat,
            "https://example.test/path?q=1",
            Sensitivity::Plain
        )),
        Err(AmrError::Refused(Reject::Url))
    );
    assert_eq!(
        remember_line(
            &store,
            &line("C:\\Users\\x\\Documents\\notes.txt", chat),
            NOW
        ),
        Err(AmrError::Refused(Reject::Path))
    );
    assert_eq!(
        note_chat(
            &store,
            &ChatLine {
                thread: "t1",
                turn: 3,
                text: "https://example.test/path?q=1",
            },
            NOW
        ),
        Ok(Noted::Skipped("not a fact about the user"))
    );
    assert_eq!(store.node_file_count(), 0);
}

/// AC-4: the same line again is one node with evidence 2; the same fact in
/// other words (WoW, World of Warcraft) supersedes the older one and keeps
/// the summed evidence.
#[test]
fn a_repeat_bumps_evidence_and_a_near_duplicate_supersedes() {
    let tmp = Tmp::new("dup");
    let store = tmp.store();
    let first = remember_line(&store, &line("Plays WoW", "chat:t1#1"), NOW).unwrap();
    let again = remember_line(&store, &line("plays wow ", "chat:t1#2"), NOW + 1000).unwrap();
    assert_eq!(again, Remembered::Known(first.id().to_string()));
    assert_eq!(store.node_file_count(), 1);
    let node = store.live_node(first.id()).unwrap();
    assert_eq!(node.profile.evidence, 2);
    assert_eq!(node.profile.last_seen, "2026-10-07T12:00:01Z");
    assert_eq!(node.confidence, 0.75, "0.7 plus one evidence step");
    for k in 2..10 {
        remember_line(&store, &line("Plays WoW", "chat:t1#3"), NOW + k * 1000).unwrap();
    }
    let node = store.live_node(first.id()).unwrap();
    assert_eq!(node.profile.evidence, 10);
    assert_eq!(node.confidence, EVIDENCE_CAP, "capped at 0.95");

    let tmp = Tmp::new("near");
    let store = tmp.store();
    let old = remember_line(&store, &line("Plays WoW", "chat:t1#1"), NOW).unwrap();
    let new = remember_line(
        &store,
        &line("Plays World of Warcraft", "chat:t1#2"),
        NOW + 1000,
    )
    .unwrap();
    let (visible, _) = store.recallable();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, new.id());
    assert_eq!(visible[0].body, "Plays World of Warcraft\n");
    assert_eq!(visible[0].profile.evidence, 2);
    assert_eq!(visible[0].confidence, 0.75);
    assert_eq!(
        store.edges().unwrap(),
        vec![Edge {
            from: new.id().to_string(),
            to: old.id().to_string(),
            rel: EdgeRel::Supersedes,
        }]
    );
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].evidence, 2);
}

/// AC-5 (core): a superseded fact and a habit unseen for 181 days are out
/// of recall; the Stale filter lists the habit alone, and a habit seen 179
/// days ago is still in use.
#[test]
fn superseded_and_stale_facts_leave_recall_and_stale_lists_the_expired_one() {
    let tmp = Tmp::new("stale");
    let store = tmp.store();
    remember_line(&store, &line("Plays WoW", "chat:t1#1"), NOW).unwrap();
    remember_line(&store, &line("Plays World of Warcraft", "chat:t1#2"), NOW).unwrap();
    let habit = |id: &str, body: &str, days: u64| {
        let profile = Profile {
            category: Some(Category::Habits),
            last_seen: crate::oauth::unix_ms_to_rfc3339(NOW - days * DAY),
            ..Profile::default()
        };
        store
            .remember_profile(&draft(id, "chat:t1#3", body, Sensitivity::Plain), &profile)
            .unwrap();
    };
    habit("fact-chess", "Plays chess on Sunday mornings", 181);
    habit("fact-run", "Runs every morning", 179);
    let opts = RecallOpts {
        now_ms: NOW,
        half_life_secs: 0.0,
        cap: 10,
        meaning: None,
    };
    let words = |list: &[&str]| -> Vec<String> { list.iter().map(|w| w.to_string()).collect() };
    assert_eq!(store.recall_hybrid(&words(&["chess"]), &opts), Vec::new());
    // The superseded "Plays WoW" never comes back; its survivor carries the
    // alias, so "wow" finds the survivor.
    let wow: Vec<String> = store
        .recall_hybrid(&words(&["wow"]), &opts)
        .into_iter()
        .map(|h| h.line)
        .collect();
    assert_eq!(wow, vec!["Plays World of Warcraft".to_string()]);
    let plays: Vec<String> = store
        .recall_hybrid(&words(&["plays"]), &opts)
        .into_iter()
        .map(|h| h.line)
        .collect();
    assert_eq!(plays, vec!["Plays World of Warcraft".to_string()]);
    assert_eq!(store.recall_hybrid(&words(&["runs"]), &opts).len(), 1);
    let stale = stale_rows(&store, NOW);
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].text, "Plays chess on Sunday mornings");
    assert_eq!(stale[0].category, Category::Habits);
    assert!(store.has_node("fact-chess"), "stale is never deleted");
    let expiring = Profile {
        expires: "2026-10-01".into(),
        ..Profile::default()
    };
    store
        .remember_profile(
            &draft("fact-trip", "chat:t1#4", "Is on a trip", Sensitivity::Plain),
            &expiring,
        )
        .unwrap();
    assert_eq!(stale_rows(&store, NOW).len(), 2);
    assert_eq!(stale_rows(&store, NOW - 10 * DAY).len(), 0);
}

fn sha(path: &Path) -> [u8; 32] {
    Sha256::digest(fs::read(path).unwrap()).into()
}

/// SHA-256 of every node file, by name.
fn node_hashes(dir: &Path) -> BTreeMap<String, [u8; 32]> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            matches!(
                e.path().extension().and_then(|x| x.to_str()),
                Some("md" | "sealed")
            )
        })
        .map(|e| (e.file_name().to_string_lossy().into_owned(), sha(&e.path())))
        .collect()
}

/// The AC-7 store: 1,200 file lines, 30 machine-state lines, 80 per-site
/// lines, all sealed as an older build wrote them, plus 5 chat facts and 2
/// user facts. Every grant line also sits in an older index.sqlite.
fn seed_ac7(store: &AmrStore) -> Vec<String> {
    let files = "scope:files:D:\\Library";
    let mut seeded: Vec<(NodeDraft, bool)> = Vec::new();
    let mut add = |source: &str, item: String, body: String| {
        let key = source.strip_prefix("scope:").unwrap();
        let id = scope_node_id(key, &item);
        seeded.push((draft(&id, source, &body, Sensitivity::Personal), true));
    };
    for i in 0..400 {
        add(
            files,
            format!("cod{i}"),
            format!(
                "File SteamLibrary/steamapps/common/Call of Duty HQ/zone/f{i}.ff · 42 KB · modified 2026-11-24"
            ),
        );
        add(
            files,
            format!("wow{i}"),
            format!("File World of Warcraft/Data/data/{i:04}.idx · 8 KB · modified 2026-11-24"),
        );
    }
    for i in 0..300 {
        add(
            files,
            format!("pdf{i}"),
            format!("File Documents/taxes-{i}.pdf · 1.2 MB · modified 2026-11-24"),
        );
    }
    for i in 0..100 {
        add(
            files,
            format!("md{i}"),
            format!("File Notes/n{i}.md · 2 KB · modified 2026-11-24 · title: Private Heading {i}"),
        );
    }
    for d in 0..30 {
        add(
            "scope:system_state",
            format!("day{d}"),
            format!("System on 2026-11-{:02}: disk C: is 16% used", d + 1),
        );
    }
    for n in 1..=80 {
        add(
            "scope:browser_history:firefox",
            format!("host-{n}.test"),
            format!("Visited host-{n}.test {n} times in Firefox, last on 2026-10-06"),
        );
    }
    let kept = [
        ("chat:t1#1", "Plays chess on Sundays"),
        ("chat:t1#2", "Likes roguelikes"),
        ("chat:t1#3", "Has an RTX 4080"),
        ("chat:t1#4", "Wants to learn Rust"),
        ("chat:t1#5", "Works night shifts"),
        ("user", "Keep my mod list at D:\\Mods\\list.txt"),
        ("user", "My dog is called Pixel"),
    ];
    for (source, body) in kept {
        seeded.push((
            draft(&line_id(body), source, body, Sensitivity::Plain),
            false,
        ));
    }
    let index = AmrIndex::open(&store.index_path()).unwrap();
    let mut kept_ids = Vec::new();
    for (d, legacy) in &seeded {
        store.remember_unchecked(d, &Profile::default()).unwrap();
        if *legacy {
            let node = Node::from_markdown(&format!(
                "---\nid: {}\ntype: fact\ncreated: x\nupdated: x\nsource: s\nconfidence: 0.9\ntags: []\n---\n{}",
                d.id, d.body
            ))
            .unwrap();
            index.add(&node).unwrap();
        } else {
            kept_ids.push(d.id.clone());
        }
    }
    drop(index);
    fs::write(
        store.root().join("README.md"),
        "amr_schema: 1\nLocal files only.\n",
    )
    .unwrap();
    kept_ids
}

/// AC-7 and AC-8: the cleanup backs up 1,317 node files, deletes every
/// grant line, keeps the 7 user and chat facts byte for byte, writes one
/// files rollup and one history summary, and starts the index over; Undo
/// brings all 1,317 files back byte for byte, drops the rollups, and the
/// cleanup never runs again.
#[test]
fn cleanup_purges_grant_lines_with_a_backup_and_undo_restores_them() {
    let tmp = Tmp::new("migrate");
    let store = tmp.store();
    let kept = seed_ac7(&store);
    let nodes = store.root().join("nodes");
    let before = node_hashes(&nodes);
    assert_eq!(before.len(), 1_317);
    let index_text = || String::from_utf8_lossy(&fs::read(store.index_path()).unwrap()).to_string();
    assert!(index_text().contains("taxes"), "the old index holds it");

    let out = migrate_profile(&store, NOW).unwrap();
    assert_eq!(
        out,
        MigrateOutcome::Done {
            cleaned: 1_310,
            rollups: 2,
            backup_ms: Some(NOW),
        }
    );
    for prefix in [
        "scope:files:",
        "scope:system_state",
        "scope:browser_history:",
    ] {
        assert_eq!(store.live_from_source(prefix).0.len(), 0, "{prefix}");
    }
    let after = node_hashes(&nodes);
    for id in &kept {
        let name = format!("{id}.md");
        assert_eq!(after.get(&name), before.get(&name), "{name} unchanged");
    }
    let files_rollup = store.nodes_from(FILES_ROLLUP_SOURCE);
    assert_eq!(files_rollup.len(), 1);
    assert_eq!(
        files_rollup[0].body,
        "Has Call of Duty HQ and World of Warcraft installed on D:\n"
    );
    assert_eq!(files_rollup[0].profile.category, Some(Category::Games));
    let history: Vec<String> = store
        .nodes_from(HISTORY_ROLLUP_SOURCE)
        .iter()
        .map(|n| n.body.clone())
        .collect();
    assert_eq!(history, vec!["Uses Firefox\n".to_string()]);
    assert_eq!(store.node_file_count(), 7 + 2);
    let backup = tmp.0.join("backups").join(format!("amr-{NOW}"));
    assert_eq!(node_hashes(&backup.join("nodes")), before);
    let index = index_text();
    for never in ["taxes", ".idx", ".ff", "Visited", "host-1.test"] {
        assert!(!index.contains(never), "{never} is in index.sqlite");
    }
    assert_eq!(store.schema_version(), Some(2));
    assert_eq!(
        migration_notice(&store, NOW + 1),
        Some(CleanupNotice {
            cleaned: 1_310,
            backup_ms: NOW,
            undo_until_ms: NOW + 30 * DAY,
        })
    );
    assert_eq!(
        migrate_profile(&store, NOW + 2),
        Ok(MigrateOutcome::NotNeeded)
    );
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 9, "7 facts and 2 rollups");

    // AC-8: Undo.
    assert_eq!(undo_profile_migration(&store, NOW + 3), Ok(true));
    assert_eq!(node_hashes(&nodes), before, "byte for byte");
    assert_eq!(store.nodes_from(FILES_ROLLUP_SOURCE).len(), 0);
    assert_eq!(store.nodes_from(HISTORY_ROLLUP_SOURCE).len(), 0);
    assert_eq!(
        migrate_profile(&store, NOW + 4),
        Ok(MigrateOutcome::NotNeeded)
    );
    assert_eq!(store.node_file_count(), 1_317);
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 7, "grant lines stay hidden");
    assert_eq!(migration_notice(&store, NOW + 5), None);
    assert_eq!(undo_profile_migration(&store, NOW + 6), Ok(false));
    let record = fs::read_to_string(store.root().join("migration.json")).unwrap();
    assert!(
        record.contains("\"migration_undone\": 1791374400003"),
        "{record}"
    );
}

/// Locked: the cleanup waits and touches nothing. A chat line with a URL is
/// cleaned and the user's own path kept. A backup past 30 days is deleted.
#[test]
fn cleanup_waits_for_unlock_drops_a_url_line_and_prunes_old_backups() {
    let tmp = Tmp::new("locked");
    let store = tmp.store();
    store
        .remember_unchecked(
            &draft(
                "scope-aaaaaaaaaaaa",
                "scope:system_state",
                "System on 2026-11-01: disk C: is 16% used",
                Sensitivity::Personal,
            ),
            &Profile::default(),
        )
        .unwrap();
    store
        .remember_unchecked(
            &draft(
                "fact-url",
                "chat:t1#1",
                "Reads https://example.test/a",
                Sensitivity::Plain,
            ),
            &Profile::default(),
        )
        .unwrap();
    store
        .remember(&draft(
            "fact-mods",
            "user",
            "Keep my mod list at D:\\Mods\\list.txt",
            Sensitivity::Plain,
        ))
        .unwrap();
    fs::write(store.root().join("README.md"), "amr_schema: 1\n").unwrap();
    let old = tmp
        .0
        .join("backups")
        .join(format!("amr-{}", NOW - 31 * DAY));
    fs::create_dir_all(&old).unwrap();

    let locked = AmrStore::at(store.root());
    match migrate_profile(&locked, NOW) {
        Ok(MigrateOutcome::Locked(why)) => assert_eq!(why, "private memory is locked"),
        other => panic!("{other:?}"),
    }
    assert_eq!(store.node_file_count(), 3);
    assert_eq!(store.schema_version(), Some(1));
    assert!(!old.exists(), "a backup past 30 days is deleted");
    assert!(!tmp.0.join("backups").join(format!("amr-{NOW}")).exists());

    assert_eq!(
        migrate_profile(&store, NOW),
        Ok(MigrateOutcome::Done {
            cleaned: 2,
            rollups: 0,
            backup_ms: Some(NOW),
        })
    );
    assert!(!store.has_node("fact-url"));
    assert!(store.has_node("fact-mods"));
}

fn game(name: &str, hours: u64, days_ago: u64) -> crate::steam::SteamGame {
    crate::steam::SteamGame {
        app_id: 1,
        name: name.into(),
        last_played: if days_ago == u64::MAX {
            0
        } else {
            (NOW - days_ago * DAY) / 1000
        },
        playtime_min: hours * 60,
    }
}

/// Library playtime: the three most played games of the last year become
/// "Plays <title>" games facts, without the hours, so more play never
/// rewrites a slot; a short, a long-unplayed and a never-played game stay out.
#[test]
fn library_rollup_names_the_most_played_recent_games_without_hours() {
    let games = [
        game("Hades", 40, 3),
        game("Dota 2", 900, 20),
        game("Stardew Valley", 9, 1),
        game("Portal 2", 60, 400),
        game("Celeste", 12, 30),
        game("Factorio", 300, u64::MAX),
        game("Hades", 40, 3),
        game("Balatro", 25, 2),
    ];
    let lines: Vec<(String, Category)> = library_rollup(&games, NOW)
        .into_iter()
        .map(|f| (f.line, f.category))
        .collect();
    assert_eq!(
        lines,
        vec![
            ("Plays Dota 2".to_string(), Category::Games),
            ("Plays Hades".to_string(), Category::Games),
            ("Plays Balatro".to_string(), Category::Games),
        ]
    );
    assert_eq!(library_rollup(&[game("Celeste", 12, 30)], NOW).len(), 1);
    assert_eq!(library_rollup(&[], NOW), Vec::new());
}

/// Reaction tone (card 0.123 S4): the three surest `tone:*` beliefs at or
/// above the suggest bar become How to help lines, liked or missed by the
/// side they lean to, in tone-table order. Two votes (confidence 0.43) stay
/// out, as do other areas and unknown tags.
#[test]
fn reactions_rollup_turns_sure_tone_beliefs_into_how_to_help_lines() {
    use crate::learn::{Beliefs, Subject};
    let votes = |pairs: &[(&str, bool, usize)]| {
        let mut b = Beliefs::default();
        for (key, yes, n) in pairs {
            let key = Subject::parse(key).unwrap();
            for _ in 0..*n {
                b.vote(&key, *yes, NOW, "signals");
            }
        }
        b
    };
    let lines = |b: &Beliefs| -> Vec<(String, Category)> {
        reactions_rollup(b.iter(), NOW)
            .into_iter()
            .map(|f| (f.line, f.category))
            .collect()
    };
    let beliefs = votes(&[
        ("tone:clarity", false, 6),
        ("tone:fun", true, 5),
        ("tone:code", true, 4),
        ("tone:long", false, 3),
        ("tone:short", true, 2),
        ("trait:topic/3f9c", true, 9),
        ("tone:sparkle", true, 9),
    ]);
    assert_eq!(
        lines(&beliefs),
        vec![
            (
                "Code-first answers land well".to_string(),
                Category::HowToHelp
            ),
            ("A bit of humor lands well".to_string(), Category::HowToHelp),
            (
                "Answers need to be clearer and plainer".to_string(),
                Category::HowToHelp
            ),
        ]
    );
    assert_eq!(
        lines(&votes(&[("tone:long", false, 3), ("tone:short", true, 2)])),
        vec![(
            "Long write-ups tend to miss".to_string(),
            Category::HowToHelp
        )]
    );
    assert_eq!(lines(&Beliefs::default()), Vec::new());
    assert_eq!(
        SourceLink::parse(REACTIONS_ROLLUP_SOURCE).label(),
        "from how you reacted to replies"
    );
}

/// AC-10 (the view): USER.md is the facts in use under category headings,
/// after the "Generated from About you" line. A paused fact, a sealed one and
/// a guess an older build left unapproved stay out.
#[test]
fn user_md_view_lists_facts_in_use_under_category_headings() {
    let tmp = Tmp::new("user-md");
    let store = tmp.store();
    remember_line(&store, &line("Plays World of Warcraft", "chat:t1#1"), NOW).unwrap();
    remember_line(&store, &line("Has an RTX 4080", "chat:t1#2"), NOW).unwrap();
    remember_line(&store, &line("Likes roguelikes", "chat:t1#3"), NOW).unwrap();
    let paused = remember_line(&store, &line("Lives near the harbor", "chat:t1#4"), NOW)
        .unwrap()
        .id()
        .to_string();
    pause_node(&store, &paused, true).unwrap();
    store
        .remember(&draft(
            "fact-sealed",
            "chat:t1#5",
            "Keeps a sealed note about the clinic",
            Sensitivity::Personal,
        ))
        .unwrap();
    let mut guess = draft("fact-guess", "chat:t1#6", "Prefers tea", Sensitivity::Plain);
    guess.tags = vec![PROPOSED_TAG.into()];
    store.remember(&guess).unwrap();
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 6);
    assert_eq!(
        user_md_view(&rows),
        "Generated from About you. Change a fact on Personal; edits here are replaced.\n\n\
         # User\n\n\
         ## Games\n\n- Plays World of Warcraft\n\n\
         ## Hardware\n\n- Has an RTX 4080\n\n\
         ## About you\n\n- Likes roguelikes\n"
    );
    assert_eq!(
        user_md_view(&[]),
        "Generated from About you. Change a fact on Personal; edits here are replaced.\n\n# User\n\nNothing learned yet.\n"
    );
}

#[test]
fn profile_admit_and_user_md_view_reject_chitchat_commands_and_soul_prompts() {
    let chat = "chat:t1#9";
    let rejected = [
        ("lol", Reject::Chitchat),
        ("haha", Reject::Chitchat),
        ("sup girl", Reject::Chitchat),
        ("hey baby girl", Reject::Chitchat),
        ("sooo how are you", Reject::Chitchat),
        ("its all good", Reject::Chitchat),
        ("same just living the dream", Reject::Chitchat),
        ("look there", Reject::Chitchat),
        ("Run the shell command dir", Reject::ImperativeCommand),
        (
            "QA check: reply with just the word ok.",
            Reject::ImperativeCommand,
        ),
        ("generate 5 pics", Reject::ImperativeCommand),
        ("generate the images", Reject::ImperativeCommand),
        (
            "Don't just plan — drive the desktop now with computer-use. Summarize when done.",
            Reject::ImperativeCommand,
        ),
        ("Use your look_at_screen tool", Reject::ImperativeCommand),
        ("read the card", Reject::ImperativeCommand),
        ("continue working that card", Reject::ImperativeCommand),
        ("you stopped again keep going", Reject::ImperativeCommand),
        ("how do I clear the cache in my browser", Reject::Question),
        ("what time is it?", Reject::Question),
    ];
    for (body, expected) in rejected {
        assert_eq!(admit_as(chat, body), Err(expected), "{body:?}");
    }

    // Boundary check: even if legacy polluted rows exist, user_md_view keeps SOUL directives
    // and raw chat/command noise out of USER.md.
    let tmp = Tmp::new("boundary");
    let store = tmp.store();
    store
        .remember_unchecked(
            &draft(
                "fact-soul-leak",
                "chat:t1#1",
                "- Tone: playful. Light jokes, still helpful.",
                Sensitivity::Plain,
            ),
            &Profile::default(),
        )
        .unwrap();
    store
        .remember_unchecked(
            &draft("fact-noise", "chat:t1#2", "sup girl", Sensitivity::Plain),
            &Profile::default(),
        )
        .unwrap();
    store
        .remember_unchecked(
            &draft(
                "fact-cmd",
                "chat:t1#3",
                "QA check: reply with just the word ok.",
                Sensitivity::Plain,
            ),
            &Profile::default(),
        )
        .unwrap();
    remember_line(&store, &line("Prefers dark theme", "chat:t1#4"), NOW).unwrap();
    let (rows, _) = memory_rows(&store);
    let view = user_md_view(&rows);
    assert!(view.contains("Prefers dark theme"), "{view}");
    assert!(!view.contains("Tone: playful"), "{view}");
    assert!(!view.contains("sup girl"), "{view}");
    assert!(!view.contains("QA check"), "{view}");
}
