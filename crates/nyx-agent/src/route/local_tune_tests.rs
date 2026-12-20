use super::*;

fn arm(slots: u32, draft: bool, ubatch: u32) -> Arm {
    Arm {
        slots,
        draft,
        ubatch,
    }
}

#[test]
fn the_shadow_check_offers_only_arms_the_plan_has_memory_for() {
    let base = arm(2, true, 512);
    let c = candidates(base, true);
    // A paired model keeps its drafter in every arm.
    assert_eq!(
        c,
        vec![
            arm(1, true, 512),
            arm(1, true, 256),
            arm(2, true, 512),
            arm(2, true, 256),
        ]
    );
    // A plain arm saved before pairing was strict is no longer a candidate,
    // so the planner's own arm runs.
    let old = Record {
        promoted: Some("np1-plain-ub512".into()),
        ..Record::default()
    };
    assert_eq!(old.current(&c, base), arm(2, true, 512));
    // No drafter planned: none tried. No `--ubatch-size`: the default only.
    assert_eq!(
        candidates(arm(1, false, 512), false),
        vec![arm(1, false, 512)]
    );
    assert_eq!(arm(4, true, 256).label(), "np4-draft-ub256");
}

#[test]
fn reward_is_decode_speed_less_twice_the_seconds_for_a_1k_prompt() {
    assert_eq!(reward(40.0, 500.0), 36.0);
    assert_eq!(reward(40.0, 0.0), 40.0);
}

#[test]
fn a_canary_that_wins_is_promoted_and_one_that_loses_rolls_back() {
    let base = arm(2, false, 512);
    let cands = vec![base, arm(1, false, 512)];
    let mut r = Record::default();
    // A new profile needs a measured incumbent before it can explore.
    r.started(&base.label(), &base.label(), Some(4_000), &cands);
    assert_eq!(r.promoted.as_deref(), Some("np2-plain-ub512"));
    assert!(r.canary.is_none());
    // It runs only once the next launch comes: until then, the promoted arm.
    for _ in 0..CANARY_SAMPLES {
        r.observe(&base.label(), 30.0, &cands);
    }
    assert_eq!(r.current(&cands, base), arm(1, false, 512));
    for _ in 0..CANARY_SAMPLES {
        r.observe("np1-plain-ub512", 33.0, &cands);
    }
    assert_eq!(r.promoted.as_deref(), Some("np1-plain-ub512"), "10% better");
    assert_eq!(r.current(&cands, base), arm(1, false, 512));

    // A canary that does worse rolls back, and isn't tried again while its
    // upper bound can't beat the promoted arm.
    let mut r = Record::default();
    r.started(&base.label(), &base.label(), None, &cands);
    for _ in 0..CANARY_SAMPLES {
        r.observe(&base.label(), 30.0, &cands);
    }
    for _ in 0..CANARY_SAMPLES {
        r.observe("np1-plain-ub512", 20.0, &cands);
    }
    assert_eq!(r.promoted.as_deref(), Some("np2-plain-ub512"));
    assert_eq!(r.canary, None);
    assert_eq!(r.current(&cands, base), base);
}

#[test]
fn an_arm_that_leaves_too_little_vram_is_banned_and_rolled_back_at_once() {
    let base = arm(2, true, 512);
    let cands = candidates(base, false);
    let mut r = Record::default();
    r.started(&base.label(), &base.label(), Some(4_000), &cands);
    for _ in 0..CANARY_SAMPLES {
        r.observe(&base.label(), 30.0, &cands);
    }
    let canary = r.canary.clone().unwrap();
    r.started(&canary, &base.label(), Some(300), &cands);
    assert!(r.banned.contains(&canary));
    assert_ne!(r.canary.as_deref(), Some(canary.as_str()));
    assert_ne!(r.current(&cands, base).label(), canary);
    // The planner's own arm can be banned too, and the next one runs instead.
    let mut r = Record::default();
    r.started(&base.label(), &base.label(), Some(100), &cands);
    assert!(r.banned.contains(&base.label()));
    assert_ne!(r.current(&cands, base), base);
}

#[test]
fn the_record_lives_in_the_tune_folder_and_counts_only_real_chat_replies() {
    let dir = crate::harness::test_dir("local-tune");
    let base = arm(1, false, 512);
    let tag = Tag {
        key: performance_key("m.gguf|gpu|CUDA", "Normal"),
        routed: false,
        arm: base,
        base,
        cands: candidates(base, true),
    };
    assert_eq!(current(&dir, &tag.key, &tag.cands, base), base);
    started("backend-test", &dir, &tag, Some(2_000));
    observe("backend-test", 40.0, 500.0, 200);
    observe("other-server", 2.0, 1.0, 200);
    observe("backend-test", 90.0, 500.0, 8);
    let rec = load(&dir).remove(&tag.key).unwrap();
    assert_eq!(
        rec.arms.get("np1-plain-ub512"),
        Some(&Stats { n: 1, mean: 36.0 }),
        "a short reply doesn't count"
    );
    assert!(rec.canary.is_none());
    for _ in 1..CANARY_SAMPLES {
        observe("backend-test", 40.0, 500.0, 200);
    }
    assert_eq!(
        current(&dir, &tag.key, &tag.cands, base),
        arm(1, false, 256)
    );
    // With the Local AI dial off act, the canary waits and the launch stays
    // on the promoted arm. An unknown key runs the planner's own either way.
    assert_eq!(
        current_under(&dir, &tag.key, &tag.cands, base, true),
        arm(1, false, 256)
    );
    assert_eq!(current_under(&dir, &tag.key, &tag.cands, base, false), base);
    assert_eq!(
        current_under(&dir, "other|cpu|Normal", &tag.cands, base, false),
        base
    );
}

#[test]
fn with_no_new_tries_the_launch_keeps_the_promoted_arm_unless_it_is_banned() {
    let base = arm(2, false, 512);
    let cands = vec![base, arm(1, false, 512), arm(2, false, 256)];
    let r = Record {
        promoted: Some("np1-plain-ub512".into()),
        canary: Some("np2-plain-ub256".into()),
        ..Record::default()
    };
    assert_eq!(r.current(&cands, base), arm(2, false, 256));
    assert_eq!(r.settled(&cands, base), arm(1, false, 512));
    let mut banned = r.clone();
    banned.banned.insert("np1-plain-ub512".into());
    assert_eq!(banned.settled(&cands, base), base);
    // A promoted arm the plan no longer offers falls back to the plan's own.
    assert_eq!(r.settled(&[base], base), base);
    assert_eq!(Record::default().settled(&cands, base), base);
}

#[test]
fn negative_reward_does_not_promote_slower_canary() {
    let base = arm(2, false, 512);
    let slower = arm(1, false, 256);
    let cands = vec![base, slower];
    let mut rec = Record {
        promoted: Some(base.label()),
        ..Record::default()
    };
    let fast_neg = reward(8.0, 100.0);
    assert!(fast_neg < 0.0);
    for _ in 0..CANARY_SAMPLES {
        rec.observe(&base.label(), fast_neg, &cands);
    }
    rec.canary = Some(slower.label());
    let slow_neg = fast_neg - 0.3;
    for _ in 0..CANARY_SAMPLES {
        rec.observe(&slower.label(), slow_neg, &cands);
    }
    assert_eq!(rec.promoted.as_deref(), Some(base.label().as_str()));
}

#[test]
fn old_gpu_labeled_performance_arms_are_not_migrated_as_verified() {
    let dir = crate::harness::test_dir("legacy-backend-tuning");
    let legacy = "model.gguf|RX 9070 XT|ROCm|Normal";
    let actual = performance_key("model.gguf|cpu|CPU", "Normal");
    let mut all = BTreeMap::new();
    all.insert(legacy.to_string(), Record::default());
    all.insert(actual.clone(), Record::default());
    std::fs::write(dir.join(TUNE_FILE), serde_json::to_vec(&all).unwrap()).unwrap();
    let loaded = load(&dir);
    assert!(!loaded.contains_key(legacy));
    assert!(loaded.contains_key(&actual));
    let base = arm(1, false, 512);
    started(
        "migration-server",
        &dir,
        &Tag {
            key: actual,
            routed: true,
            arm: base,
            base,
            cands: vec![base],
        },
        None,
    );
    let persisted = std::fs::read_to_string(dir.join(TUNE_FILE)).unwrap();
    assert!(!persisted.contains(legacy));
}

#[test]
fn a_canary_cannot_win_without_a_measured_incumbent() {
    let base = arm(1, false, 512);
    let trial = arm(1, false, 256);
    let cands = vec![base, trial];
    let mut r = Record {
        promoted: Some(base.label()),
        canary: Some(trial.label()),
        ..Record::default()
    };
    for _ in 0..CANARY_SAMPLES {
        r.observe(&trial.label(), 100.0, &cands);
    }
    assert_eq!(r.promoted.as_deref(), Some(base.label().as_str()));
    assert_eq!(r.current(&cands, base), base);
}

#[test]
fn a_fast_decode_sample_does_not_beat_an_unmatched_prefill_baseline() {
    let base = arm(1, false, 512);
    let trial = arm(1, false, 256);
    let cands = vec![base, trial];
    let mut r = Record::default();
    r.started(&base.label(), &base.label(), None, &cands);
    for _ in 0..CANARY_SAMPLES {
        r.observe_workload(&base.label(), -30.0, Workload::LongPrefill, &cands);
    }
    for _ in 0..CANARY_SAMPLES {
        r.observe_workload(&trial.label(), -2.0, Workload::Decode, &cands);
    }
    assert_eq!(r.promoted.as_deref(), Some(base.label().as_str()));
    for _ in 0..CANARY_SAMPLES {
        r.observe_workload(&trial.label(), -25.0, Workload::LongPrefill, &cands);
    }
    assert_eq!(r.promoted.as_deref(), Some(trial.label().as_str()));
}

#[test]
fn a_known_long_workload_uses_only_a_proven_feasible_profile() {
    let base = arm(1, false, 512);
    let alternate = arm(1, false, 256);
    let cands = vec![base, alternate];
    let mut r = Record {
        promoted: Some(base.label()),
        ..Record::default()
    };
    for (arm, n, mean) in [(base, 20, -20.0), (alternate, 11, -17.0)] {
        r.workload
            .entry(arm.label())
            .or_default()
            .insert(Workload::LongPrefill, Stats { n, mean });
    }
    assert_eq!(r.for_workload(&cands, base, Workload::LongPrefill), base);
    r.workload
        .get_mut(&alternate.label())
        .unwrap()
        .get_mut(&Workload::LongPrefill)
        .unwrap()
        .n += 1;
    assert_eq!(
        r.for_workload(&cands, base, Workload::LongPrefill),
        alternate
    );
    assert_eq!(r.for_workload(&cands, base, Workload::Decode), base);
    r.banned.insert(alternate.label());
    assert_eq!(r.for_workload(&cands, base, Workload::LongPrefill), base);
}

#[test]
fn allocation_failure_retires_the_trial_without_a_successful_reply() {
    let dir = crate::harness::test_dir("local-tune-launch-oom");
    let base = arm(1, false, 512);
    let trial = arm(1, false, 256);
    let tag = Tag {
        key: performance_key("fixture", "Normal"),
        routed: true,
        arm: trial,
        base,
        cands: vec![base, trial],
    };
    let label = trial.label();
    let rec = Record {
        promoted: Some(base.label()),
        canary: Some(label.clone()),
        ..Default::default()
    };
    save(&dir, &[(tag.key.clone(), rec)].into()).unwrap();
    assert_eq!(current_under(&dir, &tag.key, &tag.cands, base, true), trial);
    assert!(failed_allocation(&dir, &tag));
    assert!(
        !failed_allocation(&dir, &tag),
        "do not schedule a second restart"
    );
    let rec = load(&dir).remove(&tag.key).unwrap();
    assert!(rec.banned.contains(&label));
    assert_eq!(rec.stats(&label).n, 0);
    assert_eq!(current_under(&dir, &tag.key, &tag.cands, base, true), base);
}

#[test]
fn failed_trial_is_not_reported_until_its_ban_is_saved() {
    let dir = crate::harness::test_dir("local-tune-failed-write");
    let base = arm(1, false, 512);
    let trial = arm(1, false, 256);
    let tag = Tag {
        key: performance_key("fixture", "Normal"),
        routed: true,
        arm: trial,
        base,
        cands: vec![base, trial],
    };
    let rec = Record {
        promoted: Some(base.label()),
        canary: Some(trial.label()),
        ..Default::default()
    };
    save(&dir, &[(tag.key.clone(), rec)].into()).unwrap();
    let path = dir.join(TUNE_FILE);
    let incumbent = std::fs::read(&path).unwrap();

    assert!(!record_failed_allocation(&dir, &tag, |_, attempted| {
        assert!(attempted[&tag.key].banned.contains(&trial.label()));
        Err("injected write failure".into())
    }));
    assert_eq!(std::fs::read(&path).unwrap(), incumbent);
    assert_eq!(current_under(&dir, &tag.key, &tag.cands, base, true), trial);

    assert!(failed_allocation(&dir, &tag));
    let recorded = std::fs::read(&path).unwrap();
    assert_eq!(current_under(&dir, &tag.key, &tag.cands, base, true), base);
    assert!(!record_failed_allocation(&dir, &tag, |_, _| panic!(
        "duplicate ban must not write"
    )));
    assert_eq!(std::fs::read(&path).unwrap(), recorded);
}

#[test]
fn unreadable_tuning_history_is_not_replaced_with_empty_state() {
    let dir = crate::harness::test_dir("local-tune-preserve-history");
    let base = arm(1, false, 512);
    let trial = arm(1, false, 256);
    let tag = Tag {
        key: performance_key("fixture", "Normal"),
        routed: true,
        arm: trial,
        base,
        cands: vec![base, trial],
    };
    let path = dir.join(TUNE_FILE);
    let old = b"{\"workload-launch-v4|prior\":{";
    std::fs::write(&path, old).unwrap();
    assert!(!failed_allocation(&dir, &tag));
    started("preserve-history", &dir, &tag, None);
    observe("preserve-history", 40.0, 500.0, 200);
    assert_eq!(std::fs::read(path).unwrap(), old);
}
