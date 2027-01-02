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
        live: None,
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

fn save_user_turn(session: &str, text: &str) {
    crate::session::record_turn(
        session,
        "/work",
        "test-model",
        &[crate::client::InputItem::Message {
            role: "user".into(),
            content: vec![crate::client::ContentPart::InputText(text.into())],
        }],
        &Default::default(),
        "",
        text,
    )
    .unwrap();
}

#[test]
fn saved_and_active_turns_preserve_the_users_memory_opt_out() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    let session = "opt-out-chat";
    let private = "Don't remember this: I grow orchids";
    save_user_turn(session, private);
    let info = crate::session::load_session(session).unwrap();
    assert!(!crate::reflect_pass::extract_redacted_exchanges(&info).0[0].safe);

    let rejected = call(
        dir,
        session,
        "remember",
        json!({"content":"The user grows orchids"}),
    );
    assert!(rejected.failed);
    assert!(rejected
        .text
        .contains("the user asked not to remember this"));

    {
        let _turn = TurnScope::begin("unsaved-opt-out-chat", private);
        let rejected = call(
            dir,
            "unsaved-opt-out-chat",
            "remember",
            json!({"content":"The user grows orchids"}),
        );
        assert!(rejected.failed);
        assert!(rejected
            .text
            .contains("the user asked not to remember this"));
    }
    {
        let _turn = TurnScope::begin("steered-chat", "I play chess");
        note_steer("steered-chat", "Don't remember this");
        assert!(
            call(
                dir,
                "steered-chat",
                "remember",
                json!({"content":"The user plays chess"})
            )
            .failed
        );
    }
    assert!(Store::at(dir)
        .query(&Query::default(), nyx_core::now_ms() as i64)
        .unwrap()
        .is_empty());

    let _next = TurnScope::begin(session, "Remember that I play chess");
    let saved = call(
        dir,
        session,
        "remember",
        json!({"content":"The user plays chess"}),
    );
    assert!(!saved.failed, "{}", saved.text);
    assert_eq!(
        Store::at(dir)
            .query(&Query::default(), nyx_core::now_ms() as i64)
            .unwrap()[0]
            .content,
        "The user plays chess"
    );
}

#[test]
fn native_background_origins_allow_reads_and_block_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    ok(dir, "remember", json!({"content":"The user grows orchids"}));
    for origin in [
        crate::harness::Origin::Proactive,
        crate::harness::Origin::Automation,
    ] {
        let _origin = crate::harness::OriginScope::enter(origin);
        let _turn = TurnScope::begin("background-origin-chat", "Prepare the next chat");
        for (name, args) in [
            ("remember", json!({"content":"The user plays chess"})),
            ("forget", json!({"memory":"The user grows orchids"})),
            (
                "follow_up",
                json!({"action":"create","text":"Water orchids"}),
            ),
        ] {
            let out = call(dir, "background-origin-chat", name, args);
            assert!(out.failed, "{name}: {}", out.text);
        }
        let read = call(dir, "background-origin-chat", "recall_memory", json!({}));
        assert!(!read.failed, "{}", read.text);
        assert!(read.text.contains("The user grows orchids"));

        // A worker that did not inherit the thread-local origin still sees
        // the active run's origin.
        let ctx = SelfCtx {
            session: Some("background-origin-chat"),
            ..SelfCtx::new(dir)
        };
        let worker = {
            let _other = crate::harness::OriginScope::enter(crate::harness::Origin::User);
            run(&ctx, "remember", &json!({"content":"The user plays chess"}))
        };
        assert!(worker.unwrap_err().contains("Background preparation"));
    }
    let memories = Store::at(dir)
        .query(&Query::default(), nyx_core::now_ms() as i64)
        .unwrap();
    assert_eq!(
        memories
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        vec!["The user grows orchids"]
    );
    assert!(Store::at(dir).followups(true).unwrap().is_empty());
    ok(dir, "remember", json!({"content":"The user plays chess"}));
}

#[test]
fn legacy_memory_ids_survive_deletion_of_earlier_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    std::fs::create_dir_all(dir.join("memory")).unwrap();
    let path = dir.join("memory/MEMORY.md");
    std::fs::write(
        &path,
        "# Memory\n- The user grows orchids\n- The user plays chess\n- The user rides bicycles\n",
    )
    .unwrap();
    let recalled = ok(dir, "recall_memory", json!({}));
    let start = recalled.find('{').unwrap();
    let end = recalled.rfind('}').unwrap();
    let value: Value = serde_json::from_str(&recalled[start..=end]).unwrap();
    let ids: Vec<String> = value["memories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 3);

    ok(dir, "forget", json!({"memory":ids[0]}));
    ok(dir, "forget", json!({"memory":ids[1]}));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# Memory\n- The user rides bicycles\n"
    );
    let stale = call(
        dir,
        "temporal-test-chat",
        "forget",
        json!({"memory":ids[1]}),
    );
    assert!(stale.failed);
    let positional = call(
        dir,
        "temporal-test-chat",
        "forget",
        json!({"memory":"legacy:0:1"}),
    );
    assert!(positional.failed);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# Memory\n- The user rides bicycles\n"
    );
}

#[test]
fn wipe_prevents_pending_chats_from_restoring_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    save_user_turn("pending-wipe-chat", "I prefer green tea");
    let active = TurnScope::begin("active-wipe-chat", "I live in a quiet town");
    assert_eq!(wipe(dir).unwrap(), 0);
    drop(active);
    save_user_turn("active-wipe-chat", "I live in a quiet town");
    save_user_turn("pending-wipe-chat", "I prefer black coffee");

    let now = parse_time("2026-04-10T09:00:00Z").unwrap() as u64;
    for session in ["pending-wipe-chat", "active-wipe-chat"] {
        let info = crate::session::load_session(session).unwrap();
        let (exchanges, _) = crate::reflect_pass::extract_redacted_exchanges(&info);
        reflect(
            dir,
            session,
            &exchanges,
            &crate::dialogue_reflect::DialogueReflectOutput::default(),
            now,
        )
        .unwrap();
    }
    let memories = Store::at(dir).query(&Query::default(), now as i64).unwrap();
    assert_eq!(
        memories
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        vec!["Prefers black coffee."]
    );
}

#[test]
fn tier_a_rejected_even_explicit_and_tier_b_tagged_private_and_excluded_from_ambient() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    let vault = crate::harness::LearnedVault::new(dir);
    let now = parse_time("2026-04-10T09:00:00Z").unwrap() as u64;
    let ctx = crate::self_manage::SelfCtx {
        config_dir: dir,
        now_ms: now,
        session: Some("chat-privacy"),
        origin: crate::harness::Origin::User,
    };

    // Tier A secret rejected even on explicit remember tool call.
    let err = run(
        &ctx,
        "remember",
        &serde_json::json!({ "content": "My IBAN is DE89 3704 0044 0532 0130 00" }),
    )
    .unwrap_err();
    assert!(
        err.to_lowercase().contains("bank detail")
            || err.to_lowercase().contains("national id")
            || err.to_lowercase().contains("secret"),
        "{err}"
    );

    // Tier B auto-save skipped in reflection and local_fact.
    save_user_turn("chat-tier-b", "I take insulin for diabetes every day");
    let info = crate::session::load_session("chat-tier-b").unwrap();
    let (exchanges, _) = crate::reflect_pass::extract_redacted_exchanges(&info);
    reflect(
        dir,
        "chat-tier-b",
        &exchanges,
        &crate::dialogue_reflect::DialogueReflectOutput {
            temporal_memories: vec![ReflectedMemory {
                content: "Takes insulin for diabetes daily".into(),
                aspect_type: "fact".into(),
                topic: "user:health".into(),
                source_turns: vec![1],
                ..Default::default()
            }],
            ..Default::default()
        },
        now,
    )
    .unwrap();
    assert!(Store::at(dir)
        .with_sealer(&vault)
        .query(&Query::default(), now as i64)
        .unwrap()
        .is_empty());

    // Tier B explicit remember succeeds and is tagged private:sensitive.
    let saved = run(
        &ctx,
        "remember",
        &serde_json::json!({ "content": "Attends therapy on Tuesdays" }),
    )
    .unwrap();
    assert!(
        saved.contains(nyx_core::text_quality::PRIVATE_SENSITIVE_TAG),
        "{saved}"
    );
    assert!(saved.contains("\"private_sensitive\":true"), "{saved}");

    // Ambient follow-ups exclude Tier B while explicit chat recall can still answer.
    let store = Store::at(dir).with_sealer(&vault);
    store
        .add_followup(
            "Ask about therapy session",
            Some(now as i64),
            &["chat:chat-privacy#1".into()],
            None,
            now as i64,
        )
        .unwrap();
    assert!(due_followups(dir, now).is_empty());
    // Ordinary keyword match must not inject private:sensitive into the prompt.
    let ambient = injection("therapy tips for focus today");
    assert!(
        ambient
            .iter()
            .all(|line| !line.to_lowercase().contains("therapy")),
        "{ambient:?}"
    );
    // Explicit recall ask may surface the private memory.
    let recalled = injection("What do you remember about my therapy schedule?");
    assert!(
        recalled.iter().any(|line| line.contains("therapy")),
        "{recalled:?}"
    );

    // Explicit memory is not overwritten by automatic reflection with the same topic.
    run(
        &ctx,
        "remember",
        &serde_json::json!({
            "content": "Uses K2 Plus calibration except for TPU",
            "topic": "user:calibration"
        }),
    )
    .unwrap();
    let mut auto = Draft::new("Uses generic slicer defaults", vec!["chat:other#1".into()]);
    auto.topic = Some("user:calibration".into());
    auto.explicit = false;
    let kept = store.remember(auto, (now + 1000) as i64).unwrap().unwrap();
    assert_eq!(kept.content, "Uses K2 Plus calibration except for TPU");
}

/// A Personal card and its temporal copy, written the way reflection does.
fn mirrored_card(dir: &Path, now: u64) -> (nyx_core::amr::AmrStore, String) {
    let exchanges = vec![Exchange {
        turn: 1,
        user: "Actually, give me direct answers first, before the tradeoffs.".into(),
        assistant: String::new(),
        outcomes: vec![],
        safe: true,
    }];
    let mut output = crate::dialogue_reflect::DialogueReflectOutput::default();
    output
        .personal_updates
        .push(crate::dialogue_reflect::PersonalUpdate {
            group: "Likes".into(),
            slot_key: "answer_style".into(),
            summary: "Prefers direct answers first.".into(),
            confidence: 0.85,
        });
    reflect(dir, "mirror-chat", &exchanges, &output, now).unwrap();
    let applied = crate::personal_evolve::apply_personal_updates(
        dir,
        "mirror-chat",
        &output.personal_updates,
        now,
    )
    .unwrap();
    assert_eq!(applied.applied.len(), 1);
    (crate::memory::amr_store_at(dir), applied.applied[0].clone())
}

#[test]
fn a_forgotten_or_paused_card_hides_its_temporal_copy_until_restored() {
    use nyx_core::amr::{forget_node, pause_node, undo_forget_node, UserForget};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = crate::perm::ConfigGuard::set(dir);
    let now = nyx_core::now_ms() - 60_000;
    let (amr, id) = mirrored_card(dir, now);
    let store = Store::at(dir);
    let copy = store
        .query(&Query::default(), now as i64)
        .unwrap()
        .remove(0);
    let mut other = Draft::new("The user grows orchids", vec!["chat:mirror-chat#2".into()]);
    other.aspect = Some(copy.aspect_type);
    store.remember(other, now as i64).unwrap();
    assert_eq!(Store::at(dir).consolidate(now as i64).unwrap(), 1);
    let shown = || {
        let injected =
            crate::memory::first_turn_injection(dir, "direct answers").unwrap_or_default();
        let recalled = ok(dir, "recall_memory", json!({"query": "direct answers"}));
        let history = ok(dir, "recall_memory", json!({"include_history": true}));
        assert!(history.contains("The user grows orchids"), "{history}");
        [injected, recalled, history].map(|text| text.contains("Prefers direct answers first"))
    };
    assert_eq!(shown(), [true; 3]);

    forget_node(&amr, &id, UserForget::from_click(), now).unwrap();
    assert_eq!(shown(), [false; 3]);
    undo_forget_node(&amr, &id).unwrap();
    assert_eq!(shown(), [true; 3]);

    pause_node(&amr, &id, true).unwrap();
    assert_eq!(shown(), [false; 3]);
    pause_node(&amr, &id, false).unwrap();
    assert_eq!(shown(), [true; 3]);
}
