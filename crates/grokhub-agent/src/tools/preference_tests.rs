use std::fs;
use std::path::PathBuf;

use super::*;

const NOW: u64 = 1_791_374_400_000;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "grokhub-pref-tool-{label}-{}-{n}",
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

fn here(session: &str) -> Here<'_> {
    Here {
        session,
        can_ask: true,
        scratch: false,
        now_ms: NOW,
    }
}

fn never(_: &TaskKind) -> bool {
    false
}

const UNSURE_HOW: &str = r#"{"op":"unsure","kind":"tidy-downloads","doing":"tidy your Downloads folder","unsure":"how"}"#;

#[test]
fn a_new_how_case_ends_on_one_plain_question() {
    let tmp = Tmp::new("new");
    let store = tmp.store();
    let out = run_with(&here("pref-new"), &store, &never, UNSURE_HOW);
    assert!(!out.failed);
    assert_eq!(out.text, "Asked them. Stop here and wait for their answer.");
    assert_eq!(
        take_pause("pref-new").as_deref(),
        Some("I was going to tidy your Downloads folder, but I'm not sure how you want me to handle it — want to tell me?")
    );
    assert_eq!(take_pause("pref-new"), None);
}

#[test]
fn a_new_whether_case_asks_whether() {
    let tmp = Tmp::new("whether");
    let store = tmp.store();
    let args =
        r#"{"op":"unsure","kind":"empty-trash","doing":"empty the Trash","unsure":"whether"}"#;
    run_with(&here("pref-whether"), &store, &never, args);
    assert_eq!(
        take_pause("pref-whether").as_deref(),
        Some("Not sure you'd want me to empty the Trash at all — do you want me to?")
    );
}

#[test]
fn nobody_to_answer_never_asks() {
    let tmp = Tmp::new("away");
    let store = tmp.store();
    let away = Here {
        can_ask: false,
        ..here("pref-away")
    };
    let out = run_with(&away, &store, &never, UNSURE_HOW);
    assert!(out.failed);
    assert_eq!(
        out.text,
        "Not asked: nobody can answer right now. Leave tidy your Downloads folder undone and name it in one line of your report."
    );
    assert_eq!(take_pause("pref-away"), None);
}

#[test]
fn the_answer_is_saved_and_then_followed_without_asking() {
    let tmp = Tmp::new("answer");
    let store = tmp.store();
    let answer = r#"{"op":"answer","kind":"tidy-downloads","doing":"tidy your Downloads folder","answer":"how","how":"only installers older than a month"}"#;
    let out = run_with(&here("pref-answer"), &store, &never, answer);
    assert_eq!(out.text, "Saved. Carry on with tidy your Downloads folder.");
    let out = run_with(&here("pref-answer"), &store, &never, UNSURE_HOW);
    assert_eq!(
        out.text,
        "Known: they want it done this way: only installers older than a month"
    );
    assert_eq!(take_pause("pref-answer"), None);
}

#[test]
fn a_stored_no_skips_without_asking() {
    let tmp = Tmp::new("no");
    let store = tmp.store();
    let no = r#"{"op":"answer","kind":"empty-trash","doing":"empty the Trash","answer":"no"}"#;
    run_with(&here("pref-no"), &store, &never, no);
    let ask =
        r#"{"op":"unsure","kind":"empty-trash","doing":"empty the Trash","unsure":"whether"}"#;
    let out = run_with(&here("pref-no"), &store, &never, ask);
    assert_eq!(
        out.text,
        "Known: they don't want this. Skip it and don't ask about it."
    );
    assert_eq!(take_pause("pref-no"), None);
}

#[test]
fn a_stored_yes_does_not_settle_how() {
    let tmp = Tmp::new("yes");
    let store = tmp.store();
    let yes = r#"{"op":"answer","kind":"tidy-downloads","doing":"tidy your Downloads folder","answer":"yes"}"#;
    run_with(&here("pref-yes"), &store, &never, yes);
    let out = run_with(&here("pref-yes"), &store, &never, UNSURE_HOW);
    assert_eq!(out.text, "Asked them. Stop here and wait for their answer.");
    assert!(take_pause("pref-yes").is_some());
}

#[test]
fn a_kind_done_before_runs_without_asking() {
    let tmp = Tmp::new("skill");
    let store = tmp.store();
    let has_skill = |k: &TaskKind| k.as_str() == "tidy-downloads";
    let out = run_with(&here("pref-skill"), &store, &has_skill, UNSURE_HOW);
    assert_eq!(out.text, "Known: go ahead and tidy your Downloads folder.");
    assert_eq!(take_pause("pref-skill"), None);
}

#[test]
fn nothing_is_learned_in_a_scratch_chat_or_with_writes_off() {
    let answer = r#"{"op":"answer","kind":"empty-trash","doing":"empty the Trash","answer":"yes"}"#;
    let off =
        "Not saved: learning from chats is off here. Carry on with empty the Trash this once.";
    let tmp = Tmp::new("scratch");
    let store = tmp.store();
    let scratch = Here {
        scratch: true,
        ..here("pref-scratch")
    };
    assert_eq!(run_with(&scratch, &store, &never, answer).text, off);
    assert!(task_entries(&store, &TaskKind::parse("empty-trash").unwrap()).is_empty());
    let tmp = Tmp::new("writes-off");
    let mut store = tmp.store();
    store.set_memory_writes(false);
    let out = run_with(&here("pref-off"), &store, &never, answer);
    assert!(!out.failed);
    assert_eq!(out.text, off);
}

#[test]
fn a_secret_is_never_saved() {
    let tmp = Tmp::new("secret");
    let store = tmp.store();
    let answer = r#"{"op":"answer","kind":"log-in","doing":"log in to the router","answer":"how","how":"use password hunter2"}"#;
    let out = run_with(&here("pref-secret"), &store, &never, answer);
    assert_eq!(
        out.text,
        "Not saved: that answer holds something never kept, like a password. Carry on with log in to the router this once."
    );
    assert!(task_entries(&store, &TaskKind::parse("log-in").unwrap()).is_empty());
}

#[test]
fn bad_arguments_are_refused() {
    let tmp = Tmp::new("bad");
    let store = tmp.store();
    let cases = [
        (
            r#"{"op":"unsure","kind":"tidy downloads","doing":"x","unsure":"how"}"#,
            "kind must be a short slug of letters, digits and dashes, like tidy-downloads.",
        ),
        (
            r#"{"op":"unsure","kind":"tidy","doing":"","unsure":"how"}"#,
            "Say in doing what you were going to do.",
        ),
        (
            r#"{"op":"unsure","kind":"tidy","doing":"tidy","unsure":"maybe"}"#,
            "unsure must be how or whether.",
        ),
        (
            r#"{"op":"answer","kind":"tidy","doing":"tidy","answer":"how"}"#,
            "Put their words in how.",
        ),
        (
            r#"{"op":"forget","kind":"tidy","doing":"tidy"}"#,
            "op must be unsure or answer.",
        ),
    ];
    for (args, want) in cases {
        let out = run_with(&here("pref-bad"), &store, &never, args);
        assert!(out.failed, "{args}");
        assert_eq!(out.text, want);
    }
    assert_eq!(take_pause("pref-bad"), None);
}
