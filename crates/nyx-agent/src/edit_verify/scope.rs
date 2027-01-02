//! Picks the tests that cover the files a turn changed. Every function here
//! answers `None` when it can't be sure which tests those are, and the caller
//! runs the full suite instead.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::{e2e, shell_single_arg, EditCheck, VerifyCommand};

/// Most files or packages one command names. Past this the full suite is
/// about as fast, and Windows caps a command line at 8,191 characters.
const NAMED_MAX: usize = 60;
/// Most project files looked at to find tests.
const FILES_MAX: usize = 20_000;

/// Text no test reads.
const DOCS: &[&str] = &["md", "mdx", "txt", "rst", "adoc"];
const NODE: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte",
];
/// Files a bundler imports like code, so a test runner can trace them too.
const NODE_ASSETS: &[&str] = &["css", "scss", "sass", "less"];
/// Code of the other toolchains, which this one's tests never load.
const OTHER_CODE: &[&str] = &[
    "rs", "py", "go", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte",
    "java", "kt", "rb", "ps1",
];

/// The lowercase extension of a path, or an empty string.
pub(super) fn ext(path: &str) -> String {
    let name = file_name(path);
    name.rsplit_once('.')
        .map(|(_, ext)| ext.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `/`-separated, without Windows' `\\?\` prefix.
fn slashed(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("//?/").unwrap_or(&path).to_string()
}

/// `raw` from the project's root, or `None` for a path outside it.
fn relative(workspace: &Path, raw: &str) -> Option<String> {
    let path = slashed(raw.trim());
    let roots = [Some(workspace.to_path_buf()), workspace.canonicalize().ok()];
    let inside = roots.iter().flatten().find_map(|root| {
        let root = slashed(&root.to_string_lossy());
        path.strip_prefix(root.trim_end_matches('/'))?
            .strip_prefix('/')
            .map(str::to_string)
    });
    let rel = match inside {
        Some(rel) => rel,
        None if path.starts_with('/') || path.get(1..2) == Some(":") => return None,
        None => path,
    };
    let rel = rel.trim_start_matches("./").to_string();
    (!rel.is_empty() && !rel.split('/').any(|part| part == "..")).then_some(rel)
}

/// Every path from the project's root, or `None` when one is outside it.
pub(super) fn relative_all(workspace: &Path, paths: &[String]) -> Option<Vec<String>> {
    let set: Option<BTreeSet<String>> = paths.iter().map(|p| relative(workspace, p)).collect();
    set.map(|s| s.into_iter().collect())
}

/// The project's own files, sorted, without ignored or installed ones.
/// `None` past [`FILES_MAX`]: a part of the list could miss a test.
pub(super) fn files(workspace: &Path) -> Option<Vec<String>> {
    let walk = ignore::WalkBuilder::new(workspace)
        .require_git(false)
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("node_modules" | "target" | "vendor" | "dist" | "venv" | "__pycache__")
            )
        })
        .build();
    let mut out = Vec::new();
    for entry in walk.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if out.len() == FILES_MAX {
            return None;
        }
        out.push(slashed(
            &entry.path().strip_prefix(workspace).ok()?.to_string_lossy(),
        ));
    }
    out.sort();
    Some(out)
}

fn args(words: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    words.into_iter().fold(String::new(), |mut line, word| {
        let word = word.as_ref();
        line.push(' ');
        if word.starts_with('-') {
            line.push_str("./");
        }
        line.push_str(&shell_single_arg(word));
        line
    })
}

pub(super) fn check(kind: &'static str, command: String) -> VerifyCommand {
    VerifyCommand {
        kind,
        label: command.clone(),
        command,
    }
}

/// The checks that cover `paths`, in place of `full`.
pub(super) fn narrow(
    workspace: &Path,
    paths: &[String],
    full: &VerifyCommand,
) -> Option<Vec<EditCheck>> {
    let changed = relative_all(workspace, paths)?;
    let one = |command: String| {
        vec![EditCheck {
            command: check(full.kind, command),
            full: Some(full.clone()),
        }]
    };
    match full.kind {
        "cargo" | "cargo-crate" => rust(workspace, &changed, full),
        "npm-test" => node(workspace, &changed).map(one),
        "pytest" => python(workspace, &changed).map(one),
        "go-test" => go(workspace, &changed).map(one),
        _ => None,
    }
}

/// True when a narrowed run finished without running a test, or its runner is
/// too old for the flags used, so the full suite has to answer instead.
pub(crate) fn chose_nothing(cmd: &VerifyCommand, output: &str) -> bool {
    match cmd.kind {
        "npm-test" => {
            output.contains("No test files found")
                // Vitest 5's words for the same.
                || output.contains("No affected test files found")
                || output.contains("No tests found")
                || output.contains("CACError: Unknown option")
        }
        "pytest" => output.contains("no tests ran"),
        "go-test" => {
            output.contains("[no test files]")
                && !output
                    .lines()
                    .any(|l| l.starts_with("ok") || l.contains("FAIL"))
        }
        "cargo" | "cargo-crate" => {
            output.contains("unexpected argument '--no-tests")
                || output.contains("no such command")
                || ran_no_rust_test(output)
        }
        _ => false,
    }
}

/// True when every test count in the output is zero, from the test harness
/// (`running 0 tests`) or nextest (`0 tests run`).
pub(super) fn ran_no_rust_test(output: &str) -> bool {
    let counts: Vec<&str> = output
        .lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words[..] {
                ["running", n, "test" | "tests"] => Some(n),
                _ => words
                    .windows(3)
                    .find(|w| matches!(w[1], "test" | "tests") && w[2].starts_with("run:"))
                    .map(|w| w[0]),
            }
        })
        .collect();
    !counts.is_empty() && counts.iter().all(|n| *n == "0")
}

// ── Rust ────────────────────────────────────────────────────────────────

pub(super) struct Package {
    pub(super) name: String,
    /// The folder from the project's root; empty for a package at the root.
    pub(super) dir: String,
    /// Packages of this project it is built from.
    uses: Vec<String>,
    /// Integration tests: target name and file.
    tests: Vec<(String, String)>,
    has_doctests: bool,
}

/// The packages Cargo itself says are in this project.
fn packages(workspace: &Path) -> Option<Vec<Package>> {
    let mut cmd = nyx_core::proc_util::command("cargo");
    cmd.args([
        "metadata",
        "--no-deps",
        "--offline",
        "--format-version",
        "1",
    ])
    .current_dir(workspace);
    let raw = nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(20), 16 << 20)?;
    let meta: Value = serde_json::from_str(&raw).ok()?;
    let mut out = Vec::new();
    for pkg in meta.get("packages")?.as_array()? {
        let text = |key: &str| pkg.get(key).and_then(Value::as_str);
        // A member of the same Cargo workspace above this folder.
        let Some(manifest) = relative(workspace, text("manifest_path")?) else {
            continue;
        };
        let list = |key: &str| pkg.get(key).and_then(Value::as_array).into_iter().flatten();
        let is = |target: &Value, kind: &str| {
            target
                .get("kind")
                .and_then(Value::as_array)
                .is_some_and(|k| k.iter().any(|k| k.as_str() == Some(kind)))
        };
        out.push(Package {
            name: text("name")?.to_string(),
            dir: dir_of(&manifest).to_string(),
            uses: list("dependencies")
                .filter(|d| d.get("path").is_some_and(Value::is_string))
                .filter_map(|d| d.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect(),
            tests: list("targets")
                .filter(|t| is(t, "test"))
                .filter_map(|t| {
                    let file = relative(workspace, t.get("src_path")?.as_str()?)?;
                    Some((t.get("name")?.as_str()?.to_string(), file))
                })
                .collect(),
            has_doctests: list("targets")
                .any(|t| t.get("doctest").and_then(Value::as_bool) == Some(true)),
        });
    }
    (!out.is_empty()).then_some(out)
}

/// The folders of the packages Cargo builds from here.
pub(super) fn package_dirs(workspace: &Path) -> Option<Vec<String>> {
    Some(packages(workspace)?.into_iter().map(|p| p.dir).collect())
}

/// True when Cargo builds a single package here, so its tests are the suite.
pub(super) fn is_only_package(workspace: &Path) -> bool {
    packages(workspace).is_some_and(|all| all.len() == 1)
}

/// The packages that own `changed`, or `None` when an edit reaches them all.
fn owners<'a>(packages: &'a [Package], changed: &[String]) -> Option<Vec<&'a Package>> {
    let mut found: BTreeMap<&str, &Package> = BTreeMap::new();
    for path in changed {
        let kind = ext(path);
        if DOCS.contains(&kind.as_str()) {
            continue;
        }
        let owner = packages
            .iter()
            .filter(|p| p.dir.is_empty() || path.starts_with(&format!("{}/", p.dir)))
            .max_by_key(|p| p.dir.len());
        let foreign = kind != "rs" && OTHER_CODE.contains(&kind.as_str());
        match owner {
            // Edition, profiles, shared versions, toolchain: every package.
            _ if !path.contains('/') && kind != "rs" && !foreign => return None,
            _ if path.starts_with(".cargo/") => return None,
            Some(owner) if !(foreign && owner.dir.is_empty()) => {
                found.insert(&owner.name, owner);
            }
            _ if foreign => {}
            _ => return None,
        }
    }
    (!found.is_empty() && found.len() <= NAMED_MAX).then(|| found.into_values().collect())
}

fn package_args(packages: &[&Package]) -> String {
    packages.iter().fold(String::new(), |line, p| {
        format!("{line} -p {}", shell_single_arg(&p.name))
    })
}

/// `-p` arguments and folders for the packages `paths` belong to, for a lint
/// that needn't read the whole project.
pub(super) fn rust_packages(workspace: &Path, paths: &[String]) -> Option<(String, Vec<String>)> {
    let all = packages(workspace)?;
    let changed = relative_all(workspace, paths)?;
    let owners = owners(&all, &changed)?;
    let dirs = owners.iter().map(|p| p.dir.clone()).collect();
    let args = match &all[..] {
        [only] if only.dir.is_empty() => String::new(),
        _ => package_args(&owners),
    };
    Some((args, dirs))
}

fn rust(workspace: &Path, changed: &[String], full: &VerifyCommand) -> Option<Vec<EditCheck>> {
    let all = packages(workspace)?;
    let owners = owners(&all, changed)?;
    let which = package_args(&owners);
    let sources: Vec<&String> = changed.iter().filter(|p| ext(p) == "rs").collect();

    // Only integration test files changed: run those, nothing depends on them.
    let test_named = |path: &str| {
        owners
            .iter()
            .flat_map(|p| &p.tests)
            .find(|(_, file)| file == path)
            .map(|(name, _)| name.clone())
    };
    let only_code = changed
        .iter()
        .all(|p| ext(p) == "rs" || DOCS.contains(&ext(p).as_str()));
    if only_code
        && owners.len() == 1
        && let Some(names) = sources
            .iter()
            .map(|p| test_named(p))
            .collect::<Option<Vec<_>>>()
        && !names.is_empty()
    {
        let tests = names.iter().fold(String::new(), |line, name| {
            format!("{line} --test {}", shell_single_arg(name))
        });
        return Some(vec![EditCheck {
            command: check("cargo-crate", format!("cargo test{which}{tests}")),
            full: Some(full.clone()),
        }]);
    }
    if owners.len() == all.len() {
        return None;
    }

    // A project that configures nextest runs its tests with it.
    let nextest =
        workspace.join(".config/nextest.toml").is_file() && crate::repair::on_path("cargo-nextest");
    let command = if nextest {
        format!("cargo nextest run{which} --no-tests=pass")
    } else {
        format!("cargo test{which}")
    };
    let mut checks = vec![EditCheck {
        command: check("cargo-crate", command),
        full: Some(full.clone()),
    }];
    // nextest doesn't run the examples in doc comments, and one in any file can
    // use the code that changed.
    if nextest && owners.iter().any(|p| p.has_doctests) {
        checks.push(EditCheck::whole(check(
            "cargo-crate",
            format!("cargo test --doc{which}"),
        )));
    }
    // What is built on the changed packages, directly or through others, must
    // still compile.
    let mut reached: BTreeSet<&str> = owners.iter().map(|p| p.name.as_str()).collect();
    let mut users: Vec<&Package> = Vec::new();
    loop {
        let more: Vec<&Package> = all
            .iter()
            .filter(|p| !reached.contains(p.name.as_str()))
            .filter(|p| p.uses.iter().any(|u| reached.contains(u.as_str())))
            .collect();
        if more.is_empty() {
            break;
        }
        reached.extend(more.iter().map(|p| p.name.as_str()));
        users.extend(more);
    }
    if !users.is_empty() {
        let which = if users.len() > NAMED_MAX {
            " --workspace".to_string()
        } else {
            package_args(&users)
        };
        checks.push(EditCheck::whole(check(
            "cargo-dependents",
            format!("cargo check --tests{which}"),
        )));
    }
    Some(checks)
}

// ── Node ────────────────────────────────────────────────────────────────

pub(super) fn package_json(workspace: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(workspace.join("package.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// How this project starts a tool from `node_modules`.
fn node_exec(workspace: &Path) -> &'static str {
    if workspace.join("pnpm-lock.yaml").is_file() {
        "pnpm exec"
    } else if workspace.join("yarn.lock").is_file() {
        "yarn"
    } else {
        "npx"
    }
}

/// The options of a plain `vitest …` or `jest …` test script that a narrowed
/// run must keep, or `None` for a script that does anything else.
fn runner_options(words: &[&str], drop: &[&str], takes_value: &[&str]) -> Option<Vec<String>> {
    let mut keep = Vec::new();
    let mut i = 0;
    while let Some(&word) = words.get(i) {
        i += 1;
        let name = word.split('=').next().unwrap_or(word);
        if !word.starts_with('-') || name == "--" {
            return None;
        }
        if drop
            .iter()
            .any(|d| name == *d || name.starts_with(&format!("{d}.")))
        {
            continue;
        }
        keep.push(word.to_string());
        if !word.contains('=') && takes_value.contains(&name) {
            keep.push((*words.get(i)?).to_string());
            i += 1;
        } else if words.get(i).is_some_and(|next| !next.starts_with('-')) {
            // A value or a file filter: it can't be told which.
            return None;
        }
    }
    // These choose tests or move the root, which would fight the selection.
    const CHOOSES: [&str; 9] = [
        "--root",
        "-r",
        "--dir",
        "--changed",
        "--shard",
        "--exclude",
        "--rootDir",
        "--testPathPattern",
        "--selectProjects",
    ];
    let chooses = |k: &String| CHOOSES.contains(&k.split('=').next().unwrap_or(k));
    (!keep.iter().any(chooses)).then_some(keep)
}

fn node(workspace: &Path, changed: &[String]) -> Option<String> {
    let pkg = package_json(workspace)?;
    let scripts = pkg.get("scripts")?;
    // Only the package manager runs what comes before and after the tests.
    if scripts.get("pretest").is_some() || scripts.get("posttest").is_some() {
        return None;
    }
    let script = scripts.get("test")?.as_str()?;
    if script.contains(['&', '|', ';', '$', '<', '>', '(', '"', '\'', '`', '%']) {
        return None;
    }
    let mut files = Vec::new();
    for path in changed {
        let kind = ext(path);
        let name = file_name(path).to_ascii_lowercase();
        let kind = kind.as_str();
        if DOCS.contains(&kind) || (OTHER_CODE.contains(&kind) && !NODE.contains(&kind)) {
            continue;
        }
        // Configs and setup files reach every test.
        if name.contains(".config.") || name.contains("setup") {
            return None;
        }
        if !NODE.contains(&kind) && !NODE_ASSETS.contains(&kind) {
            return None;
        }
        // A deleted file can't be traced to the tests that imported it.
        let text = std::fs::read_to_string(workspace.join(path)).ok()?;
        if !e2e::is_spec(path, &text) {
            files.push(path);
        }
    }
    if files.is_empty() || files.len() > NAMED_MAX {
        return None;
    }
    let words: Vec<&str> = script.split_whitespace().collect();
    let exec = node_exec(workspace);
    let (runner, rest) = words.split_first()?;
    match *runner {
        "vitest" => {
            let rest = match rest.first() {
                Some(&("run" | "watch" | "dev")) => &rest[1..],
                _ => rest,
            };
            let keep = runner_options(
                rest,
                &["--coverage", "--run", "--watch", "-w", "--ui", "--open"],
                &[
                    "--config",
                    "-c",
                    "--project",
                    "--environment",
                    "--mode",
                    "--pool",
                    "--reporter",
                ],
            )?;
            // A coverage floor is for the whole suite, never for a part of it.
            Some(format!(
                "{exec} vitest related{} --run --coverage.enabled=false{}",
                args(&files),
                joined(&keep)
            ))
        }
        "jest" => {
            let keep = runner_options(
                rest,
                &["--coverage", "--watch", "--watchAll"],
                &["--config", "-c", "--env", "--maxWorkers"],
            )?;
            Some(format!(
                "{exec} jest --findRelatedTests{} --coverage=false{}",
                args(&files),
                joined(&keep)
            ))
        }
        _ => None,
    }
}

fn joined(options: &[String]) -> String {
    options.iter().fold(String::new(), |line, o| {
        format!("{line} {}", shell_single_arg(o))
    })
}

/// `tsc --noEmit` for a project that has its own TypeScript, unless its test
/// script already type-checks.
pub(super) fn type_check(workspace: &Path) -> Option<VerifyCommand> {
    if !workspace.join("tsconfig.json").is_file() {
        return None;
    }
    let pkg = package_json(workspace)?;
    let script = pkg
        .get("scripts")
        .and_then(|s| s.get("test"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if script
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|word| matches!(word, "tsc" | "vue-tsc" | "typecheck" | "type-check"))
    {
        return None;
    }
    // Without it, `npx tsc` downloads an unrelated package named `tsc`.
    let listed = ["dependencies", "devDependencies", "peerDependencies"]
        .iter()
        .any(|s| pkg.get(s).and_then(|d| d.get("typescript")).is_some());
    let bins = workspace.join("node_modules").join(".bin");
    if !listed && !bins.join("tsc").is_file() && !bins.join("tsc.cmd").is_file() {
        return None;
    }
    Some(tsc(workspace))
}

pub(super) fn tsc(workspace: &Path) -> VerifyCommand {
    check("tsc", format!("{} tsc --noEmit", node_exec(workspace)))
}

// ── Python ──────────────────────────────────────────────────────────────

fn is_py_test(path: &str) -> bool {
    let name = file_name(path);
    ext(path) == "py" && (name.starts_with("test_") || name.ends_with("_test.py"))
}

/// True when the project tells pytest to collect more than `is_py_test` knows.
fn collects_other_tests(workspace: &Path) -> bool {
    [
        "pytest.toml",
        ".pytest.toml",
        "pytest.ini",
        ".pytest.ini",
        "pyproject.toml",
        "tox.ini",
        "setup.cfg",
    ]
    .iter()
    .filter_map(|name| std::fs::read_to_string(workspace.join(name)).ok())
    .any(|text| text.contains("python_files") || text.contains("--doctest"))
}

fn python(workspace: &Path, changed: &[String]) -> Option<String> {
    if collects_other_tests(workspace) {
        return None;
    }
    let mut picked: BTreeSet<String> = BTreeSet::new();
    let mut modules: Vec<&String> = Vec::new();
    for path in changed {
        let kind = ext(path);
        if DOCS.contains(&kind.as_str()) || (kind != "py" && OTHER_CODE.contains(&kind.as_str())) {
            continue;
        }
        if kind != "py" || matches!(file_name(path), "conftest.py" | "__init__.py" | "setup.py") {
            return None;
        }
        if !workspace.join(path).is_file() {
            return None;
        }
        if is_py_test(path) {
            picked.insert(path.clone());
        } else {
            modules.push(path);
        }
    }
    if !modules.is_empty() {
        let mut sources: Vec<String> = files(workspace)?;
        sources.retain(|p| ext(p) == "py");
        let mut users: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        for file in &sources {
            let text = std::fs::read_to_string(workspace.join(file)).ok()?;
            for word in imported_words(&text) {
                users.entry(word).or_default().insert(file);
            }
            if is_py_test(file) {
                let name = file_name(file).trim_end_matches(".py");
                let subject = name
                    .strip_prefix("test_")
                    .or(name.strip_suffix("_test"))
                    .unwrap_or(name);
                users.entry(subject.to_string()).or_default().insert(file);
            }
        }
        for path in modules {
            let found = tests_reaching(path, &users)?;
            if found.is_empty() {
                return None;
            }
            picked.extend(found);
        }
        if sources.iter().filter(|p| is_py_test(p)).count() == picked.len() {
            return None;
        }
    }
    (!picked.is_empty() && picked.len() <= NAMED_MAX).then(|| format!("pytest -q{}", args(&picked)))
}

/// The tests that import `path`, directly or through other modules, or `None`
/// when it reaches a `conftest.py`, which every test loads.
fn tests_reaching(path: &str, users: &BTreeMap<String, BTreeSet<&str>>) -> Option<Vec<String>> {
    let mut seen: BTreeSet<&str> = BTreeSet::from([path]);
    let mut next = vec![path];
    let mut tests = Vec::new();
    while let Some(file) = next.pop() {
        if file_name(file) == "conftest.py" {
            return None;
        }
        if is_py_test(file) {
            tests.push(file.to_string());
        }
        // A package is imported by its folder's name.
        let module = match file_name(file) {
            "__init__.py" => file_name(dir_of(file)),
            name => name.trim_end_matches(".py"),
        };
        for user in users.get(module).into_iter().flatten() {
            if seen.insert(user) {
                next.push(user);
            }
        }
    }
    Some(tests)
}

/// Every name in a file's import statements, including those that go on over
/// several lines in brackets.
fn imported_words(text: &str) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let starts = line.starts_with("import ") || line.starts_with("from ");
        if !starts && !inside {
            continue;
        }
        words.extend(
            line.split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|w| !w.is_empty())
                .map(str::to_string),
        );
        inside = !line.contains(')') && (inside || line.contains('(')) || line.ends_with('\\');
    }
    words
}

// ── Go ──────────────────────────────────────────────────────────────────

/// The changed packages and every package built on them.
fn go(workspace: &Path, changed: &[String]) -> Option<String> {
    let go_mod = std::fs::read_to_string(workspace.join("go.mod")).ok()?;
    let module = go_mod
        .lines()
        .find_map(|l| l.trim().strip_prefix("module "))?
        .split_whitespace()
        .next()?
        .trim_matches(['"', '`'])
        .to_string();
    let files = files(workspace)?;
    // A folder with its own go.mod is another module.
    let nested: Vec<&str> = files
        .iter()
        .filter(|p| file_name(p) == "go.mod" && p.contains('/'))
        .map(|p| dir_of(p))
        .collect();
    let in_nested = |p: &str| nested.iter().any(|dir| p.starts_with(&format!("{dir}/")));
    let mut imported_by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut packages: BTreeSet<String> = BTreeSet::new();
    for file in files.iter().filter(|p| ext(p) == "go" && !in_nested(p)) {
        let dir = dir_of(file).to_string();
        packages.insert(dir.clone());
        let text = std::fs::read_to_string(workspace.join(file)).ok()?;
        // Go takes an import path in either kind of quotes.
        for (at, _) in text.match_indices(&module) {
            let Some(quote) = text[..at]
                .chars()
                .next_back()
                .filter(|c| matches!(c, '"' | '`'))
            else {
                continue;
            };
            let rest = text[at + module.len()..].split(quote).next().unwrap_or("");
            if rest.is_empty() || rest.starts_with('/') {
                imported_by
                    .entry(rest.trim_start_matches('/').to_string())
                    .or_default()
                    .insert(dir.clone());
            }
        }
    }
    let mut picked: BTreeSet<String> = BTreeSet::new();
    let mut next: Vec<String> = Vec::new();
    for path in changed {
        let kind = ext(path);
        if DOCS.contains(&kind.as_str()) || (kind != "go" && OTHER_CODE.contains(&kind.as_str())) {
            continue;
        }
        let dir = dir_of(path).to_string();
        if kind != "go" || in_nested(path) || !packages.contains(&dir) {
            return None;
        }
        // No other package can import a test file.
        if !path.ends_with("_test.go") {
            next.extend(imported_by.get(&dir).into_iter().flatten().cloned());
        }
        picked.insert(dir);
    }
    while let Some(dir) = next.pop() {
        if picked.insert(dir.clone()) {
            next.extend(imported_by.get(&dir).into_iter().flatten().cloned());
        }
    }
    if picked.is_empty() || picked.len() > NAMED_MAX || picked.len() == packages.len() {
        return None;
    }
    let dirs = picked.iter().map(|dir| match dir.as_str() {
        "" => ".".to_string(),
        dir => format!("./{dir}"),
    });
    Some(format!("go test{}", args(dirs)))
}

#[cfg(test)]
mod tests {
    use super::super::{detect_command, plan_edit_checks};
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        dir
    }

    fn plan(dir: &Path, paths: &[&str]) -> Vec<String> {
        let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
        plan_edit_checks(dir, &paths)
            .into_iter()
            .map(|c| c.command.command)
            .collect()
    }

    fn rust_project() -> tempfile::TempDir {
        let member = |name: &str, deps: &str| {
            format!("[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2021\"\n{deps}")
        };
        project(&[
            (
                "Cargo.toml",
                "[workspace]\nresolver=\"2\"\nmembers=[\"crates/*\",\"tool\"]\n",
            ),
            ("crates/alpha/Cargo.toml", &member("alpha", "")),
            ("crates/alpha/src/lib.rs", ""),
            ("crates/alpha/tests/api.rs", ""),
            ("crates/beta/Cargo.toml", &member("beta-core", "")),
            ("crates/beta/src/lib.rs", ""),
            (
                "tool/Cargo.toml",
                &member("tool", "[dependencies]\nalpha={path=\"../crates/alpha\"}\n"),
            ),
            ("tool/src/main.rs", "fn main() {}\n"),
        ])
    }

    #[test]
    fn rust_edits_test_their_packages_and_check_what_uses_them() {
        let dir = rust_project();
        let dir = dir.path();
        assert_eq!(
            plan(dir, &["crates/alpha/src/lib.rs"]),
            ["cargo test -p alpha", "cargo check --tests -p tool"]
        );
        // The package's name, not its folder's.
        assert_eq!(
            plan(dir, &["crates/beta/src/lib.rs", "README.md"]),
            ["cargo test -p beta-core"]
        );
        let absolute = dir.join("tool/src/main.rs");
        assert_eq!(
            plan(dir, &["crates/beta/src/lib.rs", absolute.to_str().unwrap()]),
            ["cargo test -p beta-core -p tool"]
        );
        assert_eq!(
            plan(dir, &["crates/alpha/tests/api.rs"]),
            ["cargo test -p alpha --test api"]
        );
    }

    #[test]
    fn rust_edits_fall_back_on_every_package() {
        let dir = rust_project();
        let dir = dir.path();
        let checks = plan_edit_checks(dir, &["crates/alpha/src/lib.rs".to_string()]);
        assert_eq!(checks[0].command.command, "cargo test -p alpha");
        assert_eq!(checks[0].full.as_ref().unwrap().command, "cargo test");
        // A shared file outside every package.
        assert_eq!(
            plan(dir, &["crates/alpha/src/lib.rs", "fixtures/prices.json"]),
            ["cargo test"]
        );
        // The name Cargo would read, without the comment after it.
        std::fs::write(
            dir.join("crates/beta/Cargo.toml"),
            "[package] # ours\nname = \"beta-core\" # the library\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert_eq!(
            detect_command(dir, &["crates/beta/src/lib.rs".to_string()])
                .unwrap()
                .command,
            "cargo test -p beta-core"
        );
    }

    #[test]
    fn rust_edits_check_what_uses_them_through_another_package() {
        let dir = rust_project();
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("crates/app/src")).unwrap();
        std::fs::write(dir.join("crates/app/src/lib.rs"), "").unwrap();
        std::fs::write(dir.join("tool/src/lib.rs"), "pub use alpha::*;\n").unwrap();
        std::fs::write(
            dir.join("crates/app/Cargo.toml"),
            "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n\
             [dependencies]\ntool={path=\"../../tool\"}\n",
        )
        .unwrap();
        assert_eq!(
            plan(dir, &["crates/alpha/src/lib.rs"]),
            ["cargo test -p alpha", "cargo check --tests -p tool -p app"]
        );
    }

    #[test]
    fn rust_edits_that_reach_everything_run_the_full_suite() {
        let dir = rust_project();
        let dir = dir.path();
        assert_eq!(
            plan(dir, &["crates/alpha/src/lib.rs", "Cargo.toml"]),
            ["cargo test"]
        );
        assert_eq!(
            plan(dir, &["crates/alpha/src/lib.rs", "../other/src/lib.rs"]),
            ["cargo test"]
        );
        assert_eq!(
            plan(
                dir,
                &[
                    "crates/alpha/src/lib.rs",
                    "crates/beta/src/lib.rs",
                    "tool/src/main.rs"
                ]
            ),
            ["cargo test"]
        );
    }

    #[test]
    fn vitest_and_jest_run_the_tests_related_to_the_edit() {
        let dir = project(&[
            (
                "package.json",
                r#"{"scripts":{"test":"vitest run --coverage --config vite.ui.ts"}}"#,
            ),
            ("src/app.ts", ""),
            ("src/my page.tsx", ""),
        ]);
        let dir = dir.path();
        assert_eq!(
            plan(dir, &["src/app.ts", "src/my page.tsx", "docs/a.md"]),
            ["npx vitest related src/app.ts 'src/my page.tsx' --run --coverage.enabled=false --config vite.ui.ts"]
        );
        std::fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"test":"jest --ci"}}"#,
        )
        .unwrap();
        assert_eq!(
            plan(dir, &["src/app.ts"]),
            ["pnpm exec jest --findRelatedTests src/app.ts --coverage=false --ci"]
        );
    }

    #[test]
    fn node_edits_it_cannot_trace_run_the_whole_test_script() {
        let dir = project(&[
            ("src/app.ts", ""),
            ("src/setupTests.ts", ""),
            ("vite.config.ts", ""),
        ]);
        let dir = dir.path();
        let script = |test: &str| {
            let pkg = serde_json::json!({"scripts": {"test": test}}).to_string();
            std::fs::write(dir.join("package.json"), pkg).unwrap();
        };
        script("vitest run");
        for path in [
            "src/deleted.ts",
            "src/setupTests.ts",
            "vite.config.ts",
            "package.json",
        ] {
            assert_eq!(plan(dir, &["src/app.ts", path]), ["npm test"], "{path}");
        }
        for test in [
            "tsc && vitest run",
            "vitest run src/unit",
            "vitest run --root packages/a",
            "NODE_ENV=test vitest run",
            "mocha",
        ] {
            script(test);
            assert_eq!(plan(dir, &["src/app.ts"]), ["npm test"], "{test}");
        }
        // npm runs these around the tests, a runner started alone doesn't.
        for hook in ["pretest", "posttest"] {
            let pkg = serde_json::json!({"scripts": {"test": "vitest run", hook: "node gen.js"}});
            std::fs::write(dir.join("package.json"), pkg.to_string()).unwrap();
            assert_eq!(plan(dir, &["src/app.ts"]), ["npm test"], "{hook}");
        }
    }

    #[test]
    fn pytest_gets_the_test_files_that_cover_the_module() {
        let dir = project(&[
            ("pyproject.toml", ""),
            ("app/cart.py", ""),
            ("app/tax.py", ""),
            ("app/lonely.py", ""),
            ("tests/test_cart.py", "from app import cart\n"),
            ("tests/test_flow.py", "from app.cart import total\n"),
            ("tests/test_tax.py", ""),
            ("tests/conftest.py", ""),
        ]);
        let dir = dir.path();
        assert_eq!(
            plan(dir, &["app/cart.py"]),
            ["pytest -q tests/test_cart.py tests/test_flow.py"]
        );
        assert_eq!(
            plan(dir, &["tests/test_tax.py"]),
            ["pytest -q tests/test_tax.py"]
        );
        for path in ["app/lonely.py", "tests/conftest.py", "app/gone.py"] {
            assert_eq!(plan(dir, &["app/cart.py", path]), ["pytest -q"], "{path}");
        }
    }

    #[test]
    fn pytest_follows_imports_through_other_modules() {
        let dir = project(&[
            ("pyproject.toml", ""),
            ("app/__init__.py", ""),
            ("app/tax.py", ""),
            ("app/cart.py", "from .tax import (\n    rate,\n)\n"),
            (
                "app/shop.py",
                "from . import (\n    cart,  # the basket\n)\n",
            ),
            ("app/log.py", ""),
            ("app/env.py", ""),
            ("tests/test_tax.py", "from app.tax import rate\n"),
            ("tests/test_checkout.py", "from app.shop import pay\n"),
            ("tests/test_log.py", ""),
            ("tests/test_env.py", ""),
            ("tests/conftest.py", "from app import env\n"),
        ]);
        let dir = dir.path();
        assert_eq!(
            plan(dir, &["app/tax.py"]),
            ["pytest -q tests/test_checkout.py tests/test_tax.py"]
        );
        assert_eq!(plan(dir, &["app/log.py"]), ["pytest -q tests/test_log.py"]);
        // Every test loads conftest.py, and so what it imports.
        assert_eq!(plan(dir, &["app/env.py"]), ["pytest -q"]);
        for config in [
            "python_files = test_*.py check_*.py",
            "addopts = --doctest-modules",
        ] {
            std::fs::write(dir.join("pytest.ini"), format!("[pytest]\n{config}\n")).unwrap();
            assert_eq!(plan(dir, &["app/tax.py"]), ["pytest -q"], "{config}");
        }
        std::fs::remove_file(dir.join("pytest.ini")).unwrap();
        // A package that passes the module on is imported by its own name.
        std::fs::write(dir.join("app/__init__.py"), "from .log import say\n").unwrap();
        assert_eq!(plan(dir, &["app/log.py"]), ["pytest -q"]);
    }

    #[test]
    fn go_tests_the_changed_packages_and_their_importers() {
        let dir = project(&[
            ("go.mod", "module example.com/m // the app\n\ngo 1.22\n"),
            (
                "main.go",
                "package main\nimport `example.com/m/api`\nvar q = '\"'\n",
            ),
            (
                "api/api.go",
                "package api\nimport (\n\t\"example.com/m/store\"\n)\n",
            ),
            ("store/store.go", "package store\n"),
            ("store/store_test.go", "package store\n"),
            ("other/other.go", "package other\n"),
        ]);
        let dir = dir.path();
        assert_eq!(plan(dir, &["store/store.go"]), ["go test . ./api ./store"]);
        assert_eq!(plan(dir, &["store/store_test.go"]), ["go test ./store"]);
        assert_eq!(
            plan(dir, &["store/store.go", "store/data.json"]),
            ["go test ./..."]
        );
        assert_eq!(plan(dir, &["gone/gone.go"]), ["go test ./..."]);
    }

    #[test]
    fn a_run_that_chose_no_test_is_not_a_pass() {
        let of = |kind| check(kind, String::new());
        assert!(chose_nothing(
            &of("npm-test"),
            "exit 0\nNo test files found, exiting with code 0"
        ));
        assert!(chose_nothing(
            &of("npm-test"),
            "No affected test files found, exiting with code 0"
        ));
        assert!(chose_nothing(
            &of("pytest"),
            "exit 5\nno tests ran in 0.01s"
        ));
        assert!(chose_nothing(
            &of("go-test"),
            "?   \texample.com/m/api\t[no test files]"
        ));
        assert!(!chose_nothing(
            &of("go-test"),
            "ok  \texample.com/m\t0.1s\n?   \texample.com/m/api\t[no test files]"
        ));
        let empty = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed";
        assert!(chose_nothing(&of("cargo-crate"), empty));
        assert!(!chose_nothing(
            &of("cargo-crate"),
            &format!("{empty}\n\nrunning 1 test\ntest works ... ok\n\n{empty}")
        ));
        assert!(chose_nothing(
            &of("cargo-crate"),
            "     Summary [   0.000s] 0 tests run: 0 passed, 0 skipped"
        ));
        assert!(!chose_nothing(
            &of("cargo-crate"),
            "     Summary [   0.010s] 10 tests run: 10 passed, 0 skipped"
        ));
        assert!(!chose_nothing(
            &of("cargo-crate"),
            "error[E0308]: mismatched"
        ));
        assert!(!chose_nothing(
            &of("npm-test"),
            "exit 1\nFAIL src/app.test.ts"
        ));
    }

    #[test]
    fn a_type_check_follows_the_tests_of_a_typescript_project() {
        let dir = project(&[
            (
                "package.json",
                r#"{"scripts":{"test":"vitest run"},"devDependencies":{"typescript":"^5"}}"#,
            ),
            ("tsconfig.json", "{}"),
            ("src/app.ts", ""),
        ]);
        let dir = dir.path();
        assert_eq!(
            plan(dir, &["src/app.ts"]),
            [
                "npx vitest related src/app.ts --run --coverage.enabled=false",
                "npx tsc --noEmit"
            ]
        );
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"test":"tsc --noEmit && vitest run"},"devDependencies":{"typescript":"^5"}}"#,
        )
        .unwrap();
        assert_eq!(plan(dir, &["src/app.ts"]), ["npm test"]);
        // No tests at all: the type check is what there is.
        for empty in [
            "",
            "true",
            "exit 0",
            "echo skip && exit 0",
            "echo \\\"none\\\"",
        ] {
            std::fs::write(
                dir.join("package.json"),
                format!(
                    r#"{{"scripts":{{"test":"{empty}"}},"devDependencies":{{"typescript":"^5"}}}}"#
                ),
            )
            .unwrap();
            assert_eq!(plan(dir, &["src/app.ts"]), ["npx tsc --noEmit"], "{empty}");
        }
        std::fs::remove_file(dir.join("tsconfig.json")).unwrap();
        assert!(detect_command(dir, &["src/app.ts".to_string()]).is_none());
    }
}
