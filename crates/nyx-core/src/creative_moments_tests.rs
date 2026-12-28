use super::*;
use crate::local_governor::{background_image_hold, Signals, VramLock};
use crate::local_profile::PowerInfo;

fn chat(text: &str) -> Inspiration {
    Inspiration {
        source: Source::Chat,
        text: text.into(),
        conversation_id: Some("shell-1".into()),
    }
}

#[test]
fn off_by_default_and_turning_it_off_ends_a_running_turn() {
    let mut s = State::default();
    assert_eq!(s.hold(10, "2026-12-28"), Some("Creative Moments is off"));
    assert!(!s.cloud);
    s.apply(Action::Enable);
    let rev = s.revision;
    assert_eq!(s.hold(10, "2026-12-28"), None);
    assert!(s.still_allowed(rev));
    s.apply(Action::Mute);
    assert!(!s.still_allowed(rev));
    assert_eq!(s.hold(40, "2026-12-28"), Some("Creative Moments is off"));
    s.apply(Action::Enable);
    // Back on, but the run that started before the change stays ended.
    assert!(!s.still_allowed(rev));
}

#[test]
fn yes_and_no_both_count_as_an_answer() {
    assert!(!State::default().answered());
    for action in [Action::Enable, Action::Mute] {
        let mut s = State::default();
        s.apply(action);
        assert!(s.answered());
    }
}

#[test]
fn a_file_saved_with_a_snooze_still_loads() {
    let s: State = serde_json::from_str(
        r#"{"enabled":true,"cloud":true,"snoozedUntil":99,"revision":3,"dailyCapCents":2,"monthlyCapCents":6}"#,
    )
    .unwrap();
    assert!(s.enabled && s.cloud && s.answered());
    assert_eq!((s.daily_cap_cents, s.monthly_cap_cents), (2, 6));
    assert_eq!(s.hold(10, "2026-12-28"), None);
}

#[test]
fn cloud_spending_needs_opt_in_and_stops_at_daily_and_monthly_caps() {
    let mut s = State::default();
    s.apply(Action::Enable);
    assert!(s.reserve_cloud(s.revision, "2026-12-01").is_err());
    s.apply(Action::CloudOn);
    s.monthly_cap_cents = 6;
    let rev = s.revision;
    assert_eq!(s.reserve_cloud(rev, "2026-12-01"), Ok(()));
    assert_eq!(s.reserve_cloud(rev, "2026-12-01"), Ok(()));
    assert!(s.reserve_cloud(rev, "2026-12-01").is_err());
    assert_eq!(s.spent_day("2026-12-01"), 4);
    assert_eq!(s.reserve_cloud(rev, "2026-12-02"), Ok(()));
    assert!(s.reserve_cloud(rev, "2026-12-03").is_err());
    assert_eq!(s.spent_month("2026-12-03"), 6);
    // Moving the clock back doesn't free spending.
    assert!(s.reserve_cloud(rev, "2026-11-30").is_err());
    assert_eq!(s.reserve_cloud(rev, "2027-01-01"), Ok(()));
    assert_eq!(s.spent_month("2027-01-01"), 2);
}

#[test]
fn pictures_stay_occasional() {
    let mut s = State::default();
    s.apply(Action::Enable);
    let start = 10 * DAY_MS;
    for i in 0..2 {
        let now = start + i * BETWEEN_MS;
        assert_eq!(s.hold(now, "2026-12-28"), None);
        s.start_attempt(now, "2026-12-28");
        s.delivered(
            "games",
            Delivered {
                conversation_id: "shell-1".into(),
                picture: std::env::temp_dir().join("a.png").display().to_string(),
                caption: "Hello".into(),
                at_ms: now,
            },
            "2026-12-28",
        );
        assert_eq!(
            s.hold(now + 1, "2026-12-28"),
            Some(if i == 0 {
                "a picture was shared recently"
            } else {
                "today's pictures are done"
            })
        );
    }
    assert_eq!(
        s.hold(start + 2 * BETWEEN_MS, "2026-12-28"),
        Some("today's pictures are done")
    );
    assert_eq!(s.hold(start + DAY_MS, "2026-12-29"), None);
}

#[test]
fn a_picture_shared_after_midnight_counts_on_the_new_day() {
    let mut s = State::default();
    s.apply(Action::Enable);
    let picture = |at_ms| Delivered {
        conversation_id: "shell-1".into(),
        picture: std::env::temp_dir().join("a.png").display().to_string(),
        caption: "Hello".into(),
        at_ms,
    };
    let start = 10 * DAY_MS;
    s.start_attempt(start, "2026-12-28");
    s.delivered("games", picture(start), "2026-12-28");
    s.start_attempt(start + BETWEEN_MS, "2026-12-28");
    s.delivered("music", picture(start + BETWEEN_MS + 1), "2026-12-29");
    assert_eq!(s.day, "2026-12-29");
    assert_eq!(s.delivered_today, 1);

    let next = start + 2 * BETWEEN_MS + 1;
    assert_eq!(s.hold(next, "2026-12-29"), None);
    s.start_attempt(next, "2026-12-29");
    s.delivered("outdoors", picture(next), "2026-12-29");
    assert_eq!(s.delivered_today, 2);
    assert_eq!(
        s.hold(next + BETWEEN_MS, "2026-12-29"),
        Some("today's pictures are done")
    );
}

#[test]
fn ideas_use_topics_without_copying_private_text() {
    let idea = choose(
        &[chat("I played chess with a friend at 42 Example Street")],
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(idea.topic, "games");
    assert_eq!(idea.conversation_id.as_deref(), Some("shell-1"));
    assert!(!idea.prompt.contains("Example Street"));
    assert!(choose(&[chat("The funeral was after our music concert")], &[], &[]).is_none());
    assert!(choose(&[chat("catalog")], &[], &[]).is_none());
    assert!(choose(&[chat("my cat")], &[], &["cats".into(), "cat".into()]).is_none());

    let sources = [chat("music"), chat("hiking")];
    assert_eq!(
        choose(&sources, &["music".into()], &[]).unwrap().topic,
        "outdoors"
    );
    let game = Inspiration {
        source: Source::Game,
        text: "some-game".into(),
        conversation_id: None,
    };
    assert_eq!(choose(&[game], &[], &[]).unwrap().topic, "games");
}

#[test]
fn saved_message_round_trips() {
    let m = message("A picture for you.", "/home/user/media/a.png");
    assert_eq!(
        parse_message(&m),
        Some(("A picture for you.", "/home/user/media/a.png"))
    );
    assert_eq!(parse_message("Just a message"), None);
}

#[test]
fn background_pictures_need_idle_ac_and_a_free_gpu() {
    let good = Signals {
        idle_secs: Some(300),
        power: Some(PowerInfo {
            battery: true,
            on_ac: true,
            percent: Some(80),
            power_saver: false,
        }),
        external_gpu_pct: Some(14),
        ..Default::default()
    };
    assert_eq!(background_image_hold(&good), None);
    let mut s = good.clone();
    s.idle_secs = Some(299);
    assert!(background_image_hold(&s).is_some());
    s.idle_secs = None;
    assert!(background_image_hold(&s).is_some());
    let mut s = good.clone();
    s.external_gpu_pct = Some(15);
    assert!(background_image_hold(&s).is_some());
    s.external_gpu_pct = None;
    assert!(background_image_hold(&s).is_some());
    let mut s = good.clone();
    s.power.as_mut().unwrap().on_ac = false;
    assert!(background_image_hold(&s).is_some());
    s.power = None;
    assert!(background_image_hold(&s).is_some());
}

#[test]
fn a_local_model_preempts_the_background_picture_and_waits_for_release() {
    let lock = VramLock::new();
    let image = lock.try_image().unwrap();
    std::thread::scope(|scope| {
        let refused = scope.spawn(|| lock.enter_model(false).is_err());
        assert!(refused.join().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let l = &lock;
        let waiter = scope.spawn(move || {
            let permit = l.enter_model(true).unwrap();
            tx.send(()).unwrap();
            drop(permit);
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !image.preempted() && std::time::Instant::now() < end {
            std::thread::yield_now();
        }
        assert!(image.preempted());
        assert!(rx.try_recv().is_err());
        drop(image);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        waiter.join().unwrap();
    });
    let model = lock.enter_model(true).unwrap();
    assert!(lock.try_image().is_none());
    drop(model);
    assert!(lock.try_image().is_some());
}
