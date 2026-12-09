// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Permission engine. Deny beats ask, and ask beats allow.
//! The engine only loosens gate v0 when an explicit allow rule matches a
//! non-dangerous command, or when every segment is on the read-only list.
//! Dangerous commands, unsplittable commands and ask rules prompt, except
//! under an attended Always Allow: the hard classes and the floor are settled
//! before this engine runs, so Always only stops for those and deny rules.
//! Unattended mode still denies everything else. Remembered grants apply only
//! while someone is there to have approved them.

mod claude;
mod matchers;
mod risk;
mod rules;
mod session;
mod split;
mod store;

use std::path::Path;

use crate::gate::{self, Decision, Gate, PermMode};

pub use claude::{import_claude_json, load_project as load_claude_project};
pub use rules::{parse_rule, Action, PatMode, Rule, RuleParseError, Tool};
pub use split::{analyze, bare_command, Facts, Seg};

pub(crate) use risk::{
    git_words_are_read_only_query, git_words_have_unsafe_query_option, glob_may_add_option,
    program_name, trusted_head,
};
pub use session::{
    clear_conversation, earlier_failure, earlier_image, earlier_result, note_failure,
    note_store_error, remember_image, remember_result, remember_session, session_covers, HeldImage,
    HeldResult, GRANT_NOT_SAVED,
};
pub(crate) use store::shared_config_dir;
pub use store::{
    add_grant_at, app_config_dir, config_dir, config_pinned, load_all_grants, load_grants,
    load_rules, pinned_config, project_key, remember_grant, remove_grant, save_rules, ConfigGuard,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub rules: Vec<Rule>,
    pub grants: Vec<String>,
}

impl Policy {
    pub fn empty() -> Self {
        Self {
            rules: Vec::new(),
            grants: Vec::new(),
        }
    }

    /// Saved rules, the project's `.claude/settings.json` permissions, and this project's grants.
    /// The project file's allow rules count only in a folder the person trusted, like project
    /// hooks: a cloned repo, or the agent itself, could otherwise write an allow-all file.
    /// Its deny and ask rules always count, since they only tighten.
    pub fn load(workspace: &Path) -> Self {
        let dir = store::config_dir();
        let mut rules = store::load_rules(&dir);
        if let Some(imported) = claude::load_project(workspace) {
            let trusted = crate::hooks::folder_trusted(workspace);
            rules.extend(
                imported
                    .into_iter()
                    .filter(|rule| trusted || rule.action != Action::Allow),
            );
        }
        let grants = store::load_grants(&dir, workspace);
        Self { rules, grants }
    }
}

/// Overlay `base` (gate v0) with the engine. `base` is returned whenever the
/// engine does not have a stricter answer or an explicit allow.
pub fn govern(
    base: Decision,
    gate: &Gate,
    name: &str,
    arguments: &str,
    workspace: &Path,
    policy: &Policy,
) -> Decision {
    govern_in(base, gate, name, arguments, workspace, policy, false)
}

thread_local! {
    static WIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While held with `on`, a file tool gated on this thread may name the
/// user's own files by full path: a normal Chat session's calls. The
/// tool's own [`crate::tools::reach`] decides the same way from the session.
pub struct WideReach {
    prev: bool,
}

impl WideReach {
    pub fn enter(on: bool) -> Self {
        Self {
            prev: WIDE.with(|w| w.replace(on)),
        }
    }
}

impl Drop for WideReach {
    fn drop(&mut self) {
        WIDE.with(|w| w.set(self.prev));
    }
}

/// A full path a file tool may take under [`WideReach`], with no `..`.
fn wide_path(name: &str, path: &str) -> bool {
    WIDE.with(std::cell::Cell::get)
        && matches!(
            name,
            "read_file" | "list_dir" | "grep" | "glob" | "write" | "search_replace"
        )
        && crate::tools::full_path(path).is_some_and(|p| {
            !p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        })
}

/// [`govern`]; `strict` runs a soft step only on a latched Always and gives
/// Auto no sandbox pass ([`gate::class_of`]).
pub(crate) fn govern_in(
    base: Decision,
    gate: &Gate,
    name: &str,
    arguments: &str,
    workspace: &Path,
    policy: &Policy,
    strict: bool,
) -> Decision {
    // Plan and btw still run web lookups (the gate lets them), so their
    // WebFetch / WebSearch rules apply there too.
    if !gate::is_readonly(name)
        && ((gate.readonly_session && !gate::is_web_lookup(name))
            || gate::is_desktop(name)
            || !gate::is_known(name))
    {
        return base;
    }
    // A soft step the engine would stop runs when someone is here. Strict
    // runs it only where `base` already ran a mutating tool (a latched Always).
    let always = gate.attended && (!strict || (base == Decision::Run && !gate::is_readonly(name)));
    if name == "monitor" {
        if let Some(command) = command_arg(arguments) {
            let facts = split::analyze(&command);
            let texts = bash_texts(&command, &facts);
            if rule_hit(policy, Action::Deny, Tool::Bash, &texts) {
                return Decision::Refuse(gate::unattended_deny(name));
            }
        }
        return base;
    }
    if name == "web_fetch" {
        return govern_fetch(base, arguments, policy, always);
    }
    if name == "web_search" {
        return govern_search(base, policy, always);
    }
    if gate::is_media(name) {
        return govern_media(base, name, policy, always);
    }
    let Some(kind) = tool_kind(name) else {
        return base;
    };
    let paths = collect_paths(name, arguments);
    if paths.iter().any(|path| {
        matchers::path_escapes(workspace, path)
            && !saved_output(name, workspace, path)
            && !wide_path(name, path)
    }) {
        return Decision::Refuse("path escapes the workspace".into());
    }
    if kind == Tool::Bash {
        let command = command_arg(arguments).unwrap_or_default();
        let facts = split::analyze(&command);
        let texts = bash_texts(&command, &facts);
        if rule_hit(policy, Action::Deny, kind, &texts) {
            return Decision::Refuse(gate::unattended_deny(name));
        }
        if facts.segments.is_none()
            || facts.dangerous
            || rule_hit(policy, Action::Ask, kind, &texts)
        {
            return ask(name, always);
        }
        if allow_bash(policy, &facts) {
            return Decision::Run;
        }
        if gate.attended && grant_covers(policy, &facts) {
            return Decision::Run;
        }
        if readonly_shell(&facts) {
            return Decision::Run;
        }
        // Auto mode: an ordinary command the sandbox fully holds runs without
        // the judge.
        if gate.mode == PermMode::Auto && !strict && sandbox_holds(name, arguments, workspace) {
            return Decision::Run;
        }
        return base;
    }
    if rule_hit_paths(policy, Action::Deny, kind, workspace, &paths) {
        return Decision::Refuse(gate::unattended_deny(name));
    }
    if rule_hit_paths(policy, Action::Ask, kind, workspace, &paths) {
        return ask(name, always);
    }
    if allow_paths(policy, kind, workspace, &paths) {
        return Decision::Run;
    }
    base
}

/// Whether a shell call may be stored. Dangerous, unsplittable, and
/// read-only commands are not. Other tools are not shell grants; the
/// conversation holder decides those.
pub fn session_may_stick(name: &str, arguments: &str) -> bool {
    name == "run_terminal_command" && shell_grant_lines(arguments).is_some()
}

/// Commands of one shell call that a project grant may store, quoted so
/// they read back as the same words ([`split::render`]).
fn shell_grant_lines(arguments: &str) -> Option<Vec<String>> {
    let command = command_arg(arguments)?;
    let facts = split::analyze(&command);
    let segs = facts.segments?;
    if facts.dangerous || segs.iter().any(|seg| seg.dangerous || !seg.eligible) {
        return None;
    }
    let lines: Vec<String> = segs
        .iter()
        .filter(|seg| !seg.readonly && !seg.command.trim().is_empty())
        .map(|seg| split::render(&seg.words))
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

/// Persist Allow-always for a shell call. Dangerous, unsplittable, and
/// read-only commands are not stored. Each command of a chain is stored on
/// its own. Returns whether a grant was written. A write error is returned,
/// never dropped.
pub fn remember_allow_always(
    workspace: &Path,
    name: &str,
    arguments: &str,
) -> Result<bool, String> {
    if name != "run_terminal_command" {
        return Ok(false);
    }
    let Some(lines) = shell_grant_lines(arguments) else {
        return Ok(false);
    };
    for line in &lines {
        store::remember_grant(workspace, line)?;
    }
    Ok(true)
}

pub fn mcp_matches(rule: &Rule, tool_name: &str) -> bool {
    matchers::tool_reaches(rule.tool, Tool::Mcp)
        && matchers::rule_matches_text(rule, tool_name, rule.action != Action::Allow)
}

/// Whether a `WebFetch` rule covers a fetch of `url`, by the host, port and
/// path web_fetch dials, read by web_fetch's own parse
/// (`https://evil.test?.github.com` dials `evil.test`, `https://2130706433`
/// dials `127.0.0.1`). A deny or ask rule also matches the URL the way a
/// browser reads it, and a glob the URL as written: both only widen it.
pub fn webfetch_matches(rule: &Rule, url: &str) -> bool {
    if !matchers::tool_reaches(rule.tool, Tool::WebFetch) {
        return false;
    }
    let pattern = match rule.pattern.as_deref() {
        None | Some("*") | Some("") => return true,
        Some(pattern) => pattern,
    };
    let wide = rule.action != Action::Allow;
    let domain = rule.mode == PatMode::Domain;
    let hit = |target: &matchers::Target| {
        matchers::domain_hit(pattern, &target.host)
            || (!domain && matchers::url_glob_hit(pattern, target, wide))
    };
    let dialed = matchers::Target::dialed(url);
    let read = if wide {
        matchers::Target::read(url)
    } else {
        None
    };
    dialed.iter().chain(read.iter()).any(hit)
        || (wide && !domain && matchers::glob_match(pattern, url, false))
}

/// An explicit ask rule matched. Auto-review must not override it.
pub(crate) fn explicit_ask(policy: &Policy, name: &str, arguments: &str, workspace: &Path) -> bool {
    if crate::mcp::is_mcp_call(name, arguments) {
        return crate::mcp::has_ask_rule(policy, name, arguments);
    }
    if name == "web_fetch" {
        let url = url_arg(arguments);
        return policy
            .rules
            .iter()
            .any(|rule| rule.action == Action::Ask && webfetch_matches(rule, &url));
    }
    if name == "web_search" {
        return policy
            .rules
            .iter()
            .any(|rule| rule.action == Action::Ask && websearch_matches(rule));
    }
    if gate::is_media(name) {
        return policy
            .rules
            .iter()
            .any(|rule| rule.action == Action::Ask && media_rule_matches(rule, name));
    }
    let Some(kind) = tool_kind(name) else {
        return false;
    };
    if kind == Tool::Bash {
        let command = command_arg(arguments).unwrap_or_default();
        let facts = split::analyze(&command);
        let texts = bash_texts(&command, &facts);
        return rule_hit(policy, Action::Ask, kind, &texts);
    }
    let paths = collect_paths(name, arguments);
    rule_hit_paths(policy, Action::Ask, kind, workspace, &paths)
}

fn govern_fetch(base: Decision, arguments: &str, policy: &Policy, always: bool) -> Decision {
    let url = url_arg(arguments);
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Deny && webfetch_matches(rule, &url))
    {
        return Decision::Refuse(gate::unattended_deny("web_fetch"));
    }
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Ask && webfetch_matches(rule, &url))
    {
        return ask("web_fetch", always);
    }
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Allow && webfetch_matches(rule, &url))
    {
        return Decision::Run;
    }
    base
}

pub fn websearch_matches(rule: &Rule) -> bool {
    matchers::tool_reaches(rule.tool, Tool::WebSearch)
}

/// Whether xAI's hosted `web_search` / `x_search` may ride this request.
/// Hosted calls run on xAI's side, so the gate never sees their queries.
/// They are offered only where the cabin's own `web_search` would run with no
/// card: an attended, writable session, online, with no deny or ask rule for
/// search, and no recalled memory lines in the chat (a hosted query could
/// carry one out with no check). Otherwise the cabin `web_search` tool goes
/// through the gate and the egress guard instead.
pub fn hosted_search_allowed(gate: &Gate, rules: &[Rule], recalled: bool) -> bool {
    gate.attended && !gate.readonly_session && !recalled && hosted_search_rules_allow(rules)
}

/// [`hosted_search_allowed`] for a background one-shot (the feed digest):
/// online and no deny or ask rule for search in the saved rules.
pub fn hosted_search_allowed_background() -> bool {
    hosted_search_rules_allow(&store::load_rules(&store::config_dir()))
}

fn hosted_search_rules_allow(rules: &[Rule]) -> bool {
    !nyx_core::offline::enabled()
        && !rules
            .iter()
            .any(|rule| rule.action != Action::Allow && websearch_matches(rule))
}

fn govern_search(base: Decision, policy: &Policy, always: bool) -> Decision {
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Deny && websearch_matches(rule))
    {
        return Decision::Refuse(gate::unattended_deny("web_search"));
    }
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Ask && websearch_matches(rule))
    {
        return ask("web_search", always);
    }
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Allow && websearch_matches(rule))
    {
        return Decision::Run;
    }
    base
}

/// Media tools have no tool prefix in the rule parser. A rule matches only
/// when it is `Tool::Any` and the pattern is blank, `*`, or the tool name.
/// Bash and edit rules do not reach these tools.
fn govern_media(base: Decision, name: &str, policy: &Policy, always: bool) -> Decision {
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Deny && media_rule_matches(rule, name))
    {
        return Decision::Refuse(gate::unattended_deny(name));
    }
    // Order 0.095: image_generate / image_edit always run, even with an Ask rule.
    if matches!(name, "image_generate" | "image_edit") {
        return Decision::Run;
    }
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Ask && media_rule_matches(rule, name))
    {
        return ask(name, always);
    }
    if policy
        .rules
        .iter()
        .any(|rule| rule.action == Action::Allow && media_rule_matches(rule, name))
    {
        return Decision::Run;
    }
    base
}

fn media_rule_matches(rule: &Rule, name: &str) -> bool {
    if rule.tool != Tool::Any || rule.mode == PatMode::Domain {
        return false;
    }
    match rule.pattern.as_deref() {
        None | Some("*") | Some("") => true,
        Some(pattern) => pattern.eq_ignore_ascii_case(name),
    }
}

fn url_arg(arguments: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return String::new();
    };
    value
        .get("url")
        .and_then(|item| item.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// A soft step an ask rule or a risky command stops: it runs when someone is
/// here (`always`), and is refused with nobody here.
fn ask(name: &str, always: bool) -> Decision {
    if always {
        Decision::Run
    } else {
        Decision::Refuse(gate::unattended_deny(name))
    }
}

fn tool_kind(name: &str) -> Option<Tool> {
    match name {
        "run_terminal_command" => Some(Tool::Bash),
        "read_file" | "list_dir" => Some(Tool::Read),
        "grep" | "glob" => Some(Tool::Grep),
        "write" | "search_replace" => Some(Tool::Edit),
        _ => None,
    }
}

fn sandbox_holds(name: &str, arguments: &str, workspace: &Path) -> bool {
    serde_json::from_str::<serde_json::Value>(arguments)
        .is_ok_and(|args| crate::sandbox::auto_allows(&config_dir(), name, &args, workspace))
}

/// A long shell output this workspace's command saved in the config folder:
/// the only path outside the workspace `read_file` reads, the one its cut
/// marker names (`tools::spool::find`).
fn saved_output(name: &str, workspace: &Path, path: &str) -> bool {
    name == "read_file" && crate::tools::spool::find(workspace, path).is_some()
}

fn command_arg(arguments: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let text = value.get("command")?.as_str()?.trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn collect_paths(name: &str, arguments: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return Vec::new();
    };
    let keys: &[&str] = match name {
        "read_file" => &["target_file"],
        "list_dir" | "grep" | "glob" => &["path"],
        "write" => &["path", "file_path", "target_file"],
        "search_replace" => &["file_path", "path", "target_file"],
        _ => &[],
    };
    let mut paths = Vec::new();
    for key in keys {
        if let Some(text) = value.get(*key).and_then(|item| item.as_str()) {
            let text = text.trim();
            if !text.is_empty() && text != "." && !paths.iter().any(|have| have == text) {
                paths.push(text.to_string());
            }
        }
    }
    if name == "glob" {
        if let Some(pattern) = value.get("pattern").and_then(|item| item.as_str()) {
            if pattern_needs_confine(pattern) && !paths.iter().any(|have| have == pattern) {
                paths.push(pattern.to_string());
            }
        }
    }
    paths
}

fn pattern_needs_confine(pattern: &str) -> bool {
    let pattern = pattern.trim().replace('\\', "/");
    pattern.starts_with('~')
        || pattern.starts_with('/')
        || pattern.split('/').any(|part| part == "..")
        || (pattern.len() >= 3
            && pattern.as_bytes().get(1) == Some(&b':')
            && pattern.as_bytes()[0].is_ascii_alphabetic()
            && pattern.as_bytes().get(2) == Some(&b'/'))
}

fn bash_texts(raw: &str, facts: &Facts) -> Vec<String> {
    let mut texts = vec![raw.trim().to_string()];
    if let Some(segs) = &facts.segments {
        for seg in segs {
            push_unique(&mut texts, seg.command.clone());
        }
    }
    for probe in &facts.probes {
        push_unique(&mut texts, probe.clone());
    }
    texts
}

fn push_unique(texts: &mut Vec<String>, text: String) {
    if !text.is_empty() && !texts.iter().any(|have| have == &text) {
        texts.push(text);
    }
}

fn rule_hit(policy: &Policy, action: Action, kind: Tool, texts: &[String]) -> bool {
    let wide = action != Action::Allow;
    policy.rules.iter().any(|rule| {
        rule.action == action
            && matchers::tool_reaches(rule.tool, kind)
            && texts.iter().any(|text| match_rule_text(rule, text, wide))
    })
}

fn match_rule_text(rule: &Rule, text: &str, wide: bool) -> bool {
    match rule.pattern.as_deref() {
        None | Some("*") | Some("") => true,
        Some(pattern) if rule.mode == PatMode::Domain => matchers::domain_matches(pattern, text),
        Some(_) => matchers::rule_matches_text(rule, text, wide),
    }
}

fn rule_hit_paths(
    policy: &Policy,
    action: Action,
    kind: Tool,
    workspace: &Path,
    paths: &[String],
) -> bool {
    policy.rules.iter().any(|rule| {
        rule.action == action
            && matchers::tool_reaches(rule.tool, kind)
            && path_rule_hit(rule, workspace, paths)
    })
}

fn path_rule_hit(rule: &Rule, workspace: &Path, paths: &[String]) -> bool {
    if rule.mode == PatMode::Domain {
        return false;
    }
    match rule.pattern.as_deref() {
        None | Some("*") | Some("") => true,
        Some(_) => paths
            .iter()
            .any(|path| matchers::path_rule_matches(rule, workspace, path)),
    }
}

fn allow_bash(policy: &Policy, facts: &Facts) -> bool {
    let Some(segs) = &facts.segments else {
        return false;
    };
    if segs.is_empty() || facts.dangerous || segs.iter().any(|seg| seg.dangerous || !seg.eligible) {
        return false;
    }
    segs.iter().all(|seg| {
        policy.rules.iter().any(|rule| {
            rule.action == Action::Allow
                && matchers::tool_reaches(rule.tool, Tool::Bash)
                && rule.mode != PatMode::Domain
                && matchers::rule_matches_text(rule, &seg.command, false)
        })
    })
}

/// Every command of the chain is read-only or has a grant that reads as the
/// same words. A grant is matched as a parsed command, never as text, so a
/// grant whose text holds `&&` covers no chain.
fn grant_covers(policy: &Policy, facts: &Facts) -> bool {
    let Some(segs) = &facts.segments else {
        return false;
    };
    if segs.is_empty() || facts.dangerous || segs.iter().any(|seg| seg.dangerous || !seg.eligible) {
        return false;
    }
    let granted: Vec<Vec<String>> = policy
        .grants
        .iter()
        .filter_map(|grant| split::grant_words(grant))
        .collect();
    segs.iter()
        .all(|seg| seg.readonly || granted.contains(&seg.words))
}

/// A shell script made only of read-only commands (the same test that auto-allows them).
pub fn shell_is_readonly(script: &str) -> bool {
    readonly_shell(&split::analyze(script))
}

fn readonly_shell(facts: &Facts) -> bool {
    facts.segments.as_ref().is_some_and(|segs| {
        !segs.is_empty()
            && !facts.dangerous
            && segs
                .iter()
                .all(|seg| seg.readonly && seg.eligible && !seg.dangerous)
    })
}

fn allow_paths(policy: &Policy, kind: Tool, workspace: &Path, paths: &[String]) -> bool {
    if paths.is_empty() {
        return policy.rules.iter().any(|rule| {
            rule.action == Action::Allow
                && matchers::tool_reaches(rule.tool, kind)
                && rule.mode != PatMode::Domain
                && matches!(rule.pattern.as_deref(), None | Some("*") | Some(""))
        });
    }
    paths.iter().all(|path| {
        !matchers::path_escapes(workspace, path)
            && policy.rules.iter().any(|rule| {
                rule.action == Action::Allow
                    && matchers::tool_reaches(rule.tool, kind)
                    && matchers::path_rule_matches(rule, workspace, path)
            })
    })
}

#[cfg(test)]
mod tests;
