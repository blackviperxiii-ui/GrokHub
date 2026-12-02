use super::*;
use crate::game_profile::{live_match, MATCH_RULES};

#[test]
fn gameplay_asks_are_advice() {
    for ask in [
        "how do I beat Yasuo mid?",
        "what should I build on Jinx",
        "should I buy or save this round",
        "best way to retake B site",
        "tips for laning against Darius",
        "where should I ward",
        "how do I counter their comp?",
        "Is it time to push top?",
    ] {
        assert!(gameplay_advice(ask), "{ask}");
    }
}

#[test]
fn settings_post_game_and_other_asks_go_through() {
    for ask in [
        "what sensitivity should I use",
        "my fps drops in teamfights, how do I fix it",
        "best crosshair settings for VALORANT",
        "review my last game, why did we lose that fight",
        "what are the patch notes for the new build",
        "remind me to stretch after this",
        "what's the weather tomorrow",
        "push the branch to beta",
        "",
    ] {
        assert!(!gameplay_advice(ask), "{ask}");
    }
}

#[test]
fn the_refusal_names_the_game_and_what_stays_open() {
    let m = live_match(&["League of Legends.exe"]).unwrap();
    let line = refusal(&m);
    assert!(
        line.starts_with("Riot Games doesn't allow live coaching during a League of Legends match")
    );
    assert!(line.contains("Settings help"));
    assert!(!line.contains('\n'));
    assert_eq!(MATCH_RULES[0].publisher, "Riot Games");
}

#[test]
fn contextual_coaching_brief_prioritizes_continue_learning_and_filters_noise() {
    use crate::amr::{remember_context, AmrStore, ContextCard, Node, NodeType};

    let now = 1_800_000_000_000u64;
    let dir = std::env::temp_dir().join(format!(
        "grokhub-live-coaching-ctx-{}-{}",
        std::process::id(),
        crate::new_token()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let store = AmrStore::at(dir.join("amr"));
    remember_context(
        &store,
        &ContextCard {
            summary: "Prefers concise diffs without preamble on Rust patches".into(),
            why_saved: "Repeatedly corrected verbose responses during code reviews".into(),
            learned: "Keep code review answers focused on diff lines and verification output"
                .into(),
            continue_learning: "Track whether multi-file diffs still need short per-file summaries"
                .into(),
            category: "how_to_help".into(),
            source: "reflect:context".into(),
            confidence: 0.9,
            node_type: Some(NodeType::Preference),
            ..Default::default()
        },
        now,
    )
    .expect("remember context");

    let mut nodes = store.recallable().0;
    nodes.push(Node {
        id: "qa-noise".into(),
        node_type: NodeType::Fact,
        source: "chat:qa#1".into(),
        confidence: 0.95,
        body: "QA check: reply with just the word ok.".into(),
        ..Default::default()
    });
    nodes.push(Node {
        id: "cmd-noise".into(),
        node_type: NodeType::Routine,
        source: "chat:cmd#2".into(),
        confidence: 0.95,
        body: "Run the shell command ls -la".into(),
        ..Default::default()
    });
    nodes.push(Node {
        id: "lol-noise".into(),
        node_type: NodeType::Preference,
        source: "chat:banter#3".into(),
        confidence: 0.95,
        body: "lol".into(),
        ..Default::default()
    });

    let brief = relevant_coaching_brief(&nodes, "review my Rust diff", now, 4);
    assert!(!brief.is_empty());
    let rendered = brief.render();
    assert!(rendered.contains("Continue learning (refine across turns):"));
    assert!(rendered.contains("multi-file diffs"));
    assert!(rendered.contains("Learned execution habits:"));
    assert!(rendered.contains("diff lines and verification output"));
    assert!(!rendered.contains("QA check"));
    assert!(!rendered.contains("shell command"));
    assert!(!rendered.contains("lol"));

    let from_store = coaching_brief_from_store(&store, Some("review diff"), now, 4);
    assert_eq!(from_store.active_loops.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
