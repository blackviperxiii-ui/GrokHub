//! Project chat test runs and the deploy runner they share. Nothing asks: a run
//! starts on the click. The last test command run in a project is kept, so
//! the Tests box offers it again and the Tasks panel's checks name it.

use crate::secrets::{Keychain, Loaded, Shield, Vault};
use nyx_core::model_download::sha256_hex;
use nyx_core::proc_util::hide_windows_console;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

/// The on-disk store, in the app config folder.
pub const FILE: &str = "code-runs.json";
/// The most output one run keeps (and sends to the log pane).
pub const OUTPUT_CAP: usize = 256 * 1024;
/// Event the shell window listens to for log chunks while a run is in progress.
pub const RUN_EVENT: &str = "code-run";

/// What kind of command this entry is for. Deploy uses the same store in 5b.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Test,
    Deploy,
}

impl Kind {
    /// The word for this kind of command in an error sentence.
    fn word(self) -> &'static str {
        match self {
            Kind::Test => "test",
            Kind::Deploy => "deploy",
        }
    }
}

/// What project chat shows before a test run: the command to use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub command: String,
    /// The test command last run in this project, if any.
    pub remembered: Option<String>,
}

/// A finished run, with output already redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub command: String,
    pub exit: i32,
    pub output: String,
    pub cut: bool,
    /// A test run only: the run changed a file of the project, so it does
    /// not count as a run of the change that is there now.
    pub changed_files: bool,
}

/// The last test run that left the project's files as it found them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub repo_key: String,
    pub command: String,
    pub exit: i32,
    /// The working folder's tree id (`nyx_agent::ship_tree`) before and
    /// after the run.
    pub tree: String,
    pub at_ms: u64,
}

/// A chunk of redacted output (or the end of the run) for the log pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunChunk {
    pub text: String,
    pub done: bool,
    pub exit: Option<i32>,
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Store {
    #[serde(default)]
    entries: Vec<Entry>,
    /// One row for each project.
    #[serde(default)]
    last: Vec<LastRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    repo_key: String,
    kind: Kind,
    command: String,
}

/// The process id of the one test run or deploy in progress, if any.
static CURRENT: Mutex<Option<u32>> = Mutex::new(None);
const BUSY: &str = "A run is already in progress.";

/// A stable id for a project: sha256 of `remote + newline + repo root`, or
/// just the root when there is no remote. The raw URL and path are not stored.
pub fn repo_key(root: &Path, remote: Option<&str>) -> String {
    let root = root
        .canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/");
    let input = match remote.map(str::trim).filter(|s| !s.is_empty()) {
        Some(remote) => format!("{remote}\n{root}"),
        None => root,
    };
    sha256_hex(input.as_bytes())
}

/// The default test command for this folder, or empty if we can't tell.
pub fn detect_test_command(dir: &Path) -> String {
    nyx_agent::edit_verify::plan_verification(dir, &[])
        .map(|plan| plan.command)
        .unwrap_or_default()
}

fn remembered_command(store: &Store, kind: Kind, repo_key: &str) -> Option<String> {
    store
        .entries
        .iter()
        .find(|e| e.kind == kind && e.repo_key == repo_key)
        .map(|e| e.command.clone())
}

/// Keep `command` as the one last run for this project and kind.
pub fn remember(
    config_dir: &Path,
    kind: Kind,
    repo_key: &str,
    command: &str,
) -> Result<(), String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("Set a command first.".into());
    }
    let mut store = load(config_dir)?;
    store
        .entries
        .retain(|e| !(e.kind == kind && e.repo_key == repo_key));
    store.entries.push(Entry {
        repo_key: repo_key.to_string(),
        kind,
        command: command.to_string(),
    });
    save(config_dir, &store)
}

/// The command remembered for this project and kind, if any.
pub fn remembered(config_dir: &Path, kind: Kind, repo_key: &str) -> Result<Option<String>, String> {
    Ok(remembered_command(&load(config_dir)?, kind, repo_key))
}

fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

fn load(config_dir: &Path) -> Result<Store, String> {
    let file = path(config_dir);
    let raw = match std::fs::read_to_string(&file) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str(&raw).map_err(|e| format!("corrupt {}: {e}", file.display()))
}

fn save(config_dir: &Path, store: &Store) -> Result<(), String> {
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = config_dir.join(format!("{FILE}.{}.{seq}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, raw) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&tmp, path(config_dir)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

pub(crate) fn project_key(workspace: &Path) -> String {
    repo_key(workspace, crate::repo::origin_url(workspace).as_deref())
}

/// The command the Tests section should show.
pub fn plan(config_dir: &Path, workspace: &Path, command: Option<&str>) -> Result<Plan, String> {
    let key = project_key(workspace);
    let store = load(config_dir)?;
    let remembered = remembered_command(&store, Kind::Test, &key);
    let command = command
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| remembered.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| detect_test_command(workspace));
    Ok(Plan {
        remembered,
        command,
    })
}

/// Chat Test uses the same planner as automatic edit verification. An explicit
/// command wins; a remembered command is used when the planner finds none.
pub fn plan_chat(
    config_dir: &Path,
    workspace: &Path,
    command: Option<&str>,
    conversation_id: Option<&str>,
) -> Result<Plan, String> {
    let mut result = plan(config_dir, workspace, command)?;
    if command.is_none_or(|c| c.trim().is_empty())
        && let Some(shared) = nyx_agent::edit_verify::chat_test_plan(conversation_id, workspace)
    {
        result.command = shared.command;
    }
    Ok(result)
}

/// Run the test command in the workspace, with no confirm, and keep it as
/// the project's test command.
///
/// Output is redacted before `on_chunk` sees it and before it is stored in the
/// result: the usual token patterns, and the project's secret values from the
/// keychain (a test run never has them in its environment, but the project
/// may print them itself).
pub fn run(
    config_dir: &Path,
    workspace: &Path,
    command: &str,
    on_chunk: impl FnMut(&str),
) -> Result<RunResult, String> {
    run_with(config_dir, workspace, command, &Keychain, on_chunk)
}

/// [`run`], with the project's secret values read from `vault`.
pub fn run_with(
    config_dir: &Path,
    workspace: &Path,
    command: &str,
    vault: &dyn Vault,
    mut on_chunk: impl FnMut(&str),
) -> Result<RunResult, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("Set a test command first.".into());
    }
    let key = project_key(workspace);
    if remembered_command(&load(config_dir)?, Kind::Test, &key).as_deref() != Some(command) {
        remember(config_dir, Kind::Test, &key, command)?;
    }
    let held = crate::secrets::held_values(config_dir, vault, &key);
    // A folder with no repository, or one whose tree cannot be read, runs
    // its tests as before and leaves no record.
    let before = nyx_agent::ship_tree::tree_id(workspace).ok();
    let mut done = exec(workspace, command, Kind::Test, &held, None, &mut on_chunk)?;
    if let Some(before) = before {
        let after = nyx_agent::ship_tree::tree_id(workspace);
        let unchanged = after.as_ref() == Ok(&before);
        done.changed_files = after.is_ok() && !unchanged;
        let last = unchanged.then(|| LastRun {
            repo_key: key.clone(),
            command: done.command.clone(),
            exit: done.exit,
            tree: before,
            at_ms: nyx_core::now_ms(),
        });
        // A record that cannot be saved is a run that does not count.
        let _ = set_last(config_dir, &key, last);
    }
    Ok(done)
}

/// Keeps `last` as the project's last test run, or forgets the one kept.
fn set_last(config_dir: &Path, repo_key: &str, last: Option<LastRun>) -> Result<(), String> {
    let mut store = load(config_dir)?;
    let before = store.last.len();
    store.last.retain(|row| row.repo_key != repo_key);
    if last.is_none() && store.last.len() == before {
        return Ok(());
    }
    store.last.extend(last);
    save(config_dir, &store)
}

/// The last test run, in the project with this key, that left its files as
/// it found them.
pub fn last_run(config_dir: &Path, repo_key: &str) -> Option<LastRun> {
    load(config_dir)
        .ok()?
        .last
        .into_iter()
        .find(|row| row.repo_key == repo_key)
}

/// Run `command` in the workspace through the shell, as a test run or a
/// deploy. Each of `held` is hidden from the output. With `env`, the
/// project's secrets are also set in the child's environment.
pub(crate) fn exec(
    workspace: &Path,
    command: &str,
    kind: Kind,
    held: &[String],
    env: Option<&Loaded>,
    on_chunk: &mut impl FnMut(&str),
) -> Result<RunResult, String> {
    if !workspace.is_dir() {
        return Err("The workspace folder isn't there.".into());
    }
    // A plain file named as the command would get the Windows "Select an app"
    // chooser from cmd; say so instead of starting it.
    if cfg!(windows) {
        if let Some(why) = nyx_core::open_guard::cmd_refusal(
            command,
            workspace,
            &nyx_core::open_guard::has_program,
        ) {
            return Err(why);
        }
    }
    // Held from the check until the child's id is stored, so two calls at the
    // same moment can never both start.
    let mut current = CURRENT.lock().map_err(|e| e.to_string())?;
    if current.is_some() {
        return Err(BUSY.into());
    }

    #[cfg(windows)]
    let mut c = {
        let mut c = nyx_core::proc_util::command("cmd");
        c.args(["/C", command]);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = nyx_core::proc_util::command("sh");
        c.args(["-c", command]);
        c
    };
    c.current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TERM", "dumb")
        .env("GIT_TERMINAL_PROMPT", "0");
    // The child leads its own process group, so [`stop`] reaches everything
    // the command started.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    if let Some(secrets) = env {
        secrets.inject(&mut c);
    }
    hide_windows_console(&mut c);
    let mut child = c
        .spawn()
        .map_err(|e| format!("couldn't start the {} command: {e}", kind.word()))?;
    let pid = child.id();
    *current = Some(pid);
    drop(current);
    // Frees the runner however this function leaves, a panic included.
    let _running = Running(pid);

    let (tx, rx) = std::sync::mpsc::channel::<(usize, Vec<u8>)>();
    if let Some(out) = child.stdout.take() {
        spawn_pump(0, out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        spawn_pump(1, err, tx.clone());
    }
    drop(tx);

    let mut output = String::new();
    let mut cut = false;
    let mut keep = |chunk: String| {
        if chunk.is_empty() {
            return;
        }
        // Once a chunk hasn't fit, the output has ended: a later, shorter
        // chunk is not kept or sent, even if the cut left a byte or two free.
        if cut || output.len() >= OUTPUT_CAP {
            cut = true;
            return;
        }
        cut |= push_capped(&mut output, &chunk, OUTPUT_CAP);
        on_chunk(&chunk);
    };
    // One shield for each stream: a line on one never lands inside a
    // half-written line of the other and splits a value there.
    let mut shields = [Shield::new(held.to_vec()), Shield::new(held.to_vec())];
    for (stream, buf) in rx {
        keep(shields[stream].push_bytes(&buf));
    }
    for shield in &mut shields {
        keep(shield.finish());
    }
    let exit = match child.wait() {
        Ok(st) => st.code().unwrap_or(-1),
        Err(e) => return Err(format!("the {} command did not finish: {e}", kind.word())),
    };
    Ok(RunResult {
        command: command.to_string(),
        exit,
        output,
        cut,
        changed_files: false,
    })
}

/// True while a test run or deploy is in progress.
pub fn running() -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Stop the test run or deploy in progress, and everything it started. False
/// when nothing is running. The stopped run ends by itself, with exit -1.
pub fn stop() -> bool {
    let pid = *CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    match pid {
        Some(pid) => kill_tree(pid),
        None => false,
    }
}

/// Kill the run's whole process group: its shell and what the shell started.
#[cfg(unix)]
fn kill_tree(pid: u32) -> bool {
    nyx_core::proc_util::command("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
}

/// Kill the run's shell and every process under it.
#[cfg(not(unix))]
fn kill_tree(pid: u32) -> bool {
    let mut c = nyx_core::proc_util::command("taskkill");
    c.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_windows_console(&mut c);
    c.status().is_ok_and(|st| st.success())
}

/// Send what `pipe` gives, read by read, marked with its `stream` number.
fn spawn_pump<R: Read + Send + 'static>(
    stream: usize,
    mut pipe: R,
    tx: std::sync::mpsc::Sender<(usize, Vec<u8>)>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((stream, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

/// Adds as much of `chunk` as fits under `cap` bytes, ending on a whole
/// character. True when some of it was left out.
fn push_capped(output: &mut String, chunk: &str, cap: usize) -> bool {
    let mut room = cap.saturating_sub(output.len()).min(chunk.len());
    while !chunk.is_char_boundary(room) {
        room -= 1;
    }
    output.push_str(&chunk[..room]);
    room < chunk.len()
}

/// The run in progress; dropping it lets the next run start.
struct Running(u32);

impl Drop for Running {
    fn drop(&mut self) {
        clear_current(self.0);
    }
}

fn clear_current(pid: u32) {
    if let Ok(mut current) = CURRENT.lock() {
        if *current == Some(pid) {
            *current = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn output_cap_ends_on_a_whole_character() {
        // The euro sign is three bytes; a cap of 8 falls inside the third one.
        let mut out = String::from("ab");
        assert!(push_capped(&mut out, "\u{20ac}\u{20ac}\u{20ac}", 8));
        assert_eq!(out, "ab\u{20ac}\u{20ac}");
        let mut out = String::from("ab");
        assert!(!push_capped(&mut out, "cd", 8));
        assert_eq!(out, "abcd");
        let mut full = String::from("abcdefgh");
        assert!(push_capped(&mut full, "i", 8));
        assert_eq!(full, "abcdefgh");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-code-runs-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn remember_keeps_one_command_for_each_project_and_kind() {
        let config = temp_dir("remember");
        assert_eq!(remembered(&config, Kind::Test, "repo-a").unwrap(), None);
        remember(&config, Kind::Test, "repo-a", "  cargo test  ").unwrap();
        assert_eq!(
            remembered(&config, Kind::Test, "repo-a")
                .unwrap()
                .as_deref(),
            Some("cargo test")
        );
        remember(&config, Kind::Test, "repo-a", "cargo test -- --ignored").unwrap();
        assert_eq!(
            remembered(&config, Kind::Test, "repo-a")
                .unwrap()
                .as_deref(),
            Some("cargo test -- --ignored")
        );
        remember(&config, Kind::Deploy, "repo-a", "npm run deploy").unwrap();
        assert_eq!(
            remembered(&config, Kind::Test, "repo-a")
                .unwrap()
                .as_deref(),
            Some("cargo test -- --ignored")
        );
        assert_eq!(remembered(&config, Kind::Test, "repo-b").unwrap(), None);
        assert_eq!(
            remember(&config, Kind::Test, "repo-a", "   "),
            Err("Set a command first.".to_string())
        );
    }

    #[test]
    fn detect_cargo_toml_is_cargo_test() {
        let dir = temp_dir("cargo");
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        assert_eq!(detect_test_command(&dir), "cargo test");
    }

    #[test]
    fn detect_package_json_with_pnpm_lock_is_pnpm_test() {
        let dir = temp_dir("pnpm");
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"test":"vitest run"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("pnpm-lock.yaml"), "lockfileVersion: 9\n").unwrap();
        assert_eq!(detect_test_command(&dir), "pnpm test");
    }

    #[test]
    fn detect_package_json_without_a_test_script_is_empty() {
        let dir = temp_dir("npm-empty");
        std::fs::write(dir.join("package.json"), r#"{"name":"demo"}"#).unwrap();
        assert_eq!(detect_test_command(&dir), "");
    }

    #[test]
    fn chat_plan_uses_shared_planner_and_falls_back_to_remembered_command() {
        let config = temp_dir("chat-plan-config");
        let work = temp_dir("chat-plan-work");
        let key = project_key(&work);
        remember(&config, Kind::Test, &key, "sh custom-check.sh").unwrap();

        assert_eq!(
            plan_chat(&config, &work, None, Some("conv"))
                .unwrap()
                .command,
            "sh custom-check.sh"
        );

        std::fs::write(work.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
        let shared = plan_chat(&config, &work, None, Some("conv")).unwrap();
        assert_eq!(shared.command, "pytest -q");
        assert_eq!(shared.remembered.as_deref(), Some("sh custom-check.sh"));
        assert_eq!(
            plan(&config, &work, None).unwrap().command,
            "sh custom-check.sh"
        );
        assert_eq!(
            plan_chat(&config, &work, Some("pytest tests/one.py"), Some("conv"))
                .unwrap()
                .command,
            "pytest tests/one.py"
        );
    }

    #[test]
    fn detect_go_mod_is_go_test() {
        let dir = temp_dir("go");
        std::fs::write(dir.join("go.mod"), "module example.com/demo\n").unwrap();
        assert_eq!(detect_test_command(&dir), "go test ./...");
    }

    #[test]
    fn repo_key_is_the_sha256_of_the_remote_and_normalized_root() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-code-runs-rkey-{}-missing",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!dir.exists());
        let norm = dir.to_string_lossy().replace('\\', "/");
        let input = format!("https://github.com/ex/app.git\n{norm}");
        let expected = sha256_hex(input.as_bytes());
        assert_eq!(
            repo_key(&dir, Some("https://github.com/ex/app.git")),
            expected
        );
        assert_eq!(expected.len(), 64);
        assert_ne!(repo_key(&dir, None), expected);
    }

    #[test]
    fn a_new_command_runs_on_the_first_click_and_is_offered_next_time() {
        let config = temp_dir("gate");
        let work = temp_dir("gate-work");
        let out = run(&config, &work, "echo already-ok", |_| {}).unwrap();
        assert_eq!(out.command, "echo already-ok");
        assert_eq!(out.exit, 0);
        assert!(out.output.contains("already-ok"), "{}", out.output);
        let next = plan(&config, &work, None).unwrap();
        assert_eq!(next.command, "echo already-ok");
        assert_eq!(next.remembered.as_deref(), Some("echo already-ok"));
        let changed = run(&config, &work, "echo changed", |_| {}).unwrap();
        assert_eq!(changed.exit, 0);
        assert_eq!(
            plan(&config, &work, None).unwrap().remembered.as_deref(),
            Some("echo changed")
        );
    }

    #[test]
    fn run_redacts_a_github_token_in_the_output() {
        let config = temp_dir("redact");
        let work = temp_dir("redact-work");
        // A token-shaped value the shared redactor is known to scrub.
        let token = "ghp_abcdefghijklmnopqrstuv";
        #[cfg(windows)]
        let command = format!("echo token={token}");
        #[cfg(not(windows))]
        let command = format!("printf 'token={token}\\n'");
        let mut chunks = String::new();
        let out = run(&config, &work, &command, |c| chunks.push_str(c)).unwrap();
        assert!(!out.output.contains(token), "{}", out.output);
        assert!(!chunks.contains(token), "{chunks}");
        assert!(
            out.output.contains("token=[redacted]") || out.output.contains("[redacted]"),
            "{}",
            out.output
        );
    }

    /// A plain file named as the command never reaches cmd (which would
    /// hand it to the Windows chooser), and nothing is held while refusing.
    #[cfg(windows)]
    #[test]
    fn a_plain_file_named_as_the_command_is_refused_before_cmd_starts() {
        let work = temp_dir("plain-file-work");
        std::fs::write(work.join("check_test"), b"").unwrap();
        let refused = exec(
            &work,
            "check_test",
            Kind::Test,
            &[],
            None,
            &mut |_: &str| {},
        );
        assert_eq!(
            refused.err().as_deref(),
            Some("'check_test' is a file with no program to open it; read it with Get-Content or delete it instead.")
        );
        assert!(
            work.join("check_test").is_file(),
            "the file is left to read or delete"
        );
    }

    #[test]
    fn running_is_true_only_while_a_run_is_going() {
        let work = temp_dir("running-work");
        assert!(!running());
        let mut during = Vec::new();
        let run = exec(&work, "echo one", Kind::Test, &[], None, &mut |_: &str| {
            during.push(running())
        })
        .unwrap();
        assert_eq!(run.exit, 0);
        assert!(!during.is_empty(), "the run printed a line");
        assert!(during.iter().all(|on| *on), "{during:?}");
        assert!(!running());
    }

    #[test]
    fn a_second_run_starts_once_the_first_has_ended() {
        let work = temp_dir("twice-work");
        let one = exec(&work, "echo one", Kind::Test, &[], None, &mut |_: &str| {}).unwrap();
        assert_eq!(one.exit, 0);
        assert_eq!(one.output.lines().collect::<Vec<_>>(), ["one"]);
        assert_eq!(*CURRENT.lock().unwrap(), None);
        let two = exec(&work, "echo two", Kind::Test, &[], None, &mut |_: &str| {}).unwrap();
        assert_eq!(two.exit, 0);
        assert_eq!(two.output.lines().collect::<Vec<_>>(), ["two"]);
        assert_eq!(*CURRENT.lock().unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_kept_or_sent_after_the_output_cap_cuts() {
        let work = temp_dir("cap-work");
        // 87,381 three-byte lines leave one byte of room under the cap, so
        // the euro sign is the chunk that doesn't fit. The command prints its
        // last two bytes only once that chunk has been sent on.
        let command = "yes ab | head -c 262143; printf '\\342\\202\\254'; \
            i=0; while [ ! -e sent ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done; \
            printf zz";
        let mark = work.join("sent");
        let mut sent = String::new();
        let out = exec(&work, command, Kind::Test, &[], None, &mut |chunk: &str| {
            sent.push_str(chunk);
            if chunk.contains(['\u{20ac}', '\u{fffd}']) {
                std::fs::write(&mark, "").unwrap();
            }
        })
        .unwrap();
        assert_eq!(out.exit, 0);
        assert!(out.cut);
        assert_eq!(out.output.len(), 262_143);
        assert!(out.output.ends_with("ab\nab\n"));
        assert!(!sent.contains('z'), "a chunk was sent after the cut");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_that_falls_across_two_reads_is_hidden_whole() {
        let config = temp_dir("split");
        let work = temp_dir("split-work");
        // The shell writes 8192 bytes, then the rest: the cut lands 13
        // characters into the key.
        let key = concat!("ghp_abcdefghijklm", "nopqrstuvwxyz0123456789");
        std::fs::write(
            work.join("t.sh"),
            format!("printf '%s key=%s end\\n' \"$(head -c 8170 /dev/zero | tr '\\0' a)\" {key}\n"),
        )
        .unwrap();
        let mut chunks = String::new();
        let out = run(&config, &work, "sh t.sh", |c| chunks.push_str(c)).unwrap();
        let expected = format!("{} key=[redacted] end\n", "a".repeat(8170));
        assert_eq!(out.output, expected);
        assert_eq!(chunks, expected);
    }

    #[cfg(unix)]
    #[test]
    fn a_character_that_falls_across_two_reads_stays_whole() {
        let config = temp_dir("utf8");
        let work = temp_dir("utf8-work");
        // 8191 bytes, then a three-byte euro sign across byte 8192.
        std::fs::write(
            work.join("t.sh"),
            "printf '%s\\342\\202\\254\\n' \"$(head -c 8191 /dev/zero | tr '\\0' a)\"\n",
        )
        .unwrap();
        let out = run(&config, &work, "sh t.sh", |_| {}).unwrap();
        assert_eq!(out.output, format!("{}\u{20ac}\n", "a".repeat(8191)));
    }

    #[cfg(unix)]
    #[test]
    fn two_runs_started_together_never_both_run() {
        let work = temp_dir("pair-work");
        for round in 0..20 {
            let gate = std::sync::Barrier::new(2);
            let results: Vec<Result<RunResult, String>> = std::thread::scope(|s| {
                let both: Vec<_> = (0..2)
                    .map(|_| {
                        s.spawn(|| {
                            gate.wait();
                            exec(
                                &work,
                                "sleep 0.3; echo x",
                                Kind::Test,
                                &[],
                                None,
                                &mut |_: &str| {},
                            )
                        })
                    })
                    .collect();
                both.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let ran = results
                .iter()
                .filter(|r| r.as_ref().is_ok_and(|done| done.output == "x\n"))
                .count();
            let refused = results
                .iter()
                .filter(|r| r.as_ref().err().map(String::as_str) == Some(BUSY))
                .count();
            assert_eq!((ran, refused), (1, 1), "round {round}: {results:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_ends_a_run_and_everything_it_started() {
        let work = temp_dir("stop-work");
        // Nothing is running yet.
        assert!(!stop());
        let up = std::sync::atomic::AtomicBool::new(false);
        let started = std::time::Instant::now();
        let (stopped, result) = std::thread::scope(|s| {
            // The background sleep holds the output open after the shell is
            // gone, so the run ends early only if that sleep is killed too.
            let run = s.spawn(|| {
                exec(
                    &work,
                    "sleep 8 & echo up; sleep 8",
                    Kind::Test,
                    &[],
                    None,
                    &mut |chunk: &str| {
                        if chunk.contains("up") {
                            up.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    },
                )
            });
            while !up.load(std::sync::atomic::Ordering::SeqCst) && !run.is_finished() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            (stop(), run.join().unwrap())
        });
        assert!(stopped);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "the run went on for {:?}",
            started.elapsed()
        );
        let done = result.unwrap();
        assert_eq!((done.exit, done.output.as_str()), (-1, "up\n"));
        assert_eq!(*CURRENT.lock().unwrap(), None);
        // A new run starts at once, and there is nothing left to stop.
        let next = exec(&work, "echo next", Kind::Test, &[], None, &mut |_: &str| {}).unwrap();
        assert_eq!(next.output, "next\n");
        assert!(!stop());
    }

    /// A repository in a new folder with one commit that holds `README`.
    fn repo_dir(name: &str) -> PathBuf {
        let dir = temp_dir(name);
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "safe.directory=*", "-c", "commit.gpgsign=false"])
                .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
        };
        git(&["init"]);
        std::fs::write(dir.join("README"), "hi\n").unwrap();
        git(&["add", "README"]);
        git(&["commit", "-m", "init"]);
        dir
    }

    #[test]
    fn a_test_run_that_leaves_the_files_alone_is_kept_as_the_last_run() {
        let config = temp_dir("last");
        let work = repo_dir("last-work");
        assert_eq!(last_run(&config, &project_key(&work)), None);
        let done = run(&config, &work, "exit 3", |_| {}).unwrap();
        assert_eq!((done.exit, done.changed_files), (3, false));
        let last = last_run(&config, &project_key(&work)).expect("a last run");
        assert!(last.at_ms > 0);
        assert_eq!(
            last,
            LastRun {
                repo_key: project_key(&work),
                command: "exit 3".into(),
                exit: 3,
                // The tree that holds only README with "hi".
                tree: "31418df53795275a494630ee06a6ad6abbf0989e".into(),
                at_ms: last.at_ms,
            }
        );
        // The next run takes its place; another project's row is its own.
        let other = repo_dir("last-other");
        run(&config, &other, "echo ok", |_| {}).unwrap();
        run(&config, &work, "echo ok", |_| {}).unwrap();
        let last = last_run(&config, &project_key(&work)).expect("a last run");
        assert_eq!((last.command.as_str(), last.exit), ("echo ok", 0));
        assert_eq!(
            last_run(&config, &project_key(&other)).map(|row| row.repo_key),
            Some(project_key(&other))
        );
        // The remembered command is still in the same file.
        assert_eq!(
            remembered(&config, Kind::Test, &project_key(&work)).unwrap(),
            Some("echo ok".to_string())
        );
    }

    #[test]
    fn a_test_run_that_changes_a_file_is_not_kept_and_says_so() {
        let config = temp_dir("changed-files");
        let work = repo_dir("changed-files-work");
        run(&config, &work, "echo ok", |_| {}).unwrap();
        assert!(last_run(&config, &project_key(&work)).is_some());
        let done = run(&config, &work, "echo made> made.txt", |_| {}).unwrap();
        assert_eq!((done.exit, done.changed_files), (0, true));
        // The earlier run is forgotten too: it was of the same files, and
        // this run of them did not end clean.
        assert_eq!(last_run(&config, &project_key(&work)), None);
    }

    #[test]
    fn tests_in_a_folder_with_no_repository_run_and_leave_no_record() {
        let config = temp_dir("no-repo");
        let work = temp_dir("no-repo-work");
        let done = run(&config, &work, "echo ok", |_| {}).unwrap();
        assert_eq!(
            (done.exit, done.output.trim(), done.changed_files),
            (0, "ok", false)
        );
        assert_eq!(last_run(&config, &project_key(&work)), None);
    }

    #[test]
    fn empty_command_is_refused() {
        let config = temp_dir("empty");
        let work = temp_dir("empty-work");
        assert_eq!(
            run(&config, &work, "   ", |_| {}).unwrap_err(),
            "Set a test command first."
        );
    }

    #[test]
    fn corrupt_runs_json_is_preserved_and_errors() {
        let config = temp_dir("corrupt-runs");
        let work = temp_dir("corrupt-runs-work");
        let file = path(&config);
        std::fs::write(&file, "{broken").unwrap();
        assert!(plan(&config, &work, None).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{broken");
    }
}
