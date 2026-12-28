use super::*;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(new_id("nyx-temporal-test").unwrap());
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn store(&self) -> Store<'static> {
        Store::at(&self.0)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn t(s: &str) -> i64 {
    parse_time(s).unwrap()
}

fn contents(s: &Store<'_>, now: i64) -> Vec<String> {
    let mut v: Vec<String> = s
        .query(&Query::default(), now)
        .unwrap()
        .into_iter()
        .map(|m| m.content)
        .collect();
    v.sort();
    v
}

#[test]
fn contradictions_preserve_valid_time_and_transaction_history() {
    let tmp = Temp::new();
    let s = tmp.store();
    let a = t("2026-01-01");
    let b = t("2026-02-01");
    let c = t("2026-03-01");
    let first = s
        .remember(Draft::new("I work at Alpha", vec!["chat:a#1".into()]), a)
        .unwrap()
        .unwrap();
    let mut change = Draft::new("I work at Beta", vec!["chat:a#2".into()]);
    change.valid_from = Some(b);
    let second = s.remember(change, c).unwrap().unwrap();

    let reopened = tmp.store();
    assert_eq!(contents(&reopened, c), vec!["I work at Beta"]);
    let earlier = reopened
        .query(
            &Query {
                valid_at: Some(b - 1),
                ..Query::default()
            },
            c,
        )
        .unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].id, first.id);
    assert_eq!(earlier[0].valid_to, Some(b));
    assert_eq!(
        earlier[0].superseded_by.as_deref(),
        Some(second.id.as_str())
    );

    let believed = reopened
        .query(
            &Query {
                valid_at: Some(b + 1),
                known_at: Some(b + 1),
                ..Query::default()
            },
            c,
        )
        .unwrap();
    assert_eq!(believed.len(), 1);
    assert_eq!(believed[0].content, "I work at Alpha");
    assert_eq!(believed[0].valid_to, None);
}

#[test]
fn temporary_events_keep_bounds_and_sources_through_consolidation() {
    let tmp = Temp::new();
    let s = tmp.store();
    let now = t("2026-04-10T09:00:00Z");
    let end = t("2026-04-11");
    s.remember(Draft::new("I work at Alpha", vec!["chat:a#1".into()]), now)
        .unwrap();
    let event = s
        .remember(
            Draft::new("I work at Beta today", vec!["chat:a#2".into()]),
            now,
        )
        .unwrap()
        .unwrap();
    let mut second = Draft::new("Review the release checklist", vec!["chat:a#3".into()]);
    second.aspect = Some(Aspect::Event);
    second.valid_from = Some(now);
    second.valid_to = Some(end);
    s.remember(second, now).unwrap();

    assert_eq!(event.aspect_type, Aspect::Event);
    assert_eq!((event.valid_from, event.valid_to), (now, Some(end)));
    assert_eq!(s.consolidate(now + 1).unwrap(), 1);
    assert_eq!(s.consolidate(now + 2).unwrap(), 0);

    let all = s.query(&Query::default(), now + 3).unwrap();
    let merged = all.iter().find(|m| m.derived).unwrap();
    assert_eq!(
        merged.content,
        "I work at Beta today Review the release checklist"
    );
    assert_eq!((merged.valid_from, merged.valid_to), (now, Some(end)));
    assert_eq!(merged.source_message_ids_json, r#"["chat:a#2","chat:a#3"]"#);
    assert_eq!(contents(&s, end), vec!["I work at Alpha"]);
}

#[test]
fn forgetting_deletes_transitive_claims_drafts_and_prevents_relearning() {
    let tmp = Temp::new();
    let s = tmp.store();
    let now = t("2026-04-10T09:00:00Z");
    let root = s
        .remember(
            Draft::new("The user grows orchids", vec!["chat:a#1".into()]),
            now,
        )
        .unwrap()
        .unwrap();
    let mut child = Draft::new("The user enjoys gardening", vec![]);
    child.derived_from = vec![root.id.clone()];
    let child = s.remember(child, now).unwrap().unwrap();
    let mut grandchild = Draft::new("Suggest botanical books", vec![]);
    grandchild.derived_from = vec![child.id.clone()];
    let grandchild = s.remember(grandchild, now).unwrap().unwrap();
    let keep = s
        .remember(
            Draft::new("The user plays chess", vec!["chat:b#1".into()]),
            now,
        )
        .unwrap()
        .unwrap();
    s.add_followup("Ask about orchids", None, &[], Some(&root.id), now)
        .unwrap();
    s.prepare_drafts(now).unwrap();
    assert_eq!(s.local_drafts().unwrap().len(), 1);

    let removed = s.forget(&root.id).unwrap();
    let mut expected = vec![root.id, child.id, grandchild.id];
    expected.sort();
    assert_eq!(removed.removed, expected);
    let history = s
        .query(
            &Query {
                include_history: true,
                ..Query::default()
            },
            now,
        )
        .unwrap();
    assert_eq!(history, vec![keep]);
    assert!(s.followups(true).unwrap().is_empty());
    assert!(s.local_drafts().unwrap().is_empty());

    assert!(s
        .remember(
            Draft::new("The user grows orchids", vec!["chat:c#1".into()]),
            now
        )
        .unwrap()
        .is_none());
    assert!(s
        .remember(
            Draft::new("The user cultivates flowers", vec!["chat:a#1".into()]),
            now
        )
        .unwrap()
        .is_none());
    let mut again = Draft::new("The user grows orchids", vec!["chat:d#1".into()]);
    again.explicit = true;
    assert_eq!(
        s.remember(again, now).unwrap().unwrap().content,
        "The user grows orchids"
    );
}

#[test]
fn ambiguous_forget_keeps_data_and_secrets_are_rejected() {
    let tmp = Temp::new();
    let s = tmp.store();
    let now = t("2026-04-10");
    assert!(s.query(&Query::default(), now).unwrap().is_empty());
    assert!(!s.exists());
    s.remember(Draft::new("Likes green tea", vec![]), now)
        .unwrap();
    s.remember(Draft::new("Likes black tea", vec![]), now)
        .unwrap();
    assert!(s.forget("tea").unwrap_err().contains("several memories"));
    assert_eq!(
        contents(&s, now),
        vec!["Likes black tea", "Likes green tea"]
    );
    assert!(s
        .remember(Draft::new("My password is hunter2", vec![]), now)
        .is_err());
    assert!(s
        .remember(Draft::new("Contact user@example.com", vec![]), now)
        .is_err());
    assert_eq!(s.forget("Likes green tea").unwrap().removed.len(), 1);
    assert_eq!(contents(&s, now), vec!["Likes black tea"]);
}

struct TestSealer;
impl Sealer for TestSealer {
    fn seal(&self, aad: &str, plain: &str) -> std::result::Result<String, String> {
        Ok(format!("{aad}|{}", hex::encode(plain)))
    }
    fn open(&self, aad: &str, sealed: &str) -> std::result::Result<String, String> {
        let raw = sealed
            .strip_prefix(&format!("{aad}|"))
            .ok_or_else(|| "wrong binding".to_string())?;
        String::from_utf8(hex::decode(raw).map_err(err)?).map_err(err)
    }
}

#[test]
fn personal_data_is_sealed_at_rest() {
    let tmp = Temp::new();
    let s = tmp.store().with_sealer(&TestSealer);
    let now = t("2026-04-10");
    s.remember(Draft::new("Contact user@example.com", vec![]), now)
        .unwrap();
    let conn = Connection::open(tmp.0.join("memory/temporal.sqlite")).unwrap();
    let raw: String = conn
        .query_row("SELECT content FROM memories", [], |r| r.get(0))
        .unwrap();
    assert!(!raw.contains("user@example.com"));
    assert_eq!(contents(&s, now), vec!["Contact user@example.com"]);
}

#[test]
fn followups_and_preparation_remain_local() {
    let tmp = Temp::new();
    let s = tmp.store();
    let now = t("2026-04-10T09:00:00Z");
    let f = s
        .add_followup(
            "Check the release checklist",
            Some(now),
            &["chat:a#1".into()],
            None,
            now,
        )
        .unwrap();
    let duplicate = s
        .add_followup("Check the release checklist", Some(now), &[], None, now)
        .unwrap();
    assert_eq!(f.id, duplicate.id);
    s.add_followup("Later task", Some(now + 3 * DAY_MS), &[], None, now)
        .unwrap();
    assert_eq!(s.prepare_drafts(now).unwrap(), 1);
    assert_eq!(s.prepare_drafts(now).unwrap(), 0);
    assert_eq!(
        s.local_drafts().unwrap()[0].content,
        "Draft follow-up: Check the release checklist"
    );
    assert_eq!(s.followups(false).unwrap().len(), 2);
    assert_eq!(s.close_followup(&f.id, "done").unwrap().status, "done");
    assert!(s.local_drafts().unwrap().is_empty());
    assert_eq!(s.followups(false).unwrap()[0].text, "Later task");
}

#[test]
fn parses_dates_and_timezone_offsets() {
    assert_eq!(t("1970-01-02"), DAY_MS);
    assert_eq!(
        t("2026-04-10T09:00:00.250-06:00"),
        t("2026-04-10T15:00:00Z") + 250
    );
    assert!(parse_time("2026-02-29").is_err());
    assert!(parse_time("2026-04-10T25:00:00Z").is_err());
}

#[test]
fn correction_reconciles_an_earlier_superseded_interval() {
    let tmp = Temp::new();
    let s = tmp.store();
    let jan = t("2026-01-01");
    let feb = t("2026-02-01");
    let mar = t("2026-03-01");
    let apr = t("2026-04-01");
    let save = |content: &str, from: i64, now: i64| {
        let mut d = Draft::new(content, vec![format!("chat:{now}")]);
        d.valid_from = Some(from);
        d.explicit = true;
        s.remember(d, now).unwrap().unwrap()
    };
    save("I work at Alpha", jan, jan);
    save("I work at Beta", mar, mar);
    let correction = save("I work at Gamma", feb, apr);
    assert_eq!(
        (correction.valid_from, correction.valid_to),
        (feb, Some(mar))
    );

    assert_eq!(contents(&s, jan), vec!["I work at Alpha"]);
    assert_eq!(contents(&s, feb), vec!["I work at Gamma"]);
    assert_eq!(contents(&s, mar), vec!["I work at Beta"]);
    let before = s
        .query(
            &Query {
                valid_at: Some(feb),
                known_at: Some(mar),
                ..Query::default()
            },
            apr,
        )
        .unwrap();
    assert_eq!(
        before
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        vec!["I work at Alpha"]
    );
}

#[test]
fn direct_memory_remains_distinct_from_an_identical_summary() {
    let tmp = Temp::new();
    let s = tmp.store();
    let now = t("2026-04-10");
    let a = s
        .remember(
            Draft::new("The user grows orchids", vec!["chat:a#1".into()]),
            now,
        )
        .unwrap()
        .unwrap();
    s.remember(
        Draft::new("The user plays chess", vec!["chat:a#2".into()]),
        now,
    )
    .unwrap();
    assert_eq!(s.consolidate(now + 1).unwrap(), 1);
    let summary = s
        .query(&Query::default(), now + 1)
        .unwrap()
        .into_iter()
        .find(|m| m.derived)
        .unwrap();
    let mut direct = Draft::new(summary.content.clone(), vec!["chat:b#1".into()]);
    direct.explicit = true;
    let direct = s.remember(direct, now + 2).unwrap().unwrap();
    assert_ne!(direct.id, summary.id);
    assert!(!direct.derived);
    assert!(direct.explicit);

    s.forget(&a.id).unwrap();
    let remaining = s.query(&Query::default(), now + 3).unwrap();
    assert_eq!(
        remaining
            .iter()
            .map(|m| (m.content.as_str(), m.derived))
            .collect::<Vec<_>>(),
        vec![
            ("The user grows orchids The user plays chess", false),
            ("The user plays chess", false)
        ]
    );
    assert_eq!(remaining[0].id, direct.id);
}

#[test]
fn wipe_removes_temporal_history_and_rejects_stale_reflection() {
    let tmp = Temp::new();
    let s = tmp.store().with_sealer(&TestSealer);
    let now = t("2026-04-10T09:00:00Z");
    let generation = s.wipe_generation().unwrap();
    let first = s
        .remember(Draft::new("I work at Alpha", vec!["chat:a#1".into()]), now)
        .unwrap()
        .unwrap();
    s.remember(
        Draft::new("I work at Beta", vec!["chat:a#2".into()]),
        now + 1,
    )
    .unwrap();
    let mut child = Draft::new("The user has a workplace", vec![]);
    child.derived_from = vec![first.id];
    s.remember(child, now + 2).unwrap();
    s.remember(
        Draft::new("Contact user@example.com", vec!["chat:a#3".into()]),
        now + 3,
    )
    .unwrap();
    s.remember(
        Draft::new("I am visiting the library today", vec!["chat:a#4".into()]),
        now + 4,
    )
    .unwrap();
    s.prepare_drafts(now + 4).unwrap();
    assert_eq!(s.local_drafts().unwrap().len(), 1);
    let independent = s
        .add_followup("Check the release checklist", None, &[], None, now + 4)
        .unwrap();

    assert_eq!(
        tmp.store()
            .wipe_with_sources(&["chat:pending#1".into()])
            .unwrap(),
        5
    );
    let all = s
        .query(
            &Query {
                include_history: true,
                ..Query::default()
            },
            now + 5,
        )
        .unwrap();
    assert!(all.is_empty(), "{all:?}");
    assert!(s.local_drafts().unwrap().is_empty());
    assert_eq!(s.followups(true).unwrap(), vec![independent]);
    assert_ne!(s.wipe_generation().unwrap(), generation);

    let mut stale = Draft::new("The user grows orchids", vec!["chat:new#1".into()]);
    stale.wipe_generation = Some(generation);
    assert!(s.remember(stale.clone(), now + 5).unwrap().is_none());
    assert!(s
        .remember(
            Draft::new("I work at Beta", vec!["chat:new#2".into()]),
            now + 5
        )
        .unwrap()
        .is_none());
    assert!(s
        .remember(
            Draft::new("The user plays chess", vec!["chat:pending#1".into()]),
            now + 5
        )
        .unwrap()
        .is_none());
    stale.wipe_generation = Some(s.wipe_generation().unwrap());
    assert_eq!(
        s.remember(stale, now + 6).unwrap().unwrap().content,
        "The user grows orchids"
    );
    for suffix in ["", "-wal"] {
        let path = tmp.0.join(format!("memory/temporal.sqlite{suffix}"));
        if let Ok(bytes) = std::fs::read(path) {
            assert!(!bytes.windows(14).any(|w| w == b"I work at Beta"));
        }
    }
}
