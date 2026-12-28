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
        &[
            "read_file",
            "search_replace",
            "write",
            "run_terminal_command",
            "grep",
            "todo_write",
            "skill",
            "repo_map",
            "code_explore",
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

/// How well `tool` fits `ask`; 0 when it doesn't.
pub(crate) fn relevance(tool: &str, ask: &str) -> u32 {
    let low = ask.to_lowercase();
    let words: Vec<&str> = low
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let hit = |k: &str| {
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
    };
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
            score += hits * 10 + (10 - at as u32).max(1);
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

/// Names worth showing for `ask` among `tools`, best first.
pub(crate) fn relevant(tools: &[Value], ask: &str, budget: usize) -> Vec<String> {
    let mut scored: Vec<(u32, usize, &str)> = tools
        .iter()
        .map(name)
        .enumerate()
        .map(|(i, n)| (relevance(n, ask), i, n))
        .filter(|(s, _, _)| *s > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<String> = scored
        .into_iter()
        .take(budget)
        .map(|(_, _, n)| n.to_string())
        .collect();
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
    let wanted = relevant(&req.tools, ask, budget);
    let offered = std::mem::take(&mut req.tools);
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
pub(crate) fn kept_extras(id: &str, core: &[&str]) -> Vec<String> {
    super::session(id)
        .and_then(|s| s.tools)
        .filter(|s| s.search.is_some())
        .map(|s| {
            let mut out: Vec<String> = Vec::new();
            for n in s.revealed.iter().rev().chain(s.order.iter()) {
                if out.len() == 3 {
                    break;
                }
                if !core.contains(&n.as_str()) && s.order.contains(n) && !out.contains(n) {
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
