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
    /// How many of `revealed` were loaded in the current turn (its tail).
    fresh: usize,
    /// The tools the current ask and recent calls want, best first.
    ranked: Vec<String>,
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
            "directories",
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
        &["save", "add", "append", "insert", "store", "put"],
        &["write", "search_replace", "read_file"],
    ),
    (
        &["replace", "modify", "swap", "remove", "delete"],
        &["search_replace", "write", "read_file"],
    ),
    (
        &["http", "www.", "url", "webpage", "web page", "fetch"],
        &["web_fetch", "web_search"],
    ),
    (
        &[
            "search", "web", "online", "news", "latest", "price", "weather", "look up", "website",
        ],
        &["web_search", "web_fetch"],
    ),
    (
        &[
            "remember",
            "forget",
            "recall",
            "memory",
            "memories",
            "know me",
            "about me",
            "i told you",
            "did i tell you",
            "what do you know about my",
        ],
        &["recall_memory", "remember", "forget", "know_me_tags"],
    ),
    (
        &[
            "keep in mind",
            "bear in mind",
            "make a note",
            "take note",
            "note that i",
            "don't forget",
            "dont forget",
            "memorize",
            "for future reference",
        ],
        &["remember", "recall_memory"],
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
        &[
            "screen",
            "window",
            "desktop",
            "click",
            "screenshot",
            "my monitor",
            "the monitor",
            "on monitor",
            "my display",
            "what am i looking at",
        ],
        &["look_at_screen"],
    ),
    (
        &["board", "card", "notion", "ticket", "backlog"],
        &["board_cards"],
    ),
    (&["pulse", "digest", "feed"], &["pulse_read"]),
    (
        &[
            "remind",
            "later",
            "follow up",
            "follow-up",
            "nudge me",
            "ping me",
            "check back",
        ],
        &["follow_up"],
    ),
    (
        &[
            "automation",
            "automate",
            "routine",
            "schedule",
            "recurring",
            "cron",
            "every day",
            "every morning",
            "every evening",
            "every night",
            "every week",
            "each morning",
        ],
        &["automation_list"],
    ),
    (
        &[
            "connect",
            "connection",
            "connector",
            "mcp",
            "integration",
            "server",
        ],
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

/// Print, CAD and Blender tools an ask wants. They only rank tools a chat
/// was offered (Print Lab pins them) and never hide one.
const MAKING: &[(&[&str], &[&str])] = &[
    (
        &["slice", "reslice", "gcode", "g-code"],
        &["print3d_slice", "print3d_profiles", "print3d_inspect"],
    ),
    (
        &[
            "tune",
            "infill",
            "layer height",
            "wall",
            "support",
            "setting",
            "brim",
            "speed",
        ],
        &["print3d_tune", "print3d_slice"],
    ),
    (
        &["profile", "preset", "nozzle"],
        &["print3d_profiles", "print3d_slice"],
    ),
    (
        &[
            "inspect",
            "check",
            "watertight",
            "dimension",
            "overhang",
            "fit",
            "measure",
        ],
        &["print3d_inspect", "blender_inspect_scene"],
    ),
    (
        &["repair", "fix", "hole", "manifold", "export"],
        &["print3d_repair", "cad_repair_export", "print3d_inspect"],
    ),
    (
        &[
            "list",
            "library",
            "my models",
            "which models",
            "what models",
            "parts",
        ],
        &["print_lab_models"],
    ),
    (
        &[
            "status",
            "progress",
            "how long",
            "time left",
            "done",
            "finished",
            "temperature",
        ],
        &["print3d_status", "print3d_printers"],
    ),
    (
        &["printer", "find", "discover"],
        &["print3d_printers", "print3d_status"],
    ),
    (
        &[
            "add printer",
            "add a printer",
            "add my printer",
            "connect",
            "ip",
        ],
        &["print3d_add", "print3d_printers"],
    ),
    (
        &[
            "start",
            "print it",
            "print this",
            "print the",
            "print my",
            "preflight",
        ],
        &["print3d_preflight", "print3d_start", "print3d_upload"],
    ),
    (
        &["upload", "send"],
        &["print3d_upload", "print3d_preflight"],
    ),
    (
        &[
            "pause", "resume", "stop", "cancel", "preheat", "heat", "home", "move",
        ],
        &["print3d_control", "print3d_status"],
    ),
    (
        &[
            "filament",
            "spool",
            "resin",
            "stock",
            "inventory",
            "ledger",
            "material",
        ],
        &["print3d_ledger_read", "print3d_ledger_write"],
    ),
    (
        &[
            "bought",
            "restock",
            "refill",
            "clone",
            "add a spool",
            "new spool",
        ],
        &["print3d_ledger_write", "print3d_ledger_read"],
    ),
    (
        &[
            "history",
            "past",
            "previous",
            "last print",
            "failed",
            "failure",
        ],
        &["print3d_history", "print3d_status"],
    ),
    (
        &[
            "design",
            "cad",
            "openscad",
            "parametric",
            "make",
            "create",
            "build",
            "model a",
            "model me",
            "generate",
        ],
        &["cad_compile", "cad_status", "cad_gen3d"],
    ),
    (
        &["generate", "organic", "figurine", "sculpt"],
        &["cad_gen3d", "cad_compile"],
    ),
    (
        &["blender", "bpy"],
        &[
            "blender_run_script",
            "blender_inspect_scene",
            "blender_render_preview",
        ],
    ),
    (
        &["render", "preview", "show me", "look like", "view"],
        &["blender_render_preview", "blender_inspect_scene"],
    ),
    (&["bridge", "add-on", "addon"], &["blender_install_bridge"]),
];

/// What Print Lab's chat keeps when its ask names nothing in [`MAKING`].
const MAKING_DEFAULT: &[&str] = &["print_lab_models", "print3d_inspect", "print3d_slice"];

const BASE: &[&str] = &["read_file", "run_terminal_command", "web_search"];

fn known(n: &str) -> bool {
    BASE.contains(&n)
        || GROUPS.iter().any(|(_, tools)| tools.contains(&n))
        || n == crate::tools::registry::IMAGE_GENERATE
        || n == crate::tools::registry::VIDEO_GENERATE
}

/// `w` is key word `k` or a common inflection of it: "reminders",
/// "scheduled", "writing", "planning".
fn inflected(w: &str, k: &str) -> bool {
    if w == k {
        return true;
    }
    if let Some(end) = w.strip_prefix(k) {
        if matches!(end, "s" | "es" | "ed" | "ing" | "er" | "ers") {
            return true;
        }
        if k.ends_with('e') {
            return matches!(end, "d" | "r" | "rs");
        }
        let last = k.chars().next_back().filter(|c| c.is_ascii_alphabetic());
        return last
            .filter(|c| !"aeiouwxy".contains(*c))
            .and_then(|c| end.strip_prefix(c))
            .is_some_and(|end| matches!(end, "ed" | "ing" | "er" | "ers"));
    }
    k.strip_suffix('e')
        .and_then(|stem| w.strip_prefix(stem))
        .is_some_and(|end| end == "ing")
}

/// `ask` (lowercased as `low`, split into `words`) uses key word `k`.
fn hit(low: &str, words: &[&str], k: &str) -> bool {
    if k.chars().all(char::is_alphanumeric) {
        words.iter().any(|w| inflected(w, k))
    } else {
        low.contains(k)
    }
}

/// Endings of the file names an everyday ask writes to.
const FILE_ENDINGS: &[&str] = &[
    "txt", "md", "csv", "tsv", "json", "jsonl", "yaml", "yml", "toml", "ini", "cfg", "conf", "xml",
    "html", "css", "log", "sh", "bat", "ps1", "env", "sql",
];

/// The ask names a file, by its name or as "file".
fn names_file(low: &str, words: &[&str]) -> bool {
    hit(low, words, "file")
        || low.split_whitespace().any(|token| {
            let token = token.trim_matches(|c: char| !c.is_alphanumeric());
            !token.contains("://")
                && token
                    .rsplit_once('.')
                    .is_some_and(|(stem, end)| !stem.is_empty() && FILE_ENDINGS.contains(&end))
        })
}

/// One ask, read once for every tool it is scored against.
struct Ask<'a> {
    text: &'a str,
    low: String,
    /// How many key words of each [`GROUPS`] row the ask uses.
    hits: Vec<u32>,
    /// The same for [`MAKING`].
    making: Vec<u32>,
}

fn words(low: &str) -> Vec<&str> {
    low.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect()
}

impl<'a> Ask<'a> {
    fn new(text: &'a str) -> Self {
        let low = text.to_lowercase().replace('’', "'");
        let words = words(&low);
        let count = |keys: &[&str]| keys.iter().filter(|k| hit(&low, &words, k)).count() as u32;
        let file = names_file(&low, &words);
        let hits = GROUPS
            .iter()
            .enumerate()
            .map(|(row, (keys, _))| {
                if FILE_WRITING.contains(&row) && !file {
                    0
                } else {
                    count(keys)
                }
            })
            .collect();
        let making = MAKING.iter().map(|(keys, _)| count(keys)).collect();
        Ask {
            text,
            low,
            hits,
            making,
        }
    }

    /// How well `tool` fits the ask; 0 when it doesn't.
    fn score(&self, tool: &str) -> u32 {
        if tool.contains('_') && words(&self.low).contains(&tool) {
            return 1_000;
        }
        let mut score = 0;
        for ((_, tools), hits) in GROUPS
            .iter()
            .zip(&self.hits)
            .chain(MAKING.iter().zip(&self.making))
        {
            if *hits == 0 {
                continue;
            }
            if let Some(at) = tools.iter().position(|t| *t == tool) {
                score += hits * 10 + 10u32.saturating_sub(at as u32).max(1);
            }
        }
        if tool == crate::tools::registry::IMAGE_GENERATE && crate::brain::is_picture_ask(self.text)
        {
            score += 100;
        }
        if tool == crate::tools::registry::VIDEO_GENERATE && crate::brain::is_video_ask(self.text) {
            score += 100;
        }
        score
    }

    /// The ask is about code: it uses the coding group's words, and more of
    /// them than of any group that is not about files or commands. One loose
    /// word ("update me on the weather") does not give the code tools the list.
    fn coding(&self) -> bool {
        let other = self
            .hits
            .iter()
            .enumerate()
            .filter(|(row, _)| {
                *row != CODING && !BESIDE_CODING.contains(row) && !FILE_WRITING.contains(row)
            })
            .map(|(_, hits)| *hits)
            .max()
            .unwrap_or(0);
        self.hits[CODING] > other
    }

    /// The deferred tool each matched group leads with. A small model spends
    /// a round trip it may not make on loading one.
    fn to_preload(&self, offered: &[Value]) -> Vec<&'static str> {
        let has = |n: &str| offered.iter().any(|t| name(t) == n);
        let mut out = Vec::new();
        // A coding ask has its own fixed list.
        if self.coding() {
            return out;
        }
        for ((_, tools), hits) in GROUPS.iter().zip(&self.hits) {
            if *hits == 0 {
                continue;
            }
            // The group's own first tool, when it waits in the index. One
            // that is neither offered nor indexed was left out on purpose.
            let Some(top) = tools
                .iter()
                .copied()
                .find(|n| has(n) || indexed(offered, n))
            else {
                continue;
            };
            // A local-only turn arrives with its web tools taken out.
            let web = matches!(top, "web_search" | "web_fetch");
            if !has(top) && (!web || has("web_search")) && !out.contains(&top) {
                out.push(top);
            }
        }
        out
    }
}

/// `tool` waits in the deferred index `tool_search` carries.
fn indexed(offered: &[Value], tool: &str) -> bool {
    offered
        .iter()
        .find(|t| name(t) == TOOL_SEARCH)
        .and_then(|t| t["description"].as_str())
        .and_then(|d| d.split_once(INDEX_AT))
        .is_some_and(|(_, index)| {
            index
                .lines()
                .any(|l| l.split(" — ").next().is_some_and(|n| n.trim() == tool))
        })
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
/// The rows whose verbs count only when the ask names a file.
const FILE_WRITING: [usize; 2] = [3, 4];
/// How many of the coding group's tools a coding ask is shown before any
/// other, whatever else its words score (capped at the tier's budget: 8 on
/// T0, all 9 including `apply_patch` from T1 up).
const CODING_FIRST: usize = 9;

#[cfg(test)]
fn coding_ask(ask: &str) -> bool {
    Ask::new(ask).coding()
}

/// The tools among `tools` that fit `ask`, best first. A coding ask starts
/// with the tools it reads, edits, runs and finds its way with, so they fit
/// the smallest tier's budget whatever else the ask's words score.
fn ranked(tools: &[Value], ask: &Ask, budget: usize) -> Vec<String> {
    let mut scored: Vec<(u32, usize, &str)> = tools
        .iter()
        .map(name)
        .enumerate()
        .map(|(i, n)| (ask.score(n), i, n))
        .filter(|(s, _, _)| *s > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let first: &[&str] = if ask.coding() {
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
    out
}

/// Names worth showing among `tools`: the [`ranked`] ones, then the base tools.
fn relevant(tools: &[Value], ranked: &[String], budget: usize) -> Vec<String> {
    let mut out: Vec<String> = ranked.iter().take(budget).cloned().collect();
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
    // Print Lab's state rides along with every ask and names every printer word.
    let typed = nyx_core::at_context::without_print_lab(ask);
    let ask = Ask::new(&typed);
    let mut offered = std::mem::take(&mut req.tools);
    // Some tools wait behind `load_tool_schema` in a plain chat; the ones
    // this ask leads with join the end of the list here.
    let mut waiting: Vec<&str> = if ask.coding() {
        GROUPS[CODING].1[..CODING_FIRST.min(budget)]
            .iter()
            .copied()
            .filter(|n| !offered.iter().any(|t| name(t) == *n))
            .collect()
    } else {
        Vec::new()
    };
    for n in ask.to_preload(&offered) {
        if !waiting.contains(&n) {
            waiting.push(n);
        }
    }
    if !waiting.is_empty() {
        offered.extend(registry::load_for_ask(&id, &waiting));
    }
    let best = ranked(&offered, &ask, budget);
    let wanted = relevant(&offered, &best, budget);
    req.tools = super::with_session(&id, |s| {
        let shown = s.tools.get_or_insert_with(Shown::default);
        let is_offered = |n: &str| offered.iter().any(|t| name(t) == n);
        let limit = budget + 4;
        if new_turn {
            shown.fresh = 0;
        }
        if new_turn && shown.order.len() > limit {
            shown.order.clear();
            shown
                .revealed
                .drain(..shown.revealed.len().saturating_sub(2));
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
        let earlier = shown.revealed.len() - shown.fresh.min(shown.revealed.len());
        let fallback: &[&str] = if pinned.is_empty() {
            &[]
        } else {
            MAKING_DEFAULT
        };
        shown.ranked = best
            .iter()
            .chain(shown.revealed[..earlier].iter().rev())
            .chain(in_use.iter().take(4))
            .cloned()
            .chain(fallback.iter().map(|n| (*n).to_string()))
            .collect();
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

impl Shown {
    /// `tool` was just loaded: it leads the tools the window fit keeps.
    fn load(&mut self, tool: &str) {
        let earlier = self.revealed.len() - self.fresh.min(self.revealed.len());
        if let Some(at) = self.revealed.iter().position(|n| n == tool) {
            self.revealed.remove(at);
            if at >= earlier {
                self.fresh -= 1;
            }
        }
        self.revealed.push(tool.to_string());
        self.fresh += 1;
    }

    fn loaded_now(&self) -> impl Iterator<Item = &String> {
        self.revealed.iter().rev().take(self.fresh)
    }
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
        shown.load(tool);
        Some(schema)
    })
}

/// A tool the model loaded by name stays shown on later steps.
pub(crate) fn note_loaded(id: &str, tool: &str) {
    if super::session(id).and_then(|s| s.tools).is_some() {
        super::with_session(id, |s| {
            if let Some(shown) = s.tools.as_mut() {
                shown.load(tool);
            }
        });
    }
}

/// Tools the model loaded by name in this turn, newest first.
pub(crate) fn loaded_now(id: &str) -> Vec<String> {
    super::session(id)
        .and_then(|s| s.tools)
        .filter(|s| s.search.is_some())
        .map(|s| s.loaded_now().cloned().collect())
        .unwrap_or_default()
}

/// Tools this chat disclosed that the window fit would otherwise drop, most
/// needed first: what the model loaded in this turn, then what the ask
/// wants, then earlier loads and calls.
pub(crate) fn kept_extras(id: &str, core: &dyn Fn(&str) -> bool) -> Vec<String> {
    super::session(id)
        .and_then(|s| s.tools)
        .filter(|s| s.search.is_some())
        .map(|s| {
            let mut out: Vec<String> = Vec::new();
            for n in s.loaded_now().chain(s.ranked.iter()).chain(s.order.iter()) {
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

    #[test]
    fn everyday_asks_show_the_tool_they_need() {
        for (n, (ask, want)) in [
            ("what are my reminders", "follow_up"),
            ("keep in mind that I prefer metric units", "remember"),
            ("what's on my monitor", "look_at_screen"),
            ("help me with planning my week", "todo_write"),
            ("save this as notes.txt", "write"),
            ("append hello to notes.txt", "write"),
            ("replace foo with bar in notes.txt", "search_replace"),
            ("add a line to notes.txt", "write"),
            ("add a line to that file", "write"),
            ("show my scheduled tasks", "automation_list"),
            ("open https://example.com", "web_fetch"),
            ("I'm writing a poem", "write"),
            ("list my connections", "connection_list"),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("disclose-everyday-{n}");
            let mut req = request(&id, chat_tools(&id, &gate(false)));
            assert!(disclose(&mut req, ask, Tier::T0, &[], true));
            let shown = names(&req.tools);
            assert!(shown.contains(&want), "{ask}: {want} not in {shown:?}");

            registry::bind_session(&id);
            let mut again = request(&id, crate::tools::schemas_for(&gate(false)));
            assert!(disclose(&mut again, ask, Tier::T0, &[], false));
            assert_eq!(names(&again.tools), shown, "{ask}");
        }
    }

    #[test]
    fn plain_talk_and_stripped_web_tools_gain_nothing() {
        for (n, ask) in [
            "add two and three",
            "replace the battery in my car",
            "hi there",
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("disclose-plain-{n}");
            let mut req = request(&id, chat_tools(&id, &gate(false)));
            assert!(disclose(&mut req, ask, Tier::T0, &[], true));
            let shown = names(&req.tools);
            for edit in ["write", "search_replace", "web_fetch"] {
                assert!(!shown.contains(&edit), "{ask}: {shown:?}");
            }
        }
        // A local-only turn arrives without its web tools.
        let id = "disclose-no-web";
        let mut tools = chat_tools(id, &gate(false));
        tools.retain(|t| name(t) != "web_search");
        let mut req = request(id, tools);
        assert!(disclose(
            &mut req,
            "open https://example.com",
            Tier::T0,
            &[],
            true
        ));
        assert!(!names(&req.tools).contains(&"web_fetch"));
    }
}
