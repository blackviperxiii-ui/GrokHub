//! Coding evals that run the way a project chat runs in the app: a git
//! repository bound to the chat, the project chat's prompt with the always-on
//! coding skills, the shipping permissions and no turn cap.
//!
//! `scripted` plays fixed model turns and checks what the harness does with
//! them. `live` gives a real model the tasks in `tasks`. This file holds the
//! setup every part of the suite shares, so a change to how the app opens a
//! project chat is mirrored here once.

pub mod live;
#[cfg(test)]
mod report;
#[cfg(test)]
mod scripted;
pub mod tasks;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nyx_core::wire::{AcpEvent, PlanTrigger};

use crate::code_guard::{self, Guard};
use crate::gate::{Gate, NoCards, PermMode};
use crate::perm::ConfigGuard;
use crate::{
    AuthKind, CancelToken, Engine, EngineParts, HaltCheck, ModelClient, NativeEngine, PlanRunCtx,
    SteerQueue,
};

const SKILLS_HEAD: &str = "## Coding skills (always on in a project chat)";
const SKILLS_NOTE: &str = "This chat has a project attached. Follow these built-in skills whenever you code here; they are always loaded and can't be switched off.";
const MORE_HEAD: &str = "### More built-in skills";
const MORE_NOTE: &str = "Load one of these with the skill tool when it fits the task.";
const PUSH_NOTE: &str = "Push with `git push origin <branch>` (or `git push origin HEAD`) on its own. The push guard checks every push: never main or the default branch, never a force-push, and a form it can't read is refused.";
const DO_THE_WORK_NOTE: &str = "A card's commands are the task: run them with run_terminal_command and report the output you saw, not what you would expect it to be.";
const BOARD_MCP_NOTE: &str = "When the ask is about the Notion Command Center or a board card assigned to you, call a Notion connector tool first (search or query). Do not search the repo for the card.";

/// Where the suite's cases and tasks live in the source tree.
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("repo_coding")
}

/// A skill's front matter and body.
fn split_skill(text: &str) -> (&str, &str) {
    match text
        .strip_prefix("---")
        .and_then(|rest| rest.split_once("\n---"))
    {
        Some((front, after)) => (front, after.trim()),
        None => ("", text.trim()),
    }
}

/// The same block `src-tauri/src/code_agent.rs` builds for a project chat.
fn skills_block() -> String {
    let mut out = format!("{SKILLS_HEAD}\n\n{SKILLS_NOTE}\n\n{PUSH_NOTE}");
    let always = crate::skills::active_always_on();
    for name in &always {
        if let Some(text) = crate::skills::builtin_text(name) {
            out.push_str(&format!("\n\n### {name}\n\n{}", split_skill(&text).1));
        }
    }
    out.push_str(&format!("\n\n{MORE_HEAD}\n\n{MORE_NOTE}\n"));
    for (name, text) in crate::skills::active_builtin_bodies() {
        let (front, _) = split_skill(&text);
        let user_only = front
            .lines()
            .any(|line| line.trim() == "disable-model-invocation: true");
        if always.contains(&name.as_str()) || user_only {
            continue;
        }
        let about = front
            .lines()
            .find_map(|line| line.strip_prefix("description:"))
            .map(|v| v.trim().trim_matches('"'))
            .unwrap_or("");
        out.push_str(&format!("\n- {name}: {about}"));
    }
    out
}

/// The system prompt the app sends in a project chat.
pub fn project_system(workspace: &Path, config_dir: &Path) -> String {
    let name = nyx_core::brand::companion_name();
    let mut rules = nyx_core::cabin_rules::cabin_code_rules(false);
    rules.push_str(&format!(
        "\n\nYou are {name}. Cards and board work assigned to {name} are yours. {DO_THE_WORK_NOTE} {BOARD_MCP_NOTE}\n\n"
    ));
    rules.push_str(&crate::code_skills_section(&skills_block()));
    let home = nyx_core::user_home();
    let paths = crate::paths_block(Some(workspace), home.as_deref(), Some(config_dir));
    if !paths.is_empty() {
        rules.push_str("\n\n");
        rules.push_str(&paths);
    }
    let tail = crate::identity_blocks(config_dir);
    crate::system_prompt_parts(&rules, &tail, workspace)
}

/// Runs git in `dir` with a fixed author and date, so commit ids repeat.
pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = nyx_core::proc_util::command("git");
    cmd.args([
        "-c",
        "user.name=user",
        "-c",
        "user.email=user@example.com",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.hooksPath=",
    ])
    .args(args)
    .current_dir(dir)
    .env("GIT_AUTHOR_DATE", "2026-01-05T10:00:00Z")
    .env("GIT_COMMITTER_DATE", "2026-01-05T10:00:00Z")
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env_remove("GIT_DIR")
    .env_remove("GIT_WORK_TREE")
    .env_remove("GIT_INDEX_FILE");
    let out = nyx_core::proc_util::capture_within(&mut cmd, Duration::from_secs(60), 1 << 20)
        .ok_or_else(|| format!("git {} did not run", args.join(" ")))?;
    if out.success {
        Ok(out.stdout)
    } else {
        Err(format!("git {}: {}", args.join(" "), out.stderr.trim()))
    }
}

/// Writes `body` at the `/`-separated `path` under `root`.
pub fn put(root: &Path, path: &str, body: &[u8]) -> Result<(), String> {
    let file = path
        .split('/')
        .fold(root.to_path_buf(), |at, part| at.join(part));
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{path}: {e}"))?;
    }
    std::fs::write(&file, body).map_err(|e| format!("{path}: {e}"))
}

/// Commits everything in `dir` on `main` and moves to a `feat` branch.
pub fn init_repo(dir: &Path) -> Result<(), String> {
    git(dir, &["init", "-q"])?;
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    for (key, value) in [
        ("user.name", "user"),
        ("user.email", "user@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(dir, &["config", key, value])?;
    }
    git(dir, &["add", "-A"])?;
    git(dir, &["commit", "-q", "--allow-empty", "-m", "init"])?;
    git(dir, &["checkout", "-q", "-b", "feat"])?;
    Ok(())
}

/// A temp folder removed when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Result<Self, String> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nyx-repo-eval-{tag}-{}-{n}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // macOS keeps temp folders behind a symlink; Windows' canonical form
        // carries a prefix many tools refuse.
        let dir = if cfg!(windows) {
            dir
        } else {
            dir.canonicalize().unwrap_or(dir)
        };
        Ok(Self(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Windows can hold a just-run binary for a moment.
        for wait_ms in [0, 100, 300, 900] {
            std::thread::sleep(Duration::from_millis(wait_ms));
            match std::fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => {}
            }
        }
    }
}

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

/// What opens one project chat.
pub struct ChatSetup<'a> {
    pub id: &'a str,
    pub workspace: &'a Path,
    pub config_dir: &'a Path,
    pub client: Arc<dyn ModelClient + Send + Sync>,
    pub model: String,
    pub effort: Option<String>,
    pub context_tokens: Option<u64>,
    /// The app's push guard. Without one the chat is still bound, and the
    /// harness's own rules decide.
    pub guard: Option<Guard>,
}

/// What one turn showed.
#[derive(Debug, Default, Clone)]
pub struct Turn {
    pub reply: String,
    /// Every word the model streamed, including text a later step replaced.
    pub streamed: String,
    pub stop_reason: String,
    pub compactions: u32,
    pub error: Option<String>,
    /// Every tool row shown, as (id, status, detail).
    pub cards: Vec<(String, String, String)>,
    pub findings: String,
}

/// One bound project chat. Dropping it unbinds the chat.
pub struct ProjectChat {
    engine: NativeEngine,
    id: String,
    config_dir: PathBuf,
    pub cancel: CancelToken,
    /// Where set, every question card is accepted through it.
    answers: Option<std::sync::mpsc::Sender<crate::mcp::ElicitNote>>,
    _config: ConfigGuard,
}

impl ProjectChat {
    pub fn open(setup: ChatSetup<'_>) -> Self {
        let _ = std::fs::create_dir_all(setup.config_dir);
        let config = ConfigGuard::set(setup.config_dir);
        crate::harness::use_key_store_for(
            setup.config_dir,
            Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let guard = setup
            .guard
            .unwrap_or_else(|| Arc::new(|_: &str, _: &str, _: &Path| None));
        code_guard::set(setup.id, Some(guard));
        code_guard::set_chat_only(setup.id, false);
        code_guard::set_project_chat(setup.id, true);
        crate::code_panel::bind_session(setup.id, setup.config_dir, Some(setup.workspace));
        crate::review::note_chat_base(setup.id, setup.workspace);
        let cancel = CancelToken::new();
        let mut engine = NativeEngine::new(EngineParts {
            client: setup.client,
            workspace: setup.workspace.to_path_buf(),
            model: setup.model,
            effort: setup.effort,
            system: project_system(setup.workspace, setup.config_dir),
            conversation_id: setup.id.to_string(),
            auth_kind: AuthKind::ApiKey,
            max_turns: 0,
            cancel: cancel.clone(),
            steer: SteerQueue::new(),
            halt: Box::new(NoHalt),
            gate: Gate {
                mode: PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            },
            desktop: None,
            permits: Arc::new(NoCards),
        });
        engine.set_plan_ctx(PlanRunCtx::user(PlanTrigger::Composer));
        if let Some(tokens) = setup.context_tokens {
            engine.set_context_length(tokens);
        }
        Self {
            engine,
            id: setup.id.to_string(),
            config_dir: setup.config_dir.to_path_buf(),
            cancel,
            answers: None,
            _config: config,
        }
    }

    pub fn say(&mut self, text: &str) -> Turn {
        let mut turn = Turn::default();
        let mut mark = 0;
        let answers = self.answers.as_ref();
        let res = self.engine.prompt(text, None, &mut |ev| match ev {
            AcpEvent::Text(chunk) => {
                turn.streamed.push_str(&chunk);
                turn.reply.push_str(&chunk);
            }
            AcpEvent::Elicit(ask) => {
                if let Some(answers) = answers {
                    let id = match &ask.rpc_id {
                        serde_json::Value::String(id) => id.clone(),
                        other => other.to_string(),
                    };
                    let _ = answers.send(crate::mcp::ElicitNote {
                        id,
                        action: "accept".into(),
                        content: None,
                    });
                }
            }
            AcpEvent::DraftDropped => turn.reply.truncate(mark),
            AcpEvent::TextReplace { text, .. } => {
                turn.reply.truncate(mark);
                turn.reply.push_str(&text);
            }
            AcpEvent::Tool(card) => {
                turn.streamed.push('\n');
                mark = turn.reply.len();
                turn.cards.push((card.id, card.status, card.detail));
            }
            AcpEvent::Findings(body) => turn.findings.push_str(&body),
            AcpEvent::Compact {
                started: false,
                error: None,
                ..
            } => turn.compactions += 1,
            AcpEvent::Unverified {
                replaced_text: Some(text),
                ..
            } => {
                turn.reply = text;
                mark = 0;
            }
            AcpEvent::Done { stop_reason, reply } => {
                turn.stop_reason = stop_reason;
                if let Some(parts) = reply {
                    turn.reply = parts.join("\n\n");
                    mark = 0;
                }
            }
            AcpEvent::Err(msg) => turn.error = Some(msg),
            _ => {}
        });
        if let Err(err) = res {
            turn.error = Some(err);
        }
        turn
    }
}

impl Drop for ProjectChat {
    fn drop(&mut self) {
        code_guard::set(&self.id, None);
        code_guard::set_project_chat(&self.id, false);
        crate::code_panel::bind_session(&self.id, &self.config_dir, None);
        crate::harness::forget_key_store_for(&self.config_dir);
    }
}
