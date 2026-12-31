//! Spike-5a acceptance tests for the user model (core side).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::hub_sync::{build_hub_snapshot, HubMemoryFile};

const NOW: u64 = 1_791_374_400_000;

struct Tmp(PathBuf);

impl Tmp {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("grokhub-umodel-{label}-{}-{n}", std::process::id()));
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

/// A line an older build proposed and left waiting for an approve. Nothing
/// writes these any more; they can still be on disk.
fn legacy_proposed(store: &AmrStore, text: &str, source: &str, now_ms: u64) -> String {
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let draft = NodeDraft {
        id: line_id(text),
        node_type: user_model_type(text),
        created: stamp.clone(),
        updated: stamp,
        source: source.into(),
        confidence: 0.4,
        tags: vec![PROPOSED_TAG.into()],
        body: format!("{text}\n"),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    store
        .remember_unchecked(&draft, &Profile::default())
        .unwrap()
        .as_str()
        .to_string()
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

fn chat(text: &str, turn: u32) -> ChatLine<'_> {
    ChatLine {
        thread: "t-standup",
        turn,
        text,
    }
}

/// Every file under `nodes/`, as text.
fn node_texts(store: &AmrStore) -> Vec<String> {
    let Ok(read) = fs::read_dir(store.root().join("nodes")) else {
        return Vec::new();
    };
    read.flatten()
        .map(|e| fs::read_to_string(e.path()).unwrap())
        .collect()
}

#[test]
fn old_nodes_parse_and_new_fields_round_trip() {
    let old = "---\nid: pref-a\ntype: preference\ncreated: 2026-10-06T00:00:00Z\nupdated: 2026-10-06T00:00:00Z\nsource: user\nconfidence: 0.5\ntags: []\n---\nTabs.\n";
    let node = Node::from_markdown(old).unwrap();
    assert_eq!(node.consent_ref, "");
    assert_eq!(node.sensitivity, Sensitivity::Plain);
    assert_eq!(node.to_markdown(), old);
    let new = "---\nid: prior-x\ntype: mind_prior\ncreated: 2026-10-06T00:00:00Z\nupdated: 2026-10-06T00:00:00Z\nsource: scope:g-1\nconfidence: 0.6\ntags: []\nconsent_ref: g-1\nsensitivity: personal\n---\nAsk first.\n";
    let node = Node::from_markdown(new).unwrap();
    assert_eq!(node.node_type, NodeType::MindPrior);
    assert_eq!(node.consent_ref, "g-1");
    assert_eq!(node.sensitivity, Sensitivity::Personal);
    assert_eq!(node.to_markdown(), new);
    for (raw, ty) in [
        ("routine", NodeType::Routine),
        ("need", NodeType::Need),
        ("mind_prior", NodeType::MindPrior),
    ] {
        assert_eq!(NodeType::parse(raw).unwrap(), ty);
        assert_eq!(ty.as_str(), raw);
    }
}

#[test]
fn correction_supersedes_and_recall_returns_the_fix() {
    let tmp = Tmp::new("correct");
    let store = tmp.store();
    let first = note_chat(&store, &chat("My standup is at 9", 1), NOW).unwrap();
    let Noted::New(old_id) = first else {
        panic!("{first:?}")
    };
    assert_eq!(store.recall("standup")[0].line, "My standup is at 9");
    let fixed = note_chat(&store, &chat("my standup is 9:30, not 9", 2), NOW + 1).unwrap();
    let Noted::New(new_id) = fixed else {
        panic!("{fixed:?}")
    };
    let hits = store.recall("standup");
    assert_eq!(
        hits,
        vec![NodeHit {
            id: new_id.clone(),
            line: "my standup is 9:30".into()
        }]
    );
    assert_eq!(
        MemoryEngine::recall(&store, "standup"),
        vec![format!("amr:{new_id}: my standup is 9:30")]
    );
    assert_eq!(
        store.edges().unwrap(),
        vec![Edge {
            from: new_id.clone(),
            to: old_id.clone(),
            rel: EdgeRel::Supersedes
        }]
    );
    assert!(store.superseded_ids().contains(&old_id));
    let (nodes, _) = store.recallable();
    let fix = nodes.iter().find(|n| n.id == new_id).unwrap();
    assert_eq!(fix.node_type, NodeType::Routine);
    assert_eq!(fix.source, "chat:t-standup#2");
    assert_eq!(fix.tags, vec!["correction".to_string()]);
    let (rows, _) = memory_rows(&store);
    let row = rows.iter().find(|r| r.id == new_id).unwrap();
    assert_eq!(row.beside, vec!["My standup is at 9".to_string()]);
    assert!(row.line().contains("· corrects: My standup is at 9"));
    assert_eq!(
        row.source,
        SourceLink::Chat {
            thread: "t-standup".into(),
            turn: Some(2)
        }
    );
    assert_eq!(row.updated, crate::oauth::unix_ms_to_rfc3339(NOW + 1));
}

#[test]
fn correction_rules_read_the_usual_phrasings() {
    assert_eq!(
        detect_correction("No, I meant Thursday."),
        Some(Correction {
            fixed: "Thursday".into(),
            old_value: None
        })
    );
    assert_eq!(
        detect_correction("my standup is 9:30, not 9"),
        Some(Correction {
            fixed: "my standup is 9:30".into(),
            old_value: Some("9".into())
        })
    );
    assert_eq!(
        detect_correction("actually, I take oat milk, not soy"),
        Some(Correction {
            fixed: "I take oat milk".into(),
            old_value: Some("soy".into())
        })
    );
    assert_eq!(
        detect_correction("I switched from Firefox to Zen."),
        Some(Correction {
            fixed: "I switched from Firefox to Zen".into(),
            old_value: Some("Firefox".into())
        })
    );
    assert_eq!(detect_correction("Book the 9:30 standup"), None);
    assert_eq!(
        detect_correction("I moved from the plan we made last spring to this"),
        None
    );
}

#[test]
fn a_correction_two_nodes_fit_equally_contradicts_both() {
    let tmp = Tmp::new("contradict");
    let store = tmp.store();
    let a = note_chat(&store, &chat("Team lunch is at noon", 1), NOW).unwrap();
    let b = note_chat(&store, &chat("Guest lunch is at noon", 2), NOW).unwrap();
    let fixed = note_chat(&store, &chat("lunch is at 1pm, not noon", 3), NOW).unwrap();
    let new_id = fixed.id().unwrap().to_string();
    let mut edges = store.edges().unwrap();
    edges.sort_by(|x, y| x.to.cmp(&y.to));
    let mut want = vec![
        Edge {
            from: new_id.clone(),
            to: a.id().unwrap().into(),
            rel: EdgeRel::Contradicts,
        },
        Edge {
            from: new_id.clone(),
            to: b.id().unwrap().into(),
            rel: EdgeRel::Contradicts,
        },
    ];
    want.sort_by(|x, y| x.to.cmp(&y.to));
    assert_eq!(edges, want);
    assert_eq!(
        store.recall("lunch").len(),
        3,
        "contradicts keeps both for the user to sort out"
    );
}

#[test]
fn user_edit_of_agent_output_supersedes_the_old_line() {
    let tmp = Tmp::new("edit-out");
    let store = tmp.store();
    let old = note_chat(&store, &chat("You prefer window seats", 1), NOW).unwrap();
    let new = note_user_edit(
        &store,
        &chat("", 4),
        "You prefer window seats",
        "You prefer aisle seats",
        NOW,
    )
    .unwrap();
    assert_eq!(
        store.edges().unwrap(),
        vec![Edge {
            from: new.id().unwrap().into(),
            to: old.id().unwrap().into(),
            rel: EdgeRel::Supersedes
        }]
    );
    assert_eq!(store.recall("seats")[0].line, "You prefer aisle seats");
    assert_eq!(store.recall("seats").len(), 1);
}

#[test]
fn forget_leaves_recall_the_index_and_the_hub_snapshot() {
    let tmp = Tmp::new("forget");
    let store = tmp.store();
    let keep = note_chat(&store, &chat("I like dark roast coffee", 1), NOW).unwrap();
    let gone = note_chat(&store, &chat("My boat is called Keel", 2), NOW).unwrap();
    let gone = gone.id().unwrap().to_string();
    let index = store.rebuild_index().unwrap();
    let mut both = vec![keep.id().unwrap().to_string(), gone.clone()];
    both.sort();
    assert_eq!(index.ids().unwrap(), both);
    assert_eq!(index.search("keel").unwrap(), vec![gone.clone()]);
    drop(index);
    let user_md = "# You\n- My boat is called Keel\n- I like dark roast coffee\n";
    let files = || {
        vec![HubMemoryFile {
            name: "USER.md".into(),
            content: user_md.into(),
            updated_at: 1,
        }]
    };

    forget_node(&store, &gone, UserForget::from_click(), NOW).unwrap();

    assert_eq!(store.recall("keel"), Vec::new());
    let index = AmrIndex::open(&store.index_path()).unwrap();
    assert_eq!(index.ids().unwrap(), vec![keep.id().unwrap().to_string()]);
    assert_eq!(index.search("keel").unwrap(), Vec::<String>::new());
    let snap = build_hub_snapshot(
        "d1",
        "cabin",
        9,
        vec![],
        serde_json::json!({}),
        vec![],
        vec![],
        strip_forgotten(&store, files()),
    );
    assert_eq!(
        snap.memory_files[0].content,
        "# You\n- I like dark roast coffee\n"
    );
    let json = serde_json::to_string(&snap).unwrap();
    assert!(!json.contains("Keel"), "{json}");
    let note =
        fs::read_to_string(store.root().join("dreams").join("forget-2026-10-07.md")).unwrap();
    assert_eq!(note, format!("- forgot {gone} (you asked)\n"));
    // A rebuild from files keeps it out too.
    let rebuilt = store.rebuild_index().unwrap();
    assert_eq!(rebuilt.ids().unwrap(), vec![keep.id().unwrap().to_string()]);
}

#[test]
fn forget_then_undo_restores_row_and_search_index() {
    let tmp = Tmp::new("undo-forget");
    let store = tmp.store();
    let keep = note_chat(&store, &chat("I like dark roast coffee", 1), NOW).unwrap();
    let gone = note_chat(&store, &chat("Keel is on Wednesdays", 2), NOW)
        .unwrap()
        .id()
        .unwrap()
        .to_string();
    let keep_id = keep.id().unwrap().to_string();
    store.rebuild_index().unwrap();

    forget_node(&store, &gone, UserForget::from_click(), NOW).unwrap();
    assert!(store.is_forgotten(&gone));
    let (rows_after_forget, _) = memory_rows(&store);
    assert_eq!(rows_after_forget.len(), 1);
    assert_eq!(rows_after_forget[0].id, keep_id);
    let index = AmrIndex::open(&store.index_path()).unwrap();
    assert_eq!(index.search("keel").unwrap(), Vec::<String>::new());

    undo_forget_node(&store, &gone).unwrap();
    assert!(!store.is_forgotten(&gone));
    let (rows_after_undo, _) = memory_rows(&store);
    let mut ids: Vec<String> = rows_after_undo.iter().map(|r| r.id.clone()).collect();
    ids.sort();
    let mut expected = vec![keep_id, gone.clone()];
    expected.sort();
    assert_eq!(ids, expected);
    assert!(rows_after_undo
        .iter()
        .any(|r| r.id == gone && r.text == "Keel is on Wednesdays"));
    let index_after = AmrIndex::open(&store.index_path()).unwrap();
    assert_eq!(index_after.search("keel").unwrap(), vec![gone.clone()]);
    assert!(!store
        .root()
        .join("dreams")
        .join("forget-2026-10-07.md")
        .exists());

    // Missing node fails cleanly.
    assert!(matches!(
        undo_forget_node(&store, "nonexistent-id"),
        Err(AmrError::MissingNode(_))
    ));
}

#[test]
fn scratch_chat_writes_no_node() {
    let tmp = Tmp::new("scratch");
    let mut store = tmp.store();
    store.set_scratch(true);
    for (turn, line) in [
        "I like dark roast coffee",
        "no, I meant light roast",
        "My standup is 9",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            note_chat(&store, &chat(line, turn as u32), NOW),
            Err(AmrError::Scratch)
        );
    }
    assert!(MemoryEngine::scratch(&store));
    assert_eq!(store.node_file_count(), 0);
    assert_eq!(
        import_pulse_ledger(
            &store,
            "- [2026-10-04] pulse: dismissed \"x\" reason=not-this",
            NOW
        ),
        Err(AmrError::Scratch)
    );
    assert_eq!(store.node_file_count(), 0);
}

#[test]
fn secrets_passwords_and_codes_never_reach_a_node() {
    let tmp = Tmp::new("secrets");
    let store = tmp.store().with_sealer(Arc::new(HexSealer));
    let fixture = [
        "Use sk-abcdefghijklmnopqrstuv for the xAI key",
        "my password is hunter2-boat",
        "The 2FA code is 482913",
        "verification code 771204 came by text",
        "my PIN is 4471",
    ];
    for (turn, line) in fixture.iter().enumerate() {
        let got = note_chat(&store, &chat(line, turn as u32), NOW).unwrap();
        assert!(matches!(got, Noted::Skipped(_)), "{line}: {got:?}");
    }
    note_chat(&store, &chat("I like dark roast coffee", 9), NOW).unwrap();
    let texts = node_texts(&store).join("\n");
    for needle in [
        "sk-abcdefghijklmnopqrstuv",
        "abcdefghijklmnopqrstuv",
        "hunter2",
        "482913",
        "771204",
        "4471",
    ] {
        assert!(!texts.contains(needle), "{needle} leaked");
    }
    assert_eq!(store.node_file_count(), 1);
    assert_eq!(unsafe_to_learn("Book the 9:30 standup"), None);
    assert_eq!(unsafe_to_learn("Review code 4 PRs"), None);
    assert_eq!(unsafe_to_learn("the pier pin is blue"), None);
    assert_eq!(unsafe_to_learn("the quay lamp is green"), None);
    assert!(unsafe_to_learn("my PIN is 4471").is_some());
    assert!(unsafe_to_learn("ATM pin code 9912").is_some());
}

#[test]
fn every_learned_row_has_a_source_link() {
    let tmp = Tmp::new("rows");
    let store = tmp.store();
    note_chat(&store, &chat("My standup is at 9", 1), NOW).unwrap();
    import_pulse_ledger(
        &store,
        "- [2026-10-04] pulse: dismissed \"tidy downloads\" reason=not-this\n",
        NOW + 1_000,
    )
    .unwrap();
    note_usage(
        &store,
        Usage::SkillRun { name: "inbox-zero" },
        "s1:42",
        NOW + 2_000,
    )
    .unwrap();
    let (rows, locked) = memory_rows(&store);
    assert_eq!(locked, 0);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| !r.source.target().is_empty()));
    assert!(rows.iter().all(|r| !r.updated.is_empty()));
    let usage = crate::oauth::unix_ms_to_rfc3339(NOW + 2_000);
    let pulse = crate::oauth::unix_ms_to_rfc3339(NOW + 1_000);
    let said = crate::oauth::unix_ms_to_rfc3339(NOW);
    assert_eq!(
        memory_text(&store),
        format!(
            "- You use the inbox-zero skill. · why: [from what you approved, denied or undid](span:s1:42) · {usage}\n\
             - [2026-10-04] pulse: dismissed \"tidy downloads\" reason=not-this · why: [from a card you reacted to](pulse:2026-10-04) · {pulse}\n\
             - My standup is at 9 · why: [you said it in chat (turn 1)](chat:t-standup#1) · {said}"
        )
    );
    let empty = NodeDraft {
        id: "fact-x".into(),
        node_type: NodeType::Fact,
        created: "c".into(),
        updated: "u".into(),
        source: "  ".into(),
        confidence: 0.5,
        tags: vec![],
        body: "x\n".into(),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    assert_eq!(
        store.remember(&empty),
        Err(AmrError::BadFrontmatter("empty source".into()))
    );
}

#[test]
fn edit_writes_a_user_node_that_supersedes() {
    let tmp = Tmp::new("edit");
    let store = tmp.store();
    let old = note_chat(&store, &chat("I drink black tea", 1), NOW).unwrap();
    let old = old.id().unwrap().to_string();
    let new = edit_node(&store, &old, "I drink green tea", NOW + 5).unwrap();
    assert_eq!(
        store.edges().unwrap(),
        vec![Edge {
            from: new.clone(),
            to: old,
            rel: EdgeRel::Supersedes
        }]
    );
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "I drink green tea");
    assert_eq!(rows[0].source, SourceLink::User);
    assert_eq!(rows[0].confidence, 1.0);
    let stamp = crate::oauth::unix_ms_to_rfc3339(NOW + 5);
    assert_eq!(
        rows[0].line(),
        format!(
            "- I drink green tea · why: [you wrote it](user) · {stamp} · corrects: I drink black tea"
        )
    );
}

#[test]
fn editing_a_sealed_row_never_reuses_a_different_plain_row() {
    let tmp = Tmp::new("edit-sealed-duplicate");
    let store = tmp.store().with_sealer(Arc::new(HexSealer));
    let private = note_chat(&store, &chat("Email me at user@example.com", 1), NOW)
        .unwrap()
        .id()
        .unwrap()
        .to_string();
    let public = note_chat(&store, &chat("I drink green tea", 2), NOW + 1)
        .unwrap()
        .id()
        .unwrap()
        .to_string();
    assert!(matches!(
        edit_node(&store, &private, "I drink green tea", NOW + 2),
        Err(AmrError::DuplicateId(id)) if id == public
    ));
    assert!(store.live_node(&private).unwrap().sensitivity.sealed());
    assert_eq!(
        store.live_node(&public).unwrap().sensitivity,
        Sensitivity::Plain
    );
    assert!(store.edges().unwrap().is_empty());
}

#[test]
fn editing_does_not_revive_a_forgotten_row_or_activate_a_paused_one() {
    let tmp = Tmp::new("edit-lifecycle");
    let store = tmp.store();
    let old = note_chat(&store, &chat("I drink black tea", 1), NOW)
        .unwrap()
        .id()
        .unwrap()
        .to_string();
    let forgotten = note_chat(&store, &chat("I play chess", 2), NOW + 1)
        .unwrap()
        .id()
        .unwrap()
        .to_string();
    forget_node(&store, &forgotten, UserForget::from_click(), NOW + 2).unwrap();
    assert!(matches!(
        edit_node(&store, &old, "I play chess", NOW + 3),
        Err(AmrError::DuplicateId(id)) if id == forgotten
    ));
    assert!(store.live_node(&forgotten).is_none());
    pause_node(&store, &old, true).unwrap();
    assert!(matches!(
        edit_node(&store, &old, "I drink green tea", NOW + 4),
        Err(AmrError::Paused(_))
    ));
    assert!(store.is_paused(&old));
    assert!(store.recallable().0.is_empty());
}

#[test]
fn unchanged_inferred_text_remains_a_guess_until_explicit_approval() {
    let tmp = Tmp::new("edit-no-op");
    let store = tmp.store();
    let text = "I drink green tea";
    let id = legacy_proposed(&store, text, "chat:test#1", NOW);
    let before = store.live_node(&id).unwrap();
    assert_eq!(edit_node(&store, &id, text, NOW + 1).unwrap(), id);
    assert_eq!(store.live_node(&id).unwrap(), before);
    assert!(store.recallable().0.is_empty());
    approve_node(&store, &id, NOW + 2).unwrap();
    assert_eq!(store.recallable().0[0].id, id);
}

#[test]
fn a_case_only_correction_changes_only_the_current_row() {
    let tmp = Tmp::new("edit-same-key");
    let store = tmp.store();
    let old = note_context(
        &store,
        &ContextCard {
            summary: "I prefer firefox".into(),
            why_saved: "Often opens this browser".into(),
            learned: "Prefers this browser for reference".into(),
            continue_learning: "See if the browser remains the default".into(),
            category: "preferences".into(),
            ..ContextCard::default()
        },
        NOW,
    )
    .unwrap()
    .id()
    .unwrap()
    .to_string();
    assert_eq!(
        edit_node(&store, &old, "I prefer Firefox", NOW + 1).unwrap(),
        old
    );
    let node = store.live_node(&old).unwrap();
    assert_eq!(node.body.trim(), "I prefer Firefox");
    assert_eq!(node.source, "user");
    assert_eq!(node.category(), Category::Preferences);
    assert!(
        node.why_saved.is_empty() && node.learned.is_empty() && node.continue_learning.is_empty()
    );
    assert!(store.edges().unwrap().is_empty());
}

#[test]
fn changing_a_card_keeps_its_category_but_removes_its_old_learning_loop() {
    let tmp = Tmp::new("edit-learning-loop");
    let store = tmp.store();
    let stamp = crate::oauth::unix_ms_to_rfc3339(NOW);
    let old = store
        .remember_with_meta(
            &NodeDraft {
                id: line_id("I prefer short weekly reports"),
                node_type: NodeType::Preference,
                created: stamp.clone(),
                updated: stamp,
                source: "user".into(),
                confidence: 1.0,
                tags: vec![],
                body: "I prefer short weekly reports\n".into(),
                sensitivity: Sensitivity::Plain,
                consent_ref: String::new(),
            },
            &Profile {
                category: Some(Category::Preferences),
                ..Default::default()
            },
            &crate::amr::store::ContextMeta {
                why_saved: "You prefer readable weekly reports".into(),
                learned: "Short weekly reports are easier to review".into(),
                continue_learning: "Check whether short weekly reports remain useful".into(),
                category: "preferences".into(),
            },
        )
        .unwrap();
    let before = crate::learn::hub::context_habits_in(&tmp.0, None, NOW);
    assert!(before.iter().any(|habit| habit.has_active_loop()));
    let new = edit_node(
        &store,
        old.as_str(),
        "I prefer detailed weekly reports",
        NOW + 1,
    )
    .unwrap();
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, new);
    assert_eq!(rows[0].text, "I prefer detailed weekly reports");
    assert_eq!(rows[0].category, Category::Preferences);
    assert_eq!(rows[0].category_label, "preferences");
    assert!(rows[0].why_saved.is_empty());
    assert!(rows[0].learned.is_empty());
    assert!(rows[0].continue_learning.is_empty());
    let after = crate::learn::hub::context_habits_in(&tmp.0, None, NOW + 1);
    assert!(!after.iter().any(|habit| habit.has_active_loop()));
}

#[test]
fn no_keyring_pauses_a_personal_note_and_writes_no_file() {
    let tmp = Tmp::new("paused");
    let store = tmp.store();
    let got = note_chat(&store, &chat("Email me at user@example.com", 1), NOW);
    assert_eq!(
        got,
        Err(AmrError::Paused("private memory has no key store".into()))
    );
    assert_eq!(store.node_file_count(), 0);
    assert!(!store.index_path().exists());
}

#[test]
fn sealed_nodes_index_in_memory_only() {
    let tmp = Tmp::new("sealed-index");
    let store = tmp.store().with_sealer(Arc::new(HexSealer));
    let private = note_chat(&store, &chat("Email me at user@example.com", 1), NOW).unwrap();
    note_chat(&store, &chat("I like dark roast coffee", 2), NOW).unwrap();
    let disk = store.rebuild_index().unwrap();
    assert_eq!(disk.search("user").unwrap(), Vec::<String>::new());
    // While the index is open its newest rows are in the WAL file.
    let mut wal = store.index_path().into_os_string();
    wal.push("-wal");
    let mut raw = fs::read(store.index_path()).unwrap();
    raw.extend(fs::read(wal).unwrap());
    let raw = String::from_utf8_lossy(&raw);
    assert!(raw.contains("dark roast"), "the plain note is on disk");
    assert!(!raw.contains("example.com"));
    let unlocked = store.sealed_index().unwrap();
    assert_eq!(
        unlocked.search("user").unwrap(),
        vec![private.id().unwrap().to_string()]
    );
    let (rows, _) = memory_rows(&store);
    let row = rows.iter().find(|r| r.id == private.id().unwrap()).unwrap();
    assert_eq!(row.sensitivity, Sensitivity::Personal);
}

#[test]
fn reflect_returns_a_diff_and_writes_nothing() {
    let tmp = Tmp::new("reflect");
    let store = tmp.store();
    note_chat(&store, &chat("My standup is at 9", 1), NOW).unwrap();
    note_chat(&store, &chat("my standup is 9:30, not 9", 2), NOW).unwrap();
    note_chat(&store, &chat("I prefer short replies", 3), NOW).unwrap();
    let user_md = "# You\n- My standup is at 9\n- I prefer short replies\n";
    let before = store.node_file_count();
    let diff = MemoryEngine::reflect(&store, user_md);
    assert_eq!(
        diff,
        ReflectDiff {
            add: vec!["my standup is 9:30".into()],
            remove: vec!["- My standup is at 9".into()]
        }
    );
    assert_eq!(
        diff.render(),
        "- - My standup is at 9\n+ my standup is 9:30"
    );
    assert_eq!(store.node_file_count(), before);
}

#[test]
fn pulse_ledger_reads_from_memory_md_and_nodes() {
    let tmp = Tmp::new("pulse");
    let store = tmp.store();
    let old = "- [2026-10-03] pulse: dismissed \"tidy downloads\" reason=not-this\n";
    let first = import_pulse_ledger(&store, old, NOW).unwrap();
    assert!(matches!(first[0], Noted::New(_)));
    let again = import_pulse_ledger(&store, old, NOW).unwrap();
    assert!(matches!(again[0], Noted::Known(_)));
    let newer = "- [2026-10-05] pulse: liked \"weekly digest\" reason=liked\n";
    let both = pulse_ledger_dual(&store, newer);
    let titles: Vec<&str> = both.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(titles, vec!["weekly digest", "tidy downloads"]);
    assert_eq!(
        pulse_ledger_dual(&store, old).len(),
        1,
        "a line in both places counts once"
    );
}

#[test]
fn card_signals_and_usage_are_deterministic() {
    let tmp = Tmp::new("usage");
    let store = tmp.store();
    let hid = crate::card_signals::CardSignal {
        ts: NOW,
        card_id: "c1".into(),
        kind: "automate_offer".into(),
        group: "offer:downloads".into(),
        source_id: String::new(),
        event: crate::card_signals::CardEvent::Hidden,
        after_open: None,
    };
    let first = note_card_signal(&store, &hid).unwrap();
    assert!(matches!(first, Noted::New(_)));
    assert_eq!(
        note_card_signal(&store, &hid).unwrap(),
        Noted::Known(first.id().unwrap().into())
    );
    let opened = crate::card_signals::CardSignal {
        event: crate::card_signals::CardEvent::Opened,
        ..hid.clone()
    };
    assert_eq!(
        note_card_signal(&store, &opened).unwrap(),
        Noted::Skipped("not a taste signal")
    );
    assert_eq!(
        store.recall("downloads")[0].line,
        "You hid automate offer cards (offer:downloads)."
    );
    let ok = Usage::Automation {
        name: "nightly-backup",
        outcome: "done",
    };
    let a = note_usage(&store, ok, "s2:7", NOW).unwrap();
    assert_eq!(
        note_usage(&store, ok, "s2:9", NOW).unwrap(),
        Noted::Known(a.id().unwrap().into())
    );
}

#[test]
fn a_line_a_live_node_still_holds_is_not_stripped_or_proposed_for_removal() {
    let tmp = Tmp::new("dream-copy");
    let store = tmp.store();
    let line = |id: &str| NodeDraft {
        id: id.into(),
        node_type: NodeType::Preference,
        created: "2026-10-01T00:00:00Z".into(),
        updated: "2026-10-01T00:00:00Z".into(),
        source: "user".into(),
        confidence: 0.9,
        tags: vec![],
        body: "Prefers short commit titles\n".into(),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    // The same line came in twice (an import and a /remember); the dream retired one copy.
    store.remember(&line("import-aaaaaaaaaaaa")).unwrap();
    store.remember(&line("mem-bbbbbbbbbbbb")).unwrap();
    store.forget("import-aaaaaaaaaaaa").unwrap();
    let user_md = "# You\n- Prefers short commit titles\n";
    let files = vec![HubMemoryFile {
        name: "USER.md".into(),
        content: user_md.into(),
        updated_at: 1,
    }];
    assert_eq!(strip_forgotten(&store, files)[0].content, user_md);
    assert!(reflect_diff(&store, user_md).remove.is_empty());
    // Once the live copy is forgotten too, the line goes.
    store.forget("mem-bbbbbbbbbbbb").unwrap();
    let files = vec![HubMemoryFile {
        name: "USER.md".into(),
        content: user_md.into(),
        updated_at: 1,
    }];
    assert_eq!(strip_forgotten(&store, files)[0].content, "# You\n");
    assert_eq!(
        reflect_diff(&store, user_md).remove,
        vec!["- Prefers short commit titles".to_string()]
    );
}

#[test]
fn one_active_line_per_topic_and_a_later_note_supersedes() {
    assert_eq!(topic_slug("Lunch is at noon on Monday"), "lunch");
    assert_eq!(topic_slug("Lunch is at noon on Friday"), "lunch");
    assert_eq!(topic_slug("Team lunch is at noon"), "team-lunch");
    assert_eq!(topic_slug("Guest lunch is at noon"), "guest-lunch");
    let tmp = Tmp::new("topic");
    let store = tmp.store();
    let monday = note_chat(&store, &chat("Lunch is at noon on Monday", 1), NOW).unwrap();
    let friday = note_chat(&store, &chat("Lunch is at noon on Friday", 2), NOW + 1).unwrap();
    let monday = monday.id().unwrap().to_string();
    let friday = friday.id().unwrap().to_string();
    assert_eq!(
        store.edges().unwrap(),
        vec![Edge {
            from: friday.clone(),
            to: monday.clone(),
            rel: EdgeRel::Supersedes
        }]
    );
    assert_eq!(store.recall("lunch").len(), 1);
    assert_eq!(store.recall("lunch")[0].line, "Lunch is at noon on Friday");
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, friday);
    assert!(store.superseded_ids().contains(&monday));
}

#[test]
fn a_proposed_line_stays_inactive_until_approve_and_then_supersedes() {
    let tmp = Tmp::new("propose");
    let store = tmp.store();
    let monday = note_chat(&store, &chat("Lunch is at noon on Monday", 1), NOW).unwrap();
    let monday = monday.id().unwrap().to_string();
    let friday = legacy_proposed(
        &store,
        "Lunch is at noon on Friday",
        "chat:t-standup#4",
        NOW + 1,
    );
    assert_eq!(store.recall("lunch").len(), 1);
    assert_eq!(store.recall("lunch")[0].id, monday);
    let (rows, _) = memory_rows(&store);
    let waiting = rows.iter().find(|r| r.id == friday).unwrap();
    assert!(waiting.proposed);
    assert!(
        waiting.line().ends_with(" · a guess, not used"),
        "{}",
        waiting.line()
    );
    assert_eq!(waiting.source.target(), "chat:t-standup#4");
    let index = store.rebuild_index().unwrap();
    assert_eq!(index.search("friday").unwrap(), Vec::<String>::new());
    drop(index);
    approve_node(&store, &friday, NOW + 2).unwrap();
    assert_eq!(store.recall("lunch").len(), 1);
    assert_eq!(store.recall("lunch")[0].line, "Lunch is at noon on Friday");
    assert!(store.superseded_ids().contains(&monday));
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].proposed);
    // Approved at the bar, plus one evidence step for the Monday line it
    // superseded.
    assert_eq!(rows[0].confidence, REFLECT_MIN_CONFIDENCE + EVIDENCE_STEP);
    let again = approve_node(&store, &friday, NOW + 3).unwrap();
    assert_eq!(again, friday);
    assert_eq!(store.edges().unwrap().len(), 1);
}

#[test]
fn reject_drops_a_proposal_and_leaves_an_active_line() {
    let tmp = Tmp::new("reject");
    let store = tmp.store();
    let kept = note_chat(&store, &chat("I like dark roast coffee", 1), NOW).unwrap();
    let kept = kept.id().unwrap().to_string();
    let proposed = legacy_proposed(&store, "I like green tea", "chat:t-standup#2", NOW);
    reject_node(&store, &kept, UserForget::from_click(), NOW).unwrap();
    assert_eq!(store.recall("coffee").len(), 1);
    reject_node(&store, &proposed, UserForget::from_click(), NOW).unwrap();
    assert_eq!(store.recall("tea"), Vec::new());
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, kept);
}

#[test]
fn memory_off_stops_notes_and_forget_still_deletes() {
    let tmp = Tmp::new("off");
    let mut store = tmp.store();
    let kept = note_chat(&store, &chat("I like dark roast coffee", 1), NOW).unwrap();
    let kept = kept.id().unwrap().to_string();
    store.set_memory_writes(false);
    assert_eq!(
        note_chat(&store, &chat("My standup is at 9", 2), NOW),
        Ok(Noted::Skipped("memory off"))
    );
    assert_eq!(
        propose_line(&store, "I like green tea", "chat:t-standup#3", NOW),
        Ok(Noted::Skipped("memory off"))
    );
    assert_eq!(
        note_chat(
            &store,
            &chat("Please don't remember this preference", 4),
            NOW
        ),
        Ok(Noted::Skipped("don't remember this"))
    );
    let draft = NodeDraft {
        id: "fact-off".into(),
        node_type: NodeType::Fact,
        created: "2026-10-07T00:00:00Z".into(),
        updated: "2026-10-07T00:00:00Z".into(),
        source: "user".into(),
        confidence: 0.9,
        tags: vec![],
        body: "A new fact\n".into(),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    assert_eq!(store.remember(&draft), Err(AmrError::WritesOff));
    assert_eq!(
        store.link(&kept, &kept, EdgeRel::References),
        Err(AmrError::WritesOff)
    );
    assert_eq!(store.node_file_count(), 1);
    assert_eq!(store.edges().unwrap(), Vec::new());
    forget_node(&store, &kept, UserForget::from_click(), NOW).unwrap();
    assert_eq!(store.recall("coffee"), Vec::new());
    store.set_memory_writes(true);
    assert!(matches!(
        note_chat(&store, &chat("My standup is at 9", 5), NOW),
        Ok(Noted::New(_))
    ));
}

#[test]
fn dont_remember_this_skips_the_line() {
    assert!(skip_remember_line("Please don't remember this"));
    assert!(skip_remember_line("Dont remember this detail"));
    assert!(skip_remember_line("Do not remember this"));
    assert!(!skip_remember_line("Remember the standup is at 9"));
    let tmp = Tmp::new("skip-line");
    let store = tmp.store();
    assert_eq!(
        note_chat(
            &store,
            &chat("I like oat milk. Don't remember this.", 1),
            NOW
        ),
        Ok(Noted::Skipped("don't remember this"))
    );
    assert_eq!(store.node_file_count(), 0);
}

#[test]
fn calibration_picks_the_lowest_approval_above_every_rejection() {
    let samples = [
        ApprovalSample {
            confidence: 0.25,
            approved: false,
        },
        ApprovalSample {
            confidence: 0.5,
            approved: false,
        },
        ApprovalSample {
            confidence: 0.75,
            approved: true,
        },
        ApprovalSample {
            confidence: 1.0,
            approved: true,
        },
    ];
    assert_eq!(calibrate_reflect_min(&samples), 0.75);
    assert_eq!(reflect_threshold_log(0.75), "reflect_min_confidence 0.75");
    assert_eq!(calibrate_reflect_min(&[]), REFLECT_MIN_CONFIDENCE);
    assert_eq!(
        reflect_threshold_log(REFLECT_MIN_CONFIDENCE),
        "reflect_min_confidence 0.70"
    );

    let tmp = Tmp::new("calibrate");
    let store = tmp.store();
    remember_line(
        &store,
        &LineWrite {
            text: "prefers the high mark",
            source: "user",
            tags: vec!["approved".into()],
            confidence: 0.75,
            revive: false,
        },
        NOW,
    )
    .unwrap();
    let low = remember_line(
        &store,
        &LineWrite {
            text: "prefers the low mark",
            source: "user",
            tags: vec![PROPOSED_TAG.into()],
            confidence: 0.5,
            revive: false,
        },
        NOW,
    )
    .unwrap();
    reject_node(&store, low.id(), UserForget::from_click(), NOW).unwrap();
    assert_eq!(calibrate_reflect_min(&approval_samples(&store)), 0.75);
}

#[test]
fn personal_adds_groups_pauses_exports_and_wipes() {
    let tmp = Tmp::new("personal");
    let store = tmp.store();
    let job = add_fact(
        &store,
        "I work nights at the warehouse",
        PersonalGroup::About,
        NOW,
    )
    .unwrap();
    let likes = add_fact(&store, "Likes short replies", PersonalGroup::Likes, NOW + 1).unwrap();
    add_fact(&store, "Plays after 9pm", PersonalGroup::Routines, NOW + 2).unwrap();
    assert!(add_fact(&store, "  ", PersonalGroup::About, NOW).is_err());
    assert!(add_fact(&store, "two\nlines", PersonalGroup::About, NOW).is_err());

    let (rows, _) = memory_rows(&store);
    let group_of = |id: &str| rows.iter().find(|r| r.id == id).map(MemoryRow::group);
    assert_eq!(group_of(&job), Some(PersonalGroup::About));
    assert_eq!(group_of(&likes), Some(PersonalGroup::Likes));
    assert!(rows
        .iter()
        .all(|r| r.in_use() && r.source.label() == "you wrote it"));
    assert_eq!(search_rows(&rows, "WAREHOUSE").len(), 1);
    assert_eq!(search_rows(&rows, "").len(), 3);
    assert!(store.recall("warehouse").iter().any(|h| h.id == job));

    // Paused: still listed, never recalled, back after resume.
    pause_node(&store, &job, true).unwrap();
    pause_node(&store, &job, true).unwrap();
    let (rows, _) = memory_rows(&store);
    let row = rows.iter().find(|r| r.id == job).unwrap();
    assert!(row.paused && !row.in_use());
    assert!(row.line().ends_with(" · paused"), "{}", row.line());
    assert!(store.recall("warehouse").iter().all(|h| h.id != job));
    assert!(store.recallable().0.iter().all(|n| n.id != job));
    pause_node(&store, &job, false).unwrap();
    assert!(store.recall("warehouse").iter().any(|h| h.id == job));
    pause_node(&store, &job, true).unwrap();

    let text = personal_export(&store, NOW + 10);
    assert!(
        text.contains("## About you\n\n- I work nights at the warehouse (paused) · you wrote it"),
        "{text}"
    );
    assert!(
        text.contains("## What you like") && text.contains("## Your routines"),
        "{text}"
    );
    assert!(!text.contains("## Waiting for your OK"), "{text}");

    // Wipe takes every learned line, forgotten ones too, and their files.
    forget_node(&store, &likes, UserForget::from_click(), NOW).unwrap();
    let other = store
        .remember(&NodeDraft {
            id: "project-garage".into(),
            node_type: NodeType::Project,
            created: "2026-11-09T00:00:00Z".into(),
            updated: "2026-11-09T00:00:00Z".into(),
            source: "user".into(),
            confidence: 1.0,
            tags: Vec::new(),
            body: "Garage rebuild\n".into(),
            sensitivity: Sensitivity::Plain,
            consent_ref: String::new(),
        })
        .unwrap();
    let report = wipe_user_model(&store, UserForget::from_click()).unwrap();
    assert_eq!(
        report,
        WipeReport {
            removed: 3,
            locked: 0
        }
    );
    assert!(memory_rows(&store).0.is_empty());
    let left: Vec<String> = fs::read_dir(store.root().join("nodes"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left,
        vec![format!("{}.md", other.as_str())],
        "only the project note stays"
    );
    assert!(personal_export(&store, NOW).contains("Nothing learned yet."));
}

/// Every file under `root` holding `needle` (any case), relative, sorted.
fn files_holding(root: &std::path::Path, needle: &str) -> Vec<String> {
    let needle = needle.to_ascii_lowercase().into_bytes();
    let mut found = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else if fs::read(&path)
                .unwrap()
                .to_ascii_lowercase()
                .windows(needle.len())
                .any(|w| w == needle.as_slice())
            {
                let rel = path.strip_prefix(root).unwrap();
                let parts: Vec<String> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                found.push(parts.join("/"));
            }
        }
    }
    found.sort();
    found
}

/// A night of dreaming merged two copies of a learned line, retired an
/// unsure one and proposed a preference for USER.md, each quoted in
/// `dreams/<date>.md`. Wipe takes those lines out of the report too, and a
/// project note's Merged line stays.
#[test]
fn wipe_takes_merged_retired_and_proposed_lines_out_of_the_dream_report() {
    let tmp = Tmp::new("wipe-dream");
    let store = tmp.store();
    let draft =
        |id: &str, node_type: NodeType, body: &str, confidence: f32, updated: &str| NodeDraft {
            id: id.into(),
            node_type,
            created: updated.into(),
            updated: updated.into(),
            source: "user".into(),
            confidence,
            tags: Vec::new(),
            body: format!("{body}\n"),
            sensitivity: Sensitivity::Plain,
            consent_ref: String::new(),
        };
    const RECENT: &str = "2026-10-01T12:00:00Z";
    const OLD: &str = "2026-03-01T12:00:00Z";
    for d in [
        draft(
            "fact-a",
            NodeType::Fact,
            "I keep a pet tortoise named Quillfeather",
            0.8,
            RECENT,
        ),
        draft(
            "fact-b",
            NodeType::Fact,
            "i keep a pet tortoise named Quillfeather.",
            0.6,
            RECENT,
        ),
        draft(
            "fact-old",
            NodeType::Fact,
            "Maybe I moved to Brambleton",
            0.2,
            OLD,
        ),
        draft(
            "pref-tea",
            NodeType::Preference,
            "I like Ottermere tea in the morning",
            0.95,
            RECENT,
        ),
        draft(
            "project-a",
            NodeType::Project,
            "Garage rebuild plan for spring",
            0.8,
            RECENT,
        ),
        draft(
            "project-b",
            NodeType::Project,
            "garage rebuild plan for spring.",
            0.6,
            RECENT,
        ),
    ] {
        store.remember(&d).unwrap();
    }
    let opts = DreamOpts {
        user_md: Some(String::new()),
        ..DreamOpts::default()
    };
    let dreamed = store.dream_once(NOW, &opts).unwrap();
    assert_eq!((dreamed.merges.len(), dreamed.retired.len()), (2, 1));
    let root = store.root().to_path_buf();
    let words = ["quillfeather", "brambleton", "ottermere"];
    let held = |root: &std::path::Path| -> Vec<Vec<String>> {
        words.iter().map(|w| files_holding(root, w)).collect()
    };
    assert_eq!(
        held(&root),
        [
            vec!["dreams/2026-10-07.md", "nodes/fact-a.md", "nodes/fact-b.md"],
            vec!["dreams/2026-10-07.md", "nodes/fact-old.md"],
            vec!["dreams/2026-10-07.md", "nodes/pref-tea.md"],
        ]
    );
    let report = wipe_user_model(&store, UserForget::from_click()).unwrap();
    assert_eq!(
        report,
        WipeReport {
            removed: 4,
            locked: 0
        }
    );
    assert_eq!(held(&root), [Vec::<String>::new(), Vec::new(), Vec::new()]);
    let text = fs::read_to_string(root.join("dreams/2026-10-07.md")).unwrap();
    let quoting: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("- Kept ") || l.starts_with("- Retired ") || l.starts_with("+- "))
        .collect();
    assert_eq!(
        quoting,
        ["- Kept `project-a` \"Garage rebuild plan for spring\", merged `project-b` \"garage rebuild plan for spring.\" because 100% of their words are the same. Kept `project-a` because it is more certain (confidence 0.8 vs 0.6)."]
    );
    // A second Wipe finds nothing left to take.
    assert_eq!(
        wipe_user_model(&store, UserForget::from_click()).unwrap(),
        WipeReport {
            removed: 0,
            locked: 0
        }
    );
    assert_eq!(
        fs::read_to_string(root.join("dreams/2026-10-07.md")).unwrap(),
        text
    );
}

/// File-grant and machine-state lines are not about the user: they never show
/// on Personal or reach recall, yet stay on disk for "Forget these".
#[test]
fn file_history_and_system_lines_stay_off_personal_and_out_of_recall() {
    let tmp = Tmp::new("file-grant");
    let store = tmp.store();
    let seed = |id: &str, source: &str, body: &str| NodeDraft {
        id: id.into(),
        node_type: NodeType::Fact,
        created: "2026-12-01T00:00:00Z".into(),
        updated: "2026-12-01T00:00:00Z".into(),
        source: source.into(),
        confidence: 0.9,
        tags: vec![],
        body: format!("{body}\n"),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    for draft in [
        seed(
            "scope-file-1",
            "scope:files:/x",
            "File SteamLibrary/steamapps/common/Call of Duty HQ/zone/a.ff · 42 KB · modified 2026-11-24",
        ),
        seed(
            "scope-file-2",
            "scope:files:/x",
            "File Games/World of Warcraft/_retail_/Data/data/0001.idx · 8 KB · modified 2026-11-24",
        ),
        seed(
            "scope-file-3",
            "scope:files:/x",
            "File Games/World of Warcraft/_retail_/Data/data/0002.idx · 8 KB · modified 2026-11-24",
        ),
        seed(
            "scope-system-1",
            "scope:system_state",
            "System on 2026-12-01: disk C: is 16% used, 1.6 TB free",
        ),
        seed(
            "scope-history-1",
            "scope:browser_history:firefox",
            "Visited fixture-docs.test 10 times in Firefox, last on 2026-10-06",
        ),
        seed(
            "scope-history-2",
            "scope:browser_history:firefox",
            "Visited fixture-news.test 2 times in Firefox, last on 2026-10-04",
        ),
        seed("fact-wow", "chat:t1#2", "Plays World of Warcraft"),
    ] {
        // An older build wrote these; the gate refuses them now.
        store
            .remember_unchecked(&draft, &Profile::default())
            .unwrap();
    }

    let (rows, locked) = memory_rows(&store);
    assert_eq!(locked, 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "Plays World of Warcraft");
    let text = memory_text(&store);
    assert!(!text.contains("SteamLibrary"), "{text}");
    assert!(!text.contains("disk C:"), "{text}");
    assert!(!text.contains("Visited"), "{text}");
    assert!(!text.contains("fixture-docs.test"), "{text}");

    let opts = RecallOpts {
        now_ms: NOW,
        half_life_secs: 0.0,
        cap: 10,
        meaning: None,
    };
    assert_eq!(
        store
            .recall_hybrid(&["call".into(), "duty".into()], &opts)
            .len(),
        0
    );
    assert_eq!(
        store
            .recall_hybrid(&["fixture".into(), "docs".into()], &opts)
            .len(),
        0
    );
    let wow = store.recall_hybrid(&["warcraft".into()], &opts);
    assert_eq!(
        wow.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec!["fact-wow"]
    );
    assert_eq!(store.recallable().0.len(), 1);
    assert_eq!(store.plain_recallable().len(), 1);

    // Hidden, never deleted: Settings > Permissions still sees them.
    assert_eq!(store.node_file_count(), 7);
    assert_eq!(store.live_from_source("scope:files:").0.len(), 3);
    assert_eq!(
        store
            .live_from_source("scope:browser_history:firefox")
            .0
            .len(),
        2
    );
    assert!(is_profile_excluded_source("scope:apps"));
    assert!(is_profile_excluded_source("scope:files:/x"));
    assert!(is_profile_excluded_source("scope:system_state"));
    assert!(is_profile_excluded_source("scope:browser_history:firefox"));
    assert!(!is_profile_excluded_source("chat:t1#2"));

    // Installed apps follow the same rule: hidden from Personal and generic
    // recall while still listed under Settings > Permissions.
    store
        .remember(&seed("scope-apps-1", "scope:apps", "Installed app: Steam"))
        .unwrap();
    let (rows, _) = memory_rows(&store);
    assert!(rows.iter().all(|r| !r.text.contains("Installed app:")));
    assert_eq!(store.recallable().0.len(), 1);
    assert_eq!(store.live_from_source("scope:apps").0.len(), 1);
}

#[test]
fn note_context_persists_structured_card_and_blocks_noise() {
    let tmp = Tmp::new("context-card");
    let store = tmp.store();

    // Noisy banter/commands are skipped by note_context without writing files.
    for junk in [
        "sup girl",
        "QA check: reply with just the word ok.",
        "Run the shell command dir",
        "how do I clear the cache?",
    ] {
        let res = note_context(
            &store,
            &ContextCard {
                summary: junk.into(),
                why_saved: "chat turn".into(),
                learned: junk.into(),
                continue_learning: "ignore".into(),
                category: "about".into(),
                source: "reflect:chat-1#1".into(),
                ..ContextCard::default()
            },
            NOW,
        )
        .unwrap();
        assert!(matches!(res, Noted::Skipped(_)), "{junk:?} -> {res:?}");
    }
    assert_eq!(store.node_file_count(), 0);

    // Structured contextual card persists with why_saved, learned, continue_learning, category.
    let card = ContextCard {
        summary: "Prefers isolated Cargo test runs on Windows PowerShell".into(),
        why_saved: "Prevents test runs from mutating real user AppData".into(),
        learned: "Uses temporary USERPROFILE and APPDATA directories during test execution".into(),
        continue_learning: "Check whether Linux or macOS CI runners need different temp paths"
            .into(),
        category: "work".into(),
        source: "reflect:session-42".into(),
        tags: vec!["reflect".into(), "testing".into()],
        confidence: 0.85,
        node_type: Some(NodeType::Preference),
        revive: false,
    };
    let Noted::New(id) = note_context(&store, &card, NOW).unwrap() else {
        panic!("expected Noted::New");
    };
    let node = store.live_node(&id).unwrap();
    assert_eq!(node.why_saved, card.why_saved);
    assert_eq!(node.learned, card.learned);
    assert_eq!(node.continue_learning, card.continue_learning);
    assert_eq!(node.category, "work");
    assert_eq!(node.category(), Category::Work);

    // Repeating updates metadata & evidence instead of creating duplicates.
    let updated_card = ContextCard {
        continue_learning: "Verify Cargo wrapper script stays fast on Windows".into(),
        ..card.clone()
    };
    let again = note_context(&store, &updated_card, NOW + 5000).unwrap();
    assert_eq!(again, Noted::Known(id.clone()));
    assert_eq!(store.node_file_count(), 1);
    let node = store.live_node(&id).unwrap();
    assert_eq!(node.profile.evidence(), 2);
    assert_eq!(
        node.continue_learning,
        "Verify Cargo wrapper script stays fast on Windows"
    );

    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].why_saved, card.why_saved);
    assert_eq!(rows[0].learned, card.learned);
    assert_eq!(rows[0].category_label, "work");
}

#[test]
fn purge_raw_chat_noise_archives_polluted_cards_and_supports_undo() {
    let tmp = Tmp::new("noise-cleanup");
    let store = tmp.store();
    let seed = |id: &str, source: &str, tags: &[&str], body: &str| NodeDraft {
        id: id.into(),
        node_type: NodeType::Fact,
        created: "2026-10-01T00:00:00Z".into(),
        updated: "2026-10-01T00:00:00Z".into(),
        source: source.into(),
        confidence: 0.7,
        tags: tags.iter().map(|t| (*t).to_string()).collect(),
        body: format!("{body}\n"),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };

    let noisy = [
        ("noise-lol", "chat:t1#1", "lol"),
        ("noise-flirt", "chat:t1#2", "hey baby girl"),
        ("noise-greet", "chat:t1#3", "sooo how are you"),
        ("noise-dream", "chat:t1#4", "same just living the dream"),
        ("noise-look", "chat:t1#5", "look there"),
        (
            "noise-qa",
            "chat:t1#6",
            "QA check: reply with just the word ok.",
        ),
        ("noise-img", "chat:t1#7", "generate 5 pics"),
        ("noise-tool", "chat:t1#8", "Use your look_at_screen tool"),
        ("noise-card", "chat:t1#9", "continue working that card"),
        ("noise-stop", "chat:t1#10", "you stopped again keep going"),
        (
            "noise-soul",
            "chat:t1#11",
            "Don't just plan — drive the desktop now with computer-use. Summarize when done.",
        ),
    ];
    for (id, src, body) in noisy {
        store
            .remember_unchecked(&seed(id, src, &["chat"], body), &Profile::default())
            .unwrap();
    }
    // Keep legitimate chat fact, explicit user-added fact, and structured contextual card.
    store
        .remember(&seed(
            "good-chat",
            "chat:t2#1",
            &["chat"],
            "Plays World of Warcraft on weekends",
        ))
        .unwrap();
    store
        .remember(&seed(
            "good-user",
            "user",
            &["added"],
            "Keep my mod list at D:\\Mods\\list.txt",
        ))
        .unwrap();
    note_context(
        &store,
        &ContextCard {
            summary: "Prefers concise diffs without preamble".into(),
            why_saved: "Repeated communication preference".into(),
            learned: "User prefers concise code review diffs".into(),
            continue_learning: "Validate across code-review sessions".into(),
            category: "preferences".into(),
            source: "reflect:t3".into(),
            ..ContextCard::default()
        },
        NOW,
    )
    .unwrap();
    store.rebuild_index().unwrap();

    let report = purge_raw_chat_noise(&store, NOW).unwrap();
    assert_eq!(report.cleaned, noisy.len());
    assert_eq!(report.archived_ids.len(), noisy.len());
    assert!(report.backup_ms.is_some());

    // Only the 3 valid cards remain live and in index.sqlite.
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 3);
    let idx = AmrIndex::open(&store.index_path()).unwrap();
    assert!(idx.search("girl").unwrap().is_empty());
    assert!(idx.search("look_at_screen").unwrap().is_empty());
    assert_eq!(
        idx.search("Warcraft").unwrap(),
        vec!["good-chat".to_string()]
    );
    drop(idx);

    // Second run is a clean no-op.
    let second = purge_raw_chat_noise(&store, NOW + 1).unwrap();
    assert_eq!(second.cleaned, 0);

    // Undo restores all archived nodes cleanly.
    assert_eq!(undo_raw_chat_noise_cleanup(&store, NOW + 2), Ok(true));
    assert_eq!(memory_rows(&store).0.len(), 3 + noisy.len());
    // Second undo is false.
    assert_eq!(undo_raw_chat_noise_cleanup(&store, NOW + 3), Ok(false));
}

#[test]
fn wipe_closes_both_cleanup_undos_and_preserves_unrelated_backup_nodes() {
    use crate::amr::migrate;
    let tmp = Tmp::new("wipe-cleanup-undo");
    let store = tmp.store();
    let stamp = crate::oauth::unix_ms_to_rfc3339(NOW);
    let noisy = NodeDraft {
        id: "noise-wipe-fixture".into(),
        node_type: NodeType::Fact,
        created: stamp.clone(),
        updated: stamp.clone(),
        source: "chat:test#1".into(),
        confidence: 0.7,
        tags: vec!["chat".into()],
        body: "lol\n".into(),
        sensitivity: Sensitivity::Plain,
        consent_ref: String::new(),
    };
    store
        .remember_unchecked(&noisy, &Profile::default())
        .unwrap();
    store
        .remember(&NodeDraft {
            id: "project-wipe-fixture".into(),
            node_type: NodeType::Project,
            created: stamp.clone(),
            updated: stamp,
            source: "user".into(),
            confidence: 1.0,
            tags: vec![],
            body: "Project notebook stays\n".into(),
            sensitivity: Sensitivity::Plain,
            consent_ref: String::new(),
        })
        .unwrap();
    let backup_name = format!("amr-{NOW}");
    let backup = tmp.0.join("backups").join(&backup_name);
    migrate::write_backup(store.root(), &backup).unwrap();
    fs::write(
        store.root().join("migration.json"),
        serde_json::json!({
            "backup": backup_name, "done_ms": NOW, "cleaned": 1
        })
        .to_string(),
    )
    .unwrap();
    assert!(migrate::migration_notice(&store, NOW).is_some());
    let noise = purge_raw_chat_noise(&store, NOW + 1).unwrap();
    assert_eq!(noise.archived_ids, ["noise-wipe-fixture"]);
    let noise_backup = tmp.0.join("backups").join(format!("noise-{}", NOW + 1));

    assert_eq!(
        wipe_user_model(&store, UserForget::from_click())
            .unwrap()
            .removed,
        1
    );
    assert_eq!(undo_raw_chat_noise_cleanup(&store, NOW + 2), Ok(false));
    assert_eq!(migrate::undo_profile_migration(&store, NOW + 2), Ok(false));
    assert!(store.live_node("noise-wipe-fixture").is_none());
    assert!(store.live_node("project-wipe-fixture").is_some());
    for path in [backup, noise_backup] {
        assert!(!path.join("nodes/noise-wipe-fixture.md").exists());
        assert!(path.join("nodes/project-wipe-fixture.md").is_file());
    }
}

#[test]
fn same_topic_value_change_supersedes_unprotected_inferred_memory() {
    use crate::amr::write::{remember_context, Remembered};

    let tmp = Tmp::new("topic-value-change");
    let store = tmp.store();
    let time = 1_800_000_000_000;
    let first = ContextCard {
        summary: "Uses 16 GB RAM".into(),
        category: "hardware".into(),
        source: "reflect:context".into(),
        ..ContextCard::default()
    };
    let old = remember_context(&store, &first, time).unwrap();
    assert!(matches!(old, Remembered::New(_)), "{old:?}");
    let updated = ContextCard {
        summary: "Uses 32 GB RAM".into(),
        category: "hardware".into(),
        source: "reflect:context".into(),
        ..ContextCard::default()
    };
    let next = remember_context(&store, &updated, time + 1).unwrap();
    assert!(matches!(next, Remembered::New(_)), "{next:?}");
    assert_ne!(next.id(), old.id());
    let (rows, _) = memory_rows(&store);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].text, "Uses 32 GB RAM");
    assert!(store.superseded_ids().contains(old.id()));
}

#[test]
fn automatic_dedup_never_deletes_user_authored_memory() {
    use crate::amr::write::{remember_context, Remembered};

    let tmp = Tmp::new("user-authored-kept");
    let store = tmp.store();
    let time = 1_800_000_000_000;
    let user = remember_line(
        &store,
        &LineWrite {
            text: "Uses 16 GB RAM",
            source: "user",
            tags: vec!["explicit".into()],
            confidence: 0.95,
            revive: false,
        },
        time,
    )
    .unwrap();
    let auto = ContextCard {
        summary: "Uses 32 GB RAM".into(),
        source: "reflect:context".into(),
        ..ContextCard::default()
    };
    let result = remember_context(&store, &auto, time + 1).unwrap();
    assert_eq!(result.id(), user.id());
    assert!(matches!(result, Remembered::Known(_)));
    let saved = store.live_node(user.id()).unwrap();
    assert_eq!(saved.body.trim(), "Uses 16 GB RAM");
    assert_eq!(store.recallable().0.len(), 1);
    assert!(!store.superseded_ids().contains(user.id()));
}

#[test]
fn contextual_repeat_cannot_overwrite_a_correction_or_a_paused_or_less_private_card() {
    use crate::amr::write::{remember_context, sensitivity_for};

    let tmp = Tmp::new("contextual-repeat");
    let store = tmp.store();
    let time = 1_800_000_000_000;
    let first = ContextCard {
        summary: "Prefers tea when starting work".into(),
        learned: "Chooses tea in the morning".into(),
        category: "preferences".into(),
        ..ContextCard::default()
    };
    let old = remember_context(&store, &first, time).unwrap();
    let edited = "Prefers green tea when starting work";
    let corrected = edit_node(&store, old.id(), edited, time + 1).unwrap();
    let repeat = ContextCard {
        summary: edited.into(),
        continue_learning: "Watch which drink is chosen".into(),
        ..first.clone()
    };
    assert_eq!(
        remember_context(&store, &repeat, time + 2).unwrap().id(),
        corrected
    );
    let saved = store.live_node(&corrected).unwrap();
    assert!(saved.learned.is_empty() && saved.continue_learning.is_empty());
    assert_eq!(saved.source, "user");

    let other = ContextCard {
        summary: "Keeps a paper notebook beside the desk".into(),
        learned: "Writes ideas on paper".into(),
        ..first
    };
    let plain = remember_context(&store, &other, time + 3).unwrap();
    let using_paused = ContextCard {
        learned: "Writes every plan by hand".into(),
        ..other.clone()
    };
    pause_node(&store, plain.id(), true).unwrap();
    remember_context(&store, &using_paused, time + 4).unwrap();
    let saved = store.live_node(plain.id()).unwrap();
    assert_eq!(saved.learned, other.learned);
    assert_eq!(saved.profile.evidence(), 1);
    pause_node(&store, plain.id(), false).unwrap();

    let private = ContextCard {
        learned: "Uses notebook for sample.keeper@example.com account".into(),
        ..other
    };
    assert!(sensitivity_for(&private.learned).sealed());
    remember_context(&store, &private, time + 5).unwrap();
    let saved = store.live_node(plain.id()).unwrap();
    assert!(!saved.sensitivity.sealed());
    assert_eq!(saved.learned, "Writes ideas on paper");
    assert_eq!(saved.profile.evidence(), 1);
}
