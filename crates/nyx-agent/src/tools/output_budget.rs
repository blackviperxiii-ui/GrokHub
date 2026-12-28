//! Per-run tool-output char budget derived from the live context window.
//!
//! Default: 10% of the context as tokens, at least 1k tokens, at most today's
//! 20k chars (5k tokens × 4 chars/token). Windows ≥ 64k keep 20k. An optional
//! `{config}/tool_output_budget.toml` `max_chars` overrides the formula.

use std::cell::Cell;
use std::path::Path;

/// Today's fixed shell head+tail budget; also the ceiling of the formula.
pub const MAX_CHARS: usize = 20_000;
const MIN_TOKENS: u64 = 1_000;
const CHARS_PER_TOKEN: u64 = 4;
/// Floor of the formula (1k tokens × 4 chars/token) and the safe default when unbound.
pub const MIN_CHARS: usize = (MIN_TOKENS * CHARS_PER_TOKEN) as usize;
/// Smallest explicit context window corresponding to [`MIN_CHARS`] (10% = 1k tokens).
pub const MIN_CONTEXT_TOKENS: u64 = MIN_TOKENS * 10;
/// Smallest context window that gets the whole [`MAX_CHARS`]. For a caller
/// that clips what the model sees itself, so a tool doesn't cut it first.
pub const FULL_CONTEXT_TOKENS: u64 = MAX_CHARS as u64 / CHARS_PER_TOKEN * 10;
const CONFIG_NAME: &str = "tool_output_budget.toml";

thread_local! {
    /// Bound for this tool-dispatch scope. `0` means unbound → [`MIN_CHARS`].
    static CONTEXT_LENGTH: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
static LAST_DISPATCH_BOUND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Record whether `output_budget` was bound when a tool dispatch ran (tests only).
#[cfg(test)]
pub(crate) fn note_dispatch() {
    let state = if is_bound() { 2 } else { 1 };
    LAST_DISPATCH_BOUND.store(state, std::sync::atomic::Ordering::SeqCst);
}

/// Clear and read whether the most recent tool dispatch ran with a bound budget.
#[cfg(test)]
pub(crate) fn take_last_dispatch_bound() -> Option<bool> {
    match LAST_DISPATCH_BOUND.swap(0, std::sync::atomic::Ordering::SeqCst) {
        2 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Drops the previous context binding when the scope ends.
pub struct BindGuard {
    prev: u64,
}

impl Drop for BindGuard {
    fn drop(&mut self) {
        CONTEXT_LENGTH.with(|c| c.set(self.prev));
    }
}

/// Bind `context_length` for tool calls on this thread until the guard drops.
pub fn bind(context_length: u64) -> BindGuard {
    let prev = CONTEXT_LENGTH.with(|c| c.replace(context_length));
    BindGuard { prev }
}

/// Active context length bound for tool calls on the current thread (`0` if unbound).
pub fn current_context_length() -> u64 {
    CONTEXT_LENGTH.with(|c| c.get())
}

/// True when a non-zero context window is currently bound on this thread.
#[cfg(test)]
pub fn is_bound() -> bool {
    current_context_length() > 0
}

/// Char budget for this run: config override, else formula on the bound window.
pub fn current_chars() -> usize {
    if let Some(n) = override_chars(&crate::perm::config_dir()) {
        return n;
    }
    chars_for_context(CONTEXT_LENGTH.with(|c| c.get()))
}

/// Cap for a tool whose historical ceiling may exceed [`MAX_CHARS`].
/// Large windows (budget already at [`MAX_CHARS`]) keep `historical`; smaller
/// or unbound windows use the live budget so they stay safely bounded.
pub fn for_tool(historical: usize) -> usize {
    let budget = current_chars();
    if budget >= MAX_CHARS {
        historical
    } else {
        historical.min(budget)
    }
}

/// Formula only (no config / test override). Unbound (`0`) defaults to [`MIN_CHARS`],
/// not [`MAX_CHARS`], so an unbound dispatch never floods a small context window.
pub fn chars_for_context(context_length: u64) -> usize {
    if context_length == 0 {
        return MIN_CHARS;
    }
    let max_tokens = (MAX_CHARS as u64) / CHARS_PER_TOKEN;
    let tokens = (context_length / 10).clamp(MIN_TOKENS, max_tokens);
    (tokens * CHARS_PER_TOKEN) as usize
}

fn override_chars(config_dir: &Path) -> Option<usize> {
    let text = std::fs::read_to_string(config_dir.join(CONFIG_NAME)).ok()?;
    let file = crate::config_file::parse(CONFIG_NAME, &text, &["max_chars"]);
    let raw = file.get("max_chars")?;
    let n: usize = raw.parse().ok()?;
    Some(n.clamp(1, MAX_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_window_caps_below_todays_max_and_large_keeps_it() {
        assert_eq!(chars_for_context(8_192), 4_000);
        assert!(chars_for_context(8_192) < MAX_CHARS);
        assert_eq!(chars_for_context(131_072), MAX_CHARS);
        assert_eq!(chars_for_context(65_536), MAX_CHARS);
        assert_eq!(FULL_CONTEXT_TOKENS, 50_000);
        assert_eq!(chars_for_context(FULL_CONTEXT_TOKENS), 20_000);
        assert_eq!(chars_for_context(FULL_CONTEXT_TOKENS - 10), 19_996);
        assert_eq!(chars_for_context(0), MIN_CHARS);
        const { assert!(MIN_CHARS < MAX_CHARS) };
    }

    #[test]
    fn unbound_budget_defaults_to_min_not_max() {
        let _unbound = bind(0);
        assert!(!is_bound());
        assert_eq!(current_chars(), MIN_CHARS);
        assert_eq!(for_tool(50_000), MIN_CHARS);
    }

    #[test]
    fn config_max_chars_overrides_the_formula() {
        let dir =
            std::env::temp_dir().join(format!("grokhub-tool-out-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(CONFIG_NAME), "max_chars = 2500\n").expect("write");
        assert_eq!(override_chars(&dir), Some(2_500));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_scopes_the_live_window() {
        let _outer = bind(8_192);
        assert!(is_bound());
        assert_eq!(current_chars(), 4_000);
        {
            let _inner = bind(131_072);
            assert_eq!(current_chars(), MAX_CHARS);
        }
        assert_eq!(current_chars(), 4_000);
    }

    #[test]
    fn dispatch_binds_output_budget_and_fails_when_unbound() {
        use crate::client::{
            ClientError, FunctionCall, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
            Usage,
        };
        use crate::gate::{ClosedPermits, Gate};
        use crate::run::{run_loop, HaltCheck, LoopIn, SteerQueue};
        use crate::CancelToken;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct NeverHalt;
        impl HaltCheck for NeverHalt {
            fn halted(&self) -> bool {
                false
            }
        }

        struct OneRead {
            calls: AtomicUsize,
        }

        impl ModelClient for OneRead {
            fn stream(
                &self,
                _req: &ResponsesRequest,
                _cancel: &CancelToken,
                _sink: &mut dyn FnMut(StreamEvent),
            ) -> Result<TurnOutput, ClientError> {
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(TurnOutput {
                        calls: vec![FunctionCall {
                            call_id: "c-budget".into(),
                            name: "read_file".into(),
                            arguments: r#"{"target_file":"big.txt"}"#.into(),
                        }],
                        ..Default::default()
                    })
                } else {
                    Ok(TurnOutput {
                        text: "done".into(),
                        ..Default::default()
                    })
                }
            }
        }

        let dir = crate::harness::test_dir("output-budget-dispatch");
        let _ = std::fs::create_dir_all(&dir);
        let big = "a".repeat(10_000);
        std::fs::write(dir.join("big.txt"), &big).unwrap();

        // Direct unbound dispatch is observed as unbound and capped to MIN_CHARS.
        let _unbound = bind(0);
        let _ = take_last_dispatch_bound();
        let stop = || false;
        let ctx = crate::tools::ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session: None,
            live: None,
        };
        let unbound_out =
            crate::tools::dispatch(&ctx, "read_file", r#"{"target_file":"big.txt"}"#);
        assert_eq!(take_last_dispatch_bound(), Some(false));
        assert!(
            unbound_out.text.len() < 6_000,
            "unbound read_file must cap near MIN_CHARS ({MIN_CHARS}), got {} bytes",
            unbound_out.text.len()
        );

        // Real run_loop dispatch with a context window MUST bind output_budget.
        let client = OneRead {
            calls: AtomicUsize::new(0),
        };
        let input = LoopIn {
            client: &client,
            workspace: &dir,
            model: "grok-4.7",
            effort: None,
            system: "sys",
            conversation_id: "conv-output-budget",
            max_turns: 4,
            usage_base: Usage::default(),
            cancel: &CancelToken::new(),
            steer: &SteerQueue::new(),
            halt: &NeverHalt,
            gate: Gate::phase_readonly(),
            desktop: None,
            permits: &ClosedPermits,
            perms: None,
            context_length: 131_072,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
        };
        let mut history = Vec::new();
        let _ = take_last_dispatch_bound();
        let _out = run_loop(&input, &mut history, "read big.txt", None, &mut |_| {});
        assert_eq!(
            take_last_dispatch_bound(),
            Some(true),
            "run_loop tool dispatch ran with an unbound output_budget"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
