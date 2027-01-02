//! Spike-4c coverage: every outbound request builder in `crates/` (a `ureq`
//! or `reqwest` agent or request, an agent from the `nyx_core::http`
//! facade, a websocket client) sits behind the EgressGuard. Each file
//! that builds one is listed in [`WRAPPED`] with how many it builds and the
//! guard call in front of them. A new builder fails this test until it is
//! wrapped and listed, so the next fetch can't skip the guard.
//!
//! Sources are read with `std::fs` (CRLF normalized), not `include_str!`, so the
//! check is the same on Windows. Test modules, `tests/` folders, and this file
//! are skipped: their fake servers are on loopback.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// What starts an outbound request.
const BUILDERS: &[&str] = &[
    "ureq::get(",
    "ureq::post(",
    "ureq::put(",
    "ureq::delete(",
    "ureq::head(",
    "ureq::patch(",
    "ureq::request(",
    "ureq::request_url(",
    "ureq::agent(",
    "ureq::builder(",
    "ureq::AgentBuilder::new(",
    "ureq::Agent::new(",
    // ureq 3 (behind the facade since LU-12 stage 5): its agent constructors,
    // bare so a `use ureq::Agent;` import is caught too, and `ureq::run`.
    "Agent::new_with_defaults(",
    "Agent::new_with_config(",
    "Agent::with_parts(",
    ".new_agent(",
    "ureq::run(",
    // reqwest (none left in `crates/` since LU-12 stage 5).
    "reqwest::blocking::Client::builder(",
    "reqwest::Client::builder(",
    "reqwest::blocking::Client::new(",
    "reqwest::Client::new(",
    "reqwest::get(",
    "reqwest::blocking::get(",
    // The app's own client (`nyx_core::http`): each agent counts where it's built.
    "http::agent(",
    "tungstenite::client(",
    "tungstenite::connect(",
    "tungstenite::client_tls_with_config(",
];

/// `(path under crates/, builders in it, the guard in front of them)`.
const WRAPPED: &[(&str, usize, &str)] = &[
    ("nyx-core/src/http.rs", 1, "agent factory (LU-12, ureq 3): no guard of its own; every caller is counted and listed here with the guard it runs first"),
    ("nyx-core/src/connectivity.rs", 1, "default_http_client: the connectivity re-probe (HEAD to the xAI models URL, no user data; run_probe_if_due sends nothing while Offline only is on) and the net log speed test (offline::refuse first)"),
    ("nyx-core/src/game_watch_league.rs", 1, "RiotLoopback: League's live client API on 127.0.0.1 only (loopback_self_signed: loopback-only resolver, https only, no redirects); no egress line (on-device)"),
    ("nyx-core/src/print_alerts/vision.rs", 1, "opt-in vision failure guard: loopback-only Obico and vision-model servers with offline::check_url and loopback_only_resolve; no egress line (on-device)"),
    ("nyx-core/src/creality/http.rs", 1, "3D printers on this network: router::probe refuses any address off it before the first request, no redirects; only a sliced file the person named or a printer command goes out, never chat data; no egress line (LAN only)"),
    ("nyx-agent/src/board_github.rs", 1, "project-chat GitHub board watcher: guard_quiet (the saved token, no chat data) before http::agent; api.github.com only, public_only, no redirects"),
    ("nyx-agent/src/client.rs", 1, "XaiClient::post_guarded (turns, /v1/responses/compact, Batch API submits): XAI_MODEL_ENDPOINTS or batch_url + guard_egress (chat, personal) to api.x.ai; get_guarded (Batch API status and results): batch_url + guard_egress (no user data), same agent"),
    ("nyx-agent/src/providers/grok_cli_proxy.rs", 1, "GrokCliProxyClient::try_stream (unofficial SuperGrok CLI proxy): offline::check_url + guard_egress (chat, personal) before http::agent; loopback override is test-only"),
    ("nyx-agent/src/ws_mode.rs", 1, "WsPool::turn's socket (WebSocket mode): only XaiClient::over_socket calls it, after guard_egress (chat, personal) for the same endpoint; api.x.ai, or a loopback ws URL in tests"),
    ("nyx-agent/src/mcp/http.rs", 1, "connect / ping: guard_quiet (no user data); call: guard_model_text (a recalled memory line goes, logged as personal)"),
    ("nyx-agent/src/route/providers.rs", 1, "ProviderSource::fetch / call_model: guard_provider (your grant, else the send rail refuses)"),
    ("nyx-agent/src/route/local.rs", 1, "probe_ollama_num_ctx: guard_quiet (a model name, no user data) before each /api/tags and /api/show read; loopback unless OLLAMA_HOST names another host"),
    ("nyx-agent/src/route/local_http.rs", 3, "HttpLocalRuntime: loopback-only chat/completions and the /props window lookup, plus SideRuntime's loopback-only side calls; no egress line (on-device)"),
    ("nyx-agent/src/route/local_metrics.rs", 1, "live metrics: loopback-only /metrics and /slots reads of the loaded llama-server with its bearer token; no egress line (on-device)"),
    ("nyx-agent/src/route/local_triage.rs", 1, "router triage: one capped chat/completions call to the idle on-device llama-server via idle_endpoint (loopback, bearer token); no egress line"),
    ("nyx-agent/src/route/local_sidecar.rs", 1, "Sidecar health_ok: loopback /health with bearer token; no egress line"),
    ("nyx-agent/src/route/local_effort.rs", 1, "fetch_thinking: loopback-only /props with bearer token; no egress line"),
    ("nyx-agent/src/route/local_image.rs", 1, "ask_guard: the picture guard's loopback chat/completions to the llama-server it just started for one picture; no egress line (on-device)"),
    ("nyx-agent/src/route/local_spec.rs", 2, "measure: the speed test's and the refusal check's loopback chat/completions to the sidecar each just started; no egress line"),
    ("nyx-agent/src/route/local_kv.rs", 2, "slot_call and warm_up: loopback /slots save and restore and a one-token warm-up chat/completions to the sidecar that just loaded, with its bearer token; no egress line (on-device)"),
    ("nyx-agent/src/route/local_bench.rs", 1, "measure_first_load_http: loopback-only /v1/chat/completions with offline::check_url before http::agent; no egress line (on-device)"),
    ("nyx-agent/src/route/local_ladder/records.rs", 1, "calibrate: four fixed probes to a loopback-only /v1/chat/completions with offline::check_url and loopback_only_resolve; no egress line (on-device)"),
    ("nyx-agent/src/route/hybrid/summary.rs", 1, "hybrid summary worker: loopback-only chat/completions to the local llama-server; no egress line"),
    ("nyx-agent/src/route/sources.rs", 1, "XaiApiSource::get / XaiProbeTransport::send: guard_egress (no user data) to api.x.ai"),
    ("nyx-agent/src/plugins.rs", 1, "fetch_marketplace: guard_quiet (no user data)"),
    (
        "nyx-core/src/mcp_catalog.rs",
        1,
        "MCP registry refresh: https allowlist + public_only_resolve (official registry, no user data)",
    ),
    ("nyx-agent/src/tools/media.rs", 1, "run_call / poll_video / save_results: guard_quiet"),
    ("nyx-agent/src/memory_embed.rs", 1, "HuggingFace::get: guard_quiet, then public_only on every hop"),
    ("nyx-agent/src/tools/web_fetch.rs", 1, "fetch_markdown: guard_model_text on every hop"),
    ("nyx-agent/src/tools/web_search.rs", 2, "search_brave and saved_server_get (search_searxng's guard_hop first): guard_model_text before each http::agent; DDG/public SearXNG go through PageFetch"),
    ("nyx-hub/src/doctor.rs", 1, "hub_health: guard_quiet (loopback) before its /v1/health read on 127.0.0.1"),
    ("nyx-hub/src/sync_cli.rs", 1, "nyx-hub sync CLI: Offline only skips non-LAN; LAN uses pinned TLS to paired hubs; Cloudflare uses public_only agent + CF Access (E2EE mesh only)"),
    ("nyx-hub/src/node_client.rs", 1, "the `node` companion's link to the app's companion host: host_call runs host_address (a private number address only) before every call, no redirects; it never leaves the LAN, so no egress line"),
    ("nyx-agent/src/mods_net.rs", 1, "ModsNet::once (both shells): guard_model_text when a search carries text, else guard_quiet, to the mod source's own hosts, redirects checked by hand, public IPs only"),
    ("nyx-agent/src/xai_keychain.rs", 1, "Sign in with Grok get_json / post_form (desktop app and grokhub-hub --oauth): guard_quiet (codes and tokens only) before every call; the test override is loopback only"),
    ("nyx-agent/src/chatgpt_plan.rs", 1, "Sign in with ChatGPT: one http::agent; token calls use guard_quiet, plan chats use guard_egress and the OpenAI destination grant"),
    ("nyx-agent/src/channels_net.rs", 7, "messaging channels: TelegramLink's agent (guard_quiet before every getUpdates / getMe, no user data, and sendMessage: no data for the pairing text, chat for an answer; the guard target leaves the token out), DiscordLink's REST agent (guard_quiet before each message send, same classes) and its Gateway socket (guard_quiet before each connect, no user data; only Discord's own hosts are dialed again), SlackLink's Web API agent (guard_quiet before every auth.test / apps.connections.open, no user data, and chat.postMessage, same classes as Telegram; tokens ride in a header) and its Socket Mode socket (guard_quiet on the host alone, without the one-time ticket, and only a slack.com host is dialed), and SignalLink's three agents for the signal-cli daemon (calls, the event stream, and finishLink's wait; guard_quiet before every call, a loopback-only resolver, and only the person's own Note to Self is read or answered)"),
    ("nyx-agent/src/outbound_hooks.rs", 1, "outbound signed lifecycle webhooks: offline::refuse + guard_quiet + public_only before each POST"),
    ("nyx-agent/src/telephony_net.rs", 1, "telephony calls: offline::refuse + guard_quiet (Chat) before http::agent"),
    ("nyx-agent/src/vstack_sync.rs", 1, "runtime upstream vstack skills sync: offline::refuse + github host allowlist + guard_quiet (no user data) on every hop"),
    ("nyx-core/src/home_assistant.rs", 1, "Home Assistant local control: offline::check_url / LAN host check before each http::agent call (Order 973)"),
    ("nyx-core/src/at_context.rs", 1, "@url: fetch_url (expand_at_context on a desktop chat turn): offline::check_url + public_http_url before the GET, then a public_only agent (public_only_resolve on every hop, at most 3 redirects)"),
    ("nyx-core/src/skills_hub.rs", 1, "hub_agent (Skills Hub search, SKILL.md fetch and install GETs): get_text runs ensure_public_https first (offline::refuse, https only, public_http_url), then a public_only agent (public_only_resolve on every hop, at most 2 redirects)"),
    ("nyx-core/src/print3d/gen3d.rs", 1, "local ComfyUI ROCm Gen3D: loopback-only /system_stats, /prompt, /history, /view with offline::check_url and loopback_only_resolve; no egress line (on-device)"),
    ("nyx-core/src/print3d/mesh_worker.rs", 1, "HttpFetch, the pinned mesh worker download: runtime_download_url_ok (offline::refuse, https, GitHub release hosts) then the caller's guard_quiet (no user data) on every hop, public_only, SHA-256 before it is sealed"),
    ("nyx-agent/src/tools/cad.rs", 1, "local VLM CAD 4-view critique: loopback-only chat/completions with offline::check_url and loopback_only_resolve; no egress line (on-device)"),
];

/// The part of a source file that ships: CRLF normalized, `#[cfg(test)] mod …` cut off.
fn production_text(raw: &str) -> String {
    let text = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let next = lines.get(i + 1).map(|l| l.trim_start()).unwrap_or("");
        if line.trim() == "#[cfg(test)]"
            && (next.starts_with("mod ") || next.starts_with("pub(crate) mod "))
        {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(name.as_str(), "tests" | "target" | "fixtures") {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs")
            && !matches!(name.as_str(), "tests.rs" | "egress_coverage.rs")
        {
            out.push(path);
        }
    }
}

/// Builders per file, keyed by the path under `crates_dir` with `/` separators.
pub(crate) fn scan(crates_dir: &Path) -> BTreeMap<String, usize> {
    let mut files = Vec::new();
    rust_files(crates_dir, &mut files);
    let mut found = BTreeMap::new();
    for path in files {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let text = production_text(&raw);
        let n: usize = BUILDERS.iter().map(|b| text.matches(b).count()).sum();
        if n > 0 {
            let rel = path.strip_prefix(crates_dir).unwrap_or(&path);
            let key = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            found.insert(key, n);
        }
    }
    found
}

/// Every file whose builders don't match its [`WRAPPED`] entry (or has none).
pub(crate) fn unwrapped(
    found: &BTreeMap<String, usize>,
    wrapped: &[(&str, usize, &str)],
) -> Vec<String> {
    let mut bad = Vec::new();
    for (path, n) in found {
        match wrapped.iter().find(|(p, _, _)| p == path) {
            None => bad.push(format!(
                "{path}: {n} outbound builder(s) with no EgressGuard entry"
            )),
            Some((_, listed, _)) if listed != n => bad.push(format!(
                "{path}: {n} outbound builder(s), {listed} listed as wrapped"
            )),
            Some(_) => {}
        }
    }
    for (path, _, _) in wrapped {
        if !found.contains_key(*path) {
            bad.push(format!(
                "{path}: listed as wrapped but builds no request (stale entry)"
            ));
        }
    }
    bad
}

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

#[test]
fn every_outbound_builder_in_crates_is_behind_the_egress_guard() {
    let found = scan(&crates_dir());
    assert!(
        found.len() >= WRAPPED.len(),
        "the walk found too little: {found:?}"
    );
    assert_eq!(unwrapped(&found, WRAPPED), Vec::<String>::new());
}

#[test]
fn an_unwrapped_fetch_fails_the_coverage_check() {
    let root = crate::harness::test_dir("egress-coverage");
    let src = root.join("grokhub-demo").join("src");
    fs::create_dir_all(&src).unwrap();
    // CRLF, a test module with a loopback fake, and one real fetch above it.
    let fixture = "pub fn fetch() -> String {\r\n    ureq::get(\"https://example.org/feed\").call().unwrap().into_string().unwrap()\r\n}\r\n\r\n#[cfg(test)]\r\nmod tests {\r\n    fn fake() { let _ = ureq::get(\"http://127.0.0.1:9/\"); }\r\n}\r\n";
    fs::write(src.join("feed.rs"), fixture).unwrap();
    fs::write(
        src.join("tests.rs"),
        "fn t() { let _ = ureq::post(\"http://127.0.0.1:9/\"); }\n",
    )
    .unwrap();
    let found = scan(&root);
    assert_eq!(
        found,
        BTreeMap::from([("grokhub-demo/src/feed.rs".to_string(), 1)])
    );
    assert_eq!(
        unwrapped(&found, &[]),
        vec![
            "grokhub-demo/src/feed.rs: 1 outbound builder(s) with no EgressGuard entry".to_string()
        ]
    );
    let listed = [("grokhub-demo/src/feed.rs", 1, "guarded")];
    assert_eq!(unwrapped(&found, &listed), Vec::<String>::new());
    // A second fetch in a wrapped file fails until it is counted too.
    fs::write(
        src.join("feed.rs"),
        fixture.replace(
            "\r\n}\r\n\r\n#[cfg",
            "\r\n}\r\npub fn more() { let _ = ureq::agent(); }\r\n#[cfg",
        ),
    )
    .unwrap();
    assert_eq!(
        unwrapped(&scan(&root), &listed),
        vec!["grokhub-demo/src/feed.rs: 2 outbound builder(s), 1 listed as wrapped".to_string()]
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_direct_ureq_3_or_reqwest_client_counts_as_a_builder() {
    let root = crate::harness::test_dir("egress-coverage-direct");
    let src = root.join("grokhub-demo").join("src");
    fs::create_dir_all(&src).unwrap();
    let fixture = "use ureq::Agent;\n\
                   pub fn a() { let _ = Agent::new_with_defaults(); }\n\
                   pub fn b() { let _ = ureq::Agent::new_with_config(ureq::config::Config::default()); }\n\
                   pub fn c() { let _ = ureq::config::Config::builder().build().new_agent(); }\n\
                   pub fn d() { let _ = reqwest::blocking::Client::builder(); }\n";
    fs::write(src.join("feed.rs"), fixture).unwrap();
    assert_eq!(
        unwrapped(&scan(&root), &[]),
        vec![
            "grokhub-demo/src/feed.rs: 4 outbound builder(s) with no EgressGuard entry".to_string()
        ]
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn an_agent_from_the_http_facade_counts_as_a_builder() {
    let root = crate::harness::test_dir("egress-coverage-facade");
    let src = root.join("grokhub-demo").join("src");
    fs::create_dir_all(&src).unwrap();
    let fixture = "pub fn a() { let _ = nyx_core::http::agent(Default::default()); }\n";
    fs::write(src.join("feed.rs"), fixture).unwrap();
    assert_eq!(
        unwrapped(&scan(&root), &[]),
        vec![
            "grokhub-demo/src/feed.rs: 1 outbound builder(s) with no EgressGuard entry".to_string()
        ]
    );
    let _ = fs::remove_dir_all(root);
}

/// The model client builds its one POST only in `guarded_post` (which
/// `post_guarded` and the compaction call send) and reads only from
/// `get_guarded` (the Batch API's status and results), each after its endpoint
/// allowlist and the guard. Every xAI URL it names is on
/// [`XAI_MODEL_ENDPOINTS`] (compaction too) or is the Batch API root that
/// `batch_url` checks call by call.
///
/// [`XAI_MODEL_ENDPOINTS`]: crate::harness::XAI_MODEL_ENDPOINTS
#[test]
fn the_xai_client_posts_only_listed_endpoints_behind_the_guard() {
    let raw = fs::read_to_string(crates_dir().join("nyx-agent/src/client.rs")).unwrap();
    let text = production_text(&raw);
    assert_eq!(text.matches(".post(").count(), 1, "one POST site");
    assert_eq!(text.matches(".get(url)").count(), 1, "one GET site");
    let site = |name: &str| {
        text.split(&format!("fn {name}("))
            .nth(1)
            .and_then(|rest| rest.split("\n    fn ").next())
            .unwrap_or_else(|| panic!("{name}"))
            .to_string()
    };
    assert!(
        site("post_guarded").contains("self.guarded_post("),
        "post_guarded sends only what guarded_post built"
    );
    let body = site("guarded_post");
    let allow = body
        .find("XAI_MODEL_ENDPOINTS.contains(")
        .expect("allowlist check");
    let batch = body.find("batch_url(url)").expect("batch check");
    let guard = body.find("guard_egress(").expect("guard");
    let post = body.find(".post(url)").expect("post");
    assert!(allow < guard && batch < guard && guard < post, "{body}");
    let body = site("get_guarded");
    let batch = body.find("batch_url(url)").expect("batch check");
    let guard = body.find("guard_egress(").expect("guard");
    let get = body.find(".get(url)").expect("get");
    assert!(batch < guard && guard < get, "{body}");
    let urls: Vec<&str> = text
        .match_indices("\"https://api.x.ai/")
        .map(|(at, _)| {
            let rest = &text[at + 1..];
            &rest[..rest.find('"').unwrap()]
        })
        .collect();
    assert_eq!(
        urls,
        vec![
            "https://api.x.ai/v1/responses",
            "https://api.x.ai/v1/responses/compact",
            "https://api.x.ai/v1/batches"
        ]
    );
    for url in &urls {
        assert!(
            crate::harness::XAI_MODEL_ENDPOINTS.contains(url) || crate::client::batch_url(url),
            "{url}"
        );
    }
}
