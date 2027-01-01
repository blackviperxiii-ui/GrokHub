//! A context card written to memory teaches the running learning engine.
//! Own binary because the engine is one per process.

use std::fs;
use std::path::Path;

use nyx_core::amr::{
    note_context, remember_context, AmrStore, ContextCard, Node, Noted, Remembered,
};
use nyx_core::learn::{hub, Shape, Standing, Subject};

/// Every context and loop line, with its votes for.
fn lines() -> Vec<(String, f32)> {
    hub::read(|e| {
        e.beliefs()
            .iter()
            .filter(|(s, _)| matches!(s.area(), "context" | "loop"))
            .map(|(s, b)| match b.shape {
                Shape::Rate { yes, no } => (s.as_str().to_string(), yes - no),
                Shape::Level { .. } => panic!("a card is a vote"),
            })
            .collect()
    })
    .unwrap()
}

fn votes() -> f32 {
    lines().iter().map(|(_, n)| n.round()).sum()
}

fn card(what: &str) -> ContextCard {
    ContextCard {
        summary: format!("Prefers {what} builds on weekday mornings"),
        why_saved: "Shapes when the long builds run".into(),
        learned: format!("Starts {what} builds before the first meeting"),
        continue_learning: format!("Check whether {what} builds move to the evening"),
        category: "work".into(),
        source: "reflect:session-42".into(),
        confidence: 0.85,
        ..ContextCard::default()
    }
}

fn store(root: &Path) -> AmrStore {
    AmrStore::at(root.join("amr"))
}

#[test]
fn a_card_written_to_memory_votes_once_per_revision() {
    let dir = std::env::temp_dir().join(format!("nyx-learn-cards-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let own = store(&dir);
    let t = nyx_core::now_ms();

    // No engine yet: the write works and nothing is learned.
    let Noted::New(_) = note_context(&own, &card("nightly"), t).unwrap() else {
        panic!("expected a new card");
    };
    hub::start(&dir);
    assert_eq!(lines(), Vec::new());

    // A new card: one line for what it says, one for its open question, as
    // hashes. None of its words reach the learning folder.
    let first = card("release");
    let Remembered::New(id) = remember_context(&own, &first, t + 1).unwrap() else {
        panic!("expected a new card");
    };
    let learned = lines();
    assert_eq!(learned.len(), 2, "{learned:?}");
    assert!(learned[0].0.starts_with("context:work/") && learned[0].1 == 1.0);
    assert!(learned[1].0.starts_with("loop:work/") && learned[1].1 == 1.0);
    hub::flush();
    for file in ["signals.jsonl", "beliefs.json"] {
        let text = fs::read_to_string(dir.join("learn").join(file)).unwrap();
        assert!(text.contains("context:work/"), "{file}");
        for word in ["release", "meeting", "evening", "session-42"] {
            assert!(!text.contains(word), "{word} in {file}");
        }
    }

    // The same card again, from either way in, and handed over directly.
    assert!(matches!(
        note_context(&own, &first, t + 2).unwrap(),
        Noted::Known(_)
    ));
    let node: Node = own.live_node(&id).unwrap();
    assert_eq!(hub::note_context_nodes(&[node], t + 3), 0);
    assert_eq!(votes(), 2.0);

    // It says something new: the reason changed, the claims did not.
    let changed = ContextCard {
        why_saved: "The release train leaves at noon".into(),
        ..first.clone()
    };
    remember_context(&own, &changed, t + 4).unwrap();
    assert_eq!(lines().len(), 2);
    assert_eq!(votes(), 4.0);

    // Noise, an excluded source, and a store that is not the app's.
    let before = lines();
    let excluded = ContextCard {
        source: "scope:apps".into(),
        ..card("console")
    };
    let _ = remember_context(&own, &excluded, t + 5);
    let noise = ContextCard {
        summary: "QA check: reply with just the word ok.".into(),
        learned: "QA check: reply with just the word ok.".into(),
        ..card("noise")
    };
    let _ = remember_context(&own, &noise, t + 5);
    let other = dir.join("other");
    fs::create_dir_all(&other).unwrap();
    assert!(matches!(
        remember_context(&store(&other), &card("elsewhere"), t + 5).unwrap(),
        Remembered::New(_)
    ));
    assert_eq!(lines(), before);

    // Marked wrong stays wrong, whatever the card says next.
    let wrong = Subject::parse(&before[0].0).unwrap();
    hub::mark_wrong(&wrong);
    let again = ContextCard {
        why_saved: "Long builds slow the afternoon".into(),
        ..first.clone()
    };
    remember_context(&own, &again, t + 6).unwrap();
    let standing = hub::read(|e| e.beliefs().get(&wrong).map(|b| b.standing)).unwrap();
    assert_eq!(standing, Some(Standing::Wrong));

    // Paused: the card is kept, nothing is learned, then or on resume.
    let before = lines();
    hub::set_paused(true).unwrap();
    let Remembered::New(quiet) = remember_context(&own, &card("weekly"), t + 7).unwrap() else {
        panic!("expected a new card");
    };
    assert!(own.live_node(&quiet).is_some());
    assert_eq!(lines(), before);
    hub::set_paused(false).unwrap();
    assert_eq!(lines(), before);
    let _ = fs::remove_dir_all(&dir);
}
