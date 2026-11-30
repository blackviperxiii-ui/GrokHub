//! Windows and macOS bundle `grokhub-hub` as a Tauri sidecar
//! (`bundle.externalBin` in the platform configs); Linux ships it as a deb
//! and AppImage file. Tauri installs a sidecar next to the app binary with the
//! target triple dropped, which is the first place `episode::hub_exe` looks.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use grokhub_shell::episode::hub_candidates;

#[test]
fn the_windows_and_macos_sidecar_sits_where_the_hub_lookup_checks_first() {
    // NSIS installer: `<install dir>\grokhub-hub.exe` beside the app.
    assert_eq!(
        hub_candidates(
            Path::new("C:/Program Files/Loadout/grokhub-shell.exe"),
            true
        )[0],
        PathBuf::from("C:/Program Files/Loadout/grokhub-hub.exe")
    );
    // macOS app bundle: `Contents/MacOS/grokhub-hub` beside the app binary.
    assert_eq!(
        hub_candidates(
            Path::new("/Applications/Loadout.app/Contents/MacOS/grokhub-shell"),
            false
        )[0],
        PathBuf::from("/Applications/Loadout.app/Contents/MacOS/grokhub-hub")
    );
}

#[test]
fn only_windows_and_macos_declare_the_hub_sidecar() {
    let main: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
    assert!(
        main["bundle"].get("externalBin").is_none(),
        "Linux jobs build src-tauri without a staged sidecar"
    );
    for (name, conf) in [
        ("windows", include_str!("../tauri.windows.conf.json")),
        ("macos", include_str!("../tauri.macos.conf.json")),
    ] {
        let conf: serde_json::Value = serde_json::from_str(conf).expect(name);
        assert_eq!(
            conf["bundle"]["externalBin"],
            serde_json::json!(["grokhub-hub"]),
            "{name} config"
        );
    }
}

const STAGE_NAME: &str = "      - name: Stage the grokhub-hub sidecar";
const STAGE_IF: &str = "        if: runner.os != 'Linux'";

/// The lines of one job in a workflow: from its `  <job>:` line up to the next
/// line indented two spaces or less that is not blank or a comment.
fn job_lines<'a>(workflow: &'a str, job: &str) -> Vec<&'a str> {
    let head = format!("  {job}:");
    let mut inside = false;
    let mut lines = Vec::new();
    for line in workflow.lines() {
        let text = line.trim_start();
        if !line.starts_with("   ") && !text.is_empty() && !text.starts_with('#') {
            inside = line == head;
        }
        if inside {
            lines.push(line);
        }
    }
    assert!(!lines.is_empty(), "the workflow has a `{job}` job");
    lines
}

/// A workflow line that runs cargo or the Tauri CLI (comments do not count).
fn runs_cargo_or_tauri(line: &str) -> bool {
    !line.trim_start().starts_with('#')
        && line
            .split_whitespace()
            .any(|word| word == "cargo" || word == "tauri" || word.ends_with("/tauri"))
}

#[test]
fn the_stage_script_writes_the_path_tauri_checks_and_ci_runs_it_before_cargo() {
    let script = include_str!("../../scripts/stage-hub-sidecar.mjs");
    assert!(script.contains(r#"path.join(root, "src-tauri", `grokhub-hub-${host}${exe}`)"#));
    // The release build runs in src-tauri's own workspace and target folder,
    // so the shell build after it reuses the crates they share. The binary it
    // copies is deleted first, so CARGO_BUILD_TARGET or build.target sending
    // cargo elsewhere fails the copy instead of staging an older binary. The
    // dev profile writes target/debug, the folder the workspace Windows cache
    // holds.
    assert!(script.contains(r#""--manifest-path", path.join(root, "src-tauri", "Cargo.toml"),"#));
    assert!(script.contains(r#"path.join(root, "src-tauri", "target")"#));
    assert!(script.contains(r#"path.join(targetDir, "release", `grokhub-hub${exe}`)"#));
    assert!(script.contains("rmSync(from, { force: true });"));
    assert!(script.contains(r#"path.join(targetDir, "debug", `grokhub-hub${exe}`)"#));
    for (name, workflow, job, first_cargo) in [
        (
            "ci.yml",
            include_str!("../../.github/workflows/ci.yml"),
            "shell",
            "      - run: cargo fmt --manifest-path src-tauri/Cargo.toml --check",
        ),
        (
            "release.yml",
            include_str!("../../.github/workflows/release.yml"),
            "shell-bundles",
            "        run: ui/node_modules/.bin/tauri build -- --locked",
        ),
    ] {
        let lines = job_lines(workflow, job);
        let stage: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| **line == STAGE_NAME)
            .map(|(at, _)| at)
            .collect();
        assert_eq!(
            stage.len(),
            1,
            "{name}: the `{job}` job stages the sidecar once"
        );
        let at = stage[0];
        assert_eq!(
            lines[at + 1],
            STAGE_IF,
            "{name}: sidecar staging runs on Windows and macOS"
        );
        let step_end = lines
            .iter()
            .enumerate()
            .skip(at + 1)
            .find(|(_, line)| {
                line.starts_with("      - ")
                    || (!line.starts_with("   ")
                        && !line.trim().is_empty()
                        && !line.trim_start().starts_with('#'))
            })
            .map(|(i, _)| i)
            .unwrap_or(lines.len());
        let body = &lines[at..step_end];
        assert!(
            body.iter()
                .any(|line| line.contains("node scripts/stage-hub-sidecar.mjs")),
            "{name}: the stage step runs scripts/stage-hub-sidecar.mjs"
        );
        if name == "release.yml" {
            assert!(
                body.contains(&"        run: node scripts/stage-hub-sidecar.mjs"),
                "release builds keep the optimized sidecar"
            );
        }
        if name == "ci.yml" {
            assert!(
                body.iter().any(|line| line.contains("--profile dev")),
                "beta Windows CI builds the dev sidecar that shares the workspace cache"
            );
        }
        let cargo = lines
            .iter()
            .position(|line| runs_cargo_or_tauri(line))
            .unwrap_or_else(|| panic!("{name}: the `{job}` job builds src-tauri"));
        assert_eq!(
            lines[cargo], first_cargo,
            "{name}: the first cargo or tauri line of the `{job}` job"
        );
        assert!(
            at < cargo,
            "{name}: the `{job}` job stages the sidecar before src-tauri cargo"
        );
    }
}

/// Beta still runs every workspace test. The Windows job is split so the
/// two halves overlap; the `windows` job stays the required check.
#[test]
fn windows_nextest_on_beta_is_split_in_two_and_the_check_name_stays() {
    let ci = include_str!("../../.github/workflows/ci.yml");
    // A Windows checkout rewrites LF as CRLF. lines() drops either ending, so
    // the job key is compared as text. A raw "\n  windows:\n" misses on CRLF.
    let lines: Vec<&str> = ci.lines().collect();
    assert!(ci.contains("part: [1, 2]"));
    assert!(ci.contains(
        "cargo nextest run --workspace --locked --profile ci --partition count:${{ matrix.part }}/2"
    ));
    let job = lines
        .iter()
        .position(|line| *line == "  windows:")
        .expect("the required check is the windows job");
    assert_eq!(
        lines.get(job + 1).copied(),
        Some("    needs: [changes, windows-parts]"),
        "the windows job gates both parts"
    );
    assert!(ci.contains("PARTS: ${{ needs.windows-parts.result }}"));
    assert!(ci.contains(r#"test "$PARTS" = success"#));
    assert!(lines.contains(
        &"    needs: [changes, fmt, guards, linux, deny, cross-check, shell, phone-android, phone-ios, windows, windows-release]"
    ));
    assert!(ci.contains("shared-key: windows-test"));
    assert!(
        ci.contains("Add-Content -Path $env:GITHUB_PATH -Value (Join-Path $backup 'bin')"),
        "parked rustup shims stay on PATH for the windows-test restore and the sidecar stage"
    );
}

/// Pull requests cancel their own older run. A push never cancels the run
/// before it, so every finished beta run is a real result for its commit.
#[test]
fn only_a_pull_request_cancels_its_older_ci_run() {
    let ci = include_str!("../../.github/workflows/ci.yml");
    assert!(ci
        .lines()
        .any(|line| line == "  cancel-in-progress: ${{ github.event_name == 'pull_request' }}"));
}

/// The shell's tests run on nextest, and its doctests still run.
#[test]
fn shell_tests_run_on_nextest_and_keep_doctests() {
    let lines = job_lines(include_str!("../../.github/workflows/ci.yml"), "shell");
    assert!(lines.contains(
        &"      - run: cargo nextest run --manifest-path src-tauri/Cargo.toml --locked --config-file .config/nextest.toml --profile ci"
    ));
    assert!(lines
        .contains(&"      - run: cargo test --doc --manifest-path src-tauri/Cargo.toml --locked"));
}

/// Windows runs the shell's clippy in a row of its own, beside the row that
/// builds, tests and smoke-tests the shell. Linux and macOS have one row
/// that still runs clippy, and every row that runs tests still runs them.
#[test]
fn windows_shell_clippy_runs_in_its_own_row_and_nothing_is_dropped() {
    let lines = job_lines(include_str!("../../.github/workflows/ci.yml"), "shell");
    let condition = |step: &str| {
        let at = lines
            .iter()
            .position(|line| *line == step)
            .unwrap_or_else(|| panic!("the shell job has `{step}`"));
        lines[at + 1].trim()
    };
    for row in [
        "        part: [build, clippy]",
        "          - os: ubuntu-latest",
        "          - os: macos-latest",
    ] {
        assert!(lines.contains(&row), "shell matrix: {row}");
    }
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.trim() == "part: clippy")
            .count(),
        2,
        "only Linux and macOS drop the clippy row"
    );
    assert_eq!(
        condition("      - run: cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings"),
        "if: runner.os != 'Windows' || matrix.part == 'clippy'"
    );
    for step in [
        "      - run: cargo nextest run --manifest-path src-tauri/Cargo.toml --locked --config-file .config/nextest.toml --profile ci",
        "      - run: cargo test --doc --manifest-path src-tauri/Cargo.toml --locked",
    ] {
        assert_eq!(condition(step), "if: matrix.part == 'build'", "{step}");
    }
    for step in [
        "      - name: Smoke-test build",
        "      - name: Smoke test (Windows)",
    ] {
        assert!(
            condition(step).starts_with("if: matrix.part == 'build' && "),
            "{step} runs in the build row"
        );
    }
}

/// The value of every `path = "…"` or `path = '…'` key in a Cargo manifest.
/// A value in triple quotes comes back empty.
fn manifest_paths(manifest: &str) -> Vec<&str> {
    manifest
        .split("path")
        .skip(1)
        .filter_map(|rest| {
            let rest = rest.trim_start().strip_prefix('=')?.trim_start();
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest[1..].split(quote).next()
        })
        .collect()
}

#[test]
fn a_manifest_path_is_read_in_either_quote_style() {
    let manifest = r#"
[[bin]]
path = "src/main.rs"
[dependencies]
a = { path = "../crates/a" }
b = { path='../crates/b' }
c = { path = """../crates/c""" }
paths = ["d"]
"#;
    assert_eq!(
        manifest_paths(manifest),
        ["src/main.rs", "../crates/a", "../crates/b", ""]
    );
}

/// The crates a manifest depends on by path, where `prefix` is how that
/// manifest reaches `crates/`. A `path` that stays inside the package (a
/// `[[bin]]` source) is not a dependency; any other shape fails the test.
fn path_dependencies(manifest: &Path, prefix: &str) -> Vec<String> {
    let text =
        std::fs::read_to_string(manifest).unwrap_or_else(|e| panic!("{}: {e}", manifest.display()));
    manifest_paths(&text)
        .into_iter()
        .filter(|value| value.is_empty() || value.starts_with('/') || value.contains(".."))
        .map(|value| match value.strip_prefix(prefix) {
            Some(name) if !name.is_empty() && !name.contains('/') => name.to_owned(),
            _ => panic!(
                "{}: path dependency `{value}` is outside crates/",
                manifest.display()
            ),
        })
        .collect()
}

/// The entries of the `shell` paths filter in ci.yml.
fn shell_filter(ci: &str) -> Vec<&str> {
    ci.lines()
        .skip_while(|line| *line != "            shell:")
        .skip(1)
        .map_while(|line| line.strip_prefix("              - '")?.strip_suffix('\''))
        .collect()
}

#[test]
fn the_shell_filter_names_every_crate_the_shell_builds_and_every_file_these_tests_read() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri sits in the repository root");
    // A crate can take a local crate from the root `[workspace.dependencies]`
    // with `workspace = true`, and the walk below reads no such table.
    let workspace = std::fs::read_to_string(root.join("Cargo.toml")).expect("the root Cargo.toml");
    assert_eq!(
        manifest_paths(&workspace),
        Vec::<&str>::new(),
        "the root Cargo.toml names a local path: make this test follow `workspace = true`"
    );
    let mut reached = BTreeSet::new();
    let mut todo = path_dependencies(&root.join("src-tauri/Cargo.toml"), "../crates/");
    while let Some(name) = todo.pop() {
        let manifest = root.join("crates").join(&name).join("Cargo.toml");
        if reached.insert(name) {
            todo.extend(path_dependencies(&manifest, "../"));
        }
    }
    // A new local crate goes in this list and in the `shell` filter.
    assert_eq!(
        reached.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "grokhub-agent",
            "grokhub-code",
            "grokhub-core",
            "grokhub-desktop",
            "grokhub-fps-probe",
            "grokhub-hub",
            "grokhub-proto",
        ]
    );

    let filter = shell_filter(include_str!("../../.github/workflows/ci.yml"));
    for name in &reached {
        let entry = format!("crates/{name}/**");
        assert!(
            filter.contains(&entry.as_str()),
            "the shell filter in ci.yml has no `{entry}`, so a change there skips the shell job"
        );
    }
    for entry in [
        // The sidecar that scripts/stage-hub-sidecar.mjs builds into the bundles.
        "crates/grokhub-hub/**",
        // The files this test file reads from outside src-tauri.
        "Cargo.toml",
        ".github/workflows/ci.yml",
        ".github/workflows/release.yml",
        "scripts/stage-hub-sidecar.mjs",
    ] {
        assert!(
            filter.contains(&entry),
            "the shell filter in ci.yml has no `{entry}`"
        );
    }
}
