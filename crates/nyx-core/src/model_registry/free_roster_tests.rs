use std::cell::RefCell;

use serde_json::json;

use super::*;

/// 2026-12-29 00:00 UTC.
const NOW: u64 = 1_798_502_400_000;

fn row(id: &str, input: &[&str], takes: &[&str]) -> Value {
    json!({
        "id": id,
        "canonical_slug": "vendor/paid-slug",
        "name": id,
        "context_length": 262_144,
        "architecture": {"input_modalities": input, "output_modalities": ["text"]},
        "pricing": {"prompt": "0", "completion": "0"},
        "supported_parameters": takes,
    })
}

fn endpoint(id: &str, status: i64, uptime: Option<f64>) -> Value {
    json!({
        "model_id": id,
        "pricing": {"prompt": "0", "completion": "0", "discount": 0},
        "status": status,
        "uptime_last_30m": uptime,
        "uptime_last_1d": uptime,
    })
}

const TEXT: &[&str] = &["text"];
const SEES: &[&str] = &["text", "image"];
const ALL: &[&str] = &["tools", "structured_outputs", "reasoning"];

/// OpenRouter's answers by path; anything else is a 404.
fn wire<'a>(
    rows: Vec<Value>,
    endpoints: Vec<(&'static str, Value)>,
    asked: &'a RefCell<Vec<String>>,
) -> impl Fn(&str) -> Result<(u16, String), String> + 'a {
    let list = json!({ "data": rows }).to_string();
    move |path| {
        asked.borrow_mut().push(path.to_string());
        if path == "/models" {
            return Ok((200, list.clone()));
        }
        Ok(endpoints
            .iter()
            .find(|(id, _)| path == format!("/models/{id}/endpoints"))
            .map_or(
                (404, json!({"error": {"code": 404}}).to_string()),
                |(_, e)| (200, json!({"data": {"endpoints": e}}).to_string()),
            ))
    }
}

fn ids(r: &FreeRoster) -> Vec<(&str, Standing)> {
    r.models
        .iter()
        .map(|m| (m.id.as_str(), m.standing))
        .collect()
}

#[test]
fn only_free_ids_that_answer_in_text_stay_and_each_is_checked_by_its_free_id() {
    let mut expired = row("v/expired:free", TEXT, ALL);
    expired["expiration_date"] = json!("2026-12-28");
    let mut painter = row("v/painter:free", TEXT, ALL);
    painter["architecture"]["output_modalities"] = json!(["image"]);
    let asked = RefCell::new(Vec::new());
    let get = wire(
        vec![
            row("z-ai/glm-5.3:free", TEXT, ALL),
            row("v/zero-priced", TEXT, ALL),
            row("v/online:free:online", TEXT, ALL),
            row("v/llama-guard-4:free", TEXT, ALL),
            painter,
            expired,
            row("v/gone:free", TEXT, ALL),
            row("v/empty:free", TEXT, ALL),
            row("v/down:free", TEXT, ALL),
            row("v/billed:free", TEXT, ALL),
            row("v/struggling:free", SEES, &["tools"]),
            row("~z-ai/glm-latest:free", TEXT, ALL),
            row("openrouter/free", SEES, ALL),
            row("openrouter/auto", SEES, ALL),
        ],
        vec![
            (
                "z-ai/glm-5.3:free",
                json!([endpoint("z-ai/glm-5.3:free", 0, Some(100.0))]),
            ),
            ("v/empty:free", json!([])),
            (
                "v/down:free",
                json!([endpoint("v/down:free", -5, Some(0.0))]),
            ),
            (
                "v/billed:free",
                json!([
                    {"model_id": "v/billed:free", "status": 0,
                     "pricing": {"prompt": "0", "completion": "0.000001"}},
                    endpoint("v/billed", 0, Some(100.0)),
                ]),
            ),
            (
                "v/struggling:free",
                json!([endpoint("v/struggling:free", -2, None)]),
            ),
        ],
        &asked,
    );
    let (roster, body) = read(&get, &FreeRoster::default(), NOW).unwrap();
    assert_eq!(
        ids(&roster),
        [
            ("z-ai/glm-5.3:free", Standing::Ok),
            ("v/struggling:free", Standing::Degraded),
            ("~z-ai/glm-latest:free", Standing::Alias),
            ("openrouter/free", Standing::Ok),
        ]
    );
    assert_eq!(roster.fetched_ms, NOW);
    assert!(body.contains("v/zero-priced"));
    let glm = roster.get("z-ai/glm-5.3:free").unwrap();
    assert_eq!(
        (glm.tools, glm.vision, glm.structured, glm.context),
        (true, false, true, Some(262_144))
    );
    let shaky = roster.get("v/struggling:free").unwrap();
    assert_eq!((shaky.vision, shaky.structured), (true, false));
    assert_eq!(
        asked.borrow().clone(),
        [
            "/models",
            "/models/z-ai/glm-5.3:free/endpoints",
            "/models/v/gone:free/endpoints",
            "/models/v/empty:free/endpoints",
            "/models/v/down:free/endpoints",
            "/models/v/billed:free/endpoints",
            "/models/v/struggling:free/endpoints",
        ]
    );
}

#[test]
fn a_bad_answer_is_an_error_and_an_unread_endpoint_keeps_its_last_standing() {
    let old = FreeRoster {
        fetched_ms: 1,
        models: vec![FreeModel {
            id: "v/shaky:free".into(),
            standing: Standing::Degraded,
            ..FreeModel::default()
        }],
    };
    for (status, body, why) in [
        (503, "{}", "HTTP 503"),
        (200, r#"{"data": []}"#, "no free models in the list"),
        (
            200,
            r#"{"data": [{"id": "v/paid"}]}"#,
            "no free models in the list",
        ),
        (200, r#"{"models": []}"#, "no model list"),
    ] {
        let got = read(&|_| Ok((status, body.to_string())), &old, NOW);
        assert_eq!(got.unwrap_err(), why, "{body}");
    }
    assert!(read(&|_| Ok((200, "<html>".into())), &old, NOW).is_err());
    assert_eq!(
        read(&|_| Err("no network".into()), &old, NOW).unwrap_err(),
        "no network"
    );

    let list = json!({"data": [
        row("v/shaky:free", TEXT, ALL),
        row("v/new:free", TEXT, ALL),
    ]})
    .to_string();
    let get = |path: &str| {
        Ok(if path == "/models" {
            (200, list.clone())
        } else {
            (500, String::new())
        })
    };
    assert_eq!(
        ids(&read(&get, &old, NOW).unwrap().0),
        [
            ("v/shaky:free", Standing::Degraded),
            ("v/new:free", Standing::Unchecked),
        ]
    );
}

#[test]
fn only_the_router_and_whole_free_variants_are_free_on_the_wire() {
    for (id, free) in [
        ("openrouter/free", true),
        ("z-ai/glm-5.3:free", true),
        ("~z-ai/glm-latest:free", true),
        ("z-ai/glm-5.3", false),
        ("z-ai/glm-5.3:free:online", false),
        ("z-ai/glm-5.3:online:free", false),
        ("z-ai/glm-5.3:nitro", false),
        ("vendor/openrouter/free", false),
        ("openrouter/auto", false),
        (":free", false),
        ("", false),
    ] {
        assert_eq!(is_free_wire(id), free, "{id}");
    }
}

/// OpenRouter's list on 2026-12-29: every default model healthy.
fn today() -> FreeRoster {
    let m = |id: &str, vision: bool, structured: bool, standing: Standing| FreeModel {
        id: id.into(),
        name: id.into(),
        context: Some(131_072),
        tools: true,
        vision,
        structured,
        standing,
        ..FreeModel::default()
    };
    FreeRoster {
        fetched_ms: NOW,
        models: vec![
            m(
                "prime-intellect/intellect-4:free",
                false,
                true,
                Standing::Ok,
            ),
            m("~recursive/flint-latest:free", false, true, Standing::Alias),
            m("recursive/flint-v1.1:free", false, true, Standing::Ok),
            m("scaledown/toolcall:free", false, false, Standing::Degraded),
            FreeModel {
                tools: false,
                ..m("liquid/lfm-3-1.7b:free", false, true, Standing::Ok)
            },
            m("particle-ai/particle-1:free", true, true, Standing::Ok),
            m("z-ai/glm-5.3:free", false, true, Standing::Ok),
            m(
                "nvidia/nemotron-3.5-lightning:free",
                false,
                false,
                Standing::Ok,
            ),
            m("google/gemma-4-26b-a4b-it:free", true, true, Standing::Ok),
            m("google/gemma-4-31b-it:free", true, true, Standing::Ok),
            FreeModel {
                context: None,
                ..m("openrouter/free", true, true, Standing::Ok)
            },
        ],
    }
}

const TRAINING_OFF: Option<bool> = Some(true);
const TRAINING_ON: Option<bool> = Some(false);

#[test]
fn the_default_order_puts_training_models_late_and_the_router_last() {
    let open = Privacy::new(TRAINING_ON, "", true);
    assert_eq!(
        chain(&today(), &open, &Need::default(), None),
        [
            "z-ai/glm-5.3:free",
            "recursive/flint-v1.1:free",
            "google/gemma-4-31b-it:free",
            "google/gemma-4-26b-a4b-it:free",
            "particle-ai/particle-1:free",
            "prime-intellect/intellect-4:free",
            "nvidia/nemotron-3.5-lightning:free",
            "openrouter/free",
        ]
    );
}

#[test]
fn training_models_and_unknown_policies_stay_out_when_training_is_off() {
    let private = [
        "z-ai/glm-5.3:free",
        "recursive/flint-v1.1:free",
        "google/gemma-4-31b-it:free",
        "google/gemma-4-26b-a4b-it:free",
        "openrouter/free",
    ];
    for privacy in [
        Privacy::new(TRAINING_OFF, "", true),
        Privacy::new(TRAINING_OFF, "allow", false),
        // Never read: not a yes.
        Privacy::new(None, "", true),
    ] {
        let need = Need::default();
        assert_eq!(chain(&today(), &privacy, &need, None), private);
        // A model nobody has stated a policy for can't be picked either.
        assert!(!privacy.allows("scaledown/toolcall:free"));
        assert_eq!(
            chain(&today(), &privacy, &need, Some("liquid/lfm-3-1.7b:free")),
            private
        );
    }
    // Neither keep nor train: only the router, held to that by the request.
    for privacy in [
        Privacy::new(TRAINING_ON, "", false),
        Privacy::new(TRAINING_ON, "zdr", true),
    ] {
        assert_eq!(
            chain(&today(), &privacy, &Need::default(), None),
            ["openrouter/free"]
        );
        assert!(!privacy.collects("openrouter/free"));
        assert!(!privacy.collects("z-ai/glm-5.3:free"));
    }
}

#[test]
fn the_router_may_use_keeping_providers_only_when_none_of_them_can_train() {
    assert!(Privacy::new(TRAINING_OFF, "", true).collects("openrouter/free"));
    assert!(Privacy::new(TRAINING_ON, "", true).collects("openrouter/free"));
    let unread = Privacy::new(None, "", true);
    assert!(!unread.collects("openrouter/free"));
    assert!(unread.collects("z-ai/glm-5.3:free"));
}

#[test]
fn the_chain_keeps_only_models_that_can_take_the_step() {
    let p = Privacy::new(TRAINING_ON, "", true);
    let image = Need {
        vision: true,
        ..Need::default()
    };
    let sees = [
        "google/gemma-4-31b-it:free",
        "google/gemma-4-26b-a4b-it:free",
        "particle-ai/particle-1:free",
        "openrouter/free",
    ];
    assert_eq!(chain(&today(), &p, &image, None), sees);
    // A pick that can't see never gets the image.
    assert_eq!(chain(&today(), &p, &image, Some("z-ai/glm-5.3:free")), sees);
    let structured = Need {
        structured: true,
        ..Need::default()
    };
    assert!(!chain(&today(), &p, &structured, None)
        .contains(&"nvidia/nemotron-3.5-lightning:free".to_string()));
    let tools = Need {
        tools: true,
        ..Need::default()
    };
    assert_eq!(
        chain(&today(), &p, &tools, Some("liquid/lfm-3-1.7b:free"))[0],
        "z-ai/glm-5.3:free"
    );
    let long = Need {
        ctx_tokens: 131_073,
        ..Need::default()
    };
    assert_eq!(chain(&today(), &p, &long, None), ["openrouter/free"]);
}

#[test]
fn a_pick_leads_and_a_removed_or_struggling_model_is_passed_over() {
    let p = Privacy::new(TRAINING_ON, "", true);
    let need = Need::default();
    let all = chain(&today(), &p, &need, None);
    // Kept out of the order, still there to choose.
    for id in ["scaledown/toolcall:free", "liquid/lfm-3-1.7b:free"] {
        assert!(!all.contains(&id.to_string()));
        let picked = chain(&today(), &p, &need, Some(id));
        assert_eq!(picked[0], id);
        assert_eq!(picked[1..], all);
    }
    let picked = chain(&today(), &p, &need, Some("google/gemma-4-31b-it:free"));
    assert_eq!(picked.len(), all.len());
    assert_eq!(
        picked[..2],
        ["google/gemma-4-31b-it:free", "z-ai/glm-5.3:free"]
    );
    // A saved pick OpenRouter no longer offers falls back to the order.
    assert_eq!(
        chain(&today(), &p, &need, Some("cohere/north-mini-code:free")),
        all
    );
    let mut changed = today();
    changed.models.retain(|m| m.id != "z-ai/glm-5.3:free");
    for m in &mut changed.models {
        if m.id == "recursive/flint-v1.1:free" {
            m.standing = Standing::Degraded;
        }
    }
    assert_eq!(
        chain(&changed, &p, &need, None)[0],
        "google/gemma-4-31b-it:free"
    );
}

#[test]
fn a_saved_list_reads_back_and_the_bundled_one_stands_in_until_then() {
    let dir = std::env::temp_dir().join(format!("free-roster-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let first = load(&dir);
    assert_eq!(first.fetched_ms, 0);
    assert!(first.stale(NOW));
    let p = Privacy::new(TRAINING_OFF, "", true);
    assert_eq!(
        chain(&first, &p, &Need::default(), None)[0],
        "z-ai/glm-5.3:free"
    );
    let image = Need {
        vision: true,
        ..Need::default()
    };
    assert_eq!(
        chain(&first, &p, &image, None)[0],
        "google/gemma-4-31b-it:free"
    );

    save(&dir, &today()).unwrap();
    let saved = load(&dir);
    assert_eq!(saved, today());
    assert!(!saved.stale(NOW + 4 * 60 * 60 * 1000 - 1));
    assert!(saved.stale(NOW + 4 * 60 * 60 * 1000));
    assert!(saved.stale(NOW - 1), "a clock set back reads again");
    std::fs::write(roster_path(&dir), "{broken").unwrap();
    assert_eq!(load(&dir).fetched_ms, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- What a chain can take ----------------------------------------------------

/// The parts of OpenRouter's rows of 2026-12-29 that say what a request may hold.
fn live_row(id: &str, context: u64, output: Value, must_reason: bool, takes: &[&str]) -> Value {
    let mut r = row(id, TEXT, takes);
    r["context_length"] = json!(context);
    r["top_provider"] = json!({"context_length": context, "max_completion_tokens": output});
    r["reasoning"] = json!({ "mandatory": must_reason });
    r
}

/// [`read`] over those rows, each with one endpoint that adds what `says`
/// gives for it.
fn live(says: impl Fn(&str) -> Value) -> FreeRoster {
    const GLM: &[&str] = &["max_tokens", "reasoning", "tools", "tool_choice", "seed"];
    let list = json!({"data": [
        live_row("z-ai/glm-5.3:free", 1_048_576, json!(943_718), true, GLM),
        live_row("recursive/flint-v1.1:free", 262_144, json!(235_929), true,
            &["max_tokens", "reasoning", "tools", "seed"]),
        live_row("google/gemma-4-31b-it:free", 262_144, json!(32_768), false, GLM),
        live_row("google/gemma-4-26b-a4b-it:free", 262_144, json!(32_768), false, GLM),
        live_row("nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free", 256_000, json!(65_536), false, GLM),
        live_row("openrouter/free", 200_000, Value::Null, false,
            &["max_tokens", "reasoning", "tools", "tool_choice", "seed", "parallel_tool_calls"]),
    ]})
    .to_string();
    let get = |path: &str| {
        let Some(id) = path
            .strip_prefix("/models/")
            .and_then(|p| p.strip_suffix("/endpoints"))
        else {
            return Ok((200, list.clone()));
        };
        let mut e = endpoint(id, 0, Some(99.0));
        for (k, v) in says(id).as_object().unwrap() {
            e[k] = v.clone();
        }
        Ok((200, json!({"data": {"endpoints": [e]}}).to_string()))
    };
    read(&get, &FreeRoster::default(), NOW).unwrap().0
}

fn named(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

const GLM: &str = "z-ai/glm-5.3:free";
const FLINT: &str = "recursive/flint-v1.1:free";
const GEMMA_31: &str = "google/gemma-4-31b-it:free";
const GEMMA_26: &str = "google/gemma-4-26b-a4b-it:free";
const OMNI: &str = "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free";
const ROUTER: &str = "openrouter/free";

#[test]
fn a_chain_is_as_wide_as_its_smallest_model() {
    let r = live(|_| json!({}));
    let context = |ids: &[&str]| limits(&r, &named(ids)).context;
    assert_eq!(context(&[GLM, FLINT, GEMMA_31, GEMMA_26, ROUTER]), 200_000);
    assert_eq!(context(&[GLM, FLINT, GEMMA_31, GEMMA_26]), 262_144);
    assert_eq!(context(&[GLM, FLINT, OMNI]), 256_000);
    assert_eq!(context(&[GLM]), 1_048_576);
    // The list that ships with the app says the same before the first read.
    let shipped = bundled();
    assert_eq!(limits(&shipped, &builtin::free_chain()).context, 200_000);
    assert_eq!(limits(&shipped, &named(&[GLM])).context, 1_048_576);
}

#[test]
fn an_answer_is_capped_by_the_smallest_stated_output_limit() {
    let r = live(|_| json!({}));
    let output = |ids: &[&str]| limits(&r, &named(ids)).max_output;
    assert_eq!(output(&[GLM, FLINT, GEMMA_26, ROUTER]), Some(32_768));
    assert_eq!(output(&[GLM, ROUTER]), Some(943_718), "a null is no limit");
    assert_eq!(output(&[ROUTER]), None);
    assert!(limits(&r, &named(&[GEMMA_31, FLINT])).must_reason);
    assert!(!limits(&r, &named(&[GEMMA_31, GEMMA_26])).must_reason);
}

#[test]
fn a_tighter_endpoint_narrows_its_model_and_a_wider_or_silent_one_does_not() {
    let r = live(|id| match id {
        GLM => json!({"context_length": 131_072, "max_completion_tokens": 16_384}),
        FLINT => json!({"context_length": 1_000_000, "max_completion_tokens": null}),
        GEMMA_31 => json!({"context_length": 262_144, "max_prompt_tokens": 100_000}),
        _ => json!({"context_length": null}),
    });
    let of = |id: &str| {
        let m = r.get(id).unwrap();
        (m.context, m.max_output)
    };
    assert_eq!(of(GLM), (Some(131_072), Some(16_384)));
    assert_eq!(of(FLINT), (Some(262_144), Some(235_929)));
    assert_eq!(of(GEMMA_31), (Some(100_000), Some(32_768)));
    assert_eq!(of(GEMMA_26), (Some(262_144), Some(32_768)));
}

#[test]
fn a_window_nobody_states_is_the_routers_and_a_model_without_one_is_passed_over() {
    let mut r = live(|_| json!({}));
    for m in &mut r.models {
        if m.id == GLM || m.id == ROUTER {
            m.context = None;
        }
    }
    let context = |ids: &[&str]| limits(&r, &named(ids)).context;
    assert_eq!(context(&[GLM]), 200_000);
    assert_eq!(context(&[GLM, FLINT]), 262_144);
    assert_eq!(context(&[GLM, FLINT, ROUTER]), 200_000);
    assert_eq!(context(&["v/unlisted:free"]), 200_000);
    assert_eq!(context(&[]), 200_000);
}

#[test]
fn a_field_goes_out_only_when_every_model_of_the_chain_takes_it() {
    let mut r = live(|_| json!({}));
    let default = named(&[GLM, FLINT, GEMMA_31, GEMMA_26, ROUTER]);
    let takes = |r: &FreeRoster, ids: &[String], f: &str| all_take(r, ids, f);
    assert_eq!(takes(&r, &default, "tools"), Some(true));
    assert_eq!(takes(&r, &default, "tool_choice"), Some(false), "not Flint");
    assert_eq!(takes(&r, &default, "parallel_tool_calls"), Some(false));
    assert_eq!(
        takes(&r, &named(&[ROUTER]), "parallel_tool_calls"),
        Some(true)
    );
    r.models[0].takes.clear();
    assert_eq!(takes(&r, &named(&[GLM]), "tools"), None);
    assert_eq!(takes(&r, &default, "tools"), None);
    assert_eq!(takes(&r, &default, "tool_choice"), Some(false));
    assert_eq!(takes(&r, &[], "tools"), None);
}

/// A list an older version saved has none of the new fields.
#[test]
fn a_list_saved_before_these_limits_still_loads() {
    let old = r#"{"fetched_ms": 5, "models": [{"id": "z-ai/glm-5.3:free", "name": "GLM", "context": 1048576, "tools": true, "standing": "ok"}, {"id": "openrouter/free", "name": "Router"}]}"#;
    let r: FreeRoster = serde_json::from_str(old).unwrap();
    let both = named(&[GLM, ROUTER]);
    assert_eq!(
        limits(&r, &both),
        Limits {
            context: 200_000,
            max_output: None,
            must_reason: false
        }
    );
    assert_eq!(all_take(&r, &both, "tools"), None);
}
