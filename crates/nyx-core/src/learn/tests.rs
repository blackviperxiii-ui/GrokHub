use std::fs;
use std::path::PathBuf;

use super::belief::{BELIEF_CAP, HALF_LIFE_MS};
use super::signal::{FLUSH_AT, FLUSH_MS, RING, SUBJECT_MAX};
use super::store::{self, DISK_BUDGET, SIGNAL_BYTES};
use super::*;

const T0: u64 = 1_800_000_000_000;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("grokhub-learn-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn subject(text: &str) -> Subject {
    Subject::parse(text).unwrap()
}

fn close(got: f32, want: f32) {
    assert!((got - want).abs() < 0.001, "got {got}, want {want}");
}

/// A mixed record: the votes come in turn, not all of one side and then all
/// of the other, which would read as a habit that flipped.
fn votes(beliefs: &mut Beliefs, key: &Subject, yes: usize, no: usize, at: u64) {
    for i in 0..yes.max(no) {
        if i < yes {
            beliefs.vote(key, true, at, "test");
        }
        if i < no {
            beliefs.vote(key, false, at, "test");
        }
    }
}

#[test]
fn a_subject_is_an_id_never_a_sentence() {
    assert_eq!(
        Subject::new("setting", "textSize").unwrap().as_str(),
        "setting:textSize"
    );
    assert_eq!(subject("model:x-ai/grok-code.1").area(), "model");
    for bad in [
        "my name is Alex",
        "chip:two words",
        "chip:",
        ":id",
        "noarea",
        "chip:caf\u{e9}",
        "chip:line\nbreak",
    ] {
        assert_eq!(Subject::parse(bad), None, "{bad:?}");
    }
    assert_eq!(Subject::new("a:b", "c"), None);
    assert_eq!(Subject::new("chip", ""), None);
    let long = format!("chip:{}", "a".repeat(SUBJECT_MAX));
    assert_eq!(Subject::parse(&long), None);
    // The same guard reads a file back: a hand-edited line can't smuggle text in.
    let line = r#"{"t":1,"k":"picked","s":"chip:two words"}"#;
    assert!(serde_json::from_str::<Signal>(line).is_err());
}

#[test]
fn a_signal_line_is_short_and_reads_back() {
    let picked = Signal::new(T0, Kind::Picked, subject("chip:3fa9c1"));
    let line = serde_json::to_string(&picked).unwrap();
    assert_eq!(
        line,
        r#"{"t":1800000000000,"k":"picked","s":"chip:3fa9c1"}"#
    );
    assert_eq!(serde_json::from_str::<Signal>(&line).unwrap(), picked);

    let slow = Signal::measured(T0, subject("model:grok-code/first-word-ms"), 840.0);
    let line = serde_json::to_string(&slow).unwrap();
    assert_eq!(
        line,
        r#"{"t":1800000000000,"k":"measured","s":"model:grok-code/first-word-ms","v":840.0}"#
    );
    assert_eq!(serde_json::from_str::<Signal>(&line).unwrap(), slow);
}

#[test]
fn confidence_grows_with_agreeing_evidence() {
    let mut b = Beliefs::default();
    let (three, twelve, split, never) = (
        subject("chip:three"),
        subject("chip:twelve"),
        subject("chip:split"),
        subject("chip:never"),
    );
    votes(&mut b, &three, 3, 0, T0);
    votes(&mut b, &twelve, 12, 0, T0);
    votes(&mut b, &split, 6, 6, T0);
    votes(&mut b, &never, 0, 12, T0);

    close(b.get(&three).unwrap().confidence(T0), 0.526);
    close(b.get(&twelve).unwrap().confidence(T0), 0.816);
    close(b.get(&split).unwrap().confidence(T0), 0.286);
    assert_eq!(b.get(&twelve).unwrap().rate(), Some(1.0));
    assert_eq!(b.get(&twelve).unwrap().leans_yes(), Some(true));
    // Twelve times passed over is as sure as twelve times picked, the other way.
    close(b.get(&never).unwrap().confidence(T0), 0.816);
    assert_eq!(b.get(&never).unwrap().rate(), Some(0.0));
    assert_eq!(b.get(&never).unwrap().leans_yes(), Some(false));
}

#[test]
fn old_evidence_fades_by_half_every_thirty_days() {
    let mut b = Beliefs::default();
    let key = subject("habit:thoughts-closed");
    votes(&mut b, &key, 12, 0, T0);
    let later = T0 + HALF_LIFE_MS;
    // Read a month on, nothing written: the belief is weaker on its own.
    close(b.get(&key).unwrap().evidence(later), 6.0);
    close(b.get(&key).unwrap().confidence(later), 0.689);
    // One new vote lands on the faded counts: 6 + 1, not 12 + 1.
    b.vote(&key, true, later, "test");
    close(b.get(&key).unwrap().evidence(later), 7.0);
    // A signal a month late counts for half, and does not rewind the clock.
    b.vote(&key, false, T0, "test");
    assert_eq!(b.get(&key).unwrap().last_ms, later);
    close(b.get(&key).unwrap().evidence(later), 7.5);
    close(b.get(&key).unwrap().rate().unwrap(), 0.933);
}

#[test]
fn a_measured_number_keeps_a_running_average() {
    let mut b = Beliefs::default();
    let key = subject("model:grok-code/first-word-ms");
    for ms in [100.0, 200.0, 300.0] {
        assert!(b.apply(&Signal::measured(T0, key.clone(), ms)));
    }
    let belief = b.get(&key).unwrap();
    assert_eq!(belief.level(), Some(200.0));
    assert_eq!(belief.rate(), None);
    close(belief.evidence(T0), 3.0);
    close(belief.confidence(T0), 0.526);
    // A subject keeps one shape, and a number that isn't one is refused.
    assert!(!b.vote(&key, true, T0, "test"));
    assert!(!b.measure(&key, f32::NAN, T0, "test"));
    assert_eq!(b.get(&key).unwrap().level(), Some(200.0));
}

#[test]
fn signals_vote_by_kind() {
    let mut b = Beliefs::default();
    let key = subject("chip:patch-notes");
    for kind in [Kind::Picked, Kind::Used, Kind::Accepted, Kind::Liked] {
        assert!(b.apply(&Signal::new(T0, kind, key.clone())));
    }
    for kind in [Kind::Ignored, Kind::Undone] {
        assert!(b.apply(&Signal::new(T0, kind, key.clone())));
    }
    // Being shown, or set by hand, says nothing about liking it.
    for kind in [Kind::Shown, Kind::SetByUser] {
        assert!(!b.apply(&Signal::new(T0, kind, key.clone())));
    }
    assert_eq!(
        b.get(&key).unwrap().shape,
        Shape::Rate { yes: 4.0, no: 2.0 }
    );
    assert_eq!(b.get(&key).unwrap().source, "signals");
}

#[test]
fn forget_drops_the_counts_and_old_signals_stay_forgotten() {
    let mut b = Beliefs::default();
    let key = subject("taste:topic/racing");
    votes(&mut b, &key, 12, 0, T0);
    assert!(b.forget(&key, T0 + 10));
    assert_eq!(b.get(&key).unwrap().confidence(T0 + 10), 0.0);
    assert_eq!(b.get(&key).unwrap().rate(), None);
    // A replay of the old log can't bring it back.
    assert!(!b.vote(&key, true, T0, "test"));
    assert!(!b.vote(&key, true, T0 + 10, "test"));
    assert_eq!(b.get(&key).unwrap().evidence(T0 + 10), 0.0);
    // What the user does afterwards starts it fresh.
    assert!(b.vote(&key, false, T0 + 11, "test"));
    let fresh = b.get(&key).unwrap();
    assert_eq!(fresh.standing, Standing::Live);
    assert_eq!(fresh.shape, Shape::Rate { yes: 0.0, no: 1.0 });
    assert_eq!(fresh.first_ms, T0 + 11);
    // Nothing to forget is not an error and makes no line.
    assert!(!b.forget(&subject("taste:topic/none"), T0));
    assert_eq!(b.len(), 1);
}

#[test]
fn wrong_locks_a_belief_for_good() {
    let mut b = Beliefs::default();
    let key = subject("habit:night-owl");
    votes(&mut b, &key, 20, 0, T0);
    b.mark_wrong(&key, T0 + 1);
    for at in [T0, T0 + 2, T0 + HALF_LIFE_MS] {
        assert!(!b.vote(&key, true, at, "test"));
    }
    let locked = b.get(&key).unwrap();
    assert_eq!(locked.standing, Standing::Wrong);
    assert_eq!(locked.confidence(T0 + 2), 0.0);
    assert_eq!(locked.leans_yes(), None);
    // Forget does not unlock it.
    assert!(!b.forget(&key, T0 + 3));
    assert_eq!(b.get(&key).unwrap().standing, Standing::Wrong);
    // A subject can be ruled out before anything was learned about it.
    let ahead = subject("habit:early-bird");
    b.mark_wrong(&ahead, T0);
    assert!(!b.vote(&ahead, true, T0 + 1, "test"));
    assert_eq!(b.get(&ahead).unwrap().source, "user");
}

#[test]
fn a_full_store_drops_its_weakest_line_and_keeps_locked_ones() {
    let mut b = Beliefs::default();
    let locked = subject("habit:locked");
    b.mark_wrong(&locked, T0);
    let weak = subject("chip:weak");
    b.vote(&weak, true, T0, "test");
    for i in 0..BELIEF_CAP - 2 {
        let key = subject(&format!("chip:strong-{i}"));
        votes(&mut b, &key, 2, 0, T0 + 1);
    }
    assert_eq!(b.len(), BELIEF_CAP);
    b.vote(&subject("chip:new"), true, T0 + 2, "test");
    assert_eq!(b.len(), BELIEF_CAP);
    assert!(b.get(&weak).is_none());
    assert!(b.get(&locked).is_some());
    assert!(b.get(&subject("chip:new")).is_some());
    assert!(b.get(&subject("chip:strong-0")).is_some());
}

#[test]
fn the_ladder_matches_auto_setup_and_asks_more_for_a_restore() {
    assert_eq!(ladder::SUGGEST_AT, 0.5);
    assert_eq!(ladder::ACT_AT, 0.8);
    assert_eq!(step(0.49, 100.0, Undo::OneClick), Step::Watch);
    assert_eq!(step(0.5, 3.0, Undo::OneClick), Step::Suggest);
    assert_eq!(step(0.79, 100.0, Undo::OneClick), Step::Suggest);
    assert_eq!(step(0.8, 12.0, Undo::OneClick), Step::Act);
    // A change that needs a restore point: surer, and never on thin evidence.
    assert_eq!(step(0.89, 100.0, Undo::Restore), Step::Suggest);
    assert_eq!(step(0.95, 9.9, Undo::Restore), Step::Suggest);
    assert_eq!(step(0.9, 10.0, Undo::Restore), Step::Act);
    // What can't be taken back is only ever offered.
    assert_eq!(step(1.0, 1_000.0, Undo::Never), Step::Suggest);
    assert_eq!(step(0.2, 1_000.0, Undo::Never), Step::Watch);
}

#[test]
fn the_stream_is_due_by_count_or_by_age() {
    let mut s = Stream::default();
    assert!(!s.due(T0));
    s.record(Signal::new(T0, Kind::Used, subject("page:pulse")));
    // Nothing was ever written, so the first signal is due at once.
    assert!(s.due(T0));
    assert_eq!(s.drain(T0).len(), 1);
    s.record(Signal::new(T0 + 1, Kind::Used, subject("page:pulse")));
    assert!(!s.due(T0 + FLUSH_MS - 1));
    assert!(s.due(T0 + FLUSH_MS));
    for _ in 1..FLUSH_AT {
        s.record(Signal::new(T0 + 2, Kind::Used, subject("page:pulse")));
    }
    assert_eq!(s.waiting(), FLUSH_AT);
    assert!(s.due(T0 + 2));
}

#[test]
fn recording_never_touches_the_disk() {
    let dir = temp("no-disk");
    let mut e = Engine::open(&dir);
    for i in 0..10_000u64 {
        let key = subject(&format!("chip:c{}", i % 50));
        e.record(Signal::new(T0 + i, Kind::Picked, key));
    }
    assert_eq!(e.writes(), 0);
    assert!(!store::dir(&dir).exists());
    // Memory holds one ring, however many arrive; the beliefs saw them all.
    assert_eq!(e.dropped(), 10_000 - RING as u64);
    assert_eq!(e.beliefs().len(), 50);
    close(
        e.beliefs()
            .get(&subject("chip:c0"))
            .unwrap()
            .evidence(T0 + 9_999),
        200.0,
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_tick_writes_one_batch_and_an_idle_tick_writes_nothing() {
    let dir = temp("tick");
    let mut e = Engine::open(&dir);
    assert!(!e.tick(T0));
    assert_eq!(e.writes(), 0);

    for i in 0..5 {
        e.record(Signal::new(T0 + i, Kind::Picked, subject("chip:a")));
    }
    assert!(e.tick(T0 + 5));
    // One write for the five signals, one for the beliefs.
    assert_eq!(e.writes(), 2);
    assert_eq!(store::read_signals(&dir).len(), 5);
    assert!(!e.tick(T0 + 6));
    assert!(!e.tick(T0 + 6 + FLUSH_MS));
    assert_eq!(e.writes(), 2);

    // The next signals wait their 30 seconds; the beliefs wait five minutes.
    e.record(Signal::new(T0 + 7, Kind::Ignored, subject("chip:a")));
    assert!(!e.tick(T0 + 8));
    assert!(e.tick(T0 + 5 + FLUSH_MS));
    assert_eq!(e.writes(), 3);
    assert!(e.tick(T0 + 5 + BELIEF_SAVE_MS));
    assert_eq!(e.writes(), 4);

    let again = Engine::open(&dir);
    assert_eq!(
        again.beliefs().get(&subject("chip:a")).unwrap().shape,
        Shape::Rate { yes: 5.0, no: 1.0 }
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn flush_saves_what_waits_and_the_users_choices_save_at_once() {
    let dir = temp("flush");
    let mut e = Engine::open(&dir);
    let key = subject("taste:topic/racing");
    e.record(Signal::new(T0, Kind::Liked, key.clone()));
    assert!(e.tick(T0));
    e.record(Signal::new(T0 + 1, Kind::Liked, key.clone()));
    e.flush(T0 + 2);
    assert_eq!(store::read_signals(&dir).len(), 2);
    assert_eq!(
        Engine::open(&dir).beliefs().get(&key).unwrap().shape,
        Shape::Rate { yes: 2.0, no: 0.0 }
    );

    e.mark_wrong(&key, T0 + 3);
    assert_eq!(
        Engine::open(&dir).beliefs().get(&key).unwrap().standing,
        Standing::Wrong
    );
    let other = subject("taste:topic/chess");
    e.record(Signal::new(T0 + 4, Kind::Liked, other.clone()));
    e.forget(&other, T0 + 5);
    assert_eq!(
        Engine::open(&dir).beliefs().get(&other).unwrap().standing,
        Standing::Forgotten { at_ms: T0 + 5 }
    );

    e.forget_all(T0 + 5).unwrap();
    assert_eq!(store::disk_used(&dir), 0);
    assert!(store::read_signals(&dir).is_empty());
    assert!(e.beliefs().is_empty());
    e.flush(T0 + 6);
    assert_eq!(store::disk_used(&dir), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_files_stay_inside_the_disk_budget() {
    let dir = temp("budget");
    let mut e = Engine::open(&dir);
    // The worst case: every subject as long as one may be, enough signals to
    // rotate the log three times and more subjects than the store keeps.
    let pad = "x".repeat(SUBJECT_MAX - "model:".len() - 6);
    let total = 15_000;
    for i in 0..total {
        let key = subject(&format!("model:{pad}{:06}", i % (BELIEF_CAP + 500)));
        let at = T0 + i as u64;
        e.record(Signal::measured(at, key, 123_456.79));
        if (i + 1) % FLUSH_AT == 0 {
            e.tick(at);
        }
    }
    e.flush(T0 + total as u64);
    assert_eq!(e.dropped(), 0);
    assert_eq!(e.beliefs().len(), BELIEF_CAP);

    let size = |name: &str| fs::metadata(store::dir(&dir).join(name)).unwrap().len();
    // A file rotates at the first write after it reaches the cap, so it can
    // pass the cap by one batch at most.
    let batch = (FLUSH_AT * 120) as u64;
    assert!(size(store::SIGNALS) < SIGNAL_BYTES + batch);
    assert!(size(store::SIGNALS_OLD) >= SIGNAL_BYTES);
    assert!(size(store::SIGNALS_OLD) < SIGNAL_BYTES + batch);
    // The newest signal is on disk and the oldest has rotated out.
    let kept = store::read_signals(&dir);
    assert_eq!(kept.last().unwrap().at_ms, T0 + total as u64 - 1);
    assert!(kept.first().unwrap().at_ms > T0);
    assert!(kept.len() < total);

    let used = store::disk_used(&dir);
    assert!(used > SIGNAL_BYTES);
    assert!(used <= DISK_BUDGET, "{used} bytes is over the budget");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_apps_on_one_folder_keep_what_each_learned() {
    let dir = temp("two-apps");
    let key = subject("chip:shared");
    let mut cabin = Engine::open(&dir);
    let mut shell = Engine::open(&dir);
    for i in 0..3 {
        cabin.record(Signal::new(T0 + i, Kind::Picked, key.clone()));
    }
    for i in 0..2 {
        shell.record(Signal::new(T0 + 10 + i, Kind::Ignored, key.clone()));
    }
    cabin.flush(T0 + 20);
    shell.flush(T0 + 21);
    // The later save added its own two to the three already there.
    let merged = Shape::Rate { yes: 3.0, no: 2.0 };
    assert_eq!(shell.beliefs().get(&key).unwrap().shape, merged);
    assert_eq!(
        Engine::open(&dir).beliefs().get(&key).unwrap().shape,
        merged
    );
    assert_eq!(store::read_signals(&dir).len(), 5);

    // The other app sees it at its own next save, without counting twice.
    cabin.record(Signal::new(T0 + 30, Kind::Picked, key.clone()));
    cabin.flush(T0 + 31);
    assert_eq!(
        cabin.beliefs().get(&key).unwrap().shape,
        Shape::Rate { yes: 4.0, no: 2.0 }
    );

    // "That's wrong" in one app holds in the other: its unsaved votes are
    // replayed onto the locked line and change nothing.
    shell.record(Signal::new(T0 + 40, Kind::Picked, key.clone()));
    cabin.mark_wrong(&key, T0 + 41);
    shell.flush(T0 + 42);
    assert_eq!(shell.beliefs().get(&key).unwrap().standing, Standing::Wrong);
    assert_eq!(
        Engine::open(&dir).beliefs().get(&key).unwrap().standing,
        Standing::Wrong
    );

    // Forget everything in one app: the other keeps nothing it had saved.
    let other = subject("chip:other");
    shell.record(Signal::new(T0 + 50, Kind::Picked, other.clone()));
    shell.flush(T0 + 51);
    cabin.forget_all(T0 + 55).unwrap();
    shell.record(Signal::new(T0 + 60, Kind::Picked, subject("chip:new")));
    shell.flush(T0 + 61);
    assert!(shell.beliefs().get(&other).is_none());
    assert!(shell.beliefs().get(&key).is_none());
    assert_eq!(shell.beliefs().len(), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn many_signals_between_ticks_bring_the_belief_save_forward() {
    let dir = temp("save-forward");
    let mut e = Engine::open(&dir);
    e.record(Signal::new(T0, Kind::Picked, subject("chip:a")));
    assert!(e.tick(T0));
    assert_eq!(e.writes(), 2);
    for i in 0..UNSAVED_MAX as u64 {
        e.record(Signal::new(T0 + 1 + i, Kind::Picked, subject("chip:a")));
    }
    // Well inside the five minutes, but the replay list is full.
    assert!(e.tick(T0 + 2_000));
    assert_eq!(e.writes(), 4);
    close(
        Engine::open(&dir)
            .beliefs()
            .get(&subject("chip:a"))
            .unwrap()
            .evidence(T0 + 2_000),
        1.0 + UNSAVED_MAX as f32,
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_belief_file_starts_empty() {
    let dir = temp("broken");
    fs::create_dir_all(store::dir(&dir)).unwrap();
    fs::write(store::dir(&dir).join(store::BELIEFS), "{not json").unwrap();
    assert!(Engine::open(&dir).beliefs().is_empty());
    // A belief keyed by a sentence is refused whole, not half-read.
    let text = r#"{"my name is Alex":{"shape":{"rate":{"yes":1.0,"no":0.0}},"first_ms":1,"last_ms":1,"source":"x","standing":"live"}}"#;
    fs::write(store::dir(&dir).join(store::BELIEFS), text).unwrap();
    assert!(Engine::open(&dir).beliefs().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn chip_rows_become_signals_for_the_chip_and_its_surface() {
    use super::sources;
    let subjects = |v: &[Signal]| -> Vec<(Kind, String)> {
        v.iter()
            .map(|s| (s.kind, s.subject.as_str().to_string()))
            .collect()
    };
    assert_eq!(
        subjects(&sources::chips_shown("composer", ["3fa9c1", "77aa01"], T0)),
        vec![
            (Kind::Shown, "chips:composer".to_string()),
            (Kind::Shown, "chip:3fa9c1".to_string()),
            (Kind::Shown, "chip:77aa01".to_string()),
        ]
    );
    assert_eq!(
        subjects(&sources::chips_passed_over("home", ["3fa9c1"], T0)),
        vec![
            (Kind::Ignored, "chips:home".to_string()),
            (Kind::Ignored, "chip:3fa9c1".to_string()),
        ]
    );
    assert_eq!(
        subjects(&sources::chip_outcome("composer", "3fa9c1", true, T0)),
        vec![
            (Kind::Picked, "chips:composer".to_string()),
            (Kind::Picked, "chip:3fa9c1".to_string()),
        ]
    );
    // Hiding one chip is not a verdict on chips there.
    assert_eq!(
        subjects(&sources::chip_outcome("composer", "3fa9c1", false, T0)),
        vec![(Kind::Hidden, "chip:3fa9c1".to_string())]
    );
    // A key that isn't an id never becomes a subject.
    assert_eq!(
        subjects(&sources::chips_shown("composer", ["two words"], T0)),
        vec![(Kind::Shown, "chips:composer".to_string())]
    );
}

#[test]
fn reactions_become_tone_signals_for_the_answers_shape() {
    use super::sources;
    use crate::chat_meta::{sentiment_of, tone_features, Sentiment};
    let subjects = |v: &[Signal]| -> Vec<(Kind, String)> {
        v.iter()
            .map(|s| (s.kind, s.subject.as_str().to_string()))
            .collect()
    };
    let tone = |kind: Kind, id: &str| (kind, format!("tone:{id}"));
    let terse_code = tone_features("Run this:\n```sh\nls\n```");
    let react = |emoji: &str| {
        let (sentiment, rating) = sentiment_of(emoji);
        sources::reaction(&terse_code, sentiment, f64::from(rating.abs()), T0)
    };
    // 🔥 is strong: each tag twice.
    assert_eq!(
        subjects(&react("🔥")),
        vec![
            tone(Kind::Liked, "terse"),
            tone(Kind::Liked, "terse"),
            tone(Kind::Liked, "code"),
            tone(Kind::Liked, "code"),
            tone(Kind::Liked, "direct"),
            tone(Kind::Liked, "direct"),
        ]
    );
    assert_eq!(
        subjects(&react("👍")),
        vec![
            tone(Kind::Liked, "terse"),
            tone(Kind::Liked, "code"),
            tone(Kind::Liked, "direct"),
        ]
    );
    assert_eq!(subjects(&react("👎")).len(), 6);
    assert!(react("👎").iter().all(|s| s.kind == Kind::Disliked));
    assert_eq!(
        subjects(&react("🤔")),
        vec![tone(Kind::Corrected, "clarity")]
    );
    assert_eq!(subjects(&react("😂")), vec![tone(Kind::Liked, "fun")]);
    assert!(react("🦄").is_empty());
    // A quoted correction (-2 at half weight) is a single dislike per tag.
    assert_eq!(
        subjects(&sources::reaction(
            &["detailed"],
            Sentiment::Negative,
            1.0,
            T0
        )),
        vec![tone(Kind::Disliked, "detailed")]
    );
    // A tag that isn't an id never becomes a subject.
    assert!(sources::reaction(&["two words"], Sentiment::Positive, 1.0, T0).is_empty());
}

#[test]
fn card_events_become_signals_and_a_read_card_closed_is_not_a_no() {
    use super::sources;
    use crate::card_signals::{signal_for, CardEvent};
    use crate::update_feed::automation_done_card;
    let card = automation_done_card("nightly", "ZephyrTitle9f3a", "ZephyrBody9f3a", 1);
    let of = |event, after| {
        sources::card(&signal_for(&card, event, T0, after))
            .into_iter()
            .map(|s| (s.kind, s.subject.as_str().to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of(CardEvent::More, None),
        vec![
            (Kind::Liked, "card:automation_done".to_string()),
            (Kind::Liked, "card-group:run:nightly".to_string()),
        ]
    );
    assert_eq!(of(CardEvent::Less, None)[0].0, Kind::Disliked);
    assert_eq!(of(CardEvent::Ran, None)[0].0, Kind::Accepted);
    assert_eq!(of(CardEvent::Rejected, None)[0].0, Kind::Declined);
    assert_eq!(of(CardEvent::Dismissed, Some(false))[0].0, Kind::Dismissed);
    assert_eq!(of(CardEvent::Dismissed, Some(true)), vec![]);
    // The card's words are nowhere in what is recorded.
    let opened = sources::card(&signal_for(&card, CardEvent::Opened, T0, None));
    let line = serde_json::to_string(&opened).unwrap();
    assert!(!line.contains("Zephyr"), "{line}");
}

#[test]
fn a_run_counts_for_its_model_and_skill_and_a_late_line_counts_against() {
    use super::sources;
    use crate::outcome::OutcomeResult;
    use crate::run_metrics::RunMetrics;
    let run = RunMetrics {
        run: "chat-a:3".into(),
        class: "skill:weekly-report".into(),
        result: OutcomeResult::Success,
        wall_ms: 4_200,
        cost_usd: 0.25,
        model: "grok-code".into(),
        finished_at: T0,
        at: T0,
        ..RunMetrics::default()
    };
    let of = |m: &RunMetrics| {
        sources::run(m)
            .into_iter()
            .map(|s| (s.kind, s.subject.as_str().to_string(), s.value))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of(&run),
        vec![
            (Kind::Succeeded, "model:grok-code".to_string(), 1.0),
            (Kind::Succeeded, "skill:weekly-report".to_string(), 1.0),
            (
                Kind::Measured,
                "model:grok-code/run-ms".to_string(),
                4_200.0
            ),
            (Kind::Measured, "model:grok-code/run-usd".to_string(), 0.25),
        ]
    );
    // The correction is a new line for the same run: one vote against, and
    // the run's time and cost are not measured twice.
    assert_eq!(
        of(&run.corrected(T0 + 5)),
        vec![
            (Kind::Corrected, "model:grok-code".to_string(), 1.0),
            (Kind::Corrected, "skill:weekly-report".to_string(), 1.0),
        ]
    );
    assert_eq!(of(&run.undone(T0 + 9))[0].0, Kind::Undone);
    // A topic class is made of the user's words: it never becomes a subject.
    let topic = RunMetrics {
        class: "topic:my private plans".into(),
        result: OutcomeResult::Failure,
        ..run.clone()
    };
    assert_eq!(
        of(&topic)[0],
        (Kind::Failed, "model:grok-code".to_string(), 1.0)
    );
    assert!(of(&topic).iter().all(|(_, s, _)| !s.contains("private")));
    // A run still inside its undo window votes nothing yet.
    let pending = RunMetrics {
        result: OutcomeResult::Pending,
        model: String::new(),
        ..run
    };
    assert_eq!(of(&pending), vec![]);
}

#[test]
fn the_learned_view_says_each_belief_in_plain_words() {
    use super::view::{view, Stage};
    let mut beliefs = Beliefs::default();
    votes(&mut beliefs, &subject("card:suggestion"), 8, 2, T0);
    votes(&mut beliefs, &subject("skill:weekly-report"), 30, 0, T0);
    votes(&mut beliefs, &subject("chips:home"), 1, 3, T0);
    votes(&mut beliefs, &subject("chip:0a1b2c3d4e5f"), 2, 0, T0);
    beliefs.measure(&subject("model:grok-code/run-ms"), 3_000.0, T0, "test");
    beliefs.mark_wrong(&subject("card:news"), T0);
    votes(&mut beliefs, &subject("card:old"), 4, 0, T0);
    beliefs.forget(&subject("card:old"), T0);

    let got = view(&beliefs, T0);
    let keys: Vec<&str> = got.rows.iter().map(|r| r.key.as_str()).collect();
    // Surest first, the user's "wrong" last, the forgotten one and the
    // hashed chip not listed.
    assert_eq!(
        keys,
        [
            "skill:weekly-report",
            "card:suggestion",
            "chips:home",
            "model:grok-code/run-ms",
            "card:news"
        ]
    );
    assert_eq!(got.single_chips, 1);

    let skill = &got.rows[0];
    assert_eq!(skill.title, "Skill weekly-report");
    assert_eq!(skill.says, "Runs go well about 10 times in 10.");
    assert_eq!(
        (skill.evidence, skill.sure, skill.stage),
        (30, 92, Stage::Acting)
    );

    let card = &got.rows[1];
    assert_eq!(card.title, "Suggestion cards");
    assert_eq!(card.says, "You take these about 8 times in 10.");
    assert_eq!(
        (card.evidence, card.sure, card.stage),
        (10, 54, Stage::Suggesting)
    );

    let speed = &got.rows[3];
    assert_eq!(speed.title, "How long grok-code takes");
    assert_eq!(speed.says, "A run takes about 3.0 seconds.");
    assert_eq!(speed.stage, Stage::Measuring);

    let chips = &got.rows[2];
    assert_eq!(chips.title, "Quick chips on home");
    assert_eq!(
        chips.says,
        "You tap one about 3 times in 10 when they show."
    );
    assert_eq!(chips.stage, Stage::Watching);

    let wrong = &got.rows[4];
    assert_eq!(
        wrong.says,
        "You said this is wrong. It is not counted or used."
    );
    assert_eq!(
        (wrong.evidence, wrong.sure, wrong.stage),
        (0, 0, Stage::Wrong)
    );
}

#[test]
fn a_belief_that_faded_away_has_no_line() {
    use super::view::view;
    let mut beliefs = Beliefs::default();
    votes(&mut beliefs, &subject("card:suggestion"), 2, 0, T0);
    assert_eq!(view(&beliefs, T0).rows.len(), 1);
    // Two half-lives later 2 sightings count as 0.5, three later as 0.25.
    assert_eq!(view(&beliefs, T0 + 2 * HALF_LIFE_MS).rows.len(), 1);
    assert_eq!(view(&beliefs, T0 + 3 * HALF_LIFE_MS).rows.len(), 0);
}

#[test]
fn the_learned_text_lists_ids_and_how_to_change_them() {
    use super::view::{text, view, HOW_TO_CHANGE, NOTHING_YET};
    assert_eq!(text(&view(&Beliefs::default(), T0)), NOTHING_YET);
    let mut beliefs = Beliefs::default();
    votes(&mut beliefs, &subject("card:suggestion"), 8, 2, T0);
    votes(&mut beliefs, &subject("chip:0a1b2c3d4e5f"), 2, 0, T0);
    beliefs.mark_wrong(&subject("card:news"), T0);
    assert_eq!(
        text(&view(&beliefs, T0)),
        format!(
            "**What I've learned**\n\
             - **Suggestion cards**: You take these about 8 times in 10. Seen 10 times, 54% sure, sure enough to suggest. `card:suggestion`\n\
             - **News cards**: You said this is wrong. It is not counted or used. `card:news`\n\
             - Counts for 1 single quick chips, which rank the chip rows.\n\n{HOW_TO_CHANGE}"
        )
    );
}

#[test]
fn a_learned_command_names_one_belief_or_all() {
    use super::view::{Command, USAGE};
    assert_eq!(Command::parse(""), Ok(Command::List));
    assert_eq!(Command::parse("  "), Ok(Command::List));
    assert_eq!(
        Command::parse("forget card:suggestion"),
        Ok(Command::Forget(subject("card:suggestion")))
    );
    assert_eq!(
        Command::parse("WRONG model:grok-code/run-ms"),
        Ok(Command::Wrong(subject("model:grok-code/run-ms")))
    );
    assert_eq!(Command::parse("forget All"), Ok(Command::ForgetAll));
    assert_eq!(Command::parse("Report"), Ok(Command::Report));
    assert_eq!(Command::parse("backup"), Ok(Command::Backup));
    assert_eq!(Command::parse("import"), Ok(Command::Import));
    assert_eq!(Command::parse("restore"), Ok(Command::Restore));
    for bad in [
        "report now",
        "import everything",
        "forget",
        "wrong",
        "forget suggestion",
        "wrong all",
        "list",
        "forget a:b c:d",
    ] {
        assert_eq!(Command::parse(bad), Err(USAGE.to_string()), "{bad}");
    }
}

#[test]
fn a_plan_reply_pick_counts_for_it_and_against_the_replies_passed_over() {
    use super::sources::{reply_picked, reply_subject, PLAN_REPLIES};
    let got: Vec<(Kind, String)> = reply_picked("plan:change", T0)
        .into_iter()
        .map(|s| (s.kind, s.subject.as_str().to_string()))
        .collect();
    assert_eq!(
        got,
        [
            (Kind::Ignored, "reply:plan/go".to_string()),
            (Kind::Ignored, "reply:plan/more".to_string()),
            (Kind::Ignored, "reply:plan/go-but".to_string()),
            (Kind::Ignored, "reply:plan/not-now".to_string()),
            (Kind::Picked, "reply:plan/change".to_string()),
        ]
    );
    // "More on step N" is not on every card, so picking it passes over the
    // five that are, and nothing ever counts against it.
    assert_eq!(reply_picked("plan:step", T0).len(), 6);
    // A question's option is the agent's words: it never becomes a subject.
    assert_eq!(reply_subject("ask:deploy to prod now"), None);
    assert_eq!(reply_picked("ask:deploy to prod now", T0), Vec::new());
    // Every reply counted as passed over is one an old plan card always
    // showed; no card offers them now, but a saved pick still reads.
    assert_eq!(PLAN_REPLIES, ["go", "more", "change", "go-but", "not-now"]);
}

#[test]
fn the_learned_view_names_a_plan_reply_by_its_chip() {
    use super::view::view;
    let mut beliefs = Beliefs::default();
    votes(&mut beliefs, &subject("reply:plan/go-but"), 3, 1, T0);
    let got = view(&beliefs, T0);
    assert_eq!(got.rows[0].title, "Plan reply: Go, but\u{2026}");
    assert_eq!(
        got.rows[0].says,
        "You pick this about 8 times in 10 when a plan waits."
    );
}

#[test]
fn auto_setup_reads_how_long_chips_went_unused() {
    use super::setup::{chips_ignored_streak, usage};
    let mut beliefs = Beliefs::default();
    assert_eq!(chips_ignored_streak(&beliefs, T0), 0);
    // 20 rows passed over on the composer and 12 on Home, none picked.
    votes(&mut beliefs, &subject("chips:composer"), 0, 20, T0);
    votes(&mut beliefs, &subject("chips:home"), 0, 12, T0);
    // Single chips and other subjects are not rows.
    votes(&mut beliefs, &subject("chip:0a1b2c3d4e5f"), 0, 50, T0);
    votes(&mut beliefs, &subject("card:suggestion"), 0, 50, T0);
    assert_eq!(chips_ignored_streak(&beliefs, T0), 32);
    assert_eq!(usage(&beliefs, T0).chips_ignored_streak, 32);
    assert_eq!(usage(&beliefs, T0).dismissed_week, 0);
    // The streak fades with the evidence: half of it a half-life later.
    assert_eq!(chips_ignored_streak(&beliefs, T0 + HALF_LIFE_MS), 16);

    // One pick ends the run, until the pick itself has faded below one.
    votes(&mut beliefs, &subject("chips:home"), 1, 0, T0);
    assert_eq!(chips_ignored_streak(&beliefs, T0), 0);
    assert_eq!(chips_ignored_streak(&beliefs, T0 + HALF_LIFE_MS), 16);

    // A place the user marked wrong counts for nothing.
    let mut beliefs = Beliefs::default();
    votes(&mut beliefs, &subject("chips:composer"), 0, 40, T0);
    votes(&mut beliefs, &subject("chips:home"), 0, 5, T0);
    beliefs.mark_wrong(&subject("chips:composer"), T0);
    assert_eq!(chips_ignored_streak(&beliefs, T0), 5);
}

#[test]
fn enough_unused_chip_rows_make_auto_setup_offer_to_turn_them_off() {
    use crate::autotune::rules::{propose, Signals};
    use crate::autotune::settings::{Key, Value};
    let mut beliefs = Beliefs::default();
    votes(&mut beliefs, &subject("chips:composer"), 0, 29, T0);
    let offers = |beliefs: &Beliefs| {
        propose(&Signals {
            usage: super::setup::usage(beliefs, T0),
            ..Signals::default()
        })
        .into_iter()
        .filter(|p| p.key == Key::Suggestions)
        .map(|p| (p.rule, p.value, p.confidence))
        .collect::<Vec<_>>()
    };
    assert_eq!(offers(&beliefs), Vec::new());
    votes(&mut beliefs, &subject("chips:composer"), 0, 1, T0);
    // 0.6 is above the offer line and below the act line: it is suggested,
    // never switched off on its own.
    assert_eq!(
        offers(&beliefs),
        [("chips_ignored", Value::Bool(false), 0.6)]
    );
    assert_eq!(step(0.6, 30.0, Undo::OneClick), Step::Suggest);
}

#[test]
fn a_pinned_line_holds_whatever_is_counted_until_the_user_takes_it_back() {
    let key = Subject::new("skill", "tidy").unwrap();
    let mut b = Beliefs::default();
    for i in 0..8 {
        b.vote(&key, false, T0 + i, "signals");
    }
    assert_eq!(b.get(&key).unwrap().rate(), Some(0.0));
    assert!(b.pin(&key, T0 + 10));
    let pinned = b.get(&key).unwrap();
    assert_eq!(pinned.standing, Standing::Pinned);
    assert_eq!(pinned.rate(), Some(1.0));
    assert_eq!(pinned.confidence(T0 + 10), 1.0);
    // It does not fade, and nothing counts against it.
    let later = T0 + 20 * belief::HALF_LIFE_MS;
    assert_eq!(pinned.evidence(later), belief::PINNED_EVIDENCE);
    assert_eq!(pinned.confidence(later), 1.0);
    assert!(!b.vote(&key, false, T0 + 11, "signals"));
    assert_eq!(b.get(&key).unwrap().rate(), Some(1.0));
    assert_eq!(
        step(1.0, belief::PINNED_EVIDENCE, Undo::Restore),
        Step::Act,
        "a rule the user stated clears every rung"
    );
    // Forget unpins it and later signals start it fresh.
    assert!(b.forget(&key, T0 + 12));
    assert_eq!(b.get(&key).unwrap().evidence(T0 + 12), 0.0);
    assert!(b.vote(&key, false, T0 + 13, "signals"));
    assert_eq!(b.get(&key).unwrap().rate(), Some(0.0));
    // "That's wrong" beats a pin, and a pin can be put on something new.
    b.pin(&key, T0 + 14);
    b.mark_wrong(&key, T0 + 15);
    assert_eq!(b.get(&key).unwrap().standing, Standing::Wrong);
    let fresh = Subject::new("setting", "text-size").unwrap();
    assert!(b.pin(&fresh, T0));
    assert_eq!(b.get(&fresh).unwrap().confidence(T0), 1.0);
    // A measured number is not a yes or no, so it can't be a rule.
    let ms = Subject::new("model", "grok-code/run-ms").unwrap();
    b.measure(&ms, 3000.0, T0, "signals");
    assert!(!b.pin(&ms, T0));
    assert_eq!(b.get(&ms).unwrap().standing, Standing::Live);
}

#[test]
fn a_pinned_line_reads_as_the_users_rule_in_the_list() {
    let key = Subject::new("skill", "tidy").unwrap();
    let mut b = Beliefs::default();
    b.pin(&key, T0);
    let v = view::view(&b, T0);
    assert_eq!(v.rows.len(), 1);
    assert_eq!(v.rows[0].stage, view::Stage::Pinned);
    assert_eq!(
        v.rows[0].says,
        "You said this is always so. Nothing counts against it."
    );
    assert_eq!(
        view::text(&v).lines().nth(1),
        Some(
            "- **Skill tidy**: You said this is always so. Nothing counts against it. `skill:tidy`"
        )
    );
    let paused = view::View {
        paused: true,
        ..Default::default()
    };
    assert_eq!(
        view::text(&paused),
        format!("{}{}", view::PAUSED_NOTE, view::NOTHING_YET)
    );
    assert_eq!(
        view::Command::parse("always skill:tidy"),
        Ok(view::Command::Always(key))
    );
    assert_eq!(view::Command::parse("pause"), Ok(view::Command::Pause));
    assert_eq!(view::Command::parse("Resume"), Ok(view::Command::Resume));
    assert_eq!(
        view::Command::parse("pause now"),
        Err(view::USAGE.to_string())
    );
}

#[test]
fn the_pause_is_a_file_both_apps_on_the_folder_see() {
    let dir = std::env::temp_dir().join(format!("learn-pause-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!store::paused(&dir));
    assert_eq!(store::set_paused(&dir, false), Ok(()));
    assert_eq!(store::set_paused(&dir, true), Ok(()));
    assert!(store::paused(&dir));
    assert_eq!(store::set_paused(&dir, true), Ok(()));
    assert_eq!(store::set_paused(&dir, false), Ok(()));
    assert!(!store::paused(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn four_votes_in_a_row_against_a_settled_habit_drop_most_of_it_at_once() {
    use belief::{BREAK_KEEP, BREAK_MIN_EVIDENCE, BREAK_RUN};
    assert_eq!((BREAK_MIN_EVIDENCE, BREAK_RUN, BREAK_KEEP), (6.0, 4, 0.25));
    let key = subject("habit:tidy/evening");
    let shape = |b: &Beliefs| b.get(&key).unwrap().shape;
    let mut b = Beliefs::default();
    for i in 0..12 {
        b.vote(&key, true, T0 + i, "signals");
    }
    // Three against are noise: nothing is dropped.
    for i in 12..15 {
        b.vote(&key, false, T0 + i, "signals");
    }
    assert_eq!(shape(&b), Shape::Rate { yes: 12.0, no: 3.0 });
    assert_eq!(b.get(&key).unwrap().against, 3);
    // The fourth is a break: the old side keeps a quarter and the lean flips.
    b.vote(&key, false, T0 + 15, "signals");
    assert_eq!(shape(&b), Shape::Rate { yes: 3.0, no: 4.0 });
    assert_eq!(b.get(&key).unwrap().against, 0);
    assert_eq!(b.get(&key).unwrap().leans_yes(), Some(false));

    // A vote for the lean in between starts the run over.
    let mut mixed = Beliefs::default();
    for i in 0..12 {
        mixed.vote(&key, true, T0 + i, "signals");
    }
    for (i, yes) in [false, false, false, true, false, false, false]
        .into_iter()
        .enumerate()
    {
        mixed.vote(&key, yes, T0 + 12 + i as u64, "signals");
    }
    assert_eq!(shape(&mixed), Shape::Rate { yes: 13.0, no: 6.0 });

    // A belief with little behind it has no habit to break.
    let mut thin = Beliefs::default();
    for i in 0..5 {
        thin.vote(&key, true, T0 + i, "signals");
    }
    for i in 5..9 {
        thin.vote(&key, false, T0 + i, "signals");
    }
    assert_eq!(shape(&thin), Shape::Rate { yes: 5.0, no: 4.0 });

    // It works the other way too: a settled "no" that turns into "yes".
    let mut never = Beliefs::default();
    for i in 0..8 {
        never.vote(&key, false, T0 + i, "signals");
    }
    for i in 8..12 {
        never.vote(&key, true, T0 + i, "signals");
    }
    assert_eq!(shape(&never), Shape::Rate { yes: 4.0, no: 2.0 });
    // The run count is not written for a belief that has none.
    let saved = serde_json::to_string(&never).unwrap();
    assert!(!saved.contains("against"), "{saved}");
}

#[test]
fn a_habit_learned_while_gaming_is_due_only_while_gaming() {
    use habit::{chip_rule, due, parse_tail, skill_run, tail, when, Part};
    assert_eq!(tail(Part::Night, false), "night");
    assert_eq!(tail(Part::Night, true), "night.gaming");
    assert_eq!(parse_tail("night.gaming"), Some((Part::Night, true)));
    assert_eq!(parse_tail("evening"), Some((Part::Evening, false)));
    assert_eq!(parse_tail("night.work"), None);
    assert_eq!(parse_tail("noon"), None);
    assert_eq!(when(Part::Night, true), "at night while gaming");
    let ids: Vec<String> = skill_run("clip", 23, true, T0)
        .into_iter()
        .map(|s| s.subject.as_str().to_string())
        .collect();
    assert_eq!(
        ids,
        vec![
            "habit:clip/morning.gaming",
            "habit:clip/afternoon.gaming",
            "habit:clip/evening.gaming",
            "habit:clip/night.gaming",
        ]
    );
    let mut b = Beliefs::default();
    for i in 0..12 {
        for s in skill_run("clip", 23, true, T0 + i) {
            b.apply(&s);
        }
        for s in skill_run("report", 23, false, T0 + i) {
            b.apply(&s);
        }
    }
    let names = |gaming: bool| -> Vec<String> {
        due(&b, Part::Night, gaming, T0 + 12)
            .into_iter()
            .map(|h| h.chip_id())
            .collect()
    };
    assert_eq!(names(true), vec!["habit-night.gaming-clip"]);
    assert_eq!(names(false), vec!["habit-night-report"]);
    assert_eq!(
        chip_rule("habit-night.gaming-clip").unwrap().as_str(),
        "rule:habit/clip/night.gaming"
    );
    assert_eq!(chip_rule("habit-night.work-clip"), None);
    let listed = view::text(&view::view(&b, T0 + 12));
    assert!(
        listed.contains(
            "**Skill clip at night while gaming**: About 10 in 10 of its runs happen then."
        ),
        "{listed}"
    );
}

#[test]
fn a_skill_run_at_the_same_time_of_day_becomes_a_habit_for_that_part_only() {
    use habit::{due, skill_run, Part};
    assert_eq!(Part::of_hour(4), Part::Night);
    assert_eq!(Part::of_hour(5), Part::Morning);
    assert_eq!(Part::of_hour(12), Part::Afternoon);
    assert_eq!(Part::of_hour(17), Part::Evening);
    assert_eq!(Part::of_hour(22), Part::Night);
    let one: Vec<(String, Kind)> = skill_run("tidy", 19, false, T0)
        .into_iter()
        .map(|s| (s.subject.as_str().to_string(), s.kind))
        .collect();
    assert_eq!(
        one,
        vec![
            ("habit:tidy/morning".to_string(), Kind::Ignored),
            ("habit:tidy/afternoon".to_string(), Kind::Ignored),
            ("habit:tidy/evening".to_string(), Kind::Used),
            ("habit:tidy/night".to_string(), Kind::Ignored),
        ]
    );
    assert_eq!(skill_run("two words", 19, false, T0), Vec::new());

    let mut b = Beliefs::default();
    // Two evening runs are not a habit yet.
    for i in 0..2 {
        for s in skill_run("tidy", 19, false, T0 + i) {
            b.apply(&s);
        }
    }
    assert_eq!(due(&b, Part::Evening, false, T0 + 2), Vec::new());
    for i in 2..12 {
        for s in skill_run("tidy", 20, false, T0 + i) {
            b.apply(&s);
        }
    }
    // A skill run at all hours has no habit in any part.
    for (i, hour) in [8, 13, 19, 23].iter().cycle().take(16).enumerate() {
        for s in skill_run("scattered", *hour, false, T0 + i as u64) {
            b.apply(&s);
        }
    }
    let evening = due(&b, Part::Evening, false, T0 + 12);
    assert_eq!(evening.len(), 1);
    assert_eq!(evening[0].skill, "tidy");
    assert_eq!(evening[0].evidence, 12.0);
    assert!((evening[0].confidence - 0.816).abs() < 0.001, "{evening:?}");
    assert_eq!(evening[0].chip_id(), "habit-evening-tidy");
    for part in [Part::Morning, Part::Afternoon, Part::Night] {
        assert_eq!(due(&b, part, false, T0 + 12), Vec::new(), "{part:?}");
    }
    // It fades: three months on it is watched again, not suggested.
    assert_eq!(
        due(&b, Part::Evening, false, T0 + 3 * HALF_LIFE_MS),
        Vec::new()
    );
    // The user's "wrong" on the line ends it.
    b.mark_wrong(&subject("habit:tidy/evening"), T0 + 13);
    assert_eq!(due(&b, Part::Evening, false, T0 + 13), Vec::new());
}

#[test]
fn a_habit_chip_asks_for_the_skill_and_names_its_rule() {
    use habit::{chip, chip_rule, Habit, Part};
    let h = Habit {
        skill: "patch-notes".into(),
        part: Part::Night,
        gaming: false,
        confidence: 0.82,
        evidence: 12.0,
    };
    let skills = vec![crate::skill::SkillMd {
        name: "patch-notes".into(),
        slash: "/patch-notes".into(),
        ..Default::default()
    }];
    let c = chip(&h, &skills, 99.0).expect("chip");
    assert_eq!(
        (
            c.id.as_str(),
            c.label.as_str(),
            c.value.as_str(),
            c.hint.as_str(),
            c.score
        ),
        (
            "habit-night-patch-notes",
            "patch notes",
            "/patch-notes",
            "You often run this at night",
            99.0
        )
    );
    assert_eq!(chip(&h, &[], 99.0), None, "the skill was removed");
    assert_eq!(
        chip_rule(&c.id).map(|r| r.as_str().to_string()),
        Some("rule:habit/patch-notes/night".to_string())
    );
    assert_eq!(chip_rule("skill-patch-notes"), None);
    assert_eq!(chip_rule("habit-noon-patch-notes"), None);
    let p = h.proposal().expect("proposal");
    assert_eq!(
        (p.area, p.undo, p.hard),
        (decide::Area::Chips, Undo::OneClick, false)
    );

    let run = crate::run_metrics::RunMetrics {
        class: "skill:Patch Notes".into(),
        result: crate::outcome::OutcomeResult::Success,
        at: T0,
        ..Default::default()
    };
    let votes = sources::run_habit(&run, 23, false);
    assert_eq!(votes.len(), 4);
    assert_eq!(votes[3].subject.as_str(), "habit:patch-notes/night");
    assert_eq!(votes[3].kind, Kind::Used);
    let failed = crate::run_metrics::RunMetrics {
        result: crate::outcome::OutcomeResult::Failure,
        ..run.clone()
    };
    assert_eq!(sources::run_habit(&failed, 23, false), Vec::new());
    let late = crate::run_metrics::RunMetrics {
        corrections: 1,
        ..run.clone()
    };
    assert_eq!(sources::run_habit(&late, 23, false), Vec::new());
    let chat = crate::run_metrics::RunMetrics {
        class: "topic:patch notes".into(),
        ..run
    };
    assert_eq!(sources::run_habit(&chat, 23, false), Vec::new());
}

#[test]
fn the_settings_dial_and_halt_hold_what_auto_setup_would_change_on_its_own() {
    use super::decide::{Area, Dial, Reason, Situation, State, Verdict};
    use super::setup::weigh;
    use crate::autotune::plan::{Change, Moment, Plan};
    use crate::autotune::settings::{Key, Value};
    let change = |rule: &'static str, asked: bool| Change {
        key: Key::ChatObjectives,
        from: Some(Value::Bool(false)),
        to: Value::Bool(true),
        rule,
        asked,
        reason: "why".into(),
    };
    let plan = || Plan {
        apply: vec![change("wide_screen", false), change("answered", true)],
        suggest: vec![change("steam_found", false)],
        took_over: Vec::new(),
    };
    let rules = |changes: &[Change]| changes.iter().map(|c| c.rule).collect::<Vec<_>>();
    let run = |s: &mut State, now: Situation, moment: Moment| {
        let p = weigh(plan(), moment, &mut |p| Some(s.decide(p, now, T0)));
        (rules(&p.apply), rules(&p.suggest))
    };
    let calm = Situation::default();

    // No decision engine running: the plan stands.
    let p = weigh(plan(), Moment::Launch, &mut |_| None);
    assert_eq!(p, plan());

    // The dial at its default: the built-in rule acts with no yes answers.
    let mut s = State::default();
    assert_eq!(
        run(&mut s, calm, Moment::Launch),
        (vec!["wide_screen", "answered"], vec!["steam_found"])
    );
    let acted = s.log().next().unwrap();
    assert_eq!(
        (acted.rule.as_str(), acted.area, acted.verdict, acted.reason),
        (
            "rule:settings/wide_screen",
            Area::Settings,
            Verdict::Act,
            Reason::Sure
        )
    );
    // The user's own answer is never weighed.
    assert!(s.log().all(|d| d.rule.as_str() != "rule:settings/answered"));

    // Offer only: the change becomes a suggestion. The answer still applies.
    s.set_dial(Area::Settings, Dial::Offer);
    assert_eq!(
        run(&mut s, calm, Moment::Launch),
        (vec!["answered"], vec!["wide_screen", "steam_found"])
    );
    // Watch only: nothing is made and nothing is offered.
    s.set_dial(Area::Settings, Dial::Watch);
    assert_eq!(
        run(&mut s, calm, Moment::Launch),
        (vec!["answered"], vec![])
    );
    // Halt holds the change and leaves the suggestion.
    s.set_dial(Area::Settings, Dial::Act);
    let halted = Situation {
        halted: true,
        ..calm
    };
    assert_eq!(
        run(&mut s, halted, Moment::Launch),
        (vec!["answered"], vec!["steam_found"])
    );
    // First run is the user's own setup: nothing is weighed, whatever the dial.
    s.set_dial(Area::Settings, Dial::Watch);
    assert_eq!(
        run(&mut s, halted, Moment::FirstRun),
        (vec!["wide_screen", "answered"], vec!["steam_found"])
    );
    // A rule handed back to the app is weighed afresh.
    let rule = super::setup::rule("wide_screen").unwrap();
    s.set_dial(Area::Settings, Dial::Act);
    s.outcome(&rule, super::decide::Outcome::Undone, T0);
    s.outcome(
        &rule,
        super::decide::Outcome::Undone,
        T0 + 2 * 24 * 60 * 60 * 1_000,
    );
    assert_eq!(
        run(&mut s, calm, Moment::Launch),
        (vec!["answered"], vec!["steam_found"])
    );
    s.forgive(&rule);
    assert_eq!(
        run(&mut s, calm, Moment::Launch),
        (vec!["wide_screen", "answered"], vec!["steam_found"])
    );
}

#[test]
fn a_folder_new_to_the_engine_gets_one_head_start_from_the_old_logs() {
    use super::head_start::{claim, feed, signals, CHUNK, MARK};
    use crate::card_signals::{CardEvent, CardSignal};
    use crate::outcome::OutcomeResult;
    use crate::run_metrics::RunMetrics;
    const HOUR_MS: u64 = 60 * 60 * 1_000;

    // The claim is yes once, and never for a folder that already has beliefs
    // or had its mark (which Forget everything leaves in place).
    let dir = temp("head-start");
    assert!(claim(&dir));
    assert!(store::dir(&dir).join(MARK).exists());
    assert!(!claim(&dir));
    store::forget_all(&dir, T0 - 1).unwrap();
    assert!(!claim(&dir));
    let used = temp("head-start-used");
    fs::create_dir_all(store::dir(&used)).unwrap();
    fs::write(store::dir(&used).join(store::BELIEFS), "{}").unwrap();
    assert!(!claim(&used));
    assert!(store::dir(&used).join(MARK).exists());

    // Three old runs of one skill at 08:00, one failed run, a card the user
    // asked for more of, and one run written after the engine started.
    let run = |n: u64, result: OutcomeResult, at: u64| RunMetrics {
        run: format!("chat-a:{n}"),
        class: "skill:weekly-report".into(),
        result,
        model: "grok-code".into(),
        finished_at: at,
        at,
        ..RunMetrics::default()
    };
    let day = 24 * HOUR_MS;
    let eight = T0 - T0 % day + 8 * HOUR_MS;
    let started = eight + 10 * day;
    let runs = vec![
        run(1, OutcomeResult::Success, eight),
        run(2, OutcomeResult::Success, eight + day),
        run(3, OutcomeResult::Failure, eight + 2 * day),
        run(4, OutcomeResult::Success, eight + 3 * day),
        run(5, OutcomeResult::Success, started + 1),
    ];
    let cards = vec![CardSignal {
        ts: eight + HOUR_MS,
        kind: "suggestion".into(),
        group: "run:nightly".into(),
        event: CardEvent::More,
        card_id: "c1".into(),
        source_id: String::new(),
        after_open: None,
    }];
    let hour = |at: u64| ((at % day) / HOUR_MS) as u32;
    let old = signals(&runs, &cards, started, hour);
    // Oldest first, and nothing from after the start.
    assert!(old.windows(2).all(|w| w[0].at_ms <= w[1].at_ms));
    assert!(old.iter().all(|s| s.at_ms < started));
    let count = |kind: Kind, subject: &str| {
        old.iter()
            .filter(|s| s.kind == kind && s.subject.as_str() == subject)
            .count()
    };
    assert_eq!(count(Kind::Succeeded, "skill:weekly-report"), 3);
    assert_eq!(count(Kind::Failed, "skill:weekly-report"), 1);
    assert_eq!(count(Kind::Succeeded, "model:grok-code"), 3);
    assert_eq!(count(Kind::Liked, "card:suggestion"), 1);
    assert_eq!(count(Kind::Liked, "card-group:run:nightly"), 1);
    // The three good runs vote for the morning habit; the failed one doesn't.
    let habit = old
        .iter()
        .filter(|s| s.subject.as_str() == "habit:weekly-report/morning")
        .count();
    assert_eq!(habit, 3);

    // Fed to a real engine in small steps, nothing is dropped: more signals
    // than one chunk all reach the belief file.
    let many: Vec<RunMetrics> = (0..(CHUNK as u64 + 50))
        .map(|n| run(100 + n, OutcomeResult::Success, eight + n))
        .collect();
    let mut engine = Engine::open(&dir);
    let fed = signals(&many, &[], started, hour);
    feed(fed, started, |step| step(&mut engine));
    assert_eq!(engine.dropped(), 0);
    let saved = store::load_beliefs(&dir);
    let skill = saved.get(&subject("skill:weekly-report")).unwrap();
    assert_eq!(
        skill.shape,
        Shape::Rate {
            yes: 250.0,
            no: 0.0
        }
    );
}

#[test]
fn a_backup_moves_what_was_learned_to_another_folder_and_the_import_can_be_put_back() {
    use super::backup::{self, BAD_BACKUP, NEWER_BACKUP, NO_BACKUP, NO_RESTORE, RESTORE};
    use super::decide::{Area, Dial};
    let pick = |id: &str| Signal::new(T0, Kind::Picked, subject(id));

    // The old PC: two picks of one chip, Settings on offer only.
    let old = temp("backup-old");
    let mut a = Engine::open(&old);
    a.record(pick("chip:brief"));
    a.record(pick("chip:brief"));
    decide::with_state(&old, |s| s.set_dial(Area::Settings, Dial::Offer));
    // Nothing was saved yet: the backup saves what waits first.
    let file = a.export(T0).unwrap();
    assert_eq!(file, old.join("learned-backup.json"));
    let saved: backup::Backup = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((saved.version, saved.made_ms), (1, T0));
    assert_eq!(
        saved.beliefs.get(&subject("chip:brief")).unwrap().shape,
        Shape::Rate { yes: 2.0, no: 0.0 }
    );

    // The new PC learned one thing of its own, still unsaved.
    let new = temp("backup-new");
    let mut b = Engine::open(&new);
    assert_eq!(b.import(T0), Err(NO_BACKUP.to_string()));
    b.record(pick("chip:patch-notes"));
    fs::copy(&file, new.join("learned-backup.json")).unwrap();
    assert_eq!(b.import(T0 + 1), Ok(1));
    // It now holds what the old PC held, and nothing of its own.
    for beliefs in [b.beliefs().clone(), store::load_beliefs(&new)] {
        assert_eq!(beliefs, saved.beliefs);
    }
    assert_eq!(decide::load(&new).dial(Area::Settings), Dial::Offer);
    // A later save does not bring the replaced line back.
    b.flush(T0 + 2);
    assert_eq!(store::load_beliefs(&new), saved.beliefs);

    // Putting it back: the new PC's own line and its own dial, once.
    assert_eq!(b.restore(), Ok(()));
    assert_eq!(b.beliefs().len(), 1);
    assert_eq!(
        store::load_beliefs(&new)
            .get(&subject("chip:patch-notes"))
            .unwrap()
            .shape,
        Shape::Rate { yes: 1.0, no: 0.0 }
    );
    assert_eq!(decide::load(&new).dial(Area::Settings), Dial::Act);
    assert!(!store::dir(&new).join(RESTORE).exists());
    assert_eq!(b.restore(), Err(NO_RESTORE.to_string()));

    // A file that can't be read, or from a newer app, changes nothing and
    // leaves no restore point.
    let before = store::load_beliefs(&new);
    for (text, why) in [
        ("not a backup", BAD_BACKUP),
        (r#"{"version":1,"made_ms":"soon"}"#, BAD_BACKUP),
        (
            r#"{"version":2,"made_ms":1,"beliefs":{},"decisions":{},"extra":true}"#,
            NEWER_BACKUP,
        ),
    ] {
        fs::write(new.join("learned-backup.json"), text).unwrap();
        assert_eq!(b.import(T0 + 3), Err(why.to_string()), "{text}");
        assert_eq!(store::load_beliefs(&new), before);
        assert!(!store::dir(&new).join(RESTORE).exists());
    }

    // Forget everything takes the restore point with it. The backup file is
    // the user's own and stays.
    fs::copy(&file, new.join("learned-backup.json")).unwrap();
    assert_eq!(b.import(T0 + 4), Ok(1));
    assert!(store::dir(&new).join(RESTORE).exists());
    b.forget_all(T0 + 5).unwrap();
    assert!(!store::dir(&new).join(RESTORE).exists());
    assert_eq!(b.restore(), Err(NO_RESTORE.to_string()));
    assert!(new.join("learned-backup.json").exists());
}

#[test]
fn an_import_or_put_back_that_cannot_write_the_decisions_fails_and_keeps_the_restore_point() {
    use super::backup::RESTORE;
    use super::decide::{Area, Dial};
    let pick = |id: &str| Signal::new(T0, Kind::Picked, subject(id));

    let old = temp("backup-half-old");
    let mut a = Engine::open(&old);
    a.record(pick("chip:brief"));
    decide::with_state(&old, |s| s.set_dial(Area::Settings, Dial::Offer));
    let file = a.export(T0).unwrap();

    // This PC holds one line and one dial of its own, both saved.
    let new = temp("backup-half-new");
    let mut b = Engine::open(&new);
    b.record(pick("chip:patch-notes"));
    b.flush(T0);
    decide::with_state(&new, |s| s.set_dial(Area::Skills, Dial::Watch));
    let own = decide::load(&new);
    fs::copy(&file, new.join("learned-backup.json")).unwrap();

    assert_eq!(b.import(T0 + 1), Ok(1));
    assert_eq!(decide::load(&new).dial(Area::Settings), Dial::Offer);
    let point = store::dir(&new).join(RESTORE);
    assert!(point.exists());

    // A folder where the decisions file goes: its write cannot land.
    let decisions = store::dir(&new).join(decide::FILE);
    let aside = store::dir(&new).join("decisions.aside");
    let block = |on: bool| {
        if on {
            fs::rename(&decisions, &aside).unwrap();
            fs::create_dir_all(decisions.join("in-the-way")).unwrap();
        } else {
            fs::remove_dir_all(&decisions).unwrap();
            fs::rename(&aside, &decisions).unwrap();
        }
    };

    // Putting it back cannot write the decisions, so it fails, the point is
    // kept, and the lines stay the imported ones here and in the folder.
    block(true);
    assert!(
        b.restore().is_err(),
        "a put back that could not write the decisions must not say it worked"
    );
    assert!(point.exists());
    assert_eq!(store::load_beliefs(&new).len(), 1);
    assert!(store::load_beliefs(&new)
        .get(&subject("chip:brief"))
        .is_some());
    assert_eq!(b.beliefs(), &store::load_beliefs(&new));
    block(false);
    // The same point then puts all of it back, once.
    assert_eq!(b.restore(), Ok(()));
    assert_eq!(
        store::load_beliefs(&new)
            .get(&subject("chip:patch-notes"))
            .unwrap()
            .shape,
        Shape::Rate { yes: 1.0, no: 0.0 }
    );
    assert_eq!(store::load_beliefs(&new).len(), 1);
    assert_eq!(decide::load(&new), own);
    assert_eq!(decide::load(&new).dial(Area::Skills), Dial::Watch);
    assert!(!point.exists());

    // An import that cannot write the decisions fails the same way.
    block(true);
    assert!(
        b.import(T0 + 2).is_err(),
        "an import that could not write the decisions must not say it worked"
    );
    assert!(point.exists());
    assert_eq!(store::load_beliefs(&new).len(), 1);
    assert!(store::load_beliefs(&new)
        .get(&subject("chip:patch-notes"))
        .is_some());
    assert_eq!(b.beliefs(), &store::load_beliefs(&new));
}

#[test]
fn an_experiment_is_one_try_a_day_and_not_the_same_thing_for_two_weeks() {
    use super::decide::{Area, Dial, Outcome, Situation, State};
    use super::experiment::{PER_DAY, REST_MS};
    const DAY: u64 = 24 * 60 * 60 * 1_000;
    let day0 = T0 - T0 % DAY;
    let (a, b) = (
        subject("rule:habit/a/morning"),
        subject("rule:habit/b/morning"),
    );
    let calm = Situation::default();
    let mut s = State::default();
    assert_eq!((PER_DAY, REST_MS), (1, 14 * DAY));

    // Nothing is tried while something holds the app back, and a refusal
    // does not use up the day.
    for held in [
        Situation { busy: true, ..calm },
        Situation {
            quiet: true,
            ..calm
        },
        Situation {
            halted: true,
            ..calm
        },
    ] {
        assert!(!s.try_once(Area::Chips, &a, held, day0));
    }
    s.set_dial(Area::Chips, Dial::Offer);
    assert!(!s.try_once(Area::Chips, &a, calm, day0));
    s.set_dial(Area::Chips, Dial::Act);

    // The first rule asked takes the day and keeps it; a second one waits.
    assert!(s.try_once(Area::Chips, &a, calm, day0));
    assert!(s.try_once(Area::Chips, &a, calm, day0 + 1_000));
    assert!(!s.try_once(Area::Chips, &b, calm, day0 + 2_000));
    // Today's try goes away while the app is busy and comes back after.
    assert!(!s.try_once(
        Area::Chips,
        &a,
        Situation { busy: true, ..calm },
        day0 + 3_000
    ));
    assert!(s.try_once(Area::Chips, &a, calm, day0 + 4_000));

    // The next day the first one rests and the other gets its turn.
    assert!(!s.try_once(Area::Chips, &a, calm, day0 + DAY));
    assert!(s.try_once(Area::Chips, &b, calm, day0 + DAY));
    // A no to today's try ends it at once.
    s.outcome(&b, Outcome::Declined, day0 + DAY + 1_000);
    assert!(!s.try_once(Area::Chips, &b, calm, day0 + DAY + 2_000));

    // Two weeks after its try, the first may be tried again.
    assert!(!s.try_once(Area::Chips, &a, calm, day0 + REST_MS - 1));
    assert!(s.try_once(Area::Chips, &a, calm, day0 + REST_MS));

    // Each try is written down once, when it starts: not when it is
    // refused, and not each time its chip is drawn again.
    let logged: Vec<_> = s
        .log()
        .map(|d| (d.at_ms, d.rule.clone(), d.area, d.verdict, d.reason))
        .collect();
    let tried = |at: u64, rule: &Subject| {
        (
            at,
            rule.clone(),
            Area::Chips,
            super::decide::Verdict::Offer,
            super::decide::Reason::Trying,
        )
    };
    assert_eq!(
        logged,
        vec![
            tried(day0, &a),
            tried(day0 + DAY, &b),
            tried(day0 + REST_MS, &a)
        ]
    );

    // The tries are kept with the rest of the decision state.
    let back: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(back, s);
}

#[test]
fn a_habit_seen_twice_or_at_mixed_times_is_unsure_and_three_clean_runs_are_due() {
    use super::habit::{self, Part};
    let mut beliefs = Beliefs::default();
    let mut runs = |skill: &str, n: usize, hour: u32| {
        for _ in 0..n {
            for s in habit::skill_run(skill, hour, false, T0) {
                beliefs.apply(&s);
            }
        }
    };
    runs("once", 1, 8);
    runs("twice", 2, 8);
    runs("thrice", 3, 8);
    runs("often", 4, 8);
    runs("evenings", 2, 19);
    // Three mornings and two evenings: it leans to the morning, not surely.
    runs("mixed", 3, 8);
    runs("mixed", 2, 19);
    let names =
        |list: Vec<habit::Habit>| -> Vec<String> { list.into_iter().map(|h| h.skill).collect() };
    // The likelier one first. One run is too little to try.
    assert_eq!(
        names(habit::unsure(&beliefs, Part::Morning, false, T0)),
        vec!["twice".to_string(), "mixed".to_string()]
    );
    assert_eq!(
        names(habit::due(&beliefs, Part::Morning, false, T0)),
        vec!["often".to_string(), "thrice".to_string()]
    );
    assert_eq!(
        names(habit::unsure(&beliefs, Part::Evening, false, T0)),
        vec!["evenings".to_string()]
    );
    assert_eq!(habit::unsure(&beliefs, Part::Morning, true, T0), Vec::new());

    // Its chip is the habit's own chip, and says it is a try.
    let skills = vec![crate::SkillMd {
        name: "twice".into(),
        slash: "/twice".into(),
        ..Default::default()
    }];
    let unsure = habit::unsure(&beliefs, Part::Morning, false, T0);
    let chip = habit::trial_chip(&unsure[0], &skills, 5.0).unwrap();
    assert_eq!(chip.id, "habit-morning-twice");
    assert_eq!(
        chip.hint,
        "Trying this: you sometimes run it in the morning"
    );
    assert_eq!(habit::chip_rule(&chip.id), unsure[0].rule());
    assert_eq!(habit::trial_chip(&unsure[1], &skills, 5.0), None);
}

#[test]
fn a_yes_to_a_waiting_offer_lets_it_through_once_and_a_no_rests_it() {
    use super::decide::{
        Area, Dial, Proposal, Reason, Situation, State, Verdict, ASK_FRESH_MS, REST_MS,
    };
    let rule = Subject::new("rule", "router/chat:default/order").unwrap();
    let p = Proposal {
        area: Area::Router,
        rule: rule.clone(),
        confidence: 1.0,
        evidence: 60.0,
        undo: Undo::OneClick,
        value: 0.2,
        hard: false,
        helps: None,
        hurts: None,
        tested: true,
    };
    let calm = Situation::default();
    let said = |s: &mut State, p: &Proposal, now: Situation, at: u64| {
        let d = s.decide(p, now, at);
        (d.verdict, d.reason)
    };
    let t = 1_800_000_000_000u64;
    let mut s = State::default();
    // Nothing asked yet, so there is nothing to answer.
    assert_eq!(s.asks(t), vec![]);
    assert!(!s.answer(&rule, true, t));
    s.set_dial(Area::Router, Dial::Offer);
    assert_eq!(
        said(&mut s, &p, calm, t),
        (Verdict::Offer, Reason::DialOffer)
    );
    assert_eq!(s.asks(t), vec![(rule.clone(), Reason::DialOffer)]);
    // An offer nobody weighed again for a week is gone.
    assert_eq!(s.asks(t + ASK_FRESH_MS - 1).len(), 1);
    assert_eq!(s.asks(t + ASK_FRESH_MS), vec![]);

    // Yes: it stops waiting, and Halt still holds it.
    assert!(s.answer(&rule, true, t + 1));
    assert_eq!(s.asks(t + 1), vec![]);
    assert!(!s.answer(&rule, true, t + 1));
    let halted = Situation {
        halted: true,
        ..calm
    };
    assert_eq!(
        said(&mut s, &p, halted, t + 2),
        (Verdict::Offer, Reason::DialOffer)
    );
    // The always-ask list is never answered from here.
    let hard = Proposal {
        hard: true,
        ..p.clone()
    };
    assert_eq!(
        said(&mut s, &hard, calm, t + 3),
        (Verdict::Offer, Reason::AlwaysAsks)
    );
    // It goes through once, with the dial still on offer, in quiet hours,
    // and without spending one of the day's own changes.
    let quiet = Situation {
        quiet: true,
        ..calm
    };
    assert_eq!(
        said(&mut s, &p, quiet, t + 4),
        (Verdict::Act, Reason::YouSaidYes)
    );
    assert_eq!(s.budget_left(t + 4), decide::ACTS_PER_DAY);
    assert_eq!(s.score().score(Area::Router, t + 4).now, Some(100));
    // The yes is spent: the next one asks again.
    assert_eq!(
        said(&mut s, &p, calm, t + 5),
        (Verdict::Offer, Reason::DialOffer)
    );

    // No: it rests a month, and nothing waits meanwhile.
    assert!(s.answer(&rule, false, t + 6));
    assert_eq!(s.asks(t + 6), vec![]);
    assert_eq!(
        said(&mut s, &p, calm, t + 7),
        (Verdict::Wait, Reason::Resting)
    );
    assert_eq!(
        said(&mut s, &p, calm, t + 6 + REST_MS),
        (Verdict::Offer, Reason::DialOffer)
    );

    // Areas with cards of their own are not answered from the list.
    let settings = Proposal {
        area: Area::Settings,
        rule: Subject::new("rule", "settings/text-size").unwrap(),
        tested: false,
        ..p.clone()
    };
    assert_eq!(
        said(&mut s, &settings, calm, t + 8),
        (Verdict::Offer, Reason::Shadow)
    );
    assert!(!s.answer(&settings.rule, true, t + 8));

    // The yes survives a save and a load.
    let mut s = State::default();
    s.set_dial(Area::Router, Dial::Offer);
    s.decide(&p, calm, t);
    assert!(s.answer(&rule, true, t));
    let mut back: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(
        said(&mut back, &p, calm, t + 1),
        (Verdict::Act, Reason::YouSaidYes)
    );
}

#[test]
fn contextual_cards_drive_habits_beliefs_and_briefs_while_filtering_raw_chat_noise() {
    use crate::amr::{remember_context, AmrStore, ContextCard, Node, NodeType};

    let now = 1_800_000_000_000u64;
    let dir = temp("context-habits");
    let store = AmrStore::at(dir.join("amr"));
    remember_context(
        &store,
        &ContextCard {
            summary: "Runs cargo check before full builds in Rust workspaces".into(),
            why_saved: "Catches type errors faster during iterative edits".into(),
            learned: "Prefers running cargo check and clippy before full release builds".into(),
            continue_learning:
                "Verify whether cargo check catches all workspace feature errors first".into(),
            category: "work".into(),
            source: "reflect:context".into(),
            tags: vec!["context".into(), "rust".into()],
            confidence: 0.85,
            node_type: Some(NodeType::Routine),
            ..Default::default()
        },
        now,
    )
    .expect("remember context card");

    // Legacy raw chat / QA / chitchat noise nodes that must never enter habits or beliefs.
    let noise_qa = Node {
        id: "noise-qa".into(),
        node_type: NodeType::Fact,
        source: "chat:qa#1".into(),
        confidence: 0.9,
        body: "QA check: reply with just the word ok.".into(),
        ..Default::default()
    };
    let noise_cmd = Node {
        id: "noise-cmd".into(),
        node_type: NodeType::Routine,
        source: "reflect:fallback".into(),
        confidence: 0.9,
        body: "Run the shell command ls -la".into(),
        continue_learning: "QA check: reply with just ok".into(),
        ..Default::default()
    };
    let noise_lol = Node {
        id: "noise-lol".into(),
        node_type: NodeType::Preference,
        source: "chat:banter#2".into(),
        confidence: 0.9,
        body: "lol".into(),
        ..Default::default()
    };

    let (mut nodes, _) = store.recallable();
    nodes.extend([noise_qa, noise_cmd, noise_lol]);

    let extracted = habit::extract_context_habits(&nodes, now);
    assert_eq!(extracted.len(), 1, "only clean contextual node survives");
    assert_eq!(extracted[0].category, "work");
    assert!(extracted[0].has_active_loop());
    assert!(extracted[0].learned.contains("cargo check"));

    // The same card sealed, or from a source kept off the profile: no votes.
    let clean = nodes
        .iter()
        .find(|n| n.category == "work")
        .cloned()
        .expect("the clean card");
    let kept_out = [
        Node {
            sensitivity: crate::amr::Sensitivity::Personal,
            ..clean.clone()
        },
        Node {
            source: "scope:apps".into(),
            ..clean
        },
    ];
    assert_eq!(habit::context_habit_signals(&kept_out, now), Vec::new());

    let mut beliefs = Beliefs::default();
    assert_eq!(beliefs.apply_context_nodes(&nodes, now), 1);
    assert_eq!(beliefs.active_context_loop_count(now), 1);
    let sub = extracted[0].subject().expect("context subject");
    let loop_sub = extracted[0].loop_subject().expect("loop subject");
    assert!(beliefs.get(&sub).is_some());
    assert!(beliefs.get(&loop_sub).is_some());

    // View renders contextual beliefs without leaking raw text into Subject ids.
    let view = super::view::view(&beliefs, now);
    assert!(view.rows.iter().any(|r| r.key == sub.as_str()));
    assert!(view
        .rows
        .iter()
        .any(|r| r.key == loop_sub.as_str() && r.title.contains("Continue-learning loop")));

    // Marking the loop wrong suppresses it from hub contextual habits and behavioral briefs.
    let brief_before = super::hub::behavioral_brief_in(&dir, Some(&beliefs), now, 800);
    assert!(brief_before.contains("Active continue-learning loops:"));
    assert!(brief_before.contains("cargo check"));
    assert!(!brief_before.contains("QA check"));
    assert!(!brief_before.contains("shell command"));

    beliefs.mark_wrong(&loop_sub, now + 1);
    assert!(super::hub::context_habits_in(&dir, Some(&beliefs), now + 1).is_empty());
    assert_eq!(
        super::hub::behavioral_brief_in(&dir, Some(&beliefs), now + 1, 800),
        ""
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_late_vote_weighs_what_is_left_of_it() {
    let key = subject("skill:tidy-up");
    let mut b = Beliefs::default();
    votes(&mut b, &key, 1, 0, T0 + HALF_LIFE_MS);
    // Two half-lives late: a quarter of a vote.
    assert!(b.vote(&key, true, T0 - HALF_LIFE_MS, "test"));
    close(b.get(&key).unwrap().evidence(T0 + HALF_LIFE_MS), 1.25);
    // Seven late is under a hundredth: nothing, and no change to report.
    assert!(!b.vote(&key, false, T0 - 6 * HALF_LIFE_MS, "test"));
    assert_eq!(
        b.get(&key).unwrap().shape,
        Shape::Rate { yes: 1.25, no: 0.0 }
    );
    assert_eq!(b.get(&key).unwrap().last_ms, T0 + HALF_LIFE_MS);

    // A late reading moves an average by the same share: 100, then half of
    // a 40.
    let speed = subject("speed:local");
    assert!(b.measure(&speed, 100.0, T0 + HALF_LIFE_MS, "test"));
    assert!(b.measure(&speed, 40.0, T0, "test"));
    let Shape::Level { mean, n } = b.get(&speed).unwrap().shape else {
        panic!("not a level");
    };
    close(n, 1.5);
    close(mean, 80.0);
    assert_eq!(b.get(&speed).unwrap().last_ms, T0 + HALF_LIFE_MS);
    assert!(!b.measure(&speed, 40.0, T0 - 6 * HALF_LIFE_MS, "test"));
}

#[test]
fn late_votes_neither_break_a_habit_nor_reset_a_break_in_progress() {
    use belief::BREAK_RUN;
    let key = subject("habit:tidy/evening");
    let now = T0 + HALF_LIFE_MS;
    let mut b = Beliefs::default();
    votes(&mut b, &key, 12, 0, now);
    // Six late no votes, more than a break takes: three votes' worth.
    for _ in 0..6 {
        assert!(b.vote(&key, false, T0, "test"));
    }
    assert_eq!(
        b.get(&key).unwrap().shape,
        Shape::Rate { yes: 12.0, no: 3.0 }
    );
    assert_eq!(b.get(&key).unwrap().against, 0);
    // Three real ones start a run. A late yes in the middle leaves it be,
    // and the fourth breaks the habit.
    for _ in 1..BREAK_RUN {
        b.vote(&key, false, now, "test");
    }
    b.vote(&key, true, T0, "test");
    assert_eq!(b.get(&key).unwrap().against, 3);
    b.vote(&key, false, now, "test");
    assert_eq!(b.get(&key).unwrap().leans_yes(), Some(false));

    // The user's own word is not touched by a late vote either.
    let (rule, wrong) = (subject("habit:a/evening"), subject("habit:b/evening"));
    votes(&mut b, &rule, 1, 0, now);
    assert!(b.pin(&rule, now));
    b.mark_wrong(&wrong, now);
    for key in [&rule, &wrong] {
        let before = b.get(key).cloned();
        assert!(!b.vote(key, false, T0, "test"));
        assert_eq!(b.get(key).cloned(), before);
    }
}

#[test]
fn a_signal_from_before_the_last_forget_never_brings_a_line_back() {
    let dir = temp("forget-floor");
    let key = subject("skill:tidy-up");
    let used = |at| Signal::new(at, Kind::Used, key.clone());
    let mut e = Engine::open(&dir);
    assert!(e.record(used(T0)));
    e.forget(&key, T0 + 100);
    assert!(!e.record(used(T0 + 50)));
    // A newer signal starts the line fresh; the floor holds after it too.
    assert!(e.record(used(T0 + 200)));
    assert!(!e.record(used(T0 + 100)));
    assert_eq!(
        e.beliefs().get(&key).unwrap().shape,
        Shape::Rate { yes: 1.0, no: 0.0 }
    );
    // Forget everything: no line is left to hold the time, a file does.
    e.forget_all(T0 + 300).unwrap();
    assert!(!e.record(used(T0 + 300)));
    assert_eq!(e.beliefs().len(), 0);
    e.flush(T0 + 300);
    drop(e);
    let mut e = Engine::open(&dir);
    assert!(!e.record(used(T0 + 250)));
    assert_eq!(e.beliefs().len(), 0);
    assert!(e.record(used(T0 + 301)));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_card_revision_counts_once_across_a_restart() {
    let dir = temp("revision");
    let key = subject("context:work/0123456789abcdef");
    let card = |at, rev| {
        let mut s = Signal::new(at, Kind::Used, key.clone());
        s.rev = Some(rev);
        s
    };
    let yes = |e: &Engine| match e.beliefs().get(&key).unwrap().shape {
        Shape::Rate { yes, .. } => yes,
        Shape::Level { .. } => panic!("not a rate"),
    };
    let mut e = Engine::open(&dir);
    assert!(e.record(card(T0, 7)));
    assert!(!e.record(card(T0 + 1, 7)));
    e.flush(T0 + 1);
    drop(e);
    let mut e = Engine::open(&dir);
    assert!(!e.record(card(T0 + 2, 7)));
    close(yes(&e), 1.0);
    // The card says something new.
    assert!(e.record(card(T0 + 3, 8)));
    close(yes(&e), 2.0);
    // Forgotten: the same card seen again does not bring it back.
    e.forget(&key, T0 + 4);
    assert!(!e.record(card(T0 + 5, 8)));
    close(yes(&e), 0.0);
    let _ = fs::remove_dir_all(&dir);
}
