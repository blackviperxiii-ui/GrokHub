use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

use nyx_core::local_facts::routing::{Level, Override};
use nyx_core::model_registry::ModelMeta;

use super::*;
use crate::client::FunctionCall;
use crate::route::local_ladder::{
    clear_measured_tps, coding_tool_standing, fits_surface, note_measured_tps,
    pick_for_tier_with_build, EngineBuildForTests, LocalSurface, LocalTier,
};
use crate::route::{ask, capabilities, multi_agent_eligible, RouteInput};

const CODER_7B: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const TEMPLATE: &str = "{% if tools %}<tool_call>{% endif %}{% if enable_thinking is defined and enable_thinking is false %}<think></think>{% endif %}";

fn gguf(arch: &str, size: &str) -> Vec<u8> {
    let mut kv = Vec::new();
    let text = |kv: &mut Vec<u8>, s: &str| {
        kv.extend((s.len() as u64).to_le_bytes());
        kv.extend(s.as_bytes());
    };
    for (k, v) in [
        ("general.architecture", arch),
        ("general.size_label", size),
        ("tokenizer.chat_template", TEMPLATE),
    ] {
        text(&mut kv, k);
        kv.extend(8u32.to_le_bytes());
        text(&mut kv, v);
    }
    text(&mut kv, &format!("{arch}.context_length"));
    kv.extend(4u32.to_le_bytes());
    kv.extend(131_072u32.to_le_bytes());
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend(4u64.to_le_bytes());
    out.extend(kv);
    out
}

struct Home {
    dir: PathBuf,
    _cfg: crate::perm::ConfigGuard,
    _build: EngineBuildForTests,
}

impl Home {
    fn new(label: &str) -> Self {
        let dir = crate::harness::test_dir(label);
        std::fs::create_dir_all(dir.join("models")).unwrap();
        refresh();
        clear_measured_tps();
        Home {
            _cfg: crate::perm::ConfigGuard::set(&dir),
            _build: EngineBuildForTests::set(Some(13_000)),
            dir,
        }
    }

    fn add(&self, file: &str, arch: &str, size: &str) -> (String, PathBuf) {
        let path = self.dir.join("models").join(file);
        std::fs::write(&path, gguf(arch, size)).unwrap();
        refresh();
        (id_for_path(&self.dir, &path), path)
    }

    fn install(&self, id: &str) -> PathBuf {
        let m = local_setup::model_by_id(id).unwrap();
        let path = nyx_core::model_download::final_path(&self.dir.join("models"), m);
        std::fs::write(&path, b"gguf").unwrap();
        refresh();
        path
    }

    fn bench(&self, rows: &[(&str, f64)]) {
        let mut b = BenchCache::new();
        let hw = local_autoconfig::launch_profile().map_or("gpu:8:16:ssd".into(), |p| {
            local_bench::machine_key_for_profile(&p)
        });
        for (id, speed) in rows {
            b.insert_measured(
                &format!("exact-engine-v1:1:2|{hw}{LOADED_BACKEND_SCOPE}CUDA"),
                id,
                Some(13_000),
                *speed,
                Some(400.0),
            );
        }
        b.save(&self.dir).unwrap();
        refresh();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        clear_measured_tps();
        refresh();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn listed(rows: &[(&str, u8)]) -> Override {
    let legacy: serde_json::Map<String, Value> = rows
        .iter()
        .map(|(id, score)| {
            let s = json!({"score": score, "source": "measured"});
            (
                id.to_string(),
                json!({"skills": {"code": s, "chat": s}, "tool_standing": "clear"}),
            )
        })
        .collect();
    Override::set(Some(&json!({"schema": 1, "legacy": legacy}).to_string()))
}

fn pick<'a>(surface: LocalSurface, ids: &[&'a str]) -> Option<&'a str> {
    pick_for_tier_with_build(surface, LocalTier::Standard, ids, Some(13_000))
}

#[test]
fn listed_capabilities_choose_whatever_the_models_are_called() {
    let home = Home::new("records-listed");
    for (weak, strong, twin) in [
        ("acme-70b", "zeta-20b", "omega-20b"),
        ("qwen4-coder-70b", "plain-20b", "gemma-4-thing-20b"),
    ] {
        let _o = listed(&[(weak, 65), (strong, 85), (twin, 84)]);
        for surface in [LocalSurface::Code, LocalSurface::Chat] {
            assert_eq!(pick(surface, &[weak, strong]), Some(strong));
        }
        home.bench(&[(weak, 300.0), (strong, 20.0), (twin, 60.0)]);
        assert_eq!(pick(LocalSurface::Code, &[weak, strong, twin]), Some(twin));
    }
    let _o = listed(&[("writer", 30)]);
    assert!(!fits_surface(LocalSurface::Code, "writer"));
    assert!(fits_surface(LocalSurface::Chat, "writer"));
}

#[test]
fn the_faster_of_two_equal_models_wins() {
    let home = Home::new("records-tie");
    let _o = listed(&[("alpha", 70), ("beta", 70)]);
    let ids = ["beta", "alpha"];
    assert_eq!(pick(LocalSurface::Code, &ids), Some("alpha"));
    home.bench(&[("alpha", 20.0), ("beta", 0.0)]);
    assert_eq!(pick(LocalSurface::Code, &ids), Some("alpha"));
    home.bench(&[("alpha", 20.0), ("beta", 60.0)]);
    assert_eq!(pick(LocalSurface::Code, &ids), Some("beta"));
    assert_eq!(pick(LocalSurface::Chat, &ids), Some("beta"));
    // Casual chat keeps its own choice.
    assert_eq!(
        pick_for_tier_with_build(LocalSurface::Chat, LocalTier::Light, &ids, None),
        Some("alpha")
    );
    note_measured_tps("alpha", 90.0);
    assert_eq!(pick(LocalSurface::Code, &ids), Some("alpha"));
}

#[test]
fn unknown_models_are_judged_by_evidence_and_never_by_name() {
    let home = Home::new("records-unknown");
    let b = Some(13_000);
    for id in [
        "qwen4-custom-30b",
        "gemma-4-custom",
        "gemma4-custom",
        "mystery",
    ] {
        assert_eq!(
            coding_tool_standing(id, b),
            ToolStanding::NotDefault,
            "{id}"
        );
        note_tool_outcome(&home.dir, id, b, true);
        assert_eq!(coding_tool_standing(id, b), ToolStanding::NotDefault);
        note_tool_outcome(&home.dir, id, b, true);
        assert_eq!(coding_tool_standing(id, b), ToolStanding::Clear);
        assert_eq!(
            coding_tool_standing(id, Some(13_001)),
            ToolStanding::NotDefault
        );
        note_tool_outcome(&home.dir, id, b, false);
        note_tool_outcome(&home.dir, id, b, false);
        refresh();
        assert_eq!(coding_tool_standing(id, b), ToolStanding::NotDefault);
    }

    // Alone it still serves; a proven model goes first.
    let ids = ["coder-30b", "coder-14b"];
    assert_eq!(pick(LocalSurface::Code, &ids[..1]), Some(ids[0]));
    assert_eq!(pick(LocalSurface::Code, &ids), Some(ids[0]));
    for _ in 0..2 {
        note_tool_outcome(&home.dir, ids[1], b, true);
    }
    assert_eq!(pick(LocalSurface::Code, &ids), Some(ids[1]));
}

#[test]
fn held_models_stay_held_and_catalog_standing_is_unchanged() {
    let home = Home::new("records-held");
    let (added, _) = home.add("renamed.gguf", "qwen4exp", "35B");
    for id in ["qwen4-35b-a3b-q4_k_m", added.as_str()] {
        for _ in 0..3 {
            note_tool_outcome(&home.dir, id, Some(13_000), true);
        }
        assert_eq!(coding_tool_standing(id, Some(13_000)), ToolStanding::Held);
    }
    assert_eq!(
        record_for(&home.dir, &added).unwrap().tool_standing,
        ToolStanding::Held
    );
    for m in local_setup::local_models() {
        for build in [None, Some(9_000), Some(99_999)] {
            assert_eq!(
                coding_tool_standing(m.id, build),
                local_setup::facts(m.id).unwrap().tool_standing(build),
                "{}",
                m.id
            );
        }
    }
    for (id, want) in [
        ("local:small", ToolStanding::Clear),
        ("gemma-4-12b-it-abliterated-q4_k", ToolStanding::NotDefault),
        (
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            ToolStanding::NotDefault,
        ),
        ("qwen4-35b-a3b-uncensored-q4_k_m", ToolStanding::Held),
    ] {
        assert_eq!(coding_tool_standing(id, None), want, "{id}");
    }
}

#[test]
fn turns_teach_only_what_they_show() {
    let called = TurnOutput {
        calls: vec![FunctionCall {
            call_id: "1".into(),
            name: "read".into(),
            arguments: "{}".into(),
        }],
        ..TurnOutput::default()
    };
    assert_eq!(tool_result(&Ok(called.clone())), Some(true));
    assert_eq!(
        tool_result(&Ok(TurnOutput {
            truncated: true,
            ..called
        })),
        None
    );
    assert_eq!(tool_result(&Ok(TurnOutput::default())), None);
    assert_eq!(
        tool_result(&Err(format!("{}: x", local_harmony::UNREADABLE_TOOL_CALL))),
        Some(false)
    );
    assert_eq!(tool_result(&Err("connection refused".into())), None);
}

#[test]
fn one_resolver_finds_catalog_and_added_models() {
    let home = Home::new("records-resolve");
    let small = home.install(CODER_7B);
    let (id, path) = home.add("mine-coder-27B.gguf", "acme", "27B");
    assert!(id.starts_with("local:mine-coder-27b-"), "{id}");
    let listed = local::discovered_model_meta(&path, None, 0).unwrap();
    assert_eq!(listed.id, id);

    for name in [
        id.as_str(),
        bare_id(&id),
        "mine-coder-27B.gguf",
        path.to_str().unwrap(),
    ] {
        let r = resolve(&home.dir, name).unwrap();
        assert_eq!(
            (r.id.as_str(), &r.path, r.catalog),
            (id.as_str(), &path, None)
        );
    }
    for name in [CODER_7B.to_string(), format!("local:{CODER_7B}")] {
        let r = resolve(&home.dir, &name).unwrap();
        assert_eq!((r.id.as_str(), &r.path), (CODER_7B, &small));
    }
    assert_eq!(id_for_path(&home.dir, &small), CODER_7B);
    assert_eq!(resolve(&home.dir, "local:gone-0123abcd"), None);
}

#[test]
fn installed_records_carry_measured_speed_and_rank_added_models() {
    let home = Home::new("records-installed");
    home.install(CODER_7B);
    let (id, path) = home.add("mine-coder-27B.gguf", "acme", "27B");
    home.bench(&[(CODER_7B, 55.0)]);
    let mut run = local_history::Run::chat(18.0, Some(200.0), None);
    run.load_ms = Some(4_000);
    local_history::record(&home.dir, &local_history::model_name(&path), run).unwrap();
    refresh();

    let all: Vec<CapabilityRecord> = installed_records(&home.dir)
        .into_iter()
        .filter(|r| r.id == id || r.id == CODER_7B)
        .collect();
    let t = routing::current().thresholds();
    let order = record::ranked(&all, Domain::Code, &t);
    assert_eq!(order.len(), 2);
    assert_eq!(order[0].id, id);
    assert_eq!(order[0].origin, record::Origin::Added);
    assert_eq!(order[0].max_context, 131_072);
    assert!(order[0].qualifies(Domain::Code, Level::Heavy, true, &t));
    assert_eq!(
        order[0].measured,
        Measured {
            decode_tok_s: Some(18.0),
            prefill_tok_s: Some(200.0),
            load_ms: Some(4_000)
        }
    );
    assert_eq!(
        order[1].measured,
        Measured {
            decode_tok_s: Some(55.0),
            prefill_tok_s: Some(400.0),
            load_ms: None
        }
    );
    assert_eq!(cached_speed(&id, Some(13_000)), Some(18.0));
    assert_eq!(
        record_for(&home.dir, "muse-glimmer-1.5-30b-q4_k")
            .unwrap()
            .skill(Domain::Code),
        91
    );
}

/// Answer each request with `reply(body)`.
fn serve(
    n: usize,
    reply: fn(&Value) -> (u16, Value),
) -> (String, std::thread::JoinHandle<Vec<Value>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..n {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let (status, out) = reply(&body);
            let out = out.to_string();
            write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                out.len()
            )
            .unwrap();
            seen.push(body);
        }
        seen
    });
    (url, h)
}

fn answer(message: Value) -> (u16, Value) {
    (
        200,
        json!({"choices": [{"message": message}],
               "timings": {"predicted_per_second": 42.0, "prompt_per_second": 300.0}}),
    )
}

fn good(body: &Value) -> (u16, Value) {
    let prompt = body["messages"][0]["content"].as_str().unwrap();
    if body.get("tools").is_some() {
        let args = if prompt.contains("tea") {
            r#"{"label":"tea","minutes":5}"#
        } else {
            r#"{"label":"oven","minutes":40}"#
        };
        return answer(
            json!({"tool_calls": [{"function": {"name": "set_timer", "arguments": args}}]}),
        );
    }
    let n = if prompt.contains("pens") { "28" } else { "12" };
    answer(json!({"content": format!("<think>3</think>{n}")}))
}

#[test]
fn calibration_measures_an_added_model() {
    let home = Home::new("records-calibrate");
    let (id, _) = home.add("mine-16B.gguf", "acme", "16B");
    let (url, server) = serve(4, good);
    let c = calibrate(&home.dir, &id, &url, "t", false).unwrap();
    assert_eq!(
        c,
        Calibration {
            tool_calls_ok: 2,
            tool_calls: 2,
            checks_ok: 2,
            checks: 2,
            decode_tok_s: Some(42.0),
            prefill_tok_s: Some(300.0)
        }
    );
    let sent = server.join().unwrap();
    assert_eq!(
        sent[0]["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    refresh();
    let r = record_for(&home.dir, &id).unwrap();
    assert_eq!(r.tool_standing, ToolStanding::Clear);
    assert_eq!(
        r.tool_reliability,
        Skill {
            score: 84,
            source: SkillSource::Measured
        }
    );
    assert_eq!(r.measured.decode_tok_s, Some(42.0));
    assert_eq!(r.skill(Domain::Code), 58);
}

#[test]
fn failed_calibration_lowers_the_record_and_a_broken_server_leaves_none() {
    let home = Home::new("records-calibrate-bad");
    let (id, _) = home.add("mine-16B.gguf", "acme", "16B");
    assert!(calibrate(&home.dir, &id, "http://example.com:80", "t", false).is_err());
    let (url, server) = serve(1, |_| (503, json!({"error": "loading"})));
    assert!(calibrate(&home.dir, &id, &url, "t", false).is_err());
    server.join().unwrap();
    assert_eq!(outcomes(&home.dir, &id, Some(13_000)), Outcomes::default());

    let (url, server) = serve(4, |body| {
        if body.get("tools").is_some() {
            (
                500,
                json!({"error": {"message": "Failed to parse tool call"}}),
            )
        } else {
            answer(json!({"content": "no idea"}))
        }
    });
    let c = calibrate(&home.dir, &id, &url, "t", true).unwrap();
    assert_eq!((c.tool_calls_ok, c.tool_calls, c.checks_ok), (0, 2, 0));
    assert_eq!(server.join().unwrap()[0]["model"], local_preset::SLOT_CHAT);
    let r = record_for(&home.dir, &id).unwrap();
    assert_eq!(r.tool_standing, ToolStanding::NotDefault);
    assert_eq!(r.tool_reliability.score, 59);
    assert_eq!(r.skill(Domain::Code), 43);
}

#[test]
fn a_model_marked_multi_agent_keeps_to_multi_agent_turns() {
    let _o = Override::set(Some(
        r#"{"schema":1,"cloud":{"acme-swarm":{"multi_agent":true}}}"#,
    ));
    let plain = RouteInput {
        text: "hello",
        ..RouteInput::default()
    };
    let deep = RouteInput {
        text: "Do a deep dive research report comparing PostgreSQL, MySQL, and SQLite across durability, indexing, concurrency, and scaling",
        ask_kind: Some(ask::AskKind::Research),
        ..RouteInput::default()
    };
    let tools = RouteInput {
        needs_tools: true,
        ..deep.clone()
    };
    let named = RouteInput {
        named_model: Some("acme swarm"),
        ..plain.clone()
    };
    let vague = RouteInput {
        named_model: Some("acme"),
        ..plain.clone()
    };
    for (input, want) in [
        (&plain, false),
        (&deep, true),
        (&tools, false),
        (&named, true),
        (&vague, false),
    ] {
        assert_eq!(multi_agent_eligible(input, "acme-swarm"), want, "{input:?}");
        assert!(multi_agent_eligible(input, "acme-solo"));
    }
}

#[test]
fn corrupt_facts_leave_routing_working() {
    let _o = Override::set(Some("{broken"));
    assert_eq!(
        coding_tool_standing("small", None),
        ToolStanding::NotDefault
    );
    assert_eq!(coding_tool_standing(CODER_7B, None), ToolStanding::Clear);
    assert_eq!(pick(LocalSurface::Code, &[CODER_7B]), Some(CODER_7B));
    let mut caps = capabilities::derive_caps(&ModelMeta::default());
    assert!(!capabilities::apply_seed("grok-4.8", &mut caps));
    assert!(crate::route::is_multi_agent("grok-4.20-multi-agent-0309"));
}

#[test]
fn lookups_take_under_a_millisecond() {
    let home = Home::new("records-perf");
    home.install(CODER_7B);
    let (id, _) = home.add("mine-16B.gguf", "acme", "16B");
    home.bench(&[(CODER_7B, 55.0)]);
    for id in [CODER_7B, id.as_str()] {
        let best = (0..5)
            .map(|_| {
                let at = Instant::now();
                for _ in 0..20 {
                    assert!(resolve(&home.dir, id).is_some());
                    assert!(record_for(&home.dir, id).is_some());
                    let _ = coding_tool_standing(id, Some(13_000));
                    let _ = cached_speed(id, Some(13_000));
                }
                at.elapsed() / 20
            })
            .min()
            .unwrap();
        assert!(best < Duration::from_millis(1), "{id}: {best:?}");
    }
}
