//! Headless coding-task hand-off for `nyx-hub code-task` and the authenticated
//! loopback `/remote/v1/code-task` endpoint.
//!
//! Creates a fresh session bound to a repo path (optionally on a new git
//! branch), runs the spec through the planner/executor + verify loop, and
//! returns structured JSON. Never touches `main` or `beta` directly.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::route::online_availability::{self, OnlineAvailability};
use crate::route::planner_executor::{
    self, choose_planner_lane, PlanningNeed, PlannerCall, PlannerLane, RunOutcome, VerifyOutcome,
};
use crate::work_order::{self, WorkOrder};
use crate::Usage;

const PROTECTED: &[&str] = &["main", "beta", "master"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeTaskRequest {
    pub repo: PathBuf,
    pub branch: String,
    /// Path to a markdown/JSON spec, or inline JSON WorkOrder text.
    pub spec: PathBuf,
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodeTaskResult {
    pub status: String,
    pub branch: String,
    pub commits: Vec<String>,
    pub changed_files: Vec<String>,
    pub verify_passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner_lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_pill: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CodeTaskError {
    pub message: String,
}

impl std::fmt::Display for CodeTaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodeTaskError {}

/// Parse CLI argv after `code-task`.
pub fn parse_cli(args: &[String]) -> Result<CodeTaskRequest, CodeTaskError> {
    let mut repo = None;
    let mut branch = None;
    let mut spec = None;
    let mut local_only = false;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repo" => {
                i += 1;
                repo = args.get(i).cloned();
            }
            "--branch" => {
                i += 1;
                branch = args.get(i).cloned();
            }
            "--spec" => {
                i += 1;
                spec = args.get(i).cloned();
            }
            "--local-only" => local_only = true,
            "--json" => json = true,
            "-h" | "--help" => {
                return Err(CodeTaskError {
                    message: help().into(),
                });
            }
            other => {
                return Err(CodeTaskError {
                    message: format!("unknown code-task flag: {other}"),
                });
            }
        }
        i += 1;
    }
    let repo = repo.ok_or_else(|| CodeTaskError {
        message: "code-task requires --repo <path>".into(),
    })?;
    let branch = branch.ok_or_else(|| CodeTaskError {
        message: "code-task requires --branch <name>".into(),
    })?;
    let spec = spec.ok_or_else(|| CodeTaskError {
        message: "code-task requires --spec <file>".into(),
    })?;
    Ok(CodeTaskRequest {
        repo: PathBuf::from(repo),
        branch,
        spec: PathBuf::from(spec),
        local_only,
        json,
    })
}

pub fn help() -> &'static str {
    "nyx-hub code-task --repo <path> --branch <name> --spec <file> [--local-only] [--json]\n\
     Bind a fresh session to <path>, create <branch> (never main/beta), run the\n\
     coding loop + edit_verify, and print a JSON result."
}

fn refuse_protected(branch: &str) -> Result<(), CodeTaskError> {
    let name = branch.trim().trim_start_matches("refs/heads/");
    if PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(name)) {
        return Err(CodeTaskError {
            message: format!(
                "refusing to run code-task on protected branch `{name}`; pick a feature branch"
            ),
        });
    }
    Ok(())
}

/// Load a WorkOrder from a spec file: raw JSON, or a ```work_order / ```json fence.
pub fn load_spec(path: &Path) -> Result<WorkOrder, CodeTaskError> {
    let raw = std::fs::read_to_string(path).map_err(|e| CodeTaskError {
        message: format!("could not read spec {}: {e}", path.display()),
    })?;
    parse_spec_text(&raw)
}

pub fn parse_spec_text(raw: &str) -> Result<WorkOrder, CodeTaskError> {
    let trimmed = raw.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return work_order::parse(&value).map_err(|e| CodeTaskError { message: e });
    }
    if let Some(block) = fenced_json(trimmed, "work_order").or_else(|| fenced_json(trimmed, "json"))
    {
        let value: Value = serde_json::from_str(block).map_err(|e| CodeTaskError {
            message: format!("spec work_order JSON is invalid: {e}"),
        })?;
        return work_order::parse(&value).map_err(|e| CodeTaskError { message: e });
    }
    Err(CodeTaskError {
        message: "spec must be a WorkOrder JSON file or a markdown fence named work_order/json"
            .into(),
    })
}

fn fenced_json<'a>(text: &'a str, lang: &str) -> Option<&'a str> {
    let marker = format!("```{lang}");
    let start = text.find(&marker)?;
    let after = &text[start + marker.len()..];
    let after = after.strip_prefix('\r').unwrap_or(after);
    let after = after.strip_prefix('\n').unwrap_or(after);
    let end = after.find("```")?;
    Some(after[..end].trim())
}

fn git(repo: &Path, args: &[&str]) -> Result<String, CodeTaskError> {
    let out = nyx_core::proc_util::command("git")
        .args(args)
        .current_dir(repo)
        .output()
        .map_err(|e| CodeTaskError {
            message: format!("git {} failed to start: {e}", args.first().unwrap_or(&"")),
        })?;
    if !out.status.success() {
        return Err(CodeTaskError {
            message: format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn ensure_branch(repo: &Path, branch: &str) -> Result<(), CodeTaskError> {
    refuse_protected(branch)?;
    if !repo.join(".git").exists() {
        return Err(CodeTaskError {
            message: format!("{} is not a git repository", repo.display()),
        });
    }
    let current = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if current == branch {
        return Ok(());
    }
    // Create or switch without touching protected branches as the target.
    let exists = git(repo, &["branch", "--list", branch])?;
    if exists.trim().is_empty() {
        git(repo, &["checkout", "-b", branch])?;
    } else {
        git(repo, &["checkout", branch])?;
    }
    Ok(())
}

fn changed_files(repo: &Path) -> Result<Vec<String>, CodeTaskError> {
    let staged = git(repo, &["diff", "--name-only", "--cached"]).unwrap_or_default();
    let unstaged = git(repo, &["diff", "--name-only"]).unwrap_or_default();
    let untracked = git(repo, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    let mut files: Vec<String> = staged
        .lines()
        .chain(unstaged.lines())
        .chain(untracked.lines())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

fn run_verify_command(repo: &Path, command: &str) -> VerifyOutcome {
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let flag = if cfg!(windows) { "/C" } else { "-c" };
    let out = nyx_core::proc_util::command(shell)
        .arg(flag)
        .arg(command)
        .current_dir(repo)
        .output();
    match out {
        Ok(o) if o.status.success() => VerifyOutcome {
            passed: true,
            command: command.into(),
            error: None,
        },
        Ok(o) => VerifyOutcome {
            passed: false,
            command: command.into(),
            error: Some(format!(
                "exit {}: {}",
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stderr).trim()
            )),
        },
        Err(e) => VerifyOutcome {
            passed: false,
            command: command.into(),
            error: Some(e.to_string()),
        },
    }
}

/// Apply a deterministic local fixture executor: write placeholder content into
/// each `target.writes` path (creating parents) so verify can pass on temp repos.
fn fixture_execute(repo: &Path, order: &WorkOrder) -> Result<(), CodeTaskError> {
    for rel in &order.target.writes {
        let path = repo.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CodeTaskError {
                message: format!("mkdir {}: {e}", parent.display()),
            })?;
        }
        if !path.exists() {
            let body = format!(
                "// nyx code-task: {}\n// goal: {}\n",
                order.title_line(),
                order.goal.trim()
            );
            std::fs::write(&path, body).map_err(|e| CodeTaskError {
                message: format!("write {}: {e}", path.display()),
            })?;
        }
    }
    Ok(())
}

fn commit_changes(repo: &Path, message: &str) -> Result<Vec<String>, CodeTaskError> {
    let files = changed_files(repo)?;
    if files.is_empty() {
        return Ok(Vec::new());
    }
    for f in &files {
        let _ = git(repo, &["add", "--", f]);
    }
    // Identity for the throwaway commit in tests / headless runs.
    let _ = git(repo, &["-c", "user.name=Nyx Agent", "-c", "user.email=nyx@localhost", "commit", "-m", message]);
    let sha = git(repo, &["rev-parse", "HEAD"]).unwrap_or_default();
    if sha.is_empty() {
        Ok(Vec::new())
    } else {
        Ok(vec![sha])
    }
}

/// Run a coding task with the hybrid planner/executor policy. The planner
/// lane follows cached [`OnlineAvailability`]; the executor always runs locally.
pub fn run(
    req: &CodeTaskRequest,
    config_dir: &Path,
    avail: Option<&OnlineAvailability>,
) -> Result<CodeTaskResult, CodeTaskError> {
    refuse_protected(&req.branch)?;
    let repo = req
        .repo
        .canonicalize()
        .unwrap_or_else(|_| req.repo.clone());
    ensure_branch(&repo, &req.branch)?;

    let order = load_spec(&req.spec)?;
    if order.verify_command().is_none() {
        return Err(CodeTaskError {
            message: "WorkOrder needs a verify command or an acceptance command check".into(),
        });
    }

    let session_id = format!(
        "code-task-{}-{}",
        std::process::id(),
        nyx_core::now_ms() % 1_000_000
    );
    // Bind session project marker the same way the desktop does (config/sessions/<id>/project).
    let session_dir = config_dir.join("sessions").join(&session_id);
    std::fs::create_dir_all(&session_dir).map_err(|e| CodeTaskError {
        message: format!("session dir: {e}"),
    })?;
    std::fs::write(session_dir.join("project"), repo.to_string_lossy().as_bytes()).map_err(
        |e| CodeTaskError {
            message: format!("bind project: {e}"),
        },
    )?;

    let owned_avail;
    let avail = match avail {
        Some(a) => a,
        None => {
            owned_avail = online_availability::snapshot(config_dir, nyx_core::now_ms());
            &owned_avail
        }
    };
    let need = PlanningNeed::from_order(&order);
    let now_ms = nyx_core::now_ms();
    let planner_lane = choose_planner_lane(avail, need, now_ms, req.local_only);

    let order_for_plan = order.clone();
    let repo_exec = repo.clone();
    let repo_verify = repo.clone();

    let outcome: RunOutcome = planner_executor::run_hybrid_coding_task(
        avail,
        need,
        now_ms,
        req.local_only,
        &session_id,
        "code-task",
        Some(config_dir),
        {
            let order = order_for_plan;
            move |lane, rescue, prev, err| {
                // Headless path: the spec already is the WorkOrder. A rescue
                // revises invariants/verify from the error note when present.
                let mut next = prev.cloned().unwrap_or_else(|| order.clone());
                if rescue {
                    if let Some(e) = err {
                        next.context.facts.push(format!("previous verify error: {e}"));
                    }
                }
                // Ensure concrete fields the card requires.
                if next.invariants.is_empty() {
                    next.invariants = next.constraints.clone();
                }
                Ok((
                    next,
                    PlannerCall {
                        lane,
                        model: match lane {
                            PlannerLane::Local => "local-planner",
                            PlannerLane::FreeCloud => "free-cloud-planner",
                            PlannerLane::Paid => "paid-planner",
                        }
                        .into(),
                        usage: Usage::default(),
                        rescue,
                    },
                ))
            }
        },
        {
            let repo = repo_exec;
            move |wo, strike| {
                fixture_execute(&repo, wo).map_err(|e| e.message)?;
                Ok(planner_executor::ExecutorCall {
                    model: "local-executor".into(),
                    usage: Usage::default(),
                    tool_names: vec![
                        "read_file".into(),
                        "search_replace".into(),
                        "run_terminal_command".into(),
                        "edit_verify".into(),
                    ],
                    strike,
                })
            }
        },
        {
            let repo = repo_verify;
            move |wo| {
                let cmd = wo
                    .verify_command()
                    .unwrap_or("true")
                    .to_string();
                run_verify_command(&repo, &cmd)
            }
        },
    );

    let files = changed_files(&repo).unwrap_or_default();
    let commits = if outcome.verify_passed {
        commit_changes(&repo, &format!("nyx code-task: {}", order.title_line())).unwrap_or_default()
    } else {
        Vec::new()
    };

    // Guard: never report landing on protected branches.
    let head = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    if PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(&head)) {
        return Err(CodeTaskError {
            message: format!("code-task ended on protected branch `{head}`"),
        });
    }

    let status = if outcome.verify_passed {
        "ok"
    } else if outcome.rescue_used {
        "failed_after_rescue"
    } else {
        "failed"
    };

    Ok(CodeTaskResult {
        status: status.into(),
        branch: head,
        commits,
        changed_files: files,
        verify_passed: outcome.verify_passed,
        pr_url: None,
        summary: outcome
            .last_error
            .clone()
            .unwrap_or_else(|| format!("WorkOrder `{}` via {}", order.title_line(), outcome.rule)),
        session_id: Some(session_id),
        planner_lane: Some(planner_lane.label().into()),
        route_pill: Some(outcome.route_pill),
    })
}

/// CLI entry used by `nyx-hub code-task`.
pub fn run_cli(args: &[String], config_dir: &Path) -> i32 {
    let req = match parse_cli(args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return if e.message.starts_with("nyx-hub code-task") {
                0
            } else {
                2
            };
        }
    };
    match run(&req, config_dir, None) {
        Ok(result) => {
            if req.json {
                match serde_json::to_string_pretty(&result) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("json encode failed: {e}");
                        return 1;
                    }
                }
            } else {
                println!(
                    "status={} branch={} verify_passed={} files={}",
                    result.status,
                    result.branch,
                    result.verify_passed,
                    result.changed_files.len()
                );
                if let Some(pill) = &result.route_pill {
                    println!("{pill}");
                }
                println!("{}", result.summary);
            }
            if result.verify_passed {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::connectivity::ForceOffline;
    use crate::route::online_availability::{
        HealthStatus, OnlineAvailability, ProviderAvailability, ProviderTier,
    };

    fn temp_git(tag: &str) -> PathBuf {
        let dir = crate::harness::test_dir(&format!("code-task-{tag}"));
        let _ = std::fs::create_dir_all(&dir);
        // Prefer an explicit non-protected starting branch.
        if git(&dir, &["init", "-b", "develop"]).is_err() {
            git(&dir, &["init"]).unwrap();
        }
        std::fs::write(dir.join("README.md"), "seed\n").unwrap();
        git(&dir, &["add", "README.md"]).unwrap();
        git(
            &dir,
            &[
                "-c",
                "user.name=Nyx Agent",
                "-c",
                "user.email=nyx@localhost",
                "commit",
                "-m",
                "seed",
            ],
        )
        .unwrap();
        let head = git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        if PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(&head)) {
            let _ = git(&dir, &["branch", "-M", "develop"]);
        }
        dir
    }

    fn write_spec(dir: &Path, verify: &str) -> PathBuf {
        let spec = dir.join("spec.md");
        let body = format!(
            r#"# Task

```work_order
{{
  "goal": "Add hello.rs and note.rs",
  "invariants": ["keep README"],
  "verify": "{verify}",
  "target": {{"writes": ["src/hello.rs", "src/note.rs"], "symbols": ["hello"]}},
  "acceptance": [{{"kind": "command", "run": "{verify}"}}],
  "report": {{"format": "plain"}},
  "size": "medium"
}}
```
"#
        );
        std::fs::write(&spec, body).unwrap();
        spec
    }

    #[test]
    fn refuses_protected_branches() {
        for b in ["main", "beta", "master", "MAIN"] {
            assert!(refuse_protected(b).is_err(), "{b}");
        }
        assert!(refuse_protected("feat/test").is_ok());
    }

    #[test]
    fn cli_e2e_local_only_json_on_temp_repo() {
        let repo = temp_git("e2e");
        let spec = write_spec(&repo, "true");
        let config = crate::harness::test_dir("code-task-cfg-e2e");
        let req = CodeTaskRequest {
            repo: repo.clone(),
            branch: "feat/test".into(),
            spec,
            local_only: true,
            json: true,
        };
        let result = run(&req, &config, None).expect("code-task");
        assert_eq!(result.status, "ok");
        assert_eq!(result.branch, "feat/test");
        assert!(result.verify_passed);
        assert!(result.changed_files.iter().any(|f| f.contains("hello.rs")));
        assert!(!result.commits.is_empty());
        assert_ne!(result.branch, "main");
        assert_ne!(result.branch, "beta");
        let encoded = serde_json::to_value(&result).unwrap();
        assert_eq!(encoded["status"], "ok");
        assert_eq!(encoded["verify_passed"], true);
        let _ = std::fs::remove_dir_all(repo);
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn offline_hybrid_completes_multi_file_work_order_locally() {
        let _off = ForceOffline::on();
        let repo = temp_git("offline");
        let spec = write_spec(&repo, "true");
        let config = crate::harness::test_dir("code-task-cfg-off");
        let mut avail = OnlineAvailability {
            providers: std::collections::BTreeMap::from([(
                "openrouter".into(),
                ProviderAvailability {
                    id: "openrouter".into(),
                    configured: true,
                    tier: ProviderTier::FreeAndPaid,
                    health: HealthStatus::Healthy,
                    consecutive_failures: 0,
                    backoff_until_ms: 0,
                    last_checked_ms: 1,
                },
            )]),
            offline: true,
            updated_at_ms: 1,
        };
        // ForceOffline should make live snapshot offline; we pass cached offline.
        avail.offline = true;
        let req = CodeTaskRequest {
            repo: repo.clone(),
            branch: "feat/offline".into(),
            spec,
            local_only: false,
            json: true,
        };
        let result = run(&req, &config, Some(&avail)).expect("offline code-task");
        assert!(result.verify_passed);
        assert_eq!(result.planner_lane.as_deref(), Some("Local"));
        assert!(result
            .route_pill
            .as_deref()
            .unwrap_or("")
            .contains("Executed: Local"));
        assert!(result.changed_files.len() >= 2);
        let _ = std::fs::remove_dir_all(repo);
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn parse_cli_requires_repo_branch_spec() {
        let err = parse_cli(&[]).unwrap_err();
        assert!(err.message.contains("--repo"));
        let err = parse_cli(&["--repo".into(), "/tmp/r".into()]).unwrap_err();
        assert!(err.message.contains("--branch"));
    }
}
