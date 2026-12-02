use super::*;
use crate::session::{list_sessions, record_turn};
use crate::{ClientError, ContentPart, InputItem, StreamEvent, TurnOutput, Usage};
use std::sync::Mutex;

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

    let pass = reflect_sessions(&store, &newest_first(), NOW, None).unwrap();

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

    let pass = reflect_sessions(&store, &list_sessions(), NOW + 1, None).unwrap();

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

    let again = reflect_sessions(&store, &list_sessions(), NOW + 2, None).unwrap();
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

    reflect_sessions(&store, &list_sessions(), NOW, None).unwrap();
    let files = store.node_file_count();
    let edges = store.edges().unwrap().len();
    let second = reflect_sessions(&store, &list_sessions(), NOW + 1, None).unwrap();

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

    let pass = reflect_sessions(&store, &list_sessions(), NOW, None).unwrap();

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

    let pass = reflect_sessions(&store, &list_sessions(), NOW, None).unwrap();

    assert_eq!(live(&store), Vec::<String>::new());
    assert_eq!(pass.status(), "Reflect: checked 3 chats, nothing new");
}

#[test]
fn no_saved_chat_says_there_is_nothing_to_read() {
    let dir = crate::harness::test_dir("reflect-none");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    let pass = reflect_sessions(&store, &[], NOW, None).unwrap();

    assert_eq!(pass.status(), "Reflect: no saved chats to read yet");
    assert_eq!(pass.diff(), "");
}

/// A model that answers every call with `reply` and keeps what it was sent.
struct Scripted {
    reply: Result<String, ()>,
    sent: Mutex<Vec<ResponsesRequest>>,
}

impl Scripted {
    fn new(reply: &str) -> Self {
        Self {
            reply: Ok(reply.into()),
            sent: Mutex::new(Vec::new()),
        }
    }

    fn down() -> Self {
        Self {
            reply: Err(()),
            sent: Mutex::new(Vec::new()),
        }
    }

    fn models(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.model.clone())
            .collect()
    }

    fn prompt(&self) -> String {
        let sent = self.sent.lock().unwrap();
        let Some(InputItem::Message { content, .. }) = sent[0].input.last() else {
            panic!("no user message");
        };
        let [ContentPart::InputText(text)] = content.as_slice() else {
            panic!("not one text part");
        };
        text.clone()
    }
}

impl ModelClient for Scripted {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.sent.lock().unwrap().push(req.clone());
        match &self.reply {
            Ok(text) => Ok(TurnOutput {
                text: text.clone(),
                ..TurnOutput::default()
            }),
            Err(()) => Err(ClientError::Transport("down".into())),
        }
    }
}

fn online<'a>(client: &'a Scripted, cancel: &'a CancelToken) -> Option<ReflectModel<'a>> {
    Some(ReflectModel {
        client,
        cancel,
        model: "grok-4.3",
        label: "grok-4.3",
    })
}

#[test]
fn the_model_reads_the_chats_and_its_fix_replaces_the_learned_line() {
    let dir = crate::harness::test_dir("reflect-model");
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
    chat("shell-b", "how do I clear the cache in my browser");
    chat("shell-c", "these days my browser is Zen");
    let model = Scripted::new(
        r#"```json
{"facts":[{"chat":2,"turn":1,"text":"My browser is Zen","replaces":"Uses Firefox"}]}
```"#,
    );
    let cancel = CancelToken::new();

    let pass = reflect_sessions(&store, &newest_first(), NOW + 1, online(&model, &cancel)).unwrap();

    assert_eq!(model.models(), vec!["grok-4.3".to_string()]);
    assert!(model
        .prompt()
        .contains("Chat 1:\n  turn 1: how do I clear the cache in my browser"));
    assert!(model
        .prompt()
        .contains("Chat 2:\n  turn 1: these days my browser is Zen"));
    assert!(model.prompt().contains("- Uses Firefox"));
    assert_eq!(live(&store), vec!["My browser is Zen".to_string()]);
    assert_eq!(
        pass.status(),
        "Reflect (grok-4.3): checked 2 chats, added 1, corrected 1"
    );
    assert_eq!(pass.diff(), "+ My browser is Zen\n- Uses Firefox");

    let again =
        reflect_sessions(&store, &newest_first(), NOW + 2, online(&model, &cancel)).unwrap();
    assert_eq!(
        again.status(),
        "Reflect (grok-4.3): checked 2 chats, nothing new"
    );
    assert_eq!(live(&store), vec!["My browser is Zen".to_string()]);
}

#[test]
fn a_fact_the_user_never_said_or_that_holds_a_link_is_not_written() {
    let dir = crate::harness::test_dir("reflect-model-gate");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    chat("shell-b", "I play after the kids are in bed");
    let model = Scripted::new(
        r#"{"facts":[
            {"chat":1,"turn":1,"text":"Lives on Mars and owns a yacht"},
            {"chat":1,"turn":1,"text":"Plays at https://example.com/kids"},
            {"chat":1,"turn":9,"text":"I play after the kids are in bed"},
            {"chat":4,"turn":1,"text":"I play after the kids are in bed"}
        ]}"#,
    );
    let cancel = CancelToken::new();

    let pass = reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();

    assert_eq!(live(&store), Vec::<String>::new());
    assert_eq!(
        pass.status(),
        "Reflect (grok-4.3): checked 1 chat, nothing new"
    );
}

#[test]
fn with_no_usable_reply_the_rules_read_every_chat() {
    for model in [
        Scripted::down(),
        Scripted::new("I could not find any facts."),
    ] {
        let dir = crate::harness::test_dir("reflect-model-down");
        let _config = crate::perm::ConfigGuard::set(&dir);
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        chat("shell-b", "I play after the kids are in bed");
        let cancel = CancelToken::new();

        let pass =
            reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();

        assert_eq!(model.models(), vec!["grok-4.3".to_string()]);
        assert_eq!(
            live(&store),
            vec!["I play after the kids are in bed".to_string()]
        );
        assert_eq!(pass.status(), "Reflect: checked 1 chat, added 1");
    }
}

#[test]
fn a_scratch_chat_never_reaches_the_model() {
    let dir = crate::harness::test_dir("reflect-model-scratch");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    chat("shell-scratch-a-b", "I live on Mars");
    chat("shell-b", "I play after the kids are in bed");
    let model = Scripted::new(r#"{"facts":[]}"#);
    let cancel = CancelToken::new();

    let pass = reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();

    assert!(!model.prompt().contains("Mars"));
    assert_eq!(pass.chats, 1);
    assert_eq!(live(&store), Vec::<String>::new());
}
