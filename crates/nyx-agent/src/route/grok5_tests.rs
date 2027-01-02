//! Grok 5 beta in the router: a candidate for hard work once the account
//! lists it, out of routing when it doesn't, and never in casual chat.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nyx_core::local_facts::routing::Override;
use nyx_core::model_registry::profile::{write_profile, EffortTiming, ModelProfile, ProbeResult};
use nyx_core::model_registry::quota::QuotaLedger;
use nyx_core::model_registry::store::{load_registry, registry_path, save_registry};
use nyx_core::model_registry::{
    builtin, grok5, Credential, Listing, ModelMeta, ModelState, Registry, RegistryEvent, SourceKind,
};

use super::chat_online_first_tests::{non_holdout_session, HolderGuard};
use super::heal;
use super::live::{self, RouteCall};
use super::local::{self, ForceOn};
use super::matrix_tests::Rt;
use super::score::{self, ScoreCtx};
use super::sizing::{SizeEstimate, SizeNeeds, TaskSize};
use super::table::{self, RoutingTable, TableInputs};
use super::{Route, RouteInput, Router};
use crate::client::{ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest};
use crate::client::{StreamEvent, TurnOutput};
use crate::CancelToken;

const NOW: u64 = 1_000_000;
const G5: &str = "grok-5-beta";
const G4: &[&str] = &[
    "grok-4.7",
    "grok-4.3",
    "grok-4.20-0309-reasoning",
    "grok-4.20-0309-non-reasoning",
];

/// An xAI listing row carrying the model's published values.
fn row(id: &str) -> ModelMeta {
    let p = builtin::get(id).expect("profile");
    ModelMeta {
        id: id.into(),
        context_length: p.context,
        prices: p.prices(),
        efforts: p.efforts.clone(),
        input_modalities: p.input.clone(),
        tool_calling: Some(true),
        structured_output: Some(true),
        api_shape: Some("responses".into()),
        ..ModelMeta::default()
    }
}

fn listing(rows: Vec<ModelMeta>) -> Listing {
    let mut l = Listing::new(SourceKind::XaiApi, rows);
    l.tier = Some("SuperGrok Heavy".into());
    l
}

fn registry(cred: Credential, rows: Vec<ModelMeta>, with_local: bool) -> Registry {
    let mut reg = Registry::default();
    reg.entitlement.credential = cred;
    let mut listings = vec![listing(rows)];
    if with_local {
        listings.push(Listing::new(
            SourceKind::Local,
            local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
        ));
    }
    reg.apply_refresh(&listings, &[], 1);
    reg
}

fn rows(ids: &[&str]) -> Vec<ModelMeta> {
    ids.iter().map(|i| row(i)).collect()
}

fn fleet(with_g5: bool) -> Vec<ModelMeta> {
    let mut r = rows(G4);
    if with_g5 {
        r.push(row(G5));
    }
    r
}

fn profile(meta: &ModelMeta) -> ModelProfile {
    ModelProfile::build(
        meta,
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
        },
        1,
    )
}

fn profiles(reg: &Registry) -> BTreeMap<String, ModelProfile> {
    reg.models
        .iter()
        .map(|(id, r)| (id.clone(), profile(&r.meta)))
        .collect()
}

fn table_of(reg: &Registry, profiles: &BTreeMap<String, ModelProfile>) -> RoutingTable {
    table::build_table(
        &TableInputs { reg, profiles },
        &table::EvalCache::default(),
        NOW,
    )
}

fn save(label: &str, reg: &Registry) -> PathBuf {
    let dir = crate::harness::test_dir(label);
    save_registry(&dir, reg).unwrap();
    for mut p in profiles(reg).into_values() {
        write_profile(&dir, &mut p).unwrap();
    }
    table::rebuild(&dir, None, true, NOW);
    dir
}

fn ask(class: &str, size: TaskSize, ctx: u64, needs: SizeNeeds) -> RouteInput<'_> {
    RouteInput {
        provider: "xai",
        class,
        current_model: "grok-4.7",
        d: 0.5,
        ctx_tokens: ctx,
        needs_tools: true,
        size: Some(SizeEstimate {
            size,
            needs,
            ..SizeEstimate::default()
        }),
        ..RouteInput::default()
    }
}

fn decide(dir: &Path, label: &str, class: &str, text: &str, ctx: u64) -> live::Decision {
    let ep = non_holdout_session(label);
    live::decide(dir, &call(&ep, class, text, ctx), NOW)
}

fn call<'a>(ep: &'a str, class: &'a str, text: &'a str, ctx: u64) -> RouteCall<'a> {
    RouteCall {
        provider: "xai",
        class,
        model: "grok-4.7",
        episode: ep,
        session: ep,
        text,
        ctx_tokens: ctx,
        needs_tools: true,
        providers: true,
        ..RouteCall::default()
    }
}

const HARD_REASON: &str = "prove that the square root of 2 is irrational";
const HARD_DESIGN: &str =
    "think hard: design a fault-tolerant Raft consensus engine and analyze split-brain recovery";
const HARD_CODE: &str = "Refactor the payment service and the ledger across every crate in the repo, migrate the database schema without downtime, and fix the race condition in the worker pool";
const SMALL_EDIT: &str = "fix the typo on line 3 of README.md";

fn needs() -> (SizeNeeds, SizeNeeds, SizeNeeds) {
    let none = SizeNeeds::default();
    (
        SizeNeeds {
            reasoning: true,
            ..none
        },
        SizeNeeds {
            tools: true,
            ..none
        },
        SizeNeeds {
            long_context: true,
            ..none
        },
    )
}

fn hard_asks() -> Vec<RouteInput<'static>> {
    let (reason, tools, long) = needs();
    vec![
        ask("chat:reason", TaskSize::Medium, 4_000, reason),
        ask("code:multi-file", TaskSize::Long, 60_000, tools),
        // Past grok-4.7's 500k window, inside Grok 5's 576k.
        ask("chat:reason", TaskSize::Long, 520_000, long),
    ]
}

fn choose(input: &RouteInput<'_>, reg: &Registry) -> Route {
    let pr = profiles(reg);
    Router::choose(input, reg, &pr, &table_of(reg, &pr), NOW)
}

/// Save again with a later file time, so the live snapshot re-reads it.
fn resave(dir: &Path, reg: &Registry, bump_secs: u64) {
    save_registry(dir, reg).unwrap();
    bump(dir, bump_secs);
}

fn bump(dir: &Path, secs: u64) {
    let f = std::fs::File::options()
        .write(true)
        .open(registry_path(dir))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn a_listed_grok5_takes_hard_work_when_it_is_the_best_model() {
    for cred in [Credential::Plan, Credential::ApiKey] {
        let reg = registry(cred, fleet(true), false);
        assert_eq!(reg.get(G5).unwrap().state, ModelState::Live);
        for input in hard_asks() {
            let r = choose(&input, &reg);
            assert_eq!(r.model, G5, "{cred:?} {}: {:?}", input.class, r.rule_ids);
            assert_eq!(r.effort.as_deref(), Some("high"), "{:?}", r.rule_ids);
        }
    }
}

#[test]
fn a_cheaper_capable_model_keeps_the_work_it_fits() {
    let (_, tools, _) = needs();
    let reg = registry(Credential::Plan, fleet(true), false);
    for input in [
        ask("code:edit-small", TaskSize::Short, 2_000, tools),
        ask("code:edit-small", TaskSize::Medium, 8_000, tools),
        ask(
            "chat:default",
            TaskSize::Medium,
            8_000,
            SizeNeeds::default(),
        ),
    ] {
        let r = choose(&input, &reg);
        assert_eq!(
            r.model, "grok-4.20-0309-reasoning",
            "{}: {:?}",
            input.class, r.rule_ids
        );
    }
    // An API key keeps its own model for the same work.
    let key = registry(Credential::ApiKey, fleet(true), false);
    let r = choose(
        &ask("code:edit-small", TaskSize::Medium, 8_000, tools),
        &key,
    );
    assert_eq!(r.model, "grok-4.7");
    assert!(
        r.rule_ids.iter().any(|r| r == "key:keep"),
        "{:?}",
        r.rule_ids
    );
}

#[test]
fn a_grok5_priced_far_above_the_kept_model_does_not_take_its_work() {
    let (reason, _, _) = needs();
    let mut dear = row(G5);
    dear.prices.prompt = Some(2_000_000);
    dear.prices.completion = Some(6_000_000);
    let mut list = rows(G4);
    list.push(dear);
    let reg = registry(Credential::ApiKey, list, false);
    let r = choose(&ask("chat:reason", TaskSize::Medium, 20_000, reason), &reg);
    assert_eq!(r.model, "grok-4.7", "{:?}", r.rule_ids);
}

#[test]
fn the_scorer_ranks_grok5_behind_small_models_on_light_chat() {
    let reg = registry(Credential::Plan, fleet(true), false);
    let quota = QuotaLedger::default();
    let ctx = |lane, size, needs| ScoreCtx {
        lane,
        size: Some(SizeEstimate {
            size,
            needs,
            ..SizeEstimate::default()
        }),
        goal: None,
        sensitive: false,
        adult: false,
        level: nyx_core::local_governor::Level::Normal,
        quota: &quota,
        ctx_tokens: 1_000,
        now_ms: NOW,
        canary: None,
        helper: false,
        allow_multi_agent: false,
    };
    let order = |c: &ScoreCtx<'_>| {
        let ids = [G5, "grok-4.7", "grok-4.3", "grok-4.20-0309-non-reasoning"];
        score::order(
            ids.iter().map(|s| s.to_string()).collect(),
            &reg,
            &RoutingTable::default(),
            c,
            true,
            &mut Vec::new(),
        )
    };
    for (lane, size) in [
        ("chat:quick", TaskSize::Tiny),
        ("chat:default", TaskSize::Short),
    ] {
        let got = order(&ctx(lane, size, SizeNeeds::default()));
        assert_eq!(got[0], "grok-4.20-0309-non-reasoning", "{lane}: {got:?}");
        assert!(got[2..].contains(&G5.to_string()), "{lane}: {got:?}");
    }
    let (reason, _, _) = needs();
    let got = order(&ctx("chat:reason", TaskSize::Medium, reason));
    assert_eq!(got[0], G5, "{got:?}");
}

#[test]
fn the_live_router_sends_hard_asks_to_grok5_and_tops_out_at_max() {
    let _h = HolderGuard::set(None);
    for cred in [Credential::Plan, Credential::ApiKey] {
        let dir = save("g5-live", &registry(cred, fleet(true), false));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        for (i, (text, ctx, effort)) in [
            (HARD_REASON, 2_000, "high"),
            (HARD_REASON, 120_000, "high"),
            (HARD_DESIGN, 2_000, "max"),
            (HARD_CODE, 2_000, "high"),
        ]
        .into_iter()
        .enumerate()
        {
            let d = decide(
                &dir,
                &format!("g5-live-{cred:?}-{i}"),
                "chat:default",
                text,
                ctx,
            );
            assert_eq!(d.route.model, G5, "{cred:?} {text}: {:?}", d.route.rule_ids);
            assert_eq!(d.route.effort.as_deref(), Some(effort), "{text}");
        }
        let d = decide(
            &dir,
            &format!("g5-small-{cred:?}"),
            "chat:default",
            SMALL_EDIT,
            4_000,
        );
        let want = if cred == Credential::Plan {
            "grok-4.20-0309-reasoning"
        } else {
            "grok-4.7"
        };
        assert_eq!(d.route.model, want, "{:?}", d.route.rule_ids);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn an_unlisted_effort_for_grok5_follows_its_menu() {
    let reg = registry(Credential::Plan, fleet(true), false);
    let sent = |model, effort| {
        let input = RouteInput {
            provider: "xai",
            class: "unlisted:class",
            current_model: model,
            current_effort: Some(effort),
            episode_model: Some(model),
            ..RouteInput::default()
        };
        let r = choose(&input, &reg);
        assert_eq!(r.model, model, "{:?}", r.rule_ids);
        r.effort
    };
    assert_eq!(sent(G5, "xhigh").as_deref(), Some("max"));
    assert_eq!(sent(G5, "max").as_deref(), Some("max"));
    assert_eq!(sent(G5, "none"), None);
    assert_eq!(sent("grok-4.7", "max").as_deref(), Some("xhigh"));
}

#[test]
fn grok5_missing_from_the_listing_is_never_routed_until_it_appears() {
    let _h = HolderGuard::set(None);
    let mut reg = registry(Credential::Plan, rows(&["grok-4.7"]), false);
    assert_eq!(grok5::state(&reg), Some(ModelState::NotInPlan));
    assert_eq!(
        grok5::access(&reg, true).reason(),
        "Grok 5 beta isn't available on this account."
    );
    let full = registry(Credential::Plan, fleet(false), false);
    let got: Vec<String> = hard_asks().iter().map(|i| choose(i, &full).model).collect();
    assert_eq!(got, ["grok-4.7", "grok-4.7", "grok-4.3"]);
    let dir = save("g5-access", &reg);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let d = decide(&dir, "g5-access-a", "chat:default", HARD_DESIGN, 2_000);
    assert_eq!(d.route.model, "grok-4.7");
    assert_eq!(d.route.effort.as_deref(), Some("xhigh"));

    // Access granted later: the next refresh is enough.
    reg.apply_refresh(&[listing(rows(&["grok-4.7", G5]))], &[], 2);
    resave(&dir, &reg, 10);
    write_profile(&dir, &mut profile(&reg.get(G5).unwrap().meta)).unwrap();
    table::rebuild(&dir, None, true, NOW);
    let d = decide(&dir, "g5-access-b", "chat:default", HARD_DESIGN, 2_000);
    assert_eq!(d.route.model, G5, "{:?}", d.route.rule_ids);

    // Access withdrawn: out again, even with its old table rows.
    let mut events = reg.apply_refresh(&[listing(rows(&["grok-4.7"]))], &[], 3);
    assert_eq!(reg.get(G5).unwrap().state, ModelState::NotInPlan);
    resave(&dir, &reg, 20);
    let d = decide(&dir, "g5-access-c", "chat:default", HARD_DESIGN, 2_000);
    assert_eq!(d.route.model, "grok-4.7", "{:?}", d.route.rule_ids);

    // Neither change raises a notice.
    events.push(RegistryEvent::Notice {
        text: "plan changed".into(),
    });
    assert!(events.contains(&RegistryEvent::Removed { id: G5.into() }));
    assert_eq!(
        heal::heal_messages(&events, &reg, &profiles(&reg), NOW).msgs,
        Vec::new()
    );
    assert_eq!(heal::joined_messages(&[G5.to_string()]), Vec::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// xAI refusing Grok 5 the way the client reports it, answering the rest.
struct RefusesGrok5 {
    dir: PathBuf,
    seen: Mutex<Vec<String>>,
}

impl ModelClient for RefusesGrok5 {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        _sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.seen.lock().unwrap().push(req.model.clone());
        if req.model == G5 {
            grok5::deny_saved(&self.dir);
            bump(&self.dir, 10);
            return Err(ClientError::Server {
                status: 404,
                message: grok5::NO_ACCESS.into(),
                retry_after_secs: None,
            });
        }
        Ok(TurnOutput {
            text: "answered".into(),
            ..TurnOutput::default()
        })
    }
}

#[test]
fn a_refused_grok5_turn_moves_to_the_next_grok_model_once() {
    let _h = HolderGuard::set(None);
    let dir = save(
        "g5-refused",
        &registry(Credential::Plan, rows(&["grok-4.7", G5]), false),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let client = RefusesGrok5 {
        dir: dir.clone(),
        seen: Mutex::new(Vec::new()),
    };
    let send = |label: &str| {
        let req = ResponsesRequest {
            model: "grok-4.7".into(),
            input: vec![InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText(HARD_DESIGN.into())],
            }],
            conversation_id: non_holdout_session(label),
            effort: None,
            tools: Vec::new(),
            hosted_search: false,
            text_format: None,
            call_timeout: None,
        };
        live::stream_routed(
            &client,
            &req,
            &CancelToken::new(),
            &mut |_| {},
            "chat:default",
        )
        .unwrap()
        .text
    };
    assert_eq!(send("g5-refused-a"), "answered");
    assert_eq!(*client.seen.lock().unwrap(), [G5, "grok-4.7"]);
    let now = nyx_core::now_ms();
    assert!(super::online_availability::snapshot(&dir, now).provider_available("xai", now));
    assert_eq!(send("g5-refused-b"), "answered");
    assert_eq!(*client.seen.lock().unwrap(), [G5, "grok-4.7", "grok-4.7"]);
    super::refresh::fold_health(&dir);
    assert_eq!(
        load_registry(&dir).get(G5).unwrap().state,
        ModelState::NotInPlan
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn casual_chat_stays_on_the_same_local_model_with_grok5_listed() {
    let _h = HolderGuard::set(None);
    let _on = ForceOn::with(Some(Arc::new(Rt)));
    let turns = [
        ("chat:quick", "what's the capital of France?"),
        ("chat:default", "hi"),
        ("chat:default", "lol so whats new with you"),
        (
            "chat:default",
            "im just chillin, what do you have planned for tonight, also happy new year",
        ),
        (
            "chat:default",
            "yeah this is main chat were we chill and discuss and cuss",
        ),
    ];
    let run = |with_g5: bool| {
        let dir = save(
            "g5-casual",
            &registry(Credential::Plan, fleet(with_g5), true),
        );
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let ep = non_holdout_session(&format!("g5-casual-{with_g5}"));
        let out: Vec<(String, Vec<String>)> = turns
            .iter()
            .enumerate()
            .map(|(i, (class, text))| {
                let d = live::decide(&dir, &call(&ep, class, text, 800), NOW + i as u64 * 1_000);
                assert!(d.on_device(), "{text}: {:?}", d.route);
                (d.route.model, d.route.rule_ids)
            })
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        out
    };
    let before = run(false);
    let after = run(true);
    let models: Vec<&str> = after.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(models, ["local:small"; 5]);
    assert_eq!(after, before);
}

#[test]
fn grok5_is_read_through_its_profile_by_the_catalog_routing_facts() {
    let mut g5 = row(G5);
    g5.aliases = vec!["fixture-alias-5".into()];
    let reg = registry(Credential::ApiKey, vec![row("grok-4.7"), g5], false);
    let dir = save("g5-facts", &reg);
    let lane = |id: &str| {
        let mut c = super::capabilities::derive_caps(&ModelMeta::bare(id));
        assert!(super::capabilities::apply_seed(id, &mut c), "{id}");
        (c.reasoning, c.code, c.long_context, c.tools)
    };
    let (reason, _, _) = needs();
    let hard = ask("chat:reason", TaskSize::Medium, 4_000, reason);

    for id in [G5, "fixture-alias-5"] {
        assert_eq!(lane(id), (97, 84, 87, 92), "{id}");
        assert!(super::multi_agent_eligible(&hard, id), "{id}");
    }
    assert!(super::is_multi_agent("grok-4.20-multi-agent-0309"));
    let r = choose(&hard, &reg);
    assert_eq!(r.model, G5, "{:?}", r.rule_ids);

    // Fallback facts never replace the profile's lane or roles.
    {
        let _o = Override::set(Some(
            r#"{"schema":1,"cloud":{"grok-5-beta":{"aliases":["fixture-alias-5"],
              "seed":{"reasoning":1,"code":1},"multi_agent":true}}}"#,
        ));
        for id in [G5, "fixture-alias-5"] {
            assert_eq!(lane(id), (97, 84, 87, 92), "{id}");
            assert!(!super::is_multi_agent(id), "{id}");
        }
    }

    // The facts decide which profile roles mean several agents.
    let _o = Override::set(Some(r#"{"schema":1,"multi_agent_roles":["agentic"]}"#));
    for id in [G5, "fixture-alias-5"] {
        assert!(!super::multi_agent_eligible(&hard, id), "{id}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
