//! Pre-run checks for scheduled automations: broken connectors and
//! model-route readiness. Fail fast before a claim or a model call so a
//! broken job does not burn tokens. A check command's program is judged by
//! the shell that runs it ([`missing_command`]).

use crate::automation::Automation;
use crate::automation_check::CheckGate;

/// Why a job must not fire yet. Shown on the row and in the ran event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightBlock {
    pub reasons: Vec<String>,
}

impl PreflightBlock {
    /// One line for health and the ran event.
    pub fn line(&self) -> String {
        if self.reasons.is_empty() {
            return "Preflight failed".into();
        }
        format!("Preflight: {}", self.reasons.join("; "))
    }
}

/// Live facts the shell (or a test) supplies for one preflight pass.
#[derive(Debug, Clone)]
pub struct PreflightCtx<'a> {
    /// A model route is ready (signed in / key / local).
    pub route_ready: bool,
    /// Why the route is missing; empty when ready.
    pub route_error: &'a str,
    /// Configured connector names that are usable right now.
    pub ready_connectors: &'a [String],
    /// Configured connector names that exist but are not ready
    /// (disabled, needs sign-in, or last check failed).
    pub blocked_connectors: &'a [(String, String)],
    /// All configured connector names (ready or not).
    pub configured_connectors: &'a [String],
}

impl<'a> PreflightCtx<'a> {
    /// A context that only checks the route.
    pub fn route_only(ready: bool, error: &'a str) -> Self {
        Self {
            route_ready: ready,
            route_error: error,
            ready_connectors: &[],
            blocked_connectors: &[],
            configured_connectors: &[],
        }
    }
}

/// Stop reason on a ran event that never claimed a model turn.
pub const PREFLIGHT_STOP: &str = "preflight";

/// Whether this job will ask a model (not script-only).
pub fn needs_model_route(gate: &CheckGate, script_only: bool) -> bool {
    !script_only && !gate.no_agent
}

/// The exit code of a check whose shell could not find a command.
pub const COMMAND_NOT_FOUND: i32 = 127;

/// The error text of a check receipt.
fn receipt_stderr(receipt: &str) -> &str {
    let after = receipt.find("\nexit ").map_or(receipt, |at| &receipt[at..]);
    after
        .split_once("[stderr]")
        .map_or("", |(_, err)| err.trim())
}

fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| !l.is_empty())
}

/// The block for a check whose shell could not find a command it names.
pub fn missing_command(receipt: &str) -> Option<PreflightBlock> {
    if crate::night_check_exit_code(receipt) != COMMAND_NOT_FOUND {
        return None;
    }
    let said = first_line(receipt_stderr(receipt)).unwrap_or("the check's program");
    // bash prefixes "bash: line 1: ".
    let said = match said.strip_prefix("bash: ") {
        Some(rest) => match rest.strip_prefix("line ").and_then(|r| r.split_once(": ")) {
            Some((_, rest)) => rest,
            None => rest,
        },
        None => said,
    };
    Some(PreflightBlock {
        reasons: vec![format!("command not found: {said}")],
    })
}

/// Why a failed check failed, for the row. `None` when it passed, or exited
/// non-zero without an error message: that is how `test -f x` says "not now".
pub fn check_failure(receipt: &str) -> Option<String> {
    let code = crate::night_check_exit_code(receipt);
    if code == 0 {
        return None;
    }
    let said = first_line(receipt_stderr(receipt))?;
    Some(format!("exit {code}: {said}"))
}

/// Other words for what a configured connector serves.
const ALIASES: &[(&str, &[&str])] = &[("atlassian", &["jira", "confluence"])];

/// Connector-shaped words in `text` that match a known configured name.
pub fn mentioned_connectors<'a>(text: &str, known: &'a [String]) -> Vec<&'a str> {
    if text.trim().is_empty() || known.is_empty() {
        return Vec::new();
    }
    let padded = format!(
        " {} ",
        text.to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    ' '
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut out = Vec::new();
    for name in known {
        let needle = name.trim().to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        let aliases = ALIASES
            .iter()
            .filter(|(served_by, _)| *served_by == needle)
            .flat_map(|(_, words)| words.iter().copied());
        let named = std::iter::once(needle.as_str())
            .chain(aliases)
            .any(|word| padded.contains(&format!(" {word} ")));
        if named && !out.contains(&name.as_str()) {
            out.push(name.as_str());
        }
    }
    out
}

/// Validate `job` against live facts. A script-only job needs neither a
/// model route nor a connector. Naming a service with no connector set up
/// never blocks: the web or a command line tool may serve it.
pub fn preflight(
    job: &Automation,
    script_only: bool,
    ctx: &PreflightCtx<'_>,
) -> Option<PreflightBlock> {
    if !needs_model_route(&job.gate, script_only) {
        return None;
    }
    let mut reasons = Vec::new();

    if !ctx.route_ready {
        let why = ctx.route_error.trim();
        reasons.push(if why.is_empty() {
            "no model route (sign in or add a key)".into()
        } else {
            why.to_string()
        });
    }

    let hay = format!("{} {}", job.instructions, job.check_command);
    for name in mentioned_connectors(&hay, ctx.configured_connectors) {
        if ctx.ready_connectors.iter().any(|n| n == name) {
            continue;
        }
        if let Some((_, detail)) = ctx.blocked_connectors.iter().find(|(n, _)| n == name) {
            let detail = detail.trim();
            reasons.push(if detail.is_empty() {
                format!("connector `{name}` is not ready")
            } else {
                format!("connector `{name}` is not ready ({detail})")
            });
        }
    }

    if reasons.is_empty() {
        None
    } else {
        Some(PreflightBlock { reasons })
    }
}

/// Advance the schedule and mark health failed without counting a run.
pub fn mark_automation_preflight_failed(
    mut a: Automation,
    why: &str,
    now_ms: u64,
    clock: crate::organs::LocalClock,
) -> Automation {
    a = crate::mark_automation_failed(a, why);
    a.last_run = Some(now_ms);
    a.next_run = Some(crate::compute_next_run(&a, clock).max(now_ms.saturating_add(60_000)));
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation_check::CheckGate;
    use crate::organs::LocalClock;

    fn job(check: &str, instructions: &str, no_agent: bool) -> Automation {
        Automation {
            last_reply: String::new(),
            id: "auto-1".into(),
            name: "test".into(),
            schedule: "daily".into(),
            time: "09:00".into(),
            times: vec![],
            instructions: instructions.into(),
            heartbeat_every_min: 0,
            check_command: check.into(),
            gate: CheckGate {
                no_agent,
                ..CheckGate::default()
            },
            wait: Default::default(),
            enabled: true,
            last_run: None,
            next_run: Some(1),
            run_count: 0,
            health: Default::default(),
            lifecycle: Default::default(),
        }
    }

    #[test]
    fn missing_route_blocks_a_model_job() {
        let a = job("", "every day at 9 summarize the board", false);
        let block = preflight(
            &a,
            false,
            &PreflightCtx::route_only(false, "Sign in with Grok or add an API key."),
        )
        .expect("blocked");
        assert!(block.line().contains("Sign in with Grok"));
        assert!(preflight(&a, true, &PreflightCtx::route_only(false, "x")).is_none());
        let script = job("", "every day at 9", true);
        assert!(preflight(&script, false, &PreflightCtx::route_only(false, "x")).is_none());
    }

    #[test]
    fn a_command_the_shell_cannot_find_blocks_after_the_check() {
        let receipt = crate::run_night_check_command("definitely-not-a-real-bin-961 --help");
        let block = missing_command(&receipt).expect(&receipt);
        assert!(
            block.line().starts_with("Preflight: command not found: "),
            "{}",
            block.line()
        );
        assert!(
            block.line().contains("definitely-not-a-real-bin-961"),
            "{}",
            block.line()
        );
        let quiet = crate::run_night_check_command("exit 1");
        assert_eq!(missing_command(&quiet), None, "{quiet}");
        assert_eq!(check_failure(&quiet), None, "{quiet}");
        assert_eq!(
            missing_command("$ x\nexit 127 · 2ms\n[stderr]\nbash: line 1: x: command not found")
                .expect("blocked")
                .line(),
            "Preflight: command not found: x: command not found"
        );
        assert_eq!(
            check_failure("$ ls /x\nexit 2 · 2ms\n[stderr]\nls: cannot access '/x'\n").as_deref(),
            Some("exit 2: ls: cannot access '/x'")
        );
        assert_eq!(check_failure("$ ls\nexit 0 · 2ms\n"), None);
    }

    #[test]
    fn a_blocked_connector_fails_closed() {
        let a = job(
            "",
            "every day at 9 sync Linear issues into the board",
            false,
        );
        let configured = vec!["linear".into(), "github".into()];
        let blocked = vec![("linear".into(), "needs sign-in".into())];
        let ctx = PreflightCtx {
            route_ready: true,
            route_error: "",
            ready_connectors: &[],
            blocked_connectors: &blocked,
            configured_connectors: &configured,
        };
        let block = preflight(&a, false, &ctx).expect("blocked");
        assert!(block.line().contains("linear"), "{}", block.line());
        assert!(block.line().contains("sign-in"), "{}", block.line());

        // Configured, neither ready nor broken: nothing says it is broken.
        let a2 = job("", "every day at 9 check GitHub trending", false);
        assert_eq!(preflight(&a2, false, &ctx), None);
    }

    #[test]
    fn preflight_failed_marks_health_without_a_run_count() {
        let clock = LocalClock {
            now_ms: 1_000,
            weekday: 5,
            hour: 9,
            minute: 0,
        };
        let a = job("", "every day at 9", false);
        let failed = mark_automation_preflight_failed(a, "Preflight: no model route", 1_000, clock);
        assert_eq!(failed.run_count, 0);
        assert!(failed.health.failing());
        assert!(failed.health.error.contains("no model route"));
        assert!(failed.next_run.unwrap() > 1_000);
    }

    #[test]
    fn shell_syntax_and_unconfigured_connectors_do_not_block() {
        let ctx = PreflightCtx::route_only(true, "");
        for cmd in [
            "cd x && git status",
            "if [ -f /x ]; then echo yes; fi",
            "Get-PSDrive C",
        ] {
            assert_eq!(
                preflight(&job(cmd, "look", false), false, &ctx),
                None,
                "{cmd}"
            );
        }
        let github = job("", "every day at 9 check GitHub trending", false);
        assert_eq!(preflight(&github, false, &ctx), None);

        let configured = vec!["atlassian".to_string(), "github".to_string()];
        let ready = vec!["atlassian".to_string()];
        let blocked = vec![("github".to_string(), "needs sign-in".to_string())];
        let ctx = PreflightCtx {
            ready_connectors: &ready,
            blocked_connectors: &blocked,
            configured_connectors: &configured,
            ..ctx
        };
        let jira = job("", "every day at 9 list my Jira issues", false);
        assert_eq!(preflight(&jira, false, &ctx), None);
        let script = job("gh pr list --repo github.com/o/r", "list prs", true);
        assert_eq!(preflight(&script, true, &ctx), None);
        assert_eq!(
            preflight(&github, false, &ctx).expect("broken").line(),
            "Preflight: connector `github` is not ready (needs sign-in)"
        );
        let broken = vec![("atlassian".to_string(), "needs sign-in".to_string())];
        let ctx = PreflightCtx {
            ready_connectors: &[],
            blocked_connectors: &broken,
            ..ctx
        };
        assert_eq!(
            preflight(&jira, false, &ctx).expect("broken").line(),
            "Preflight: connector `atlassian` is not ready (needs sign-in)"
        );
    }
}
