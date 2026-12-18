//! Order 0.1195 Slice 3: Hybrid online-planner / slim-local-executor loop.
//!
//! - The planner (online model) emits a tightly scoped step list compatible
//!   with 0.118's `todo_write` (`id`, `content`, `status`, `how`, `source`).
//! - Each step specifies target files, allowed tools, and a done check.
//! - The local executor runs one step at a time using [`crate::slim_profile`]
//!   and only that step's allowed tools.
//! - Two consecutive failures on a step or any scope violation (disallowed
//!   tool or out-of-scope path) escalates immediately to the online planner /
//!   executor with rule tag [`ESCALATE_RULE`] (`"auto:plan_execute_escalate"`).
//! - Preserves 0.117 Code sidecar ownership: Chat never takes Code's sidecar.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{ContentPart, InputItem};
use crate::session_tools::TodoItem;

pub const PLAN_EXECUTE_RULE: &str = "auto:plan_execute";
pub const ESCALATE_RULE: &str = "auto:plan_execute_escalate";
/// Local lead hands a heavy subtask to an online worker when online is usable.
pub const LOCAL_ESCALATE_ONLINE_RULE: &str = "auto:local_escalate_online";
/// Online lead hands an eligible (small) subtask to a local worker.
pub const DELEGATE_LOCAL_RULE: &str = "auto:delegate_local";
pub const MAX_LOCAL_ATTEMPTS_PER_STEP: u32 = 2;

/// Where one hybrid step should run, with the rule id that chose it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepRoute {
    Local { rule: &'static str },
    Online { rule: &'static str },
}

/// Bidirectional hybrid pick for one step.
///
/// - Online lead + light step → local worker ([`DELEGATE_LOCAL_RULE`]).
/// - Online lead + heavy step, or any escalate path → online ([`ESCALATE_RULE`] /
///   planner online).
/// - Local lead + heavy step + online usable → online ([`LOCAL_ESCALATE_ONLINE_RULE`]).
/// - Local lead + light step → stay local ([`PLAN_EXECUTE_RULE`]).
pub fn route_step(lead_is_local: bool, online_usable: bool, step_heavy: bool) -> StepRoute {
    match (lead_is_local, online_usable, step_heavy) {
        (false, _, false) => StepRoute::Local {
            rule: DELEGATE_LOCAL_RULE,
        },
        (false, true, true) => StepRoute::Online {
            rule: ESCALATE_RULE,
        },
        (false, false, true) => StepRoute::Local {
            rule: PLAN_EXECUTE_RULE,
        },
        (true, true, true) => StepRoute::Online {
            rule: LOCAL_ESCALATE_ONLINE_RULE,
        },
        (true, _, false) => StepRoute::Local {
            rule: PLAN_EXECUTE_RULE,
        },
        (true, false, true) => StepRoute::Local {
            rule: PLAN_EXECUTE_RULE,
        },
    }
}

/// Human-readable hybrid reason using unified profile selection metadata.
///
/// Prefers local `why` / `best_for` / speed / cost_efficiency for light steps and
/// online flagship profiles only when the step is heavy.
pub fn route_step_reason(
    step: &HybridStep,
    lead_is_local: bool,
    online_usable: bool,
    local_why: Option<&str>,
    local_best_for: &[String],
    local_speed_tier: Option<&str>,
    local_cost_efficiency: Option<u8>,
    online_why: Option<&str>,
) -> String {
    let route = route_step(lead_is_local, online_usable, step_is_heavy(step));
    let heavy = step_is_heavy(step);
    let fit = if heavy {
        local_best_for
            .iter()
            .any(|t| matches!(t.as_str(), "reasoning" | "hard_code" | "agentic" | "hardest"))
    } else {
        local_best_for.iter().any(|t| {
            matches!(
                t.as_str(),
                "chat_quick" | "chat" | "code" | "tools" | "classification"
            )
        })
    };
    match route {
        StepRoute::Local { rule } if rule == DELEGATE_LOCAL_RULE => {
            let mut bits = vec!["delegate light step to local".to_string()];
            if let Some(w) = local_why.map(str::trim).filter(|s| !s.is_empty()) {
                bits.push(w.to_string());
            }
            if let Some(st) = local_speed_tier {
                bits.push(format!("speed={st}"));
            }
            if let Some(ce) = local_cost_efficiency {
                bits.push(format!("cost_eff={ce}"));
            }
            if fit {
                bits.push("best_for matches light work".into());
            }
            bits.join("; ")
        }
        StepRoute::Online { rule } if rule == LOCAL_ESCALATE_ONLINE_RULE => {
            let mut bits = vec!["escalate heavy local step online".to_string()];
            if let Some(w) = online_why.map(str::trim).filter(|s| !s.is_empty()) {
                bits.push(w.to_string());
            }
            bits.join("; ")
        }
        StepRoute::Online { rule } if rule == ESCALATE_RULE => {
            let mut bits = vec!["keep heavy step online".to_string()];
            if let Some(w) = online_why.map(str::trim).filter(|s| !s.is_empty()) {
                bits.push(w.to_string());
            }
            bits.join("; ")
        }
        StepRoute::Local { .. } => {
            let mut bits = vec!["stay on local lead".to_string()];
            if let Some(w) = local_why.map(str::trim).filter(|s| !s.is_empty()) {
                bits.push(w.to_string());
            }
            bits.join("; ")
        }
        StepRoute::Online { .. } => "run online".into(),
    }
}

/// Heuristic: a step is heavy when its title/how names multi-file, design,
/// proof, migration, or architecture work the local lead should escalate.
pub fn step_is_heavy(step: &HybridStep) -> bool {
    let blob = format!("{} {}", step.title, step.how).to_lowercase();
    const MARKERS: &[&str] = &[
        "multi-file",
        "across files",
        "architecture",
        "migrate",
        "migration",
        "redesign",
        "prove",
        "proof",
        "schema",
        "refactor whole",
        "entire crate",
        "whole crate",
        "system design",
        "deadlock",
        "race condition",
    ];
    MARKERS.iter().any(|m| blob.contains(m))
        || step.target_files.len() >= 4
        || step.allowed_tools.iter().any(|t| t == "run_terminal_command")
            && step.target_files.len() >= 2
}

/// One tightly scoped step generated by the online planner for local execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HybridStep {
    pub id: String,
    pub title: String,
    pub how: String,
    pub target_files: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub done_check: String,
}

impl HybridStep {
    /// Render `TodoItem` preserving `0.118`'s `how` field and step scope markers.
    pub fn to_todo_item(&self, status: &str) -> TodoItem {
        let files = if self.target_files.is_empty() {
            "any".to_string()
        } else {
            self.target_files.join(", ")
        };
        let tools = if self.allowed_tools.is_empty() {
            "none".to_string()
        } else {
            self.allowed_tools.join(", ")
        };
        TodoItem {
            id: self.id.clone(),
            content: self.title.clone(),
            status: status.to_string(),
            how: Some(format!(
                "{} | Files: {} | Tools: {} | Done: {}",
                self.how.trim(),
                files,
                tools,
                self.done_check.trim()
            )),
            source: Some("hybrid_planner".to_string()),
            ..TodoItem::default()
        }
    }

    /// Parse back from a planner-written [`TodoItem`].
    pub fn from_todo_item(item: &TodoItem) -> Self {
        let raw_how = item.how.as_deref().unwrap_or("").trim();
        let mut how_main = raw_how.to_string();
        let mut target_files = Vec::new();
        let mut allowed_tools = Vec::new();
        let mut done_check = String::new();

        if raw_how.contains(" | Files: ") {
            let mut parts = raw_how.split(" | ");
            if let Some(first) = parts.next() {
                how_main = first.trim().to_string();
            }
            for seg in parts {
                if let Some(rest) = seg.strip_prefix("Files:") {
                    let rest = rest.trim();
                    if rest != "any" && !rest.is_empty() {
                        target_files = rest
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                } else if let Some(rest) = seg.strip_prefix("Tools:") {
                    let rest = rest.trim();
                    if rest != "none" && !rest.is_empty() {
                        allowed_tools = rest
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                } else if let Some(rest) = seg.strip_prefix("Done:") {
                    done_check = rest.trim().to_string();
                }
            }
        }

        Self {
            id: item.id.clone(),
            title: item.content.clone(),
            how: how_main,
            target_files,
            allowed_tools,
            done_check,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EscalationReason {
    TwoConsecutiveFailures { step_id: String, last_error: String },
    ScopeViolation { step_id: String, detail: String },
    CodeHoldsSidecar { step_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepAttempt {
    pub tool_calls: Vec<(String, Value)>,
    pub done_passed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridRunOutcome {
    pub rule: &'static str,
    pub completed_steps: Vec<String>,
    pub escalated: Vec<EscalationReason>,
    pub todos: Vec<TodoItem>,
}

fn is_windows_drive_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn strip_workspace_prefix<'a>(s: &'a str, ws_trimmed: &str) -> Option<&'a str> {
    if ws_trimmed.is_empty() || s.len() < ws_trimmed.len() || !s.is_char_boundary(ws_trimmed.len())
    {
        return None;
    }
    let head = &s[..ws_trimmed.len()];
    let matched = if cfg!(windows) || is_windows_drive_abs(ws_trimmed) {
        head.eq_ignore_ascii_case(ws_trimmed)
    } else {
        head == ws_trimmed
    };
    if !matched {
        return None;
    }
    let rest = &s[ws_trimmed.len()..];
    (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/'))
}

fn norm_rel(raw: &str, workspace: &Path) -> Option<String> {
    let ws_norm = workspace.to_string_lossy().replace('\\', "/");
    let ws_trimmed = ws_norm.trim_end_matches('/');
    let mut s = raw.trim().replace('\\', "/");
    if ws_norm == "/" {
        if let Some(stripped) = s.strip_prefix('/') {
            s = stripped.trim_start_matches('/').to_string();
        } else if is_windows_drive_abs(&s) {
            return None;
        }
    } else if let Some(stripped) = strip_workspace_prefix(&s, ws_trimmed) {
        s = stripped.to_string();
    } else if s.starts_with('/') || is_windows_drive_abs(&s) {
        return None;
    }
    let trailing_slash = s.ends_with('/') && s.len() > 1;
    let mut parts = Vec::new();
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let mut joined = parts.join("/");
    if trailing_slash && !joined.is_empty() {
        joined.push('/');
    }
    Some(joined)
}

fn path_in_scope(candidate: &str, allowed_targets: &[String], workspace: &Path) -> bool {
    if allowed_targets.is_empty() {
        return true;
    }
    let Some(rel) = norm_rel(candidate, workspace) else {
        return false;
    };
    allowed_targets.iter().any(|t| {
        let Some(pat) = norm_rel(t, workspace) else {
            return false;
        };
        let dir_prefix = pat.trim_end_matches('/');
        rel == pat
            || (pat.ends_with('/') && (rel == dir_prefix || rel.starts_with(&pat)))
            || (!pat.ends_with('/') && rel.starts_with(&format!("{pat}/")))
    })
}

/// Look up the currently active (`in_progress`) hybrid planner step for `session`.
pub fn active_step_for_session(session: &str) -> Option<HybridStep> {
    if session.is_empty() {
        return None;
    }
    crate::session_tools::todos_for(session)
        .into_iter()
        .find(|t| {
            t.status == "in_progress"
                && (t.source.as_deref() == Some("hybrid_planner")
                    || t.how
                        .as_deref()
                        .is_some_and(|h| h.contains(" | Files: ") && h.contains(" | Tools: ")))
        })
        .map(|t| HybridStep::from_todo_item(&t))
}

/// If `session` has an active hybrid step with `allowed_tools`, narrow `tools`
/// strictly to that step's allowed tool names.
pub fn apply_session_step_scope(session: &str, tools: &mut Vec<Value>) {
    let Some(step) = active_step_for_session(session) else {
        return;
    };
    if step.allowed_tools.is_empty() {
        return;
    }
    *tools = scope_tools(tools, &step);
}

/// Restrict tool schemas strictly to the step's `allowed_tools`.
pub fn scope_tools(all_tools: &[Value], step: &HybridStep) -> Vec<Value> {
    all_tools
        .iter()
        .filter(|t| {
            t["name"]
                .as_str()
                .is_some_and(|n| step.allowed_tools.iter().any(|a| a == n))
        })
        .cloned()
        .collect()
}

/// Verify that a tool call stays within `step.allowed_tools` and `step.target_files`.
pub fn check_tool_scope(
    step: &HybridStep,
    tool_name: &str,
    args: &Value,
    workspace: &Path,
) -> Result<(), EscalationReason> {
    if !step.allowed_tools.iter().any(|t| t == tool_name) {
        return Err(EscalationReason::ScopeViolation {
            step_id: step.id.clone(),
            detail: format!(
                "tool `{tool_name}` is outside step `{}` allowed_tools",
                step.id
            ),
        });
    }
    if crate::tools::is_path_tool(tool_name) && !step.target_files.is_empty() {
        if let Some(raw_path) = crate::tools::tool_path_arg(tool_name, args) {
            if !path_in_scope(&raw_path, &step.target_files, workspace) {
                return Err(EscalationReason::ScopeViolation {
                    step_id: step.id.clone(),
                    detail: format!(
                        "path `{raw_path}` is outside step `{}` target_files",
                        step.id
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Build the per-step slim system + user prompt and strictly scoped tools for the local executor.
pub fn build_local_step_request(
    base_system_prompt: &str,
    step: &HybridStep,
    all_tools: &[Value],
) -> (Vec<InputItem>, Vec<Value>) {
    let ask = format!(
        "Step {}: {}\nHow: {}\nTarget files: {}\nDone check: {}",
        step.id,
        step.title,
        step.how,
        step.target_files.join(", "),
        step.done_check
    );
    let mut input = vec![
        InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(base_system_prompt.to_string())],
        },
        InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(ask.clone())],
        },
    ];
    let _ = crate::slim_profile::apply_slim_local_profile(&mut input, &ask);
    let tools = scope_tools(all_tools, step);
    (input, tools)
}

/// Execute a multi-step plan sequentially:
/// - one step at a time on the local slim executor with only that step's tools,
/// - 2 failures or any scope violation escalates to `online_fallback` with [`ESCALATE_RULE`],
/// - respects 0.117 Code sidecar ownership (`!is_code_session && code_holds_sidecar`).
pub fn execute_hybrid_plan<FLocal, FOnline>(
    is_code_session: bool,
    workspace: &Path,
    base_system_prompt: &str,
    all_tools: &[Value],
    steps: &[HybridStep],
    mut run_local: FLocal,
    mut run_online: FOnline,
) -> HybridRunOutcome
where
    FLocal: FnMut(&HybridStep, &[InputItem], &[Value], u32) -> StepAttempt,
    FOnline: FnMut(&HybridStep, &EscalationReason) -> Result<(), String>,
{
    let mut todos: Vec<TodoItem> = steps.iter().map(|s| s.to_todo_item("pending")).collect();
    let mut completed_steps = Vec::new();
    let mut escalated = Vec::new();
    let mut any_escalated = false;

    for (idx, step) in steps.iter().enumerate() {
        if let Some(item) = todos.get_mut(idx) {
            item.status = "in_progress".to_string();
        }

        if !is_code_session && super::local_sidecar::code_holds_sidecar() {
            let reason = EscalationReason::CodeHoldsSidecar {
                step_id: step.id.clone(),
            };
            any_escalated = true;
            if run_online(step, &reason).is_ok() {
                completed_steps.push(step.id.clone());
                if let Some(item) = todos.get_mut(idx) {
                    item.status = "completed".to_string();
                }
            } else if let Some(item) = todos.get_mut(idx) {
                item.status = "cancelled".to_string();
            }
            escalated.push(reason);
            continue;
        }

        let (step_input, step_tools) =
            build_local_step_request(base_system_prompt, step, all_tools);
        let mut step_done = false;
        let mut esc_reason: Option<EscalationReason> = None;

        for attempt_idx in 1..=MAX_LOCAL_ATTEMPTS_PER_STEP {
            let attempt = run_local(step, &step_input, &step_tools, attempt_idx);

            if let Some(violation) = attempt
                .tool_calls
                .iter()
                .find_map(|(name, args)| check_tool_scope(step, name, args, workspace).err())
            {
                esc_reason = Some(violation);
                break;
            }

            if attempt.done_passed && attempt.error.is_none() {
                step_done = true;
                break;
            }

            if attempt_idx == MAX_LOCAL_ATTEMPTS_PER_STEP {
                esc_reason = Some(EscalationReason::TwoConsecutiveFailures {
                    step_id: step.id.clone(),
                    last_error: attempt
                        .error
                        .unwrap_or_else(|| "done_check failed twice".to_string()),
                });
            }
        }

        if step_done {
            completed_steps.push(step.id.clone());
            if let Some(item) = todos.get_mut(idx) {
                item.status = "completed".to_string();
            }
            continue;
        }

        if let Some(reason) = esc_reason {
            any_escalated = true;
            let online_ok = run_online(step, &reason).is_ok();
            escalated.push(reason);
            if online_ok {
                completed_steps.push(step.id.clone());
                if let Some(item) = todos.get_mut(idx) {
                    item.status = "completed".to_string();
                }
            } else if let Some(item) = todos.get_mut(idx) {
                item.status = "cancelled".to_string();
            }
        }
    }

    HybridRunOutcome {
        rule: if any_escalated {
            ESCALATE_RULE
        } else {
            PLAN_EXECUTE_RULE
        },
        completed_steps,
        escalated,
        todos,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_steps() -> Vec<HybridStep> {
        vec![
            HybridStep {
                id: "step-1".into(),
                title: "Rename helper in live.rs".into(),
                how: "Update pick helper signature using search_replace".into(),
                target_files: vec!["crates/nyx-agent/src/route/live.rs".into()],
                allowed_tools: vec!["read_file".into(), "search_replace".into()],
                done_check: "search_replace succeeded".into(),
            },
            HybridStep {
                id: "step-2".into(),
                title: "Verify unit test".into(),
                how: "Run targeted route unit test".into(),
                target_files: vec!["crates/nyx-agent/src/route/live.rs".into()],
                allowed_tools: vec!["read_file".into(), "run_terminal_command".into()],
                done_check: "test result: ok".into(),
            },
        ]
    }

    fn all_coding_tools() -> Vec<Value> {
        vec![
            json!({"name": "read_file"}),
            json!({"name": "search_replace"}),
            json!({"name": "write"}),
            json!({"name": "run_terminal_command"}),
            json!({"name": "notion__notion-search"}),
        ]
    }

    #[test]
    fn todo_roundtrip_preserves_how_files_tools_and_done_check() {
        let step = &sample_steps()[0];
        let todo = step.to_todo_item("pending");
        assert_eq!(todo.id, "step-1");
        assert_eq!(todo.source.as_deref(), Some("hybrid_planner"));
        let decoded = HybridStep::from_todo_item(&todo);
        assert_eq!(decoded, *step);
    }

    #[test]
    fn bidirectional_step_route_records_both_directions() {
        // Online lead delegates a light step locally.
        assert_eq!(
            route_step(false, true, false),
            StepRoute::Local {
                rule: DELEGATE_LOCAL_RULE
            }
        );
        // Online lead keeps / escalates a heavy step online.
        assert_eq!(
            route_step(false, true, true),
            StepRoute::Online {
                rule: ESCALATE_RULE
            }
        );
        // Local lead escalates a heavy subtask online when online is usable.
        assert_eq!(
            route_step(true, true, true),
            StepRoute::Online {
                rule: LOCAL_ESCALATE_ONLINE_RULE
            }
        );
        // Local lead keeps a light step on-device.
        assert_eq!(
            route_step(true, true, false),
            StepRoute::Local {
                rule: PLAN_EXECUTE_RULE
            }
        );
        // Offline: local lead cannot escalate — stays local.
        assert_eq!(
            route_step(true, false, true),
            StepRoute::Local {
                rule: PLAN_EXECUTE_RULE
            }
        );
        let heavy = HybridStep {
            id: "h".into(),
            title: "Migrate schema across files".into(),
            how: "multi-file migration".into(),
            target_files: vec!["a.rs".into(), "b.rs".into(), "c.rs".into(), "d.rs".into()],
            allowed_tools: vec!["search_replace".into()],
            done_check: "compiles".into(),
        };
        assert!(step_is_heavy(&heavy));
        assert!(!step_is_heavy(&sample_steps()[0]));
    }

    #[test]
    fn hybrid_route_reason_uses_profile_selection_metadata() {
        let light = sample_steps()[0].clone();
        let reason = route_step_reason(
            &light,
            false,
            true,
            Some("Smallest everyday local; keep warm for instant light asks."),
            &["chat_quick".into(), "chat".into()],
            Some("instant"),
            Some(98),
            Some("xAI flagship for hard agentic work"),
        );
        assert!(reason.contains("delegate light step to local"), "{reason}");
        assert!(reason.contains("speed=instant"), "{reason}");
        assert!(reason.contains("cost_eff=98"), "{reason}");
        assert!(reason.contains("best_for matches light work"), "{reason}");

        let heavy = HybridStep {
            id: "h".into(),
            title: "Migrate schema across files".into(),
            how: "multi-file migration".into(),
            target_files: vec!["a.rs".into(), "b.rs".into(), "c.rs".into(), "d.rs".into()],
            allowed_tools: vec!["search_replace".into()],
            done_check: "compiles".into(),
        };
        let escalate = route_step_reason(
            &heavy,
            true,
            true,
            Some("local mid"),
            &["chat".into()],
            Some("fast"),
            Some(70),
            Some("Strong coding/long workhorse; skip for tiny chat."),
        );
        assert!(escalate.contains("escalate heavy local step online"), "{escalate}");
        assert!(escalate.contains("Strong coding"), "{escalate}");
    }

    #[test]
    fn hybrid_runs_one_step_at_a_time_with_only_step_tools_and_completes() {
        let ws = Path::new("C:/repo");
        let steps = sample_steps();
        let all_tools = all_coding_tools();
        let mut seen_tool_sets: Vec<Vec<String>> = Vec::new();
        let mut online_calls = 0usize;

        let out = execute_hybrid_plan(
            true,
            ws,
            "System intro.\n\n<code_skills>\n\n### av-qa-walkthrough\n\nhuge av body\n</code_skills>",
            &all_tools,
            &steps,
            |step, input, tools, attempt| {
                assert_eq!(attempt, 1);
                let sys = match &input[0] {
                    InputItem::Message { content, .. } => match &content[0] {
                        ContentPart::InputText(t) => t,
                        _ => panic!("text"),
                    },
                    _ => panic!("sys"),
                };
                assert!(!sys.contains("huge av body"), "step must use slim profile");
                let names: Vec<String> = tools
                    .iter()
                    .filter_map(|v| v["name"].as_str().map(str::to_string))
                    .collect();
                seen_tool_sets.push(names);
                if step.id == "step-1" {
                    StepAttempt {
                        tool_calls: vec![(
                            "search_replace".into(),
                            json!({"file_path": "crates/nyx-agent/src/route/live.rs"}),
                        )],
                        done_passed: true,
                        error: None,
                    }
                } else {
                    StepAttempt {
                        tool_calls: vec![("run_terminal_command".into(), json!({"command": "cargo test"}))],
                        done_passed: true,
                        error: None,
                    }
                }
            },
            |_step, _reason| {
                online_calls += 1;
                Ok(())
            },
        );

        assert_eq!(out.rule, "auto:plan_execute");
        assert_eq!(online_calls, 0);
        assert_eq!(out.completed_steps, vec!["step-1", "step-2"]);
        assert_eq!(
            seen_tool_sets,
            vec![
                vec!["read_file".to_string(), "search_replace".to_string()],
                vec!["read_file".to_string(), "run_terminal_command".to_string()],
            ]
        );
        assert!(out.todos.iter().all(|t| t.status == "completed"));
    }

    #[test]
    fn two_failures_on_step_escalates_online_with_literal_rule_tag() {
        let ws = Path::new("C:/repo");
        let steps = sample_steps();
        let all_tools = all_coding_tools();
        let mut local_attempts_for_step1 = 0u32;
        let mut escalated_to_online = Vec::new();

        let out = execute_hybrid_plan(
            true,
            ws,
            "System intro.",
            &all_tools,
            &steps,
            |step, _input, _tools, _attempt| {
                if step.id == "step-1" {
                    local_attempts_for_step1 += 1;
                    StepAttempt {
                        tool_calls: vec![(
                            "read_file".into(),
                            json!({"target_file": "crates/nyx-agent/src/route/live.rs"}),
                        )],
                        done_passed: false,
                        error: Some("edit mismatch".into()),
                    }
                } else {
                    StepAttempt {
                        tool_calls: vec![("run_terminal_command".into(), json!({"command": "ok"}))],
                        done_passed: true,
                        error: None,
                    }
                }
            },
            |step, reason| {
                escalated_to_online.push((step.id.clone(), reason.clone()));
                Ok(())
            },
        );

        assert_eq!(local_attempts_for_step1, 2);
        assert_eq!(out.rule, "auto:plan_execute_escalate");
        assert_eq!(
            escalated_to_online,
            vec![(
                "step-1".to_string(),
                EscalationReason::TwoConsecutiveFailures {
                    step_id: "step-1".into(),
                    last_error: "edit mismatch".into(),
                }
            )]
        );
        assert_eq!(out.completed_steps, vec!["step-1", "step-2"]);
    }

    #[test]
    fn scope_violation_on_file_or_tool_escalates_immediately_without_retrying() {
        let ws = Path::new("C:/repo");
        let steps = vec![sample_steps()[0].clone()];
        let all_tools = all_coding_tools();

        // Out-of-scope file write escalates immediately on attempt 1.
        let mut file_attempts = 0u32;
        let file_out = execute_hybrid_plan(
            true,
            ws,
            "System intro.",
            &all_tools,
            &steps,
            |_step, _input, _tools, _attempt| {
                file_attempts += 1;
                StepAttempt {
                    tool_calls: vec![(
                        "search_replace".into(),
                        json!({"file_path": "crates/grokhub-app/src/main.rs"}),
                    )],
                    done_passed: true,
                    error: None,
                }
            },
            |_step, _reason| Ok(()),
        );
        assert_eq!(file_attempts, 1);
        assert_eq!(file_out.rule, "auto:plan_execute_escalate");
        assert!(matches!(
            file_out.escalated.first(),
            Some(EscalationReason::ScopeViolation { .. })
        ));

        // Disallowed tool call escalates immediately on attempt 1.
        let mut tool_attempts = 0u32;
        let tool_out = execute_hybrid_plan(
            true,
            ws,
            "System intro.",
            &all_tools,
            &steps,
            |_step, _input, _tools, _attempt| {
                tool_attempts += 1;
                StepAttempt {
                    tool_calls: vec![("run_terminal_command".into(), json!({"command": "rm -rf"}))],
                    done_passed: true,
                    error: None,
                }
            },
            |_step, _reason| Ok(()),
        );
        assert_eq!(tool_attempts, 1);
        assert_eq!(tool_out.rule, "auto:plan_execute_escalate");
        assert!(matches!(
            tool_out.escalated.first(),
            Some(EscalationReason::ScopeViolation { .. })
        ));
    }

    #[test]
    fn chat_hybrid_never_steals_sidecar_held_by_code() {
        let ws = Path::new("C:/repo");
        let steps = vec![sample_steps()[0].clone()];
        let all_tools = all_coding_tools();
        let prev = super::super::local_sidecar::holder();
        super::super::local_sidecar::set_holder(super::super::local_sidecar::SidecarHolder::Code);

        let mut local_runs = 0usize;
        let out = execute_hybrid_plan(
            false,
            ws,
            "System intro.",
            &all_tools,
            &steps,
            |_step, _input, _tools, _attempt| {
                local_runs += 1;
                StepAttempt {
                    tool_calls: vec![],
                    done_passed: true,
                    error: None,
                }
            },
            |_step, reason| {
                assert!(matches!(reason, EscalationReason::CodeHoldsSidecar { .. }));
                Ok(())
            },
        );

        match prev {
            Some(h) => super::super::local_sidecar::set_holder(h),
            None => super::super::local_sidecar::clear_holder(),
        }

        assert_eq!(local_runs, 0);
        assert_eq!(out.rule, "auto:plan_execute_escalate");
    }

    #[test]
    fn todo_write_seeds_active_hybrid_step_and_narrows_session_tools() {
        let session = "hybrid-todo-scope-test";
        let steps = sample_steps();
        let todos = vec![
            steps[0].to_todo_item("in_progress"),
            steps[1].to_todo_item("pending"),
        ];
        let args = json!({ "todos": todos }).to_string();
        let cancel = crate::CancelToken::new();
        let halted = || false;
        let _res = crate::session_tools::try_run(crate::session_tools::SessionCall {
            name: "todo_write",
            arguments: &args,
            session,
            attended: false,
            cancel: &cancel,
            halted: &halted,
            on_event: &mut |_| {},
        });

        let active = active_step_for_session(session).expect("active step");
        assert_eq!(active.id, "step-1");
        let mut tools = all_coding_tools();
        apply_session_step_scope(session, &mut tools);
        let names: Vec<&str> = tools.iter().filter_map(|v| v["name"].as_str()).collect();
        assert_eq!(names, vec!["read_file", "search_replace"]);
    }

    #[test]
    fn path_in_scope_rejects_parent_traversal_escape() {
        let ws = Path::new("/repo");
        assert!(!path_in_scope("src/../../etc/passwd", &["src/".into()], ws));
        assert!(!path_in_scope("../secret", &["src/".into()], ws));
        assert!(path_in_scope("src/nested/../main.rs", &["src/".into()], ws));
    }

    #[test]
    fn path_in_scope_rejects_outside_absolute_paths_and_accepts_windows_workspace_prefix() {
        let unix_ws = Path::new("/repo");
        assert!(!path_in_scope("/src/main.rs", &["src/".into()], unix_ws));
        assert!(!path_in_scope("/etc/passwd", &["etc/".into()], unix_ws));
        assert!(path_in_scope(
            "/repo/src/main.rs",
            &["src/".into()],
            unix_ws
        ));

        let win_ws = Path::new("C:\\Repo");
        assert!(path_in_scope(
            "c:\\repo\\src\\main.rs",
            &["src/".into()],
            win_ws
        ));
        assert!(!path_in_scope(
            "D:\\repo\\src\\main.rs",
            &["src/".into()],
            win_ws
        ));
        assert!(!path_in_scope("/src/main.rs", &["src/".into()], win_ws));
    }

    #[test]
    fn code_holds_sidecar_failed_online_marks_todo_cancelled() {
        let ws = Path::new("C:/repo");
        let steps = vec![sample_steps()[0].clone()];
        let all_tools = all_coding_tools();
        let prev = super::super::local_sidecar::holder();
        super::super::local_sidecar::set_holder(super::super::local_sidecar::SidecarHolder::Code);

        let out = execute_hybrid_plan(
            false,
            ws,
            "System intro.",
            &all_tools,
            &steps,
            |_step, _input, _tools, _attempt| unreachable!("must not run locally"),
            |_step, _reason| Err("online failed".into()),
        );

        match prev {
            Some(h) => super::super::local_sidecar::set_holder(h),
            None => super::super::local_sidecar::clear_holder(),
        }

        assert!(out.completed_steps.is_empty());
        assert_eq!(out.todos[0].status, "cancelled");
    }
}
