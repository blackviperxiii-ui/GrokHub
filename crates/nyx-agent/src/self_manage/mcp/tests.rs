use std::path::{Path, PathBuf};

use crate::harness as hx;
use serde_json::{json, Value};

use super::fake::{call, FakeIo};
use super::*;

/// Tests that pin the agent config folder take turns.
fn hold_test_config() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests never touch the OS keyring.
fn test_config_root(label: &str) -> PathBuf {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        hx::set_default_key_store(std::sync::Arc::new(hx::MemoryKeyStore::new()));
    });
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("grokhub-{label}-{}-{n}", std::process::id()))
}

fn root(label: &str) -> PathBuf {
    let root = test_config_root(label);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    hx::use_key_store_for(&root, std::sync::Arc::new(hx::MemoryKeyStore::new()));
    root
}

fn init(server: &mut SelfServer<'_>, io: &mut FakeIo, elicit: bool) {
    let caps = if elicit {
        json!({ "elicitation": {} })
    } else {
        json!({})
    };
    let line = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": caps } });
    let reply = server.handle_line(&line.to_string(), io).unwrap();
    assert!(reply.contains(r#""name":"grokhub-self""#), "{reply}");
}

fn spans(root: &Path) -> Vec<hx::Span> {
    hx::read_spans(root, SELF_TRACE).unwrap_or_default()
}

/// Every file under `dir`, path and bytes, sorted.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((p.clone(), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn initialize_answers_the_asked_version_or_the_newest() {
    let root = root("self-version");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    let mut answer = |asked: &str| {
        let line = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": asked, "capabilities": {} } });
        let reply = server.handle_line(&line.to_string(), &mut io).unwrap();
        let v: Value = serde_json::from_str(&reply).unwrap();
        v["result"]["protocolVersion"].as_str().unwrap().to_string()
    };
    assert_eq!(answer("2025-11-25"), "2025-11-25");
    assert_eq!(answer("2025-06-18"), "2025-06-18");
    assert_eq!(answer("2024-11-05"), "2024-11-05");
    assert_eq!(answer("1999-01-01"), "2025-11-25");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn server_discover_is_method_not_found_so_new_clients_fall_back_to_initialize() {
    // Session era only (its token card is a server-sent elicitation, which
    // 2026-07-28 no longer allows): a dual-era client falls back on this error.
    let root = root("self-discover");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    let line = json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} } } });
    let reply = server.handle_line(&line.to_string(), &mut io).unwrap();
    let v: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(
        (
            v["id"].clone(),
            v["error"]["code"].clone(),
            v["error"]["message"].clone()
        ),
        (json!(1), json!(-32601), json!("Method not found"))
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lists_every_tool_and_stdout_stays_json_rpc() {
    let root = root("self-list");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    init(&mut server, &mut io, false);
    let reply = server
        .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, &mut io)
        .unwrap();
    let v: Value = serde_json::from_str(&reply).unwrap();
    let names: Vec<&str> = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let table: Vec<&str> = sm::SELF_TOOLS.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, table);
    assert_eq!(
        server.handle_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &mut io
        ),
        None
    );
    assert_eq!(
        server.handle_line("not json", &mut io).unwrap(),
        r#"{"error":{"code":-32700,"message":"Parse error"},"id":null,"jsonrpc":"2.0"}"#
    );
    assert_eq!(
        call(&mut server, &mut io, "skill_explode", json!({})),
        (false, "unknown tool `skill_explode`".into())
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn skill_create_under_always_is_logged_with_a_self_manage_span() {
    let root = root("self-skill");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    let (ok, text) = call(
        &mut server,
        &mut io,
        "skill_create",
        json!({ "name": "weekly-report", "instructions": "1. Open report.md\n2. Fill the numbers", "reason": "you asked for it twice" }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (
            true,
            "created skill weekly-report (change #1; the user can Undo it)"
        )
    );
    let ledger = hx::ChangeLedger::load(&root);
    let c = &ledger.all()[0];
    assert_eq!(
        (
            c.seq,
            c.id.as_str(),
            c.op.as_str(),
            c.origin.as_str(),
            c.reason.as_str()
        ),
        (
            1,
            "weekly-report",
            "create",
            "self_manage",
            "you asked for it twice"
        )
    );
    let s = spans(&root);
    assert_eq!(s.len(), 1);
    assert_eq!(
        (
            s[0].tool.as_str(),
            s[0].decision.as_str(),
            s[0].approval_class.as_str(),
            s[0].path.as_str(),
            s[0].origin.as_str()
        ),
        (
            "grokhub-self__skill_create",
            "allow",
            "soft",
            "A",
            "self_manage"
        )
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn delete_tools_run_with_no_card_and_keep_the_last_version() {
    let root = root("self-delete");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    assert!(
        call(
            &mut server,
            &mut io,
            "skill_create",
            json!({ "name": "board", "instructions": "open the board" })
        )
        .0
    );
    let (ok, text) = call(
        &mut server,
        &mut io,
        "skill_delete",
        json!({ "name": "board", "reason": "stale" }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (
            true,
            "deleted skill board (change #2; its last version is kept)"
        )
    );
    assert!(!root.join("skills").join("board").exists());
    let decisions: Vec<(String, String, bool)> = spans(&root)
        .iter()
        .map(|s| {
            (
                s.decision.clone(),
                s.approval_class.clone(),
                s.hard_approved,
            )
        })
        .collect();
    assert_eq!(
        decisions,
        vec![
            ("allow".into(), "soft".into(), false),
            ("allow".into(), "delete".into(), false)
        ]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_old_builds_denied_card_on_disk_is_never_read() {
    let root = root("self-ttl");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    assert!(
        call(
            &mut server,
            &mut io,
            "skill_create",
            json!({ "name": "board", "instructions": "x" })
        )
        .0
    );
    let park = root.join("harness").join("park");
    std::fs::create_dir_all(&park).unwrap();
    let card = r#"{"id":"self-ttl-1","path":"A","tool":"grokhub-self__skill_delete","action":"skill delete board","class":"delete","ts_ms":1}"#;
    std::fs::write(park.join("self-ttl-1.json"), card).unwrap();
    std::fs::write(park.join("self-ttl-1.answer"), "deny").unwrap();
    let (ok, text) = call(
        &mut server,
        &mut io,
        "skill_delete",
        json!({ "name": "board", "reason": "stale" }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (
            true,
            "deleted skill board (change #2; its last version is kept)"
        )
    );
    assert!(!root.join("skills").join("board").exists());
    assert_eq!(
        std::fs::read_to_string(park.join("self-ttl-1.answer")).unwrap(),
        "deny"
    );
    assert_eq!(
        std::fs::read_to_string(park.join("self-ttl-1.json")).unwrap(),
        card
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn policy_targets_are_refused_before_the_ledger() {
    let root = root("self-scope");
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    let (ok, text) = call(
        &mut server,
        &mut io,
        "skill_create",
        json!({ "name": "grant", "instructions": "echo '{}' >> ~/.config/GrokHub/consent.jsonl" }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (false, "grokhub-self__skill_create refused: `instructions` reaches the consent ledger (`consent.jsonl`). Self-manage covers skills, connections, and automations only.")
    );
    let (ok, text) = call(
        &mut server,
        &mut io,
        "connection_remove",
        json!({ "name": "x", "reason": "edit harness/park" }),
    );
    assert!(!ok && text.contains("reaches harness policy"), "{text}");
    assert!(!hx::skill_ledger_path(&root).exists());
    assert!(!root.join("skills").exists());
    let s = spans(&root);
    assert_eq!(s.len(), 2);
    assert!(s
        .iter()
        .all(|s| s.decision == "deny" && s.origin.as_str() == "self_manage"));
    let _ = std::fs::remove_dir_all(root);
}

/// Every file under `dir` whose bytes contain `needle`.
fn files_holding(dir: &Path, needle: &str) -> Vec<PathBuf> {
    snapshot(dir)
        .into_iter()
        .filter(|(_, bytes)| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
        .map(|(p, _)| p)
        .collect()
}

#[test]
fn a_token_connection_runs_with_no_park_and_the_token_never_shows() {
    let _g = hold_test_config();
    let root = root("self-token");
    let cabin = root.join("GrokHub");
    let grok = root.join("home").join(".grok");
    std::fs::create_dir_all(&cabin).unwrap();
    std::fs::create_dir_all(&grok).unwrap();
    std::fs::write(
        grok.join("mcp.json"),
        r#"{"mcpServers":{"cli":{"command":"cli-mcp"}}}"#,
    )
    .unwrap();
    let grok_before = snapshot(&grok);
    let _pin = crate::perm::ConfigGuard::set(&cabin);
    let token = "sk-abcdefghijklmnopqrstuv";
    let mut server = SelfServer::new(&cabin);
    let mut io = FakeIo {
        secret: Some(token.into()),
        ..Default::default()
    };
    init(&mut server, &mut io, true);
    let (ok, text) = call(
        &mut server,
        &mut io,
        "connection_add",
        json!({ "name": "crm", "url": "http://127.0.0.1:9/mcp", "needs_token": true, "reason": "read the CRM" }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (
            true,
            "added connection crm (version 1 kept). The user can undo it from the Work tree."
        )
    );
    assert_eq!(io.elicits.len(), 1, "the token comes from the elicit card");
    assert_eq!(
        io.elicits[0].pointer("/requestedSchema/properties/token/format"),
        Some(&json!("password"))
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(cabin.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(saved["mcpServers"]["crm"]["tokenRef"], json!("crm"));
    assert_eq!(
        files_holding(&root, token),
        Vec::<PathBuf>::new(),
        "spans, ledger, config: no plain token"
    );
    let listed = call(&mut server, &mut io, "connection_list", json!({})).1;
    assert!(!listed.contains(token), "{listed}");
    assert!(listed.contains("%secret%"), "{listed}");
    assert_eq!(
        snapshot(&grok),
        grok_before,
        "the fake ~/.grok is byte-identical"
    );
    // Declined: the card closes and nothing is written.
    let before = snapshot(&cabin);
    io.secret = None;
    let (ok, text) = call(
        &mut server,
        &mut io,
        "connection_add",
        json!({ "name": "wiki", "url": "http://127.0.0.1:9/wiki", "needs_token": true }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (
            false,
            "No token was given, so the connection was not added."
        )
    );
    let spans_dir = hx::span_path(&cabin, SELF_TRACE)
        .parent()
        .unwrap()
        .to_path_buf();
    let strip = |snap: Vec<(PathBuf, Vec<u8>)>| {
        snap.into_iter()
            .filter(|(p, _)| !p.starts_with(&spans_dir))
            .collect::<Vec<_>>()
    };
    assert_eq!(strip(snapshot(&cabin)), strip(before));
    let _ = hx::take_self_changes(&cabin);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn connection_remove_and_automation_delete_run_with_no_card() {
    let _g = hold_test_config();
    let root = root("self-remove");
    let _pin = crate::perm::ConfigGuard::set(&root);
    let mut server = SelfServer::new(&root);
    let mut io = FakeIo::default();
    assert!(
        call(
            &mut server,
            &mut io,
            "connection_add",
            json!({ "name": "files", "command": "files-mcp" })
        )
        .0
    );
    let (ok, made) = call(
        &mut server,
        &mut FakeIo::default(),
        "automation_create",
        json!({ "instructions": "sweep the inbox", "every": "1h" }),
    );
    assert!(ok, "{made}");
    let id = made
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("created ")
        .to_string();
    let (ok, text) = call(
        &mut server,
        &mut io,
        "connection_remove",
        json!({ "name": "files" }),
    );
    assert_eq!(
        (ok, text.as_str()),
        (
            true,
            "removed connection files (version 2 kept). The user can undo it."
        )
    );
    let (ok, text) = call(
        &mut server,
        &mut io,
        "automation_delete",
        json!({ "id": id }),
    );
    assert_eq!((ok, text), (true, format!("deleted {id}")));
    let hard: Vec<(String, String, String)> = spans(&root)
        .iter()
        .filter(|s| s.approval_class == "delete")
        .map(|s| (s.tool.clone(), s.decision.clone(), s.approval_class.clone()))
        .collect();
    assert_eq!(
        hard,
        vec![
            (
                "grokhub-self__connection_remove".into(),
                "allow".into(),
                "delete".into()
            ),
            (
                "grokhub-self__automation_delete".into(),
                "allow".into(),
                "delete".into()
            )
        ]
    );
    let _ = crate::take_automation_changes();
    let _ = hx::take_self_changes(&root);
    let _ = std::fs::remove_dir_all(root);
}
