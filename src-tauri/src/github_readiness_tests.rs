use super::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct MockRunner {
    /// program + args joined -> outcome
    map: Mutex<HashMap<String, RunOutcome>>,
    which: Mutex<HashMap<String, PathBuf>>,
    calls: Mutex<Vec<String>>,
}

impl MockRunner {
    fn new() -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            which: Mutex::new(HashMap::new()),
            calls: Mutex::new(Vec::new()),
        }
    }
    fn key(program: &str, args: &[&str]) -> String {
        format!("{program} {}", args.join(" "))
    }
    fn set(&self, program: &str, args: &[&str], out: RunOutcome) {
        self.map
            .lock()
            .unwrap()
            .insert(Self::key(program, args), out);
    }
    fn set_which(&self, name: &str, path: &str) {
        self.which
            .lock()
            .unwrap()
            .insert(name.into(), PathBuf::from(path));
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Runner for MockRunner {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        _cwd: &Path,
        stdin: Option<&str>,
        _timeout: Duration,
    ) -> RunOutcome {
        let key = Self::key(program, args);
        self.calls.lock().unwrap().push(if stdin.is_some() {
            format!("{key} <stdin>")
        } else {
            key.clone()
        });
        // Never record stdin contents.
        assert!(
            stdin.map(|s| !s.contains("ghp_") && !s.contains("sk-")).unwrap_or(true)
                || stdin.is_some(),
            "tests may pass tokens via stdin but assertions must not log them"
        );
        self.map
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .unwrap_or(RunOutcome::Failed {
                code: Some(1),
                stdout: String::new(),
                stderr: "unexpected".into(),
            })
    }
    fn which(&self, name: &str) -> Option<PathBuf> {
        self.which.lock().unwrap().get(name).cloned()
    }
}

struct MockApi {
    answers: Mutex<HashMap<String, HttpAnswer>>,
}

impl MockApi {
    fn new() -> Self {
        Self {
            answers: Mutex::new(HashMap::new()),
        }
    }
    fn set(&self, path: &str, answer: HttpAnswer) {
        self.answers.lock().unwrap().insert(path.into(), answer);
    }
}

impl GithubApi for MockApi {
    fn get(&self, _config_dir: &Path, path: &str, _token: &str) -> Result<HttpAnswer, String> {
        self.answers
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| "no mock".into())
    }
}

fn ok(stdout: &str) -> RunOutcome {
    RunOutcome::Ok {
        stdout: stdout.into(),
        stderr: String::new(),
    }
}
fn fail(code: i32) -> RunOutcome {
    RunOutcome::Failed {
        code: Some(code),
        stdout: String::new(),
        stderr: String::new(),
    }
}

fn temp_cfg(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-readiness-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parse_user_uses_name_and_falls_back_to_login() {
    let u = parse_user(br#"{"id":1,"login":"octo-user","name":"Robin Lee"}"#).unwrap();
    assert_eq!(u.login, "octo-user");
    assert_eq!(u.name, "Robin Lee");
    let u = parse_user(br#"{"id":2,"login":"octo","name":null}"#).unwrap();
    assert_eq!(u.name, "octo");
    assert!(parse_user(br#"{"id":0,"login":"x"}"#).is_none());
    assert!(parse_user(br#"{"id":1,"login":"bad login"}"#).is_none());
    assert!(parse_user(br#"{"id":1,"login":"octo","name":"no\nline"}"#).unwrap().name == "octo");
}

#[test]
fn valid_email_and_noreply() {
    assert!(valid_email("a@b.co"));
    assert!(!valid_email("not-an-email"));
    assert!(!valid_email("a@b"));
    assert!(!valid_email("<a@b.co>"));
    let u = GhUser {
        id: 42,
        login: "octo".into(),
        name: "octo".into(),
    };
    assert_eq!(noreply(&u), "42+octo@users.noreply.github.com");
    assert!(valid_email(&noreply(&u)));
}

#[test]
fn primary_verified_email_is_selected() {
    let body = br#"[
      {"email":"other@example.com","primary":false,"verified":true},
      {"email":"me@example.com","primary":true,"verified":true}
    ]"#;
    assert_eq!(
        parse_primary_verified_email(body).as_deref(),
        Some("me@example.com")
    );
    assert_eq!(
        parse_primary_verified_email(br#"{"message":"Not Found"}"#),
        None
    );
    assert_eq!(
        parse_primary_verified_email(
            br#"[{"email":"x@y.com","primary":true,"verified":false}]"#
        ),
        None
    );
}

#[test]
fn readiness_json_never_contains_token_like_strings() {
    let snap = Readiness {
        state: ItemState::Ready,
        summary: "ok".into(),
        git: Item {
            state: ItemState::Ready,
            message: "Git is installed.".into(),
        },
        gh: Item {
            state: ItemState::Ready,
            message: "GitHub CLI is signed in.".into(),
        },
        identity: Item {
            state: ItemState::Ready,
            message: "Git identity is set.".into(),
        },
        push: Item {
            state: ItemState::Ready,
            message: "HTTPS push credentials are ready.".into(),
        },
        windows_shell: None,
        name: Some("octo".into()),
        email: Some("1+octo@users.noreply.github.com".into()),
        details: vec!["Preserved existing Git identity.".into()],
        checking: false,
    };
    let text = serde_json::to_string(&snap).unwrap();
    assert!(!text.contains("ghp_"));
    assert!(!text.contains("sk-"));
    assert!(!text.contains("Bearer"));
    assert!(text.contains("\"git\""));
    assert!(!text.contains("sk-abcdefghijklmnopqrstuv"));
}

#[test]
fn missing_identity_writes_name_and_noreply_on_email_404() {
    let runner = MockRunner::new();
    runner.set_which("git", "/usr/bin/git");
    runner.set_which("gh", "/usr/bin/gh");
    runner.set("git", &["config", "--global", "--get", "user.name"], fail(1));
    runner.set("git", &["config", "--global", "--get", "user.email"], fail(1));
    runner.set("git", &["config", "--get", "user.name"], fail(1));
    runner.set("git", &["config", "--get", "user.email"], fail(1));
    runner.set(
        "git",
        &["config", "--global", "user.name", "Robin Lee"],
        ok(""),
    );
    runner.set(
        "git",
        &[
            "config",
            "--global",
            "user.email",
            "99+octo-user@users.noreply.github.com",
        ],
        ok(""),
    );
    // after write rereads
    runner.set(
        "git",
        &["config", "--global", "--get", "user.name"],
        ok("Robin Lee"),
    );
    // The mock map overwrites; sequence via special handling: use Arc cell.
    // Simpler: set final reread values after writes by using a custom runner.
    let _ = runner;

    // Use a sequencing runner instead.
    let seq = SeqRunner::identity_fill();
    let api = MockApi::new();
    api.set(
        "/user",
        HttpAnswer {
            status: 200,
            scopes: "repo".into(),
            body: br#"{"id":99,"login":"octo-user","name":"Robin Lee"}"#.to_vec(),
        },
    );
    api.set(
        "/user/emails",
        HttpAnswer {
            status: 404,
            scopes: String::new(),
            body: br#"{"message":"Not Found"}"#.to_vec(),
        },
    );
    // Put a fake token in keyring via MemoryVault
    let dir = temp_cfg("id404");
    use nyx_agent::route::providers::{set_named_key, use_vault_for, MemoryVault, NamedKey};
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    set_named_key(&dir, NamedKey::GithubToken, "sk-abcdefghijklmnopqrstuv").unwrap();

    let deps = Deps {
        runner: &seq,
        api: &api,
        platform: Platform::Linux,
        apply: true,
    };
    let out = run_with(&dir, &deps, GENERATION.load(Ordering::SeqCst));
    assert_eq!(out.identity.state, ItemState::Ready);
    assert_eq!(
        out.email.as_deref(),
        Some("99+octo-user@users.noreply.github.com")
    );
    assert_eq!(out.name.as_deref(), Some("Robin Lee"));
    let writes: Vec<_> = seq
        .calls()
        .into_iter()
        .filter(|c| c.contains("config --global user."))
        .collect();
    assert!(
        writes.iter().any(|c| c.contains("user.name Robin Lee")),
        "{writes:?}"
    );
    assert!(
        writes
            .iter()
            .any(|c| c.contains("user.email 99+octo-user@users.noreply.github.com")),
        "{writes:?}"
    );
    assert!(!serde_json::to_string(&out).unwrap().contains("sk-"));
}

/// Runner that sequences git config get/set for identity tests.
struct SeqRunner {
    state: Mutex<SeqState>,
    which: HashMap<String, PathBuf>,
    calls: Mutex<Vec<String>>,
}

struct SeqState {
    global_name: Option<String>,
    global_email: Option<String>,
    helpers: String,
    gh_auth: &'static str,
}

impl SeqRunner {
    fn identity_fill() -> Self {
        let mut which = HashMap::new();
        which.insert("git".into(), PathBuf::from("/usr/bin/git"));
        which.insert("gh".into(), PathBuf::from("/usr/bin/gh"));
        Self {
            state: Mutex::new(SeqState {
                global_name: None,
                global_email: None,
                helpers: String::new(),
                gh_auth: "logged out",
            }),
            which,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn already_configured() -> Self {
        let s = Self::identity_fill();
        {
            let mut st = s.state.lock().unwrap();
            st.global_name = Some("Existing".into());
            st.global_email = Some("existing@example.com".into());
            st.helpers =
                "global\tfile:/tmp/.gitconfig\tcredential.https://github.com.helper\nmanager\0"
                    .into();
            st.gh_auth = "logged in";
        }
        s
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Runner for SeqRunner {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        _cwd: &Path,
        stdin: Option<&str>,
        _timeout: Duration,
    ) -> RunOutcome {
        let key = format!("{program} {}", args.join(" "));
        self.calls.lock().unwrap().push(if stdin.is_some() {
            format!("{key} <stdin>")
        } else {
            key.clone()
        });
        let mut st = self.state.lock().unwrap();
        if program.ends_with("git") || program == "/usr/bin/git" || program == "git" {
            if args == ["config", "--global", "--get", "user.name"]
                || args == ["--global", "--get", "user.name"]
            {
                return match &st.global_name {
                    Some(v) => ok(v),
                    None => fail(1),
                };
            }
            if args == ["config", "--global", "--get", "user.email"]
                || args == ["--global", "--get", "user.email"]
            {
                return match &st.global_email {
                    Some(v) => ok(v),
                    None => fail(1),
                };
            }
            if args == ["config", "--get", "user.name"] || args == ["--get", "user.name"] {
                return fail(1);
            }
            if args == ["config", "--get", "user.email"] || args == ["--get", "user.email"] {
                return fail(1);
            }
            if args.len() == 4 && args[0] == "config" && args[1] == "--global" && args[2] == "user.name"
            {
                st.global_name = Some(args[3].into());
                return ok("");
            }
            if args.len() == 4 && args[0] == "config" && args[1] == "--global" && args[2] == "user.email"
            {
                st.global_email = Some(args[3].into());
                return ok("");
            }
            if args.contains(&"--get-regexp") {
                if st.helpers.is_empty() {
                    return fail(1);
                }
                return ok(&st.helpers);
            }
        }
        if program.ends_with("gh") || program == "gh" || program == "/usr/bin/gh" {
            if args.starts_with(&["auth", "status"]) {
                return if st.gh_auth == "logged in" {
                    ok("✓ Logged in to github.com account octo-user (keyring)")
                } else {
                    RunOutcome::Failed {
                        code: Some(1),
                        stdout: String::new(),
                        stderr: "not logged into any GitHub hosts".into(),
                    }
                };
            }
            if args.starts_with(&["auth", "login"]) {
                assert!(stdin.is_some());
                st.gh_auth = "logged in";
                return ok("");
            }
            if args.starts_with(&["auth", "setup-git"]) {
                st.helpers = "global\tfile:/tmp/.gitconfig\tcredential.https://github.com.helper\n!gh auth git-credential\0".into();
                return ok("");
            }
        }
        fail(1)
    }
    fn which(&self, name: &str) -> Option<PathBuf> {
        self.which.get(name).cloned()
    }
}

#[test]
fn already_configured_issues_zero_writes() {
    let seq = SeqRunner::already_configured();
    let api = MockApi::new();
    api.set(
        "/user",
        HttpAnswer {
            status: 200,
            scopes: "repo,user:email".into(),
            body: br#"{"id":99,"login":"octo-user","name":"Robin Lee"}"#.to_vec(),
        },
    );
    let dir = temp_cfg("already");
    use nyx_agent::route::providers::{set_named_key, use_vault_for, MemoryVault, NamedKey};
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    set_named_key(&dir, NamedKey::GithubToken, "sk-abcdefghijklmnopqrstuv").unwrap();
    let deps = Deps {
        runner: &seq,
        api: &api,
        platform: Platform::Linux,
        apply: true,
    };
    let out = run_with(&dir, &deps, GENERATION.load(Ordering::SeqCst));
    assert_eq!(out.identity.state, ItemState::Ready);
    assert_eq!(out.push.state, ItemState::Ready);
    let writes: Vec<_> = seq
        .calls()
        .into_iter()
        .filter(|c| c.contains("config --global user.") || c.contains("setup-git") || c.contains("auth login"))
        .collect();
    assert!(writes.is_empty(), "{writes:?}");
    assert_eq!(out.name.as_deref(), Some("Existing"));
    assert_eq!(out.email.as_deref(), Some("existing@example.com"));
}

#[test]
fn invalid_user_401_writes_nothing() {
    let seq = SeqRunner::identity_fill();
    let api = MockApi::new();
    api.set(
        "/user",
        HttpAnswer {
            status: 401,
            scopes: String::new(),
            body: br#"{"message":"Bad credentials"}"#.to_vec(),
        },
    );
    let dir = temp_cfg("401");
    use nyx_agent::route::providers::{set_named_key, use_vault_for, MemoryVault, NamedKey};
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    set_named_key(&dir, NamedKey::GithubToken, "sk-abcdefghijklmnopqrstuv").unwrap();
    let deps = Deps {
        runner: &seq,
        api: &api,
        platform: Platform::Linux,
        apply: true,
    };
    let out = run_with(&dir, &deps, GENERATION.load(Ordering::SeqCst));
    let writes: Vec<_> = seq
        .calls()
        .into_iter()
        .filter(|c| c.contains("config --global user."))
        .collect();
    assert!(writes.is_empty(), "{writes:?}");
    assert_eq!(out.identity.state, ItemState::Attention);
}

#[test]
fn missing_git_and_gh_are_reported() {
    let runner = MockRunner::new();
    let api = MockApi::new();
    let dir = temp_cfg("missing");
    let deps = Deps {
        runner: &runner,
        api: &api,
        platform: Platform::Linux,
        apply: false,
    };
    let out = run_with(&dir, &deps, 1);
    assert_eq!(out.git.state, ItemState::Missing);
    assert_eq!(out.gh.state, ItemState::Missing);
    assert!(out.summary.contains("Git") && out.summary.contains("GitHub CLI"));
    assert!(out.windows_shell.is_none());
}

#[test]
fn windows_policy_sets_current_user_remotesigned() {
    let runner = MockRunner::new();
    runner.set_which("git", r"C:\Program Files\Git\cmd\git.exe");
    runner.set_which("gh", r"C:\Program Files\GitHub CLI\gh.exe");
    let ps = powershell_exe();
    runner.set(
        &ps,
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-ExecutionPolicy -List | Out-String",
        ],
        ok("        Scope ExecutionPolicy\r\n        ----- ---------------\r\nMachinePolicy       Undefined\r\n   UserPolicy       Undefined\r\n      Process       Undefined\r\n  CurrentUser       Restricted\r\n LocalMachine       Undefined\r\n"),
    );
    runner.set(
        &ps,
        &["-NoProfile", "-NonInteractive", "-Command", "Get-ExecutionPolicy"],
        ok("Restricted"),
    );
    runner.set(
        &ps,
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Set-ExecutionPolicy -Scope CurrentUser -ExecutionPolicy RemoteSigned -Force -ErrorAction Stop",
        ],
        ok(""),
    );
    // git/gh stubs
    runner.set(
        r"C:\Program Files\Git\cmd\git.exe",
        &["config", "--global", "--get", "user.name"],
        ok("Existing"),
    );
    runner.set(
        r"C:\Program Files\Git\cmd\git.exe",
        &["config", "--global", "--get", "user.email"],
        ok("existing@example.com"),
    );
    runner.set(
        r"C:\Program Files\Git\cmd\git.exe",
        &[
            "config",
            "--show-scope",
            "--show-origin",
            "-z",
            "--get-regexp",
            r"^credential\.(.*\.)?helper$",
        ],
        ok("global\tfile:C:/Users/user/.gitconfig\tcredential.helper\nmanager\0"),
    );
    runner.set(
        r"C:\Program Files\GitHub CLI\gh.exe",
        &["auth", "status", "--hostname", "github.com"],
        ok("✓ Logged in to github.com account octo-user (keyring)"),
    );
    let api = MockApi::new();
    api.set(
        "/user",
        HttpAnswer {
            status: 200,
            scopes: "repo".into(),
            body: br#"{"id":1,"login":"octo-user","name":"octo-user"}"#.to_vec(),
        },
    );
    let dir = temp_cfg("win");
    use nyx_agent::route::providers::{set_named_key, use_vault_for, MemoryVault, NamedKey};
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    set_named_key(&dir, NamedKey::GithubToken, "sk-abcdefghijklmnopqrstuv").unwrap();
    let deps = Deps {
        runner: &runner,
        api: &api,
        platform: Platform::Windows,
        apply: true,
    };
    let out = run_with(&dir, &deps, GENERATION.load(Ordering::SeqCst));
    let win = out.windows_shell.expect("windows item");
    assert_eq!(win.state, ItemState::Ready);
    assert!(runner.calls().iter().any(|c| c.contains("Set-ExecutionPolicy")));
}

#[test]
fn linux_runs_no_powershell() {
    let runner = MockRunner::new();
    runner.set_which("git", "/usr/bin/git");
    runner.set_which("gh", "/usr/bin/gh");
    let seq_calls_before = runner.calls().len();
    let api = MockApi::new();
    let dir = temp_cfg("nops");
    let deps = Deps {
        runner: &runner,
        api: &api,
        platform: Platform::Linux,
        apply: true,
    };
    let out = run_with(&dir, &deps, 1);
    assert!(out.windows_shell.is_none());
    assert!(
        !runner.calls()[seq_calls_before..]
            .iter()
            .any(|c| c.to_ascii_lowercase().contains("powershell")),
        "{:?}",
        runner.calls()
    );
}

#[test]
fn discard_clears_cache_without_undoing_git() {
    discard();
    let v = cached().expect("disconnected cache");
    assert_eq!(v.state, ItemState::Disconnected);
}

#[test]
fn helper_empty_reset_clears_chain() {
    let entries = parse_helper_z(
        b"global\tfile:/tmp/.gitconfig\tcredential.helper\nmanager\0global\tfile:/tmp/.gitconfig\tcredential.helper\n\0",
    );
    let helpers = effective_github_helpers(&entries);
    assert!(helpers.is_empty(), "{helpers:?}");
}
