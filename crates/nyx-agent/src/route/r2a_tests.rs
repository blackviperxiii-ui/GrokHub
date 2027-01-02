//! Router R2a acceptance: chaos fixtures (zero network) heal with the right
//! route and the right message tier, one model per episode, fallbacks stay on
//! `included` routes, and the live path keeps an episode on its model.

use std::collections::BTreeMap;
use std::sync::Mutex;

use nyx_core::model_registry::cost_class::CostClass;
use nyx_core::model_registry::profile::{write_profile, EffortTiming, ModelProfile, ProbeResult};
use nyx_core::model_registry::store::save_registry;
use nyx_core::model_registry::{
    CallStatus, Credential, Listing, ModelMeta, ModelState, Observation, Prices, Registry,
    RegistryEvent, SourceKind,
};

use super::heal::{heal_messages, HealNotes};
use super::ladder::{rung, Pick};
use super::table::{
    build_table, table_path, ClassTable, EvalCache, RoutingTable, SpeedQuality, TableInputs,
    TableRow,
};
use super::{live, RouteInput, Router};
use crate::client::{
    ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
    Usage,
};
use crate::CancelToken;

pub(super) const IDS: [&str; 4] = ["grok-4.7", "grok-4.6", "grok-4.5", "grok-4.3"];
const NOW: u64 = 1_000_000;

fn meta(id: &str, image: bool) -> ModelMeta {
    let v: u64 = id
        .rsplit('.')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    let mut modalities = vec!["text".to_string()];
    if image {
        modalities.push("image".into());
    }
    ModelMeta {
        id: id.into(),
        context_length: Some(256_000),
        max_output: Some(32_000),
        // Newer costs more.
        prices: Prices {
            prompt: Some(10_000 * v),
            cached: Some(2_500 * v),
            completion: Some(50_000 * v),
            long_context_threshold: Some(200_000),
            ..Prices::default()
        },
        efforts: Some(vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ]),
        tool_calling: Some(true),
        structured_output: Some(true),
        input_modalities: Some(modalities),
        api_shape: Some("responses".into()),
        ..ModelMeta::default()
    }
}

fn ok_probe() -> ProbeResult {
    ProbeResult {
        status: "ok".into(),
        tool_call: Some(true),
        json_mode: Some(true),
        caching: Some(true),
        cached_tokens: Some(768),
        efforts: vec![EffortTiming {
            effort: "medium".into(),
            measured: "probe".into(),
            reply_ms: Some(900),
            tokens_per_sec: Some(40),
        }],
        ..ProbeResult::default()
    }
}

fn listing(metas: Vec<ModelMeta>, tier: &str) -> Listing {
    let mut l = Listing::new(SourceKind::XaiApi, metas);
    l.tier = Some(tier.into());
    l
}

/// Four grok-4.x models on a plan sign-in, every profile usable.
pub(super) fn fleet() -> (Registry, BTreeMap<String, ModelProfile>) {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    reg.apply_refresh(
        &[listing(
            IDS.iter().map(|id| meta(id, true)).collect(),
            "SuperGrok Heavy",
        )],
        &[],
        1,
    );
    let profiles = IDS
        .iter()
        .map(|id| {
            (
                id.to_string(),
                ModelProfile::build(&meta(id, true), ok_probe(), 1),
            )
        })
        .collect();
    (reg, profiles)
}

fn obs(
    model: &str,
    status: CallStatus,
    http: u16,
    ts_ms: u64,
    served: Option<&str>,
) -> Observation {
    Observation {
        model: model.into(),
        ts_ms,
        status,
        latency_ms: 700,
        served_model: served.map(str::to_string),
        endpoint_ok: true,
        reasoning_tokens: 0,
        cost_ticks: 0,
        http,
    }
}

fn burst(model: &str, status: CallStatus, http: u16, n: u64, from: u64) -> Vec<Observation> {
    (0..n)
        .map(|i| obs(model, status, http, from + i, None))
        .collect()
}

fn ask(model: &str) -> RouteInput<'_> {
    RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: model,
        current_effort: None,
        d: 0.5,
        needs_tools: true,
        ..RouteInput::default()
    }
}

type Apply = fn(&mut Registry, u64) -> Vec<RegistryEvent>;
/// (fixture, the model's state after, whether it posts one Home update)
type Fixture = (&'static str, Apply, ModelState, bool);

/// The model every fixture breaks.
const PIN: &str = "grok-4.6";

fn storm(reg: &mut Registry, t: u64) -> Vec<RegistryEvent> {
    reg.fold(&burst(PIN, CallStatus::NotFound, 404, 4, t)).0
}
fn busy(reg: &mut Registry, t: u64) -> Vec<RegistryEvent> {
    reg.fold(&burst(PIN, CallStatus::Pressure, 429, 3, t)).0
}
fn flap(reg: &mut Registry, t: u64) -> Vec<RegistryEvent> {
    reg.fold(&burst(PIN, CallStatus::Pressure, 503, 3, t)).0
}
fn redirect(reg: &mut Registry, t: u64) -> Vec<RegistryEvent> {
    reg.fold(&[obs(PIN, CallStatus::Ok, 200, t, Some("grok-4.7"))])
        .0
}
fn downgrade(reg: &mut Registry, t: u64) -> Vec<RegistryEvent> {
    let metas = IDS
        .iter()
        .filter(|id| **id != PIN)
        .map(|id| meta(id, true))
        .collect();
    reg.apply_refresh(&[listing(metas, "SuperGrok")], &[], t)
}
fn placeholder(reg: &mut Registry, t: u64) -> Vec<RegistryEvent> {
    let metas = IDS
        .iter()
        .map(|id| {
            if *id == PIN {
                ModelMeta::bare(id)
            } else {
                meta(id, true)
            }
        })
        .collect();
    reg.apply_refresh(&[listing(metas, "SuperGrok Heavy")], &[], t)
}

#[test]
fn chaos_fixtures_heal_with_the_right_route_and_exactly_the_planned_messages() {
    let fixtures: &[Fixture] = &[
        ("404 storm", storm, ModelState::Ghost, false),
        ("429 burst", busy, ModelState::Degraded, false),
        ("503 flap", flap, ModelState::Quarantined, false),
        ("redirected slug", redirect, ModelState::Redirected, false),
        ("tier downgrade", downgrade, ModelState::NotInPlan, true),
        ("placeholder row", placeholder, ModelState::Ghost, false),
    ];
    for (name, apply, state, tells) in fixtures {
        let (mut reg, profiles) = fleet();
        let table = build_table(
            &TableInputs {
                reg: &reg,
                profiles: &profiles,
            },
            &EvalCache::default(),
            NOW,
        );
        let events = apply(&mut reg, NOW);
        assert_eq!(reg.get(PIN).unwrap().state, *state, "{name}");
        let route = Router::choose(&ask(PIN), &reg, &profiles, &table, NOW + 10);
        assert!(!route.no_route, "{name}");
        assert_ne!(route.model, PIN, "{name}: never the broken model");
        let mut notes = HealNotes::default();
        let told = notes.admit(heal_messages(&events, &reg, &profiles, NOW), NOW);
        assert_eq!(told.len(), usize::from(*tells), "{name}: {told:?}");
        // The incident goes on: nothing more is said.
        let again = apply(&mut reg, NOW + 1_000);
        assert!(
            notes
                .admit(
                    heal_messages(&again, &reg, &profiles, NOW + 1_000),
                    NOW + 1_000
                )
                .is_empty(),
            "{name}"
        );
    }
}

#[test]
fn a_plan_change_reads_as_the_plan_words_it_and_names_no_model() {
    let (mut reg, profiles) = fleet();
    let ev = downgrade(&mut reg, NOW);
    let told = heal_messages(&ev, &reg, &profiles, NOW).msgs;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].title, "Your plan changed");
    assert_eq!(
        told[0].text,
        "Your plan no longer includes some of the AI models it had. Auto keeps going on the ones it still has."
    );
    let none_left = super::heal::plan_change_msg("SuperGrok", false);
    assert_eq!(
        none_left.text,
        "Your plan no longer includes some of the AI models it had, and none left in it can answer right now."
    );
    for m in told.iter().chain([&none_left]) {
        let shown = format!("{} {}", m.title, m.text).to_ascii_lowercase();
        assert!(
            !shown.contains("grok-") && !shown.contains("grok 4"),
            "{shown}"
        );
    }
}

#[test]
fn a_flap_says_nothing_and_its_recovery_ends_the_incident() {
    let (mut reg, profiles) = fleet();
    let ev = flap(&mut reg, NOW);
    let heard = heal_messages(&ev, &reg, &profiles, NOW);
    assert!(heard.msgs.is_empty(), "{heard:?}");
    // Its half-open check passes: healthy again, the incident ends.
    let until = reg.get(PIN).unwrap().breaker.open_until_ms;
    reg.mark_half_open(PIN);
    let ev: Vec<RegistryEvent> = reg.half_open_result(PIN, true, until).into_iter().collect();
    let heard = heal_messages(&ev, &reg, &profiles, until);
    assert_eq!(reg.get(PIN).unwrap().state, ModelState::Live);
    assert_eq!(
        heard.cleared,
        vec![
            "unhealthy:grok-4.6".to_string(),
            "noroute:grok-4.6".to_string()
        ]
    );
    assert!(heard.msgs.is_empty());
}

#[test]
fn fallback_never_picks_a_route_that_is_not_included() {
    let (mut reg, profiles) = fleet();
    // grok-4.8 is in Grok Build's list only: its native cost class is unknown.
    let mut gb = Listing::new(SourceKind::GrokBuild, vec![ModelMeta::bare("grok-4.8")]);
    gb.tier = None;
    let mut api = listing(
        IDS.iter().map(|id| meta(id, true)).collect(),
        "SuperGrok Heavy",
    );
    api.tier = Some("SuperGrok Heavy".into());
    reg.apply_refresh(&[api.clone(), gb.clone()], &[], 2);
    assert_eq!(reg.get("grok-4.8").unwrap().state, ModelState::Live);
    for id in IDS {
        reg.fold(&burst(id, CallStatus::Error, 500, 3, NOW));
    }
    let r = Router::choose(
        &ask(PIN),
        &reg,
        &profiles,
        &RoutingTable::default(),
        NOW + 1,
    );
    assert!(r.no_route, "{:?}", r.rule_ids);
    assert_ne!(r.model, "grok-4.8");
    // Models on an API key are included at any price with no $/M ceiling or approval ask.
    let (mut keyed, profiles) = fleet();
    keyed.entitlement.credential = Credential::ApiKey;
    let r = Router::choose(
        &ask("grok-4.5"),
        &keyed,
        &profiles,
        &RoutingTable::default(),
        NOW,
    );
    assert_eq!(
        (
            r.model.as_str(),
            r.rule_ids[0].as_str(),
            r.replaced.as_deref()
        ),
        ("grok-4.5", "key:keep", None)
    );
    assert_eq!(r.cost_class, CostClass::Included);
    // A $75/M model is in Auto's pool and chosen with no ask card.
    keyed
        .models
        .get_mut("grok-4.5")
        .unwrap()
        .meta
        .prices
        .completion = Some(750_000);
    assert!(super::in_auto_pool(&keyed, "grok-4.5"));
    let r = Router::choose(
        &ask("grok-4.5"),
        &keyed,
        &profiles,
        &RoutingTable::default(),
        NOW,
    );
    assert_eq!(
        (r.model.as_str(), r.rule_ids[0].as_str()),
        ("grok-4.5", "key:keep")
    );
    // No sign-in: nothing native is included, the call keeps its own model.
    keyed.entitlement.credential = Credential::None;
    let r = Router::choose(
        &ask("grok-4.5"),
        &keyed,
        &profiles,
        &RoutingTable::default(),
        NOW,
    );
    assert_eq!(
        (r.model.as_str(), r.rule_ids[0].as_str()),
        ("grok-4.5", "cost:not_included")
    );
}

#[test]
fn a_vision_step_never_picks_a_model_without_image_input() {
    let (mut reg, mut profiles) = fleet();
    let text_only = meta("grok-4.7", false);
    reg.apply_refresh(
        &[listing(
            IDS.iter()
                .map(|id| {
                    if *id == "grok-4.7" {
                        text_only.clone()
                    } else {
                        meta(id, true)
                    }
                })
                .collect(),
            "SuperGrok Heavy",
        )],
        &[],
        2,
    );
    profiles.insert(
        "grok-4.7".into(),
        ModelProfile::build(&text_only, ok_probe(), 2),
    );
    let table = top_first("grok-4.7");
    let mut i = ask("grok-4.7");
    assert_eq!(
        Router::choose(&i, &reg, &profiles, &table, NOW).model,
        "grok-4.7"
    );
    i.needs_image = true;
    let r = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_ne!(r.model, "grok-4.7");
    assert!(reg
        .get(&r.model)
        .unwrap()
        .meta
        .input_modalities
        .as_ref()
        .unwrap()
        .contains(&"image".to_string()));
}

/// A hand-made table with `top` first in chat:default, the rest after.
pub(super) fn top_first(top: &str) -> RoutingTable {
    let mut order: Vec<&str> = vec![top];
    order.extend(IDS.iter().filter(|id| **id != top));
    let ranked = order
        .iter()
        .map(|m| TableRow {
            model: m.to_string(),
            effort: Some("medium".into()),
            quality: Some(0.8),
            est_cost_usd: Some(0.01),
            p50_latency_ms: Some(900),
            why: "the best balance for everyday chat in your plan".into(),
        })
        .collect();
    let mut t = RoutingTable {
        schema: 1,
        version: 1,
        ..RoutingTable::default()
    };
    let row = ClassTable {
        speed_quality: SpeedQuality::Balanced,
        ranked,
    };
    for lane in ["chat:default", "chat:reason", "code:edit-small", "debug"] {
        t.classes.insert(lane.into(), row.clone());
    }
    t
}

#[test]
fn a_replan_steps_up_one_model_for_the_call_and_the_episode_drops_back_after() {
    let (reg, profiles) = fleet();
    let table = top_first("grok-4.7");
    let mut i = ask("grok-4.7");
    i.episode_model = Some("grok-4.7");
    let before = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(before.model, "grok-4.7");
    assert!(
        before.rule_ids.contains(&"episode:keep".to_string()),
        "{:?}",
        before.rule_ids
    );
    i.pick = Some(Pick {
        rung: rung("high").unwrap(),
        rules: vec![super::STEP_UP_RULE.into()],
        ..Pick::default()
    });
    let up = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(up.model, "grok-4.6", "the next model in the class order");
    assert!(
        up.rule_ids.contains(&"model:next".to_string()),
        "{:?}",
        up.rule_ids
    );
    // The episode's own model never moved, so the next plain call is back on it.
    i.pick = None;
    assert_eq!(
        Router::choose(&i, &reg, &profiles, &table, NOW).model,
        "grok-4.7"
    );
}

#[test]
fn one_model_per_episode_over_fifty_episodes() {
    let (mut reg, profiles) = fleet();
    let tables = [top_first("grok-4.7"), top_first("grok-4.5")];
    let e2 = Pick {
        rung: rung("xhigh").unwrap(),
        rules: vec!["E2".into(), super::ladder::NEXT_MODEL.into()],
        ..Pick::default()
    };
    let mut per_episode = Vec::new();
    for ep in 0..50u64 {
        let mut model: Option<String> = None;
        let mut switches = 0;
        let mut quarantined: Option<String> = None;
        for step in 0..6u64 {
            let t = NOW + ep * 1_000 + step;
            // The table changes mid-episode every fifth episode.
            let table = &tables[((ep % 5 == 0) && step >= 2) as usize];
            // Every seventh episode its model goes unhealthy at step 3.
            let unhealthy = ep % 7 == 3 && step == 3;
            if unhealthy {
                let m = model.clone().unwrap();
                reg.fold(&burst(&m, CallStatus::Error, 0, 3, t));
                quarantined = Some(m);
            }
            // Every eleventh episode the check rejects twice at the ceiling at step 4.
            let reject = ep % 11 == 5 && step == 4;
            let mut i = ask("grok-4.7");
            i.episode_model = model.as_deref();
            i.pick = reject.then(|| e2.clone());
            let r = Router::choose(&i, &reg, &profiles, table, t);
            if let Some(prev) = &model {
                if *prev != r.model {
                    switches += 1;
                    assert!(
                        unhealthy || reject,
                        "episode {ep} step {step} switched {prev} → {} on {:?}",
                        r.model,
                        r.rule_ids
                    );
                }
            }
            model = Some(r.model);
        }
        if let Some(m) = quarantined {
            reg.mark_half_open(&m);
            reg.half_open_result(&m, true, u64::MAX / 2);
        }
        per_episode.push(switches);
    }
    per_episode.sort_unstable();
    assert!(per_episode[per_episode.len() / 2] <= 1, "{per_episode:?}");
    assert!(
        per_episode.iter().filter(|s| **s > 0).count() >= 5,
        "the fixture does switch on E2 and unhealthy: {per_episode:?}"
    );
}

struct Echo(Mutex<Vec<ResponsesRequest>>);

impl ModelClient for Echo {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.0.lock().unwrap().push(req.clone());
        Ok(TurnOutput {
            text: "ok".into(),
            reasoning: String::new(),
            calls: Vec::new(),
            usage: Usage {
                input_tokens: 900,
                cached_tokens: 800,
                ..Usage::default()
            },
            ..Default::default()
        })
    }
}

fn req(model: &str, session: &str, text: &str) -> ResponsesRequest {
    ResponsesRequest {
        text_format: None,
        model: model.into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(text.into())],
        }],
        conversation_id: session.into(),
        tools: Vec::new(),
        hosted_search: true,
        call_timeout: None,
    }
}

fn write_table(dir: &std::path::Path, t: &RoutingTable, bump_secs: u64) {
    let path = table_path(dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(t).unwrap()).unwrap();
    // A new mtime so the live snapshot re-reads it (file times can be coarse).
    let f = std::fs::File::options().write(true).open(&path).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(bump_secs))
        .unwrap();
}

#[test]
fn the_live_path_keeps_an_episode_on_its_model_and_pauses_with_no_route() {
    let dir = crate::harness::test_dir("route-r2a-live");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let (reg, profiles) = fleet();
    save_registry(&dir, &reg).unwrap();
    for p in profiles.values() {
        write_profile(&dir, &mut p.clone()).unwrap();
    }
    write_table(&dir, &top_first("grok-4.5"), 10);
    let echo = Echo(Mutex::new(Vec::new()));
    let send = |model: &str, text: &str| {
        live::stream_routed(
            &echo,
            &req(model, "r2a-session", text),
            &CancelToken::new(),
            &mut |_| {},
            "chat:default",
        )
        .map(|_| echo.0.lock().unwrap().last().unwrap().model.clone())
    };
    // Auto: the table's top model, for every step of the episode.
    assert_eq!(
        send("grok-4.7", "solve for x: 3x + 7 = 22").unwrap(),
        "grok-4.5"
    );
    write_table(&dir, &top_first("grok-4.3"), 20);
    assert_eq!(
        send("grok-4.7", "solve for x: 3x + 7 = 22").unwrap(),
        "grok-4.5",
        "a table change waits for the next episode"
    );
    assert_eq!(
        send("grok-4.7", "solve for y: 2y + 4 = 10").unwrap(),
        "grok-4.3",
        "a new user message is a new episode"
    );
    // Nothing healthy: the call pauses, nothing is sent, and the cabin hears why.
    let mut dead = reg.clone();
    for id in IDS {
        dead.fold(&burst(id, CallStatus::Error, 0, 3, NOW));
    }
    save_registry(&dir, &dead).unwrap();
    let f = std::fs::File::options()
        .write(true)
        .open(nyx_core::model_registry::store::registry_path(&dir))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30))
        .unwrap();
    let before = echo.0.lock().unwrap().len();
    let _ = live::take_no_route();
    assert_eq!(
        send("grok-4.7", "solve for x: 3x + 7 = 22").unwrap_err(),
        ClientError::Protocol((*live::NO_ROUTE_MSG).into())
    );
    assert_eq!(echo.0.lock().unwrap().len(), before);
    let (class, model, why) = live::take_no_route().unwrap();
    assert_eq!(
        (class.as_str(), model.as_str()),
        ("chat:default", "grok-4.7")
    );
    assert_eq!(
        why,
        "It failed 3 times in a row (server errors or timeouts), so it rests for a while."
    );
    // The wait's check finds grok-4.6 answering again: the paused step goes out on it, unasked.
    let back = super::wait::recheck(&dir, "grok-4.7", NOW + 60_000, &mut |m| {
        Some(m.id == "grok-4.6")
    });
    assert_eq!(back.as_deref(), Some("grok-4.6"));
    let f = std::fs::File::options()
        .write(true)
        .open(nyx_core::model_registry::store::registry_path(&dir))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(40))
        .unwrap();
    assert_eq!(send("grok-4.7", "one more").unwrap(), "grok-4.6");
    assert_eq!(live::take_no_route(), None);
    let _ = std::fs::remove_dir_all(dir);
}

// the table

use nyx_core::model_registry::probe::{ProbeCall, ProbeReply, ProbeTransport};

use super::table::{
    eval_texts, load_table, rebuild, run_evals, write_table as save_table, EvalEnv, TableFile,
    EVAL_SET, EVAL_TOKEN_CAP_PER_BUILD,
};
use crate::harness::{undo_change, UndoAsk};

/// Saves the fleet into a fresh config dir.
fn seeded(name: &str) -> (std::path::PathBuf, Registry, BTreeMap<String, ModelProfile>) {
    let dir = crate::harness::test_dir(name);
    let (reg, profiles) = fleet();
    save_registry(&dir, &reg).unwrap();
    for p in profiles.values() {
        write_profile(&dir, &mut p.clone()).unwrap();
    }
    (dir, reg, profiles)
}

#[test]
fn the_table_is_deterministic_and_rebuilds_only_when_its_inputs_change() {
    let (reg, profiles) = fleet();
    let inp = TableInputs {
        reg: &reg,
        profiles: &profiles,
    };
    let a = serde_json::to_string_pretty(&build_table(&inp, &EvalCache::default(), NOW)).unwrap();
    let b = serde_json::to_string_pretty(&build_table(&inp, &EvalCache::default(), NOW)).unwrap();
    assert_eq!(a, b, "byte-identical for the same inputs");

    let (dir, _, profiles) = seeded("route-r2a-rebuild");
    let first = rebuild(&dir, None, false, NOW);
    assert!(first.written);
    assert_eq!(first.version, 1);
    let bytes = std::fs::read(table_path(&dir)).unwrap();
    // Nothing changed: nothing is written, the file is untouched.
    let again = rebuild(&dir, None, false, NOW + 1);
    assert!(!again.written);
    assert_eq!(again.version, 1);
    assert_eq!(std::fs::read(table_path(&dir)).unwrap(), bytes);
    // A profile changes (grok-4.7's check failed): its hash moves and the table drops it.
    let mut broken = profiles["grok-4.7"].clone();
    broken.probe.failure = Some("Its check timed out.".into());
    let mut broken = ModelProfile::build(&meta("grok-4.7", true), broken.probe, 2);
    write_profile(&dir, &mut broken).unwrap();
    let moved = rebuild(&dir, None, false, NOW + 2);
    assert!(moved.written);
    assert_eq!(moved.version, 2);
    let t = load_table(&dir);
    assert!(t
        .classes
        .values()
        .all(|c| c.ranked.iter().all(|r| r.model != "grok-4.7")));
    assert_eq!(t.rows("chat:default").len(), 3);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_table_never_ranks_unusable_out_of_plan_or_metered_models() {
    let (mut reg, mut profiles) = fleet();
    downgrade(&mut reg, 2); // grok-4.6 leaves the plan
    let gb = Listing::new(SourceKind::GrokBuild, vec![meta("grok-4.8", true)]);
    let api = listing(
        IDS.iter()
            .filter(|id| **id != PIN)
            .map(|id| meta(id, true))
            .collect(),
        "SuperGrok",
    );
    reg.apply_refresh(&[api, gb], &[], 3);
    profiles.insert(
        "grok-4.8".into(),
        ModelProfile::build(&meta("grok-4.8", true), ok_probe(), 3),
    );
    let mut bad = ok_probe();
    bad.failure = Some("It never answered.".into());
    profiles.insert(
        "grok-4.3".into(),
        ModelProfile::build(&meta("grok-4.3", true), bad, 3),
    );
    let t = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    let ranked: std::collections::BTreeSet<&str> = t
        .classes
        .values()
        .flat_map(|c| c.ranked.iter().map(|r| r.model.as_str()))
        .collect();
    assert_eq!(
        ranked.into_iter().collect::<Vec<_>>(),
        vec!["grok-4.5", "grok-4.7"]
    );
}

#[test]
fn prepare_hard_rows_never_start_below_high() {
    let (mut reg, mut profiles) = fleet();
    // grok-4.5 only offers low and medium.
    let mut low = meta("grok-4.5", true);
    low.efforts = Some(vec!["low".into(), "medium".into()]);
    reg.apply_refresh(
        &[listing(
            IDS.iter()
                .map(|id| {
                    if *id == "grok-4.5" {
                        low.clone()
                    } else {
                        meta(id, true)
                    }
                })
                .collect(),
            "SuperGrok Heavy",
        )],
        &[],
        2,
    );
    profiles.insert("grok-4.5".into(), ModelProfile::build(&low, ok_probe(), 2));
    let t = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    let rows = t.rows(super::ladder::PREPARE_HARD);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.model != "grok-4.5"));
    for r in rows {
        assert!(
            rung(r.effort.as_deref().unwrap()).unwrap() >= rung("high").unwrap(),
            "{r:?}"
        );
    }
    assert!(
        t.rows("chat:default").iter().any(|r| r.model == "grok-4.5"),
        "it still ranks where low or medium is enough"
    );
}

/// Answers every eval right, and keeps what it was sent.
struct Grader(Vec<ProbeCall>, u64);

impl ProbeTransport for Grader {
    fn send(&mut self, call: &ProbeCall) -> Result<ProbeReply, String> {
        self.0.push(call.clone());
        let prompt = call.body["input"][0]["content"]
            .as_str()
            .unwrap_or_default();
        let item = EVAL_SET.iter().find(|i| i.prompt == prompt).unwrap();
        let mut reply = ProbeReply {
            status: 200,
            latency_ms: 800,
            input_tokens: 60,
            output_tokens: 10,
            reasoning_tokens: self.1,
            ..ProbeReply::default()
        };
        match item.check {
            super::table::Check::Exact(t) | super::table::Check::Json(t) => reply.text = t.into(),
            super::table::Check::Regex(_) => reply.text = String::new(),
            super::table::Check::Tool(n, a) => reply.tool_calls = vec![(n.into(), a.into())],
        }
        Ok(reply)
    }
}

#[test]
fn evals_send_only_the_fixed_set_and_stop_at_the_token_cap() {
    let dir = crate::harness::test_dir("route-r2a-evals");
    // User data the evals must never carry.
    std::fs::write(dir.join("memory.md"), "User's bank PIN is 4242").unwrap();
    let (reg, profiles) = fleet();
    let inp = TableInputs {
        reg: &reg,
        profiles: &profiles,
    };
    let mut cache = EvalCache::default();
    // Each call reasons hard, so the cap is reached partway.
    let mut grader = Grader(Vec::new(), 2_000);
    let (mut allow, mut spans) = (|| true, 0u32);
    let mut on_call = |_: &ProbeCall, _: &ProbeReply| spans += 1;
    let run = run_evals(
        &inp,
        &mut cache,
        EvalEnv {
            transport: &mut grader,
            guard: &mut allow,
            on_call: &mut on_call,
        },
    );
    assert!(run.capped, "{run:?}");
    assert!(run.tokens <= EVAL_TOKEN_CAP_PER_BUILD, "{run:?}");
    assert_eq!(run.calls as usize, grader.0.len());
    assert_eq!(spans, run.calls, "each call is one background:eval span");
    let texts = eval_texts();
    for c in &grader.0 {
        let body = c.body.to_string();
        assert!(!body.contains("4242") && !body.contains("User"));
        assert!(texts.contains(&c.body["input"][0]["content"].as_str().unwrap()));
        assert_eq!(c.body["store"], serde_json::json!(false));
    }
    // What ran is scored; what the cap left out ranks with quality null.
    let t = build_table(&inp, &cache, NOW);
    let all: Vec<&TableRow> = t.classes.values().flat_map(|c| c.ranked.iter()).collect();
    assert!(
        all.iter().any(|r| r.quality == Some(1.0)),
        "the fake answers everything right"
    );
    assert!(
        all.iter().any(|r| r.quality.is_none()),
        "the cap left pairs unscored"
    );
    // One eval build a day.
    assert!(cache.take_build(NOW));
    assert!(!cache.take_build(NOW + 1));
    assert!(cache.take_build(NOW + nyx_core::model_registry::probe::DAY_MS));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn undo_puts_the_previous_table_back_byte_identical() {
    let (dir, ..) = seeded("route-r2a-undo");
    assert!(rebuild(&dir, None, false, NOW).written);
    let v1 = std::fs::read(table_path(&dir)).unwrap();
    let mut t2 = top_first("grok-4.3");
    assert!(save_table(&dir, &mut t2, "test").unwrap());
    assert_eq!(t2.version, 2);
    assert!(models_file(&dir, "routing_table.v1.json").exists());
    assert_ne!(std::fs::read(table_path(&dir)).unwrap(), v1);
    // The ranking didn't change: nothing written.
    assert!(!save_table(&dir, &mut top_first("grok-4.3"), "again").unwrap());
    undo_change(
        &dir,
        &TableFile {
            path: &table_path(&dir),
        },
        UndoAsk::from_click(),
    )
    .unwrap();
    assert_eq!(std::fs::read(table_path(&dir)).unwrap(), v1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_five_old_tables_are_kept() {
    let (dir, ..) = seeded("route-r2a-keep");
    for (i, top) in IDS.iter().cycle().take(9).enumerate() {
        let mut t = top_first(top);
        t.built_at = i as u64;
        save_table(&dir, &mut t, "test").unwrap();
    }
    let olds: Vec<String> = std::fs::read_dir(nyx_core::model_registry::store::models_dir(&dir))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("routing_table.v"))
        .collect();
    assert_eq!(olds.len(), 5, "{olds:?}");
    assert!(
        olds.contains(&"routing_table.v8.json".to_string())
            && !olds.contains(&"routing_table.v3.json".to_string())
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn models_file(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    nyx_core::model_registry::store::models_dir(dir).join(name)
}

#[test]
fn a_long_chat_keeps_its_pin_until_a_cheaper_model_pays_for_the_resend() {
    assert_eq!(live::SESSION_KEEP_TOKENS, 16_000);
    let (reg, profiles) = fleet();
    let table = top_first("grok-4.3");
    let mut i = ask("grok-4.7");
    i.episode_model = Some("grok-4.7");
    i.ctx_tokens = 20_000;
    // One turn so far: one turn's saving is less than the history re-sent uncached.
    i.pin_turns = Some(1);
    let kept = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(kept.model, "grok-4.7");
    assert!(
        kept.rule_ids.contains(&"pin:keep".to_string())
            && kept.rule_ids.contains(&"episode:keep".to_string()),
        "{:?}",
        kept.rule_ids
    );
    // Two turns so far: two more expected, and the saving beats the re-send.
    i.pin_turns = Some(2);
    let down = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(down.model, "grok-4.3");
    assert!(
        down.rule_ids.contains(&"pin:downgrade".to_string())
            && !down.rule_ids.contains(&"episode:keep".to_string()),
        "{:?}",
        down.rule_ids
    );
    // Mid-turn (no pin) the episode keeps its model whatever it costs.
    i.pin_turns = None;
    let step = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(step.model, "grok-4.7");
    assert!(
        !step.rule_ids.iter().any(|r| r.starts_with("pin:")),
        "{:?}",
        step.rule_ids
    );
}

#[test]
fn a_pin_never_holds_back_a_turn_that_needs_a_stronger_model() {
    let (reg, profiles) = fleet();
    let table = top_first("grok-4.3");
    let mut i = ask("grok-4.3");
    i.episode_model = Some("grok-4.3");
    i.ctx_tokens = 20_000;
    i.pin_turns = Some(8);
    i.steer = super::ladder::Steer::Harder;
    let up = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(up.model, "grok-4.7");
    assert!(
        up.rule_ids.contains(&"pin:upgrade".to_string())
            && up
                .rule_ids
                .contains(&"attn:escalate:steer:mid_flow".to_string()),
        "{:?}",
        up.rule_ids
    );
    // E15 on a pinned chat: the stronger step goes ahead and says so.
    i.steer = super::ladder::Steer::default();
    i.pick = Some(Pick {
        rung: rung("xhigh").unwrap(),
        rules: vec!["E2".into(), super::ladder::NEXT_MODEL.into()],
        ..Pick::default()
    });
    let e15 = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(e15.model, "grok-4.7");
    assert!(
        e15.rule_ids.contains(&"model:stronger".to_string())
            && e15.rule_ids.contains(&"pin:upgrade".to_string()),
        "{:?}",
        e15.rule_ids
    );
}

#[test]
fn a_warm_cache_keeps_the_pin_and_a_cold_one_lets_a_cheaper_model_take_over() {
    let (reg, profiles) = fleet();
    let table = top_first("grok-4.3");
    let mut i = ask("grok-4.7");
    i.episode_model = Some("grok-4.7");
    i.ctx_tokens = 40_000;
    // One turn so far: one turn's saving doesn't pay for a warm re-send.
    i.pin_turns = Some(1);
    let warm = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(warm.model, "grok-4.7");
    assert!(
        warm.rule_ids.contains(&"pin:keep".to_string()),
        "{:?}",
        warm.rule_ids
    );
    // The chat sat idle past the cache's lifetime: the history goes
    // uncached either way, so the cheaper model takes over.
    i.switch_free = Some(super::switch_cost::SwitchFree::ColdCache);
    let cold = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(cold.model, "grok-4.3");
    assert!(
        cold.rule_ids.contains(&"switch:cold".to_string())
            && cold.rule_ids.contains(&"pin:downgrade".to_string()),
        "{:?}",
        cold.rule_ids
    );
    assert_eq!(
        super::log::switch_reason(None, &[], &cold.rule_ids),
        "switch:cold"
    );
}

#[test]
fn a_compaction_lets_the_episode_move_to_a_cheaper_model_mid_turn() {
    let (reg, profiles) = fleet();
    let table = top_first("grok-4.3");
    let mut i = ask("grok-4.7");
    i.episode_model = Some("grok-4.7");
    i.ctx_tokens = 6_000;
    let kept = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(kept.model, "grok-4.7");
    i.switch_free = Some(super::switch_cost::SwitchFree::Compacted);
    let moved = Router::choose(&i, &reg, &profiles, &table, NOW);
    assert_eq!(moved.model, "grok-4.3");
    assert!(
        moved.rule_ids.contains(&"switch:compacted".to_string())
            && !moved.rule_ids.contains(&"episode:keep".to_string())
            && !moved.rule_ids.iter().any(|r| r.starts_with("pin:")),
        "{:?}",
        moved.rule_ids
    );
    // A free switch never trades down to a pricier model: with the pricier
    // one on top of the table, the episode keeps the cheaper model it has.
    let pricier = top_first("grok-4.7");
    i.episode_model = Some("grok-4.3");
    let stays = Router::choose(&i, &reg, &profiles, &pricier, NOW);
    assert_eq!(stays.model, "grok-4.3");
    assert!(
        stays.rule_ids.contains(&"episode:keep".to_string()),
        "{:?}",
        stays.rule_ids
    );
}

#[test]
fn a_chat_pin_counts_its_typed_turns_and_follows_the_latest_model() {
    let key = "pin-count-chat";
    assert_eq!(live::session_model(key), None);
    live::keep_session_model(key, 11, "grok-4.7");
    // Tool steps of the same turn don't count again.
    live::keep_session_model(key, 11, "grok-4.7");
    assert_eq!(live::session_model(key), Some(("grok-4.7".to_string(), 1)));
    live::keep_session_model(key, 12, "grok-4.7");
    live::keep_session_model(key, 13, "grok-4.3");
    assert_eq!(live::session_model(key), Some(("grok-4.3".to_string(), 3)));
}
