use std::fs;
use std::path::PathBuf;

use super::super::{edit_node, forget_node, personal_export, UserForget};
use super::*;

const NOW: u64 = 1_791_374_400_000;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grokhub-taskpref-{label}-{}-{n}",
            std::process::id()
        ));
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

fn kind(slug: &str) -> TaskKind {
    TaskKind::parse(slug).unwrap()
}

fn entry(slug: &str, answer: Answer) -> Entry {
    Entry {
        kind: kind(slug),
        answer,
        id: "mem-x".into(),
    }
}

#[test]
fn kind_is_a_short_slug() {
    assert_eq!(kind("Tidy-Downloads").as_str(), "tidy-downloads");
    assert_eq!(TaskKind::parse("tidy downloads"), None);
    assert_eq!(TaskKind::parse("-tidy"), None);
    assert_eq!(TaskKind::parse(""), None);
    assert_eq!(TaskKind::parse(&"a".repeat(49)), None);
    assert_eq!(TaskKind::parse("desk-cleanup-every-friday"), None);
}

#[test]
fn decide_done_before_runs() {
    assert_eq!(decide(Unsure::Whether, None, true), Next::Run { how: None });
    assert_eq!(decide(Unsure::How, None, true), Next::Run { how: None });
}

#[test]
fn decide_how_answer_runs_with_it() {
    let e = entry(
        "tidy-downloads",
        Answer::How("only files older than 30 days".into()),
    );
    for unsure in [Unsure::How, Unsure::Whether] {
        assert_eq!(
            decide(unsure, Some(&e), false),
            Next::Run {
                how: Some("only files older than 30 days".into())
            }
        );
    }
}

#[test]
fn decide_yes_runs_a_whether_but_not_a_how() {
    let e = entry("empty-trash", Answer::Yes);
    assert_eq!(
        decide(Unsure::Whether, Some(&e), false),
        Next::Run { how: None }
    );
    assert_eq!(decide(Unsure::How, Some(&e), false), Next::Ask(Unsure::How));
}

#[test]
fn decide_no_skips_without_asking() {
    let e = entry("empty-trash", Answer::No);
    assert_eq!(decide(Unsure::Whether, Some(&e), false), Next::Skip);
    assert_eq!(decide(Unsure::How, Some(&e), true), Next::Skip);
}

#[test]
fn decide_new_case_asks_the_question_it_has() {
    assert_eq!(decide(Unsure::How, None, false), Next::Ask(Unsure::How));
    assert_eq!(
        decide(Unsure::Whether, None, false),
        Next::Ask(Unsure::Whether)
    );
}

#[test]
fn question_how_literal() {
    assert_eq!(
        question(Unsure::How, "tidy your Downloads folder"),
        "I was going to tidy your Downloads folder, but I'm not sure how you want me to handle it — want to tell me?"
    );
}

#[test]
fn question_whether_literal() {
    assert_eq!(
        question(Unsure::Whether, "empty the Trash"),
        "Not sure you'd want me to empty the Trash at all — do you want me to?"
    );
}

#[test]
fn is_question_knows_both_and_nothing_else() {
    assert!(is_question(
        "I was going to tidy your Downloads folder, but I'm not sure how you want me to handle it — want to tell me?\n"
    ));
    assert!(is_question(
        "Done the rest.\n\nNot sure you'd want me to empty the Trash at all — do you want me to?"
    ));
    assert!(!is_question("Want me to empty the Trash?"));
    assert!(!is_question("Emptied the Trash."));
}

#[test]
fn save_then_entries_round_trip() {
    let tmp = Tmp::new("round");
    let store = tmp.store();
    let k = kind("rename-screenshots");
    let id = save(
        &store,
        &k,
        "rename screenshots",
        Answer::How("date first, then app name".into()),
        "chat:conv-7",
        NOW,
    )
    .unwrap();
    let got = entries(&store, &k);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, id);
    assert_eq!(
        got[0].answer,
        Answer::How("date first, then app name".into())
    );
    let (nodes, _) = store.recallable();
    let node = nodes.iter().find(|n| n.id == id).unwrap();
    assert_eq!(
        node.body.trim(),
        "When I rename screenshots: date first, then app name"
    );
    assert_eq!(
        node.tags,
        vec!["task-pref", "pref-rename-screenshots", "how", "explicit"]
    );
    assert_eq!(node.source, "chat:conv-7");
    assert_eq!(node.node_type, NodeType::MindPrior);
    assert!(entries(&store, &kind("tidy-downloads")).is_empty());
}

#[test]
fn second_answer_supersedes_first() {
    let tmp = Tmp::new("supersede");
    let store = tmp.store();
    let k = kind("empty-trash");
    save(&store, &k, "empty the Trash", Answer::Yes, "chat:c1", NOW).unwrap();
    save(
        &store,
        &k,
        "empty the Trash",
        Answer::No,
        "chat:c2",
        NOW + 1000,
    )
    .unwrap();
    let got = entries(&store, &k);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].answer, Answer::No);
    assert_eq!(decide(Unsure::Whether, got.first(), false), Next::Skip);
}

#[test]
fn forget_brings_question_back_and_undo_removes_it() {
    let tmp = Tmp::new("forget");
    let store = tmp.store();
    let k = kind("empty-trash");
    let id = save(&store, &k, "empty the Trash", Answer::Yes, "chat:c1", NOW).unwrap();
    forget_node(&store, &id, UserForget::from_click(), NOW + 1000).unwrap();
    let got = entries(&store, &k);
    assert_eq!(
        decide(Unsure::Whether, got.first(), false),
        Next::Ask(Unsure::Whether)
    );
    store.revive(&id).unwrap();
    let got = entries(&store, &k);
    assert_eq!(
        decide(Unsure::Whether, got.first(), false),
        Next::Run { how: None }
    );
}

#[test]
fn edit_keeps_task_tags_and_is_followed_as_written() {
    let tmp = Tmp::new("edit");
    let store = tmp.store();
    let k = kind("tidy-downloads");
    let id = save(
        &store,
        &k,
        "tidy your Downloads folder",
        Answer::How("everything older than a week".into()),
        "chat:c1",
        NOW,
    )
    .unwrap();
    edit_node(&store, &id, "Only installers, never documents", NOW + 1000).unwrap();
    let got = entries(&store, &k);
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].answer,
        Answer::How("Only installers, never documents".into())
    );
}

#[test]
fn answer_shows_on_personal_export_under_how_you_like_things_done() {
    let tmp = Tmp::new("export");
    let store = tmp.store();
    save(
        &store,
        &kind("rename-screenshots"),
        "rename screenshots",
        Answer::How("date first, then app name".into()),
        "chat:conv-7",
        NOW,
    )
    .unwrap();
    let text = personal_export(&store, NOW);
    let section = text.split("## How you like things done").nth(1).unwrap();
    assert!(section.contains("When I rename screenshots: date first, then app name"));
}

#[test]
fn save_refused_when_writes_off() {
    let tmp = Tmp::new("off");
    let mut store = tmp.store();
    store.set_memory_writes(false);
    let got = save(
        &store,
        &kind("empty-trash"),
        "empty the Trash",
        Answer::Yes,
        "chat:c1",
        NOW,
    );
    assert_eq!(got, Err(SaveError::Store(AmrError::WritesOff)));
}

#[test]
fn save_refused_in_scratch() {
    let tmp = Tmp::new("scratch");
    let mut store = tmp.store();
    store.set_scratch(true);
    let got = save(
        &store,
        &kind("empty-trash"),
        "empty the Trash",
        Answer::No,
        "chat:c1",
        NOW,
    );
    assert_eq!(got, Err(SaveError::Store(AmrError::Scratch)));
}

#[test]
fn save_refuses_a_secret() {
    let tmp = Tmp::new("secret");
    let store = tmp.store();
    let got = save(
        &store,
        &kind("log-in"),
        "log in to the router",
        Answer::How("use password hunter2".into()),
        "chat:c1",
        NOW,
    );
    assert!(matches!(got, Err(SaveError::Unsafe(_))));
    assert!(entries(&store, &kind("log-in")).is_empty());
}
