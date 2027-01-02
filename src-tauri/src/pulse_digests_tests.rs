//! Tests for the shell's Pulse digests and offers: a temp config dir and a
//! fixed clock, so each digest lands at its slot exactly once, a fresh
//! cabin lease silences the shell, and an off source stays off.

use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use nyx_core::steam::SteamGame;

static SEQ: AtomicU32 = AtomicU32::new(0);

fn temp_config() -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "grokhub-pulse-digests-test-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp config dir");
    dir
}

/// Wednesday 2026-11-11 08:00 UTC.
const WED_8AM: u64 = 1_794_384_000_000;
/// Sunday 2026-11-15 20:00 UTC.
const SUN_8PM: u64 = 1_794_772_800_000;

fn ctx(dir: &Path, now: u64) -> Ctx {
    Ctx {
        config_dir: dir.to_path_buf(),
        now,
        clock: nyx_core::LocalClock::at_offset(now, 0),
        day: local_day(now, 0),
        quiet: false,
    }
}

fn live_cards(dir: &Path) -> Vec<UpdateCard> {
    crate::pulse::cards(dir).unwrap_or_default()
}

#[test]
fn day_brief_posts_once_in_the_morning() {
    let dir = temp_config();
    let c = ctx(&dir, WED_8AM);
    assert_eq!(day_brief(&c), 1, "the morning slot posts the brief");
    assert_eq!(day_brief(&c), 0, "a second tick in the same slot is quiet");
    let cards = live_cards(&dir);
    assert_eq!(
        cards
            .iter()
            .filter(|k| k.source_id.starts_with(db::CARD_SOURCE_PREFIX))
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn day_brief_stays_quiet_outside_the_fallback_hours() {
    let dir = temp_config();
    // 03:00 UTC — outside the 05:00–14:00 fallback delivery window.
    let early = ctx(&dir, WED_8AM - 5 * 3_600_000);
    assert_eq!(day_brief(&early), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn systems_brief_posts_once_on_sunday_night() {
    let dir = temp_config();
    let c = ctx(&dir, SUN_8PM);
    let sw = switches(&dir);
    assert_eq!(systems_brief(&c, &sw), 1, "Sunday night posts the brief");
    assert_eq!(systems_brief(&c, &sw), 0, "and not twice");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn week_recap_posts_once_on_sunday_night() {
    let dir = temp_config();
    let c = ctx(&dir, SUN_8PM);
    assert_eq!(week_recap(&c), 1, "Sunday night posts the recap");
    assert_eq!(week_recap(&c), 0, "and not twice");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fresh_cabin_lease_silences_the_shell() {
    let dir = temp_config();
    // Another process holds a fresh lease: the shell must stay out.
    let lease = nyx_core::scheduler_lease::SchedulerLease {
        owner: nyx_core::scheduler_lease::LeaseOwner::Cabin,
        pid: std::process::id() + 1,
        beat_ms: WED_8AM,
    };
    nyx_core::scheduler_lease::write_lease(&dir, &lease).expect("write lease");
    assert_eq!(run_due(&dir, WED_8AM), 0);
    assert!(live_cards(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn off_sources_stay_off() {
    let dir = temp_config();
    app_json::patch(
        &dir,
        &[
            ("dailyDrop", serde_json::json!({"enabled": false})),
            ("askOffers", serde_json::json!({"enabled": false})),
            (
                "hobbyPaths",
                serde_json::json!({"tips": false, "projects": false}),
            ),
        ],
    )
    .expect("seed settings");
    let c = ctx(&dir, WED_8AM);
    let sw = switches(&dir);
    assert_eq!(daily_drop(&c, &sw), 0);
    assert_eq!(ask_offers(&c, &sw), 0);
    assert_eq!(hobby_paths(&c, &sw), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn four_repeated_asks_on_three_days_make_one_offer() {
    let dir = temp_config();
    crate::pulse_feed::with_state(&dir, |s| s.utc_offset_min = Some(0)).expect("seed tz");
    let ask = "check the greenhouse humidity readings";
    // Three asks on three days is below the 4-ask floor.
    for i in 0..3 {
        note_ask(&dir, ask, WED_8AM + i * 86_400_000);
    }
    let mut ledger = load_ask_ledger(&dir);
    ledger.last_tick_ms = 0;
    save_ask_ledger(&dir, &ledger);
    let c = ctx(&dir, WED_8AM + 2 * 86_400_000 + 5 * 60_000);
    let sw = switches(&dir);
    assert_eq!(ask_offers(&c, &sw), 0, "three asks do not earn an offer");

    // Fourth ask on day 2 crosses the 4-ask / 3-day bar.
    note_ask(&dir, ask, WED_8AM + 2 * 86_400_000 + 10 * 60_000);
    let mut ledger = load_ask_ledger(&dir);
    ledger.last_tick_ms = 0;
    save_ask_ledger(&dir, &ledger);
    let c = ctx(&dir, WED_8AM + 2 * 86_400_000 + 15 * 60_000);
    assert_eq!(
        ask_offers(&c, &sw),
        1,
        "four asks on three days earn one offer"
    );
    let all = live_cards(&dir);
    let offers: Vec<&UpdateCard> = all
        .iter()
        .filter(|k| k.source_id.starts_with(ao::SOURCE_PREFIX))
        .collect();
    assert_eq!(offers.len(), 1);
    assert!(!offers[0].title.to_ascii_lowercase().contains("most"));
    assert!(offers[0]
        .why
        .as_deref()
        .unwrap_or("")
        .contains("around 8 AM"));
    // A later tick offers nothing new for the same ask.
    let mut ledger = load_ask_ledger(&dir);
    ledger.last_tick_ms = 0;
    save_ask_ledger(&dir, &ledger);
    let later = ctx(&dir, WED_8AM + 2 * 86_400_000 + 20 * 60_000);
    assert_eq!(ask_offers(&later, &sw), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn note_ask_skips_untyped_templates_chatter_and_uses_os_offset_when_unset() {
    let dir = temp_config();
    note_ask(&dir, "", WED_8AM);
    note_ask(&dir, "   ", WED_8AM);
    note_ask(
        &dir,
        "Help me pick a night this week for my next WoW session. My goal there: chill.",
        WED_8AM,
    );
    note_ask(
        &dir,
        "Just vibing played some and arc raiders now gonna go chill and watch house of dragons and eat a slice of chocolate.",
        WED_8AM,
    );
    assert!(load_ask_ledger(&dir).entries.is_empty());

    // With no stored utc_offset_min, note_ask uses scheduler::os_offset(), not silent UTC.
    let ask = "check the greenhouse humidity readings";
    note_ask(&dir, ask, WED_8AM);
    let ledger = load_ask_ledger(&dir);
    assert_eq!(ledger.entries.len(), 1);
    let expected = nyx_core::LocalClock::at_offset(WED_8AM, crate::scheduler::os_offset());
    assert_eq!(ledger.entries[0].hour, expected.hour);
    assert_eq!(ledger.entries[0].origin, Some(ao::AskOrigin::Typed));
    assert_eq!(
        ledger.entries[0].local_day.as_deref(),
        Some(local_day(WED_8AM, crate::scheduler::os_offset()).as_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dismiss_and_not_interested_on_ask_offer_cards_persist_and_suppress() {
    let dir = temp_config();
    crate::pulse_feed::with_state(&dir, |s| s.utc_offset_min = Some(0)).expect("seed tz");
    let ask = "check the greenhouse humidity readings";
    for (day_add, min_add) in [(0u64, 0u64), (1, 0), (2, 0), (2, 10)] {
        note_ask(&dir, ask, WED_8AM + day_add * 86_400_000 + min_add * 60_000);
    }
    let mut ledger = load_ask_ledger(&dir);
    ledger.last_tick_ms = 0;
    save_ask_ledger(&dir, &ledger);
    let now = WED_8AM + 2 * 86_400_000 + 20 * 60_000;
    let c = ctx(&dir, now);
    let sw = switches(&dir);
    assert_eq!(ask_offers(&c, &sw), 1);

    let card = live_cards(&dir)
        .into_iter()
        .find(ao::is_ask_offer_card)
        .expect("askoffer card");
    let key = ao::cluster_key_from_source(&card.source_id)
        .expect("key")
        .to_string();
    let day = crate::pulse::Day {
        date: "2026-11-13".into(),
        hour: 8,
        minute: 20,
    };
    crate::pulse::act(&dir, &card.id, crate::pulse::Act::Dismiss, &day, now).expect("dismiss");

    let ledger = load_ask_ledger(&dir);
    assert_eq!(ledger.dismissed.get(&key), Some(&now));
    let dedup = load_surface_dedup(&dir);
    assert!(dedup.is_dismissed(card.prompt.as_deref().unwrap_or(&card.title), now + 1));

    // Not interested also sets the 14-day global mute.
    not_interested_ask_offer(&dir, &card, now);
    let ledger = load_ask_ledger(&dir);
    assert_eq!(ledger.muted_until_ms, now + ao::NOT_INTERESTED_COOLDOWN_MS);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cross_surface_live_topic_and_pulse_load_cleanup_work() {
    let dir = temp_config();
    crate::pulse_feed::with_state(&dir, |s| s.utc_offset_min = Some(0)).expect("seed tz");
    let ask = "check the greenhouse humidity readings";
    for (day_add, min_add) in [(0u64, 0u64), (1, 0), (2, 0), (2, 10)] {
        note_ask(&dir, ask, WED_8AM + day_add * 86_400_000 + min_add * 60_000);
    }
    let now = WED_8AM + 2 * 86_400_000 + 20 * 60_000;

    // Same topic live on another surface blocks posting the routine offer.
    let mut dedup = load_surface_dedup(&dir);
    dedup.note_live(
        "home_follow_up",
        "Check greenhouse humidity readings",
        now,
        nyx_core::surface_dedup::DEFAULT_LIVE_TTL_MS,
    );
    save_surface_dedup(&dir, &dedup);
    let mut ledger = load_ask_ledger(&dir);
    ledger.last_tick_ms = 0;
    save_ask_ledger(&dir, &ledger);
    assert_eq!(ask_offers(&ctx(&dir, now), &switches(&dir)), 0);

    // Seed a legacy false card + template ledger entry, then verify pulse::load cleans both.
    let mut ledger = load_ask_ledger(&dir);
    ledger.entries.push(ao::AskLogEntry {
        at_ms: now,
        hour: 11,
        minute: 0,
        weekday: 5,
        local_day: None,
        origin: Some(ao::AskOrigin::NyxPrompt),
        text: "Help me pick a night this week for my next WoW session. My goal there: chill."
            .into(),
    });
    save_ask_ledger(&dir, &ledger);
    let false_card = nyx_core::update_feed::automate_offer_card(
        "askoffer:goal-night-pick-session",
        "You ask this most mornings around 11 AM, want me to do it automatically?",
        now,
    );
    crate::pulse::add_post(&dir, false_card).expect("seed false card");

    let page = crate::pulse::load(&dir, None, now).expect("pulse load");
    assert!(page
        .ideas
        .iter()
        .flat_map(|g| g.ideas.iter())
        .all(|i| !i.title.contains("most mornings")));
    assert!(live_cards(&dir)
        .iter()
        .all(|k| !k.source_id.contains("goal-night-pick-session")));
    assert!(load_ask_ledger(&dir)
        .entries
        .iter()
        .all(|e| e.origin == Some(ao::AskOrigin::Typed)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn helper_offer_accept_and_dismiss_paths() {
    let dir = temp_config();
    let c = ctx(&dir, WED_8AM);
    let sw = switches(&dir);
    assert_eq!(
        helper_offers(&c, &sw),
        2,
        "both off-by-default helpers offer once"
    );
    assert_eq!(
        helper_offers(&c, &sw),
        0,
        "and not again while the cards live"
    );
    apply_helper_accept(&dir, HelperOffer::Tidy).expect("accept tidy");
    assert!(switches(&dir).downloads_tidy);
    note_helper_dismissed(&dir, HelperOffer::WindDown).expect("dismiss wind down");
    assert!(switches(&dir)
        .helper_dismissed
        .iter()
        .any(|d| d == "wind_down"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn digests_surface_contextual_continue_learning_and_exclude_raw_chat_noise() {
    use nyx_core::amr::{remember_context, AmrStore, ContextCard, NodeType};

    let dir = temp_config();
    let store = AmrStore::at(dir.join("amr"));
    remember_context(
        &store,
        &ContextCard {
            summary: "Tracks Rust 1.99 compiler diagnostics workflow".into(),
            why_saved: "Avoids stale feature warnings".into(),
            learned: "Prefers running cargo clippy with -D warnings before merges".into(),
            continue_learning:
                "Verify whether cargo check catches workspace feature mismatches early".into(),
            category: "work".into(),
            source: "reflect:context".into(),
            confidence: 0.9,
            node_type: Some(NodeType::Routine),
            ..Default::default()
        },
        WED_8AM,
    )
    .expect("remember context");

    // Raw chat noise card written on disk must be filtered out of all digests.
    std::fs::create_dir_all(dir.join("amr/nodes")).expect("mkdir");
    std::fs::write(
        dir.join("amr/nodes/noise-qa.md"),
        "---\nid: noise-qa\ntype: fact\ncreated: 2026-11-11T08:00:00Z\nupdated: 2026-11-11T08:00:00Z\nsource: chat:qa#1\nconfidence: 0.9\n---\nQA check: reply with just the word ok.\n",
    )
    .expect("write noise node");

    let day_ctx = ctx(&dir, WED_8AM);
    assert_eq!(day_brief(&day_ctx), 1);

    let sun_ctx = ctx(&dir, SUN_8PM);
    let sw = switches(&dir);
    assert_eq!(systems_brief(&sun_ctx, &sw), 1);
    assert_eq!(week_recap(&sun_ctx), 1);

    let all = live_cards(&dir);
    let day_card = all
        .iter()
        .find(|k| k.source_id.starts_with(db::CARD_SOURCE_PREFIX))
        .expect("day brief card");
    let day_details = day_card.details.as_deref().unwrap_or("");
    assert!(day_details.contains("Verify whether cargo check catches"));
    assert!(!day_details.contains("QA check"));

    let sys_card = all
        .iter()
        .find(|k| k.source_id.starts_with(sb::CARD_SOURCE_PREFIX))
        .expect("systems brief card");
    let sys_details = sys_card.details.as_deref().unwrap_or("");
    assert!(sys_details.contains("Continue learning [work]"));
    assert!(sys_details.contains("cargo clippy"));
    assert!(!sys_details.contains("QA check"));

    let recap_card = all
        .iter()
        .find(|k| k.source_id.starts_with(wr::CARD_SOURCE_PREFIX))
        .expect("week recap card");
    let recap_details = recap_card.details.as_deref().unwrap_or("");
    assert!(recap_details.contains("Verify whether cargo check catches"));
    assert!(!recap_details.contains("QA check"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// A store that answers JSON the way the live fetcher treats it: `page`
/// refuses it and `source` serves it.
struct JsonStore(BTreeMap<String, String>);

impl pulse_feed::Net for JsonStore {
    fn source(&self, req: &ps::SourceReq, _: Option<&ps::CacheEntry>) -> ps::Fetched {
        match self.0.get(&req.url) {
            Some(body) => ps::Fetched::Body {
                body: body.clone(),
                etag: None,
                last_modified: None,
            },
            None => ps::Fetched::Failed("HTTP 404".into()),
        }
    }

    fn page(&self, _: &str) -> Result<String, String> {
        Err("not a web page".into())
    }

    fn image(&self, _: &str) -> Result<Vec<u8>, pulse_feed::FetchErr> {
        Err(pulse_feed::FetchErr::Gone("HTTP 404".into()))
    }
}

#[test]
fn release_radar_posts_from_the_stores_json() {
    let dir = temp_config();
    let details = |id: u32, kind: &str, name: &str, dlc: &[u32], soon: bool| {
        let body = serde_json::json!({ id.to_string(): { "success": true, "data": {
            "type": kind, "name": name, "dlc": dlc,
            "release_date": { "coming_soon": soon, "date": "14 Dec, 2026" }
        }}});
        (rr::details_url(id), body.to_string())
    };
    let store = JsonStore(BTreeMap::from([
        details(100, "game", "Star Forge", &[101, 102], false),
        details(101, "dlc", "Star Forge: Deep Space", &[], true),
        details(102, "dlc", "Star Forge: Owned Pack", &[], true),
    ]));
    let games = || {
        [(100, "Star Forge", 600), (102, "Owned Pack", 0)]
            .map(|(app_id, name, playtime_min)| SteamGame {
                app_id,
                name: name.into(),
                last_played: 0,
                playtime_min,
            })
            .to_vec()
    };
    assert_eq!(release_radar_with(&ctx(&dir, WED_8AM), &store, games), 1);
    let cards = live_cards(&dir);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "Coming: Star Forge: Deep Space");
    assert_eq!(
        cards[0].body.as_deref(),
        Some("New DLC for Star Forge. Out 14 Dec, 2026.")
    );
    assert_eq!(rr::load(&dir).posted, BTreeSet::from([101]));
    let next_day = ctx(&dir, WED_8AM + rr::CHECK_EVERY_MS);
    assert_eq!(
        release_radar_with(&next_day, &store, games),
        0,
        "posted once"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
