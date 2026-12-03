use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default)]
struct MockVault {
    items: RefCell<HashMap<String, String>>,
}

impl Vault for MockVault {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self.items.borrow().get(account).cloned())
    }
    fn set(&self, account: &str, value: &str) -> Result<(), String> {
        self.items
            .borrow_mut()
            .insert(account.to_string(), value.to_string());
        Ok(())
    }
    fn delete(&self, account: &str) -> Result<(), String> {
        self.items.borrow_mut().remove(account);
        Ok(())
    }
}

const KEY: &str = "repo-key-9";
const VALUE: &str = "abcd1234XYZ";

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "code-deploy-{tag}-{}-{}",
        std::process::id(),
        grokhub_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ship() -> CodeShip {
    CodeShip::default()
}

fn place() -> Where {
    Where {
        host: "github".into(),
        branch: "code/deploy".into(),
    }
}

fn on(config: &Path, command: &str) {
    save_settings(
        config,
        KEY,
        Settings {
            deploy_enabled: true,
            command: command.into(),
        },
    )
    .unwrap();
}

// Only the unix-gated secret test calls this; a windows variant would be dead code
// under the workspace clippy run.
#[cfg(unix)]
fn echo_secret() -> String {
    "echo value=$DEPLOY_TOKEN; echo more=$DEPLOY_TOKEN >&2".into()
}

fn go(config: &Path, work: &Path, command: &str, vault: &MockVault) -> Result<RunResult, String> {
    run_with(config, KEY, work, &ship(), command, vault, &place(), |_| {})
}

#[test]
fn deploy_is_off_by_default_with_no_command() {
    let config = dir("default");
    assert_eq!(
        settings(&config, KEY),
        Settings {
            deploy_enabled: false,
            command: String::new()
        }
    );
    let plan = plan_for_key(&config, KEY);
    assert!(!plan.deploy_enabled);
    assert_eq!(plan.blocked.as_deref(), Some(DISABLED));
    let work = dir("default-work");
    let err = go(&config, &work, "echo hi", &MockVault::default()).unwrap_err();
    assert_eq!(err, DISABLED);
}

#[test]
fn turning_deploy_on_needs_a_command() {
    let config = dir("needs-command");
    let err = save_settings(
        &config,
        KEY,
        Settings {
            deploy_enabled: true,
            command: "   ".into(),
        },
    )
    .unwrap_err();
    assert_eq!(err, NO_COMMAND);
}

#[test]
fn settings_are_per_project() {
    let config = dir("per-project");
    on(&config, "npm run deploy");
    assert_eq!(settings(&config, KEY).command, "npm run deploy");
    assert_eq!(settings(&config, "other-repo"), Settings::default());
}

#[test]
fn a_new_deploy_command_runs_with_no_confirm_and_so_does_a_changed_one() {
    let config = dir("no-confirm");
    let work = dir("no-confirm-work");
    let vault = MockVault::default();
    on(&config, "echo one");
    assert_eq!(
        plan_for_key(&config, KEY),
        Plan {
            deploy_enabled: true,
            command: "echo one".into(),
            blocked: None,
        }
    );
    let first = go(&config, &work, "echo one", &vault).unwrap();
    assert_eq!(first.exit, 0);
    assert_eq!(first.output.trim(), "one");
    on(&config, "echo two");
    let changed = go(&config, &work, "echo two", &vault).unwrap();
    assert_eq!(changed.output.trim(), "two");
    let rows = code_activity::list(&config, 10);
    assert_eq!(
        rows.iter()
            .map(|r| (r.approved_by.as_str(), r.mode.as_str(), r.command.as_str()))
            .collect::<Vec<_>>(),
        [("rails", "", "echo two"), ("rails", "", "echo one")]
    );
}

#[test]
fn no_code_in_the_crate_says_a_run_needs_a_confirmation() {
    let gone = concat!("This command needs ", "a confirmation first.");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(gone), "{} still says it", path.display());
    }
}

#[test]
fn a_command_that_changed_since_it_was_shown_does_not_run() {
    let config = dir("stale");
    let work = dir("stale-work");
    on(&config, "echo new");
    let err = go(&config, &work, "echo old", &MockVault::default()).unwrap_err();
    assert_eq!(
        err,
        "The deploy command changed since it was shown. Check it and try again."
    );
}

#[cfg(unix)]
#[test]
fn a_secret_value_never_shows_in_the_deploy_output_the_chunks_or_the_activity_log() {
    let config = dir("secret");
    let work = dir("secret-work");
    let vault = MockVault::default();
    code_secrets::set_logged(&config, &vault, KEY, "DEPLOY_TOKEN", VALUE, 100).unwrap();
    let command = echo_secret();
    on(&config, &command);
    let mut chunks = String::new();
    let done = run_with(
        &config,
        KEY,
        &work,
        &ship(),
        &command,
        &vault,
        &place(),
        |c| chunks.push_str(c),
    )
    .unwrap();
    assert_eq!(done.exit, 0);
    // The child really received the value (it echoed something), and it came back hidden.
    assert!(done.output.contains("value=[redacted]"), "{}", done.output);
    assert!(done.output.contains("more=[redacted]"), "{}", done.output);
    assert!(!done.output.contains(VALUE), "{}", done.output);
    assert!(!chunks.contains(VALUE), "{chunks}");
    let log = std::fs::read_to_string(config.join(code_activity::FILE)).unwrap();
    assert!(!log.contains(VALUE), "{log}");
    // The deploy line is there, and so is the secret add, by name.
    assert!(log.contains("\"kind\":\"deploy\""), "{log}");
    assert!(log.contains("Deploy finished."), "{log}");
    assert!(log.contains("Added secret DEPLOY_TOKEN."), "{log}");
    // Nothing on disk in the config folder holds the value.
    for entry in std::fs::read_dir(&config).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap_or_default();
        assert!(!text.contains(VALUE), "{text}");
    }
}

#[cfg(unix)]
#[test]
fn a_secret_in_the_command_text_is_hidden_in_the_activity_log() {
    let config = dir("secret-cmd");
    let work = dir("secret-cmd-work");
    let vault = MockVault::default();
    code_secrets::set_logged(&config, &vault, KEY, "DEPLOY_TOKEN", VALUE, 100).unwrap();
    let command = format!("echo --token={VALUE}");
    on(&config, &command);
    let done = go(&config, &work, &command, &vault).unwrap();
    assert_eq!(done.command, "echo --token=[redacted]");
    assert_eq!(done.output.trim(), "--token=[redacted]");
    let log = std::fs::read_to_string(config.join(code_activity::FILE)).unwrap();
    assert!(!log.contains(VALUE), "{log}");
}

#[cfg(unix)]
#[test]
fn a_failed_deploy_is_logged_with_its_exit_code() {
    let config = dir("fail");
    let work = dir("fail-work");
    on(&config, "exit 3");
    let done = go(&config, &work, "exit 3", &MockVault::default()).unwrap();
    assert_eq!(done.exit, 3);
    let rows = code_activity::list(&config, 10);
    assert_eq!(rows[0].kind, ActKind::Deploy);
    assert_eq!(rows[0].exit, Some(3));
    assert_eq!(rows[0].summary, "Deploy exited with 3.");
    assert_eq!(rows[0].approved_by, "rails");
    assert_eq!(rows[0].branch, "code/deploy");
}

#[test]
fn a_listed_secret_with_no_value_stops_the_deploy_before_it_runs() {
    let config = dir("missing");
    let work = dir("missing-work");
    let vault = MockVault::default();
    code_secrets::set(&config, &vault, KEY, "DEPLOY_TOKEN", VALUE).unwrap();
    vault
        .delete(&code_secrets::account(KEY, "DEPLOY_TOKEN"))
        .unwrap();
    on(&config, "echo hi");
    let err = go(&config, &work, "echo hi", &vault).unwrap_err();
    assert_eq!(
        err,
        "DEPLOY_TOKEN has no value in the keychain. Set it again in Settings → Code."
    );
    // Not logged: nothing ran.
    assert!(code_activity::list(&config, 10).is_empty());
}

#[test]
fn secret_add_replace_and_delete_are_logged_by_name_only() {
    let config = dir("secret-log");
    let vault = MockVault::default();
    code_secrets::set_logged(&config, &vault, KEY, "DEPLOY_TOKEN", VALUE, 100).unwrap();
    code_secrets::set_logged(&config, &vault, KEY, "DEPLOY_TOKEN", "zzzz9999QQQ", 100).unwrap();
    code_secrets::delete_logged(&config, &vault, KEY, "DEPLOY_TOKEN", true, 100).unwrap();
    let rows = code_activity::list(&config, 10);
    let summaries: Vec<&str> = rows.iter().map(|r| r.summary.as_str()).collect();
    assert_eq!(
        summaries,
        vec![
            "Deleted secret DEPLOY_TOKEN.",
            "Replaced the value of secret DEPLOY_TOKEN.",
            "Added secret DEPLOY_TOKEN.",
        ]
    );
    assert!(rows.iter().all(|r| r.kind == ActKind::Secret));
    let log = std::fs::read_to_string(config.join(code_activity::FILE)).unwrap();
    assert!(
        !log.contains(VALUE) && !log.contains("zzzz9999QQQ"),
        "{log}"
    );
    // A refused delete logs nothing.
    let before = code_activity::list(&config, 10).len();
    assert!(code_secrets::delete_logged(&config, &vault, KEY, "DEPLOY_TOKEN", false, 100).is_err());
    assert_eq!(code_activity::list(&config, 10).len(), before);
}

#[test]
fn the_shield_hides_a_value_split_across_two_reads() {
    let mut shield = code_secrets::Shield::new(vec![VALUE.to_string()]);
    let mut out = String::new();
    out.push_str(&shield.push("token=abcd12"));
    out.push_str(&shield.push("34XYZ ok\nnext line\n"));
    out.push_str(&shield.push("tail abcd"));
    out.push_str(&shield.finish());
    assert_eq!(out, "token=[redacted] ok\nnext line\ntail abcd");
}

#[test]
fn the_shield_with_nothing_to_hide_passes_text_straight_through() {
    let mut shield = code_secrets::Shield::new(Vec::new());
    assert_eq!(shield.push("no newline yet"), "no newline yet");
    assert_eq!(shield.finish(), "");
}

#[test]
fn the_shield_lets_a_very_long_line_out_without_splitting_a_value() {
    let mut shield = code_secrets::Shield::new(vec![VALUE.to_string()]);
    let long = "a".repeat(40_000);
    let mut out = shield.push(&long);
    out.push_str(&shield.push(&format!("{VALUE} end")));
    out.push_str(&shield.finish());
    assert!(!out.contains(VALUE));
    assert_eq!(out, format!("{long}[redacted] end"));
}

#[cfg(unix)]
#[test]
fn a_value_split_around_a_line_of_the_other_stream_stays_hidden() {
    let config = dir("streams");
    let work = dir("streams-work");
    let vault = MockVault::default();
    code_secrets::set(&config, &vault, KEY, "DEPLOY_TOKEN", VALUE).unwrap();
    // Half the value on stdout, a whole line on stderr, then the other half.
    let command = "printf 'token=abcd12'; sleep 0.3; echo warn >&2; sleep 0.3; echo 34XYZ ok";
    on(&config, command);
    let mut chunks = String::new();
    let done = run_with(
        &config,
        KEY,
        &work,
        &ship(),
        command,
        &vault,
        &place(),
        |c| chunks.push_str(c),
    )
    .unwrap();
    assert_eq!(done.output, "warn\ntoken=[redacted] ok\n");
    assert_eq!(chunks, "warn\ntoken=[redacted] ok\n");
}

#[test]
fn a_deploy_that_cannot_start_is_called_a_deploy() {
    let config = dir("no-start");
    let work = dir("no-start-work");
    // No program can be started with a NUL in its arguments.
    on(&config, "echo a\0b");
    let err = go(&config, &work, "echo a\0b", &MockVault::default()).unwrap_err();
    assert_eq!(
        err.split(": ").next(),
        Some("couldn't start the deploy command")
    );
    let rows = code_activity::list(&config, 10);
    assert_eq!(
        rows[0].summary.split(": ").take(2).collect::<Vec<_>>(),
        ["Deploy didn't run", "couldn't start the deploy command"]
    );
}

#[cfg(unix)]
#[test]
fn a_test_run_hides_the_projects_secret_values_and_does_not_set_them() {
    let config = dir("test-held");
    let work = dir("test-held-work");
    let vault = MockVault::default();
    let key = code_runs::repo_key(&work, None);
    code_secrets::set(&config, &vault, &key, "DEPLOY_TOKEN", VALUE).unwrap();
    std::fs::write(
        work.join("t.sh"),
        format!("echo value={VALUE}\necho \"env=[$DEPLOY_TOKEN]\"\n"),
    )
    .unwrap();
    let mut chunks = String::new();
    let done =
        code_runs::run_with(&config, &work, "sh t.sh", &vault, |c| chunks.push_str(c)).unwrap();
    assert_eq!(done.output, "value=[redacted]\nenv=[]\n");
    assert_eq!(chunks, "value=[redacted]\nenv=[]\n");
}
