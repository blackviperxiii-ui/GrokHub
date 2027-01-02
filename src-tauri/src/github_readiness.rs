//! Local Git readiness after connecting GitHub: fill missing identity,
//! wire HTTPS push credentials through gh, and (on Windows) set a per-user
//! PowerShell execution policy when scripts are blocked. Never overwrites
//! existing git identity or credential helpers. Never returns credentials.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use nyx_agent::harness as hx;
use nyx_agent::route::providers::{named_key, NamedKey};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

pub const CHANGED_EVENT: &str = "github-readiness://changed";

const API: &str = "https://api.github.com";
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
const NET_TIMEOUT: Duration = Duration::from_secs(20);
const ANSWER_CAP: u64 = 2 * 1024 * 1024;
const TOKEN: NamedKey = NamedKey::GithubToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemState {
    Disconnected,
    Checking,
    Ready,
    Attention,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub state: ItemState,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Readiness {
    pub state: ItemState,
    pub summary: String,
    pub git: Item,
    pub gh: Item,
    pub identity: Item,
    pub push: Item,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_shell: Option<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub details: Vec<String>,
    pub checking: bool,
}

impl Readiness {
    fn disconnected() -> Self {
        Self {
            state: ItemState::Disconnected,
            summary: "Connect GitHub to prepare Git on this computer.".into(),
            git: Item {
                state: ItemState::Disconnected,
                message: "Not checked yet.".into(),
            },
            gh: Item {
                state: ItemState::Disconnected,
                message: "Not checked yet.".into(),
            },
            identity: Item {
                state: ItemState::Disconnected,
                message: "Not checked yet.".into(),
            },
            push: Item {
                state: ItemState::Disconnected,
                message: "Not checked yet.".into(),
            },
            windows_shell: None,
            name: None,
            email: None,
            details: Vec::new(),
            checking: false,
        }
    }

    fn checking_snap() -> Self {
        let mut s = Self::disconnected();
        s.state = ItemState::Checking;
        s.summary = "Checking Git readiness…".into();
        s.checking = true;
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Mac,
    Linux,
}

impl Platform {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone)]
pub enum RunOutcome {
    Ok { stdout: String, stderr: String },
    Failed { code: Option<i32>, stdout: String, stderr: String },
    Missing,
    Timeout,
}

pub trait Runner: Send + Sync {
    fn run(&self, program: &str, args: &[&str], cwd: &Path, stdin: Option<&str>, timeout: Duration) -> RunOutcome;
    fn which(&self, name: &str) -> Option<PathBuf>;
}

pub struct RealRunner;

impl Runner for RealRunner {
    fn run(&self, program: &str, args: &[&str], cwd: &Path, stdin: Option<&str>, timeout: Duration) -> RunOutcome {
        let mut cmd = if program == "git" {
            let mut c = nyx_core::git_cmd::git();
            c.args(args);
            c
        } else {
            let mut c = nyx_core::proc_util::command(program);
            c.args(args);
            c
        };
        cmd.current_dir(cwd);
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env("GH_PROMPT_DISABLED", "1");
        cmd.env("GCM_INTERACTIVE", "never");
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        if let Some(input) = stdin {
            // Token login: write once then close.
            match cmd.spawn() {
                Ok(mut child) => {
                    if let Some(mut w) = child.stdin.take() {
                        use std::io::Write;
                        let _ = w.write_all(input.as_bytes());
                        let _ = w.write_all(b"\n");
                    }
                    // Reuse capture by waiting with a manual timeout via capture-like path.
                    let start = std::time::Instant::now();
                    loop {
                        match child.try_wait() {
                            Ok(Some(status)) => {
                                let mut stdout = String::new();
                                let mut stderr = String::new();
                                if let Some(mut out) = child.stdout.take() {
                                    let mut buf = Vec::new();
                                    let _ = (&mut out).take(ANSWER_CAP).read_to_end(&mut buf);
                                    stdout = String::from_utf8_lossy(&buf).into_owned();
                                }
                                if let Some(mut err) = child.stderr.take() {
                                    let mut buf = Vec::new();
                                    let _ = (&mut err).take(ANSWER_CAP).read_to_end(&mut buf);
                                    stderr = String::from_utf8_lossy(&buf).into_owned();
                                }
                                return if status.success() {
                                    RunOutcome::Ok { stdout, stderr }
                                } else {
                                    RunOutcome::Failed {
                                        code: status.code(),
                                        stdout,
                                        stderr,
                                    }
                                };
                            }
                            Ok(None) if start.elapsed() < timeout => {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            _ => {
                                let _ = child.kill();
                                return RunOutcome::Timeout;
                            }
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => RunOutcome::Missing,
                Err(_) => RunOutcome::Missing,
            }
        } else {
            match nyx_core::proc_util::capture_within(&mut cmd, timeout, ANSWER_CAP) {
                Some(cap) if cap.success => RunOutcome::Ok {
                    stdout: cap.stdout,
                    stderr: cap.stderr,
                },
                Some(cap) => RunOutcome::Failed {
                    code: cap.code,
                    stdout: cap.stdout,
                    stderr: cap.stderr,
                },
                None => {
                    // Distinguish missing vs timeout without an unbounded .output() call.
                    let mut probe = nyx_core::proc_util::command(program);
                    probe.arg("--version");
                    if nyx_core::proc_util::output_within(&mut probe, Duration::from_secs(2), 1024)
                        .is_some()
                        || Path::new(program).is_file()
                        || discover_tool(program, Platform::current()).is_some()
                    {
                        RunOutcome::Timeout
                    } else {
                        RunOutcome::Missing
                    }
                }
            }
        }
    }

    fn which(&self, name: &str) -> Option<PathBuf> {
        discover_tool(name, Platform::current())
    }
}

#[derive(Debug, Clone)]
pub struct HttpAnswer {
    pub status: u16,
    pub scopes: String,
    pub body: Vec<u8>,
}

pub trait GithubApi: Send + Sync {
    fn get(&self, config_dir: &Path, path: &str, token: &str) -> Result<HttpAnswer, String>;
}

pub struct RealGithubApi {
    pub base: String,
    pub public_only: bool,
}

impl Default for RealGithubApi {
    fn default() -> Self {
        Self {
            base: API.into(),
            public_only: true,
        }
    }
}

impl GithubApi for RealGithubApi {
    fn get(&self, config_dir: &Path, path: &str, token: &str) -> Result<HttpAnswer, String> {
        nyx_core::offline::refuse()?;
        let url = format!("{}{path}", self.base.trim_end_matches('/'));
        hx::guard_quiet(config_dir, &hx::EgressReq::new(&url, &[]))?;
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            overall: Some(NET_TIMEOUT),
            redirects: 0,
            public_only: self.public_only,
            ..Default::default()
        });
        let resp = agent
            .get(&url)
            .header("authorization", &format!("Bearer {token}"))
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
            .header("user-agent", nyx_agent::USER_AGENT)
            .call()
            .map_err(|err| match err {
                nyx_core::http::Error::Status { code, .. } => format!("GitHub answered {code}."),
                nyx_core::http::Error::Transport { .. } => "Couldn't reach GitHub.".into(),
            })?;
        let status = resp.status();
        let scopes = resp
            .header("x-oauth-scopes")
            .unwrap_or("")
            .to_string();
        let mut raw = Vec::new();
        resp.into_reader()
            .take(ANSWER_CAP + 1)
            .read_to_end(&mut raw)
            .map_err(|_| "Couldn't read GitHub's answer.".to_string())?;
        if raw.len() as u64 > ANSWER_CAP {
            return Err("GitHub's answer was too large to read.".into());
        }
        Ok(HttpAnswer {
            status,
            scopes,
            body: raw,
        })
    }
}

pub struct Deps<'a> {
    pub runner: &'a dyn Runner,
    pub api: &'a dyn GithubApi,
    pub platform: Platform,
    pub apply: bool,
}

struct Cache {
    generation: u64,
    refresh_seq: u64,
    value: Option<Readiness>,
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
static GENERATION: AtomicU64 = AtomicU64::new(1);
static REFRESH_SEQ: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static FLIGHT: OnceLock<Mutex<()>> = OnceLock::new();

fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| {
        Mutex::new(Cache {
            generation: 0,
            refresh_seq: 0,
            value: None,
        })
    })
}

fn flight() -> &'static Mutex<()> {
    FLIGHT.get_or_init(|| Mutex::new(()))
}

fn store(generation: u64, value: Readiness) {
    let seq = REFRESH_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    if generation >= g.generation {
        g.generation = generation;
        g.refresh_seq = seq;
        g.value = Some(value);
    }
}

fn store_read(generation: u64, seq: u64, value: Readiness) {
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    if GENERATION.load(Ordering::SeqCst) != generation {
        return;
    }
    if generation > g.generation || (generation == g.generation && seq >= g.refresh_seq) {
        g.generation = generation;
        g.refresh_seq = seq;
        g.value = Some(value);
    }
}

fn cached() -> Option<Readiness> {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .value
        .clone()
}

#[cfg(test)]
fn clear_cache_for_test() {
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    g.value = None;
    g.generation = GENERATION.load(Ordering::SeqCst);
    g.refresh_seq = REFRESH_SEQ.load(Ordering::SeqCst);
}

/// Discard in-flight result and clear cached readiness. Leaves git/gh config intact.
pub fn discard() {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let seq = REFRESH_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let mut g = cache().lock().unwrap_or_else(|e| e.into_inner());
    g.generation = generation;
    g.refresh_seq = seq;
    g.value = Some(Readiness::disconnected());
}

/// Read-only snapshot. Never writes.
pub fn get(config_dir: &Path) -> Readiness {
    get_with_refresh(config_dir, false)
}

/// Read-only snapshot; when `refresh` is true, bypasses the cache and updates it. Never writes.
pub fn get_with_refresh(config_dir: &Path, refresh: bool) -> Readiness {
    let runner = RealRunner;
    let api = RealGithubApi::default();
    let deps = Deps {
        runner: &runner,
        api: &api,
        platform: Platform::current(),
        apply: false,
    };
    get_with_deps(config_dir, &deps, refresh)
}

/// Read-only check using caller-supplied dependencies. Never acquires `flight()` and never writes.
pub(crate) fn get_with_deps(config_dir: &Path, deps: &Deps<'_>, refresh: bool) -> Readiness {
    if !refresh {
        if let Some(v) = cached() {
            if !v.checking {
                return v;
            }
        }
    }
    let read_only = Deps {
        runner: deps.runner,
        api: deps.api,
        platform: deps.platform,
        apply: false,
    };
    let generation = GENERATION.load(Ordering::SeqCst);
    let seq = REFRESH_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let out = run_with(config_dir, &read_only, generation);
    store_read(generation, seq, out.clone());
    out
}

/// Apply only missing settings.
pub fn ensure(config_dir: &Path) -> Readiness {
    let _guard = flight().lock().unwrap_or_else(|e| e.into_inner());
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let runner = RealRunner;
    let api = RealGithubApi::default();
    let deps = Deps {
        runner: &runner,
        api: &api,
        platform: Platform::current(),
        apply: true,
    };
    let out = run_with(config_dir, &deps, generation);
    store(generation, out.clone());
    out
}

/// Start auto-readiness in the background after a successful GitHub connection.
pub fn start_auto(app: AppHandle, config_dir: PathBuf) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    store(generation, Readiness::checking_snap());
    let _ = app.emit(CHANGED_EVENT, Readiness::checking_snap());
    std::thread::spawn(move || {
        let _guard = flight().lock().unwrap_or_else(|e| e.into_inner());
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        IN_FLIGHT.store(true, Ordering::SeqCst);
        let runner = RealRunner;
        let api = RealGithubApi::default();
        let deps = Deps {
            runner: &runner,
            api: &api,
            platform: Platform::current(),
            apply: true,
        };
        let out = run_with(&config_dir, &deps, generation);
        IN_FLIGHT.store(false, Ordering::SeqCst);
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        store(generation, out.clone());
        let _ = app.emit(CHANGED_EVENT, out);
    });
}

pub(crate) fn run_with(config_dir: &Path, deps: &Deps<'_>, generation: u64) -> Readiness {
    let home = nyx_core::user_home().unwrap_or_else(|| PathBuf::from("."));
    let mut details = Vec::new();
    let mut name_out = None;
    let mut email_out = None;

    let git_path = discover_git(deps);
    let gh_path = deps.runner.which("gh");
    let git_item = match &git_path {
        Some(p) => {
            details.push(format!("Git: {}", p.display()));
            Item {
                state: ItemState::Ready,
                message: "Git is installed.".into(),
            }
        }
        None => Item {
            state: ItemState::Missing,
            message: "Git isn't installed. Install Git, then check again.".into(),
        },
    };
    let mut gh_item = match &gh_path {
        Some(p) => {
            details.push(format!("GitHub CLI: {}", p.display()));
            Item {
                state: ItemState::Ready,
                message: "GitHub CLI is installed.".into(),
            }
        }
        None => Item {
            state: ItemState::Missing,
            message: "GitHub CLI isn't installed. Install it to push and open pull requests, then check again.".into(),
        },
    };

    if let Some(node) = deps.runner.which("node") {
        details.push(format!("Node.js: {}", node.display()));
    } else {
        details.push("Node.js: not found (informational).".into());
    }
    if let Some(npm) = deps.runner.which("npm") {
        details.push(format!("npm: {}", npm.display()));
    }
    if let Some(cargo) = deps.runner.which("cargo") {
        details.push(format!("Rust cargo: {}", cargo.display()));
    } else {
        details.push("Rust: not found (informational).".into());
    }

    let token = named_key(config_dir, TOKEN).ok().flatten();
    let token_set = token.as_ref().is_some_and(|t| !t.trim().is_empty());

    let mut identity = Item {
        state: ItemState::Attention,
        message: "Git identity needs attention.".into(),
    };
    let mut push = Item {
        state: ItemState::Attention,
        message: "Push credentials need attention.".into(),
    };

    // Identity + API user
    let mut gh_user: Option<GhUser> = None;
    let mut scopes = String::new();
    if token_set {
        if let Some(tok) = token.as_ref() {
            match fetch_user(deps, config_dir, tok.as_str()) {
                Ok((user, sc)) => {
                    scopes = sc;
                    gh_user = Some(user);
                }
                Err(msg) => {
                    identity = Item {
                        state: ItemState::Attention,
                        message: msg,
                    };
                }
            }
        }
    } else if gh_path.is_some() {
        if let Some(user) = fetch_user_via_gh(deps, &home) {
            gh_user = Some(user);
        }
    }

    if let Some(git) = git_path.as_ref() {
        identity = configure_identity(deps, git, &home, gh_user.as_ref(), scopes.as_str(), config_dir, generation, &mut details, &mut name_out, &mut email_out);
    } else if gh_user.is_some() {
        identity = Item {
            state: ItemState::Attention,
            message: "Git isn't installed, so identity can't be written yet.".into(),
        };
    }

    // gh auth + push
    if let Some(gh) = gh_path.as_ref() {
        let auth = gh_auth_status(deps, gh, &home);
        match auth {
            GhAuth::LoggedIn { login, id } => {
                if let Some(user) = &gh_user {
                    if user.login != login || (id > 0 && user.id != id && id != 0) {
                        gh_item = Item {
                            state: ItemState::Attention,
                            message: format!(
                                "GitHub CLI is signed in as {login}, which differs from the saved token account ({}). Existing settings were left unchanged.",
                                user.login
                            ),
                        };
                        push = Item {
                            state: ItemState::Attention,
                            message: "Push credentials were left unchanged because GitHub CLI and the saved token are different accounts.".into(),
                        };
                    } else {
                        gh_item = Item {
                            state: ItemState::Ready,
                            message: format!("GitHub CLI is signed in as {login}."),
                        };
                        push = configure_push(deps, git_path.as_deref(), gh, &home, generation, &mut details, &scopes);
                    }
                } else {
                    gh_item = Item {
                        state: ItemState::Ready,
                        message: format!("GitHub CLI is signed in as {login}."),
                    };
                    push = configure_push(deps, git_path.as_deref(), gh, &home, generation, &mut details, &scopes);
                }
            }
            GhAuth::LoggedOut => {
                if token_set && deps.apply {
                    if GENERATION.load(Ordering::SeqCst) == generation {
                        if let Some(tok) = token.as_ref() {
                            match deps.runner.run(
                                &gh.to_string_lossy(),
                                &[
                                    "auth",
                                    "login",
                                    "--hostname",
                                    "github.com",
                                    "--git-protocol",
                                    "https",
                                    "--with-token",
                                ],
                                &home,
                                Some(tok.as_str()),
                                NET_TIMEOUT,
                            ) {
                                RunOutcome::Ok { .. } => {
                                    details.push("Signed GitHub CLI in with the saved token.".into());
                                    gh_item = Item {
                                        state: ItemState::Ready,
                                        message: "GitHub CLI is signed in.".into(),
                                    };
                                    push = configure_push(deps, git_path.as_deref(), gh, &home, generation, &mut details, &scopes);
                                }
                                _ => {
                                    gh_item = Item {
                                        state: ItemState::Attention,
                                        message: "Sign in to GitHub CLI with gh auth login, then check again.".into(),
                                    };
                                    push = Item {
                                        state: ItemState::Attention,
                                        message: "Sign in to GitHub CLI with gh auth login, then check again.".into(),
                                    };
                                }
                            }
                        }
                    }
                } else if token_set {
                    gh_item = Item {
                        state: ItemState::Attention,
                        message: "GitHub CLI is signed out.".into(),
                    };
                    push = Item {
                        state: ItemState::Attention,
                        message: "Sign in to GitHub CLI to enable push and pull requests.".into(),
                    };
                } else {
                    gh_item = Item {
                        state: ItemState::Attention,
                        message: "GitHub CLI is signed out.".into(),
                    };
                }
            }
            GhAuth::Unknown => {
                gh_item = Item {
                    state: ItemState::Attention,
                    message: "Couldn't read GitHub CLI auth status.".into(),
                };
            }
        }
    } else if git_path.is_some() {
        // No gh: preserve helpers if any
        push = evaluate_helpers_only(deps, git_path.as_deref(), &home, &mut details);
    }

    let windows_shell = if deps.platform == Platform::Windows {
        Some(configure_windows(deps, generation, &mut details))
    } else {
        None
    };

    let summary = summarize(
        token_set,
        &git_item,
        &gh_item,
        &identity,
        &push,
        windows_shell.as_ref(),
    );
    let state = overall_state(&git_item, &gh_item, &identity, &push, windows_shell.as_ref(), token_set);

    Readiness {
        state,
        summary,
        git: git_item,
        gh: gh_item,
        identity,
        push,
        windows_shell,
        name: name_out,
        email: email_out,
        details,
        checking: false,
    }
}

fn overall_state(
    git: &Item,
    gh: &Item,
    identity: &Item,
    push: &Item,
    windows: Option<&Item>,
    token_set: bool,
) -> ItemState {
    if git.state == ItemState::Missing || gh.state == ItemState::Missing {
        return ItemState::Missing;
    }
    if !token_set
        && identity.state == ItemState::Disconnected
        && push.state != ItemState::Ready
    {
        return ItemState::Disconnected;
    }
    let attention = [git, gh, identity, push]
        .into_iter()
        .chain(windows)
        .any(|i| matches!(i.state, ItemState::Attention | ItemState::Missing));
    if attention {
        ItemState::Attention
    } else {
        ItemState::Ready
    }
}

fn summarize(
    token_set: bool,
    git: &Item,
    gh: &Item,
    identity: &Item,
    push: &Item,
    windows: Option<&Item>,
) -> String {
    if git.state == ItemState::Missing && gh.state == ItemState::Missing {
        return "Git and GitHub CLI aren't installed. Install both, then check again.".into();
    }
    if git.state == ItemState::Missing {
        return git.message.clone();
    }
    if gh.state == ItemState::Missing {
        return gh.message.clone();
    }
    if token_set && matches!(gh.state, ItemState::Attention) && gh.message.contains("signed out") {
        return "GitHub connected · Sign in to GitHub CLI to enable push and pull requests.".into();
    }
    if identity.state == ItemState::Ready && push.state == ItemState::Ready {
        if windows.is_some_and(|w| w.state == ItemState::Attention) {
            return "GitHub connected · Git identity & push ready".into();
        }
        return "GitHub connected · Git identity & push ready".into();
    }
    if !token_set {
        return "Connect GitHub to prepare Git on this computer.".into();
    }
    "GitHub connected · Some Git settings still need attention.".into()
}

#[derive(Debug, Clone)]
pub struct GhUser {
    pub id: u64,
    pub login: String,
    pub name: String,
}

fn fetch_user(deps: &Deps<'_>, config_dir: &Path, token: &str) -> Result<(GhUser, String), String> {
    if nyx_core::offline::refuse().is_err() {
        return Err("Offline only is on, so GitHub can't be reached. Turn it off, then check again.".into());
    }
    let answer = deps.api.get(config_dir, "/user", token)?;
    if answer.status == 401 {
        return Err("GitHub didn't accept this token. Paste a new one.".into());
    }
    if answer.status != 200 {
        return Err(format!("Couldn't read the GitHub account ({}).", answer.status));
    }
    let user = parse_user(&answer.body).ok_or_else(|| "Couldn't read the GitHub account.".to_string())?;
    Ok((user, answer.scopes))
}

fn fetch_user_via_gh(deps: &Deps<'_>, home: &Path) -> Option<GhUser> {
    let gh = deps.runner.which("gh")?;
    match deps.runner.run(
        &gh.to_string_lossy(),
        &["api", "user", "--hostname", "github.com"],
        home,
        None,
        NET_TIMEOUT,
    ) {
        RunOutcome::Ok { stdout, .. } => parse_user(stdout.as_bytes()),
        _ => None,
    }
}

pub(crate) fn parse_user(body: &[u8]) -> Option<GhUser> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let id = v.get("id")?.as_u64().filter(|n| *n > 0)?;
    let login = v.get("login")?.as_str()?.trim().to_string();
    if !valid_login(&login) {
        return None;
    }
    let raw_name = v
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let name = if valid_name(&raw_name) {
        raw_name
    } else {
        login.clone()
    };
    Some(GhUser { id, login, name })
}

pub(crate) fn valid_login(login: &str) -> bool {
    let len = login.len();
    (1..=39).contains(&len)
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(crate) fn valid_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.len() > 255 {
        return false;
    }
    if name.contains('<') || name.contains('>') {
        return false;
    }
    if name.contains('{') || name.contains('}') || name.contains('[') || name.contains(']') {
        return false;
    }
    !name.chars().any(|c| c.is_control() || c == '\n' || c == '\r')
}

pub(crate) fn valid_email(email: &str) -> bool {
    let email = email.trim();
    if email.is_empty() || email.len() > 254 {
        return false;
    }
    if email.starts_with('-') {
        return false;
    }
    if email.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '"' | '<' | '>' | '[' | ']' | '{' | '}')
    }) {
        return false;
    }
    let mut parts = email.split('@');
    let local = parts.next().unwrap_or("");
    let domain = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return false;
    }
    if local.is_empty() || local.len() > 64 || domain.is_empty() || !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn noreply(user: &GhUser) -> String {
    format!("{}+{}@users.noreply.github.com", user.id, user.login)
}

fn scopes_allow_email(scopes: &str) -> Option<bool> {
    let lower = scopes.to_ascii_lowercase();
    if lower.trim().is_empty() {
        return None; // fine-grained / missing header
    }
    let parts: Vec<_> = lower.split(',').map(|s| s.trim()).collect();
    Some(parts.iter().any(|s| *s == "user" || *s == "user:email"))
}

fn pick_email(deps: &Deps<'_>, config_dir: &Path, token: Option<&str>, scopes: &str, user: &GhUser, home: &Path) -> String {
    let allow = scopes_allow_email(scopes);
    let try_emails = match allow {
        Some(true) => true,
        Some(false) => false,
        None => true,
    };
    if try_emails {
        if let Some(tok) = token {
            if let Ok(answer) = deps.api.get(config_dir, "/user/emails", tok) {
                if answer.status == 200 {
                    if let Some(email) = parse_primary_verified_email(&answer.body) {
                        if valid_email(&email) {
                            return email;
                        }
                    }
                }
            }
        } else if let Some(gh) = deps.runner.which("gh") {
            if let RunOutcome::Ok { stdout, .. } = deps.runner.run(
                &gh.to_string_lossy(),
                &["api", "user/emails", "--hostname", "github.com"],
                home,
                None,
                NET_TIMEOUT,
            ) {
                if let Some(email) = parse_primary_verified_email(stdout.as_bytes()) {
                    if valid_email(&email) {
                        return email;
                    }
                }
            }
        }
    }
    let fb = noreply(user);
    if valid_email(&fb) {
        fb
    } else {
        String::new()
    }
}

pub(crate) fn parse_primary_verified_email(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let arr = v.as_array()?;
    for entry in arr {
        let primary = entry.get("primary")?.as_bool()?;
        let verified = entry.get("verified")?.as_bool()?;
        if primary && verified {
            let email = entry.get("email")?.as_str()?.trim();
            if !email.is_empty() {
                return Some(email.to_string());
            }
        }
    }
    None
}

fn git_config_get(deps: &Deps<'_>, git: &Path, home: &Path, global: bool, key: &str) -> Result<Option<String>, String> {
    let args: Vec<&str> = if global {
        vec!["config", "--global", "--get", key]
    } else {
        vec!["config", "--get", key]
    };
    match deps.runner.run(&git.to_string_lossy(), &args, home, None, LOCAL_TIMEOUT) {
        RunOutcome::Ok { stdout, .. } => {
            let v = stdout.trim();
            if v.is_empty() {
                Ok(None)
            } else {
                Ok(Some(v.to_string()))
            }
        }
        RunOutcome::Failed { code: Some(1), .. } => Ok(None),
        RunOutcome::Failed { .. } => Err(format!("Couldn't read git config {key}.")),
        RunOutcome::Missing => Err("Git isn't installed.".into()),
        RunOutcome::Timeout => Err(format!("Timed out reading git config {key}.")),
    }
}

fn git_config_set(deps: &Deps<'_>, git: &Path, home: &Path, key: &str, value: &str) -> Result<(), String> {
    match deps.runner.run(
        &git.to_string_lossy(),
        &["config", "--global", key, value],
        home,
        None,
        LOCAL_TIMEOUT,
    ) {
        RunOutcome::Ok { .. } => Ok(()),
        RunOutcome::Failed { stderr, .. } => Err(if stderr.trim().is_empty() {
            format!("Couldn't write git config {key}.")
        } else {
            "Couldn't write git config.".into()
        }),
        RunOutcome::Missing => Err("Git isn't installed.".into()),
        RunOutcome::Timeout => Err(format!("Timed out writing git config {key}.")),
    }
}

fn configure_identity(
    deps: &Deps<'_>,
    git: &Path,
    home: &Path,
    user: Option<&GhUser>,
    scopes: &str,
    config_dir: &Path,
    generation: u64,
    details: &mut Vec<String>,
    name_out: &mut Option<String>,
    email_out: &mut Option<String>,
) -> Item {
    let global_name = match git_config_get(deps, git, home, true, "user.name") {
        Ok(v) => v,
        Err(msg) => {
            return Item {
                state: ItemState::Attention,
                message: msg,
            };
        }
    };
    let global_email = match git_config_get(deps, git, home, true, "user.email") {
        Ok(v) => v,
        Err(msg) => {
            return Item {
                state: ItemState::Attention,
                message: msg,
            };
        }
    };

    if global_name.is_some() && global_email.is_some() {
        *name_out = global_name.clone();
        *email_out = global_email.clone();
        details.push("Preserved existing Git identity.".into());
        return Item {
            state: ItemState::Ready,
            message: "Git identity is set.".into(),
        };
    }

    // Effective identity may come from system/machine config.
    let eff_name = git_config_get(deps, git, home, false, "user.name").ok().flatten();
    let eff_email = git_config_get(deps, git, home, false, "user.email").ok().flatten();
    if global_name.is_none()
        && global_email.is_none()
        && eff_name.as_ref().is_some_and(|n| valid_name(n))
        && eff_email.as_ref().is_some_and(|e| valid_email(e))
    {
        *name_out = eff_name;
        *email_out = eff_email;
        details.push("Preserved effective machine Git identity.".into());
        return Item {
            state: ItemState::Ready,
            message: "Git identity is set.".into(),
        };
    }

    let Some(user) = user else {
        return Item {
            state: ItemState::Attention,
            message: if named_key(config_dir, TOKEN).ok().flatten().is_some() {
                "Couldn't read the GitHub account for identity.".into()
            } else {
                "Save a GitHub token or sign in to GitHub CLI to set identity.".into()
            },
        };
    };

    let want_name = user.name.clone();
    let token = named_key(config_dir, TOKEN)
        .ok()
        .flatten()
        .map(|t| t.to_string());
    let want_email = pick_email(deps, config_dir, token.as_deref(), scopes, user, home);
    if want_email.is_empty() {
        return Item {
            state: ItemState::Attention,
            message: "Couldn't choose a valid Git email.".into(),
        };
    }

    if !deps.apply {
        *name_out = global_name.or(Some(want_name));
        *email_out = global_email.or(Some(want_email));
        return Item {
            state: ItemState::Attention,
            message: "Git identity is missing. Check / Fix will fill it in.".into(),
        };
    }

    if GENERATION.load(Ordering::SeqCst) != generation {
        return Item {
            state: ItemState::Attention,
            message: "Git readiness was cancelled.".into(),
        };
    }

    if global_name.is_none() {
        // reread
        if git_config_get(deps, git, home, true, "user.name")
            .ok()
            .flatten()
            .is_none()
        {
            if let Err(msg) = git_config_set(deps, git, home, "user.name", &want_name) {
                return Item {
                    state: ItemState::Attention,
                    message: msg,
                };
            }
            details.push(format!("Set user.name to {want_name}."));
        }
    }
    if global_email.is_none() {
        if git_config_get(deps, git, home, true, "user.email")
            .ok()
            .flatten()
            .is_none()
        {
            if let Err(msg) = git_config_set(deps, git, home, "user.email", &want_email) {
                return Item {
                    state: ItemState::Attention,
                    message: msg,
                };
            }
            details.push(format!("Set user.email to {want_email}."));
        }
    }

    let final_name = git_config_get(deps, git, home, true, "user.name")
        .ok()
        .flatten()
        .or(global_name)
        .unwrap_or(want_name);
    let final_email = git_config_get(deps, git, home, true, "user.email")
        .ok()
        .flatten()
        .or(global_email)
        .unwrap_or(want_email);
    *name_out = Some(final_name);
    *email_out = Some(final_email);
    Item {
        state: ItemState::Ready,
        message: "Git identity is set.".into(),
    }
}

enum GhAuth {
    LoggedIn { login: String, id: u64 },
    LoggedOut,
    Unknown,
}

fn gh_auth_status(deps: &Deps<'_>, gh: &Path, home: &Path) -> GhAuth {
    match deps.runner.run(
        &gh.to_string_lossy(),
        &["auth", "status", "--hostname", "github.com"],
        home,
        None,
        LOCAL_TIMEOUT,
    ) {
        RunOutcome::Ok { stdout, stderr } => {
            let text = format!("{stdout}\n{stderr}");
            if text.to_ascii_lowercase().contains("logged in") {
                let login = text
                    .lines()
                    .find_map(|l| {
                        let l = l.trim();
                        l.strip_prefix("✓ Logged in to github.com account ")
                            .or_else(|| l.strip_prefix("✓ Logged in to github.com as "))
                            .or_else(|| {
                                l.to_ascii_lowercase()
                                    .contains("logged in to github.com")
                                    .then_some(l)
                                    .and_then(|_| {
                                        l.split_whitespace().rev().find(|w| valid_login(w))
                                    })
                            })
                    })
                    .unwrap_or("")
                    .trim()
                    .trim_matches(|c| c == ')' || c == '(')
                    .to_string();
                let login = login
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string();
                GhAuth::LoggedIn {
                    login: if valid_login(&login) {
                        login
                    } else {
                        "github-user".into()
                    },
                    id: 0,
                }
            } else {
                GhAuth::LoggedOut
            }
        }
        RunOutcome::Failed { stdout, stderr, .. } => {
            let text = format!("{stdout}\n{stderr}").to_ascii_lowercase();
            if text.contains("not logged") || text.contains("no accounts") || text.contains("not logged into") {
                GhAuth::LoggedOut
            } else if text.contains("logged in") {
                GhAuth::LoggedIn {
                    login: "github-user".into(),
                    id: 0,
                }
            } else {
                GhAuth::Unknown
            }
        }
        _ => GhAuth::Unknown,
    }
}

#[derive(Debug, Clone)]
struct HelperEntry {
    key: String,
    value: String,
}

fn parse_helper_z(raw: &[u8]) -> Vec<HelperEntry> {
    let mut out = Vec::new();
    for rec in raw.split(|b| *b == 0) {
        if rec.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(rec);
        // format: scope\0file:path\0key\nvalue  OR show-scope show-origin -z:
        // Actually: `scope\torigin\tkey\nvalue` with NUL between records when -z.
        // With --show-scope --show-origin -z --get-regexp:
        // each record: "<scope>\0<origin>\0<key>\n<value>\0" sometimes combined.
        // Simpler parse: look for credential...helper
        let text = s.trim_matches('\0');
        if text.is_empty() {
            continue;
        }
        // Prefer lines like: global\tfile:/home/user/.gitconfig\tcredential.helper\nmanager
        let parts: Vec<&str> = text.split('\n').collect();
        let head = parts.first().copied().unwrap_or("");
        let value = parts.get(1).copied().unwrap_or("").to_string();
        let cols: Vec<&str> = head.split('\t').collect();
        if cols.len() >= 3 {
            let key = cols[2].trim().to_string();
            if key.contains("credential") && key.ends_with("helper") {
                out.push(HelperEntry { key, value });
            }
        } else if let Some((k, v)) = text.split_once('\n') {
            let key = k.trim().to_string();
            if key.contains("credential") && key.ends_with("helper") {
                out.push(HelperEntry {
                    key,
                    value: v.to_string(),
                });
            }
        }
    }
    out
}

fn effective_github_helpers(entries: &[HelperEntry]) -> Vec<String> {
    let mut helpers = Vec::new();
    for e in entries {
        let host_specific = e.key.contains("https://github.com")
            || e.key.contains("github.com");
        let generic = e.key == "credential.helper";
        if !(host_specific || generic) {
            continue;
        }
        if e.value.is_empty() {
            helpers.clear();
        } else {
            helpers.push(e.value.clone());
        }
    }
    helpers
}

fn helper_recognizable(helper: &str, deps: &Deps<'_>) -> Result<bool, ()> {
    let h = helper.trim();
    if h.is_empty() {
        return Ok(false);
    }
    if h.contains("gh auth git-credential") || h == "!gh auth git-credential" {
        return Ok(deps.runner.which("gh").is_some());
    }
    if h == "manager" || h == "manager-core" || h.contains("git-credential-manager") {
        return Ok(
            deps.runner.which("git-credential-manager").is_some()
                || deps.runner.which("git-credential-manager-core").is_some()
                || true,
        );
    }
    if h == "osxkeychain" {
        return Ok(true);
    }
    if h.starts_with('!') {
        // custom command — preserve without probing secrets
        return Err(());
    }
    Ok(deps.runner.which(&format!("git-credential-{h}")).is_some() || true)
}

fn read_helpers(deps: &Deps<'_>, git: &Path, home: &Path) -> Vec<HelperEntry> {
    match deps.runner.run(
        &git.to_string_lossy(),
        &[
            "config",
            "--show-scope",
            "--show-origin",
            "-z",
            "--get-regexp",
            r"^credential\.(.*\.)?helper$",
        ],
        home,
        None,
        LOCAL_TIMEOUT,
    ) {
        RunOutcome::Ok { stdout, .. } => parse_helper_z(stdout.as_bytes()),
        RunOutcome::Failed { stdout, .. } => parse_helper_z(stdout.as_bytes()),
        _ => Vec::new(),
    }
}

fn configure_push(
    deps: &Deps<'_>,
    git: Option<&Path>,
    gh: &Path,
    home: &Path,
    generation: u64,
    details: &mut Vec<String>,
    scopes: &str,
) -> Item {
    let Some(git) = git else {
        return Item {
            state: ItemState::Attention,
            message: "Git isn't installed, so push credentials can't be configured.".into(),
        };
    };
    let entries = read_helpers(deps, git, home);
    let helpers = effective_github_helpers(&entries);
    if !helpers.is_empty() {
        let mut missing = false;
        let mut custom = false;
        for h in &helpers {
            match helper_recognizable(h, deps) {
                Ok(true) => {}
                Ok(false) => missing = true,
                Err(()) => custom = true,
            }
        }
        if missing {
            details.push("Preserved existing credential helper (executable not found).".into());
            return Item {
                state: ItemState::Attention,
                message: "Your existing Git credential helper couldn't be found. Check your Git configuration, then check again.".into(),
            };
        }
        details.push(if custom {
            "Preserved existing custom Git credential helper.".into()
        } else {
            "Preserved existing Git credential helper.".into()
        });
        let mut msg = "HTTPS push credentials are ready.".to_string();
        if !scopes.is_empty() {
            let lower = scopes.to_ascii_lowercase();
            let parts: Vec<_> = lower.split(',').map(|s| s.trim()).collect();
            if !parts.iter().any(|s| *s == "repo" || *s == "public_repo") {
                msg.push_str(" This token's scopes may not allow pushing.");
            }
        }
        return Item {
            state: ItemState::Ready,
            message: msg,
        };
    }

    if !deps.apply {
        return Item {
            state: ItemState::Attention,
            message: "HTTPS push credentials are missing. Check / Fix will set them up.".into(),
        };
    }
    if GENERATION.load(Ordering::SeqCst) != generation {
        return Item {
            state: ItemState::Attention,
            message: "Git readiness was cancelled.".into(),
        };
    }
    // recheck
    let helpers = effective_github_helpers(&read_helpers(deps, git, home));
    if !helpers.is_empty() {
        details.push("Preserved existing Git credential helper.".into());
        return Item {
            state: ItemState::Ready,
            message: "HTTPS push credentials are ready.".into(),
        };
    }
    match deps.runner.run(
        &gh.to_string_lossy(),
        &["auth", "setup-git", "--hostname", "github.com"],
        home,
        None,
        LOCAL_TIMEOUT,
    ) {
        RunOutcome::Ok { .. } => {
            let helpers = effective_github_helpers(&read_helpers(deps, git, home));
            if helpers.iter().any(|h| h.contains("gh auth git-credential")) || !helpers.is_empty()
            {
                details.push("Configured GitHub CLI as the Git credential helper for github.com.".into());
                Item {
                    state: ItemState::Ready,
                    message: "HTTPS push credentials are ready.".into(),
                }
            } else {
                Item {
                    state: ItemState::Attention,
                    message: "GitHub CLI setup-git ran, but no credential helper was found afterward.".into(),
                }
            }
        }
        _ => Item {
            state: ItemState::Attention,
            message: "Couldn't configure Git credential helper through GitHub CLI.".into(),
        },
    }
}

fn evaluate_helpers_only(
    deps: &Deps<'_>,
    git: Option<&Path>,
    home: &Path,
    details: &mut Vec<String>,
) -> Item {
    let Some(git) = git else {
        return Item {
            state: ItemState::Missing,
            message: "Git isn't installed.".into(),
        };
    };
    let helpers = effective_github_helpers(&read_helpers(deps, git, home));
    if helpers.is_empty() {
        Item {
            state: ItemState::Attention,
            message: "GitHub CLI isn't installed. Install it to push and open pull requests, then check again.".into(),
        }
    } else {
        details.push("Preserved existing Git credential helper.".into());
        Item {
            state: ItemState::Ready,
            message: "HTTPS push credentials are preserved. Install GitHub CLI to open pull requests.".into(),
        }
    }
}

fn powershell_exe() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
}

fn configure_windows(deps: &Deps<'_>, generation: u64, details: &mut Vec<String>) -> Item {
    let ps = powershell_exe();
    let list = deps.runner.run(
        &ps,
        &["-NoProfile", "-NonInteractive", "-Command", "Get-ExecutionPolicy -List | Out-String"],
        &nyx_core::user_home().unwrap_or_else(|| PathBuf::from(".")),
        None,
        LOCAL_TIMEOUT,
    );
    let effective = deps.runner.run(
        &ps,
        &["-NoProfile", "-NonInteractive", "-Command", "Get-ExecutionPolicy"],
        &nyx_core::user_home().unwrap_or_else(|| PathBuf::from(".")),
        None,
        LOCAL_TIMEOUT,
    );
    let list_text = match list {
        RunOutcome::Ok { stdout, .. } => stdout,
        RunOutcome::Failed { stdout, stderr, .. } => format!("{stdout}\n{stderr}"),
        _ => String::new(),
    };
    let eff = match effective {
        RunOutcome::Ok { stdout, .. } => stdout.trim().to_string(),
        RunOutcome::Failed { stdout, .. } => stdout.trim().to_string(),
        _ => String::new(),
    };
    let lower = list_text.to_ascii_lowercase();
    let machine_policy = policy_value(&lower, "machinepolicy");
    let user_policy = policy_value(&lower, "userpolicy");
    let current_user = policy_value(&lower, "currentuser");

    if let Some(p) = machine_policy.as_deref().or(user_policy.as_deref()) {
        if is_restrictive(p) {
            details.push("Organization PowerShell policy left unchanged.".into());
            return Item {
                state: ItemState::Attention,
                message: "PowerShell scripts are restricted by your organization's policy. Nyx will use .cmd launchers where available.".into(),
            };
        }
        if is_permissive(p) || is_permissive(&eff) {
            details.push("PowerShell policy already allows local scripts.".into());
            return Item {
                state: ItemState::Ready,
                message: "PowerShell can run local scripts.".into(),
            };
        }
    }

    if is_permissive(&eff) {
        details.push("PowerShell policy already allows local scripts.".into());
        return Item {
            state: ItemState::Ready,
            message: "PowerShell can run local scripts.".into(),
        };
    }

    let cu = current_user
        .unwrap_or_else(|| "undefined".into())
        .to_ascii_lowercase();
    if matches!(cu.as_str(), "undefined" | "restricted") && !is_permissive(&eff) {
        if !deps.apply {
            return Item {
                state: ItemState::Attention,
                message: "PowerShell scripts are restricted for this user. Check / Fix will set CurrentUser to RemoteSigned.".into(),
            };
        }
        if GENERATION.load(Ordering::SeqCst) != generation {
            return Item {
                state: ItemState::Attention,
                message: "Git readiness was cancelled.".into(),
            };
        }
        match deps.runner.run(
            &ps,
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Set-ExecutionPolicy -Scope CurrentUser -ExecutionPolicy RemoteSigned -Force -ErrorAction Stop",
            ],
            &nyx_core::user_home().unwrap_or_else(|| PathBuf::from(".")),
            None,
            LOCAL_TIMEOUT,
        ) {
            RunOutcome::Ok { .. } => {
                details.push("Set CurrentUser PowerShell policy to RemoteSigned.".into());
                Item {
                    state: ItemState::Ready,
                    message: "PowerShell can run local scripts.".into(),
                }
            }
            _ => Item {
                state: ItemState::Attention,
                message: "Couldn't set the CurrentUser PowerShell policy. Nyx will use .cmd launchers where available.".into(),
            },
        }
    } else {
        Item {
            state: ItemState::Attention,
            message: format!("PowerShell policy is {eff}. Nyx will use .cmd launchers where available."),
        }
    }
}

fn policy_value(list_lower: &str, scope: &str) -> Option<String> {
    for line in list_lower.lines() {
        let line = line.trim();
        if line.starts_with(scope) {
            let parts: Vec<_> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                return Some(parts[1].to_string());
            }
        }
    }
    None
}

fn is_permissive(p: &str) -> bool {
    matches!(
        p.trim().to_ascii_lowercase().as_str(),
        "remotesigned" | "unrestricted" | "bypass"
    )
}

fn is_restrictive(p: &str) -> bool {
    matches!(
        p.trim().to_ascii_lowercase().as_str(),
        "restricted" | "allsigned"
    )
}

fn discover_git(deps: &Deps<'_>) -> Option<PathBuf> {
    let path = deps.runner.which("git")?;
    if deps.platform == Platform::Mac {
        if path == Path::new("/usr/bin/git") {
            match deps.runner.run(
                "xcode-select",
                &["-p"],
                &nyx_core::user_home().unwrap_or_else(|| PathBuf::from(".")),
                None,
                LOCAL_TIMEOUT,
            ) {
                RunOutcome::Ok { .. } => {}
                _ => return None,
            }
        }
    }
    Some(path)
}

pub(crate) fn discover_tool(name: &str, platform: Platform) -> Option<PathBuf> {
    if let Ok(path) = which_on_path(name) {
        return Some(path);
    }
    let home = nyx_core::user_home().unwrap_or_else(|| PathBuf::from("."));
    let mut candidates: Vec<PathBuf> = Vec::new();
    match platform {
        Platform::Windows => {
            if let Ok(pf) = std::env::var("ProgramFiles") {
                candidates.push(PathBuf::from(&pf).join("Git/cmd").join(format!("{name}.exe")));
                candidates.push(
                    PathBuf::from(pf)
                        .join("GitHub CLI")
                        .join(format!("{name}.exe")),
                );
            }
            if let Ok(local) = std::env::var("LocalAppData") {
                candidates.push(PathBuf::from(local).join("Programs/Git/cmd").join(format!("{name}.exe")));
            }
        }
        Platform::Mac => {
            candidates.push(PathBuf::from(format!("/opt/homebrew/bin/{name}")));
            candidates.push(PathBuf::from(format!("/usr/local/bin/{name}")));
        }
        Platform::Linux => {
            candidates.push(PathBuf::from(format!("/usr/bin/{name}")));
            candidates.push(PathBuf::from(format!("/usr/local/bin/{name}")));
            candidates.push(home.join(format!(".local/bin/{name}")));
        }
    }
    let cargo_home = std::env::var("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join(".cargo"));
    candidates.push(cargo_home.join("bin").join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }));
    candidates.into_iter().find(|p| p.is_file())
}

fn which_on_path(name: &str) -> Result<PathBuf, ()> {
    let path = std::env::var_os("PATH").ok_or(())?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            return Ok(p);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Ok(exe);
            }
            let cmd = dir.join(format!("{name}.cmd"));
            if cmd.is_file() {
                return Ok(cmd);
            }
        }
    }
    Err(())
}

#[cfg(test)]
#[path = "github_readiness_tests.rs"]
mod tests;
