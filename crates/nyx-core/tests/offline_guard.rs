//! Guard for Offline only (LU-13): every place the app can open a network
//! connection is listed here with how it obeys the switch.
//!
//! The scan reads `crates/` and `src-tauri/src` and counts what starts an
//! outbound connection: an HTTP client (`ureq`, `reqwest`), a raw socket, a
//! websocket, or a spawned download / git remote step. A file whose count
//! doesn't match its [`GUARDED`] row fails, so a new exit can't skip the
//! switch. Test modules (`#[cfg(test)] mod … { }` blocks, `tests.rs`,
//! `*_tests.rs`, `tests/`) are skipped: their fake servers are on loopback.
//! Only the test block is skipped, never the rest of the file after it.
//!
//! Hermetic: reads files under the repo root only (CRLF normalized).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// What starts an outbound connection.
const EXITS: &[&str] = &[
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
    // The app's own client (`nyx_core::http`): each agent counts where it's built.
    "http::agent(",
    "reqwest::blocking::Client::builder(",
    "reqwest::Client::builder(",
    "reqwest::blocking::Client::new(",
    "reqwest::Client::new(",
    "reqwest::get(",
    "reqwest::blocking::get(",
    "TcpStream::connect(",
    "TcpStream::connect_timeout(",
    "UdpSocket::bind(",
    "tungstenite::client(",
    "tungstenite::connect(",
    "tungstenite::client_tls_with_config(",
    "Invoke-WebRequest",
    "Command::new(\"curl",
    "Command::new(\"wget",
    "\"clone\"",
    "\"fetch\"",
    "\"pull\"",
    "\"ls-remote\"",
];

/// `(path from the repo root, exits in it, how it obeys Offline only)`.
///
/// "egress guard" means `guard_egress` / `guard_provider` (and the
/// `guard_quiet` and cabin `egress_ok`
/// wrappers): it refuses any host that isn't loopback or the LAN while the
/// switch is on. "loopback" and "LAN" sites stay allowed by design.
const GUARDED: &[(&str, usize, &str)] = &[
    // The HTTP facade: a factory, counted again at every caller listed here.
    ("crates/nyx-core/src/http.rs", 1, "agent factory (LU-12, ureq 3): no guard of its own; each caller below runs its guard first, and public_only dials public_only_resolve (refuses all while on)"),
    // Model providers.
    ("crates/nyx-agent/src/client.rs", 1, "XaiClient::once: egress guard (api.x.ai); a refusal is Protocol, never retried"),
    ("crates/nyx-agent/src/providers/grok_cli_proxy.rs", 1, "GrokCliProxyClient::try_stream: offline::check_url + guard_egress before calling cli-chat-proxy.grok.com"),
    ("crates/nyx-agent/src/ws_mode.rs", 2, "WsPool::turn (TCP connect, then the WebSocket upgrade): XaiClient::over_socket runs the egress guard (api.x.ai) first; a refusal is Protocol, never retried"),
    ("crates/nyx-agent/src/route/providers.rs", 1, "providers you added: guard_provider"),
    // Model registry, probes, connectivity.
    ("crates/nyx-agent/src/route/sources.rs", 1, "model listing: egress guard; token probe: offline::check_url"),
    ("crates/nyx-core/src/connectivity.rs", 1, "default_http_client (facade agent) for the re-probe: run_probe_if_due sends nothing while on; the net log speed test calls offline::refuse first"),
    ("crates/nyx-core/src/net_log.rs", 1, "net log resolver connect probe (shared by the app and the shell): offline::refuse first; its speed test goes through connectivity's facade agent above"),
    // Web tools, Pulse, GitHub, plugins.
    ("crates/nyx-core/src/at_context.rs", 1, "@url: fetch: offline::check_url + public_http_url, then http::agent public_only"),
    ("crates/nyx-core/src/home_assistant.rs", 1, "Home Assistant REST: saved_host dialer (offline::check_host on the configured server; LAN/loopback stay while Offline only is on)"),
    ("crates/nyx-agent/src/tools/web_fetch.rs", 1, "every hop: egress guard + public_only_resolve (refuses all while on)"),
    ("crates/nyx-agent/src/tools/web_search.rs", 2, "Brave: egress guard; a SearXNG server on your network: egress guard + the saved-server resolver (offline::check_host, local addresses only while on); DDG / public SearXNG go through web_fetch"),
    ("crates/nyx-agent/src/tools/media.rs", 1, "Imagine media: egress guard"),
    ("crates/nyx-agent/src/memory_embed.rs", 1, "memory recall's embedding model from Hugging Face (HX-12): offline::refuse, then egress guard + public_only on every hop; a pinned hash check before a file is kept"),
    ("crates/nyx-code/src/link.rs", 1, "clone_remote (git clone of a remote URL when linking a Code project): offline::refuse first, before any folder is made"),
    ("crates/nyx-code/src/ship.rs", 1, "origin_branch (ls-remote of the branch before a confirmed Open PR): offline::refuse first; the transports are pinned by PUSH_PINS"),
    ("src-tauri/src/github.rs", 1, "Connectors GitHub Who am I / List repos: guard_quiet (the token, no chat data) + public_only, no redirects; the test path is loopback only"),
    ("src-tauri/src/github_readiness.rs", 1, "Git readiness Who am I: offline::refuse + guard_quiet (token only) + public_only before http::agent"),
    ("crates/nyx-agent/src/board_github.rs", 1, "project-chat GitHub board watcher: guard_quiet (the saved token, no chat data) + public_only, api.github.com only, no redirects; the test path is loopback only"),
    // Tool-intent word lists include the English token "fetch" (not git fetch).
    ("crates/nyx-agent/src/mcp/mod.rs", 1, "MCP tool intent lexicon: the English word \"fetch\" in a classify list, not a network exit"),
    ("crates/nyx-agent/src/session_tools.rs", 4, "session tool intent lexicon: the English word \"fetch\" in classify lists, not a network exit"),
    ("crates/nyx-agent/src/tools/registry.rs", 1, "tool registry intent lexicon: the English word \"fetch\" in a classify list, not a network exit"),
    ("src-tauri/src/voice.rs", 1, "push-to-talk speech to text: guard_quiet (chat data) before the POST; the test override is plain-http loopback only"),
    ("src-tauri/src/voice_live.rs", 1, "voice mode text to speech: guard_quiet (chat data) before the POST; the test override is plain-http loopback only"),
    ("src-tauri/src/stt_stream.rs", 2, "voice mode speech stream (TCP connect, then the WebSocket upgrade): guard_quiet (chat data) before the socket, and Offline only is checked again before each audio block; the test override is plain-ws loopback only"),
    ("crates/nyx-agent/src/xai_keychain.rs", 1, "Sign in with Grok (desktop app and grokhub-hub --oauth) to xAI's auth host: guard_quiet (codes and tokens only); the test override is loopback only"),
    ("crates/nyx-agent/src/chatgpt_plan.rs", 1, "Sign in with ChatGPT and plan calls to auth.openai.com and api.openai.com: guard_quiet for tokens, guard_egress for chats; plan inference requires the OpenAI destination grant"),
    ("crates/nyx-agent/src/channels_email.rs", 1, "the email channel: one TCP connect for IMAP (993) and SMTP (465), both TLS from the first byte; guard_quiet on imaps:// or smtps:// and the host before each connect, public addresses only, and an answer goes only to an allowed sender"),
    ("crates/nyx-agent/src/channels_net.rs", 8, "messaging channels: Telegram's agent, Discord's REST agent and Slack's Web API agent (guard_quiet before every poll and send; the guard target leaves the token out), the Discord Gateway and Slack Socket Mode sockets (TCP connect, then the TLS WebSocket upgrade; guard_quiet before each connect, only Discord's and Slack's own hosts), and SignalLink's three agents for the signal-cli daemon (guard_quiet before every call; loopback-only resolver, so nothing leaves this computer)"),
    ("crates/nyx-agent/src/outbound_hooks.rs", 1, "outbound signed lifecycle webhooks: offline::refuse + guard_quiet + public_only before each POST"),
    ("crates/nyx-agent/src/telephony_net.rs", 1, "telephony calls: offline::refuse + guard_quiet before http::agent"),
    ("src-tauri/src/pulse_feed.rs", 2, "Pulse feed: guard_quiet + public_only_resolve; LoopbackNet is loopback only"),
    ("src-tauri/src/pulse_models/discovery.rs", 1, "Pulse 3D discovery: offline::enabled, public_http_url, guard_quiet + public_only before official API requests; no redirects"),
    ("src-tauri/src/pulse_weather.rs", 1, "Pulse Weather: guard_quiet + public_only before each Open-Meteo, NWS or geocode GET"),
    ("crates/nyx-agent/src/mods_net.rs", 1, "mod sources (both shells): offline::refuse + guard_quiet on every hop"),
    ("crates/nyx-agent/src/plugins.rs", 3, "marketplace index: egress guard; plugin git clone and pinned-sha fetch: offline::check_url"),
    ("src-tauri/src/pc_files_run.rs", 1, "PC helpers printer alerts: the user's printer only, LAN-only host check before every GET, no redirects (a public host is refused); the net log speed test calls offline::refuse first"),
    ("src-tauri/src/library.rs", 1, "Library store art: guard_quiet + public_only resolve, no redirects; Play only spawns the OS opener for steam://rungameid/<digits>"),
    ("src-tauri/src/games.rs", 3, "GW2, OSRS and Destiny companion refresh: guard_quiet before each GET/POST; Offline only maps to the cabin's game-specific refuse lines"),
    // MCP (HTTP transport + OAuth) and the MCP registry.
    ("crates/nyx-agent/src/mcp/http.rs", 1, "connect / ping / call and OAuth sign-in (mcp/oauth.rs): egress guard; loopback servers still go"),
    ("crates/nyx-core/src/mcp_catalog.rs", 1, "registry refresh: guard_mcp_registry_url refuses while on"),
    ("crates/nyx-core/src/skills_hub.rs", 1, "Skills Hub registry GETs: offline::refuse + public_http_url, then public_only facade agent"),
    // Sign-in, updates, downloads.
    ("src-tauri/src/catalog_refresh.rs", 1, "daily signed model catalog: runtime_download_url_ok + guard_quiet on every hop, public_only"),
    ("src-tauri/src/shell_update.rs", 1, "shell self-update release list: guard_quiet + public_only; the plugin's check and download refuse first (offline::refuse)"),
    ("src-tauri/src/slicer_engines/mod.rs", 1, "slicer engine release list: offline::refuse + api.github.com only + guard_quiet on every hop, public_only; the installs refuse first, Flathub's included"),
    ("src-tauri/src/local_engine.rs", 2, "engine and HF downloads: runtime_download_url_ok, download_engine and model_download::download refuse while on"),
    ("src-tauri/src/model_library.rs", 1, "Local AI Hugging Face GGUF search and file list: offline::refuse first, then public_only, no redirects"),
    ("src-tauri/src/skills.rs", 1, "Store catalog item download: github_download_url_ok + guard_quiet on every hop, public_only, no redirects"),
    ("crates/nyx-agent/src/vstack_sync.rs", 1, "runtime upstream vstack skills sync: offline::refuse + github host allowlist + guard_quiet on every hop, public_only"),
    // On-device model (loopback only).
    ("crates/nyx-agent/src/route/local_http.rs", 3, "llama-server chat, the side model's JSON asks and the /props context-window read, all loopback only"),
    ("crates/nyx-agent/src/route/local.rs", 1, "Ollama context-window probe: guard_quiet (a model name, no user data) before each /api/tags and /api/show read; loopback unless OLLAMA_HOST names another host"),
    ("crates/nyx-agent/src/route/local_sidecar.rs", 1, "llama-server /health on loopback"),
    ("crates/nyx-agent/src/route/local_sidecar_safety.rs", 1, "Managed::slots reads /slots on loopback only: spawn_llama refuses non-loopback hosts and local_pair uses 127.0.0.1; connects and sends the bearer token only after the OS confirms the app's own server listens on the port"),
    ("crates/nyx-agent/src/route/local_metrics.rs", 1, "llama-server /metrics and /slots for the live speed readout: loopback_only_resolve and no redirects, so nothing leaves this computer"),
    ("crates/nyx-agent/src/route/local_triage.rs", 1, "router triage: one capped chat/completions call to the idle on-device llama-server (loopback, bearer token)"),
    ("crates/nyx-agent/src/route/local_kv.rs", 2, "llama-server slot save/restore and a one-token warm-up, on its own loopback sidecar"),
    ("crates/nyx-agent/src/route/local_effort.rs", 1, "llama-server /props on loopback (refuses any other host)"),
    ("crates/nyx-agent/src/route/local_image.rs", 1, "picture guard against its own loopback llama-server"),
    ("crates/nyx-agent/src/route/local_spec.rs", 2, "speed test and refusal check against the loopback sidecar"),
    ("crates/nyx-agent/src/route/local_bench.rs", 1, "first-load speed bench against the loopback llama-server sidecar"),
    ("crates/nyx-agent/src/route/hybrid/summary.rs", 1, "hybrid summary worker: loopback-only chat/completions to the local llama-server"),
    // The app's own desktop, CDP, hub and LAN features.
    ("crates/nyx-hub/src/doctor.rs", 1, "--doctor reads its own hub's /v1/health on 127.0.0.1 only"),
    ("crates/nyx-hub/src/node_client.rs", 1, "`node` companion dials only the app's companion host at a private number address (host_address refuses public ones), so Offline only never blocks it and it never leaves the LAN"),
    ("src-tauri/src/remote.rs", 3, "UDP connect to TEST-NET-1 to read the LAN address (sends nothing), an empty TCP connect to its own web access server to wake its worker pool, and a loopback TCP connect that forwards browser companion requests to the local Companions host"),
    ("src-tauri/src/remote_tls.rs", 1, "Web access TLS front proxies to its own loopback server"),
    ("crates/nyx-hub/src/tls.rs", 1, "nyx-hub TLS front proxies decrypted LAN/Tailscale connections to its own loopback inner server"),
    ("src-tauri/src/hub_join.rs", 1, "Join another computer: pairs with and sends the machine card to a hub on this network or this computer only (number address checked before every call), no redirects"),
    ("crates/nyx-core/src/fleet_lan.rs", 1, "default_route_ip binds an ephemeral UDP socket to read the local interface IP via TEST-NET-1 (sends nothing); mDNS discovery stays on link-local LAN"),
    ("crates/nyx-core/src/print_alerts/vision.rs", 1, "opt-in vision failure guard: loopback-only Obico and vision-model servers, no redirects"),
    ("crates/nyx-core/src/creality/http.rs", 2, "3D printers at an IP on this network only (router::probe's is_lan_ip check runs before every request; camera signaling checks the saved printer's LAN IP and uses a UDP socket only to select the local route), no redirects"),
    ("crates/nyx-core/src/creality/stock.rs", 1, "a 3D printer's WebSocket at an IP on this network only, after the same is_lan_ip check"),
    ("crates/nyx-core/src/blender/bridge.rs", 1, "the Nyx add-on in a Blender the person has open: 127.0.0.1 only, on the port in its session file"),
    ("crates/nyx-core/src/print3d/gen3d.rs", 1, "local ComfyUI ROCm Gen3D: validate_loopback_base_url + offline::check_url + loopback_only_resolve, no redirects (on-device)"),
    ("crates/nyx-core/src/print3d/mesh_worker.rs", 1, "mesh-worker archive download: runtime_download_url_ok + the caller's guard_quiet on every hop, public_only, SHA-256 before seal"),
    ("crates/nyx-agent/src/tools/cad.rs", 1, "local VLM CAD 4-view critique: validate_loopback_vlm_url + offline::check_url + loopback_only_resolve, no redirects (on-device)"),
    ("src-tauri/src/pulse_prints/mod.rs", 1, "Pulse 3D Prints file list and model downloads: refused while offline::enabled, then guard_quiet on every hop, public_only"),
    // Game companions: loopback game clients only (game-data paths are not changed).
    ("crates/nyx-core/src/game_watch_league.rs", 1, "League live client API on 127.0.0.1 (facade agent, loopback-only resolver)"),
    ("crates/nyx-core/src/game_watch_rl.rs", 1, "Rocket League Stats API on 127.0.0.1, read only"),
    ("crates/nyx-core/src/game_watch_gsi.rs", 1, "game state integration listener's self-wake on 127.0.0.1"),
    // Words in lists, not spawns.
    ("crates/nyx-agent/src/perm/risk.rs", 1, "downloader word list for shell risk"),
    ("crates/nyx-agent/src/harness/approval.rs", 1, "asks_for matches words in the user's request (`\"fetch\"` in the Send verb list); opens no connection"),
    ("crates/nyx-agent/src/auto_review/routine_git.rs", 2, "routine git verbs list"),
    ("crates/nyx-agent/src/harness/git_words.rs", 11, "push guard's git verb and transport-option lists"),
    ("crates/nyx-code/src/chat_push.rs", 2, "chat push guard's match on the fetch and pull verbs"),
    ("crates/nyx-code/src/chat_merge.rs", 1, "chat merge guard's list of verbs that merge (merge, pull)"),
    ("crates/nyx-core/src/companion/wardrobe.rs", 1, "tool-title mood word list"),
    ("crates/nyx-agent/src/routine_draft.rs", 1, "saved-step tool label list (web_fetch is \"fetch\")"),
    ("crates/nyx-agent/src/file_checkpoint.rs", 1, "/rewind snapshot's list of git verbs that change the working tree"),
    ("crates/nyx-agent/src/drive.rs", 1, "tool label word list (\"fetch\" for fetch_page)"),
    ("crates/nyx-agent/src/mcp/rpc.rs", 1, "read-only MCP tool verb list (`\"fetch\"` in READ_VERBS)"),
    ("crates/nyx-agent/src/route/intent.rs", 2, "intent keyword word list (`\"fetch\"` and `\"pull\"`)"),
    ("crates/nyx-agent/src/post_check.rs", 1, "unread-card phrase check (`\"pull\"` + `\"request\"`)"),
    ("src-tauri/src/sessions_board.rs", 1, "Sessions board PR link parser: the /pull/ segment of a github.com URL in transcript text"),
];

/// Scanners name every exit pattern themselves.
const SKIP_FILES: &[&str] = &["crates/nyx-agent/src/harness/egress_coverage.rs"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

/// The part of a source file that ships: CRLF normalized, each
/// `#[cfg(test)] mod name { … }` block cut out (the code after it stays).
fn production_text(raw: &str) -> String {
    let text = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        let next = lines.get(i + 1).map(|l| l.trim_start()).unwrap_or("");
        let decl = next
            .trim_start_matches("pub(crate) ")
            .trim_start_matches("pub(super) ")
            .trim_start_matches("pub ");
        let opens_mod = decl.starts_with("mod ") && next.trim_end().ends_with('{');
        if lines[i].trim() == "#[cfg(test)]" && opens_mod {
            let mut depth: i64 = 0;
            i += 1;
            while i < lines.len() {
                depth += lines[i].matches('{').count() as i64;
                depth -= lines[i].matches('}').count() as i64;
                i += 1;
                if depth <= 0 {
                    break;
                }
            }
            continue;
        }
        out.push_str(lines[i]);
        out.push('\n');
        i += 1;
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
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

/// Exits per file under `roots`, keyed by the path from `root` with `/`.
fn scan(root: &Path, roots: &[&str]) -> BTreeMap<String, usize> {
    let mut files = Vec::new();
    for sub in roots {
        rust_files(&root.join(sub), &mut files);
    }
    let mut found = BTreeMap::new();
    for path in files {
        let rel = path.strip_prefix(root).unwrap_or(&path);
        let key = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if SKIP_FILES.contains(&key.as_str()) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let text = production_text(&raw);
        let n: usize = EXITS.iter().map(|p| text.matches(p).count()).sum();
        if n > 0 {
            found.insert(key, n);
        }
    }
    found
}

fn unguarded(found: &BTreeMap<String, usize>, guarded: &[(&str, usize, &str)]) -> Vec<String> {
    let mut bad = Vec::new();
    for (path, n) in found {
        match guarded.iter().find(|(p, _, _)| p == path) {
            None => bad.push(format!(
                "{path}: {n} network exit(s) with no Offline only entry"
            )),
            Some((_, listed, _)) if listed != n => bad.push(format!(
                "{path}: {n} network exit(s), {listed} listed as guarded"
            )),
            Some(_) => {}
        }
    }
    for (path, _, _) in guarded {
        if !found.contains_key(*path) {
            bad.push(format!(
                "{path}: listed but opens no connection (stale entry)"
            ));
        }
    }
    bad
}

#[test]
fn every_network_exit_obeys_offline_only() {
    let found = scan(&repo_root(), &["crates", "src-tauri/src"]);
    assert!(
        found.len() >= GUARDED.len(),
        "the walk found too little: {found:?}"
    );
    assert_eq!(unguarded(&found, GUARDED), Vec::<String>::new());
}

#[test]
fn a_direct_ureq_3_client_counts_as_an_exit() {
    let root = std::env::temp_dir().join(format!("offline-guard-ureq3-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let src = root.join("crates").join("demo").join("src");
    fs::create_dir_all(&src).unwrap();
    let fixture = "use ureq::Agent;\n\
                   pub fn a() { let _ = Agent::new_with_defaults(); }\n\
                   pub fn b() { let _ = ureq::Agent::with_parts(c, k, r); }\n\
                   pub fn c() { let _ = ureq::config::Config::builder().build().new_agent(); }\n\
                   pub fn d() { let _ = ureq::run(req); }\n";
    fs::write(src.join("feed.rs"), fixture).unwrap();
    assert_eq!(
        scan(&root, &["crates"]),
        BTreeMap::from([("crates/demo/src/feed.rs".to_string(), 4)])
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn an_agent_from_the_http_facade_counts_as_an_exit() {
    let root = std::env::temp_dir().join(format!("offline-guard-facade-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let src = root.join("crates").join("demo").join("src");
    fs::create_dir_all(&src).unwrap();
    let fixture = "pub fn a() { let _ = nyx_core::http::agent(Default::default()); }\n\
                   pub fn b() { let _ = crate::http::agent(Default::default()); }\n";
    fs::write(src.join("feed.rs"), fixture).unwrap();
    let found = scan(&root, &["crates"]);
    assert_eq!(
        found,
        BTreeMap::from([("crates/demo/src/feed.rs".to_string(), 2)])
    );
    assert_eq!(
        unguarded(&found, &[]),
        vec!["crates/demo/src/feed.rs: 2 network exit(s) with no Offline only entry".to_string()]
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_new_exit_fails_and_code_after_a_test_module_still_counts() {
    let root = std::env::temp_dir().join(format!("offline-guard-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let src = root.join("crates").join("demo").join("src");
    fs::create_dir_all(&src).unwrap();
    // CRLF, a test module with a loopback fake, and one real exit after it.
    let fixture = "#[cfg(test)]\r\nmod tests {\r\n    fn fake() { let _ = ureq::get(\"http://127.0.0.1:9/\"); }\r\n}\r\n\r\npub fn fetch() {\r\n    let _ = std::net::TcpStream::connect((\"1.1.1.1\", 443));\r\n}\r\n";
    fs::write(src.join("feed.rs"), fixture).unwrap();
    fs::write(
        src.join("feed_tests.rs"),
        "fn t() { let _ = ureq::post(\"http://127.0.0.1:9/\"); }\n",
    )
    .unwrap();
    let found = scan(&root, &["crates"]);
    assert_eq!(
        found,
        BTreeMap::from([("crates/demo/src/feed.rs".to_string(), 1)])
    );
    assert_eq!(
        unguarded(&found, &[]),
        vec!["crates/demo/src/feed.rs: 1 network exit(s) with no Offline only entry".to_string()]
    );
    let listed = [("crates/demo/src/feed.rs", 1, "guarded")];
    assert_eq!(unguarded(&found, &listed), Vec::<String>::new());
    let stale = [("crates/demo/src/gone.rs", 1, "guarded")];
    assert_eq!(
        unguarded(&BTreeMap::new(), &stale),
        vec!["crates/demo/src/gone.rs: listed but opens no connection (stale entry)".to_string()]
    );
    let _ = fs::remove_dir_all(root);
}
