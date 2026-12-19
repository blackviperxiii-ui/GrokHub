use nyx_core::objectives::*;

#[test]
fn edit_reparses_target_in_place_without_replacing_history_or_rewards() {
    let mut o = Objectives::default();
    let at = 1_800_000_000_000;
    let game = KnownGame {
        name: "Example Game",
        steam_app_id: Some(123),
        source: None,
    };
    let id = o
        .add(parse_goal("win 10 matches in Example Game", &[game]), at)
        .unwrap();
    assert!(o.set_progress(&id, 4, true, at + 1));
    let before = o.goals[0].clone();
    assert!(!before.paid.is_empty());
    assert_eq!(
        apply(
            &mut o,
            &[GoalAct::Edit {
                id: id.clone(),
                text: "win 12 matches in Example Game".into()
            }],
            &[],
            at + 2
        ),
        None
    );
    let g = &o.goals[0];
    assert_eq!(g.id, id);
    assert_eq!(g.game, before.game);
    assert_eq!(g.text, "Win 12 matches");
    assert_eq!(g.kind, GoalKind::Count);
    assert_eq!(g.target, 12);
    assert_eq!(g.current, 4);
    assert_eq!(g.start, before.start);
    assert_eq!(g.history, before.history);
    assert_eq!(g.paid, before.paid);
    assert_eq!(g.origin, before.origin);
    assert_eq!(g.created_ms, before.created_ms);
    assert_eq!(g.state, GoalState::Tracking);
    assert!(!g.checked);
    assert_eq!(GoalCard::of(g).detail, "4 / 12 · 8 to go");
    assert_eq!(GoalCard::of(g).edit_text, "Win 12 matches in Example Game");
    assert_eq!(o.goals.len(), 1);
}

#[test]
fn invalid_and_duplicate_edits_refuse_without_mutating_either_goal() {
    let mut o = Objectives::default();
    let at = 1_800_000_000_000;
    let id = o.add(parse_goal("win 10 matches", &[]), at).unwrap();
    o.bump(&id, at + 1);
    o.add(parse_goal("win 12 matches", &[]), at + 2).unwrap();
    let before = o.clone();
    for (text, note) in [
        (" ", "Say what you want to do first."),
        ("win 12 matches", "That goal is already on Objectives."),
        (
            "win 1 match",
            "You're already there. Pick a target past where you are.",
        ),
    ] {
        assert_eq!(
            apply(
                &mut o,
                &[GoalAct::Edit {
                    id: id.clone(),
                    text: text.into()
                }],
                &[],
                at + 3
            ),
            Some(note)
        );
        assert_eq!(o, before);
    }
}

#[test]
fn editing_a_bare_99_skill_preserves_its_kind_when_target_changes() {
    let mut o = Objectives::default();
    let at = 1_800_000_000_000;
    let id = o.add(parse_goal("99 fishing in osrs", &[]), at).unwrap();
    o.set_progress(&id, 93, false, at + 1);
    let edit_text = GoalCard::of(&o.goals[0]).edit_text;
    assert_eq!(edit_text, "Level 99 fishing in Old School RuneScape");
    let text = edit_text.replace("99", "98");
    assert_eq!(
        apply(&mut o, &[GoalAct::Edit { id, text }], &[], at + 2),
        None
    );
    assert_eq!(o.goals[0].target, 98);
    assert_eq!(o.goals[0].current, 93);
    assert_eq!(o.goals[0].kind, GoalKind::Skill);
}
