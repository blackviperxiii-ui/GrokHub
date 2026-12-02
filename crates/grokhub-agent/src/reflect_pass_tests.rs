use super::*;
use crate::session::{list_sessions, record_turn};
use crate::{ContentPart, InputItem, Usage};

const NOW: u64 = 1_791_374_400_000;

fn said(role: &str, text: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn chat(id: &str, ask: &str) {
    record_turn(
        id,
        "/work",
        "grok-4.7",
        &[said("user", ask), said("assistant", "Okay.")],
        &Usage::default(),
        "pool",
        ask,
    )
    .unwrap();
}

fn live(store: &AmrStore) -> Vec<String> {
    let mut lines: Vec<String> = store
        .recallable()
        .0
        .iter()
        .map(|node| node.body.trim().to_string())
        .collect();
    lines.sort();
    lines
}

/// The newest-first order History hands Reflect.
fn newest_first() -> Vec<SessionInfo> {
    let mut all = list_sessions();
    all.sort_by_key(|info| match info.id.as_str() {
        "shell-c" => 0,
        "shell-b" => 1,
        _ => 2,
    });
    all
}

#[test]
fn reflect_reads_every_chat_not_only_the_last_one() {
    let dir = crate::harness::test_dir("reflect-every-chat");
    let _config = crate::perm::ConfigGuard::set(&dir);
    chat("shell-b", "I play after the kids are in bed");
    chat("shell-c", "I switched from Firefox to Zen");
    chat("shell-a", "hi how are you");
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    let pass = reflect_sessions(&store, &newest_first(), NOW).unwrap();

    assert_eq!(
        live(&store),
        vec![
            "I play after the kids are in bed".to_string(),
            "I switched from Firefox to Zen".to_string(),
        ]
    );
    let mut personal: Vec<String> = grokhub_core::amr::memory_rows(&store)
        .0
        .into_iter()
        .map(|row| row.text)
        .collect();
    personal.sort();
    assert_eq!(
        personal,
        vec![
            "I play after the kids are in bed".to_string(),
            "I switched from Firefox to Zen".to_string(),
        ],
        "Personal's rows show what Reflect wrote"
    );
    assert_eq!(pass.chats, 3);
    assert_eq!(pass.status(), "Reflect: checked 3 chats, added 2");
    assert_eq!(
        pass.diff(),
        "+ I play after the kids are in bed\n+ I switched from Firefox to Zen"
    );
}

#[test]
fn a_later_chat_corrects_a_learned_line_and_forgetting_the_fix_undoes_it() {
    let dir = crate::harness::test_dir("reflect-correct");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    let seed = grokhub_core::amr::LineWrite {
        text: "Uses Firefox",
        source: "user",
        tags: Vec::new(),
        confidence: 0.9,
        revive: false,
    };
    grokhub_core::amr::remember_line(&store, &seed, NOW).unwrap();
    chat("shell-c", "I switched from Firefox to Zen");

    let pass = reflect_sessions(&store, &list_sessions(), NOW + 1).unwrap();

    assert_eq!(
        live(&store),
        vec!["I switched from Firefox to Zen".to_string()]
    );
    assert_eq!(
        pass.status(),
        "Reflect: checked 1 chat, added 1, corrected 1"
    );
    assert_eq!(
        pass.diff(),
        "+ I switched from Firefox to Zen\n- Uses Firefox"
    );

    let fix = store
        .recallable()
        .0
        .into_iter()
        .find(|node| node.body.contains("Zen"))
        .unwrap();
    store.forget(&fix.id).unwrap();
    assert_eq!(live(&store), vec!["Uses Firefox".to_string()]);

    let again = reflect_sessions(&store, &list_sessions(), NOW + 2).unwrap();
    assert_eq!(live(&store), vec!["Uses Firefox".to_string()]);
    assert_eq!(again.status(), "Reflect: checked 1 chat, nothing new");
}

#[test]
fn a_second_reflect_adds_nothing_and_says_so() {
    let dir = crate::harness::test_dir("reflect-twice");
    let _config = crate::perm::ConfigGuard::set(&dir);
    chat("shell-b", "I play after the kids are in bed");
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    reflect_sessions(&store, &list_sessions(), NOW).unwrap();
    let files = store.node_file_count();
    let edges = store.edges().unwrap().len();
    let second = reflect_sessions(&store, &list_sessions(), NOW + 1).unwrap();

    assert_eq!(second.status(), "Reflect: checked 1 chat, nothing new");
    assert_eq!(second.diff(), "");
    assert_eq!(store.node_file_count(), files);
    assert_eq!(store.edges().unwrap().len(), edges);
    assert_eq!(
        live(&store),
        vec!["I play after the kids are in bed".to_string()]
    );
}

#[test]
fn a_scratch_chat_is_skipped_and_the_others_still_run() {
    let dir = crate::harness::test_dir("reflect-scratch");
    let _config = crate::perm::ConfigGuard::set(&dir);
    chat("shell-scratch-a-b", "I live on Mars");
    chat("shell-b", "I play after the kids are in bed");
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    let pass = reflect_sessions(&store, &list_sessions(), NOW).unwrap();

    assert_eq!(
        live(&store),
        vec!["I play after the kids are in bed".to_string()]
    );
    assert_eq!(pass.chats, 1);
    assert_eq!(pass.status(), "Reflect: checked 1 chat, added 1");
}

#[test]
fn links_paths_and_questions_are_not_learned() {
    let dir = crate::harness::test_dir("reflect-gate");
    let _config = crate::perm::ConfigGuard::set(&dir);
    chat("shell-a", "I keep my notes at https://example.com/notes");
    chat("shell-b", "my config lives in /home/user/.config/app");
    chat("shell-c", "/reflect");
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    let pass = reflect_sessions(&store, &list_sessions(), NOW).unwrap();

    assert_eq!(live(&store), Vec::<String>::new());
    assert_eq!(pass.status(), "Reflect: checked 3 chats, nothing new");
}

#[test]
fn no_saved_chat_says_there_is_nothing_to_read() {
    let dir = crate::harness::test_dir("reflect-none");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    let pass = reflect_sessions(&store, &[], NOW).unwrap();

    assert_eq!(pass.status(), "Reflect: no saved chats to read yet");
    assert_eq!(pass.diff(), "");
}
