use super::*;
use crate::gate::{Gate, PermMode};
use crate::tools::{dispatch, ToolCtx, ToolOutput};

fn call(dir: &Path, session: &str, name: &str, args: Value) -> ToolOutput {
    let stop = || false;
    let ctx = ToolCtx {
        workspace: dir,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some(session),
    };
    dispatch(&ctx, name, &args.to_string())
}

fn ok(dir: &Path, name: &str, args: Value) -> String {
    let out = call(dir, "temporal-test-chat", name, args);
    assert!(!out.failed, "{name}: {}", out.text);
    out.text
}

#[test]
fn chat_remembers_forgets_reads_pulse_and_sets_followups() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);

    let saved: Value = serde_json::from_str(&ok(
        dir,
        "remember",
        json!({"content": "The user grows orchids"}),
    ))
    .unwrap();
    let id = saved["saved"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        saved["saved"]["source_message_ids_json"],
        r#"["chat:temporal-test-chat"]"#
    );
    assert!(ok(dir, "recall_memory", json!({"query": "orchids"})).contains(&id));
    assert!(crate::memory::first_turn_injection(dir, "orchids")
        .unwrap()
        .contains("The user grows orchids"));

    let now = nyx_core::now_ms();
    let pulse = json!([
        {"id":"p1","kind":"suggestion","title":"Release checklist ready","body":"Three items remain","createdAt":now,"status":"unread"},
        {"id":"p2","kind":"suggestion","title":"Dismissed item","createdAt":now,"status":"dismissed"},
        {"id":"p3","kind":"suggestion","title":"Held item","createdAt":now,"status":"unread","held":true}
    ])
    .to_string();
    std::fs::write(dir.join("updates.json"), &pulse).unwrap();
    let read = ok(dir, "pulse_read", json!({}));
    assert!(read.contains("Release checklist ready"), "{read}");
    assert!(!read.contains("Dismissed item"), "{read}");
    assert!(!read.contains("Held item"), "{read}");
    assert_eq!(
        std::fs::read_to_string(dir.join("updates.json")).unwrap(),
        pulse
    );

    let follow: Value = serde_json::from_str(&ok(
        dir,
        "follow_up",
        json!({"action":"create","text":"Check the release checklist","in_minutes":30}),
    ))
    .unwrap();
    let fid = follow["follow_up"]["id"].as_str().unwrap();
    assert!(ok(dir, "follow_up", json!({"action":"list"})).contains("Check the release checklist"));
    let done: Value =
        serde_json::from_str(&ok(dir, "follow_up", json!({"action":"complete","id":fid}))).unwrap();
    assert_eq!(done["follow_up"]["status"], "done");

    std::fs::write(
        dir.join("memory/MEMORY.md"),
        "# Memory\n- The user grows orchids\n- The user plays chess\n",
    )
    .unwrap();
    let forgotten: Value = serde_json::from_str(&ok(dir, "forget", json!({"memory":id}))).unwrap();
    assert_eq!(forgotten["forgotten"], 2);
    assert_eq!(
        std::fs::read_to_string(dir.join("memory/MEMORY.md")).unwrap(),
        "# Memory\n- The user plays chess\n"
    );
    assert!(
        !ok(dir, "recall_memory", json!({"query":"orchids"})).contains("The user grows orchids")
    );
}

#[test]
fn memory_tools_are_offered_eagerly_in_both_registry_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let _guard = crate::perm::ConfigGuard::set(tmp.path());
    let gate = Gate {
        mode: PermMode::Auto,
        readonly_session: false,
        attended: true,
        desktop: false,
    };
    for enabled in [true, false] {
        crate::tools::registry::set_enabled_for_tests(Some(enabled));
        let tools = crate::tools::schemas_for(&gate);
        let ranked = crate::tools::rank::rank_and_cap(
            tools,
            &crate::tools::rank::RankCtx {
                cap: 5,
                ..Default::default()
            },
        );
        for name in NAMES {
            let count = ranked.kept.iter().filter(|t| t["name"] == *name).count();
            assert_eq!(count, 1, "{name}, deferred={enabled}");
        }
        let readonly = crate::tools::schemas_for(&Gate {
            readonly_session: true,
            ..gate
        });
        let names: Vec<&str> = readonly.iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&"pulse_read"));
        assert!(names.contains(&"recall_memory"));
        assert!(!names.contains(&"remember"));
        assert!(!names.contains(&"forget"));
    }
    crate::tools::registry::set_enabled_for_tests(None);
}

#[test]
fn background_reflection_preserves_events_and_respects_forgetting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let now = parse_time("2026-04-10T09:00:00Z").unwrap() as u64;
    let exchanges = vec![
        Exchange {
            turn: 1,
            user: "I prefer green tea".into(),
            assistant: String::new(),
            outcomes: vec![],
            safe: true,
        },
        Exchange {
            turn: 2,
            user: "I am visiting the library today".into(),
            assistant: String::new(),
            outcomes: vec![],
            safe: true,
        },
    ];
    let mut output = crate::dialogue_reflect::DialogueReflectOutput::default();
    output.temporal_memories.push(ReflectedMemory {
        content: "The user is visiting the library".into(),
        aspect_type: "fact".into(),
        source_turns: vec![2],
        ..Default::default()
    });
    reflect(dir, "chat-one", &exchanges, &output, now).unwrap();
    let store = Store::at(dir);
    let memories = store.query(&Query::default(), now as i64).unwrap();
    let event = memories
        .iter()
        .find(|m| m.content == "The user is visiting the library")
        .unwrap();
    assert_eq!(event.aspect_type, Aspect::Event);
    assert_eq!(event.valid_to, Some(parse_time("2026-04-11").unwrap()));
    assert_eq!(event.source_message_ids_json, r#"["chat:chat-one#2"]"#);
    assert!(
        memories.iter().any(|m| m.content == "Prefers green tea."),
        "{memories:?}"
    );
    assert_eq!(
        store.local_drafts().unwrap()[0].content,
        "Draft preparation: The user is visiting the library"
    );

    store.forget("Prefers green tea").unwrap();
    reflect(dir, "chat-one", &exchanges, &output, now + 1).unwrap();
    let later = vec![Exchange {
        turn: 1,
        user: "I prefer green tea".into(),
        assistant: String::new(),
        outcomes: vec![],
        safe: true,
    }];
    reflect(
        dir,
        "chat-two",
        &later,
        &crate::dialogue_reflect::DialogueReflectOutput::default(),
        now + 2,
    )
    .unwrap();
    let remaining: Vec<String> = store
        .query(&Query::default(), now as i64 + 3)
        .unwrap()
        .into_iter()
        .map(|m| m.content)
        .collect();
    assert_eq!(remaining, vec!["The user is visiting the library"]);
}

#[test]
fn scratch_and_background_calls_cannot_change_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    let scratch = call(
        dir,
        "shell-scratch-test",
        "remember",
        json!({"content":"The user plays chess"}),
    );
    assert!(scratch.failed);
    let mut ctx = SelfCtx::new(dir);
    ctx.origin = crate::harness::Origin::Proactive;
    assert!(run(&ctx, "remember", &json!({"content":"The user plays chess"})).is_err());
    assert!(!Store::at(dir).exists());

    std::fs::write(dir.join("app.json"), r#"{"memory_writes":false}"#).unwrap();
    let off = call(
        dir,
        "temporal-test-chat",
        "remember",
        json!({"content":"The user plays chess"}),
    );
    assert!(off.failed);
    assert!(!Store::at(dir).exists());
}
