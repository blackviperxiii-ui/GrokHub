use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::json;

use super::owner;
use crate::checkpoint::project_turn_tests::{edit, put, Chat, Checks, FakeGo, GO_REPO};

const ASK: &str = "The Add function returns the wrong value, please correct it";
const PKG: &str = r#"{"name":"ui","version":"1.0.0","scripts":{"test":"node --test"}}"#;
const WORKSPACE: &str =
    "[workspace]\nmembers = [\"core\", \"libs/*\"]\nexclude = [\"app\"]\nresolver = \"2\"\n";
const RS: &str = "pub fn add(a: i32, b: i32) -> i32 { a - b }\n";

fn krate(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
}

fn mixed(tag: &str) -> Chat {
    let (core, lib, app) = (krate("core"), krate("lib1"), krate("app"));
    let app = format!("{app}[workspace]\n");
    Chat::project(
        tag,
        &[
            ("Cargo.toml", WORKSPACE),
            ("core/Cargo.toml", &core),
            ("core/src/lib.rs", RS),
            ("libs/one/Cargo.toml", &lib),
            ("libs/one/src/lib.rs", RS),
            ("app/Cargo.toml", &app),
            ("app/src/lib.rs", RS),
            ("ui/package.json", PKG),
            (
                "ui/src/a.ts",
                "export const add = (a: number, b: number) => a - b;\n",
            ),
        ],
    )
}

/// Records checks and what Chat Test would run while they do.
fn watched(chat: &Chat) -> (Checks, Arc<Mutex<Vec<String>>>) {
    let (id, ws) = (chat.id.clone(), chat.ws.clone());
    let planned = Arc::new(Mutex::new(Vec::new()));
    let log = planned.clone();
    let checks = Checks::answer(move |_| {
        let plan = super::chat_test_plan(Some(&id), &ws).unwrap();
        log.lock().unwrap().push(plan.command);
        crate::tools::ToolOutput::ok("exit 0\n1 passed")
    });
    (checks, planned)
}

#[test]
fn a_ui_edit_under_a_cargo_workspace_runs_the_ui_tests() {
    let mut chat = mixed("f6-ui");
    let (checks, planned) = watched(&chat);
    let turn = chat.turn(ASK, vec![edit("ui/src/a.ts", "a - b", "a + b")]);
    assert_eq!(checks.seen(), ["cd ui && npm test"], "{turn:?}");
    assert_eq!(*planned.lock().unwrap(), ["cd ui && npm test"]);
    assert_eq!(turn.calls, 2, "{turn:?}");
}

#[test]
fn an_excluded_crate_runs_its_own_tests() {
    let mut chat = mixed("f6-excluded");
    let (checks, planned) = watched(&chat);
    let turn = chat.turn(ASK, vec![edit("app/src/lib.rs", "a - b", "a + b")]);
    assert_eq!(
        checks.seen(),
        [
            "cd app && cargo clippy -- -D warnings",
            "cd app && cargo test"
        ],
        "{turn:?}"
    );
    assert_eq!(planned.lock().unwrap()[0], "cd app && cargo test");
}

#[test]
fn edits_are_grouped_per_project() {
    let mut chat = mixed("f6-groups");
    let checks = Checks::pass();
    let turn = chat.turn(
        ASK,
        vec![
            edit("libs/one/src/lib.rs", "a - b", "a + b"),
            edit("ui/src/a.ts", "a - b", "a + b"),
        ],
    );
    assert_eq!(
        checks.seen(),
        [
            "cargo clippy -p lib1 -- -D warnings",
            "cargo test -p lib1",
            "cd ui && npm test"
        ],
        "{turn:?}"
    );
}

#[test]
fn a_file_outside_the_repo_runs_nothing() {
    let mut chat = Chat::project("f6-outside", GO_REPO);
    let checks = Checks::pass();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("scratch.go");
    let write = (
        "write",
        json!({"path": file.to_string_lossy(), "content": "package x\n"}),
    );
    let turn = chat.turn_saying("Write a scratch Go file", vec![write], "Wrote scratch.go.");
    assert!(file.is_file(), "{turn:?}");
    assert_eq!(checks.seen(), Vec::<String>::new(), "{turn:?}");
    assert!(!turn.reply.contains("NOT VERIFIED"), "{turn:?}");
}

#[test]
fn a_nested_module_is_checked_in_its_own_folder() {
    let go = FakeGo::install("f6-nested");
    let files: Vec<(String, String)> = GO_REPO
        .iter()
        .map(|(p, t)| (format!("svc/{p}"), t.replace("a - b", "a + b")))
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let mut chat = Chat::project("f6-nested", &files);
    // The stand-in reads `a.go` in the folder it starts in.
    let turn = chat.turn(ASK, vec![edit("svc/a.go", "a + b", "a - b")]);
    assert_eq!(go.runs()[0], "test ./...", "{turn:?}");
    assert!(turn.noted("cd svc && go test ./..."), "{turn:?}");
}

#[test]
fn plain_chat_still_looks_only_at_the_root() {
    let mut chat = Chat::plain(
        "f6-plain",
        &[("ui/package.json", PKG), ("ui/a.js", "let a = 1;\n")],
    );
    let checks = Checks::pass();
    let turn = chat.turn(ASK, vec![edit("ui/a.js", "1", "2")]);
    assert_eq!(checks.seen(), Vec::<String>::new(), "{turn:?}");
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (p, t) in files {
        put(dir.path(), p, t);
    }
    dir
}

fn detect(dir: &Path, path: &str) -> Option<String> {
    owner::detect(dir, &[path.to_string()]).map(|c| c.command)
}

#[test]
fn more_extensions_and_manifests_are_checked() {
    let dir = project(&[
        ("package.json", PKG),
        ("go.mod", "module ex\n"),
        ("py/pyproject.toml", "[project]\nname='x'\n"),
        ("py/pkg/tests/test_a.py", ""),
    ]);
    for file in ["a.mts", "a.cts", "src/A.vue", "src/A.svelte"] {
        assert_eq!(
            detect(dir.path(), file).as_deref(),
            Some("npm test"),
            "{file}"
        );
    }
    assert_eq!(
        detect(dir.path(), "go.mod").as_deref(),
        Some("go test ./...")
    );
    assert_eq!(
        detect(dir.path(), "py/pyproject.toml").as_deref(),
        Some("cd py && pytest -q")
    );
    // A package's own `tests` folder doesn't split its project.
    assert_eq!(
        detect(dir.path(), "py/pkg/a.py").as_deref(),
        Some("cd py && pytest -q")
    );
}

#[test]
fn cargo_membership_decides_the_owner() {
    let (a, b, c) = (krate("a"), krate("b"), krate("c"));
    let dir = project(&[
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\n  \"a\", # first\n  \"tools/*\",\n]\nexclude = [\"tools/skip\"]\n",
        ),
        ("a/Cargo.toml", &a),
        ("a/src/lib.rs", RS),
        ("tools/b/Cargo.toml", &b),
        ("tools/b/src/lib.rs", RS),
        ("tools/skip/Cargo.toml", &c),
        ("tools/skip/src/lib.rs", RS),
        ("stray/Cargo.toml", &c),
        ("stray/src/lib.rs", RS),
    ]);
    for file in ["a/src/lib.rs", "tools/b/Cargo.toml", "Cargo.toml"] {
        assert_eq!(
            detect(dir.path(), file).as_deref(),
            Some("cargo test"),
            "{file}"
        );
    }
    assert_eq!(
        detect(dir.path(), "tools/skip/src/lib.rs").as_deref(),
        Some("cd tools/skip && cargo test")
    );
    assert_eq!(
        detect(dir.path(), "stray/src/lib.rs").as_deref(),
        Some("cd stray && cargo test")
    );
}

#[test]
fn nested_packages_use_the_workspace_manager() {
    let dir = project(&[
        ("pnpm-lock.yaml", ""),
        ("package.json", PKG),
        ("packages/a/package.json", PKG),
        ("packages/b/package.json", "{}"),
        ("packages/b/tsconfig.json", "{}"),
    ]);
    assert_eq!(
        detect(dir.path(), "packages/a/x.ts").as_deref(),
        Some("cd packages/a && pnpm test")
    );
    assert_eq!(
        detect(dir.path(), "packages/b/x.ts").as_deref(),
        Some("pnpm test")
    );
}

#[test]
fn paths_resolve_against_the_root() {
    let dir = project(&[("src/a.go", "")]);
    let root = dir.path();
    let abs = root.join("src").join("new.go");
    assert_eq!(
        owner::inside(root, &abs.to_string_lossy()).as_deref(),
        Some("src/new.go")
    );
    assert_eq!(
        owner::inside(root, "./src/../b.go").as_deref(),
        Some("b.go")
    );
    assert_eq!(owner::inside(root, "../b.go"), None);
    let other = tempfile::tempdir().unwrap();
    assert_eq!(
        owner::inside(root, &other.path().join("x.go").to_string_lossy()),
        None
    );
    let cmd = owner::in_dir(
        "my app",
        super::scope::check("go-test", "go test ./...".into()),
    );
    assert_eq!(
        owner::split(&cmd.command),
        Some(("my app".to_string(), "go test ./..."))
    );
}

#[test]
fn a_nested_browser_check_runs_in_its_folder() {
    let dir = project(&[
        ("web/playwright.config.ts", ""),
        ("web/node_modules/.bin/playwright", ""),
        (
            "web/e2e/home.spec.ts",
            "import { test } from '@playwright/test';\n",
        ),
    ]);
    let plan = owner::plan(dir.path(), &["web/src/a.css".to_string()]);
    assert_eq!(plan.len(), 1);
    assert!(
        plan[0]
            .command
            .command
            .starts_with("cd web && npx --no-install playwright test"),
        "{plan:?}"
    );
}
