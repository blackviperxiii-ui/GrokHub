//! How long each kind of check may run, with a per-project override.
//!
//! A project sets its own limits, in seconds, in [`FILE`]:
//! `{"timeouts": {"cargo": 1200, "e2e": 600, "default": 300}}`.

use std::path::Path;

use serde_json::Value;

/// The override file, from the project's root.
pub const FILE: &str = ".nyxagent/verify.json";

/// Limits an override is held to, so a typo can't end a check before it
/// starts or leave a turn waiting for a day.
const MIN_SECS: u64 = 5;
const MAX_SECS: u64 = 3_600;

/// The limit for `kind` when the project sets none. Compiled languages get
/// longer: a cold build on a slow laptop takes minutes before a test runs.
fn default_secs(kind: &str) -> u64 {
    match kind {
        "cargo" | "cargo-crate" => 900,
        "cargo-clippy" | "cargo-dependents" | "npm-test" | "pytest" | "go-test" => 600,
        "e2e" => 300,
        "tsc" | "eslint" => 180,
        _ => 120,
    }
}

/// The name a project writes for `kind`: a planner detail such as "one crate"
/// is not something to configure.
fn setting_name(kind: &str) -> &str {
    match kind {
        "cargo-crate" | "cargo-dependents" => "cargo",
        "cargo-clippy" => "clippy",
        "npm-test" => "npm",
        "go-test" => "go",
        "rustc-test" => "rustc",
        other => other,
    }
}

/// The time limit for one check in `workspace`, in milliseconds.
pub fn timeout_ms(workspace: &Path, kind: &str) -> u64 {
    let set = std::fs::read_to_string(workspace.join(FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    let secs = set
        .as_ref()
        .and_then(|v| v.get("timeouts"))
        .and_then(|t| {
            [setting_name(kind), "default"]
                .iter()
                .find_map(|name| t.get(name).and_then(Value::as_u64))
        })
        .map(|secs| secs.clamp(MIN_SECS, MAX_SECS))
        .unwrap_or_else(|| default_secs(kind));
    secs * 1_000
}

/// Tells a check that ran out of time apart from one that failed.
pub(super) fn hint(kind: &str, limit_ms: u64) -> String {
    let name = setting_name(kind);
    let secs = limit_ms / 1_000;
    format!(
        "\nThis check was stopped after {secs} seconds, which may not be a defect in the edit. \
         A project sets its own limit in {FILE}: {{\"timeouts\": {{\"{name}\": {}}}}}",
        (secs * 2).min(MAX_SECS)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_its_own_limit_and_a_project_can_set_it() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(timeout_ms(dir.path(), "cargo-crate"), 900_000);
        assert_eq!(timeout_ms(dir.path(), "tsc"), 180_000);
        assert_eq!(timeout_ms(dir.path(), "ruff"), 120_000);

        std::fs::create_dir_all(dir.path().join(".nyxagent")).unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, r#"{"timeouts":{"cargo":1800,"tsc":1,"e2e":99999}}"#).unwrap();
        assert_eq!(timeout_ms(dir.path(), "cargo-crate"), 1_800_000);
        assert_eq!(timeout_ms(dir.path(), "cargo"), 1_800_000);
        assert_eq!(timeout_ms(dir.path(), "tsc"), 5_000);
        assert_eq!(timeout_ms(dir.path(), "e2e"), 3_600_000);
        assert_eq!(timeout_ms(dir.path(), "pytest"), 600_000);

        std::fs::write(&file, r#"{"timeouts":{"default":240,"go":60}}"#).unwrap();
        assert_eq!(timeout_ms(dir.path(), "pytest"), 240_000);
        assert_eq!(timeout_ms(dir.path(), "go-test"), 60_000);

        std::fs::write(&file, "not json").unwrap();
        assert_eq!(timeout_ms(dir.path(), "pytest"), 600_000);
    }
}
