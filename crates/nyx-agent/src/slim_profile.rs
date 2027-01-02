//! Order 0.1195 Slice 2: intent- and path-matched slim local profile.
//!
//! For on-device turns (with or without `Local first` / `Local only`):
//! - trims core rules via `lean_template_body`,
//! - trims Hangout/social/game-goal cabin rules down to essential coding + safety/OS rules,
//! - keeps only `vstack` skills (`<code_skills>`) matching intent or file paths,
//! - keeps only `<agents>` (`AGENTS.md` / `CLAUDE.md`) sections matching intent or file paths
//!   and defers the rest to [`crate::prompt::NestedAgents`] for just-in-time loading,
//! - scales with the model: a strong one keeps more of the project's rules,
//! - filters tool schemas down to coding tools only where tools can't be loaded.
//!
//! Online turns keep the full prompt untouched. The local-only toggles only keep
//! routing on device; the prompt profile follows the routed model.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::client::{ContentPart, InputItem};
use crate::prompt::{lean_template_body, template_body, CODE_SKILLS_SECTION};

const SKILLS_OPEN: &str = "<code_skills>";
const SKILLS_CLOSE: &str = "</code_skills>";
const AGENTS_OPEN: &str = "<agents>";
const AGENTS_CLOSE: &str = "</agents>";
const SLIM_SKILLS_MARKER: &str = "Bundled skills not matched to this ask are deferred";
const COMPACT_IDENTITY_PREFIX: &str = "You are ";

/// Target token ceiling aligned with the Order 0.1195 Slice 2 slim profile budget.
pub const SLIM_LOCAL_TOKEN_TARGET: u64 = 2_500;

/// Prompt size profile selected automatically from the routed model (never toggled by UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSizeProfile {
    Small,
    Mid,
    Large,
}

/// Select the prompt profile from the routed model identifier: by its
/// capability record when it has one, else by its size.
pub fn pick_model_size_profile(model: &str) -> ModelSizeProfile {
    if let Some(ability) = crate::local_harness::catalog_ability(model) {
        let t = nyx_core::local_facts::routing::current().thresholds();
        return ability.profile(u64::MAX, &t);
    }
    let low = model.trim().to_ascii_lowercase();
    let is_local_hint = crate::route::local::is_local(model)
        || [
            ":7b", "-7b", "30b-a3b", "32b", "14b", "8b", "9b", "4b", "3b", "70b", "72b", "120b",
            "235b", "405b", "ollama/", "local/", "gguf",
        ]
        .iter()
        .any(|pat| low.contains(pat));
    if !is_local_hint {
        return ModelSizeProfile::Large;
    }
    if ["70b", "72b", "120b", "235b", "405b"]
        .iter()
        .any(|pat| low.contains(pat))
    {
        ModelSizeProfile::Mid
    } else {
        ModelSizeProfile::Small
    }
}

/// The profile `id`'s coding prompt takes for `model` in a window of
/// `n_ctx`. `serving` is true once the model that answers is loaded; before
/// that, the profile that chat last settled on holds.
pub(crate) fn session_profile(
    id: &str,
    model: &str,
    n_ctx: u64,
    serving: bool,
) -> ModelSizeProfile {
    use crate::local_harness::{ability, session, with_session};
    if !serving
        && crate::local_harness::catalog_ability(model).is_none()
        && let Some(p) = session(id).and_then(|s| s.profile)
    {
        return p;
    }
    let Some(a) = ability(model, serving) else {
        return pick_model_size_profile(model);
    };
    let t = nyx_core::local_facts::routing::current().thresholds();
    let profile = a.profile(n_ctx, &t);
    if serving && !id.is_empty() {
        with_session(id, |s| s.profile = Some(profile));
    }
    profile
}

const EXAMPLES_HEAD: &str = "## Tool Examples";

/// Example lines and the tools each one needs.
const EXAMPLES: &[(&[&str], &str)] = &[
    (
        &["read_file", "search_replace", "run_terminal_command"],
        "- \"fix src/lib.rs\" -> `read_file`, `search_replace`, then test with `run_terminal_command`",
    ),
    (
        &["tool_search", "load_tool_schema"],
        "- a tool you need is missing -> `tool_search`, then `load_tool_schema` with its name",
    ),
    (
        &["grep", "read_file"],
        "- \"where is parse_line used\" -> `grep`, then `read_file`",
    ),
];

/// Terse tool examples for a small model, naming only tools in `present`.
/// Empty when none of the examples fits.
pub(crate) fn tool_examples(present: &[&str]) -> String {
    let lines: Vec<&str> = EXAMPLES
        .iter()
        .filter(|(needs, _)| needs.iter().all(|n| present.contains(n)))
        .map(|(_, line)| *line)
        .take(2)
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("{EXAMPLES_HEAD}\n{}", lines.join("\n"))
}

/// Terse 2-example intent & tool-calling block for small local models.
pub const SMALL_TOOL_EXAMPLES: &str = "## Tool Examples\n\
- \"use notion for card\" -> call `notion__notion-search`\n\
- \"fix src/lib.rs\" -> `read_file`, `search_replace`, test";

/// One deferred section from `<agents>` delivered just-in-time by [`crate::prompt::NestedAgents`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeferredAgentSection {
    pub source: String,
    pub heading: String,
    pub body: String,
    keywords: Vec<String>,
}

impl DeferredAgentSection {
    pub(crate) fn matches_path(&self, rel_path: &str) -> bool {
        let low = rel_path.to_ascii_lowercase().replace('\\', "/");
        self.keywords.iter().any(|kw| {
            let trimmed = kw.trim_start_matches('.');
            if kw.len() >= 4 && low.contains(kw.as_str()) {
                return true;
            }
            low.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|seg| seg == trimmed)
        })
    }
}

/// Summary of one slim-profile pass for logs, tests, and [`crate::prompt::NestedAgents`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SlimReport {
    pub before_tokens: u64,
    pub after_tokens: u64,
    pub matched_skills: Vec<String>,
    pub deferred_skills: Vec<String>,
    pub matched_sections: Vec<String>,
    pub deferred_agents: Vec<DeferredAgentSection>,
}

/// Whether this turn should use the slim local profile: the step runs on device.
/// `Local first` / `Local only` steer routing only, never the prompt profile.
pub fn should_apply(model: &str) -> bool {
    crate::route::local::is_local(model) || crate::route::live::step_on_device()
}

#[derive(Debug, Default)]
struct AskSignals {
    low: String,
    tokens: BTreeSet<String>,
    extensions: BTreeSet<String>,
    has_ui: bool,
    has_desktop: bool,
    has_notion: bool,
    has_chips: bool,
    has_av: bool,
    has_db: bool,
    has_ci: bool,
    has_docs: bool,
    has_qa: bool,
    has_perf: bool,
    has_tdd: bool,
    has_release: bool,
    has_arch: bool,
}

impl AskSignals {
    fn from_ask(ask: &str) -> Self {
        let low = ask.to_ascii_lowercase();
        let mut tokens = BTreeSet::new();
        let mut extensions = BTreeSet::new();
        for raw in
            low.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/'))
        {
            let w = raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            if w.len() >= 3 {
                tokens.insert(w.to_string());
            }
            for seg in raw.split(['/', '\\']) {
                let seg = seg.trim_matches(|c: char| {
                    !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != '.'
                });
                if seg.len() >= 3 {
                    tokens.insert(seg.to_string());
                }
                if let Some((_, ext)) = seg.rsplit_once('.') {
                    if !ext.is_empty() && ext.len() <= 8 {
                        extensions.insert(ext.to_ascii_lowercase());
                    }
                }
            }
        }
        let has_any = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
        Self {
            has_ui: has_any(&[
                "ui/",
                ".tsx",
                ".ts",
                ".jsx",
                ".css",
                "frontend",
                "react",
                "tailwind",
                "theme",
                "critiquito",
            ]) || extensions
                .iter()
                .any(|e| matches!(e.as_str(), "ts" | "tsx" | "css" | "jsx" | "html")),
            has_desktop: has_any(&[
                "desktop",
                "screenshot",
                "screen",
                "window",
                "click",
                "mouse",
                "keyboard",
            ]),
            has_notion: crate::tools::coding::asks_notion_board(ask)
                || has_any(&["notion", "command center", "backlog", "workboard"]),
            has_chips: has_any(&["<<chips", "suggestion chips", "chips block"]),
            has_av: has_any(&[
                "audio", "video", "ffmpeg", "ffprobe", "codec", "playback", "wav", "mp4",
            ]) || extensions
                .iter()
                .any(|e| matches!(e.as_str(), "mp4" | "mov" | "mkv" | "wav" | "mp3")),
            has_db: has_any(&[
                "sql",
                "sqlite",
                "postgres",
                "migration",
                "schema",
                "rls",
                "database",
                "rusqlite",
            ]) || extensions.contains("sql"),
            has_ci: has_any(&[
                ".github",
                "workflow",
                "ci ",
                "github actions",
                "cargo test",
                "test suite",
                "clippy",
            ]),
            has_docs: has_any(&[
                "readme",
                "changelog",
                "docs/",
                ".md",
                "rfc",
                "technical-writing",
                "documentation",
            ]),
            has_qa: has_any(&[
                "qa",
                "walkthrough",
                "security audit",
                "ship gate",
                "vulnerab",
                "qa-walkthrough",
            ]),
            has_perf: has_any(&[
                "optimi",
                "perf",
                "latency",
                "slow",
                "benchmark",
                "throughput",
                "memory usage",
            ]),
            has_tdd: has_any(&["tdd", "failing test", "regression test"]),
            has_release: has_any(&[
                "bag and tag",
                "bag-and-tag",
                "promote beta",
                "tag a release",
                "bump version",
            ]),
            has_arch: has_any(&["architect", "design this", "statechart", "tla+", "redesign"]),
            low,
            tokens,
            extensions,
        }
    }

    fn matches_skill(&self, name: &str, desc: &str) -> bool {
        let name_low = name.to_ascii_lowercase();
        let spaced = name_low.replace('-', " ");
        if self.low.contains(&name_low) || self.low.contains(&spaced) {
            return true;
        }
        match name_low.as_str() {
            "typescript-best-practices"
            | "modern-web-guidance"
            | "elevate"
            | "stageshow"
            | "make-bot-ui" => self.has_ui,
            "av-qa-walkthrough" => self.has_av,
            "qa-walkthrough" => self.has_qa,
            "database-architect" => self.has_db,
            "lean-ci" | "lean-tests" => self.has_ci,
            "technical-writing" => self.has_docs,
            "optimize" | "benchmark-checklist" => self.has_perf,
            "tdd" => self.has_tdd,
            "bag-and-tag" => self.has_release,
            "architect" | "statechart" => self.has_arch,
            "chrome-extensions" => {
                self.low.contains("chrome extension") || self.low.contains("manifest v3")
            }
            "follow-through" => self.low.contains("follow-through") || self.low.contains("ledger"),
            "create-verification-skill" | "maintain-verification-skill" => {
                self.low.contains("verification skill") || self.low.contains("verif")
            }
            "blast-radius" => {
                self.low.contains("blast radius") || self.low.contains("what could this break")
            }
            "interrogate" => self.low.contains("interrogate") || self.low.contains("adversarial"),
            "why" => self.low.contains("why does") || self.low.contains("rationale"),
            "how" => self.low.contains("how does"),
            _ => {
                let desc_low = desc.to_ascii_lowercase();
                self.tokens
                    .iter()
                    .filter(|t| t.len() >= 5 && !is_common_word(t))
                    .any(|t| name_low.contains(t.as_str()) && desc_low.contains(t.as_str()))
            }
        }
    }

    fn matches_section(&self, heading: &str, body: &str) -> bool {
        let h_low = heading.to_ascii_lowercase();
        let b_low = body.to_ascii_lowercase();
        // Always retain short non-negotiable safety rules.
        if h_low.contains("secret")
            || h_low.contains("no personal info")
            || h_low.contains("base branch")
        {
            return true;
        }
        if (self.has_ui
            && (h_low.contains("ui") || h_low.contains("theme") || b_low.contains("critiquito")))
            || (self.has_notion && (h_low.contains("command cent") || h_low.contains("board")))
            || (self.has_ci
                && (h_low.contains("test") || h_low.contains("gate") || h_low.contains("ci")))
            || (self.has_release
                && (h_low.contains("branch")
                    || h_low.contains("commit")
                    || h_low.contains("release")))
        {
            return true;
        }
        let mut hits = 0usize;
        for tok in &self.tokens {
            if tok.len() >= 4
                && !is_common_word(tok)
                && !is_repo_path_noise(tok)
                && (h_low.contains(tok.as_str()) || b_low.contains(tok.as_str()))
            {
                hits += 1;
                if h_low.contains(tok.as_str()) || hits >= 2 {
                    return true;
                }
            }
        }
        // File extensions only match headings. Body text in AGENTS.md / CLAUDE.md
        // names `.rs` / `.ts` constantly, so a body match would keep almost every
        // section on a typical code ask and blow the slim token budget.
        for ext in &self.extensions {
            let dot_ext = format!(".{ext}");
            if h_low.contains(&dot_ext) {
                return true;
            }
        }
        false
    }
}

/// Path segments that show up in nearly every AGENTS/CLAUDE section. Counting
/// them as body hits would keep unrelated rules on every `crates/...` ask.
fn is_repo_path_noise(w: &str) -> bool {
    matches!(
        w,
        "crates"
            | "src"
            | "lib"
            | "mod"
            | "route"
            | "live"
            | "rename"
            | "nyx-agent"
            | "nyx-core"
            | "nyx-code"
            | "nyx-hub"
            | "nyx-desktop"
            | "src-tauri"
            | "parse_line"
    ) || w.contains('/')
}

fn is_common_word(w: &str) -> bool {
    matches!(
        w,
        "this"
            | "that"
            | "with"
            | "from"
            | "into"
            | "only"
            | "file"
            | "files"
            | "code"
            | "edit"
            | "fix"
            | "make"
            | "help"
            | "work"
            | "add"
            | "update"
            | "check"
            | "keep"
            | "when"
            | "where"
            | "what"
            | "your"
            | "have"
            | "then"
            | "helper"
            | "function"
            | "line"
            | "lines"
            | "change"
    )
}

fn slim_cabin_core() -> String {
    format!(
        "You are the assistant on {} through {}. {} Use tools directly. \
Ask before deleting unnamed items, sending messages, paying, or publishing. \
Never bypass access denied or security protections. \
Keep helper files out of AppData. Do not invent counts, outputs, or paths.",
        nyx_core::cabin_rules::HOST_PLACE,
        nyx_core::brand::product_name(),
        nyx_core::cabin_rules::HOST_SHELL_LINE
    )
}

fn extract_tag_span(text: &str, open: &str, close: &str) -> Option<(usize, usize)> {
    let start = text.find(open)?;
    let rel_end = text[start..].find(close)?;
    Some((start, start + rel_end + close.len()))
}

fn slim_code_skills_block(block: &str, sig: &AskSignals) -> (String, Vec<String>, Vec<String>) {
    if block.contains(SLIM_SKILLS_MARKER) {
        return (block.to_string(), Vec::new(), Vec::new());
    }
    let inner = block
        .strip_prefix(SKILLS_OPEN)
        .and_then(|s| s.strip_suffix(SKILLS_CLOSE))
        .unwrap_or(block)
        .trim();

    let mut matched = Vec::new();
    let mut deferred = Vec::new();
    let mut kept_parts = Vec::new();

    // Keep concise push note if present.
    kept_parts.push(
        "## Coding skills (slim local profile)\n\n\
Push only via `git push origin <branch>` (never `main` or force-push)."
            .to_string(),
    );

    // Split `### <skill>` full sections (`always_on`) before `### More built-in skills`.
    let (always_part, more_part) = inner
        .split_once("### More built-in skills")
        .unwrap_or((inner, ""));

    for sec in always_part.split("\n### ").skip(1) {
        let mut lines = sec.lines();
        let Some(name) = lines.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let body = lines.collect::<Vec<_>>().join("\n");
        if sig.matches_skill(name, &body) {
            matched.push(name.to_string());
            kept_parts.push(format!("### {name}\n\n{}", body.trim()));
        } else {
            deferred.push(name.to_string());
        }
    }

    for line in more_part.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("- ") else {
            continue;
        };
        let (name, desc) = rest.split_once(':').unwrap_or((rest, ""));
        let name = name.trim();
        let desc = desc.trim();
        if sig.matches_skill(name, desc) {
            matched.push(name.to_string());
            kept_parts.push(format!("- {name}: {desc}"));
        } else {
            deferred.push(name.to_string());
        }
    }

    if matched.is_empty() {
        let rendered = format!("{SLIM_SKILLS_MARKER} ({} omitted).", deferred.len());
        return (rendered, matched, deferred);
    }

    kept_parts.push(format!(
        "{SLIM_SKILLS_MARKER} ({} omitted).",
        deferred.len()
    ));
    let rendered = format!(
        "<{CODE_SKILLS_SECTION}>\n{}\n</{CODE_SKILLS_SECTION}>",
        kept_parts.join("\n\n")
    );
    (rendered, matched, deferred)
}

fn section_keywords(heading: &str, body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in heading
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
    {
        if (raw.len() >= 3 || matches!(raw, "ui" | "ci" | "db" | "av")) && !is_common_word(raw) {
            out.push(raw.to_string());
        }
    }
    for raw in body
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
    {
        if (raw.starts_with('.') && raw.len() >= 2) || raw.contains("src/") || raw.contains("ui/") {
            out.push(raw.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn slim_agents_block(
    block: &str,
    sig: &AskSignals,
) -> (String, Vec<String>, Vec<DeferredAgentSection>) {
    let inner = block
        .strip_prefix(AGENTS_OPEN)
        .and_then(|s| s.strip_suffix(AGENTS_CLOSE))
        .unwrap_or(block)
        .trim();
    if inner.is_empty() || inner.contains("[Unmatched AGENTS/CLAUDE sections deferred") {
        return (block.to_string(), Vec::new(), Vec::new());
    }

    let mut matched_headings = Vec::new();
    let mut deferred = Vec::new();
    let mut kept = Vec::new();

    let mut cur_source = "AGENTS.md".to_string();
    let mut cur_heading = String::new();
    let mut cur_body = Vec::<String>::new();

    let flush = |source: &str,
                 heading: &str,
                 body_lines: &mut Vec<String>,
                 kept: &mut Vec<String>,
                 matched_headings: &mut Vec<String>,
                 deferred: &mut Vec<DeferredAgentSection>| {
        let body = body_lines.join("\n").trim().to_string();
        body_lines.clear();
        if heading.is_empty() && body.is_empty() {
            return;
        }
        if heading.is_empty() {
            if !body.is_empty() {
                kept.push(body);
            }
            return;
        }
        if sig.matches_section(heading, &body) {
            matched_headings.push(heading.to_string());
            if body.is_empty() {
                kept.push(heading.to_string());
            } else {
                kept.push(format!("{heading}\n{body}"));
            }
        } else if !body.is_empty() {
            deferred.push(DeferredAgentSection {
                source: source.to_string(),
                heading: heading.to_string(),
                keywords: section_keywords(heading, &body),
                body,
            });
        }
    };

    for line in inner.lines() {
        if let Some(src) = line.strip_prefix("# ") {
            flush(
                &cur_source,
                &cur_heading,
                &mut cur_body,
                &mut kept,
                &mut matched_headings,
                &mut deferred,
            );
            cur_source = src.trim().to_string();
            cur_heading.clear();
            continue;
        }
        if line.starts_with("## ") || line.starts_with("### ") {
            flush(
                &cur_source,
                &cur_heading,
                &mut cur_body,
                &mut kept,
                &mut matched_headings,
                &mut deferred,
            );
            cur_heading = line.trim().to_string();
            continue;
        }
        cur_body.push(line.to_string());
    }
    flush(
        &cur_source,
        &cur_heading,
        &mut cur_body,
        &mut kept,
        &mut matched_headings,
        &mut deferred,
    );

    if deferred.is_empty() {
        return (block.to_string(), matched_headings, deferred);
    }

    kept.push(format!(
        "[Unmatched AGENTS/CLAUDE sections deferred ({} sections); loaded just-in-time on file touch.]",
        deferred.len()
    ));
    let rendered = format!("{AGENTS_OPEN}\n{}\n{AGENTS_CLOSE}", kept.join("\n\n"));
    (rendered, matched_headings, deferred)
}

fn trim_identity_board_note(text: &str, sig: &AskSignals) -> String {
    if sig.has_notion || !text.contains(COMPACT_IDENTITY_PREFIX) {
        return text.to_string();
    }
    const MARK: &str = " When the ask is about the Notion Command Center";
    if let Some(at) = text.find(MARK) {
        let tail = &text[at..];
        if let Some(line_end) = tail.find('\n') {
            return format!("{}{}", text[..at].trim_end(), &tail[line_end..]);
        }
        return text[..at].trim_end().to_string();
    }
    text.to_string()
}

/// Apply the intent/path-matched slim local profile to the first system message.
/// Idempotent: calling twice yields identical system text.
pub(crate) fn apply_slim_local_profile(input: &mut [InputItem], ask: &str) -> SlimReport {
    slim_to(input, ask, ModelSizeProfile::Small)
}

/// The most tokens of project rules a profile keeps whole.
fn whole_agents_cap(profile: ModelSizeProfile) -> u64 {
    match profile {
        ModelSizeProfile::Small => 0,
        ModelSizeProfile::Mid => 1_500,
        ModelSizeProfile::Large => 6_000,
    }
}

fn slim_to(input: &mut [InputItem], ask: &str, profile: ModelSizeProfile) -> SlimReport {
    let mut report = SlimReport {
        before_tokens: crate::compact::estimate_input_tokens(input),
        ..SlimReport::default()
    };
    let sig = AskSignals::from_ask(ask);
    let full = template_body();
    let lean = lean_template_body();
    let full_trim = full.trim();
    let lean_trim = lean.trim();

    for item in input.iter_mut() {
        let InputItem::Message { role, content } = item else {
            continue;
        };
        if role != "system" {
            continue;
        }
        for part in content.iter_mut() {
            let ContentPart::InputText(text) = part else {
                continue;
            };
            let mut out = text.clone();
            // 1. Core template -> lean template.
            if profile != ModelSizeProfile::Large
                && let Some(rest) = out.strip_prefix(full_trim)
            {
                out = format!("{lean_trim}{rest}");
            }
            // 2. Cabin Hangout/game-goal rules -> compact coding safety/host rules.
            let full_cabin: &str = &nyx_core::cabin_rules::CABIN_DESKTOP_RULES;
            let code_cabin: &str = &nyx_core::cabin_rules::CABIN_CODE_RULES;
            if out.contains(full_cabin) {
                out = out.replacen(full_cabin, &slim_cabin_core(), 1);
            } else if out.contains(code_cabin) {
                out = out.replacen(code_cabin, &slim_cabin_core(), 1);
            }
            if !sig.has_desktop {
                out = out.replace(nyx_core::cabin_rules::DESKTOP_CABIN_LINE, "");
            }
            if !sig.has_chips {
                out = out.replace(nyx_core::CHIP_TRAILER_RULE, "");
            }
            out = trim_identity_board_note(&out, &sig);

            // 3. `<code_skills>` -> matched vstack skills only.
            if let Some((s, e)) = extract_tag_span(&out, SKILLS_OPEN, SKILLS_CLOSE) {
                let (slim_skills, matched, deferred) = slim_code_skills_block(&out[s..e], &sig);
                out.replace_range(s..e, &slim_skills);
                report.matched_skills = matched;
                report.deferred_skills = deferred;
            }

            // 4. `<agents>` -> matched sections only; remainder deferred to NestedAgents.
            if let Some((s, e)) =
                extract_tag_span(&out, AGENTS_OPEN, AGENTS_CLOSE).filter(|&(s, e)| {
                    let cap = whole_agents_cap(profile);
                    cap == 0 || crate::tokens::estimate_tokens(&out[s..e]) > cap
                })
            {
                let (slim_agents, matched_secs, deferred_secs) =
                    slim_agents_block(&out[s..e], &sig);
                out.replace_range(s..e, &slim_agents);
                report.matched_sections = matched_secs;
                report.deferred_agents = deferred_secs;
            }

            // Clean redundant blank lines introduced by dropped sections.
            while out.contains("\n\n\n") {
                out = out.replace("\n\n\n", "\n\n");
            }
            *text = out.trim().to_string();
            break;
        }
        break;
    }

    report.after_tokens = crate::compact::estimate_input_tokens(input);
    report
}

/// Filter tool schemas for a slim local turn: keep coding tools, and keep MCP
/// connectors only when the ask targets a connector/board or `image_generate` on picture ask.
pub(crate) fn filter_tools(tools: &mut Vec<Value>, conversation_id: &str, ask: &str) {
    let keep_mcp = crate::code_guard::is_set(conversation_id)
        && (crate::tools::coding::asks_notion_board(ask)
            || crate::route::is_connector_ask(ask, &crate::mcp::connected_service_names()));
    crate::tools::coding::filter_tools_keeping_mcp(tools, keep_mcp);
    if keep_mcp {
        crate::tools::coding::prefer_connector_mcp_first(tools, ask, None);
    }
}

/// Apply the intent/path-matched slim local profile, appending terse tool examples
/// when [`ModelSizeProfile::Small`] is selected for `model`.
#[cfg(test)]
pub(crate) fn apply_slim_local_profile_for_model(
    input: &mut [InputItem],
    ask: &str,
    model: &str,
) -> SlimReport {
    apply_profile(
        input,
        ask,
        pick_model_size_profile(model),
        &tool_examples(crate::tools::coding::CODING_TOOLS),
    )
}

/// Apply `profile`, appending `examples` when it is [`ModelSizeProfile::Small`].
pub(crate) fn apply_profile(
    input: &mut [InputItem],
    ask: &str,
    profile: ModelSizeProfile,
    examples: &str,
) -> SlimReport {
    let mut report = slim_to(input, ask, profile);
    if profile == ModelSizeProfile::Small && !examples.is_empty() {
        for item in input.iter_mut() {
            let InputItem::Message { role, content } = item else {
                continue;
            };
            if role != "system" {
                continue;
            }
            if let Some(ContentPart::InputText(text)) = content.first_mut() {
                if !text.contains(EXAMPLES_HEAD) {
                    text.push_str("\n\n");
                    text.push_str(examples);
                }
            }
            break;
        }
        report.after_tokens = crate::compact::estimate_input_tokens(input);
    }
    report
}

/// Apply the slim local profile (plus small-model tool examples) for an on-device
/// step, else the Order 27 lean prompt, and append the repo map when enabled.
#[cfg(test)]
pub(crate) fn apply_coding_prompt(
    wire: &mut [InputItem],
    nested: &mut crate::prompt::NestedAgents,
    workspace: &Path,
    model: &str,
    user_text: &str,
    context_length: u64,
) {
    apply_session_prompt(
        ("", &tests::GATE),
        wire,
        nested,
        workspace,
        model,
        user_text,
        context_length,
    );
}

/// The lean coding prompt, with `id`'s prefix held steady across turns.
pub(crate) fn apply_session_prompt(
    (id, gate): (&str, &crate::gate::Gate),
    wire: &mut [InputItem],
    nested: &mut crate::prompt::NestedAgents,
    workspace: &Path,
    model: &str,
    user_text: &str,
    context_length: u64,
) {
    if should_apply(model) {
        let profile = session_profile(id, model, context_length, false);
        let examples = || {
            let open = crate::tools::coding::opens(id, model)
                && !crate::run::has_job_tool_set(id)
                && crate::subagent::fork_tools(id).is_none();
            let set = crate::tools::coding::tool_set();
            let tools = crate::tools::schemas_for_job(gate, &set);
            let mut present: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
            if open {
                present.extend([
                    crate::tools::registry::TOOL_SEARCH,
                    crate::tools::registry::LOAD_TOOL_SCHEMA,
                ]);
            }
            tool_examples(&present)
        };
        let report = crate::local_harness::prefix::slim(id, wire, user_text, profile, &examples);
        nested.defer_sections(report.deferred_agents);
    } else {
        crate::tools::coding::apply_lean_prompt(wire);
    }
    if crate::repo_map::enabled(&crate::perm::config_dir()) {
        let budget = if context_length > 0 && context_length <= 8_192 {
            crate::repo_map::COMPACT_TOKEN_BUDGET
        } else {
            crate::repo_map::DEFAULT_TOKEN_BUDGET
        };
        crate::local_harness::prefix::repo_map(id, wire, workspace, user_text, budget);
    }
}

/// Coding tool schemas for a turn, filtered down when `slim_profile` is active.
pub(crate) fn coding_tools(gate: &crate::gate::Gate, turn: &(&str, &str, &str)) -> Vec<Value> {
    let &(conversation_id, model, user_text) = turn;
    let mut list = crate::tools::schemas_for_job(
        gate,
        &crate::tools::coding::tool_set_for_session(conversation_id),
    );
    if should_apply(model) {
        filter_tools(&mut list, conversation_id, user_text);
        crate::route::hybrid::apply_session_step_scope(conversation_id, &mut list);
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_panel::{save_settings, PanelSettings, TestSessionScope};

    pub(super) const GATE: crate::gate::Gate = crate::gate::Gate {
        mode: crate::gate::PermMode::Always,
        readonly_session: false,
        attended: true,
        desktop: false,
    };

    fn fake_code_skills_block() -> String {
        let mut out = String::from(
            "## Coding skills (always on in a project chat)\n\n\
This chat has a project attached. Follow these built-in skills whenever you code here.\n\n\
Push with `git push origin <branch>` on its own.",
        );
        for name in crate::skills::BUILTIN_ALWAYS_ON {
            if let Some(text) = crate::skills::builtin_text(name) {
                let body = text
                    .strip_prefix("---")
                    .and_then(|r| r.split_once("\n---"))
                    .map_or(text.as_str(), |(_, after)| after)
                    .trim();
                out.push_str(&format!("\n\n### {name}\n\n{body}"));
            }
        }
        out.push_str(
            "\n\n### More built-in skills\n\nLoad one of these with the skill tool when it fits.\n",
        );
        for (name, text) in crate::skills::BUILTIN_SKILL_BODIES {
            if !crate::skills::BUILTIN_ALWAYS_ON.contains(name) {
                let desc = text
                    .lines()
                    .find_map(|l| l.strip_prefix("description:"))
                    .map(|v| v.trim().trim_matches('"'))
                    .unwrap_or("skill helper");
                out.push_str(&format!("\n- {name}: {desc}"));
            }
        }
        format!("<{CODE_SKILLS_SECTION}>\n{out}\n</{CODE_SKILLS_SECTION}>")
    }

    fn realistic_agents_block() -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let a = std::fs::read_to_string(root.join("AGENTS.md")).unwrap_or_else(|_| {
            "# AGENTS.md\n## Base branch\nWork in beta.\n## UI theme\nUse Critiquito.\n## Secrets\nNo keys.\n".into()
        });
        let c = std::fs::read_to_string(root.join("CLAUDE.md")).unwrap_or_else(|_| {
            "# CLAUDE.md\n## Tests\nRun cargo test.\n## Branches, merges, releases\nPR into beta.\n".into()
        });
        format!("<agents>\n# AGENTS.md\n{a}\n\n# CLAUDE.md\n{c}\n</agents>")
    }

    fn full_code_system_prompt() -> String {
        let full = template_body();
        let cabin = nyx_core::cabin_rules::cabin_static_rules(true);
        let trailer = nyx_core::CHIP_TRAILER_RULE;
        let id = "You are Grok. Cards and board work assigned to Grok are yours. When the ask is about the Notion Command Center or a board card assigned to you, call a Notion connector tool first.";
        let skills = fake_code_skills_block();
        let agents = realistic_agents_block();
        format!(
            "{}\n\n{cabin}\n\n{trailer}\n\n{id}\n\n{skills}\n\n<paths>\n- Workspace: `C:/repo`\n</paths>\n\n{agents}",
            full.trim()
        )
    }

    fn layer_tokens(text: &str) -> (u64, u64, u64, u64) {
        let est = crate::tokens::estimate_tokens;
        let skills_t =
            extract_tag_span(text, SKILLS_OPEN, SKILLS_CLOSE).map_or(0, |(s, e)| est(&text[s..e]));
        let agents_t =
            extract_tag_span(text, AGENTS_OPEN, AGENTS_CLOSE).map_or(0, |(s, e)| est(&text[s..e]));
        let core_end = text.find("\n\nYou are the assistant on ").unwrap_or(0);
        let core_t = est(&text[..core_end]);
        let skills_start = text.find(SKILLS_OPEN).unwrap_or(text.len());
        let cabin_t = est(&text[core_end..skills_start]);
        (core_t, cabin_t, skills_t, agents_t)
    }

    #[test]
    fn slim_local_profile_cuts_tokens_by_at_least_50_percent_for_typical_code_ask() {
        let prompt = full_code_system_prompt();
        let (b_core, b_cabin, b_skills, b_agents) = layer_tokens(&prompt);
        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(prompt)],
        }];
        let report = apply_slim_local_profile(
            &mut input,
            "rename parse_line helper in crates/nyx-agent/src/route/live.rs",
        );
        // Literal before/after token assertions (>= 50% reduction).
        assert!(
            report.before_tokens >= 10_000,
            "expected substantial baseline >= 10k tokens, got {}",
            report.before_tokens
        );
        assert!(
            report.after_tokens <= 2_500,
            "expected slim profile <= 2.5k tokens, got {}",
            report.after_tokens
        );
        assert!(
            report.after_tokens * 2 <= report.before_tokens,
            "expected >=50% reduction: before={} after={}",
            report.before_tokens,
            report.after_tokens
        );
        assert!(report
            .deferred_skills
            .iter()
            .any(|s| s == "av-qa-walkthrough"));
        assert!(!report.deferred_agents.is_empty());

        let slim_text = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t,
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        let (a_core, a_cabin, a_skills, a_agents) = layer_tokens(slim_text);
        println!(
            "SLIM_BASELINE before_total={} after_total={} core={b_core}->{a_core} cabin={b_cabin}->{a_cabin} code_skills={b_skills}->{a_skills} agents={b_agents}->{a_agents}",
            report.before_tokens, report.after_tokens
        );
        assert!(!slim_text.contains("av-qa-walkthrough"));
        assert!(slim_text.contains(SLIM_SKILLS_MARKER));
    }

    #[test]
    fn slim_local_profile_matches_ui_skills_and_ui_sections_for_tsx_ask() {
        let prompt = full_code_system_prompt();
        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(prompt)],
        }];
        let report = apply_slim_local_profile(
            &mut input,
            "elevate the layout and fix TypeScript types in ui/src/App.tsx",
        );
        assert!(report
            .matched_skills
            .iter()
            .any(|s| s == "typescript-best-practices"));
        assert!(report
            .matched_skills
            .iter()
            .any(|s| s == "modern-web-guidance"));
        assert!(report.matched_skills.iter().any(|s| s == "elevate"));
        assert!(report
            .deferred_skills
            .iter()
            .any(|s| s == "av-qa-walkthrough"));
    }

    fn local_only_code_session(dir: &Path, session: &str) {
        let proj = dir.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        save_settings(
            dir,
            &proj,
            PanelSettings {
                code_local_only: true,
                ..PanelSettings::default()
            },
        )
        .unwrap();
        crate::code_panel::bind_session(session, dir, Some(&proj));
        assert!(crate::code_panel::call_code_local_only(session, ""));
    }

    fn system_text(input: &[InputItem]) -> String {
        match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        }
    }

    #[test]
    fn local_only_toggle_keeps_slim_profile_and_online_sessions_skip_it() {
        let dir = crate::harness::test_dir("0129-toggles");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _scope = TestSessionScope::enter();

        // Online session -> never slimmed.
        assert!(!should_apply("grok-4.7"));

        // Local session with Local first off -> slimmed.
        assert!(should_apply("local:small"));

        // Code panel `code_local_only = true` -> still slimmed (AC-3).
        local_only_code_session(&dir, "code-local-only");
        assert!(should_apply("local:small"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn local_only_code_prompt_gets_small_profile_and_tool_examples() {
        let dir = crate::harness::test_dir("0129-local-only-prompt");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _scope = TestSessionScope::enter();
        local_only_code_session(&dir, "code-0129");
        std::fs::write(dir.join(crate::repo_map::CONFIG_NAME), "enabled = false\n").unwrap();
        assert!(!crate::repo_map::enabled(&dir));
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let build = |model: &str| {
            let mut wire = vec![InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(full_code_system_prompt())],
            }];
            let mut nested = crate::prompt::NestedAgents::new(&ws);
            apply_coding_prompt(
                &mut wire,
                &mut nested,
                &ws,
                model,
                "rename parse_line in src/lib.rs",
                32_768,
            );
            system_text(&wire)
        };

        // AC-1 + AC-4: Local only, on-device step, Qwen3-Coder 30B-A3B.
        let local = {
            let _on_device = crate::route::live::StepOnDeviceForTests::set(true);
            build("qwen3-coder-30b-a3b-instruct-q4_k_m")
        };
        assert!(local.contains("## Tool Examples"), "{local}");
        assert!(local.contains(SLIM_SKILLS_MARKER));
        assert!(local.starts_with(lean_template_body().trim()));
        let tokens = crate::tokens::estimate_tokens(&local);
        assert!(
            tokens <= SLIM_LOCAL_TOKEN_TARGET,
            "local-only prompt tokens={tokens} exceeded target={SLIM_LOCAL_TOKEN_TARGET}"
        );

        // AC-2: same session with a frontier model id.
        let frontier = build("grok-4");
        assert!(!frontier.contains("## Tool Examples"));
        let frontier_on_device = {
            let _on_device = crate::route::live::StepOnDeviceForTests::set(true);
            build("grok-4")
        };
        assert!(!frontier_on_device.contains("## Tool Examples"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_coding_session_keeps_one_slim_prefix_across_asks() {
        let ws = crate::harness::test_dir("slim-steady");
        std::fs::write(ws.join("lib.rs"), "pub fn parse_line() -> u8 { 1 }\n").unwrap();
        let _on_device = crate::route::live::StepOnDeviceForTests::set(true);
        let model = crate::route::local::live_tier();
        let turn = |ask: &str, time: &str| {
            let mut wire = vec![InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(format!(
                    "{}\n\n<turn-context>\nTime: {time}\n</turn-context>",
                    full_code_system_prompt()
                ))],
            }];
            let mut nested = crate::prompt::NestedAgents::new(&ws);
            apply_session_prompt(
                ("slim-steady", &GATE),
                &mut wire,
                &mut nested,
                &ws,
                model,
                ask,
                32_768,
            );
            crate::local_harness::prefix::slim(
                "slim-steady",
                &mut wire,
                ask,
                ModelSizeProfile::Small,
                &|| tool_examples(crate::tools::coding::CODING_TOOLS),
            );
            crate::local_harness::prefix::split(&system_text(&wire))
        };
        let (a, ca) = turn("bump the version for a release to main", "1");
        let (b, cb) = turn("fix the secrets handling and run clippy tests", "2");
        assert!(a.contains("<repo_map "), "{a}");
        assert_eq!(a, b);
        assert!(
            ca.starts_with("Time: 1") && cb.starts_with("Time: 2"),
            "{cb}"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn deferred_agents_load_just_in_time_via_nested_agents_on_path_touch() {
        let prompt = full_code_system_prompt();
        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(prompt)],
        }];
        let report = apply_slim_local_profile(&mut input, "rename parse_line in src/lib.rs");
        let ws = crate::harness::test_dir("01195-s2-nested");
        let ui_file = ws.join("ui").join("src").join("App.tsx");
        std::fs::create_dir_all(ui_file.parent().unwrap()).unwrap();
        std::fs::write(&ui_file, "export function App() { return null; }\n").unwrap();

        let mut nested = crate::prompt::NestedAgents::new(&ws);
        nested.defer_sections(report.deferred_agents);
        let note = nested.notes_for(&ws, &ui_file);
        assert!(
            note.contains("Deferred rules from") && note.to_ascii_lowercase().contains("ui"),
            "expected UI deferred section on ui/src/App.tsx touch, got: {note}"
        );
        // Same deferred section is injected only once.
        let again = nested.notes_for(&ws, &ui_file);
        assert!(again.is_empty(), "expected empty on second touch: {again}");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[test]
    fn slim_profile_filter_tools_keeps_mcp_only_for_connector_asks() {
        crate::code_guard::set("code-tools", Some(std::sync::Arc::new(|_, _, _| None)));
        let sample = vec![
            serde_json::json!({"name": "read_file"}),
            serde_json::json!({"name": "write"}),
            serde_json::json!({"name": "search_tool"}),
            serde_json::json!({"name": "notion__notion-search"}),
        ];
        let mut plain = sample.clone();
        filter_tools(&mut plain, "code-tools", "rename parse_line in src/lib.rs");
        let names_plain: Vec<&str> = plain.iter().filter_map(|v| v["name"].as_str()).collect();
        assert_eq!(names_plain, vec!["read_file", "write"]);

        let mut board = sample;
        filter_tools(
            &mut board,
            "code-tools",
            "read my Notion Command Center card",
        );
        let names_board: Vec<&str> = board.iter().filter_map(|v| v["name"].as_str()).collect();
        assert!(names_board.contains(&"notion__notion-search"));
        crate::code_guard::set("code-tools", None);
    }

    #[test]
    fn slim_profile_is_idempotent() {
        let prompt = full_code_system_prompt();
        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(prompt)],
        }];
        let r1 = apply_slim_local_profile(&mut input, "fix helper in src/lib.rs");
        let once = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        let r2 = apply_slim_local_profile(&mut input, "fix helper in src/lib.rs");
        let twice = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        assert_eq!(once, twice);
        assert_eq!(r1.after_tokens, r2.before_tokens);
    }

    #[test]
    fn model_size_profile_picker_and_small_token_budget() {
        assert_eq!(
            pick_model_size_profile("local/qwen2.5-coder-7b"),
            ModelSizeProfile::Small
        );
        assert_eq!(
            pick_model_size_profile("local/qwen3-30b-a3b"),
            ModelSizeProfile::Small
        );
        assert_eq!(
            pick_model_size_profile("local/qwen2.5-72b"),
            ModelSizeProfile::Mid
        );
        assert_eq!(pick_model_size_profile("grok-4"), ModelSizeProfile::Large);
        assert_eq!(
            pick_model_size_profile("claude-sonnet-4"),
            ModelSizeProfile::Large
        );

        let prompt = full_code_system_prompt();
        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(prompt)],
        }];
        let report = apply_slim_local_profile_for_model(
            &mut input,
            "rename parse_line in src/lib.rs",
            "local/qwen2.5-coder-7b",
        );
        let after_text = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        assert!(after_text.contains("## Tool Examples"));
        assert!(
            report.after_tokens <= SLIM_LOCAL_TOKEN_TARGET,
            "small profile tokens={} exceeded target={}",
            report.after_tokens,
            SLIM_LOCAL_TOKEN_TARGET
        );
    }
}
