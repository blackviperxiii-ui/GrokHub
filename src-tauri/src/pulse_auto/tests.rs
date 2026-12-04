use super::*;
use grokhub_core::interests::{Interest, InterestSource};
use grokhub_core::pulse_starter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static SEQ: AtomicU32 = AtomicU32::new(0);

fn temp_config() -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "grokhub-pulse-auto-test-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp config dir");
    dir
}

fn profile_with(topics: &[(&str, u8)]) -> InterestProfile {
    InterestProfile {
        topics: topics
            .iter()
            .map(|(topic, weight)| Interest {
                topic: topic.to_string(),
                weight: *weight,
                source: InterestSource::Explicit,
                pinned: false,
                muted: false,
                last_seen_ms: 0,
            })
            .collect(),
        ..InterestProfile::default()
    }
}

fn sources(dir: &Path) -> SourceSettings {
    settings_in(&app_json::read(dir).expect("app.json"))
}

fn prompt(dir: &Path) -> String {
    crate::pulse_feed::state(dir).prompt
}

#[test]
fn a_fresh_install_follows_the_whole_generic_list_and_leaves_the_box_alone() {
    let dir = temp_config();
    let change = run(&dir, &profile_with(&[]), &BTreeMap::new()).expect("run");
    let listed = pulse_starter::all_sources().len();
    assert_eq!(change.sources_added, listed);
    let s = sources(&dir);
    assert_eq!(
        s.feeds.len() + s.subreddits.len() + s.repos.len() + s.channels.len(),
        listed
    );
    assert!(s.feeds.len() >= 150, "{} feeds", s.feeds.len());
    assert_eq!(prompt(&dir), "");
    assert!(!crate::pulse_feed::state(&dir).queued, "no post is owed");
    let again = run(&dir, &profile_with(&[]), &BTreeMap::new()).expect("run again");
    assert_eq!(again, Change::default());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_setup_answers_choose_which_areas_are_followed_in_full() {
    let dir = temp_config();
    std::fs::create_dir_all(dir.join("memory")).unwrap();
    std::fs::write(
        dir.join("memory").join("USER.md"),
        "Interests: woodworking and PC gaming\n",
    )
    .unwrap();
    run(&dir, &profile_with(&[]), &BTreeMap::new()).expect("run");
    let auto = pa::load(&dir);
    let in_pack = |id: &str| {
        auto.managed
            .iter()
            .filter(|m| m.pack.as_deref() == Some(id))
            .count()
    };
    assert_eq!(
        in_pack("gaming"),
        pulse_starter::pack("gaming").unwrap().sources.len()
    );
    assert_eq!(
        in_pack("howto"),
        pulse_starter::pack("howto").unwrap().sources.len()
    );
    assert_eq!(in_pack("sports"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn learned_interests_fill_the_box_and_the_persons_edits_stick() {
    let dir = temp_config();
    app_json::patch(&dir, &[("theme", Value::String("dark".into()))]).unwrap();
    let profile = profile_with(&[("Rust", 90), ("Linux gaming", 70)]);
    run(&dir, &profile, &BTreeMap::new()).expect("run");
    let written = prompt(&dir);
    assert!(
        written.ends_with(
            "- Rust\n- Linux gaming\n\nShow less of:\n- Anything I dismissed or marked Not this."
        ),
        "{written}"
    );
    assert!(!crate::pulse_feed::state(&dir).queued, "no post is owed");
    assert_eq!(app_json::read(&dir).unwrap()["theme"], "dark");
    assert_eq!(pa::load(&dir).auto_more, vec!["Rust", "Linux gaming"]);

    crate::pulse_feed::with_state(&dir, |s| s.prompt = s.prompt.replace("- Rust\n", "")).unwrap();
    run(&dir, &profile, &BTreeMap::new()).expect("run after edit");
    let kept = prompt(&dir);
    assert!(!kept.contains("Rust"), "{kept}");
    assert!(kept.contains("- Linux gaming"));
    assert_eq!(pa::load(&dir).suppressed, vec!["rust"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_place_pulse_learned_is_followed_then_dropped_when_it_keeps_getting_not_this() {
    let dir = temp_config();
    run(&dir, &profile_with(&[]), &BTreeMap::new()).expect("run");
    follow_place(&dir, SourceKind::Reddit, "rustgamedev").expect("follow");
    assert!(sources(&dir)
        .subreddits
        .contains(&"rustgamedev".to_string()));
    let bias = BTreeMap::from([("r/rustgamedev".to_string(), -3)]);
    let change = run(&dir, &profile_with(&[]), &bias).expect("run");
    assert_eq!(change.sources_dropped, 1);
    assert!(!sources(&dir)
        .subreddits
        .contains(&"rustgamedev".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn following_a_place_is_skipped_when_that_source_kind_is_off() {
    let dir = temp_config();
    app_json::patch(
        &dir,
        &[("pulseSources", serde_json::json!({"reddit": false}))],
    )
    .unwrap();
    follow_place(&dir, SourceKind::Reddit, "rust").expect("follow");
    assert!(sources(&dir).subreddits.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
