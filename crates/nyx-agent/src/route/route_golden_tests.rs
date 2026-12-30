//! Model choices and decision rules for the fixed catalog in matrix_tests.

use std::fmt::Write;
use std::sync::Arc;

use super::local::ForceOn;
use super::matrix_tests::{pick, setup, Rt};
use crate::perm::ConfigGuard;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelClass {
    LightLocal,
    CheapOnline,
    StrongOnline,
}

impl ModelClass {
    // Deliberately independent of the router scorer and catalog price data.
    // Unknown fixture model IDs fail rather than silently matching a class.
    fn of(model: &str) -> Option<Self> {
        match model {
            "local:small" => Some(Self::LightLocal),
            "grok-4.20-0309-reasoning" | "grok-4.20-0309-non-reasoning" | "grok-code-fast-1" => {
                Some(Self::CheapOnline)
            }
            "grok-4.3" | "grok-4.7" => Some(Self::StrongOnline),
            _ => None,
        }
    }
}

type Expected = (ModelClass, &'static str);
const CHAT_ONLINE: Expected = (ModelClass::CheapOnline, "route:light_chat_online");
const CHAT_WARM: Expected = (ModelClass::LightLocal, "route:light_chat_local");
// Best known searcher (bundled search scores) — StrongOnline, not cheapest.
const RESEARCH: Expected = (ModelClass::StrongOnline, "route:research_online");
const CODE: Expected = (ModelClass::StrongOnline, "route:code_online");
const FALLBACK: Expected = (ModelClass::LightLocal, "local:no_keys");
const LOCAL_FIRST: Expected = (ModelClass::LightLocal, "cost:local_warm");

// Columns: plan only, plan with warm local, local only (no plan or key).
const CASES: &[(&str, &str, [Expected; 3])] = &[
    ("greeting", "hi", [CHAT_ONLINE, CHAT_WARM, FALLBACK]),
    ("quick_fact", "what's the capital of France?", [CHAT_ONLINE, CHAT_WARM, FALLBACK]),
    ("chat", "Grabbing some coffee, what a long day", [CHAT_ONLINE, CHAT_WARM, FALLBACK]),
    (
        "chat",
        "lol no i said boo because that error that came back saying you couldnt run the local model due to context issues",
        [CHAT_ONLINE, CHAT_WARM, FALLBACK],
    ),
    ("creative", "write me a short story about a dragon who learns to cook", [CHAT_ONLINE, CHAT_WARM, FALLBACK]),
    ("research", "What are the patch notes for today's update?", [RESEARCH, LOCAL_FIRST, LOCAL_FIRST]),
    ("debug", "cargo build fails with error[E0502]: cannot borrow `x` as mutable because it is also borrowed as immutable", [CODE, LOCAL_FIRST, LOCAL_FIRST]),
    ("code_multi", "Rename the Config struct across every file in the crate and update all the call sites", [CODE, LOCAL_FIRST, LOCAL_FIRST]),
    ("plan", "Make me a plan to get to Diamond in ranked this season, step by step", [CODE, LOCAL_FIRST, LOCAL_FIRST]),
    ("design", "design a database schema and API for a multiplayer game lobby with matchmaking", [CODE, CODE, LOCAL_FIRST]),
];

#[test]
fn golden_routes_cover_the_three_catalog_setups() {
    check_golden_routes("golden");
}

/// What an earlier test left behind in this process is not part of a setup.
#[test]
fn golden_routes_ignore_a_busy_machine_left_by_another_test() {
    super::local_sidecar::set_holder(super::local_sidecar::SidecarHolder::Code);
    super::local_gov::apply(nyx_core::local_governor::Level::Throttle, "test");
    super::gaming::set_active(true);
    check_golden_routes("golden-busy");
}

/// `tag` keeps one test's chats apart from another's: the router remembers
/// a chat's last model for the whole process.
fn check_golden_routes(tag: &str) {
    let mut failures = String::new();
    for (index, (name, plan, warm)) in [
        ("plan", true, false),
        ("warm", true, true),
        ("local", false, true),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = setup(&format!("route-{tag}-{name}"), plan, false, warm);
        {
            let _cfg = ConfigGuard::set(&dir);
            let _runtime = warm.then(|| ForceOn::with(Some(Arc::new(Rt))));
            for &(kind, prompt, expected) in CASES {
                let picked = pick(
                    &dir,
                    plan,
                    &format!("{tag}-{name}-{kind}"),
                    prompt,
                    2_000,
                    false,
                );
                let class = ModelClass::of(&picked.model);
                let (want_class, want_rule) = expected[index];
                let ask_rule = format!("ask:{kind}");
                // Plan only, no local runtime: casual chat pauses.
                if name == "plan"
                    && matches!(kind, "greeting" | "quick_fact" | "chat" | "creative")
                {
                    if !picked.no_route || !picked.has("casual:needs_local") || !picked.has(&ask_rule)
                    {
                        writeln!(
                            failures,
                            "{name} | {prompt:?} | pause casual:needs_local, {ask_rule} | {} | {}",
                            picked.model,
                            picked.rules.join(", ")
                        )
                        .unwrap();
                    }
                    continue;
                }
                let rule_ok = picked.has(want_rule)
                    || (want_class == ModelClass::LightLocal
                        && (picked.has("cost:local_warm")
                            || picked.has("stage3:fits")
                            || picked.has("route:light_chat_local")
                            || picked.has("local:no_keys")));
                if class != Some(want_class) || !rule_ok || !picked.has(&ask_rule) {
                    writeln!(
                        failures,
                        "{name} | {prompt:?} | {want_class:?}, {want_rule}, {ask_rule} | {class:?} ({}) | {}",
                        picked.model,
                        picked.rules.join(", ")
                    ).unwrap();
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
    assert!(
        failures.is_empty(),
        "setup | prompt | expected class and rules | actual class/model | actual rules\n{failures}"
    );
}
