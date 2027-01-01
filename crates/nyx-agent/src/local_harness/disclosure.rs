//! Show an on-device model the tools its ask needs; the rest wait behind
//! `tool_search` and `load_tool_schema`. The shown list only grows at its end
//! within a chat, so the tool prefix stays cacheable.

use serde_json::Value;

use super::Tier;
use crate::client::{InputItem, ResponsesRequest};
use crate::tools::registry::{self, LOAD_TOOL_SCHEMA, TOOL_SEARCH};

const INDEX_AT: &str = "Full deferred index:\n";

/// The tool list one chat has disclosed on device.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shown {
    order: Vec<String>,
    /// Tools held back from the current step, which a model can load.
    held: Vec<Value>,
    revealed: Vec<String>,
    search: Option<String>,
}

fn name(t: &Value) -> &str {
    t["name"].as_str().unwrap_or("")
}

/// Tools an ask of this kind wants, most useful first.
const GROUPS: &[(&[&str], &[&str])] = &[
    (
        &[
            "file",
            "folder",
            "directory",
            "read",
            "path",
            "/",
            ".md",
            ".txt",
            ".json",
            "config",
        ],
        &["read_file", "list_dir", "grep", "glob"],
    ),
    (
        &[
            "code",
            "fix",
            "bug",
            "edit",
            "write",
            "rename",
            "refactor",
            "implement",
            "function",
            "change",
            "update",
            "create",
            ".rs",
            ".py",
            ".js",
            ".ts",
            "script",
            "test",
        ],
        // The first eight are a coding ask's whole list on the smallest
        // tier ([`Tier::tool_budget`]): read, edit, run, find, map.
        // `apply_patch` joins from `Tier::T1` up (budget >= 10), while `T0`
        // keeps all eight and reaches it via `tool_search` / `load_tool_schema`.
        &[
            "read_file",
            "search_replace",
            "multi_edit",
            "write",
            "run_terminal_command",
            "grep",
            "repo_map",
            "code_explore",
            "apply_patch",
            "todo_write",
            "skill",
        ],
    ),
    (
        &[
            "run",
            "install",
            "command",
            "terminal",
            "shell",
            "git",
            "build",
            "process",
            "disk",
            "cpu",
            "memory usage",
            "system",
        ],
        &[
            "run_terminal_command",
            "get_command_or_subagent_output",
            "list_dir",
        ],
    ),
    (
        &[
            "search", "web", "online", "news", "latest", "http", "www.", "price", "weather",
            "look up", "website",
        ],
        &["web_search", "web_fetch"],
    ),
    (
        &[
            "remember", "forget", "recall", "memory", "memories", "know me", "about me",
        ],
        &["recall_memory", "remember", "forget", "know_me_tags"],
    ),
    (
        &[
            "slow",
            "broken",
            "error",
            "crash",
            "why is my",
            "diagnose",
            "fix my",
        ],
        &["diagnose", "run_terminal_command"],
    ),
    (
        &["screen", "window", "desktop", "click", "screenshot"],
        &["look_at_screen"],
    ),
    (
        &["board", "card", "notion", "ticket", "backlog"],
        &["board_cards"],
    ),
    (&["pulse", "digest", "feed"], &["pulse_read"]),
    (
        &["remind", "later", "follow up", "follow-up"],
        &["follow_up"],
    ),
    (
        &[
            "automation",
            "routine",
            "schedule",
            "every day",
            "every morning",
        ],
        &["automation_list"],
    ),
    (
        &["connect", "mcp", "integration", "server"],
        &["connection_list", "connection_find", "connection_reload"],
    ),
    (&["skill"], &["skill", "skill_list"]),
    (
        &["agent", "subagent", "parallel", "delegate", "helper"],
        &[
            "spawn_subagent",
            "get_command_or_subagent_output",
            "agent_message",
        ],
    ),
    (
        &["plan", "todo", "checklist", "steps", "task"],
        &["todo_write", "ask_user_question"],
    ),
    (
        &["review", "audit", "findings"],
        &["report_findings", "read_file", "grep"],
    ),
];

const BASE: &[&str] = &["read_file", "run_terminal_command", "web_search"];

fn known(n: &str) -> bool {
    BASE.contains(&n)
        || GROUPS.iter().any(|(_, tools)| tools.contains(&n))
        || n == crate::tools::registry::IMAGE_GENERATE
        || n == crate::tools::registry::VIDEO_GENERATE
}

/// `ask` (lowercased as `low`, split into `words`) uses key word `k`.
fn hit(low: &str, words: &[&str], k: &str) -> bool {
    if k.chars().all(char::is_alphanumeric) {
        words.iter().any(|w| {
            *w == k
                || (w.len() > k.len()
                    && w.starts_with(k)
                    && matches!(&w[k.len()..], "s" | "es" | "ed" | "ing" | "er"))
        })
    } else {
        low.contains(k)
    }
}

/// How well `tool` fits `ask`; 0 when it doesn't.
pub(crate) fn relevance(tool: &str, ask: &str) -> u32 {
    let low = ask.to_lowercase();
    let words: Vec<&str> = low
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let hit = |k: &str| hit(&low, &words, k);
    if tool.contains('_') && hit(tool) {
        return 1_000;
    }
    let mut score = 0;
    for (keys, tools) in GROUPS {
        let hits = keys.iter().filter(|k| hit(k)).count() as u32;
        if hits == 0 {
            continue;
        }
        if let Some(at) = tools.iter().position(|t| *t == tool) {
            score += hits * 10 + 10u32.saturating_sub(at as u32).max(1);
        }
    }
    if tool == crate::tools::registry::IMAGE_GENERATE && crate::brain::is_picture_ask(ask) {
        score += 100;
    }
    if tool == crate::tools::registry::VIDEO_GENERATE && crate::brain::is_video_ask(ask) {
        score += 100;
    }
    score
}

fn used(input: &[InputItem]) -> Vec<&str> {
    input
        .iter()
        .rev()
        .filter_map(|i| match i {
            InputItem::FunctionCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .take(12)
        .collect()
}

/// The coding group's row in [`GROUPS`].
const CODING: usize = 1;
/// The rows of the groups a coding ask also draws on: files and commands.
const BESIDE_CODING: [usize; 2] = [0, 2];
/// How many of the coding group's tools a coding ask is shown before any
/// other, whatever else its words score (capped at the tier's budget: 8 on
/// T0, all 9 including `apply_patch` from T1 up).
const CODING_FIRST: usize = 9;

/// The ask is about code: it uses the coding group's words, and more of
/// them than of any group that is not about files or commands. One loose
/// word ("update me on the weather") does not give the code tools the list.
fn coding_ask(ask: &str) -> bool {
    let low = ask.to_lowercase();
    let words: Vec<&str> = low
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let hits = |row: usize| {
        GROUPS[row]
            .0
            .iter()
            .filter(|k| hit(&low, &words, k))
            .count()
    };
    let coding = hits(CODING);
    let other = (0..GROUPS.len())
        .filter(|row| *row != CODING && !BESIDE_CODING.contains(row))
        .map(hits)
        .max()
        .unwrap_or(0);
    coding > other
}

/// Names worth showing for `ask` among `tools`, best first. A coding ask
/// starts with the tools it reads, edits, runs and finds its way with, so
/// they fit the smallest tier's budget whatever else the ask's words score.
pub(crate) fn relevant(tools: &[Value], ask: &str, budget: usize) -> Vec<String> {
    let mut scored: Vec<(u32, usize, &str)> = tools
        .iter()
        .map(name)
        .enumerate()
        .map(|(i, n)| (relevance(n, ask), i, n))
        .filter(|(s, _, _)| *s > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let first: &[&str] = if coding_ask(ask) {
        &GROUPS[CODING].1[..CODING_FIRST.min(budget)]
    } else {
        &[]
    };
    let mut out: Vec<String> = first
        .iter()
        .filter(|n| tools.iter().any(|t| name(t) == **n))
        .map(|n| (*n).to_string())
        .collect();
    for (_, _, n) in scored {
        if !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    out.truncate(budget);
    for base in BASE {
        if out.len() >= budget {
            break;
        }
        if !out.iter().any(|n| n == base) && tools.iter().any(|t| name(t) == *base) {
            out.push((*base).to_string());
        }
    }
    out
}

/// Narrow `req.tools` to what this turn needs. False when this list is left
/// whole: no discovery tools, a helper's or a job's fixed set.
pub(crate) fn disclose(
    req: &mut ResponsesRequest,
    ask: &str,
    tier: Tier,
    keep: &[&str],
    new_turn: bool,
) -> bool {
    let id = req.conversation_id.clone();
    let has = |n: &str| req.tools.iter().any(|t| name(t) == n);
    if id.is_empty()
        || !has(TOOL_SEARCH)
        || !has(LOAD_TOOL_SCHEMA)
        || req.tools.iter().any(|t| name(t).is_empty())
        || crate::run::has_job_tool_set(&id)
        || crate::subagent::fork_tools(&id).is_some()
    {
        return false;
    }
    let pinned = registry::pinned_tools(&id);
    let in_use: Vec<String> = used(&req.input).into_iter().map(str::to_string).collect();
    let budget = tier.tool_budget();
    let mut offered = std::mem::take(&mut req.tools);
    if coding_ask(ask) {
        // Some of a coding ask's tools wait behind `load_tool_schema` in a
        // plain chat. A small model spends a round trip it may not make on
        // loading one, so they join the end of the list here.
        let waiting: Vec<&str> = GROUPS[CODING].1[..CODING_FIRST.min(budget)]
            .iter()
            .copied()
            .filter(|n| !offered.iter().any(|t| name(t) == *n))
            .collect();
        offered.extend(registry::load_for_ask(&id, &waiting));
    }
    let wanted = relevant(&offered, ask, budget);
    req.tools = super::with_session(&id, |s| {
        let shown = s.tools.get_or_insert_with(Shown::default);
        let is_offered = |n: &str| offered.iter().any(|t| name(t) == n);
        let limit = budget + 4;
        if new_turn && shown.order.len() > limit {
            shown.order.clear();
            let recent: Vec<String> = shown.revealed.iter().rev().take(2).cloned().collect();
            shown.revealed = recent;
        }
        let mut next: Vec<String> = shown
            .order
            .iter()
            .filter(|n| is_offered(n))
            .cloned()
            .collect();
        let mut add = |n: &str| {
            if is_offered(n) && !next.iter().any(|m| m == n) {
                next.push(n.to_string());
            }
        };
        add(TOOL_SEARCH);
        add(LOAD_TOOL_SCHEMA);
        for n in keep.iter().chain(pinned.iter()) {
            add(n);
        }
        for n in &wanted {
            add(n);
        }
        for n in shown.revealed.iter().chain(in_use.iter().take(4)) {
            add(n);
        }
        for t in &offered {
            let n = name(t);
            // Connector tools and anything outside the known groups were
            // offered on purpose.
            if !known(n) && n != TOOL_SEARCH && n != LOAD_TOOL_SCHEMA {
                add(n);
            }
        }
        shown.order = next;
        shown.held = offered
            .iter()
            .filter(|t| !shown.order.iter().any(|n| n == name(t)))
            .cloned()
            .collect();
        let search = shown
            .search
            .get_or_insert_with(|| index_for(&offered))
            .clone();
        let mut out: Vec<Value> = shown
            .order
            .iter()
            .filter_map(|n| offered.iter().find(|t| name(t) == n).cloned())
            .collect();
        if let Some(t) = out.iter_mut().find(|t| name(t) == TOOL_SEARCH) {
            t["description"] = Value::String(search);
        }
        out
    });
    true
}

/// One compact, fixed list of every tool this chat can reach by name.
fn index_for(offered: &[Value]) -> String {
    let desc = offered
        .iter()
        .find(|t| name(t) == TOOL_SEARCH)
        .and_then(|t| t["description"].as_str())
        .unwrap_or("");
    let Some((_, index)) = desc.split_once(INDEX_AT) else {
        return desc.to_string();
    };
    let mut names: Vec<&str> = index
        .lines()
        .filter_map(|l| l.split(" — ").next())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    for t in offered {
        let n = name(t);
        if n != TOOL_SEARCH && n != LOAD_TOOL_SCHEMA && known(n) {
            names.push(n);
        }
    }
    names.sort_unstable();
    names.dedup();
    format!(
        "Search deferred tools by name or toolset, then load_tool_schema. Deferred tools: {}",
        names.join(", ")
    )
}

/// Index lines for tools held back from `id`'s current turn.
pub(crate) fn held_lines(id: &str) -> Vec<String> {
    let Some(shown) = super::session(id).and_then(|s| s.tools) else {
        return Vec::new();
    };
    shown
        .held
        .iter()
        .map(|t| {
            let desc = t["description"].as_str().unwrap_or("");
            let blurb = desc.split(['.', '\n']).next().unwrap_or("").trim();
            let blurb: String = blurb.chars().take(100).collect();
            format!("{} — {blurb}", name(t))
        })
        .collect()
}

/// The schema of a held tool, which the next step then shows.
pub(crate) fn reveal(id: &str, tool: &str) -> Option<Value> {
    if id.is_empty() {
        return None;
    }
    super::session(id)?.tools?;
    super::with_session(id, |s| {
        let shown = s.tools.as_mut()?;
        let schema = shown.held.iter().find(|t| name(t) == tool)?.clone();
        if !shown.revealed.iter().any(|n| n == tool) {
            shown.revealed.push(tool.to_string());
        }
        Some(schema)
    })
}

/// A tool the model loaded by name stays shown on later steps.
pub(crate) fn note_loaded(id: &str, tool: &str) {
    if super::session(id).and_then(|s| s.tools).is_some() {
        super::with_session(id, |s| {
            if let Some(shown) = s.tools.as_mut()
                && !shown.revealed.iter().any(|n| n == tool)
            {
                shown.revealed.push(tool.to_string());
            }
        });
    }
}

/// Tools this chat disclosed that the window fit would otherwise drop.
pub(crate) fn kept_extras(id: &str, core: &dyn Fn(&str) -> bool) -> Vec<String> {
    super::session(id)
        .and_then(|s| s.tools)
        .filter(|s| s.search.is_some())
        .map(|s| {
            let mut out: Vec<String> = Vec::new();
            for n in s.revealed.iter().rev().chain(s.order.iter()) {
                if out.len() == 3 {
                    break;
                }
                if !core(n) && s.order.contains(n) && !out.contains(n) {
                    out.push(n.clone());
                }
            }
            out
        })
        .unwrap_or_default()
}

/// Keep a fixed tool set in the order this chat first saw it, adding new
/// tools at the end. A narrowed step keeps its narrowing.
pub(crate) fn steady(id: &str, tools: &mut [Value]) {
    if id.is_empty() || tools.len() < 2 {
        return;
    }
    super::with_session(id, |s| {
        let shown = s.tools.get_or_insert_with(Shown::default);
        shown.held.clear();
        shown.search = None;
        for t in tools.iter() {
            let n = name(t);
            if !shown.order.iter().any(|o| o == n) {
                shown.order.push(n.to_string());
            }
        }
        tools.sort_by_key(|t| {
            shown
                .order
                .iter()
                .position(|o| o == name(t))
                .unwrap_or(usize::MAX)
        });
    });
}

/// Tools the window fit dropped from `req` become loadable.
pub(crate) fn hold_dropped(id: &str, sent: &[Value], fitted: &[Value]) {
    if super::session(id)
        .and_then(|s| s.tools)
        .is_none_or(|s| s.search.is_none())
    {
        return;
    }
    super::with_session(id, |s| {
        let Some(shown) = s.tools.as_mut() else {
            return;
        };
        for t in sent {
            let n = name(t);
            if n != TOOL_SEARCH
                && n != LOAD_TOOL_SCHEMA
                && !fitted.iter().any(|f| name(f) == n)
                && !shown.held.iter().any(|h| name(h) == n)
            {
                shown.held.push(t.clone());
            }
        }
    });
}

/// A step that shows its whole list holds nothing back.
pub(crate) fn release(id: &str) {
    if super::session(id).and_then(|s| s.tools).is_some() {
        super::with_session(id, |s| {
            if let Some(shown) = s.tools.as_mut() {
                shown.held.clear();
                shown.search = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{Gate, PermMode};

    fn gate(readonly: bool) -> Gate {
        Gate {
            mode: PermMode::Always,
            readonly_session: readonly,
            attended: true,
            desktop: false,
        }
    }

    /// The tools a chat under `gate` is sent at the start of a turn.
    fn chat_tools(id: &str, gate: &Gate) -> Vec<Value> {
        registry::begin_turn(id);
        crate::tools::schemas_for(gate)
    }

    fn names(tools: &[Value]) -> Vec<&str> {
        tools.iter().map(name).collect()
    }

    fn request(id: &str, tools: Vec<Value>) -> ResponsesRequest {
        ResponsesRequest {
            text_format: None,
            model: crate::route::local::live_tier().into(),
            effort: None,
            input: Vec::new(),
            conversation_id: id.into(),
            tools,
            hosted_search: false,
            call_timeout: None,
        }
    }

    const CODING_EIGHT: [&str; 8] = [
        "read_file",
        "search_replace",
        "multi_edit",
        "write",
        "run_terminal_command",
        "grep",
        "repo_map",
        "code_explore",
    ];

    #[test]
    fn the_smallest_tier_shows_a_coding_ask_its_eight_coding_tools() {
        assert_eq!(Tier::T0.tool_budget(), 8);
        for (n, ask) in [
            "fix the bug in src/parser.rs",
            // "run" also scores the command tools, which used to push
            // `repo_map` off the end of the list.
            "run the tests",
            "refactor the config loader and update its tests",
            // Words of two other groups ("review", "plan"), fewer than of code.
            "fix the failing test in parser.rs, review the change and plan it",
            "write a script that installs the build tools",
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("disclose-coding-t0-{n}");
            let tools = chat_tools(&id, &gate(false));
            // A plain chat's list holds the first five; the rest wait
            // behind `load_tool_schema`.
            let before = names(&tools);
            assert!(before.contains(&"search_replace"), "{before:?}");
            for waiting in ["multi_edit", "repo_map", "code_explore"] {
                assert!(!before.contains(&waiting), "{waiting}: {before:?}");
            }
            let mut req = request(&id, tools);
            assert!(disclose(&mut req, ask, Tier::T0, &[], true));
            let shown = names(&req.tools);
            assert_eq!(&shown[..2], [TOOL_SEARCH, LOAD_TOOL_SCHEMA], "{ask}");
            assert_eq!(shown[2..10], CODING_EIGHT, "{ask}");

            // The next step's list now holds the three, and shows the same.
            registry::bind_session(&id);
            let next = crate::tools::schemas_for(&gate(false));
            let tail = names(&next);
            assert_eq!(
                tail[tail.len() - 3..],
                ["multi_edit", "repo_map", "code_explore"],
                "{ask}"
            );
            let mut again = request(&id, next);
            assert!(disclose(&mut again, ask, Tier::T0, &[], false));
            assert_eq!(names(&again.tools), shown, "{ask}");
        }
    }

    #[test]
    fn coding_asks_from_t1_up_disclose_apply_patch_and_t0_loads_it_on_demand() {
        for (tier, tag) in [(Tier::T1, "t1"), (Tier::T2, "t2"), (Tier::T3, "t3")] {
            for (n, ask) in [
                "fix the bug in src/parser.rs",
                "run the tests",
                "refactor the config loader and update its tests",
            ]
            .into_iter()
            .enumerate()
            {
                let id = format!("disclose-apply-patch-{tag}-{n}");
                let tools = chat_tools(&id, &gate(false));
                let before = names(&tools);
                assert!(!before.contains(&"apply_patch"), "{tag}: {before:?}");

                let mut req = request(&id, tools);
                assert!(disclose(&mut req, ask, tier, &[], true));
                let shown: Vec<String> =
                    names(&req.tools).into_iter().map(str::to_string).collect();
                assert!(
                    shown.iter().any(|name| name == "apply_patch"),
                    "{tag} {ask}: {shown:?}"
                );
                for core in CODING_EIGHT {
                    assert!(
                        shown.iter().any(|name| name == core),
                        "{tag} {ask} missing {core}: {shown:?}"
                    );
                }

                registry::bind_session(&id);
                let next = crate::tools::schemas_for(&gate(false));
                let mut again = request(&id, next);
                assert!(disclose(&mut again, ask, tier, &[], false));
                let shown_again: Vec<String> = names(&again.tools)
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                assert_eq!(shown_again, shown, "{tag} {ask}");
            }
        }

        let id = "disclose-apply-patch-t0";
        let ask = "fix the bug in src/parser.rs";
        let tools = chat_tools(id, &gate(false));
        let mut req = request(id, tools);
        assert!(disclose(&mut req, ask, Tier::T0, &[], true));
        let shown: Vec<String> = names(&req.tools).into_iter().map(str::to_string).collect();
        assert_eq!(&shown[2..10], CODING_EIGHT);
        assert!(!shown.iter().any(|n| n == "apply_patch"), "{shown:?}");
        let search_desc = req.tools[0]["description"].as_str().unwrap_or("");
        assert!(search_desc.contains("apply_patch"), "{search_desc}");

        registry::bind_session(id);
        let found = registry::run_tool_search(&serde_json::json!({
            "query": "apply_patch",
            "limit": 20
        }));
        assert!(
            found.text.lines().any(|l| l.starts_with("apply_patch — ")),
            "{}",
            found.text
        );
        let loaded = registry::run_load_tool_schema(&serde_json::json!({
            "name": "apply_patch"
        }));
        assert!(!loaded.failed, "{}", loaded.text);
        let next_tools = crate::tools::schemas_for(&gate(false));
        let mut next = request(id, next_tools);
        assert!(disclose(&mut next, ask, Tier::T0, &[], false));
        let next_shown: Vec<String> = names(&next.tools).into_iter().map(str::to_string).collect();
        assert_eq!(&next_shown[..shown.len()], shown.as_slice());
        assert_eq!(next_shown.last().map(String::as_str), Some("apply_patch"));
    }

    #[test]
    fn a_read_only_chat_is_shown_no_edit_tool() {
        for (tier, tag) in [
            (Tier::T0, "t0"),
            (Tier::T1, "t1"),
            (Tier::T2, "t2"),
            (Tier::T3, "t3"),
        ] {
            let id = format!("disclose-coding-readonly-{tag}");
            let mut req = request(&id, chat_tools(&id, &gate(true)));
            assert!(disclose(
                &mut req,
                "fix the bug in src/parser.rs",
                tier,
                &[],
                true
            ));
            let shown = names(&req.tools);
            for edit in ["search_replace", "multi_edit", "write", "apply_patch"] {
                assert!(!shown.contains(&edit), "{tag} {edit}: {shown:?}");
            }
            for read in ["read_file", "grep", "repo_map", "code_explore"] {
                assert!(shown.contains(&read), "{tag} {read}: {shown:?}");
            }
        }
    }

    #[test]
    fn an_ask_that_is_not_about_code_keeps_its_own_tools() {
        for (tier, tag) in [(Tier::T0, "t0"), (Tier::T1, "t1")] {
            for (name, ask, first) in [
                ("weather", "update me on the weather", "web_search"),
                ("memory", "what do you remember about me", "recall_memory"),
            ] {
                let id = format!("disclose-{name}-{tag}");
                let mut req = request(&id, chat_tools(&id, &gate(false)));
                assert!(disclose(&mut req, ask, tier, &[], true));
                let shown = names(&req.tools);
                assert!(shown.contains(&first), "{tag} {ask}: {shown:?}");
                for code in ["multi_edit", "apply_patch", "repo_map", "code_explore"] {
                    assert!(!shown.contains(&code), "{tag} {ask}: {code}: {shown:?}");
                }
            }
        }
    }

    #[test]
    fn one_loose_coding_word_is_not_a_coding_ask() {
        assert!(coding_ask("fix the bug in src/parser.rs"));
        assert!(coding_ask("run the tests"));
        assert!(coding_ask("write a script that installs the build tools"));
        // "update" and "weather" each score one group: not more code than not.
        assert!(!coding_ask("update me on the weather"));
        assert!(!coding_ask("change my plan for today"));
        // Two words of code, two of review, two of planning: no more code.
        assert!(!coding_ask(
            "fix the test, review the findings and plan the steps"
        ));
        assert!(!coding_ask("search the web for the latest news"));
        assert!(!coding_ask("hi"));
    }
}
