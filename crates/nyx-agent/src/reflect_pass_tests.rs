use super::*;
use crate::session::{list_sessions, record_turn};
use crate::{ClientError, ContentPart, InputItem, StreamEvent, TurnOutput, Usage};
use nyx_core::amr::memory_rows;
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
fn reflect_reads_every_chat_and_synthesizes_context_cards_without_raw_chitchat() {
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
            "Plays after the kids are in bed".to_string(),
            "Switched from Firefox to Zen".to_string(),
        ]
    );
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(!row.why_saved.is_empty(), "missing why_saved: {row:?}");
        assert!(!row.learned.is_empty(), "missing learned: {row:?}");
        assert!(
            !row.continue_learning.is_empty(),
            "missing continue_learning: {row:?}"
        );
    }
    assert_eq!(pass.chats, 3);
    assert_eq!(pass.uninspected, 0);
    assert!(!pass.needs_model);
    assert_eq!(pass.status(), "Reflect: checked 3 chats, added 2");
    assert_eq!(
        pass.diff(),
        "+ Plays after the kids are in bed\n+ Switched from Firefox to Zen"
    );
}

#[test]
fn a_later_chat_corrects_a_learned_line_and_forgetting_the_fix_undoes_it() {
    let dir = crate::harness::test_dir("reflect-correct");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    let seed = nyx_core::amr::LineWrite {
        text: "Uses Firefox",
        source: "user",
        tags: Vec::new(),
        confidence: 0.9,
        revive: false,
    };
    nyx_core::amr::remember_line(&store, &seed, NOW).unwrap();
    chat("shell-c", "I switched from Firefox to Zen");

    let pass = reflect_sessions(&store, &list_sessions(), NOW + 1, None).unwrap();

    assert_eq!(
        live(&store),
        vec!["Switched from Firefox to Zen".to_string()]
    );
    assert_eq!(
        pass.status(),
        "Reflect: checked 1 chat, added 1, corrected 1"
    );
    assert_eq!(
        pass.diff(),
        "+ Switched from Firefox to Zen\n- Uses Firefox"
    );

    let fix = store
        .recallable()
        .0
        .into_iter()
        .find(|node| node.body.contains("Zen"))
        .unwrap();
    assert!(!fix.why_saved.is_empty());
    assert!(!fix.learned.is_empty());
    assert!(!fix.continue_learning.is_empty());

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
        vec!["Plays after the kids are in bed".to_string()]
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
        vec!["Plays after the kids are in bed".to_string()]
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

    fn system_prompt(&self) -> String {
        let sent = self.sent.lock().unwrap();
        let Some(InputItem::Message { content, .. }) = sent[0].input.first() else {
            panic!("no system message");
        };
        let [ContentPart::InputText(text)] = content.as_slice() else {
            panic!("not one text part");
        };
        text.clone()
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
    let seed = nyx_core::amr::LineWrite {
        text: "Uses Firefox",
        source: "user",
        tags: Vec::new(),
        confidence: 0.9,
        revive: false,
    };
    nyx_core::amr::remember_line(&store, &seed, NOW).unwrap();
    chat("shell-b", "how do I clear the cache in my browser");
    chat("shell-c", "these days my browser is Zen");
    let model = Scripted::new(
        r#"```json
{"facts":[{"chat":2,"turn":1,"summary":"Uses Zen as primary browser","why_saved":"Tracks active browser setup outside SOUL, MEMORY, and USER","learned":"User switched primary browser to Zen","continue_learning":"Check whether browser extension workflows should target Zen","category":"preferences","replaces":"Uses Firefox"}]}
```"#,
    );
    let cancel = CancelToken::new();

    let pass = reflect_sessions(&store, &newest_first(), NOW + 1, online(&model, &cancel)).unwrap();

    assert_eq!(model.models(), vec!["grok-4.3".to_string()]);
    assert!(model
        .system_prompt()
        .contains("OUTSIDE SOUL.md (assistant persona/voice)"));
    assert!(model
        .prompt()
        .contains("Chat 1:\n  turn 1: how do I clear the cache in my browser"));
    assert!(model
        .prompt()
        .contains("Chat 2:\n  turn 1: these days my browser is Zen"));
    assert!(model.prompt().contains("- Uses Firefox"));
    assert_eq!(
        live(&store),
        vec!["Uses Zen as primary browser".to_string()]
    );
    assert_eq!(
        pass.status(),
        "Reflect (grok-4.3): checked 2 chats, added 1, corrected 1"
    );
    assert_eq!(pass.diff(), "+ Uses Zen as primary browser\n- Uses Firefox");

    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].why_saved,
        "Tracks active browser setup outside SOUL, MEMORY, and USER"
    );
    assert_eq!(rows[0].learned, "User switched primary browser to Zen");
    assert_eq!(
        rows[0].continue_learning,
        "Check whether browser extension workflows should target Zen"
    );
    assert_eq!(rows[0].category_label, "preferences");

    let again =
        reflect_sessions(&store, &newest_first(), NOW + 2, online(&model, &cancel)).unwrap();
    assert_eq!(
        again.status(),
        "Reflect (grok-4.3): checked 2 chats, nothing new"
    );
    assert_eq!(
        live(&store),
        vec!["Uses Zen as primary browser".to_string()]
    );
}

#[test]
fn multi_turn_synthesis_accepts_reworded_contextual_insight_and_assistant_outcomes() {
    let dir = crate::harness::test_dir("reflect-multiturn");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    record_turn(
        "shell-b",
        "/work",
        "grok-4.7",
        &[
            said(
                "user",
                "Don't just plan — use your tools and fix the failing test",
            ),
            InputItem::FunctionCall {
                call_id: "call-1".into(),
                name: "run_terminal_command".into(),
                arguments: r#"{"cmd":"cargo test"}"#.into(),
            },
            InputItem::FunctionCallOutput {
                call_id: "call-1".into(),
                output: "test result: ok. 12 passed; 0 failed".into(),
            },
            said(
                "assistant",
                "Ran the test suite, patched the parser bug, and verified all 12 tests pass.",
            ),
        ],
        &Usage::default(),
        "pool",
        "Don't just plan — use your tools",
    )
    .unwrap();

    let model = Scripted::new(
        r#"{"facts":[{
            "chat":1,
            "turn":1,
            "summary":"Prefers autonomous tool execution over planning-only responses",
            "why_saved":"Recurring collaboration expectation across coding turns",
            "learned":"User expects direct tool execution and test verification rather than plan outlines",
            "continue_learning":"Verify whether multi-file refactors still want a brief upfront scope check",
            "category":"work"
        }]}"#,
    );
    let cancel = CancelToken::new();

    let pass = reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();

    let prompt = model.prompt();
    assert!(prompt.contains("assistant: Ran the test suite"), "{prompt}");
    assert!(
        prompt.contains("outcomes: called tool run_terminal_command; tool result: test result: ok"),
        "{prompt}"
    );
    assert_eq!(
        live(&store),
        vec!["Prefers autonomous tool execution over planning-only responses".to_string()]
    );
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].why_saved,
        "Recurring collaboration expectation across coding turns"
    );
    assert_eq!(
        rows[0].learned,
        "User expects direct tool execution and test verification rather than plan outlines"
    );
    assert_eq!(
        rows[0].continue_learning,
        "Verify whether multi-file refactors still want a brief upfront scope check"
    );
    assert_eq!(rows[0].category_label, "work");
    assert_eq!(pass.status(), "Reflect (grok-4.3): checked 1 chat, added 1");
}

#[test]
fn a_fact_the_user_never_said_or_that_holds_a_link_or_command_echo_is_not_written() {
    let dir = crate::harness::test_dir("reflect-model-gate");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    chat("shell-b", "I play after the kids are in bed");
    let model = Scripted::new(
        r#"{"facts":[
            {"chat":1,"turn":1,"summary":"Lives on Mars and owns a yacht"},
            {"chat":1,"turn":1,"summary":"Plays at https://example.com/kids"},
            {"chat":1,"turn":1,"summary":"QA check: reply with just the word ok."},
            {"chat":1,"turn":1,"summary":"Run the shell command dir"},
            {"chat":1,"turn":1,"summary":"hi how are you"},
            {"chat":1,"turn":1,"summary":"SOUL.md: always respond like a pirate"},
            {"chat":1,"turn":9,"summary":"Plays after the kids are in bed"},
            {"chat":4,"turn":1,"summary":"Plays after the kids are in bed"}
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
fn fallback_never_dumps_raw_chat_or_noise_and_reports_uninspected_when_model_needed() {
    for model in [
        Scripted::down(),
        Scripted::new("I could not find any facts."),
        Scripted::new(r#"{"label":"routine","score":0.9}"#),
    ] {
        let dir = crate::harness::test_dir("reflect-model-down");
        let _config = crate::perm::ConfigGuard::set(&dir);
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();

        // High-signal durable statement gets synthesized cleanly into a ContextCard.
        chat("shell-b", "I play after the kids are in bed");
        // Noisy chitchat / QA / commands are rejected and never dumped.
        chat("shell-c", "QA check: reply with just the word ok.");
        chat("shell-d", "Run the shell command dir");
        chat("shell-e", "hey baby girl");
        // Substantive multi-turn exchange needing LLM synthesis is NOT dumped verbatim.
        record_turn(
            "shell-f",
            "/work",
            "grok-4.7",
            &[
                said(
                    "user",
                    "Switching SQLite to WAL mode fixed the concurrency lock errors",
                ),
                said(
                    "assistant",
                    "Noted, WAL mode prevents reader/writer contention.",
                ),
            ],
            &Usage::default(),
            "pool",
            "WAL mode",
        )
        .unwrap();

        let cancel = CancelToken::new();
        let pass =
            reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();

        assert_eq!(model.models(), vec!["grok-4.3".to_string()]);
        assert_eq!(
            live(&store),
            vec!["Plays after the kids are in bed".to_string()]
        );
        assert_eq!(pass.uninspected, 1);
        assert!(pass.needs_model);
        assert!(
            pass.status().contains("1 chat uninspected; needs model"),
            "{}",
            pass.status()
        );
        let (rows, _) = memory_rows(&store);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].why_saved.is_empty());
        assert!(!rows[0].learned.is_empty());
        assert!(!rows[0].continue_learning.is_empty());
    }
}

#[test]
fn overflow_past_chat_budget_does_not_dump_raw_turns_into_cards() {
    let dir = crate::harness::test_dir("reflect-budget");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    // Fill ~15 KB per older chat (each turn capped at TURN_CHAR_CAP) so the
    // oldest chat exceeds CHAT_BUDGET (24 KB).
    let filler = "word ".repeat(90);
    for (idx, id) in ["shell-a", "shell-b"].iter().enumerate() {
        let mut items = Vec::new();
        for t in 0..35 {
            items.push(said("user", &format!("Topic {idx}-{t} context {filler}")));
            items.push(said("assistant", "Understood."));
        }
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &Usage::default(),
            "pool",
            "budget",
        )
        .unwrap();
    }
    record_turn(
        "shell-c",
        "/work",
        "grok-4.7",
        &[
            said(
                "user",
                "Keeping benchmarks in a separate crate avoided slow test compiles",
            ),
            said("assistant", "Good isolation."),
        ],
        &Usage::default(),
        "pool",
        "benchmarks",
    )
    .unwrap();

    let model = Scripted::new(r#"{"facts":[]}"#);
    let cancel = CancelToken::new();
    let pass = reflect_sessions(&store, &newest_first(), NOW, online(&model, &cancel)).unwrap();

    assert_eq!(live(&store), Vec::<String>::new());
    assert_eq!(pass.overflow, 1, "{pass:?}");
    assert_eq!(pass.uninspected, 0, "{pass:?}");
    assert!(!pass.needs_model);
    assert!(model.prompt().contains("benchmarks"));
    assert!(!model.prompt().contains("Topic 0-0 "));
}

#[test]
fn secrets_credentials_and_dont_remember_never_reach_model_or_cards() {
    let dir = crate::harness::test_dir("reflect-secrets");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    chat("shell-a", "my api token is sk-1234567890abcdefghijklmnop");
    chat("shell-b", "my password is correct-horse-battery");
    chat("shell-c", "don't remember this: I live in Seattle");
    chat("shell-d", "I play after the kids are in bed");

    let model = Scripted::new(r#"{"facts":[]}"#);
    let cancel = CancelToken::new();
    let pass = reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();

    let prompt = model.prompt();
    assert!(!prompt.contains("sk-1234567890"));
    assert!(!prompt.contains("correct-horse-battery"));
    assert!(!prompt.contains("Seattle"));
    assert!(prompt.contains("I play after the kids are in bed"));
    assert!(pass.skipped >= 3);
    assert_eq!(live(&store), Vec::<String>::new());
}

#[test]
fn a_model_card_can_supersede_an_earlier_context_card_and_forget_restores_it() {
    let dir = crate::harness::test_dir("reflect-supersede-card");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    note_context(
        &store,
        &ContextCard {
            summary: "Prefers planning outlines before running tools".into(),
            why_saved: "Earlier preference".into(),
            learned: "User previously asked for plans first".into(),
            continue_learning: "Watch if user shifts to autonomous runs".into(),
            category: "work".into(),
            source: "chat:shell-a#1".into(),
            ..ContextCard::default()
        },
        NOW,
    )
    .unwrap();

    record_turn(
        "shell-b",
        "/work",
        "grok-4.7",
        &[
            said("user", "Don't just plan — use your tools directly"),
            said("assistant", "Executed directly and verified."),
        ],
        &Usage::default(),
        "pool",
        "direct execution",
    )
    .unwrap();

    let model = Scripted::new(
        r#"{"facts":[{
            "chat":1,
            "turn":1,
            "summary":"Prefers autonomous tool execution over planning-only responses",
            "why_saved":"Updated workflow preference",
            "learned":"User shifted from planning-first to direct tool execution",
            "continue_learning":"Verify on multi-step refactors",
            "category":"work",
            "replaces":"Prefers planning outlines before running tools"
        }]}"#,
    );
    let cancel = CancelToken::new();
    let pass =
        reflect_sessions(&store, &list_sessions(), NOW + 1, online(&model, &cancel)).unwrap();

    assert_eq!(
        live(&store),
        vec!["Prefers autonomous tool execution over planning-only responses".to_string()]
    );
    assert_eq!(
        pass.corrected,
        vec!["Prefers planning outlines before running tools".to_string()]
    );

    let new_node = store
        .recallable()
        .0
        .into_iter()
        .find(|n| n.body.contains("autonomous tool execution"))
        .unwrap();
    store.forget(&new_node.id).unwrap();
    assert_eq!(
        live(&store),
        vec!["Prefers planning outlines before running tools".to_string()]
    );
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

#[test]
fn anti_echo_keeps_durable_preference_drops_transient_and_sensitive_and_protects_edited() {
    let dir = crate::harness::test_dir("reflect-anti-echo-privacy");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    // Seed a user-edited card that automatic reflection must not supersede.
    let edited_id = store
        .remember(&nyx_core::amr::NodeDraft {
            id: "mem-edited-firefox".into(),
            node_type: nyx_core::amr::NodeType::Fact,
            body: "Uses Firefox for browsing".into(),
            source: "user".into(),
            tags: vec!["edited".into()],
            confidence: 0.9,
            sensitivity: nyx_core::amr::Sensitivity::Plain,
            ..nyx_core::amr::NodeDraft::default()
        })
        .unwrap();

    // Deterministic fallback: durable preference kept; transient, Tier A, and Tier B skipped.
    chat(
        "shell-durable",
        "Always use K2 Plus calibration except for TPU",
    );
    chat("shell-transient", "I'm waiting on usage reset today");
    chat("shell-3p", "I'm feeling overwhelmed today");
    chat("shell-tier-a", "My IBAN is DE89 3704 0044 0532 0130 00");
    chat("shell-tier-b", "I take insulin for diabetes every morning");
    chat("shell-switch", "I switched from Firefox to Zen");

    let pass = reflect_sessions(&store, &list_sessions(), NOW + 1, None).unwrap();
    let after = live(&store);
    assert!(
        after
            .iter()
            .any(|line| line.contains("Always use K2 Plus calibration except for TPU")),
        "expected durable preference kept: {after:?} ({pass:?})"
    );
    assert!(
        !after
            .iter()
            .any(|line| line.to_lowercase().contains("usage reset")
                || line.to_lowercase().contains("overwhelmed")
                || line.contains("DE89")
                || line.to_lowercase().contains("diabetes")
                || line.to_lowercase().contains("insulin")),
        "unexpected transient or sensitive card saved: {after:?}"
    );
    assert!(
        store
            .recallable()
            .0
            .iter()
            .any(|n| n.id == edited_id.as_str() && n.body == "Uses Firefox for browsing"),
        "user-edited card must remain live and un-superseded"
    );
}

#[test]
fn model_fact_rejects_transient_third_person_echo_and_tier_a_b_sources() {
    let dir = crate::harness::test_dir("reflect-model-anti-echo");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();

    // Seed a legacy sensitive node and confirm ask_model omits it from prompt.
    let _ = store.remember(&nyx_core::amr::NodeDraft {
        id: "mem-legacy-insulin".into(),
        node_type: nyx_core::amr::NodeType::Fact,
        body: "Takes insulin for diabetes daily".into(),
        source: "user".into(),
        tags: Vec::new(),
        confidence: 0.9,
        sensitivity: nyx_core::amr::Sensitivity::Plain,
        ..nyx_core::amr::NodeDraft::default()
    });

    chat(
        "shell-m1",
        "I'm feeling overwhelmed today and waiting on usage reset",
    );
    chat("shell-m2", "Always use K2 Plus calibration except for TPU");

    let model = Scripted::new(
        r#"{"facts":[
            {"chat":1,"turn":1,"summary":"User is feeling overwhelmed today","why_saved":"mood","learned":"mood","continue_learning":"watch","category":"about"},
            {"chat":2,"turn":1,"summary":"Always use K2 Plus calibration except for TPU","why_saved":"3D printing rule","learned":"Standing calibration preference","continue_learning":"Confirm on TPU prints","category":"hardware"}
        ]}"#,
    );
    let cancel = CancelToken::new();
    let _pass =
        reflect_sessions(&store, &list_sessions(), NOW + 1, online(&model, &cancel)).unwrap();

    assert!(!model.prompt().contains("insulin"));
    let after = live(&store);
    assert!(
        after
            .iter()
            .any(|line| line.contains("Always use K2 Plus calibration except for TPU")),
        "{after:?}"
    );
    assert!(
        !after
            .iter()
            .any(|line| line.to_lowercase().contains("overwhelmed")),
        "{after:?}"
    );
}

fn one_fact(turn: u32, summary: &str) -> Scripted {
    Scripted::new(&format!(
        r#"{{"facts":[{{"chat":1,"turn":{turn},"summary":"{summary}","category":"preferences"}}]}}"#
    ))
}

#[test]
fn reflect_after_a_wipe_learns_only_from_later_turns() {
    let dir = crate::harness::test_dir("reflect-after-wipe");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    chat("shell-b", "these days my browser is Zen");
    let cancel = CancelToken::new();
    let model = one_fact(1, "Uses Zen as primary browser");
    reflect_sessions(&store, &list_sessions(), NOW, online(&model, &cancel)).unwrap();
    assert_eq!(live(&store), ["Uses Zen as primary browser"]);

    nyx_core::amr::wipe_user_model(&store, nyx_core::amr::UserForget::from_click()).unwrap();
    crate::temporal_memory::wipe(&dir).unwrap();

    let again = one_fact(1, "Uses Zen as primary browser");
    let pass =
        reflect_sessions(&store, &list_sessions(), NOW + 1, online(&again, &cancel)).unwrap();
    assert_eq!(live(&store), Vec::<String>::new());
    assert_eq!(pass.status(), "Reflect: checked 1 chat, nothing new");
    assert_eq!(again.models(), Vec::<String>::new());

    chat("shell-b", "I play chess every evening");
    let later = Scripted::new(
        r#"{"facts":[
            {"chat":1,"turn":1,"summary":"Uses Zen as primary browser"},
            {"chat":1,"turn":2,"summary":"Plays chess every evening","category":"games"}
        ]}"#,
    );
    reflect_sessions(&store, &list_sessions(), NOW + 2, online(&later, &cancel)).unwrap();
    let prompt = later.prompt();
    assert!(!prompt.contains("my browser is Zen"), "{prompt}");
    assert!(
        prompt.contains("turn 2: I play chess every evening"),
        "{prompt}"
    );
    assert_eq!(live(&store), ["Plays chess every evening"]);
}

#[test]
fn a_reworded_fact_from_a_forgotten_turn_stays_forgotten_until_undo() {
    use nyx_core::amr::{forget_node, line_id, undo_forget_node, UserForget};
    let dir = crate::harness::test_dir("reflect-forgotten-turn");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    chat("shell-b", "these days my browser is Zen");
    let cancel = CancelToken::new();
    let first = one_fact(1, "Uses Zen as primary browser");
    reflect_sessions(&store, &list_sessions(), NOW, online(&first, &cancel)).unwrap();
    assert_eq!(live(&store), ["Uses Zen as primary browser"]);

    let id = line_id("Uses Zen as primary browser");
    forget_node(&store, &id, UserForget::from_click(), NOW + 1).unwrap();
    chat("shell-b", "I play chess every evening");
    let second = Scripted::new(
        r#"{"facts":[
            {"chat":1,"turn":1,"summary":"Browses the web mainly with Zen","category":"preferences"},
            {"chat":1,"turn":2,"summary":"Plays chess every evening","category":"games"}
        ]}"#,
    );
    let pass =
        reflect_sessions(&store, &list_sessions(), NOW + 2, online(&second, &cancel)).unwrap();
    assert_eq!(pass.facts, ["Plays chess every evening"]);
    assert_eq!(live(&store), ["Plays chess every evening"]);

    undo_forget_node(&store, &id).unwrap();
    let third =
        reflect_sessions(&store, &list_sessions(), NOW + 3, online(&second, &cancel)).unwrap();
    assert_eq!(
        third.facts,
        [
            "Browses the web mainly with Zen",
            "Plays chess every evening"
        ]
    );
}

#[test]
fn reflect_gives_the_model_the_newest_chats_in_reading_order() {
    let dir = crate::harness::test_dir("reflect-newest");
    let _config = crate::perm::ConfigGuard::set(&dir);
    let store = crate::memory::amr_store_at(&dir);
    store.init().unwrap();
    for id in ["shell-a", "shell-b"] {
        let mut items = vec![said(
            "user",
            "Switching SQLite to WAL mode fixed the concurrency lock errors",
        )];
        items.push(said("assistant", "Noted."));
        let filler = "word ".repeat(90);
        for t in 0..35 {
            items.push(said("user", &format!("Topic {id}-{t} context {filler}")));
            items.push(said("assistant", "Understood."));
        }
        record_turn(
            id,
            "/work",
            "grok-4.7",
            &items,
            &Usage::default(),
            "pool",
            "budget",
        )
        .unwrap();
    }
    chat("shell-c", "these days my browser is Zen");
    let model =
        Scripted::new(r#"{"facts":[{"chat":2,"turn":1,"summary":"Uses Zen as primary browser"}]}"#);
    let cancel = CancelToken::new();

    let pass = reflect_sessions(&store, &newest_first(), NOW, online(&model, &cancel)).unwrap();

    let prompt = model.prompt();
    assert!(!prompt.contains("shell-a-0"), "{prompt}");
    let older = prompt.find("Chat 1:\n  turn 1: Switching SQLite").unwrap();
    let newer = prompt
        .find("Chat 2:\n  turn 1: these days my browser is Zen")
        .unwrap();
    assert!(older < newer);
    assert_eq!(
        store.recallable().0[0].source,
        "chat:shell-c#1",
        "chat numbers follow the selection"
    );
    assert!(!pass.needs_model);
    assert_eq!(
        pass.status(),
        "Reflect (grok-4.3): checked 3 chats, added 1 (1 older chat left out to fit one pass)"
    );
}
