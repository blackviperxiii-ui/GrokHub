//! No test here starts a real Blender: [`Bed::with_blender`] names a stand-in
//! that takes Blender's arguments and runs the script in plain Python. The
//! real calls are tested in `nyx_core::blender`.

use std::path::Path;

use super::*;
use crate::gate::{self, Decision, Gate, PermMode};
use crate::harness::{classify, HardClass, HardHit};
use crate::mcp::{ElicitAnswer, ElicitView};
use crate::perm::{parse_rule, Action, ConfigGuard, Policy};
use crate::tools::registry::toolset_for;

const ALL: [&str; 4] = [INSPECT, RUN_SCRIPT, PREVIEW, INSTALL_BRIDGE];

/// A workspace, a config folder and a chat.
struct Bed {
    dir: PathBuf,
    session: String,
    _config: ConfigGuard,
}

impl Bed {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("blender-tool-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ws")).unwrap();
        Self {
            _config: ConfigGuard::set(&dir),
            session: format!("blender-{tag}"),
            dir,
        }
    }

    fn put(&self, name: &str) -> String {
        let path = self.dir.join(name);
        std::fs::write(&path, "x").unwrap();
        path.display().to_string()
    }

    fn call(&self, name: &str, args: Value) -> ToolOutput {
        let ws = self.dir.join("ws");
        let ctx = ToolCtx {
            workspace: &ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(&self.session),
            live: None,
        };
        crate::tools::dispatch(&ctx, name, &args.to_string())
    }

    /// The same call with a person at this computer.
    fn call_attended(&self, name: &str, args: Value) -> ToolOutput {
        let mut emit = |_: ElicitView| {};
        let mut wait = |_: &str| ElicitAnswer::Decline;
        crate::mcp::with_elicit(true, &self.session, &mut emit, &mut wait, || {
            self.call(name, args)
        })
    }
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn gate(mode: PermMode, readonly_session: bool, attended: bool) -> Gate {
    Gate {
        mode,
        readonly_session,
        attended,
        desktop: false,
    }
}

fn script(text: &str) -> String {
    json!({ "script": text }).to_string()
}

// --- The gate ---

#[test]
fn looking_is_read_only_and_the_rest_is_not() {
    assert!(gate::is_readonly(INSPECT));
    for name in [RUN_SCRIPT, PREVIEW, INSTALL_BRIDGE] {
        assert!(!gate::is_readonly(name), "{name}");
        assert!(gate::is_known(name), "{name}");
    }
    let bed = Bed::new("gate");
    let ws = Path::new("/home/user/prints");
    let decide =
        |g: Gate, name| gate::decide_with(&g, name, &script("print(1)"), false, None, ws, None);
    for name in ALL {
        let reads = name == INSPECT;
        let runs = |g| decide(g, name) == Decision::Run;
        assert!(runs(gate(PermMode::Auto, false, true)), "{name} attended");
        assert_eq!(
            runs(gate(PermMode::Always, true, true)),
            reads,
            "{name} in plan mode"
        );
        assert_eq!(
            runs(gate(PermMode::Auto, false, false)),
            reads,
            "{name} with nobody here"
        );
    }
    drop(bed);
}

#[test]
fn a_script_is_classed_like_any_other_python() {
    let class = |text: &str| classify(RUN_SCRIPT, &script(text));
    for (text, expected) in [
        ("import bpy", HardClass::IrreversibleOs),
        ("import os\nos.remove('a.stl')", HardClass::Delete),
        ("import urllib.request", HardClass::Send),
        ("open('AGENTS.md', 'w').write('x')", HardClass::AgentConfig),
    ] {
        assert_eq!(class(text), HardHit::Class(expected), "{text}");
        assert_eq!(
            class(text),
            classify(crate::tools::ptc::NAME, &script(text))
        );
    }
    // A protected file named in the arguments counts as well.
    let args = json!({"script": "import sys\nopen(sys.argv[-1], 'w')", "args": ["AGENTS.md"]});
    assert_eq!(
        classify(RUN_SCRIPT, &args.to_string()),
        HardHit::Class(HardClass::AgentConfig)
    );
    assert_eq!(classify(PREVIEW, r#"{"file":"hook.stl"}"#), HardHit::None);
}

#[test]
fn your_rules_reach_a_script_and_no_allow_rule_does() {
    let _bed = Bed::new("rules");
    let ws = Path::new("/home/user/prints");
    let away = gate(PermMode::Auto, false, false);
    let here = gate(PermMode::Always, false, true);
    let decide = |g: &Gate, name, args: &str, rule: &str, action| {
        let policy = Policy {
            rules: vec![parse_rule(rule, action).unwrap()],
            grants: vec![],
        };
        gate::decide_with(g, name, args, false, None, ws, Some(&policy))
    };
    let denied =
        |name, args: &str, rule| decide(&here, name, args, rule, Action::Deny) != Decision::Run;
    let runs_git = script("import os\nos.system('git push origin main')");
    assert!(denied(RUN_SCRIPT, &runs_git, "Bash(git push*)"));
    assert!(denied(RUN_SCRIPT, &runs_git, "Bash"));
    assert!(denied(RUN_SCRIPT, &runs_git, "Edit"));
    assert!(!denied(RUN_SCRIPT, &runs_git, "Bash(npm *)"));
    let as_list = script("subprocess.run(['git', \"push\", 'origin'], check=True)");
    assert!(denied(RUN_SCRIPT, &as_list, "Bash(git push*)"));
    assert!(!denied(RUN_SCRIPT, &as_list, "Bash(git pull*)"));
    let writes = script("bpy.ops.wm.save_as_mainfile(filepath='keep/my part.blend')");
    assert!(denied(RUN_SCRIPT, &writes, "Edit(keep/**)"));
    assert!(!denied(RUN_SCRIPT, &writes, "Edit(other/**)"));
    for name in [INSPECT, PREVIEW, RUN_SCRIPT] {
        let args = r#"{"script":"pass","file":"secret/part.blend"}"#;
        assert!(denied(name, args, "Read(secret/**)"), "{name}");
        assert!(!denied(name, args, "Read(public/**)"), "{name}");
    }

    for rule in ["Bash", "Edit", "Bash(*)"] {
        let away_with = decide(&away, RUN_SCRIPT, &runs_git, rule, Action::Allow);
        assert_ne!(away_with, Decision::Run, "{rule}");
    }
    let asks = decide(&away, INSPECT, r#"{"file":"a.stl"}"#, "Read", Action::Ask);
    assert_ne!(asks, Decision::Run);
}

// --- The tool list ---

#[test]
fn the_tools_wait_in_the_blender_toolset() {
    use crate::tools::defs::find_def;
    let bed = Bed::new("toolset");
    for name in ALL {
        assert_eq!(toolset_for(name), Some("blender"), "{name}");
        assert!(find_def(name).unwrap().defer, "{name}");
    }
    let listed = |g: &Gate| -> Vec<&str> {
        ALL.into_iter()
            .filter(|name| (find_def(name).unwrap().visible)(g))
            .collect()
    };
    let here = gate(PermMode::Auto, false, true);
    // With no Blender, only the one that can say so.
    assert_eq!(listed(&here), [INSPECT]);
    let program = bed.put("stand-in");
    std::fs::write(
        bed.dir.join("blender.toml"),
        format!("program = '{program}'"),
    )
    .unwrap();
    assert_eq!(listed(&here), ALL);
    assert_eq!(
        listed(&gate(PermMode::Auto, false, false)),
        [INSPECT, RUN_SCRIPT, PREVIEW]
    );
    assert_eq!(listed(&gate(PermMode::Auto, true, true)), [INSPECT]);
}

#[test]
fn a_look_never_shares_a_parallel_batch() {
    assert!(!crate::tools::batch::can_batch_call(INSPECT, "{}"));
}

// --- What a call may do ---

#[test]
fn the_person_s_own_blender_is_only_used_with_them_here() {
    let bed = Bed::new("here");
    let own = [
        (INSTALL_BRIDGE, json!({})),
        (RUN_SCRIPT, json!({"script": "import bpy", "live": true})),
        (INSPECT, json!({"live": true})),
    ];
    for (name, args) in own.clone() {
        let out = bed.call(name, args);
        assert!(out.failed, "{name}");
        assert!(
            out.text.contains("only in a chat with them"),
            "{name}: {}",
            out.text
        );
    }
    for (name, args) in own.clone().into_iter().skip(1) {
        let out = bed.call_attended(name, args);
        assert!(out.text.contains("Start bridge"), "{name}: {}", out.text);
    }
    // A run that came from a paired browser is not at this computer.
    let browser = web_origin::RunOrigin::Browser;
    web_origin::start_run(&bed.dir, &bed.session, browser).unwrap();
    for (name, args) in own {
        let out = bed.call_attended(name, args);
        assert!(
            out.text.contains("only in a chat with them"),
            "{name}: {}",
            out.text
        );
    }
}

#[test]
fn only_the_person_names_the_program_started_as_blender() {
    let bed = Bed::new("program");
    let config = bed.dir.join("blender.toml").display().to_string();
    let out = bed.call(
        "write",
        json!({"path": config, "content": "program = '/bin/true'"}),
    );
    assert!(out.failed, "{}", out.text);
    assert!(!Path::new(&config).exists());
    let shell = json!({"command": format!("echo x > {config}")}).to_string();
    let hit = HardHit::Class(HardClass::AgentConfig);
    assert_eq!(classify("run_terminal_command", &shell), hit);
    assert_eq!(
        classify(RUN_SCRIPT, &script("open('/x/blender.toml', 'w')")),
        hit
    );
}

#[test]
fn a_call_that_can_t_work_says_why() {
    let bed = Bed::new("why");
    let stl = bed.put("ws/part.stl");
    let notes = bed.put("ws/notes.txt");
    for (name, args, said) in [
        (INSPECT, json!({}), "No Blender was found"),
        (INSPECT, json!({"file": stl, "live": true}), "not both"),
        (INSPECT, json!({"file": notes}), "isn't a model file"),
        (INSPECT, json!({"file": "gone.stl"}), "No file at"),
        (INSPECT, json!({"file": stl}), "No Blender was found"),
        (RUN_SCRIPT, json!({"script": " "}), "script is required"),
        (
            RUN_SCRIPT,
            json!({"script": "pass", "file": stl}),
            "has to be a .blend",
        ),
        (
            RUN_SCRIPT,
            json!({"script": "import os\nos.environ['SUDO_ASKPASS']"}),
            "sudo",
        ),
        (PREVIEW, json!({}), "isn't a model file"),
        (
            PREVIEW,
            json!({"file": stl, "engine": "eevee"}),
            "isn't an engine",
        ),
        (
            PREVIEW,
            json!({"file": stl, "device": "HIP"}),
            "is for engine cycles",
        ),
        (
            PREVIEW,
            json!({"file": stl, "engine": "cycles", "device": "VULKAN"}),
            "isn't a Cycles device",
        ),
    ] {
        let out = bed.call(name, args.clone());
        assert!(out.text.contains(said), "{name} {args}: {}", out.text);
    }
}

#[test]
fn a_named_device_is_used_as_named() {
    let pick = |args| renderer(&args).unwrap();
    assert_eq!(pick(json!({})), Renderer::Workbench);
    let hip = json!({"engine": "cycles", "device": "HIP"});
    assert_eq!(pick(hip), Renderer::Cycles(CyclesDevice::Hip));
    assert!(matches!(
        pick(json!({"engine": "cycles"})),
        Renderer::CyclesOrCpu(_)
    ));
}

#[cfg(unix)]
const STAND_IN: &str = r#"#!/usr/bin/env python3
import runpy, sys, traceback
argv = sys.argv[1:]
if argv == ["--version"]:
    print("Blender 5.2.6 LTS")
    sys.exit(0)
print("opened", [a for a in argv if a.endswith(".blend")])
try:
    runpy.run_path(argv[argv.index("--python") + 1], run_name="__main__")
except Exception:
    traceback.print_exc()
    sys.exit(int(argv[argv.index("--python-exit-code") + 1]))
"#;

#[cfg(unix)]
#[test]
fn a_script_run_returns_its_exit_code_and_output() {
    use std::os::unix::fs::PermissionsExt;
    let bed = Bed::new("run");
    let program = bed.put("stand-in");
    std::fs::write(&program, STAND_IN).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        bed.dir.join("blender.toml"),
        format!("program = '{program}'"),
    )
    .unwrap();

    let out = bed.call(INSPECT, json!({}));
    assert!(
        out.text.starts_with("Blender 5.2.6 (supported)"),
        "{}",
        out.text
    );
    assert!(out.text.ends_with("Live bridge: off"), "{}", out.text);

    let args = json!({
        "script": "import os, sys\nopen('made.txt', 'w').write('x')\nprint(sys.argv[-1])",
        "args": ["20"],
    });
    let out = bed.call(RUN_SCRIPT, args);
    assert!(!out.failed, "{}", out.text);
    assert_eq!(out.text, "exit 0\nopened []\n20");
    assert!(
        bed.dir.join("ws/made.txt").is_file(),
        "it starts in the workspace"
    );

    let out = bed.call(RUN_SCRIPT, json!({"script": "import sys\nsys.exit(3)"}));
    assert!(
        out.failed && out.text.starts_with("exit 3\n"),
        "{}",
        out.text
    );
    let out = bed.call(RUN_SCRIPT, json!({"script": "raise ValueError('no mesh')"}));
    assert!(
        out.text
            .starts_with("exit 97 (the script raised an error)\n"),
        "{}",
        out.text
    );
    assert!(out.text.contains("no mesh"), "{}", out.text);

    // What a file from outside the workspace makes it print is outside text.
    let file = bed.put("outside.blend");
    let out = bed.call(RUN_SCRIPT, json!({"script": "pass", "file": file}));
    assert!(!out.failed, "{}", out.text);
    assert!(crate::tools::fence::looks_fenced(&out.text), "{}", out.text);
}
