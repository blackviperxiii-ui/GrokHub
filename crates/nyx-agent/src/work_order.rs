//! The typed work order a lead hands a helper through `spawn_subagent`.
//!
//! A work order is the whole brief: the helper starts fresh with the order
//! and the project rules, never the lead's transcript, so a smaller model
//! gets everything it needs in one place. Its acceptance checks are the same
//! [`Gate`]s a workflow step runs, so a later judge can grade the helper's
//! work against them. The result ends with a machine-readable block
//! ([`result_block`]) the lead can read without parsing prose.

use nyx_core::workflow::Gate;
use serde::Deserialize;
use serde_json::{json, Value};

/// The fields a valid order must carry, in the order a refusal names them.
pub const REQUIRED: [&str; 4] = ["goal", "acceptance", "report.format", "target"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkOrder {
    #[serde(default)]
    pub title: String,
    pub goal: String,
    #[serde(default)]
    pub context: Context,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    /// Concrete invariants the executor must preserve (one WorkOrder per task).
    #[serde(default)]
    pub invariants: Vec<String>,
    /// Primary verify command the local executor runs after edits.
    /// When empty, the first `acceptance` command check is used.
    #[serde(default)]
    pub verify: String,
    pub target: Target,
    pub acceptance: Vec<Check>,
    pub report: Report,
    #[serde(default)]
    pub size: Size,
    #[serde(default)]
    pub tier: Tier,
    /// Tasks this order builds on: helper task ids, ledger row ids or
    /// titles. In a project chat its helper waits for them and is cancelled
    /// when one fails ([`crate::ledger::resolve`]).
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// The task id this order continues.
    #[serde(default, rename = "continue")]
    pub continues: String,
    /// `none` or `worktree`, the same as the top-level `isolation`.
    #[serde(default)]
    pub isolation: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub read_first: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    #[serde(default)]
    pub writes: Vec<String>,
    #[serde(default)]
    pub reads: Vec<String>,
    /// Relevant symbols (functions, types) the planner named for the executor.
    #[serde(default)]
    pub symbols: Vec<String>,
}

/// One done-when check. Each kind is a workflow [`Gate`] under the order's
/// own name for it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Check {
    Command {
        run: String,
        #[serde(default)]
        expect: String,
        #[serde(default)]
        risky: bool,
    },
    File {
        path: String,
    },
    Ci {
        target: String,
    },
    Screenshot {
        shot: String,
        reference: String,
        max_diff_pct: u8,
    },
    Judge {
        ask: String,
        #[serde(default)]
        model: String,
    },
}

impl Check {
    pub fn gate(&self) -> Gate {
        match self {
            Self::Command { run, expect, risky } => Gate::Command {
                run: run.clone(),
                expect: expect.clone(),
                risky: *risky,
                stays_up_s: 0,
            },
            Self::File { path } => Gate::FileExists { path: path.clone() },
            Self::Ci { target } => Gate::CiGreen {
                target: target.clone(),
            },
            Self::Screenshot {
                shot,
                reference,
                max_diff_pct,
            } => Gate::ScreenshotDiff {
                shot: shot.clone(),
                reference: reference.clone(),
                max_diff_pct: *max_diff_pct,
            },
            Self::Judge { ask, model } => Gate::Reviewer {
                ask: ask.clone(),
                model: model.clone(),
            },
        }
    }

    pub(crate) fn line(&self) -> String {
        match self {
            Self::Command { run, expect, .. } if expect.is_empty() => {
                format!("`{run}` exits 0")
            }
            Self::Command { run, expect, .. } => {
                format!("`{run}` exits 0 and its output matches `{expect}`")
            }
            Self::File { path } => format!("`{path}` exists"),
            Self::Ci { target } => format!("every CI check on {target} passes"),
            Self::Screenshot {
                shot,
                reference,
                max_diff_pct,
            } => {
                format!("`{shot}` differs from `{reference}` in at most {max_diff_pct}% of pixels")
            }
            Self::Judge { ask, .. } => format!("a reviewer agrees: {ask}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub format: Format,
    #[serde(default)]
    pub max_words: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Markdown,
    Json,
    Plain,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Plain => "plain",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Worker,
    Strong,
    #[default]
    Inherit,
}

/// The `work_order` schema for the `spawn_subagent` tool.
pub fn schema() -> Value {
    schema_with("A self-contained brief; the helper sees only this and the project rules. Required: goal, acceptance (one check or more), report.format, target (writes or reads).")
}

/// [`schema`] outside normal Chat, where a project chat fills in what an
/// order leaves out and waits on `depends_on`.
pub(crate) fn code_schema() -> Value {
    schema_with("A self-contained brief. Required: goal; in a project chat the rest is filled in. depends_on: task ids or titles to wait for.")
}

fn schema_with(description: &str) -> Value {
    let list = json!({"type": "array", "items": {"type": "string"}});
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "title": {"type": "string"},
            "goal": {"type": "string"},
            "context": {
                "type": "object",
                "properties": {"facts": list, "files": list, "read_first": list},
                "additionalProperties": false
            },
            "steps": list,
            "constraints": list,
            "invariants": list,
            "verify": {"type": "string"},
            "target": {
                "type": "object",
                "properties": {"writes": list, "reads": list, "symbols": list},
                "additionalProperties": false
            },
            "acceptance": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "kind": {"type": "string", "enum": ["command", "file", "ci", "screenshot", "judge"]},
                        "run": {"type": "string"},
                        "expect": {"type": "string"},
                        "risky": {"type": "boolean"},
                        "path": {"type": "string"},
                        "target": {"type": "string"},
                        "shot": {"type": "string"},
                        "reference": {"type": "string"},
                        "max_diff_pct": {"type": "integer"},
                        "ask": {"type": "string"},
                        "model": {"type": "string"}
                    },
                    "required": ["kind"]
                }
            },
            "report": {
                "type": "object",
                "properties": {
                    "format": {"type": "string", "enum": ["markdown", "json", "plain"]},
                    "max_words": {"type": "integer"}
                },
                "additionalProperties": false
            },
            "size": {"type": "string", "enum": ["small", "medium", "large"]},
            "tier": {"type": "string", "enum": ["worker", "strong", "inherit"]},
            "depends_on": list,
            "continue": {"type": "string"},
            "isolation": {"type": "string", "enum": ["none", "worktree"]}
        },
        "additionalProperties": false
    })
}

/// The required fields `value` leaves out or leaves empty, in [`REQUIRED`]
/// order.
pub fn missing(value: &Value) -> Vec<&'static str> {
    let text = |item: Option<&Value>| {
        item.and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    let listed = |item: Option<&Value>| {
        item.and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    };
    let target = value.get("target");
    let present = [
        text(value.get("goal")),
        listed(value.get("acceptance")),
        text(value.get("report").and_then(|r| r.get("format"))),
        listed(target.and_then(|t| t.get("writes"))) || listed(target.and_then(|t| t.get("reads"))),
    ];
    REQUIRED
        .iter()
        .zip(present)
        .filter(|(_, ok)| !ok)
        .map(|(name, _)| *name)
        .collect()
}

/// Validates `value` as a work order. The error is what the lead reads: the
/// missing fields by name, or what is wrong with a field.
pub fn parse(value: &Value) -> Result<WorkOrder, String> {
    if !value.is_object() {
        return Err("work_order must be a JSON object".into());
    }
    let gaps = missing(value);
    if !gaps.is_empty() {
        return Err(format!(
            "this work order is missing {}. Add them and spawn again.",
            gaps.join(", ")
        ));
    }
    let order: WorkOrder = serde_json::from_value(value.clone())
        .map_err(|err| format!("work_order is not valid: {err}"))?;
    for (at, check) in order.acceptance.iter().enumerate() {
        if let Check::Command { run, risky, .. } = check {
            crate::workflow_gate::command_check(&format!("acceptance {}", at + 1), run, *risky)?;
        }
    }
    Ok(order)
}

fn bullets(out: &mut Vec<String>, head: &str, items: &[String]) {
    let items: Vec<&str> = items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return;
    }
    out.push(format!("{head}:"));
    out.extend(items.iter().map(|item| format!("- {item}")));
}

impl WorkOrder {
    /// The verify command for the local executor: explicit `verify`, else the
    /// first acceptance command check.
    pub fn verify_command(&self) -> Option<&str> {
        let explicit = self.verify.trim();
        if !explicit.is_empty() {
            return Some(explicit);
        }
        self.acceptance.iter().find_map(|check| match check {
            Check::Command { run, .. } if !run.trim().is_empty() => Some(run.as_str()),
            _ => None,
        })
    }

    /// Target file paths the planner named (writes first, then reads).
    pub fn target_files(&self) -> Vec<&str> {
        self.target
            .writes
            .iter()
            .chain(self.target.reads.iter())
            .map(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    /// The helper's whole task text.
    pub fn render(&self) -> String {
        let mut out = Vec::new();
        if !self.title.trim().is_empty() {
            out.push(format!("Work order: {}", self.title.trim()));
        }
        out.push(format!("Goal: {}", self.goal.trim()));
        bullets(&mut out, "Facts", &self.context.facts);
        bullets(&mut out, "Files", &self.context.files);
        bullets(&mut out, "Read first", &self.context.read_first);
        if !self.continues.trim().is_empty() {
            out.push(format!("Continues task {}.", self.continues.trim()));
        }
        let steps: Vec<&str> = self
            .steps
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !steps.is_empty() {
            out.push("Steps:".into());
            out.extend(
                steps
                    .iter()
                    .enumerate()
                    .map(|(n, s)| format!("{}. {s}", n + 1)),
            );
        }
        bullets(&mut out, "Constraints", &self.constraints);
        bullets(&mut out, "Invariants", &self.invariants);
        bullets(&mut out, "You may change", &self.target.writes);
        bullets(&mut out, "Read only", &self.target.reads);
        bullets(&mut out, "Symbols", &self.target.symbols);
        if !self.verify.trim().is_empty() {
            out.push(format!("Verify with: `{}`", self.verify.trim()));
        }
        out.push("Done when every check passes:".into());
        out.extend(
            self.acceptance
                .iter()
                .map(|check| format!("- {}", check.line())),
        );
        let limit = self
            .report
            .max_words
            .map(|n| format!(", at most {n} words"))
            .unwrap_or_default();
        out.push(format!(
            "Report as {}{limit}. Say which checks passed and which did not.",
            self.report.format.name()
        ));
        out.join("\n")
    }

    pub fn title_line(&self) -> &str {
        if self.title.trim().is_empty() {
            self.goal.trim()
        } else {
            self.title.trim()
        }
    }
}

/// The machine-readable line that ends a work order helper's result.
/// `status` is one of done, partial, failed, stopped; `report` is the
/// helper's own last words.
pub fn result_block(
    order: &WorkOrder,
    task_id: &str,
    status: &str,
    report: &str,
    verification: Option<Value>,
) -> String {
    let mut block = json!({
        "status": status,
        "task_id": task_id,
        "report": {
            "format": order.report.format.name(),
            "max_words": order.report.max_words,
            "words": report.split_whitespace().count(),
            "ok": report_defects(order, report).is_empty(),
        },
        "acceptance": order.acceptance.iter().map(Check::gate).collect::<Vec<_>>(),
    });
    if let Some(verification) = verification {
        block["verification"] = verification;
    }
    format!("result block: {block}")
}

/// How a helper's last words miss the order's report contract: empty, over
/// its word limit, or not JSON when JSON was asked for. None when they meet it.
pub fn report_defects(order: &WorkOrder, report: &str) -> Vec<String> {
    let report = report.trim();
    if report.is_empty() {
        return vec!["the report is empty".into()];
    }
    let mut defects = Vec::new();
    let words = report.split_whitespace().count();
    if let Some(max) = order.report.max_words.filter(|max| words > *max as usize) {
        defects.push(format!(
            "the report runs {words} words, over its {max}-word limit"
        ));
    }
    if order.report.format == Format::Json
        && serde_json::from_str::<Value>(unfence(report)).is_err()
    {
        defects.push("the report is not valid JSON".into());
    }
    defects
}

/// A report wrapped in one code fence, without the fence.
fn unfence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let body = rest.split_once('\n').map_or("", |(_, body)| body);
    body.trim_end().strip_suffix("```").unwrap_or(body).trim()
}

#[path = "work_order_fill.rs"]
mod fill;
pub(crate) use fill::{check_filled, fill, Did, Filled};

#[cfg(test)]
#[path = "work_order_tests.rs"]
mod tests;
