//! "About you" redesign, slice B: aliases, the category boost, nicknames,
//! corrections by another name, and recall that the reply used.

use std::fs;
use std::path::PathBuf;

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
        let path =
            std::env::temp_dir().join(format!("grokhub-recall-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }

    fn store(&self) -> AmrStore {
        let store = AmrStore::at(self.0.join("amr"));
        store.init().unwrap();
        store
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn line(text: &str) -> LineWrite<'_> {
    LineWrite {
        text,
        source: "user",
        tags: Vec::new(),
        confidence: 0.7,
        revive: false,
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| w.to_string()).collect()
}

fn recall(store: &AmrStore, list: &[&str]) -> Vec<String> {
    let opts = RecallOpts {
        now_ms: NOW,
        half_life_secs: 0.0,
        cap: 10,
        meaning: None,
    };
    store
        .recall_hybrid(&words(list), &opts)
        .into_iter()
        .map(|h| h.line)
        .collect()
}

fn file(store: &AmrStore, id: &str) -> String {
    fs::read_to_string(store.root().join("nodes").join(format!("{id}.md"))).unwrap()
}

/// Aliases land in frontmatter at write time (and only when set), the body
/// stays the plain line, and word search finds the fact by them.
#[test]
fn aliases_are_written_at_write_time_and_word_search_finds_them() {
    let tmp = Tmp::new("aliases");
    let store = tmp.store();
    let wow = remember_line(&store, &line("Plays World of Warcraft"), NOW).unwrap();
    let gpu = remember_line(&store, &line("Has an RTX 4080"), NOW).unwrap();
    let rogue = remember_line(&store, &line("Likes roguelikes"), NOW).unwrap();
    let md = file(&store, wow.id());
    assert!(md.contains("category: games\n"), "{md}");
    assert!(
        md.contains("aliases: [wow]\n---\nPlays World of Warcraft\n"),
        "{md}"
    );
    let md = file(&store, gpu.id());
    assert!(md.contains("category: hardware\n"), "{md}");
    assert!(md.contains("aliases: [gpu, \"graphics card\"]\n"), "{md}");
    let md = file(&store, rogue.id());
    assert!(!md.contains("aliases:"), "{md}");
    assert!(!md.contains("category:"), "{md}");
    assert_eq!(
        recall(&store, &["wow"]),
        words(&["Plays World of Warcraft"])
    );
    assert_eq!(recall(&store, &["gpu"]), words(&["Has an RTX 4080"]));
    // The on-disk index carries them too.
    let index = store.rebuild_index().unwrap();
    assert_eq!(index.search("gpu").unwrap(), vec![gpu.id().to_string()]);
}

/// A file from before aliases (no `aliases:`, no `category:`) still parses,
/// and recall finds it by the table's names.
#[test]
fn an_older_file_without_aliases_is_found_by_the_table() {
    let tmp = Tmp::new("v1");
    let store = tmp.store();
    fs::write(
        store.root().join("nodes").join("fact-v1.md"),
        "---\nid: fact-v1\ntype: fact\ncreated: 2026-10-01T00:00:00Z\nupdated: 2026-10-01T00:00:00Z\nsource: user\nconfidence: 0.9\ntags: []\n---\nPlays World of Warcraft\n",
    )
    .unwrap();
    let node = store.live_node("fact-v1").unwrap();
    assert_eq!(node.profile, Profile::default());
    assert_eq!(node.category(), Category::Games);
    assert_eq!(
        recall(&store, &["wow"]),
        words(&["Plays World of Warcraft"])
    );
}

/// The category boost: a turn that names a game ranks the games fact above
/// a generic fact that shares more of its words.
#[test]
fn a_games_fact_ranks_above_a_generic_one_when_the_turn_names_a_game() {
    let tmp = Tmp::new("boost");
    let store = tmp.store();
    remember_line(&store, &line("Reads new release notes tonight"), NOW).unwrap();
    remember_line(&store, &line("Plays World of Warcraft"), NOW).unwrap();
    remember_line(&store, &line("Has an RTX 4080"), NOW).unwrap();
    assert_eq!(
        recall(&store, &["anything", "new", "wow", "tonight"]),
        words(&["Plays World of Warcraft", "Reads new release notes tonight"])
    );
    // No game named: the generic fact is the only match.
    assert_eq!(
        recall(&store, &["anything", "new", "tonight"]),
        words(&["Reads new release notes tonight"])
    );
}

/// "X is my name for Y": every fact that says Y gets X as an alias, before
/// and after the nickname was said, and the turn that says X finds them.
#[test]
fn a_nickname_becomes_an_alias_of_the_facts_that_name_it() {
    let tmp = Tmp::new("nick");
    let store = tmp.store();
    let before = remember_line(&store, &line("Has a Dell laptop for travel"), NOW).unwrap();
    remember_line(
        &store,
        &line("Bones is my name for my Dell laptop"),
        NOW + 1,
    )
    .unwrap();
    let after = remember_line(&store, &line("Takes the Dell laptop to work"), NOW + 2).unwrap();
    for id in [before.id(), after.id()] {
        let md = file(&store, id);
        assert!(md.contains("aliases: [Bones]\n"), "{md}");
    }
    let found = recall(&store, &["bones"]);
    assert!(
        found.contains(&"Has a Dell laptop for travel".to_string()),
        "{found:?}"
    );
    assert!(
        found.contains(&"Takes the Dell laptop to work".to_string()),
        "{found:?}"
    );
}

/// A correction in other words ("graphics card" for an RTX line) finds the
/// fact through its aliases and supersedes it.
#[test]
fn a_correction_by_another_name_supersedes_the_old_fact() {
    let tmp = Tmp::new("correct");
    let store = tmp.store();
    remember_line(&store, &line("Has an RTX 4080"), NOW).unwrap();
    let chat = ChatLine {
        thread: "t1",
        turn: 2,
        text: "actually, my graphics card is an RX 7900",
    };
    note_chat(&store, &chat, NOW + 1).unwrap();
    assert_eq!(
        recall(&store, &["gpu"]),
        words(&["my graphics card is an RX 7900"])
    );
    let (rows, _) = memory_rows(&store);
    assert!(rows.iter().all(|r| r.text != "Has an RTX 4080"), "{rows:?}");
}

/// A recalled fact the reply used moves `last_seen` and nothing else; one
/// the reply didn't use, or that wasn't recalled, is left alone.
#[test]
fn a_used_recall_moves_last_seen_and_adds_no_evidence() {
    let tmp = Tmp::new("used");
    let store = tmp.store();
    let old = NOW - 100 * DAY;
    let gpu = remember_line(&store, &line("Has an RTX 4080"), old).unwrap();
    let wow = remember_line(&store, &line("Plays World of Warcraft"), old).unwrap();
    let rogue = remember_line(&store, &line("Likes roguelikes"), old).unwrap();
    let before = store.live_node(gpu.id()).unwrap();
    let injected = words(&["Has an RTX 4080", "Plays World of Warcraft"]);
    assert_eq!(
        mark_recall_used(&store, &injected, "Sure, happy to help.", NOW),
        Vec::<String>::new()
    );
    let used = mark_recall_used(
        &store,
        &injected,
        "Your GPU handles it; roguelikes run anywhere.",
        NOW,
    );
    assert_eq!(used, vec![gpu.id().to_string()]);
    let after = store.live_node(gpu.id()).unwrap();
    let now = crate::oauth::unix_ms_to_rfc3339(NOW);
    assert_eq!(after.last_seen(), now);
    assert_eq!(after.profile.evidence(), before.profile.evidence());
    assert_eq!(after.confidence, before.confidence);
    assert_eq!(after.body, before.body);
    for id in [wow.id(), rogue.id()] {
        assert_ne!(store.live_node(id).unwrap().last_seen(), now);
    }
}

/// Seen again is evidence (+0.05, cap 0.95; slice A), being used is not.
#[test]
fn repeated_evidence_still_raises_confidence() {
    let tmp = Tmp::new("evidence");
    let store = tmp.store();
    let first = remember_line(&store, &line("Plays World of Warcraft"), NOW).unwrap();
    remember_line(&store, &line("Plays World of Warcraft"), NOW + 1).unwrap();
    let node = store.live_node(first.id()).unwrap();
    assert_eq!(node.profile.evidence(), 2);
    assert_eq!(node.confidence, 0.75);
    assert_eq!(node.profile.aliases, words(&["wow"]));
}
