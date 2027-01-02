//! Deterministic read of whether a user message asks for tool-backed work, and
//! whether an assistant reply is a zero-tool promise. No model, disk, or network.

use super::ask;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// Board/card/issue/tool workflow (agentic orchestration).
    Agentic,
    /// Repo/code/files implementation work.
    Coding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionIntent {
    pub kind: ActionKind,
    /// The latest message was a go-ahead that continues an earlier action ask.
    pub inherits_prior: bool,
}

/// Classify the latest user message. `prior_user_texts` is chronological, oldest
/// first (newest entry is the message before `user_text`).
pub fn classify(user_text: &str, prior_user_texts: &[&str]) -> Option<ActionIntent> {
    let own = normalize(ask::own_words(user_text));
    if own.is_empty() || is_internal_user_note(user_text) {
        return None;
    }
    if clears_pending_action(&own) {
        return None;
    }
    if let Some(kind) = classify_direct_action(&own) {
        if plan_only_no_execution(&own) {
            return None;
        }
        if is_quoted_instruction_only(user_text) {
            return None;
        }
        return Some(ActionIntent {
            kind,
            inherits_prior: false,
        });
    }
    if is_go_ahead(&own) {
        return recover_pending_action(prior_user_texts).map(|kind| ActionIntent {
            kind,
            inherits_prior: true,
        });
    }
    if is_bare_casual_ack(&own) {
        return None;
    }
    if is_greeting_only(&own) || is_how_to_question(&own) {
        return None;
    }
    None
}

/// True when the newest user turn asks in plain prose (no fence, code file path,
/// or stack/compiler trace) to do code work on a named code object.
/// Deterministic and local: no model call, disk I/O, or network.
pub fn prose_coding_intent(user_text: &str, prior_user_texts: &[&str]) -> bool {
    if is_internal_user_note(user_text) || is_quoted_instruction_only(user_text) {
        return false;
    }
    if super::light_start::structural_coding_evidence(user_text, false) {
        return false;
    }
    let own = normalize(ask::own_words(user_text));
    if own.is_empty()
        || clears_pending_action(&own)
        || is_bare_casual_ack(&own)
        || is_greeting_only(&own)
        || is_how_to_question(&own)
        || plan_only_no_execution(&own)
    {
        return false;
    }
    let toks = words(&own);
    if toks.is_empty() {
        return false;
    }

    const CODING_WORK_VERBS: &[&str] = &[
        "fix",
        "fixing",
        "change",
        "implement",
        "refactor",
        "add",
        "repair",
        "debug",
        "write",
        "edit",
        "update",
        "patch",
        "modify",
        "rewrite",
        "rename",
        "remove",
        "delete",
        "optimize",
        "optimise",
        "build",
        "run",
        "check",
        "test",
    ];
    const IMPERATIVE_CODING_VERBS: &[&str] = &[
        "fix",
        "change",
        "implement",
        "refactor",
        "add",
        "repair",
        "debug",
        "write",
        "edit",
        "update",
        "patch",
        "modify",
        "rewrite",
        "rename",
        "remove",
        "delete",
        "optimize",
        "optimise",
    ];

    let direct_coding = matches!(
        classify(user_text, prior_user_texts),
        Some(ActionIntent {
            kind: ActionKind::Coding,
            inherits_prior: false,
        })
    );
    let clause_starts: Vec<&str> = own
        .split([',', '.', ';', '\n'])
        .filter_map(|c| words(c).into_iter().next())
        .collect();
    let imperative_clause = clause_starts
        .iter()
        .any(|w| IMPERATIVE_CODING_VERBS.contains(w));
    let action_frame = direct_coding
        || imperative_clause
        || looks_like_action_ask(&own)
        || own.contains("let's ")
        || own.contains("lets ");
    if !action_frame {
        return false;
    }

    let verb_indices: Vec<usize> = toks
        .iter()
        .enumerate()
        .filter_map(|(i, w)| CODING_WORK_VERBS.contains(w).then_some(i))
        .collect();
    if verb_indices.is_empty() {
        return false;
    }

    const CODE_OBJECT_PHRASES: &[&str] = &[
        "unit test",
        "unit tests",
        "integration test",
        "integration tests",
        "test suite",
        "test case",
        "test cases",
        "pull request",
        "merge conflict",
        "type error",
        "syntax error",
        "build error",
        "source code",
        "dead code",
        "memory leak",
        "race condition",
        "null pointer",
        "infinite loop",
        "exit code",
        "code path",
    ];
    if CODE_OBJECT_PHRASES
        .iter()
        .any(|phrase| contains_word_phrase(&toks, phrase))
    {
        return true;
    }

    const CODE_OBJECT_TOKENS: &[&str] = &[
        "test",
        "tests",
        "parser",
        "parsers",
        "function",
        "functions",
        "fn",
        "module",
        "modules",
        "build",
        "builds",
        "bug",
        "bugs",
        "script",
        "scripts",
        "file",
        "files",
        "code",
        "codebase",
        "repo",
        "repository",
        "crate",
        "crates",
        "compiler",
        "linter",
        "clippy",
        "cargo",
        "eslint",
        "tsc",
        "vite",
        "vitest",
        "pytest",
        "jest",
        "webpack",
        "rust",
        "typescript",
        "javascript",
        "python",
        "golang",
        "sql",
        "regex",
        "struct",
        "structs",
        "enum",
        "enums",
        "trait",
        "traits",
        "interface",
        "interfaces",
        "method",
        "methods",
        "lexer",
        "tokenizer",
        "ast",
        "router",
        "handler",
        "handlers",
        "middleware",
        "endpoint",
        "endpoints",
        "serializer",
        "deserializer",
        "formatter",
        "validator",
        "resolver",
        "sidecar",
        "cli",
        "sdk",
        "api",
        "apis",
        "diff",
        "commit",
        "branch",
        "dockerfile",
        "makefile",
        "json",
        "yaml",
        "toml",
        "dependency",
        "dependencies",
        "import",
        "imports",
        "export",
        "exports",
        "macro",
        "macros",
        "closure",
        "mutex",
        "deadlock",
        "segfault",
        "panic",
        "panics",
        "regression",
    ];
    const VERB_OR_NOUN_OBJECTS: &[&str] = &["build", "test", "file", "patch", "code", "script"];

    let clause_start_indices: Vec<usize> = {
        let mut out = Vec::new();
        let mut offset = 0usize;
        for clause in own.split([',', '.', ';', '\n']) {
            let cw = words(clause);
            if !cw.is_empty() {
                out.push(offset);
                offset += cw.len();
            }
        }
        out
    };

    toks.iter().enumerate().any(|(i, tok)| {
        if !CODE_OBJECT_TOKENS.contains(tok) {
            return false;
        }
        if VERB_OR_NOUN_OBJECTS.contains(tok) && clause_start_indices.contains(&i) {
            return false;
        }
        verb_indices.iter().any(|&v| v != i)
    })
}

fn contains_word_phrase(toks: &[&str], phrase: &str) -> bool {
    let want: Vec<&str> = phrase.split_whitespace().collect();
    if want.is_empty() || toks.len() < want.len() {
        return false;
    }
    toks.windows(want.len()).any(|w| w == want.as_slice())
}

/// True when the reply promises work without evidence of progress (finalize guard).
pub fn is_zero_tool_promise(reply: &str) -> bool {
    let stripped = strip_code_and_quotes(reply);
    if stripped.trim().is_empty() {
        return false;
    }
    if crate::drive::announced_not_done(&stripped, false).is_some() {
        return true;
    }
    let lower = normalize(&stripped);
    if short_promise_ack(&lower) {
        return true;
    }
    promise_future_tense(&lower)
}

/// True for one clarifying question or a plain missing-info line (valid zero-tool end).
/// Cabin note injected on the first zero-tool action miss (finalize guard).
pub const ZERO_TOOL_ACTION_NOTE: &str = "The user asked you to do this now. Nothing has run. Call the appropriate tool now as your next step. If the task is a Notion card, look up that card first. If no project folder is attached, check existing projects and use the project-folder tool. If you truly cannot proceed, ask one specific question or state exactly what is missing. Do not reply with another promise.";

/// User-visible strings from history before index `before`, oldest first.
pub fn prior_user_texts(history: &[crate::InputItem], before: usize) -> Vec<String> {
    use crate::{ContentPart, InputItem};
    history
        .iter()
        .take(before)
        .filter_map(|item| {
            let InputItem::Message { role, content } = item else {
                return None;
            };
            if role != "user" {
                return None;
            }
            let ContentPart::InputText(t) = content.first()? else {
                return None;
            };
            let text = crate::prefix_cache::visible_user_text(t);
            if is_internal_user_note(text) {
                return None;
            }
            Some(text.to_string())
        })
        .collect()
}

/// Borrowing view of `prior_user_texts` for [`classify`].
pub fn prior_refs(texts: &[String]) -> Vec<&str> {
    texts.iter().map(String::as_str).collect()
}

/// Prior user texts from a request, excluding the newest user message.
pub fn prior_user_from_input(input: &[crate::InputItem]) -> Vec<String> {
    let last = input
        .iter()
        .rposition(|item| {
            matches!(
                item,
                crate::InputItem::Message { role, .. } if role == "user"
            )
        })
        .unwrap_or(0);
    prior_user_texts(input, last)
}

/// Classify the latest ask using prior user messages in `history`.
pub fn action_for_turn(
    user_text: &str,
    history: &[crate::InputItem],
    ask_at: usize,
) -> Option<ActionIntent> {
    let priors = prior_user_texts(history, ask_at);
    let refs = prior_refs(&priors);
    classify(user_text, &refs)
}

pub fn is_valid_zero_tool_ending(reply: &str) -> bool {
    if is_zero_tool_promise(reply) {
        return false;
    }
    let stripped = strip_code_and_quotes(reply);
    let text = stripped.trim();
    if text.is_empty() {
        return false;
    }
    if text.contains('?') {
        let lower = normalize(text);
        return text.chars().filter(|c| *c == '?').count() <= 2
            && !promise_future_tense(&lower)
            && (asks_clarifying(&lower) || lower.ends_with('?'));
    }
    let lower = normalize(text);
    missing_info_statement(&lower)
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace(" - ", " — ")
}

pub(super) fn is_internal_user_note(text: &str) -> bool {
    const TAGS: [&str; 6] = [
        "<cabin-note>",
        "<background-notice>",
        "<harness_ledger>",
        "<standing_rules>",
        "<conversation_summary>",
        "This session is being continued",
    ];
    let t = text.trim_start();
    TAGS.iter().any(|tag| t.starts_with(tag))
}

fn clears_pending_action(lower: &str) -> bool {
    const STOP: &[&str] = &[
        "stop",
        "stop it",
        "cancel",
        "cancel that",
        "never mind",
        "nevermind",
        "forget it",
        "leave it",
        "don't bother",
        "dont bother",
        "that's enough",
        "thats enough",
        "we're done",
        "were done",
        "all done",
        "that's all",
        "thats all",
        "no thanks",
        "nah skip",
    ];
    let bare = bare_phrase(lower);
    STOP.iter().any(|s| bare == *s || lower.starts_with(&format!("{s},")))
}

fn is_go_ahead(lower: &str) -> bool {
    const PHRASES: &[&str] = &[
        "ok get it done",
        "okay get it done",
        "get it done",
        "go ahead",
        "go on",
        "do it",
        "proceed",
        "please proceed",
        "start",
        "start now",
        "continue",
        "keep going",
        "yes do it",
        "yes, do it",
        "yep do it",
        "try again",
        "have at it",
        "sounds good go",
        "lgtm",
        "ship it",
    ];
    let bare = bare_phrase(lower);
    PHRASES.iter().any(|p| bare == *p || bare.starts_with(&format!("{p},")))
        || (bare.starts_with("ok ") && bare.contains("get it done"))
        || bare == "yes go"
        || bare.starts_with("go ahead")
}

fn is_bare_casual_ack(lower: &str) -> bool {
    const ACKS: &[&str] = &[
        "ok", "okay", "k", "thanks", "thank you", "thx", "cool", "nice", "great", "awesome",
        "perfect", "got it", "understood", "yep", "yeah", "sure", "fine", "alright", "roger",
    ];
    let bare = bare_phrase(lower);
    ACKS.contains(&bare.as_str())
}

fn is_greeting_only(lower: &str) -> bool {
    const HI: &[&str] = &[
        "hi", "hello", "hey", "good morning", "good afternoon", "good evening", "yo", "sup",
        "howdy",
    ];
    let bare = bare_phrase(lower);
    HI.contains(&bare.as_str())
        || bare.starts_with("hey ")
            && bare.split_whitespace().count() <= 4
            && !contains_action_verb(lower)
}

fn is_how_to_question(lower: &str) -> bool {
    lower.contains('?')
        && (lower.starts_with("how do i ")
            || lower.starts_with("how can i ")
            || lower.starts_with("how would i ")
            || lower.starts_with("what is the way to ")
            || lower.starts_with("teach me how "))
}

fn plan_only_no_execution(lower: &str) -> bool {
    (lower.contains("just plan")
        || lower.contains("only plan")
        || lower.contains("plan only")
        || lower.contains("don't change anything")
        || lower.contains("dont change anything")
        || lower.contains("do not change anything")
        || lower.contains("without changing")
        || lower.contains("no code changes"))
        && !lower.contains("then implement")
        && !lower.contains("then build")
}

fn is_quoted_instruction_only(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with('>') && !t.contains('\n'))
        || (t.starts_with('"') && t.ends_with('"') && t.matches('"').count() == 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.matches('\'').count() == 2)
}

fn recover_pending_action(prior_user_texts: &[&str]) -> Option<ActionKind> {
    for raw in prior_user_texts.iter().rev() {
        if is_internal_user_note(raw) {
            continue;
        }
        let lower = normalize(ask::own_words(raw));
        if lower.is_empty() {
            continue;
        }
        if clears_pending_action(&lower) {
            return None;
        }
        if is_bare_casual_ack(&lower) || is_go_ahead(&lower) {
            continue;
        }
        if plan_only_no_execution(&lower) || is_how_to_question(&lower) || is_greeting_only(&lower) {
            continue;
        }
        return classify_direct_action(&lower);
    }
    None
}

/// True when the latest user message asks to make, generate, design, create,
/// model, build, or print a 3D printable model, figurine, print, or mesh.
/// Deterministic and local: no model call, disk I/O, or network.
pub fn is_printable_3d_model_request(text: &str) -> bool {
    if is_internal_user_note(text) || is_quoted_instruction_only(text) {
        return false;
    }
    let own = normalize(ask::own_words(text));
    if own.is_empty()
        || clears_pending_action(&own)
        || is_bare_casual_ack(&own)
        || is_greeting_only(&own)
        || plan_only_no_execution(&own)
        || is_how_to_question(&own)
    {
        return false;
    }
    is_printable_3d_model_ask(&own)
}

fn is_printable_3d_model_ask(lower: &str) -> bool {
    if is_how_to_question(lower) {
        return false;
    }
    const SOFTWARE_CODING_CUES: &[&str] = &[
        "rust",
        "cargo",
        "crate",
        "typescript",
        "javascript",
        "golang",
        "repo",
        "repository",
        "pull request",
        "unit test",
        ".rs",
        ".ts",
        ".tsx",
        "src/",
        "parser",
    ];
    if SOFTWARE_CODING_CUES.iter().any(|c| lower.contains(c)) {
        return false;
    }
    let toks = words(lower);
    if toks.is_empty() {
        return false;
    }

    const STRONG_VERBS: &[&str] = &[
        "generate", "make", "create", "design", "build", "sculpt", "craft", "render", "produce",
        "export",
    ];
    let has_strong_verb = toks.iter().any(|w| STRONG_VERBS.contains(w));

    let clause_starts: Vec<&str> = lower
        .split([',', '.', ';', '\n'])
        .filter_map(|c| words(c).into_iter().next())
        .collect();
    const REQUEST_FRAMING: &[&str] = &[
        "to print",
        "to model",
        "3d print",
        "print me",
        "print a",
        "model me",
        "model a",
        "want to print",
        "need to print",
        "want to model",
        "need to model",
        "want a 3d",
        "need a 3d",
    ];
    let has_ambiguous_verb = (toks.contains(&"model") || toks.contains(&"print"))
        && (clause_starts
            .iter()
            .any(|w| *w == "model" || *w == "print")
            || looks_like_action_ask(lower)
            || REQUEST_FRAMING.iter().any(|p| lower.contains(p)));

    if !has_strong_verb && !has_ambiguous_verb {
        return false;
    }

    const PHRASES: &[&str] = &[
        "3d printable",
        "3d model",
        "3d models",
        "3d print",
        "3d prints",
        "3d mesh",
        "3d figurine",
        "3d miniature",
        "3d sculpture",
        "3d bust",
        "3d object",
        "3d part",
        "printable model",
        "printable figurine",
        "printable miniature",
        "printable mesh",
        "printable part",
        "printable bracket",
        "cad model",
        "watertight mesh",
        "multi color print",
        "multicolor print",
    ];
    if PHRASES.iter().any(|p| contains_word_phrase(&toks, p)) {
        return true;
    }

    const FILE_OR_TOOL_TOKENS: &[&str] = &["stl", "3mf", "openscad", "scad"];
    if toks.iter().any(|w| FILE_OR_TOOL_TOKENS.contains(w)) {
        return true;
    }

    const WITH_3D: &[&str] = &[
        "model",
        "models",
        "printable",
        "print",
        "prints",
        "printing",
        "mesh",
        "meshes",
        "figurine",
        "figurines",
        "miniature",
        "miniatures",
        "sculpture",
        "statue",
        "bust",
        "bracket",
        "enclosure",
        "case",
        "stand",
        "holder",
        "part",
        "parts",
        "pla",
        "petg",
        "abs",
        "tpu",
        "asa",
        "resin",
        "filament",
        "slicer",
    ];
    if toks.contains(&"3d") && toks.iter().any(|w| WITH_3D.contains(w)) {
        return true;
    }

    const WITH_PRINTABLE: &[&str] = &[
        "model",
        "models",
        "mesh",
        "meshes",
        "figurine",
        "figurines",
        "miniature",
        "miniatures",
        "sculpture",
        "statue",
        "bust",
        "part",
        "parts",
        "bracket",
        "pla",
        "petg",
        "abs",
        "tpu",
        "resin",
        "filament",
        "3d",
    ];
    if toks.contains(&"printable") && toks.iter().any(|w| WITH_PRINTABLE.contains(w)) {
        return true;
    }

    const PRINT_CONTEXT: &[&str] = &[
        "3d",
        "printable",
        "print",
        "printing",
        "pla",
        "petg",
        "abs",
        "tpu",
        "resin",
        "filament",
        "stl",
        "3mf",
        "blender",
        "cad",
        "openscad",
        "slicer",
    ];
    if (toks.contains(&"figurine") || toks.contains(&"figurines"))
        && (has_strong_verb || has_ambiguous_verb || toks.iter().any(|w| PRINT_CONTEXT.contains(w)))
    {
        return true;
    }

    let has_mesh_or_mini = toks
        .iter()
        .any(|w| matches!(*w, "miniature" | "miniatures" | "mesh" | "meshes"));
    has_mesh_or_mini && toks.iter().any(|w| PRINT_CONTEXT.contains(w))
}

fn classify_direct_action(lower: &str) -> Option<ActionKind> {
    if is_printable_3d_model_ask(lower) {
        return Some(ActionKind::Agentic);
    }
    if !looks_like_action_ask(lower) {
        return None;
    }
    if agentic_markers(lower) {
        return Some(ActionKind::Agentic);
    }
    if coding_markers(lower) || contains_action_verb(lower) {
        return Some(ActionKind::Coding);
    }
    None
}

fn looks_like_action_ask(lower: &str) -> bool {
    const REQUEST: &[&str] = &[
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "i need you to ",
        "i want you to ",
        "i'd like you to ",
        "id like you to ",
        "help me ",
        "pick up ",
        "take the ",
        "work on ",
        "handle ",
        "finish ",
        "complete ",
    ];
    REQUEST.iter().any(|p| lower.contains(p))
        || is_imperative_action(lower)
        || is_go_ahead(lower)
        || (lower.starts_with("fix ") || lower.starts_with("build ") || lower.starts_with("run "))
}

fn is_imperative_action(lower: &str) -> bool {
    let words: Vec<&str> = words(lower);
    let Some(first) = words.first() else {
        return false;
    };
    matches!(
        *first,
        "fix" | "build" | "create" | "implement" | "run" | "check" | "find" | "install" | "edit"
            | "investigate" | "add" | "remove" | "delete" | "update" | "refactor" | "test" | "ship"
    )
}

fn agentic_markers(lower: &str) -> bool {
    const MARKERS: &[&str] = &[
        "card",
        "board",
        "issue",
        "ticket",
        "task",
        "notion",
        "github",
        "clickup",
        "linear",
        "ready card",
        "command centre",
        "command center",
        "agent mail",
        "mcp tool",
        "connector",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

fn coding_markers(lower: &str) -> bool {
    const MARKERS: &[&str] = &[
        "code",
        "rust",
        "cargo",
        "repo",
        "repository",
        "file",
        "function",
        "module",
        "crate",
        "typescript",
        "compile",
        "clippy",
        "refactor",
        ".rs",
        ".ts",
        ".tsx",
        "src/",
        "pull request",
        "unit test",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

fn contains_action_verb(lower: &str) -> bool {
    const VERBS: &[&str] = &[
        "build", "create", "fix", "implement", "run", "check", "find", "install", "edit",
        "investigate", "complete", "finish", "handle", "work",
    ];
    let w = words(lower);
    VERBS.iter().any(|v| w.contains(v))
}

fn bare_phrase(lower: &str) -> String {
    lower
        .trim()
        .trim_end_matches(|c: char| c == '!' || c == '.' || c == '?' || c.is_whitespace())
        .replace(',', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn words(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

fn strip_code_and_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(idx) = rest.find("```") {
            out.push_str(&rest[..idx]);
            rest = &rest[idx + 3..];
            if let Some(end) = rest.find("```") {
                rest = &rest[end + 3..];
            } else {
                rest = "";
            }
            continue;
        }
        if let Some(idx) = rest.find('`') {
            out.push_str(&rest[..idx]);
            rest = &rest[idx + 1..];
            if let Some(end) = rest.find('`') {
                rest = &rest[end + 1..];
            } else {
                break;
            }
            continue;
        }
        out.push_str(rest);
        break;
    }
    out.lines()
        .map(|line| {
            let t = line.trim();
            if (t.starts_with('>') || t.starts_with('\u{201c}') || t.starts_with('"'))
                && t.len() > 2
            {
                ""
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn short_promise_ack(lower: &str) -> bool {
    let bare = bare_phrase(lower);
    matches!(
        bare.as_str(),
        "got it" | "on it" | "sure thing" | "sure" | "absolutely" | "will do" | "right away"
    ) || bare == "got it!"
        || bare.starts_with("sure thing")
        || bare.starts_with("on it")
}

fn promise_future_tense(lower: &str) -> bool {
    // Progressive "I'm working on…" is a promise by itself (no extra verb).
    const WORKING: &[&str] = &[
        "i'm working on ",
        "im working on ",
        "i am working on ",
        "we're working on ",
        "were working on ",
    ];
    if WORKING.iter().any(|l| lower.contains(l)) {
        return true;
    }
    // Bare progressive openings with timing ("Starting the lookup now.") —
    // kept out of drive::announced PRESENT verbs so "Working on the tests."
    // after a close-check does not spuriously climb.
    const PROGRESSIVE: &[&str] = &[
        "starting ",
        "finishing ",
        "building ",
        "creating ",
        "implementing ",
        "completing ",
        "handling ",
        "checking ",
        "running ",
        "looking ",
    ];
    let timed = lower.contains(" now") || lower.contains(" again");
    if timed && PROGRESSIVE.iter().any(|p| lower.starts_with(p) || lower.contains(&format!(". {p}")))
    {
        return true;
    }
    const LEADS: &[&str] = &[
        "i'll ",
        "i will ",
        "i'm going to ",
        "im going to ",
        "i am going to ",
        "let me ",
        "give me a moment",
        "one moment",
        "starting now",
    ];
    LEADS.iter().any(|l| lower.contains(l)) && contains_action_verb(lower)
}

fn asks_clarifying(lower: &str) -> bool {
    lower.starts_with("which ")
        || lower.starts_with("what ")
        || lower.starts_with("where ")
        || lower.starts_with("when ")
        || lower.starts_with("who ")
        || lower.starts_with("could you clarify")
        || lower.starts_with("can you clarify")
        || lower.contains("which file")
        || lower.contains("which issue")
}

fn missing_info_statement(lower: &str) -> bool {
    (lower.contains("need ")
        || lower.contains("missing ")
        || lower.contains("don't have ")
        || lower.contains("dont have ")
        || lower.contains("can't proceed")
        || lower.contains("cant proceed"))
        && !contains_action_verb(lower)
        && !lower.contains("i'll")
        && !lower.contains("i will")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::type_complexity)]
    fn action_intent_table_observed_user_and_go_aheads() {
        let cases: &[(&[&str], &str, Option<(ActionKind, bool)>)] = &[
            (
                &[],
                "Please pick up the Ready card on the board and implement the fix.",
                Some((ActionKind::Agentic, false)),
            ),
            (
                &[],
                "Can you wire the shared action classifier in crates/nyx-agent?",
                Some((ActionKind::Coding, false)),
            ),
            (
                &["Please finish issue #42 on GitHub."],
                "get it done",
                Some((ActionKind::Agentic, true)),
            ),
            (
                &["Implement the route module change in Rust."],
                "ok get it done",
                Some((ActionKind::Coding, true)),
            ),
            (&[], "go ahead", None),
            (
                &["Run cargo test on nyx-agent and fix failures."],
                "go ahead",
                Some((ActionKind::Coding, true)),
            ),
        ];
        for (prior, msg, want) in cases {
            let got = classify(msg, prior);
            let mapped = got.map(|a| (a.kind, a.inherits_prior));
            assert_eq!(mapped, *want, "prior={prior:?} msg={msg:?}");
        }
    }

    #[test]
    fn bare_ok_thanks_without_pending_is_none() {
        for msg in ["ok", "thanks!", "cool", "Thank you"] {
            assert_eq!(classify(msg, &[]), None, "{msg}");
        }
    }

    #[test]
    fn greetings_how_to_plan_only_quoted_are_none() {
        for msg in [
            "hey there",
            "Good morning!",
            "how do I create a Rust project?",
            "just plan it, don't change anything",
            "> please fix the login bug",
            "\"implement the whole feature now\"",
        ] {
            assert_eq!(classify(msg, &[]), None, "{msg}");
        }
    }

    #[test]
    fn promise_replies_and_observed_assistant_lines() {
        let promises = [
            "Sure thing! I'll work on that card next.",
            "I'll finish up this task for you now.",
            "I\u{2019}ll implement the classifier in route.",
            "Got it!",
            "On it",
            "I'm working on it — just a moment.",
            "I'm going to start now.",
        ];
        for reply in promises {
            assert!(is_zero_tool_promise(reply), "expected promise: {reply:?}");
            assert!(
                !is_valid_zero_tool_ending(reply),
                "promise must not be valid ending: {reply:?}"
            );
        }
    }

    #[test]
    fn clarifying_and_missing_info_are_valid_zero_tool_endings() {
        assert!(is_valid_zero_tool_ending(
            "Which file should I edit for the classifier?"
        ));
        assert!(is_valid_zero_tool_ending(
            "I need the issue number before I can open the card."
        ));
        assert!(!is_valid_zero_tool_ending(
            "Got it! I'll start on the card now."
        ));
    }

    #[test]
    fn history_recovery_after_restart_style_prior_list() {
        let priors = [
            "<cabin-note>internal</cabin-note>",
            "thanks",
            "Please handle the agent-loop card on the command centre board.",
        ];
        let prior_refs: Vec<&str> = priors.iter().map(|s| *s as &str).collect();
        let got = classify("do it", &prior_refs);
        assert_eq!(
            got,
            Some(ActionIntent {
                kind: ActionKind::Agentic,
                inherits_prior: true,
            })
        );
    }

    #[test]
    fn cabin_note_and_standing_rules_skipped_when_looking_back() {
        let priors = [
            "<standing_rules>\nKeep answers short.\n</standing_rules>",
            "ok",
            "Build the shared classifier in action_intent.rs",
        ];
        let prior_refs: Vec<&str> = priors.iter().map(|s| *s as &str).collect();
        let got = classify("continue", &prior_refs);
        assert_eq!(
            got,
            Some(ActionIntent {
                kind: ActionKind::Coding,
                inherits_prior: true,
            })
        );
    }

    #[test]
    fn prose_coding_intent_matches_plain_prose_code_requests() {
        for msg in [
            "fix the failing test in the parser",
            "refactor the login module",
            "add a unit test for the date helper",
            "the build is broken, please fix it",
            "debug the crash in the auth handler",
            "change the retry function to back off",
            "repair the broken unit test",
            "write a script to clean the logs",
            "the parser has a bug, fix it",
        ] {
            assert!(prose_coding_intent(msg, &[]), "expected true for: {msg:?}");
        }
    }

    #[test]
    fn prose_coding_intent_rejects_casual_phrases_collisions_and_structural() {
        for msg in [
            "why is this slow",
            "plan my day",
            "design a logo",
            "how would you design a birdhouse",
            "how would you handle a rainy day",
            "build a birdhouse",
            "test my microphone",
            "file my taxes",
            "hey",
            "hi there",
            "how do I write a unit test?",
            "just plan the refactor of the login module, don't change anything",
            "> fix the failing test in the parser",
            "\"refactor the login module\"",
            "update my profile picture",
            "check the latest news",
            "Fix the borrow error in crates/nyx-agent/src/route/sticky.rs:\n```rust\nfn f() {}\n```",
            "Fix the error in src/main.rs",
            "why is the setup feeling off today",
            "why does this feel weird",
            "plan something fun for later",
            "design a chill evening",
            "what's a good approach for dinner",
            "I'm not sure about that, want me to check?",
            "ok thanks",
            "got it",
            "cool",
            "sounds good",
            "tell me something light and easy about houseplants care routines for beginners who travel a lot these days",
            "what makes a good rainy-day playlist when you want calm focus without lyrics getting in the way of thinking about anything else at all today",
            "nice",
            "yeah that tracks with what I noticed last week too",
            "I've been thinking about how small changes in the morning can shift the whole day's mood without needing a big overhaul or any special gear at all.",
            "When friends ask for weekend ideas I usually keep it simple: a market, a walk, and something warm to cook later so nobody has to rush.",
            "The hedge reply earlier still stands if anything feels fuzzy — we can look it up together instead of guessing past each other.",
            "Quiet Hours idle gap simulation marker one — still casual chat after a long pause.",
            "Quiet Hours idle gap simulation marker two — still the same conversation and still casual.",
        ] {
            assert!(
                !prose_coding_intent(msg, &[]),
                "expected false for: {msg:?}"
            );
        }
    }

    #[test]
    fn printable_3d_model_requests_classify_as_agentic() {
        let exact =
            "generate me a detailed 3d printable model of a demon skull using black and red pla";
        assert!(is_printable_3d_model_request(exact));
        assert_eq!(
            classify(exact, &[]),
            Some(ActionIntent {
                kind: ActionKind::Agentic,
                inherits_prior: false,
            })
        );

        for ask in [
            "make a 3d printable figurine of a dragon",
            "design an stl bracket for my desk",
            "create a 3mf mesh of a phone stand",
            "model a demon skull figurine",
            "can you 3d print a miniature dragon?",
            "generate a printable mesh for a cable holder",
            "build an openscad enclosure for a sensor",
        ] {
            assert!(is_printable_3d_model_request(ask), "expected true: {ask:?}");
            assert_eq!(
                classify(ask, &[]),
                Some(ActionIntent {
                    kind: ActionKind::Agentic,
                    inherits_prior: false,
                }),
                "expected Agentic for: {ask:?}"
            );
        }

        // Go-ahead inherits Agentic after a printable 3D model request.
        assert_eq!(
            classify("go ahead", &[exact]),
            Some(ActionIntent {
                kind: ActionKind::Agentic,
                inherits_prior: true,
            })
        );
    }

    #[test]
    fn printable_3d_model_detector_rejects_casual_questions_and_code_asks() {
        for msg in [
            "hey, how's it going",
            "looks like we finally got the print going right",
            "how do i design a 3d printable model?",
            "what is a 3mf file?",
            "generate a poem about a skull",
            "make me a picture of a demon skull",
            "print this PDF",
            "> generate a 3d printable model of a skull",
            "just plan a 3d printable model, don't change anything",
        ] {
            assert!(
                !is_printable_3d_model_request(msg),
                "expected false: {msg:?}"
            );
            assert_ne!(
                classify(msg, &[]).map(|i| i.kind),
                Some(ActionKind::Agentic),
                "must not be Agentic: {msg:?}"
            );
        }

        // Explicit software-repo coding asks with STL/3D words stay Coding.
        let code_ask = "build a rust crate for parsing stl";
        assert!(!is_printable_3d_model_request(code_ask));
        assert_eq!(
            classify(code_ask, &[]),
            Some(ActionIntent {
                kind: ActionKind::Coding,
                inherits_prior: false,
            })
        );
    }
}


