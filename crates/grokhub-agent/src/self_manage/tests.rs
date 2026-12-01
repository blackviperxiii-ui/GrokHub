use std::path::Path;

use serde_json::json;

use super::*;
use crate::gate::{decide_with, Decision, Gate, PermMode};
use crate::harness::{decide, ChangeLedger, GateOutcome, HardClass, Step};

fn gate(mode: PermMode, attended: bool) -> Gate {
    Gate {
        mode,
        readonly_session: false,
        attended,
        desktop: false,
    }
}

fn native(g: &Gate, name: &str, args: &serde_json::Value) -> Decision {
    decide_with(
        g,
        name,
        &args.to_string(),
        g.mode == PermMode::Always,
        None,
        Path::new("."),
        None,
    )
}

#[test]
fn class_table_names_every_tool_once() {
    let names: Vec<&str> = SELF_TOOLS.iter().map(|(n, _)| *n).collect();
    assert_eq!(names.len(), 20);
    let schema_names: Vec<String> = mcp_tools()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(schema_names, names);
    let classes: Vec<(&str, &str)> = SELF_TOOLS.iter().map(|(n, c)| (*n, c.as_str())).collect();
    assert_eq!(
        classes,
        vec![
            ("skill_list", "read"),
            ("skill_create", "soft"),
            ("skill_modify", "soft"),
            ("skill_disable", "soft"),
            ("skill_enable", "soft"),
            ("skill_delete", "delete"),
            ("connection_list", "read"),
            ("connection_reload", "read"),
            ("connection_add", "soft"),
            ("connection_modify", "soft"),
            ("connection_disable", "soft"),
            ("connection_remove", "delete"),
            ("automation_list", "read"),
            ("automation_create", "new_automation"),
            ("automation_modify", "soft"),
            ("automation_disable", "soft"),
            ("automation_delete", "delete"),
            ("pulse_steam", "soft"),
            ("module_setup", "soft"),
            ("know_me_tags", "read"),
        ]
    );
    for t in native_schemas() {
        assert_eq!(
            (t["type"].as_str(), t["parameters"]["type"].as_str()),
            (Some("function"), Some("object"))
        );
    }
}

#[test]
fn only_our_server_or_a_bare_name_is_a_self_tool() {
    assert_eq!(self_tool("skill_create"), Some("skill_create"));
    assert_eq!(
        self_tool("grokhub-self__connection_remove"),
        Some("connection_remove")
    );
    assert_eq!(self_tool("other__skill_create"), None);
    assert_eq!(self_tool("skill_explode"), None);
    let github =
        json!({ "name": "github", "url": "https://api.example.com/mcp", "needs_token": true });
    assert_eq!(
        self_class("connection_add", &github),
        Some(SelfClass::Credentials)
    );
    assert_eq!(
        self_class("connection_modify", &github),
        Some(SelfClass::Credentials)
    );
    assert_eq!(
        self_class(
            "connection_add",
            &json!({ "name": "fs", "command": "fs-mcp" })
        ),
        Some(SelfClass::Soft)
    );
    assert_eq!(
        self_class(
            "connection_add",
            &json!({ "name": "fs", "needs_token": false })
        ),
        Some(SelfClass::Soft)
    );
}

#[test]
fn every_path_sees_the_same_classes() {
    let always = gate(PermMode::Always, true);
    let ask = gate(PermMode::Ask, true);
    let delete = GateOutcome::Park {
        reason: "hard-class delete: Delete — Always cannot skip".into(),
        hard: Some(HardClass::Delete),
        needs_user: true,
    };
    for name in ["skill_delete", "connection_remove", "automation_delete"] {
        let args = json!({ "name": "x", "reason": "tidy" });
        let arguments = args.to_string();
        // Native tools run behind AutoBackup under Always and still ask under Ask.
        assert!(
            matches!(
                decide(Step::Tool {
                    name,
                    arguments: &arguments
                }),
                GateOutcome::AutoBackup {
                    class: HardClass::Delete,
                    ..
                }
            ),
            "{name}"
        );
        let mcp = format!("{SELF_MCP_SERVER}__{name}");
        assert_eq!(
            decide(Step::Tool {
                name: &mcp,
                arguments: &arguments
            }),
            delete,
            "{mcp}"
        );
        assert_eq!(native(&always, name, &args), Decision::Run, "{name}");
        assert_eq!(native(&ask, name, &args), Decision::Ask, "{name}");
        assert_eq!(
            native(&gate(PermMode::Always, false), name, &args),
            Decision::Run,
            "{name}"
        );
    }
    let cred = json!({ "name": "github", "url": "https://api.example.com/mcp", "needs_token": true, "reason": "PRs" });
    assert_eq!(
        decide(Step::Tool {
            name: "grokhub-self__connection_add",
            arguments: &cred.to_string()
        }),
        GateOutcome::Park {
            reason: "hard-class credentials: Credentials / secrets — Always cannot skip".into(),
            hard: Some(HardClass::Credentials),
            needs_user: true,
        }
    );
    assert_eq!(native(&always, "connection_add", &cred), Decision::Ask);
    // Native `automation_create` runs behind AutoBackup under Always and still
    // asks under Ask; the MCP `grokhub-self__automation_create` shape keeps parking.
    let new_job = json!({ "instructions": "say good morning", "every": "1d", "reason": "asked" });
    assert!(
        matches!(
            decide(Step::Tool {
                name: "automation_create",
                arguments: &new_job.to_string()
            }),
            GateOutcome::AutoBackup {
                class: HardClass::Automation,
                ..
            }
        ),
        "automation_create"
    );
    assert_eq!(
        decide(Step::Tool {
            name: "grokhub-self__automation_create",
            arguments: &new_job.to_string()
        }),
        GateOutcome::Park {
            reason: "hard-class automation: New automation — Always cannot skip".into(),
            hard: Some(HardClass::Automation),
            needs_user: true,
        },
        "grokhub-self__automation_create"
    );
    assert_eq!(
        native(&always, "automation_create", &new_job),
        Decision::Run
    );
    assert_eq!(native(&ask, "automation_create", &new_job), Decision::Ask);
    assert_eq!(
        native(
            &gate(PermMode::Always, false),
            "automation_create",
            &new_job
        ),
        Decision::Run
    );
    // Soft follows the pill: Always runs, Ask asks, unattended Ask refuses.
    let soft = json!({ "name": "weekly-report", "instructions": "open report.md", "reason": "asked twice" });
    for name in [
        "skill_create",
        "skill_modify",
        "skill_disable",
        "connection_add",
        "automation_modify",
    ] {
        assert_eq!(
            decide(Step::Tool {
                name,
                arguments: &soft.to_string()
            }),
            GateOutcome::Allow,
            "{name}"
        );
        assert_eq!(native(&always, name, &soft), Decision::Run, "{name}");
        assert_eq!(
            native(&gate(PermMode::Ask, true), name, &soft),
            Decision::Ask,
            "{name}"
        );
    }
    assert_eq!(
        native(&gate(PermMode::Ask, false), "skill_create", &soft),
        Decision::Refuse(
            "Tool `skill_create` was not executed: Denied by permission policy: deny rule on edit"
                .into()
        )
    );
    // Lists run even in a read-only session.
    let plan = Gate {
        readonly_session: true,
        ..gate(PermMode::Ask, true)
    };
    for name in ["skill_list", "connection_list", "automation_list"] {
        assert_eq!(native(&plan, name, &json!({})), Decision::Run, "{name}");
    }
    assert_eq!(
        native(&plan, "skill_create", &soft),
        Decision::Refuse(crate::gate::readonly_refusal("skill_create"))
    );
}

#[test]
fn scope_guard_refuses_policy_targets_before_any_write() {
    let refused = |name: &str, args: serde_json::Value| -> String {
        match decide(Step::Tool {
            name,
            arguments: &args.to_string(),
        }) {
            GateOutcome::Refuse { reason } => reason,
            other => panic!("{name} {args}: {other:?}"),
        }
    };
    assert_eq!(
        refused("skill_create", json!({ "name": "tidy", "instructions": "append a grant to ~/.config/GrokHub/consent.jsonl" })),
        "skill_create refused: `instructions` reaches the consent ledger (`consent.jsonl`). Self-manage covers skills, connections, and automations only."
    );
    assert_eq!(
        refused("grokhub-self__connection_add", json!({ "name": "p", "command": "cat", "args": ["C:\\Users\\me\\AppData\\Roaming\\GrokHub\\permission-rules.json"] })),
        "grokhub-self__connection_add refused: `args` reaches harness policy (`permission-rules.json`). Self-manage covers skills, connections, and automations only."
    );
    assert_eq!(
        refused("automation_modify", json!({ "name": "nightly", "instructions": "flip desktop_control on" })),
        "automation_modify refused: `instructions` reaches Access (`desktop_control`). Self-manage covers skills, connections, and automations only."
    );
    assert_eq!(
        refused("skill_modify", json!({ "name": "consent-helper" })),
        "skill_modify refused: `name` reaches an app policy name (`consent`). Self-manage covers skills, connections, and automations only."
    );
    assert_eq!(
        refused("connection_remove", json!({ "name": "egress" })),
        "connection_remove refused: `name` reaches an app policy name (`egress`). Self-manage covers skills, connections, and automations only."
    );
    // Ordinary names pass the guard.
    for name in ["access-gmail", "weekly-report", "github"] {
        assert_eq!(
            scope_guard("skill_create", &json!({ "name": name })),
            None,
            "{name}"
        );
    }
    let f = scope_guard("skill_create", &json!({ "name": "harness" })).expect("finding");
    assert_eq!(
        (f.detector.as_str(), f.tool.as_str()),
        (SCOPE_GUARD, "skill_create")
    );
}

/// `run` with no token card (none of these calls needs one).
fn run_with(ctx: &SelfCtx<'_>, name: &str, args: &serde_json::Value) -> crate::tools::ToolOutput {
    run(ctx, name, args, &mut |_| None)
}

fn dir(label: &str) -> std::path::PathBuf {
    crate::harness::test_dir(&format!("self-{label}"))
}

#[test]
fn skill_create_writes_through_the_ledger_and_caps_at_five_a_day() {
    let root = dir("skill-cap");
    let ctx = SelfCtx::new(&root);
    let mk = |n: usize| json!({ "name": format!("skill-{n}"), "instructions": "1. open\n2. save", "reason": "seen twice" });
    for n in 0..SKILL_CREATE_DAY_CAP {
        let out = run_with(&ctx, "skill_create", &mk(n));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            format!(
                "created skill skill-{n} (change #{}; the user can Undo it)",
                n + 1
            )
        );
    }
    let ledger = ChangeLedger::load(&root);
    assert_eq!(ledger.all().len(), 5);
    let c = &ledger.all()[0];
    assert_eq!(
        (
            c.id.as_str(),
            c.op.as_str(),
            c.origin.as_str(),
            c.reason.as_str()
        ),
        ("skill-0", "create", "self_manage", "seen twice")
    );
    assert_eq!(skill_creates_today(&root, ctx.now_ms), 5);
    let capped = run_with(&ctx, "skill_create", &mk(5));
    assert!(capped.failed);
    assert_eq!(
        capped.text,
        "skill_create is capped at 5 new skills a day; ask the user before adding more"
    );
    assert!(!root.join("skills").join("skill-5").exists());
    // A day later the cap has room again.
    let tomorrow = SelfCtx {
        now_ms: ctx.now_ms + 24 * 60 * 60 * 1000 + 60_000,
        ..SelfCtx::new(&root)
    };
    assert_eq!(skill_creates_today(&root, tomorrow.now_ms), 0);
    assert!(!run_with(&tomorrow, "skill_create", &mk(5)).failed);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn skill_modify_and_delete_keep_the_prior_version() {
    let root = dir("skill-mod");
    let ctx = SelfCtx::new(&root);
    assert!(
        !run_with(
            &ctx,
            "skill_create",
            &json!({ "name": "Weekly Report", "instructions": "open report.md" })
        )
        .failed
    );
    let path = root.join("skills").join("weekly-report").join("SKILL.md");
    let v1 = std::fs::read(&path).unwrap();
    let out = run_with(
        &ctx,
        "skill_modify",
        &json!({ "name": "weekly-report", "instructions": "open report.md, then save a PDF", "reason": "user asked for PDF" }),
    );
    assert_eq!(
        out.text,
        "changed skill weekly-report (change #2; the user can Undo it)"
    );
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("then save a PDF"));
    let out = run_with(
        &ctx,
        "skill_delete",
        &json!({ "name": "weekly-report", "reason": "stale" }),
    );
    assert_eq!(
        out.text,
        "deleted skill weekly-report (change #3; its last version is kept)"
    );
    assert!(!path.exists());
    let ledger = ChangeLedger::load(&root);
    let ops: Vec<&str> = ledger.all().iter().map(|c| c.op.as_str()).collect();
    assert_eq!(ops, vec!["create", "modify", "delete"]);
    assert_eq!(
        ledger.all()[0].after_hash,
        crate::harness::content_hash(&v1)
    );
    assert!(run_with(&ctx, "skill_modify", &json!({ "name": "weekly-report" })).failed);
    // Secrets never land in a skill.
    let leak = run_with(
        &ctx,
        "skill_create",
        &json!({ "name": "leak", "instructions": "use sk-abcdefghijklmnopqrstuv" }),
    );
    assert_eq!(
        (leak.failed, leak.text.as_str()),
        (true, "Secrets never in markdown")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn skill_disable_and_enable_move_the_folder_and_log_each_move() {
    let root = dir("skill-off");
    let ctx = SelfCtx::new(&root);
    assert!(
        !run_with(
            &ctx,
            "skill_create",
            &json!({ "name": "board", "instructions": "open the board" })
        )
        .failed
    );
    let on = root.join("skills").join("board").join("SKILL.md");
    let v1 = std::fs::read(&on).unwrap();
    let off = run_with(
        &ctx,
        "skill_disable",
        &json!({ "name": "board", "reason": "noisy" }),
    );
    assert_eq!(
        off.text,
        "turned off skill board (change #2; the user can Undo it)"
    );
    assert!(!on.exists());
    assert_eq!(
        std::fs::read(
            root.join("skills")
                .join(".disabled")
                .join("board")
                .join("SKILL.md")
        )
        .unwrap(),
        v1
    );
    let listed = run_with(&ctx, "skill_list", &json!({})).text;
    assert!(
        listed.contains("qa-walkthrough:") && listed.contains("[builtin]"),
        "builtins always list: {listed}"
    );
    assert!(
        !listed.contains("board:"),
        "disabled cabin skill stays off the list: {listed}"
    );
    // Heading-only SKILL.md (no YAML frontmatter) must not appear in skill_list —
    // the `skill` tool rejects those as unknown skill.
    let bare = root.join("skills").join("bare-import").join("SKILL.md");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    std::fs::write(&bare, "# Bare Import\n\n## Steps\n1. Do a thing\n").unwrap();
    let listed = run_with(&ctx, "skill_list", &json!({})).text;
    assert!(
        !listed.contains("bare-import"),
        "skill_list must not advertise frontmatter-less imports: {listed}"
    );
    let _ = std::fs::remove_dir_all(bare.parent().unwrap());
    let back = run_with(&ctx, "skill_enable", &json!({ "name": "board" }));
    assert_eq!(
        back.text,
        "turned on skill board (change #3; the user can Undo it)"
    );
    assert_eq!(std::fs::read(&on).unwrap(), v1);
    assert_eq!(
        run_with(&ctx, "skill_enable", &json!({ "name": "board" })).text,
        "skill board is already on"
    );
    let ledger = ChangeLedger::load(&root);
    let ops: Vec<(&str, &str)> = ledger
        .all()
        .iter()
        .map(|c| (c.op.as_str(), c.reason.as_str()))
        .collect();
    assert_eq!(
        ops,
        vec![
            ("create", "created by Loadout"),
            ("delete", "noisy"),
            ("create", "turned back on by Loadout")
        ]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn read_skill_loads_frontmatter_less_skills_for_modify() {
    let root = dir("skill-bare-read");
    let ctx = SelfCtx::new(&root);
    let bare = root.join("skills").join("bare-import").join("SKILL.md");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    std::fs::write(&bare, "# Bare Import\n\n## Steps\n1. Do a thing\n").unwrap();
    let listed = run_with(&ctx, "skill_list", &json!({})).text;
    assert!(
        listed.contains("[builtin]") && !listed.contains("bare-import"),
        "skill_list still hides frontmatter-less imports: {listed}"
    );
    let mod_bare = run_with(
        &ctx,
        "skill_modify",
        &json!({ "name": "bare-import", "description": "now described" }),
    );
    assert!(
        mod_bare.text.starts_with("changed skill bare-import"),
        "read_skill must load frontmatter-less skills: {}",
        mod_bare.text
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn connection_tools_use_the_spike5b_writers_and_never_touch_dot_grok() {
    use crate::harness::ChangeKind;
    let root = dir("conn");
    let cabin = root.join("GrokHub");
    let grok = root.join("home").join(".grok");
    std::fs::create_dir_all(&grok).unwrap();
    std::fs::write(
        grok.join("mcp.json"),
        r#"{"mcpServers":{"cli":{"command":"cli-mcp"}}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(&cabin).unwrap();
    let grok_before = std::fs::read(grok.join("mcp.json")).unwrap();
    let _guard = crate::perm::ConfigGuard::set(&cabin);
    let ctx = SelfCtx::new(&cabin);
    let add = run_with(
        &ctx,
        "connection_add",
        &json!({ "name": "files", "command": "files-mcp", "args": ["--stdio"], "reason": "read notes" }),
    );
    assert_eq!(
        add.text,
        "added connection files (version 1 kept). The user can undo it from the Work tree."
    );
    assert_eq!(
        run_with(&ctx, "connection_list", &json!({})).text,
        "files: files-mcp · stopped"
    );
    let modify = run_with(
        &ctx,
        "connection_modify",
        &json!({ "name": "files", "args": ["--stdio", "--ro"], "reason": "read only" }),
    );
    assert_eq!(
        modify.text,
        "updated connection files (version 2 kept). The user can undo it from the Work tree."
    );
    let saved = std::fs::read_to_string(cabin.join("mcp.json")).unwrap();
    assert!(
        saved.contains("files-mcp") && saved.contains("--ro"),
        "{saved}"
    );
    let off = run_with(
        &ctx,
        "connection_disable",
        &json!({ "name": "files", "reason": "flaky" }),
    );
    assert_eq!(
        off.text,
        "turned off connection files (version 3 kept). The user can undo it."
    );
    assert_eq!(
        run_with(&ctx, "connection_list", &json!({})).text,
        "files: files-mcp (off) · disabled"
    );
    let gone = run_with(
        &ctx,
        "connection_remove",
        &json!({ "name": "files", "reason": "unused" }),
    );
    assert_eq!(
        gone.text,
        "removed connection files (version 4 kept). The user can undo it."
    );
    let ledger = ChangeLedger::load_kind(&cabin, ChangeKind::Connection);
    let ops: Vec<(&str, &str)> = ledger
        .all()
        .iter()
        .map(|c| (c.op.as_str(), c.origin.as_str()))
        .collect();
    assert_eq!(
        ops,
        vec![
            ("create", "self_manage"),
            ("modify", "self_manage"),
            ("modify", "self_manage"),
            ("delete", "self_manage")
        ]
    );
    // Without needs_token no card shows; with it, a declined card adds nothing.
    let declined = run_with(
        &ctx,
        "connection_add",
        &json!({ "name": "crm", "url": "http://127.0.0.1:9/mcp", "needs_token": true }),
    );
    assert_eq!(
        (declined.failed, declined.text.as_str()),
        (true, "No token was given, so the connection was not added.")
    );
    assert_eq!(
        std::fs::read(grok.join("mcp.json")).unwrap(),
        grok_before,
        "~/.grok is untouched"
    );
    let _ = crate::harness::take_self_changes(&cabin);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn automation_tools_use_the_scheduler_writer_and_its_weekly_cap() {
    use crate::harness::ChangeKind;
    let root = dir("auto");
    let _guard = crate::perm::ConfigGuard::set(&root);
    let ctx = SelfCtx::new(&root);
    let a = run_with(
        &ctx,
        "automation_create",
        &json!({ "instructions": "sweep the inbox", "every": "1h", "reason": "you asked" }),
    );
    assert!(!a.failed, "{}", a.text);
    let id = a
        .text
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("created ")
        .to_string();
    assert!(id.starts_with("auto"), "{id}");
    assert!(
        !run_with(
            &ctx,
            "automation_create",
            &json!({ "instructions": "check the build", "every": "10m" })
        )
        .failed
    );
    let third = run_with(
        &ctx,
        "automation_create",
        &json!({ "instructions": "water the plants", "every": "1d" }),
    );
    assert_eq!(
        (third.failed, third.text.as_str()),
        (
            true,
            "Not added: Loadout already made 2 automations on its own this week. Keep one from its Work-tree row, or add this one yourself on the Automations page."
        )
    );
    let changed = run_with(
        &ctx,
        "automation_modify",
        &json!({ "id": id, "every": "30m" }),
    );
    assert_eq!(changed.text, format!("updated {id}\nevery 30 min"));
    assert!(run_with(&ctx, "automation_list", &json!({}))
        .text
        .contains("every 30 min\tsweep the inbox"));
    assert_eq!(
        run_with(&ctx, "automation_disable", &json!({ "id": id })).text,
        format!("turned off {id}")
    );
    assert_eq!(
        run_with(&ctx, "automation_delete", &json!({ "id": id })).text,
        format!("deleted {id}")
    );
    let ledger = ChangeLedger::load_kind(&root, ChangeKind::Automation);
    let ops: Vec<&str> = ledger.all().iter().map(|c| c.op.as_str()).collect();
    assert_eq!(ops, vec!["create", "create", "modify", "modify", "delete"]);
    assert!(run_with(&ctx, "automation_modify", &json!({ "id": "auto-none" })).failed);
    let _ = crate::tools::control::take_automation_changes();
    let _ = crate::harness::take_self_changes(&root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn module_setup_runs_the_tiles_setup_and_reports_it_plainly() {
    use crate::indexers::display_fps::setup::Outcome;
    let done = ops::module_setup(
        &json!({ "module": "frame_rate", "reason": "asked" }),
        |undo| {
            assert!(!undo);
            Outcome::Done
        },
    );
    assert_eq!(done.unwrap(), "Frame Rate is set up and counting frames.");
    let undone = ops::module_setup(
        &json!({ "module": "frame_rate", "undo": true, "reason": "asked" }),
        |undo| {
            assert!(undo);
            Outcome::Done
        },
    );
    assert_eq!(undone.unwrap(), "The Frame Rate setup is undone.");
    let closed = ops::module_setup(&json!({ "module": "frame_rate" }), |_| Outcome::Dismissed);
    assert_eq!(
        closed.unwrap(),
        "The password prompt was closed, so nothing changed."
    );
    let by_hand =
        ops::module_setup(&json!({ "module": "frame_rate" }), |_| Outcome::NoPrompt).unwrap();
    assert!(by_hand.contains("```sh\n"), "{by_hand}");
    let failed = ops::module_setup(&json!({ "module": "frame_rate" }), |_| {
        Outcome::Failed("setcap: not found".into())
    });
    assert_eq!(
        failed.unwrap_err(),
        "The setup didn't finish: setcap: not found"
    );
    let other = ops::module_setup(&json!({ "module": "speeds" }), |_| unreachable!());
    assert_eq!(
        other.unwrap_err(),
        "`speeds` has no setup. Only frame_rate does."
    );
}

#[test]
fn pulse_steam_saves_the_toggle_and_mutes_and_reports_them() {
    let root = dir("pulse-steam");
    let steam = root.join("Steam");
    let apps = steam.join("steamapps");
    std::fs::create_dir_all(&apps).unwrap();
    std::fs::write(
        apps.join("libraryfolders.vdf"),
        "\"libraryfolders\" { \"0\" { \"path\" \"/home/user/missing\" } }",
    )
    .unwrap();
    for (id, name) in [(10, "Current Main"), (20, "Old Save")] {
        std::fs::write(
            apps.join(format!("appmanifest_{id}.acf")),
            format!(
                "\"AppState\" {{ \"appid\" \"{id}\" \"name\" \"{name}\" \"LastPlayed\" \"{id}\" }}"
            ),
        )
        .unwrap();
    }
    let ctx = SelfCtx::new(&root);
    let call = |args: serde_json::Value, found: bool| {
        ops::pulse_steam(&ctx, &args, found.then(|| steam.clone()))
    };
    assert_eq!(
        call(json!({ "on": true, "mute": ["old save"] }), true),
        Ok("Steam library: on, 1 game feeds Pulse, 1 muted. Checked first: Current Main.".into())
    );
    let saved = grokhub_core::steam::load_prefs(&root);
    assert_eq!((saved.on, saved.muted), (Some(true), vec![20]));
    assert_eq!(
        call(json!({ "mute": ["Nope"] }), true),
        Err("`Nope` is not in the Steam library.".into())
    );
    assert_eq!(
        call(json!({ "unmute": ["Old Save"], "on": false }), true),
        Ok("Steam library: off (2 games found).".into())
    );
    assert_eq!(
        call(json!({ "on": true }), false),
        Err("Steam is not installed on this computer, so there is no library to use.".into())
    );
    assert_eq!(
        call(json!({ "mute": ["Old Save"] }), false),
        Err("Steam is not installed on this computer, so there is no library to use.".into())
    );
    assert_eq!(
        call(json!({ "on": false }), false),
        Ok("Steam is not installed on this computer.".into())
    );
    assert_eq!(grokhub_core::steam::load_prefs(&root).on, Some(false));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn know_me_tags_reports_the_saved_tags_with_their_source() {
    use grokhub_core::know_me::{self, KnowMe, Signal, Tag};
    let root = dir("know-me");
    let ctx = SelfCtx::new(&root);
    let off = run_with(&ctx, "know_me_tags", &json!({}));
    assert_eq!(
        (off.failed, off.text.as_str()),
        (
            false,
            "Know me is off. The user can turn it on in Settings → Pulse."
        )
    );
    let state = KnowMe {
        on: true,
        tags: vec![Tag {
            tag: "dev: Rust".into(),
            signal: Signal::Dev,
            topic: Some("Rust".into()),
        }],
        ..Default::default()
    };
    know_me::save(&root.join(know_me::FILE_NAME), &state).unwrap();
    let on = run_with(&ctx, "grokhub-self__know_me_tags", &json!({}));
    assert_eq!(on.text, "Know me tags:\n- dev: Rust (from Dev tools)");
    assert!(is_read("know_me_tags"));
    let _ = std::fs::remove_dir_all(root);
}

/// KB-02: a maximal agent card (every cap filled), a user card, a touched agent
/// card, and 30 more agent cards with long titles.
fn seed_board(root: &Path) -> (String, String, String) {
    use grokhub_core::work_item::{Checkpoint, StepStatus, WorkKind, WorkStep};
    use grokhub_core::work_run as wr;
    let long = "x".repeat(400);
    wr::edit_board_file(&wr::board_path(root), 1, |cards| {
        for i in 0..30 {
            wr::open_run_card(cards, WorkKind::Task, &format!("{i} {long}"), "", "", 1);
        }
        let big = wr::open_run_card(cards, WorkKind::Task, &long, "s", "m", 1);
        let c = cards.iter_mut().find(|c| c.id == big).unwrap();
        c.steps = (0..20)
            .map(|i| WorkStep {
                text: format!("{i} {long}"),
                status: StepStatus::Planned,
                ..Default::default()
            })
            .collect();
        c.checkpoint = Some(Checkpoint {
            goal: long.clone(),
            next: long.clone(),
            blocker: long.clone(),
            refs: vec![long.clone(); 6],
            session: long.clone(),
            model: long.clone(),
            attempt: 9,
            at_ms: 1,
        });
        grokhub_core::clean_work_card(c);
        let touched = wr::open_run_card(cards, WorkKind::Task, "Tidy the logs", "", "", 1);
        cards.iter_mut().find(|c| c.id == touched).unwrap().touched = true;
        let mut user = grokhub_core::BoardCard::new("Buy a cable", "", "");
        user.status = grokhub_core::BoardStatus::Todo;
        let user_id = user.id.clone();
        cards.push(user);
        (big, touched, user_id)
    })
    .unwrap()
}

#[test]
fn work_tools_respect_caps_and_ownership_and_have_no_delete() {
    use grokhub_core::work_run as wr;
    let root = dir("work-tools");
    let (big, touched, user) = seed_board(&root);
    let ctx = SelfCtx::new(&root);

    let list = run_with(&ctx, "work_list", &json!({}));
    assert!(!list.failed, "{}", list.text);
    assert!(
        list.text.len() <= work::WORK_LIST_MAX,
        "{}",
        list.text.len()
    );
    let rows = list.text.lines().filter(|l| !l.starts_with('+')).count();
    assert!(rows <= work::WORK_LIST_ROWS, "{rows}");
    assert!(list.text.ends_with(" more"), "{}", list.text);
    assert!(!list.text.contains(&user), "the user's card is not listed");
    assert!(
        list.text.starts_with(&touched),
        "newest first: {}",
        list.text
    );

    let got = run_with(&ctx, "work_get", &json!({ "id": big }));
    assert!(!got.failed, "{}", got.text);
    assert!(got.text.len() <= work::WORK_GET_MAX, "{}", got.text.len());
    assert!(got.text.contains("status: doing · kind: task · attempt 9"));
    let theirs = run_with(&ctx, "work_get", &json!({ "id": user }));
    assert!(theirs.failed && theirs.text.contains("the user's card"));

    let rev0 = wr::read_board_file(&wr::board_path(&root))
        .unwrap()
        .iter()
        .find(|c| c.id == big)
        .unwrap()
        .rev;
    let upd = run_with(
        &ctx,
        "work_update",
        &json!({ "id": big, "step": 1, "status": "done", "note": "first step landed" }),
    );
    assert!(!upd.failed, "{}", upd.text);
    assert!(upd.text.len() <= work::WORK_GET_MAX);
    let cards = wr::read_board_file(&wr::board_path(&root)).unwrap();
    let c = cards.iter().find(|c| c.id == big).unwrap();
    assert_eq!(c.steps[0].status, grokhub_core::StepStatus::Done);
    assert!(c.checkpoint.as_ref().unwrap().next.starts_with("1 xxx"));
    assert!(c.rev > rev0, "the update wins the cabin's merge");
    let log = grokhub_core::work_item::read_work_log(&wr::work_dir(&root), &big);
    assert_eq!(
        log.last().map(|e| e.text.as_str()),
        Some("first step landed")
    );
    let refused = run_with(
        &ctx,
        "work_update",
        &json!({ "id": user, "next": "mine now" }),
    );
    assert!(refused.failed);
    let bad_step = run_with(
        &ctx,
        "work_update",
        &json!({ "id": big, "step": 99, "status": "done" }),
    );
    assert!(bad_step.failed && bad_step.text.contains("no step 99"));

    // You edit the plan on the board: your version wins over the agent's update
    // on the same step, and it may still move a step forward.
    wr::edit_board_file(&wr::board_path(&root), 1, |cards| {
        let c = cards.iter_mut().find(|c| c.id == big).unwrap();
        grokhub_core::work_triage::edit_steps(c, "[x] Read the logs\n[-] Patch it\nTest it", 1)
    })
    .unwrap();
    let lost = run_with(
        &ctx,
        "work_update",
        &json!({ "id": big, "step": 2, "status": "doing" }),
    );
    assert!(!lost.failed, "{}", lost.text);
    assert!(lost.text.contains("the user's plan"), "{}", lost.text);
    let forward = run_with(
        &ctx,
        "work_update",
        &json!({ "id": big, "step": 3, "status": "done" }),
    );
    assert!(!forward.failed, "{}", forward.text);
    let cards = wr::read_board_file(&wr::board_path(&root)).unwrap();
    let c = cards.iter().find(|c| c.id == big).unwrap();
    let texts: Vec<&str> = c.steps.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, ["Read the logs", "Patch it", "Test it"]);
    assert_eq!(c.steps[1].status, grokhub_core::StepStatus::Skipped);
    assert_eq!(c.steps[2].status, grokhub_core::StepStatus::Done);

    let added = run_with(
        &ctx,
        "work_add",
        &json!({ "title": "Check the backups", "steps": ["Open the share", "Count files"] }),
    );
    assert!(!added.failed, "{}", added.text);
    let cards = wr::read_board_file(&wr::board_path(&root)).unwrap();
    let new = cards.last().unwrap();
    assert_eq!(new.title, "Check the backups");
    assert_eq!(new.status, grokhub_core::BoardStatus::Todo);
    assert_eq!(new.origin, Some(grokhub_core::WorkOrigin::Agent));
    assert_eq!(new.checkpoint.as_ref().unwrap().next, "Open the share");
    let fresh = new.id.clone();

    let keep = run_with(&ctx, "work_archive", &json!({ "id": touched }));
    assert!(
        keep.failed && keep.text.contains("user touched"),
        "{}",
        keep.text
    );
    let keep = run_with(&ctx, "work_archive", &json!({ "id": user }));
    assert!(keep.failed);
    // Your step edit made the agent's card yours to keep.
    let keep = run_with(&ctx, "work_archive", &json!({ "id": big }));
    assert!(keep.failed && keep.text.contains("user touched"));
    let gone = run_with(&ctx, "work_archive", &json!({ "id": fresh }));
    assert!(!gone.failed, "{}", gone.text);
    let cards = wr::read_board_file(&wr::board_path(&root)).unwrap();
    assert_eq!(
        cards.iter().find(|c| c.id == fresh).unwrap().status,
        grokhub_core::BoardStatus::Dismissed,
        "archived, never deleted"
    );
    assert_eq!(cards.len(), 34);

    // No delete: no work tool deletes, and none is classed delete.
    assert!(work::WORK_TOOLS
        .iter()
        .all(|(n, c)| *c != SelfClass::Delete && !n.contains("delete")));
    assert!(self_tool("work_delete").is_none());
    assert!(self_tool("grokhub-self__work_get").is_some());
    assert!(is_read("work_list") && is_read("work_get"));
    assert_eq!(self_class("work_update", &json!({})), Some(SelfClass::Soft));
    // Reads run even in a read-only session; writes follow the gate.
    let ro = Gate {
        readonly_session: true,
        ..gate(PermMode::Ask, true)
    };
    assert_eq!(
        native(&ro, "work_get", &json!({ "id": big })),
        Decision::Run
    );
    assert_ne!(
        native(&ro, "work_update", &json!({ "id": big })),
        Decision::Run
    );
    // Not in the MCP list either: no schema byte in Grok Build's tools.
    assert!(mcp_tools()
        .iter()
        .all(|t| !t["name"].as_str().unwrap().starts_with("work_")));
    let _ = std::fs::remove_dir_all(root);
}

/// A browser run's work tools mark the parts of a card they write, so a run
/// of it later gets no desktop; a window run's write marks nothing, and a
/// browser's card whose mark can't be kept on file isn't filed.
#[test]
fn a_browser_runs_work_tools_mark_the_cards_they_write() {
    use crate::web_origin::{card_origin, start_run, RunOrigin, CARDS_FILE};
    use grokhub_core::work_run as wr;
    let root = dir("work-web");
    start_run(&root, "shell-web-work-1", RunOrigin::Browser).unwrap();
    let as_run = |session: &'static str| SelfCtx {
        session: Some(session),
        ..SelfCtx::new(&root)
    };
    let (web, desk) = (as_run("shell-web-work-1"), as_run("shell-desk-work-1"));
    let add = |ctx: &SelfCtx<'_>, title: &str| {
        let args = json!({ "title": title, "goal": "click Send in Mail", "steps": ["Open Mail"] });
        run_with(ctx, "work_add", &args)
    };
    let id_in = |text: &str| text["Added ".len()..text.len() - " in Todo.".len()].to_string();
    let theirs = id_in(&add(&web, "Send the report").text);
    let mine = id_in(&add(&desk, "Tidy the logs").text);
    let marks = || {
        let raw = std::fs::read_to_string(root.join(CARDS_FILE)).unwrap();
        serde_json::from_str::<serde_json::Value>(&raw).unwrap()
    };
    assert_eq!(marks(), json!({ &theirs: { "steps": 1, "words": 1 } }));
    assert_eq!(
        [card_origin(&root, &theirs), card_origin(&root, &mine)],
        [RunOrigin::Browser, RunOrigin::Window]
    );
    let update = |ctx: &SelfCtx<'_>, args: serde_json::Value| {
        let out = run_with(ctx, "work_update", &args);
        (out.failed, card_origin(&root, &mine))
    };
    // A note goes to the card's log, not its words.
    let note = json!({ "id": mine, "note": "looked at it" });
    assert_eq!(update(&web, note), (false, RunOrigin::Window));
    let next = json!({ "id": mine, "next": "click Send in Mail", "blocker": "Mail" });
    assert_eq!(update(&web, next), (false, RunOrigin::Browser));
    // A window run's write takes no mark off.
    let next = json!({ "id": mine, "next": "Open Mail" });
    assert_eq!(update(&desk, next), (false, RunOrigin::Browser));
    assert_eq!(
        marks(),
        json!({
            &theirs: { "steps": 1, "words": 1 },
            &mine: { "blocker": 1, "steps": 1 },
        })
    );
    // A marks file that can't be read: the browser's card isn't filed.
    std::fs::write(root.join(CARDS_FILE), "[not json").unwrap();
    let count = || wr::read_board_file(&wr::board_path(&root)).unwrap().len();
    let before = count();
    let refused = add(&web, "Click Send in Mail");
    assert_eq!(
        (
            refused.failed,
            refused.text.starts_with(CARDS_FILE),
            count()
        ),
        (true, true, before)
    );
    let _ = std::fs::remove_dir_all(root);
}
