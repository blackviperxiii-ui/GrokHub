//! Read-only connector tools run in every phase; GitHub's MCP takes the
//! token saved under Connectors.

use super::{install_test_listing, invalidate, matching_tool_names, shutdown_all, try_dispatch};
use crate::gate::{decide_with, Decision, Gate, PermMode};
use crate::perm::ConfigGuard;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const CARD: &str = "Test card 0.001";
const FAKE_GH: &str = "ghp_FAKE0000000000000000000000000000";
const READS: [&str; 4] = [
    "notion-search",
    "notion-fetch",
    "notion-get-comments",
    "notion-get-enabled-skills",
];

fn notion_listing() -> Value {
    let mut tools: Vec<Value> = READS
        .iter()
        .map(|name| {
            json!({"name": name, "description": name, "inputSchema": {"type": "object"},
                   "annotations": {"readOnlyHint": true}})
        })
        .collect();
    tools.push(
        json!({"name": "notion-create-pages", "description": "create",
        "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": false}}),
    );
    json!({ "tools": tools })
}

fn gate(mode: PermMode, readonly: bool, attended: bool) -> Gate {
    Gate {
        mode,
        readonly_session: readonly,
        attended,
        desktop: false,
    }
}

fn decide(gate: &Gate, name: &str) -> Decision {
    decide_with(gate, name, "{}", false, None, Path::new("."), None)
}

/// One request's method and `Authorization` value.
type Seen = (String, Option<String>);

/// A loopback MCP server that keeps each request's method and
/// `Authorization` value. With `refuse_bare`, a request without one gets 401.
struct MockMcp {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
}

impl MockMcp {
    fn start(listing: Value, reply: &'static str, refuse_bare: bool) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen2, stop2) = (seen.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((sock, _)) => {
                        let (seen, listing) = (seen2.clone(), listing.clone());
                        std::thread::spawn(move || {
                            Self::serve(sock, &seen, &listing, reply, refuse_bare)
                        });
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
        });
        Self { port, seen, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    fn auth_for(&self, method: &str) -> Vec<Option<String>> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, auth)| auth.clone())
            .collect()
    }

    /// Each different `Authorization` value seen, `None` for a request without one.
    fn auths(&self) -> Vec<Option<String>> {
        let mut all: Vec<_> = self
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, a)| a.clone())
            .collect();
        all.sort();
        all.dedup();
        all
    }

    fn serve(
        mut sock: std::net::TcpStream,
        seen: &Mutex<Vec<Seen>>,
        listing: &Value,
        reply: &str,
        refuse_bare: bool,
    ) {
        use std::io::{BufRead, Read, Write};
        let _ = sock.set_nonblocking(false);
        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(3)));
        let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
        let (mut auth, mut len) = (None, 0usize);
        let mut first = true;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if std::mem::take(&mut first) {
                continue;
            }
            if line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                match name.trim().to_ascii_lowercase().as_str() {
                    "authorization" => auth = Some(value.trim().to_string()),
                    "content-length" => len = value.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        let mut body = vec![0u8; len];
        let _ = reader.read_exact(&mut body);
        let msg: Value = serde_json::from_slice(&body).unwrap_or_default();
        let method = msg["method"].as_str().unwrap_or("").to_string();
        seen.lock().unwrap().push((method.clone(), auth.clone()));
        if refuse_bare && auth.is_none() {
            let _ = sock.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return;
        }
        let result = match method.as_str() {
            "initialize" => json!({"protocolVersion": super::rpc::LATEST, "capabilities": {},
                                   "serverInfo": {"name": "mock", "version": "0"}}),
            "tools/list" => listing.clone(),
            "tools/call" => json!({"content": [{"type": "text", "text": reply}]}),
            _ => json!({}),
        };
        let id = msg.get("id").cloned().unwrap_or_default();
        let (status, out) = if id.is_null() {
            ("202 Accepted", String::new())
        } else {
            (
                "200 OK",
                json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
            )
        };
        let _ = write!(
            sock,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
            out.len()
        );
    }
}

impl Drop for MockMcp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// AC-1: Notion's read tools run in a read-only, Ask, attended session and
/// the search returns the card from the server.
#[test]
fn notion_reads_run_in_a_read_only_phase_and_reach_the_server() {
    let dir = crate::harness::test_dir("mcp-readonly-notion");
    let _guard = ConfigGuard::set(&dir);
    let server = MockMcp::start(notion_listing(), CARD, false);
    let doc = json!({"mcpServers": {"notion": {"url": server.url(), "type": "http"}}});
    std::fs::write(dir.join("mcp.json"), doc.to_string()).unwrap();
    invalidate();
    let planning = gate(PermMode::Ask, true, true);
    for read in READS {
        let name = format!("notion__{read}");
        assert_eq!(decide(&planning, &name), Decision::Run, "{name}");
    }
    let out = try_dispatch(
        "notion__notion-search",
        &json!({"query": "Test card"}),
        &|| false,
    )
    .expect("notion__notion-search dispatches");
    assert!(out.text.contains(CARD), "{}", out.text);
    shutdown_all();
    invalidate();
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC-2: every mode, phase and attendance runs a read; a write in a
/// read-only phase is refused, naming the read-only tools to use instead.
#[test]
fn a_read_runs_and_a_write_is_refused_in_every_mode() {
    let _tools = install_test_listing("notion", &notion_listing());
    for mode in [PermMode::Ask, PermMode::Auto, PermMode::Always] {
        for readonly in [true, false] {
            for attended in [true, false] {
                let g = gate(mode, readonly, attended);
                assert_eq!(decide(&g, "notion__notion-search"), Decision::Run, "{g:?}");
                if readonly {
                    match decide(&g, "notion__notion-create-pages") {
                        Decision::Refuse(why) => assert_eq!(
                            why,
                            "read-only in this phase: `notion__notion-create-pages` is not \
                             available. Use read_file, list_dir, grep, glob, web search or a \
                             read-only connector tool."
                        ),
                        other => panic!("{g:?}: {other:?}"),
                    }
                }
            }
        }
    }
    let both = super::ToolHints {
        read_only: Some(true),
        destructive: Some(true),
        ..super::ToolHints::default()
    };
    assert!(!both.reads_only("box", "peek"));
}

/// AC-3: with no hints, the tool's own name decides.
#[test]
fn without_hints_the_name_decides() {
    let none = super::ToolHints::default();
    assert!(none.reads_only("notion", "notion-get-enabled-skills"));
    assert!(!none.reads_only("notion", "notion-update-page"));
    assert!(none.reads_only("github", "get_me"));
    assert!(!none.reads_only("github", "delete_file"));
}

/// AC-4: `use_tool` aimed at a read runs, and the intent list offers only
/// reads in a read-only phase.
#[test]
fn use_tool_runs_a_read_and_the_intent_list_holds_only_reads() {
    let _tools = install_test_listing("notion", &notion_listing());
    let planning = gate(PermMode::Ask, true, true);
    let args = json!({"name": "notion__notion-search", "arguments": {}}).to_string();
    assert_eq!(
        decide_with(
            &planning,
            "use_tool",
            &args,
            false,
            None,
            Path::new("."),
            None
        ),
        Decision::Run
    );
    let mut reads = matching_tool_names("notion", true);
    reads.sort();
    let mut want: Vec<String> = READS.iter().map(|r| format!("notion__{r}")).collect();
    want.sort();
    assert_eq!(reads, want);
}

/// AC-5: the prompt text this change adds never tells the model to ask for
/// another mode.
#[test]
fn no_added_text_asks_to_switch() {
    let added = [
        crate::gate::readonly_refusal("notion__notion-create-pages"),
        crate::lead::LEAD_NEXT.to_string(),
        include_str!("../prompt_template.md").to_string(),
    ];
    for text in added {
        assert!(!text.to_ascii_lowercase().contains("switch"), "{text}");
    }
}

fn github_def(url: &str, token_ref: Option<&str>) -> super::config::ServerDef {
    super::config::ServerDef {
        transport: super::config::TransportDef::Http {
            url: url.into(),
            sse: false,
        },
        enabled: true,
        startup_timeout: std::time::Duration::from_secs(5),
        tool_timeout: std::time::Duration::from_secs(5),
        headers: Default::default(),
        token_ref: token_ref.map(str::to_string),
        token_env: None,
        disabled_tools: Default::default(),
        include_tools: None,
    }
}

/// AC-6: GitHub's MCP sends the Connectors token when its entry has none,
/// keeps the entry's own token first, and without either says where to
/// save one, never echoing a token.
#[test]
fn github_mcp_uses_the_connectors_token() {
    use crate::route::providers::{set_named_key, use_vault_for, MemoryVault, NamedKey};
    const SEALED: &str = "sk-abcdefghijklmnopqrstuv";
    let listing = json!({"tools": [{"name": "get_me", "inputSchema": {"type": "object"}}]});

    // No token anywhere: no header, and the error names where to save one.
    let dir = crate::harness::test_dir("mcp-github-none");
    let _guard = ConfigGuard::set(&dir);
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    let bare = MockMcp::start(listing.clone(), "", true);
    let err = super::open_http(
        "github",
        &github_def(&bare.url(), None),
        &bare.url(),
        false,
        &bare.url(),
    )
    .err()
    .expect("401 without a token");
    assert_eq!(err, super::GITHUB_NEEDS_TOKEN);
    assert_eq!(bare.auths(), vec![None]);

    // Connectors token only.
    set_named_key(&dir, NamedKey::GithubToken, FAKE_GH).unwrap();
    let saved = MockMcp::start(listing.clone(), "", true);
    let opened = super::open_http(
        "github",
        &github_def(&saved.url(), None),
        &saved.url(),
        false,
        &saved.url(),
    );
    let (_conn, tools) = opened.expect("opens with the Connectors token");
    assert_eq!(tools.len(), 1);
    let bearer = Some(format!("Bearer {FAKE_GH}"));
    assert_eq!(saved.auth_for("initialize"), vec![bearer.clone()]);
    assert_eq!(saved.auth_for("tools/list"), vec![bearer.clone()]);
    assert_eq!(saved.auths(), vec![bearer]);

    // The entry's own sealed token wins over the Connectors one.
    crate::harness::seal_connection_token(&dir, "github", SEALED).unwrap();
    let both = MockMcp::start(listing, "", true);
    let opened = super::open_http(
        "github",
        &github_def(&both.url(), Some("github")),
        &both.url(),
        false,
        &both.url(),
    );
    assert!(opened.is_ok());
    assert_eq!(both.auths(), vec![Some(format!("Bearer {SEALED}"))]);

    // Another server's URL never gets the Connectors token.
    let other = MockMcp::start(json!({"tools": []}), "", true);
    let err = super::open_http(
        "box",
        &github_def(&other.url(), None),
        &other.url(),
        false,
        "https://api.githubcopilot.com/mcp/",
    )
    .err()
    .expect("401 without a token");
    assert!(!err.contains("GitHub"), "{err}");
    assert!(!err.contains(FAKE_GH) && !format!("{err:?}").contains(FAKE_GH));
    assert_eq!(other.auths(), vec![None]);
    let _ = std::fs::remove_dir_all(&dir);
}
