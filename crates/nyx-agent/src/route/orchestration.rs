//! Orchestration on long asks: a top-level turn the router would size as long
//! runs as a lead (`crate::lead`), writing its task list and handing each task
//! to a helper, instead of one agent doing it all.
//!
//! Off until the paired orchestrator eval (`live_eval --suite orchestrator
//! Hybrid planner-lane / local-executor policy for coding WorkOrders lives in
//! [`super::planner_executor`] (one WorkOrder per task; connecting a provider
//! is the access grant — no extra opt-in).
//!
//! --ab orchestration`) shows it pays on long asks: `long_asks = true` in
//! `orchestration.toml` turns it on. A passed eval writes that line only when
//! the file isn't there yet, so a choice the user made by hand stands.

use std::path::Path;

use super::difficulty::{difficulty, DifficultyInput};
use super::sizing::{estimate, SizeInput, TaskSize};

pub const CONFIG: &str = "orchestration.toml";
pub const KEY: &str = "long_asks";

pub fn enabled(config_dir: &Path) -> bool {
    std::fs::read_to_string(config_dir.join(CONFIG))
        .map(|text| crate::config_file::parse(CONFIG, &text, &[KEY]).flag(KEY, false))
        .unwrap_or(false)
}

/// Turn it on after a passed eval. Writes only when the user has no
/// `orchestration.toml` yet; returns whether it wrote one.
pub fn adopt_after_pass(config_dir: &Path) -> Result<bool, String> {
    let path = config_dir.join(CONFIG);
    if path.exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    std::fs::write(
        &path,
        format!(
            "# Turned on by a paired orchestrator eval (--ab orchestration) that passed it.\n{KEY} = true\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

/// The size the router gives a new ask before any call runs: the same rules,
/// with tools offered and nothing learned yet.
pub fn ask_size(text: &str) -> TaskSize {
    let d = difficulty(&DifficultyInput {
        text,
        ..Default::default()
    });
    estimate(&SizeInput {
        d,
        planned_tools: 0,
        plan_mode: false,
        needs_tools: true,
        needs_image: false,
        reasoning: false,
        ctx_tokens: 0,
        session_kept_tokens: 0,
        learned_output_tokens: None,
    })
    .size
}

/// Whether this top-level ask on `model` runs as a lead because orchestration
/// is on. An on-device lead does so only for a Long ask that is not
/// local-only: otherwise its helpers are refused, so the lead note would
/// only spend its calls on refused spawns.
pub fn leads_turn(config_dir: &Path, model: &str, text: &str, local_only: bool) -> bool {
    let long = ask_size(text) == TaskSize::Long;
    crate::subagent_policy::lead_delegates(model, local_only, long) && enabled(config_dir) && long
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("grokhub-orch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    const CLOUD: &str = "grok-4.3";
    const LONG_ASK: &str = "Four modules are broken: src/a.rs, src/b.rs, src/c.rs and \
src/d.rs. First debug each one against its tests in tests/check.rs, then fix it, and finally \
prove the whole file passes. Change only the four source files and leave tests/check.rs as it \
is. Each module is separate, so a fix in one must not change another, and the tests cover edge \
cases like empty input, zero and a missing value that the current code gets wrong.";

    #[test]
    fn a_passed_eval_turns_it_on_unless_the_user_already_chose() {
        let dir = fresh("adopt");
        assert!(!enabled(&dir));
        assert_eq!(adopt_after_pass(&dir), Ok(true));
        assert!(enabled(&dir));
        // A file already there, even one turned off by hand, stays as it is.
        std::fs::write(dir.join(CONFIG), "long_asks = false\n").unwrap();
        assert_eq!(adopt_after_pass(&dir), Ok(false));
        assert!(!enabled(&dir));
        assert_eq!(
            std::fs::read_to_string(dir.join(CONFIG)).unwrap(),
            "long_asks = false\n"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_long_ask_leads_and_only_with_it_on() {
        let dir = fresh("leads");
        let short = "Make the tests in tests/check.rs pass. Change only src/bug.rs.";
        assert_eq!(ask_size(LONG_ASK), TaskSize::Long);
        assert!(ask_size(short) < TaskSize::Long);
        assert!(!leads_turn(&dir, CLOUD, LONG_ASK, false));
        adopt_after_pass(&dir).unwrap();
        assert!(leads_turn(&dir, CLOUD, LONG_ASK, false));
        assert!(!leads_turn(&dir, CLOUD, short, false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_on_device_lead_gets_the_note_for_long_asks_to_escalate_online() {
        let dir = fresh("leads-local");
        adopt_after_pass(&dir).unwrap();
        assert!(leads_turn(&dir, CLOUD, LONG_ASK, false));
        // Local leads escalate Long/heavy subtasks online; the lead note applies.
        assert!(leads_turn(&dir, "local:qwen3-coder-30b", LONG_ASK, false));
        // Local-only, or a short ask, stays inline: helpers would be refused.
        assert!(!leads_turn(&dir, "local:qwen3-coder-30b", LONG_ASK, true));
        let short = "Make the tests in tests/check.rs pass. Change only src/bug.rs.";
        assert!(!leads_turn(&dir, "local:qwen3-coder-30b", short, false));
        let _ = std::fs::remove_dir_all(dir);
    }
}
