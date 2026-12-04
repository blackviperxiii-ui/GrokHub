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
const CONFIG_NAME: &str = "tool_output_budget.toml";

thread_local! {
    /// Bound for this tool-dispatch scope. `0` means unknown → [`MAX_CHARS`].
    static CONTEXT_LENGTH: Cell<u64> = const { Cell::new(0) };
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

/// Char budget for this run: config override, else formula on the bound window.
pub fn current_chars() -> usize {
    if let Some(n) = override_chars(&crate::perm::config_dir()) {
        return n;
    }
    chars_for_context(CONTEXT_LENGTH.with(|c| c.get()))
}

/// Cap for a tool whose historical ceiling may exceed [`MAX_CHARS`].
/// Large windows (budget already at [`MAX_CHARS`]) keep `historical`; smaller
/// windows use the live budget so they stay under today's shell max.
pub fn for_tool(historical: usize) -> usize {
    let budget = current_chars();
    if budget >= MAX_CHARS {
        historical
    } else {
        historical.min(budget)
    }
}

/// Formula only (no config / test override). `0` keeps today's [`MAX_CHARS`].
pub fn chars_for_context(context_length: u64) -> usize {
    if context_length == 0 {
        return MAX_CHARS;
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
        assert_eq!(chars_for_context(0), MAX_CHARS);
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
        assert_eq!(current_chars(), 4_000);
        {
            let _inner = bind(131_072);
            assert_eq!(current_chars(), MAX_CHARS);
        }
        assert_eq!(current_chars(), 4_000);
    }
}
