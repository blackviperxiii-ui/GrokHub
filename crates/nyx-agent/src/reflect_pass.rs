//! Reflect: synthesize durable contextual insights from saved multi-turn
//! chats, while keeping SOUL.md, MEMORY.md, and USER.md boundaries crisp.
//!
//! When a model is reachable (online, else Local AI) in one bounded call, it
//! reads both user and assistant turns plus tool/outcome cues (with secrets and
//! credentials stripped) and emits structured [`ContextCard`]s stored via
//! [`note_context`] (`why_saved`, `learned`, `continue_learning`, `category`).
//! The newest chats fill [`CHAT_BUDGET`] first. When no model is reachable, a
//! call fails, or older chats exceed the budget, Reflect never dumps raw chat
//! turns verbatim via `note_chat`; it only persists high-signal deterministic
//! context synthesis via [`note_context`] and honestly reports any remaining
//! uninspected chats as needing a model or as left out to fit one pass.

use std::collections::BTreeSet;
use std::time::Duration;

use nyx_core::amr::{
    category_for, detect_correction, is_clean_fact_body, node_contains_tier_a_secret,
    node_is_edited_or_pinned, node_is_private_sensitive, note_context, skip_remember_line,
    unsafe_to_learn, AmrError, AmrStore, Category, ContextCard, EdgeRel, Node, Noted,
};
use nyx_core::learn_notes::{is_imperative_task_prompt, is_noisy_chat_chatter, note_from_message};
use nyx_core::learning::{classify_non_durable, is_greeting_chitchat};
use nyx_core::reflect::fact_candidates_from;
use nyx_core::text_quality::{
    classify_sensitivity, contains_tier_a, contains_tier_a_secret, evaluate_with,
    is_transient_memory, QualityVerdict, Sensitivity, Surface,
};
use nyx_core::{is_plain_text, redact_secrets};

use crate::client::{CancelToken, ContentPart, InputItem, ModelClient, ResponsesRequest};
use crate::scratch::is_scratch;
use crate::session::{transcript_pairs, SessionInfo};

/// Characters of chat text one model call may carry. Chats past it fall back
/// to deterministic synthesis / uninspected reporting.
pub(crate) const CHAT_BUDGET: usize = 24_000;
/// Learned lines shown to the model so it can say which one a card replaces.
const KNOWN_LINES: usize = 40;
/// Max characters kept from one user or assistant message in the model prompt.
pub(crate) const TURN_CHAR_CAP: usize = 480;
/// The router class Reflect's call goes out on: the memory pass's own row.
const CLASS: &str = "background:dream";

/// What one Reflect pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReflectPass {
    /// Chats read; scratch chats are not counted.
    pub chats: usize,
    /// New synthesized card summaries that are live after the pass.
    pub added: Vec<String>,
    /// Lines that were live before the pass and a new card now replaces.
    pub corrected: Vec<String>,
    /// Every synthesized fact summary produced, oldest chat first, written or not.
    pub facts: Vec<String>,
    /// The model that read the chats, or `None` when deterministic rules ran.
    pub by: Option<String>,
    /// Chats not inspected by a model that contain substantive turns needing LLM synthesis.
    pub uninspected: usize,
    /// Chats or turns skipped because they were chitchat, commands, questions, or unsafe.
    pub skipped: usize,
    /// True when no model read the chats and some substantive ones need one.
    pub needs_model: bool,
    /// Older substantive chats a model pass left out to fit [`CHAT_BUDGET`].
    pub overflow: usize,
}

impl ReflectPass {
    pub fn status(&self) -> String {
        if self.chats == 0 {
            return "Reflect: no saved chats to read yet".into();
        }
        let head = match &self.by {
            Some(model) => format!("Reflect ({model})"),
            None => "Reflect".to_string(),
        };
        let chats = match self.chats {
            1 => "1 chat".to_string(),
            n => format!("{n} chats"),
        };
        let mut done = Vec::new();
        if !self.added.is_empty() {
            done.push(format!("added {}", self.added.len()));
        }
        if !self.corrected.is_empty() {
            done.push(format!("corrected {}", self.corrected.len()));
        }
        let tail = if self.uninspected > 0 {
            let noun = if self.uninspected == 1 {
                "chat"
            } else {
                "chats"
            };
            format!(" ({} {noun} uninspected; needs model)", self.uninspected)
        } else if self.overflow > 0 {
            let noun = if self.overflow == 1 { "chat" } else { "chats" };
            format!(" ({} older {noun} left out to fit one pass)", self.overflow)
        } else {
            String::new()
        };
        if done.is_empty() {
            format!("{head}: checked {chats}, nothing new{tail}")
        } else {
            format!("{head}: checked {chats}, {}{tail}", done.join(", "))
        }
    }

    /// `+ line` for each addition, then `- line` for each replaced line.
    pub fn diff(&self) -> String {
        let added = self.added.iter().map(|line| format!("+ {line}"));
        let gone = self.corrected.iter().map(|line| format!("- {line}"));
        added.chain(gone).collect::<Vec<_>>().join("\n")
    }
}

/// The model Reflect asks first.
#[derive(Clone, Copy)]
pub struct ReflectModel<'a> {
    pub client: &'a dyn ModelClient,
    pub cancel: &'a CancelToken,
    /// The model id the request names.
    pub model: &'a str,
    /// What the status calls it: the model id online, "Local AI" on this computer.
    pub label: &'a str,
}

/// One user/assistant exchange inside a chat, numbered by user turn.
pub(crate) struct Exchange {
    pub(crate) turn: u32,
    pub(crate) user: String,
    pub(crate) assistant: String,
    pub(crate) outcomes: Vec<String>,
    pub(crate) safe: bool,
}

/// One chat as Reflect reads it: multi-turn exchanges plus skipped-unsafe count.
struct Chat<'a> {
    info: &'a SessionInfo,
    exchanges: Vec<Exchange>,
    unsafe_turns: usize,
}

impl Chat<'_> {
    fn has_safe_turns(&self) -> bool {
        self.exchanges
            .iter()
            .any(|ex| ex.safe && !ex.user.is_empty())
    }
}

/// Reflect over `sessions`, given newest first as History lists them. They
/// are read oldest first so a later chat's insight wins. Scratch chats are
/// skipped, and so are turns from before a wipe. With `model`, it reads the
/// newest chats that fit [`CHAT_BUDGET`] and deterministic contextual
/// synthesis handles the older rest without ever dumping raw user messages
/// verbatim.
pub fn reflect_sessions(
    store: &AmrStore,
    sessions: &[SessionInfo],
    now_ms: u64,
    model: Option<ReflectModel<'_>>,
) -> Result<ReflectPass, AmrError> {
    let config = store.root().parent().unwrap_or(store.root());
    let generation = crate::temporal_memory::wipe_generation(config).map_err(AmrError::Io)?;
    let (before, _) = store.recallable();
    let mut chats: Vec<Chat<'_>> = sessions
        .iter()
        .rev()
        .filter(|info| !is_scratch(&info.id))
        .map(build_chat)
        .collect();
    let mut turns: Vec<(&str, &mut Vec<Exchange>)> = chats
        .iter_mut()
        .map(|c| (c.info.id.as_str(), &mut c.exchanges))
        .collect();
    crate::temporal_memory::drop_forgotten_turns(config, &mut turns).map_err(AmrError::Io)?;
    let mut pass = ReflectPass {
        chats: chats.len(),
        skipped: chats.iter().map(|c| c.unsafe_turns).sum(),
        ..ReflectPass::default()
    };
    let mut new_ids = Vec::new();
    let read = model.and_then(|m| ask_model(m, &chats, &before).map(|r| (m.label, r)));
    if read.is_some()
        && crate::temporal_memory::wipe_generation(config).map_err(AmrError::Io)? != generation
    {
        // The user wiped memory while the model was reading these chats.
        return Ok(pass);
    }
    let forgotten = store.forgotten_turns();
    let (older, cut, facts) = match read {
        Some((label, read)) => {
            pass.by = Some(label.to_string());
            (read.from, read.cut, read.facts)
        }
        None => (chats.len(), 0, Vec::new()),
    };
    for chat in &chats[..older] {
        if fallback_chat(store, chat, &forgotten, now_ms, &mut pass, &mut new_ids)? {
            if pass.by.is_some() {
                pass.overflow += 1;
            } else {
                pass.uninspected += 1;
                pass.needs_model = true;
            }
        }
    }
    if cut > 0 {
        // The earlier turns of a chat too long for the on-device model.
        let chat = &mut chats[older];
        let later = chat.exchanges.split_off(cut);
        let left_out = fallback_chat(store, chat, &forgotten, now_ms, &mut pass, &mut new_ids);
        chat.exchanges.extend(later);
        if left_out? {
            pass.overflow += 1;
        }
    }
    for fact in &facts {
        apply_model_fact(
            store,
            &chats[older..],
            fact,
            &forgotten,
            now_ms,
            &mut pass,
            &mut new_ids,
        )?;
    }
    let (after, _) = store.recallable();
    let superseded = store.superseded_ids();
    pass.added = new_ids
        .iter()
        .filter_map(|id| after.iter().find(|node| &node.id == id))
        .map(|node| node.body.trim().to_string())
        .collect();
    pass.corrected = before
        .iter()
        .filter(|node| superseded.contains(&node.id) && !after.iter().any(|a| a.id == node.id))
        .map(|node| node.body.trim().to_string())
        .collect();
    Ok(pass)
}

/// Extract sanitized multi-turn exchanges (user + assistant + tool outcomes)
/// from `info`, keeping secrets, credentials, and `don't remember this` out.
pub(crate) fn extract_redacted_exchanges(info: &SessionInfo) -> (Vec<Exchange>, usize) {
    let pairs = transcript_pairs(info);
    let mut exchanges: Vec<Exchange> = Vec::new();
    let mut current: Option<Exchange> = None;
    let mut turn: u32 = 0;
    let mut unsafe_turns = 0usize;

    for (role, raw) in pairs {
        if role == "user" {
            if let Some(prev) = current.take() {
                exchanges.push(prev);
            }
            turn = turn.saturating_add(1);
            let trimmed = raw.trim();
            let (safe, user) = sanitize_user_turn(trimmed);
            if !safe && !trimmed.is_empty() {
                unsafe_turns += 1;
            }
            current = Some(Exchange {
                turn,
                user,
                assistant: String::new(),
                outcomes: Vec::new(),
                safe,
            });
        } else if role == "assistant" {
            let Some(ex) = current.as_mut() else {
                continue;
            };
            if !ex.safe {
                continue;
            }
            record_assistant_cue(ex, &raw);
        }
    }
    if let Some(last) = current {
        exchanges.push(last);
    }

    (exchanges, unsafe_turns)
}

fn build_chat(info: &SessionInfo) -> Chat<'_> {
    let (exchanges, unsafe_turns) = extract_redacted_exchanges(info);
    Chat {
        info,
        exchanges,
        unsafe_turns,
    }
}

pub(crate) fn sanitize_user_turn(trimmed: &str) -> (bool, String) {
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with("$ ")
        || trimmed.starts_with("HOST_")
        || trimmed.starts_with("VERIFY_")
        || skip_remember_line(trimmed)
        || unsafe_to_learn(trimmed).is_some()
    {
        return (false, String::new());
    }
    let redacted = redact_secrets(trimmed);
    if redacted != trimmed || !is_plain_text(&redacted) {
        return (false, String::new());
    }
    (true, collapse_clip(&redacted, TURN_CHAR_CAP))
}

fn record_assistant_cue(ex: &mut Exchange, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || unsafe_to_learn(trimmed).is_some() {
        return;
    }
    let redacted = redact_secrets(trimmed);
    if redacted != trimmed || !is_plain_text(&redacted) {
        return;
    }
    if let Some(rest) = redacted.strip_prefix("Tool result\n") {
        let line = rest
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("completed");
        let cue = format!("tool result: {}", collapse_clip(line, 100));
        if ex.outcomes.len() < 4 && !ex.outcomes.contains(&cue) {
            ex.outcomes.push(cue);
        }
        return;
    }
    if let Some(rest) = redacted.strip_prefix("Tool ") {
        let name = rest.lines().next().unwrap_or("").trim();
        if !name.is_empty() {
            let cue = format!("called tool {name}");
            if ex.outcomes.len() < 4 && !ex.outcomes.contains(&cue) {
                ex.outcomes.push(cue);
            }
        }
        return;
    }
    let prose = collapse_clip(&redacted, TURN_CHAR_CAP);
    if prose.is_empty() {
        return;
    }
    if ex.assistant.is_empty() {
        ex.assistant = prose;
    } else if ex.assistant.len() < TURN_CHAR_CAP {
        let combined = format!("{} {}", ex.assistant, prose);
        ex.assistant = collapse_clip(&combined, TURN_CHAR_CAP);
    }
}

pub(crate) fn collapse_clip(text: &str, max_chars: usize) -> String {
    let squashed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if squashed.chars().count() <= max_chars {
        return squashed;
    }
    let clipped: String = squashed.chars().take(max_chars).collect();
    format!("{}…", clipped.trim_end())
}

fn note_card(
    store: &AmrStore,
    card: &ContextCard,
    now_ms: u64,
    new_ids: &mut Vec<String>,
) -> Result<Option<(String, bool)>, AmrError> {
    match note_context(store, card, now_ms) {
        Ok(Noted::New(id)) => {
            new_ids.push(id.clone());
            Ok(Some((id, true)))
        }
        Ok(Noted::Known(id)) => Ok(Some((id, false))),
        Ok(Noted::Skipped(_)) => Ok(None),
        Err(AmrError::Scratch) => Err(AmrError::Scratch),
        // One card that won't write (a locked keyring) leaves the rest.
        Err(_) => Ok(None),
    }
}

/// `facts` is required: any other JSON object is no answer.
#[derive(serde::Deserialize)]
struct ModelReply {
    facts: Vec<ModelFact>,
}

#[derive(serde::Deserialize)]
struct ModelFact {
    chat: usize,
    turn: u32,
    #[serde(default, alias = "text")]
    summary: String,
    #[serde(default)]
    why_saved: String,
    #[serde(default)]
    learned: String,
    #[serde(default)]
    continue_learning: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    replaces: Option<String>,
}

/// The strict reply shape, so the on-device model writes this JSON too.
const REFLECT_FORMAT: crate::client::TextFormat = crate::client::TextFormat {
    name: "reflect_facts",
    schema: r#"{"type":"object","properties":{"facts":{"type":"array","items":{"type":"object","properties":{"chat":{"type":"integer"},"turn":{"type":"integer"},"summary":{"type":"string"},"why_saved":{"type":"string"},"learned":{"type":"string"},"continue_learning":{"type":"string"},"category":{"type":"string"},"replaces":{"type":["string","null"]}},"required":["chat","turn","summary","why_saved","learned","continue_learning","category","replaces"],"additionalProperties":false}}},"required":["facts"],"additionalProperties":false}"#,
};

const KNOWN_HEAD: &str = "Existing learned cards:\n";
const CHATS_HEAD: &str = "\nMulti-turn conversations, oldest chat first:\n";

/// What the model read: the chats from `from` on, less the first `cut`
/// exchanges of that one, and the insights it drew.
struct ModelRead {
    from: usize,
    cut: usize,
    facts: Vec<ModelFact>,
}

/// The prompt for one call: where in `chats` it starts, how many exchanges
/// of that first chat it leaves out, and its text. `room` is the on-device
/// model's limit for the text.
fn prompt_for(chats: &[Chat<'_>], known: &[Node], room: Option<usize>) -> (usize, usize, String) {
    let mut lines = String::new();
    for node in known
        .iter()
        .filter(|node| !node_contains_tier_a_secret(node) && !node_is_private_sensitive(node))
        .take(KNOWN_LINES)
    {
        let line = format!("- {}\n", node.body.trim());
        if room.is_some_and(|room| lines.len() + line.len() > room / 4) {
            break;
        }
        lines.push_str(&line);
    }
    let budget = room.map_or(CHAT_BUDGET, |room| {
        room.saturating_sub(KNOWN_HEAD.len() + lines.len() + CHATS_HEAD.len())
            .min(CHAT_BUDGET)
    });
    let mut parts = Vec::new();
    let mut used = 0;
    let mut from = chats.len();
    let mut cut = 0;
    for (n, chat) in chats.iter().enumerate().rev() {
        let mut turns = Vec::new();
        for (at, ex) in chat.exchanges.iter().enumerate() {
            if !ex.safe || ex.user.is_empty() {
                continue;
            }
            let mut turn = format!("  turn {}: {}\n", ex.turn, ex.user);
            if !ex.assistant.is_empty() {
                turn.push_str(&format!("    assistant: {}\n", ex.assistant));
            }
            if !ex.outcomes.is_empty() {
                turn.push_str(&format!("    outcomes: {}\n", ex.outcomes.join("; ")));
            }
            turns.push((at, turn));
        }
        let mut cost =
            turns.iter().map(|(_, t)| t.len()).sum::<usize>() + format!("Chat {}:\n", n + 1).len();
        if !parts.is_empty() && used + cost > budget {
            break;
        }
        let mut skip = 0;
        if room.is_some() && cost > budget {
            // The newest chat alone is too long for the device: its latest turns.
            while cost > budget && skip < turns.len() {
                cost -= turns[skip].1.len();
                skip += 1;
            }
            cut = turns.get(skip).map_or(chat.exchanges.len(), |(at, _)| *at);
            cost = budget;
        }
        used += cost;
        parts.push(turns[skip..].iter().map(|(_, t)| t.as_str()).collect());
        from = n;
    }
    let body: String = parts
        .iter()
        .rev()
        .enumerate()
        .map(|(n, part): (usize, &String)| format!("Chat {}:\n{part}", n + 1))
        .collect();
    (from, cut, format!("{KNOWN_HEAD}{lines}{CHATS_HEAD}{body}"))
}

/// One call over the newest chats that fit [`CHAT_BUDGET`] (or the on-device
/// model's window, when that model answers), sent oldest first. `None` when
/// no safe turns exist, the call fails, or the reply is not usable.
fn ask_model(model: ReflectModel<'_>, chats: &[Chat<'_>], known: &[Node]) -> Option<ModelRead> {
    if !chats.iter().any(Chat::has_safe_turns) {
        return None;
    }
    let (mut from, mut cut, mut body) = prompt_for(chats, known, None);
    let bytes = SYSTEM.len() + body.len();
    if let Some(room) = crate::route::local::whole_prompt_budget(CLASS, model.model, bytes) {
        (from, cut, body) = prompt_for(chats, known, Some(room.saturating_sub(SYSTEM.len())));
    }
    let mut read = chats[from..].iter().flat_map(|c| &c.exchanges).skip(cut);
    if !read.any(|ex| ex.safe && !ex.user.is_empty()) {
        return None;
    }
    let req = ResponsesRequest {
        text_format: Some(REFLECT_FORMAT),
        model: model.model.to_string(),
        effort: Some("low".into()),
        input: vec![
            InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(SYSTEM.into())],
            },
            InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText(body)],
            },
        ],
        conversation_id: CLASS.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: Some(Duration::from_secs(120)),
    };
    let turn =
        crate::route::live::stream_routed(model.client, &req, model.cancel, &mut |_| {}, CLASS)
            .ok()?;
    let reply: ModelReply =
        serde_json::from_str(crate::dream_model::strip_fence(&turn.text)).ok()?;
    Some(ModelRead {
        from,
        cut,
        facts: reply.facts,
    })
}

const SYSTEM: &str =
    "You read multi-turn user/assistant conversations (including tool outcomes) and \
synthesize durable contextual cards that sit OUTSIDE SOUL.md (assistant persona/voice), \
MEMORY.md (curated project notes), and USER.md (static profile). Capture lasting user \
preferences, workflow habits, routines, tools, people, goals, and how-to-help lessons \
evident across turns and outcomes. Skip casual chitchat, greetings, QA/smoke prompts, \
one-off imperative commands, ephemeral questions, and transient status updates (such as \
\"waiting on usage reset\" or \"feeling overwhelmed today\"). Rewriting a transient line into \
third-person phrasing does not make it durable. NEVER store Tier A secrets or PII (passwords, \
API keys, tokens, private keys, card numbers, SSNs, national IDs, bank details, emails, phone \
numbers, street addresses) in any field or metadata. DO NOT auto-save Tier B sensitive personal \
topics (racial/ethnic origin, political opinions, religious or philosophical beliefs, trade-union \
membership, genetic or biometric data, health/medical, sex life/orientation, gender identity, \
emotional venting, HR, legal, financial, or relationship matters). Reply with one JSON object and no \
other text: {\"facts\":[{\"chat\":1,\"turn\":2,\"summary\":\"...\",\"why_saved\":\"...\",\
\"learned\":\"...\",\"continue_learning\":\"...\",\"category\":\"...\",\"replaces\":\"...\"}]}. \
chat and turn cite the conversation and turn where the signal appeared. summary is a concise \
third-person synthesized contextual insight (NOT a raw user quote or command). why_saved explains \
why this context is durable outside SOUL, MEMORY, and USER. learned states what was learned about the \
user or workflow. continue_learning names what to keep watching or validating next. category is \
one of preferences, work, habits, goals, hardware, games, people, how_to_help, about. replaces \
is an existing learned card body, copied exactly, that this insight supersedes; null otherwise. \
Do not invent facts or echo raw commands/chitchat. Reply {\"facts\":[]} when there are none.";

/// Validate and write one contextual card synthesized by the model.
fn apply_model_fact(
    store: &AmrStore,
    seen: &[Chat<'_>],
    fact: &ModelFact,
    forgotten: &BTreeSet<String>,
    now_ms: u64,
    pass: &mut ReflectPass,
    new_ids: &mut Vec<String>,
) -> Result<(), AmrError> {
    let Some(chat) = fact.chat.checked_sub(1).and_then(|at| seen.get(at)) else {
        pass.skipped += 1;
        return Ok(());
    };
    let Some(exchange) = chat
        .exchanges
        .iter()
        .find(|ex| ex.turn == fact.turn && ex.safe && !ex.user.is_empty())
    else {
        pass.skipped += 1;
        return Ok(());
    };
    let source = format!("chat:{}#{}", chat.info.id, fact.turn);
    if forgotten.contains(&source) {
        pass.skipped += 1;
        return Ok(());
    }
    if contains_tier_a_secret(&exchange.user)
        || classify_sensitivity(&exchange.user) == Sensitivity::PersonalSensitive
        || contains_tier_a_secret(&exchange.assistant)
        || classify_sensitivity(&exchange.assistant) == Sensitivity::PersonalSensitive
    {
        pass.skipped += 1;
        return Ok(());
    }
    if [
        &fact.summary,
        &fact.why_saved,
        &fact.learned,
        &fact.continue_learning,
        &fact.category,
    ]
    .iter()
    .any(|field| {
        contains_tier_a(field) || classify_sensitivity(field) == Sensitivity::PersonalSensitive
    }) {
        pass.skipped += 1;
        return Ok(());
    }
    let Some(summary) = clean_synthesized_summary(&fact.summary) else {
        pass.skipped += 1;
        return Ok(());
    };
    if !matches!(
        evaluate_with(
            Surface::MemoryCard,
            &summary,
            &[exchange.user.as_str()],
            false
        ),
        QualityVerdict::Accept { .. }
    ) {
        pass.skipped += 1;
        return Ok(());
    }
    if !provenance_ok(&summary, exchange, chat) {
        pass.skipped += 1;
        return Ok(());
    }
    let category = normalize_category(&fact.category, &summary);
    let why_saved = sanitize_meta_field(&fact.why_saved)
        .unwrap_or_else(|| default_why_saved(&category, &summary));
    let learned = sanitize_meta_field(&fact.learned).unwrap_or_else(|| summary.clone());
    let continue_learning = sanitize_meta_field(&fact.continue_learning)
        .unwrap_or_else(|| default_continue_learning(&category));

    let card = ContextCard {
        summary: summary.clone(),
        why_saved,
        learned,
        continue_learning,
        category,
        source,
        tags: vec!["reflect".into(), "context".into()],
        confidence: if fact.replaces.is_some() { 0.85 } else { 0.75 },
        node_type: None,
        revive: false,
    };
    pass.facts.push(summary);
    let Some((id, is_new)) = note_card(store, &card, now_ms, new_ids)? else {
        return Ok(());
    };
    if is_new {
        if let Some(old) = fact.replaces.as_deref().map(str::trim) {
            supersede_matching_body(store, &id, old)?;
        }
    }
    Ok(())
}

/// Deterministic fallback when no model is available, the model fails, or chats
/// exceed [`CHAT_BUDGET`]. Never dumps raw chat via `note_chat`; only persists
/// high-signal deterministic context synthesis through [`ContextCard`] +
/// [`note_context`]. True when the chat has substantive turns it could not
/// synthesize.
fn fallback_chat(
    store: &AmrStore,
    chat: &Chat<'_>,
    forgotten: &BTreeSet<String>,
    now_ms: u64,
    pass: &mut ReflectPass,
    new_ids: &mut Vec<String>,
) -> Result<bool, AmrError> {
    let mut synthesized_any = false;
    let mut had_substantive_gap = false;

    for ex in &chat.exchanges {
        if !ex.safe || ex.user.is_empty() {
            continue;
        }
        if forgotten.contains(&format!("chat:{}#{}", chat.info.id, ex.turn)) {
            pass.skipped += 1;
            continue;
        }
        if let Some((card, old_value)) = deterministic_card_for_exchange(chat.info, ex) {
            synthesized_any = true;
            pass.facts.push(card.summary.clone());
            if let Some((id, is_new)) = note_card(store, &card, now_ms, new_ids)? {
                if is_new {
                    if let Some(old) = old_value {
                        supersede_matching_old_value(store, &id, &old)?;
                    }
                }
            }
        } else if exchange_needs_model(ex) {
            had_substantive_gap = true;
        } else {
            pass.skipped += 1;
        }
    }

    Ok(!synthesized_any && had_substantive_gap)
}

fn deterministic_card_for_exchange(
    info: &SessionInfo,
    ex: &Exchange,
) -> Option<(ContextCard, Option<String>)> {
    let raw = ex.user.trim();
    if raw.is_empty()
        || unsafe_to_learn(raw).is_some()
        || contains_tier_a(raw)
        || classify_sensitivity(raw) == Sensitivity::PersonalSensitive
        || is_transient_memory(raw)
        || skip_remember_line(raw)
        || is_imperative_task_prompt(raw)
        || is_noisy_chat_chatter(raw)
        || is_soul_or_memory_directive(raw)
    {
        return None;
    }

    if let Some(corr) = detect_correction(raw) {
        if let Some(card) = build_correction_card(info, ex, &corr.fixed, corr.old_value.as_deref())
        {
            return Some((card, corr.old_value));
        }
    }

    if fact_candidates_from([("user", raw)]).pop().is_none() || !has_high_signal_durable_cue(raw) {
        return None;
    }
    let summary = clean_synthesized_summary(&synthesize_first_person(raw))?;
    if !matches!(
        evaluate_with(Surface::MemoryCard, &summary, &[raw], false),
        QualityVerdict::Accept { .. }
    ) {
        return None;
    }
    let category = normalize_category("", &summary);
    let outcome_note = if ex.outcomes.is_empty() {
        String::new()
    } else {
        let safe_outcomes: Vec<&str> = ex
            .outcomes
            .iter()
            .map(String::as_str)
            .filter(|o| {
                !contains_tier_a(o) && classify_sensitivity(o) != Sensitivity::PersonalSensitive
            })
            .collect();
        if safe_outcomes.is_empty() {
            String::new()
        } else {
            format!(" Observed outcomes: {}.", safe_outcomes.join("; "))
        }
    };
    let card = ContextCard {
        summary: summary.clone(),
        why_saved: format!(
            "High-signal {} context synthesized from user statement outside SOUL, MEMORY, and USER.",
            category
        ),
        learned: format!("{summary}.{outcome_note}"),
        continue_learning: default_continue_learning(&category),
        category,
        source: format!("chat:{}#{}", info.id, ex.turn),
        tags: vec!["reflect".into(), "context".into()],
        confidence: 0.75,
        node_type: None,
        revive: false,
    };
    Some((card, None))
}

fn build_correction_card(
    info: &SessionInfo,
    ex: &Exchange,
    fixed: &str,
    old_value: Option<&str>,
) -> Option<ContextCard> {
    let raw = ex.user.trim();
    if contains_tier_a(raw)
        || classify_sensitivity(raw) == Sensitivity::PersonalSensitive
        || is_transient_memory(raw)
        || contains_tier_a(fixed)
        || classify_sensitivity(fixed) == Sensitivity::PersonalSensitive
        || old_value.is_some_and(|old| {
            contains_tier_a(old) || classify_sensitivity(old) == Sensitivity::PersonalSensitive
        })
    {
        return None;
    }
    let candidate = if let Some(old) = old_value {
        let lower_raw = raw.to_ascii_lowercase();
        if lower_raw.contains("switched from ")
            || lower_raw.contains("moved from ")
            || lower_raw.contains("changed from ")
        {
            synthesize_first_person(raw)
        } else {
            format!(
                "{} (replaces {old})",
                synthesize_first_person(fixed).trim_end_matches('.')
            )
        }
    } else {
        synthesize_first_person(fixed)
    };
    let summary = clean_synthesized_summary(&candidate)?;
    if !matches!(
        evaluate_with(Surface::MemoryCard, &summary, &[raw], false),
        QualityVerdict::Accept { .. }
    ) {
        return None;
    }
    let category = normalize_category("", &summary);
    let learned = match old_value {
        Some(old) => format!("User updated preference/setup from {old}: {summary}."),
        None => format!("User clarified preference/fact: {summary}."),
    };
    Some(ContextCard {
        summary,
        why_saved: "Explicit user correction captured as durable contextual state.".into(),
        learned,
        continue_learning:
            "Verify that related tools, workflows, and recommendations follow this update.".into(),
        category,
        source: format!("chat:{}#{}", info.id, ex.turn),
        tags: vec!["reflect".into(), "context".into(), "correction".into()],
        confidence: 0.85,
        node_type: None,
        revive: false,
    })
}

fn exchange_needs_model(ex: &Exchange) -> bool {
    let raw = ex.user.trim();
    if raw.is_empty()
        || contains_tier_a_secret(raw)
        || classify_sensitivity(raw) == Sensitivity::PersonalSensitive
        || is_transient_memory(raw)
        || is_greeting_chitchat(raw)
        || is_qa_or_shell_command(raw)
        || is_soul_or_memory_directive(raw)
        || has_url_or_path(raw)
    {
        return false;
    }
    if classify_non_durable(raw).is_none() && is_clean_fact_body(raw) {
        return true;
    }
    !ex.outcomes.is_empty()
}

fn has_url_or_path(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("http://") || lower.contains("https://") {
        return true;
    }
    text.split_whitespace().any(|tok| {
        let b = tok.as_bytes();
        let has_drive = b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/');
        let has_rooted = tok.starts_with("~/")
            || tok.starts_with("/home/")
            || tok.starts_with("/Users/")
            || tok.starts_with("/mnt/")
            || tok.starts_with("/media/");
        let deep = tok.chars().filter(|c| matches!(c, '/' | '\\')).count() >= 2;
        has_drive || has_rooted || deep
    })
}

pub(crate) fn is_qa_or_shell_command(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.starts_with("qa check")
        || lower.starts_with("smoke check")
        || lower.starts_with("sanity check")
        || lower.starts_with("run the shell")
        || lower.starts_with("reply with just")
        || lower.starts_with("generate ")
        || lower.starts_with('/')
        || lower.starts_with("$ ")
}

fn has_high_signal_durable_cue(text: &str) -> bool {
    if is_transient_memory(text) {
        return false;
    }
    let lower = text.trim().to_ascii_lowercase();
    const CUES: &[&str] = &[
        "i prefer ",
        "i use ",
        "i usually ",
        "i always ",
        "i never ",
        "always use ",
        "never use ",
        "always ",
        "never ",
        "i play ",
        "i work ",
        "i live ",
        "i own ",
        "i run ",
        "i code ",
        "i write ",
        "i build ",
        "i collect ",
        "i enjoy ",
        "my name is ",
        "call me ",
        "my favorite ",
        "my favourite ",
        "my primary ",
        "my browser ",
        "my editor ",
        "my os ",
        "my gpu ",
        "my setup ",
        "my timezone ",
        "prefer ",
        "uses ",
        "remember that ",
        "remember ",
        "note that ",
    ];
    CUES.iter().any(|c| lower.starts_with(c))
        || note_from_message(text).is_some()
        || (!is_transient_memory(text) && category_for(text).is_some())
}

/// Convert a clean first-person user fact into a concise third-person summary
/// so deterministic fallback writes synthesized context rather than raw quotes.
fn synthesize_first_person(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['.', '!']).trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    const VERB_MAP: &[(&str, &str)] = &[
        ("i prefer ", "Prefers "),
        ("i use ", "Uses "),
        ("i play ", "Plays "),
        ("i work ", "Works "),
        ("i live ", "Lives "),
        ("i own ", "Owns "),
        ("i run ", "Runs "),
        ("i code ", "Codes "),
        ("i write ", "Writes "),
        ("i build ", "Builds "),
        ("i collect ", "Collects "),
        ("i enjoy ", "Enjoys "),
        ("i switched ", "Switched "),
        ("i moved ", "Moved "),
        ("i changed ", "Changed "),
        ("i usually ", "Usually "),
        ("i always ", "Always "),
        ("i never ", "Never "),
        ("prefer ", "Prefers "),
    ];
    for (prefix, replacement) in VERB_MAP {
        if lower.starts_with(prefix) {
            let rest = trimmed[prefix.len()..].trim();
            if !rest.is_empty() {
                return format!("{replacement}{rest}");
            }
        }
    }
    if lower.starts_with("my ") {
        let rest = trimmed["my ".len()..].trim();
        if !rest.is_empty() {
            return capitalize_first(rest);
        }
    }
    capitalize_first(trimmed)
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn clean_synthesized_summary(raw: &str) -> Option<String> {
    let squashed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = squashed.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 220 || !is_plain_text(trimmed) {
        return None;
    }
    if unsafe_to_learn(trimmed).is_some()
        || contains_tier_a(trimmed)
        || classify_sensitivity(trimmed) == Sensitivity::PersonalSensitive
        || is_transient_memory(trimmed)
        || skip_remember_line(trimmed)
        || redact_secrets(trimmed) != trimmed
        || !is_clean_fact_body(trimmed)
        || classify_non_durable(trimmed).is_some()
        || is_imperative_task_prompt(trimmed)
        || is_noisy_chat_chatter(trimmed)
        || is_soul_or_memory_directive(trimmed)
        || is_verbatim_command_echo(trimmed)
    {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) fn sanitize_meta_field(raw: &str) -> Option<String> {
    let squashed = raw
        .replace("SOUL/MEMORY/USER", "SOUL, MEMORY, and USER")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = squashed.trim();
    if trimmed.is_empty()
        || !is_plain_text(trimmed)
        || unsafe_to_learn(trimmed).is_some()
        || skip_remember_line(trimmed)
        || redact_secrets(trimmed) != trimmed
        || has_url_or_path(trimmed)
    {
        return None;
    }
    Some(collapse_clip(trimmed, 240))
}

fn is_soul_or_memory_directive(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let stripped = lower.trim_start_matches(['-', '*', ' ']);
    stripped.starts_with("tone:")
        || stripped.starts_with("persona:")
        || stripped.starts_with("identity:")
        || stripped.starts_with("voice:")
        || stripped.starts_with("soul:")
        || stripped.starts_with("memory:")
        || lower.contains("soul.md")
        || lower.contains("memory.md")
        || lower.contains("user.md")
}

fn is_verbatim_command_echo(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    const WRAPPERS: &[&str] = &[
        "user said:",
        "user wrote:",
        "asked to ",
        "told assistant to ",
        "command:",
        "qa check",
    ];
    WRAPPERS.iter().any(|w| lower.starts_with(w))
}

/// Smart provenance check replacing literal >=50% word overlap:
/// 1. Rejects facts citing pure greeting/chitchat turns with no substantive context.
/// 2. Rejects fabricated capitalized entities (proper nouns/acronyms) absent from the chat.
/// 3. Requires conceptual/stem/semantic grounding to the cited chat's user, assistant,
///    or outcome cues so genuine semantic synthesis is accepted while hallucinations fail.
fn provenance_ok(summary: &str, exchange: &Exchange, chat: &Chat<'_>) -> bool {
    if is_greeting_chitchat(&exchange.user)
        && exchange.assistant.trim().eq_ignore_ascii_case("okay.")
        && exchange.outcomes.is_empty()
    {
        return false;
    }

    let chat_text = collect_chat_context(exchange, chat);
    let chat_tokens = content_tokens(&chat_text);
    if chat_tokens.is_empty() {
        return false;
    }

    if introduces_fabricated_entity(summary, &chat_tokens) {
        return false;
    }

    let sum_tokens = content_tokens(summary);
    if sum_tokens.is_empty() {
        return false;
    }

    let grounded_count = sum_tokens
        .iter()
        .filter(|st| {
            chat_tokens
                .iter()
                .any(|ct| tokens_conceptually_match(st, ct))
        })
        .count();

    let min_links = if sum_tokens.len() >= 4 { 2 } else { 1 };
    grounded_count >= min_links
}

fn collect_chat_context(exchange: &Exchange, chat: &Chat<'_>) -> String {
    let mut buf = format!("{} {}", exchange.user, exchange.assistant);
    if !exchange.outcomes.is_empty() {
        buf.push(' ');
        buf.push_str(&exchange.outcomes.join(" "));
    }
    for ex in &chat.exchanges {
        if ex.turn != exchange.turn && ex.safe {
            buf.push(' ');
            buf.push_str(&ex.user);
            if !ex.assistant.is_empty() {
                buf.push(' ');
                buf.push_str(&ex.assistant);
            }
            if !ex.outcomes.is_empty() {
                buf.push(' ');
                buf.push_str(&ex.outcomes.join(" "));
            }
        }
    }
    buf
}

fn content_tokens(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "over", "into", "when", "where",
        "what", "which", "who", "how", "are", "was", "were", "have", "has", "had", "not", "but",
        "only", "than", "their", "them", "they", "you", "your", "our", "out", "can", "will",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.len() >= 3 && !STOP.contains(&w.as_str()))
        .collect()
}

fn introduces_fabricated_entity(summary: &str, chat_tokens: &[String]) -> bool {
    const ALLOWED_META_CAPS: &[&str] = &[
        "ai", "ui", "ux", "cli", "api", "ci", "cd", "os", "pr", "pc", "gpu", "cpu", "ram", "ssd",
        "ide", "sql", "json", "rust", "user",
    ];
    for (idx, raw_tok) in summary.split_whitespace().enumerate() {
        if idx == 0 {
            continue;
        }
        let clean = raw_tok.trim_matches(|c: char| !c.is_alphanumeric());
        if clean.len() < 3 {
            continue;
        }
        let Some(first) = clean.chars().next() else {
            continue;
        };
        if !first.is_uppercase() {
            continue;
        }
        let lower = clean.to_ascii_lowercase();
        if ALLOWED_META_CAPS.contains(&lower.as_str()) {
            continue;
        }
        if !chat_tokens
            .iter()
            .any(|ct| tokens_conceptually_match(&lower, ct))
        {
            return true;
        }
    }
    false
}

fn tokens_conceptually_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.len() >= 4 && b.len() >= 4 {
        let prefix_len = a
            .chars()
            .zip(b.chars())
            .take_while(|(ca, cb)| ca == cb)
            .count();
        if prefix_len >= 4 {
            return true;
        }
    }
    const GROUPS: &[&[&str]] = &[
        &[
            "prefer",
            "prefers",
            "preference",
            "preferences",
            "like",
            "likes",
            "want",
            "wants",
        ],
        &[
            "autonomous",
            "autonomously",
            "direct",
            "directly",
            "immediate",
            "immediately",
            "instead",
            "execute",
            "execution",
            "executes",
            "run",
            "runs",
            "running",
            "tool",
            "tools",
            "use",
            "uses",
            "using",
        ],
        &[
            "plan", "planning", "plans", "step", "steps", "outline", "confirm", "prompt", "ask",
        ],
        &[
            "reply",
            "replies",
            "respond",
            "response",
            "responses",
            "answer",
            "answers",
            "output",
        ],
        &["concise", "brief", "short", "terse", "succinct", "compact"],
        &["kid", "kids", "child", "children", "family"],
        &["night", "evening", "bed", "bedtime", "late"],
        &["game", "games", "gaming", "play", "plays", "playing"],
        &["browser", "browsers", "firefox", "zen", "chrome", "edge"],
        &["editor", "ide", "nvim", "neovim", "vim", "vscode"],
    ];
    GROUPS
        .iter()
        .any(|group| group.contains(&a) && group.contains(&b))
}

fn normalize_category(raw: &str, summary: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if Category::parse(&lower).is_ok() {
        return lower;
    }
    if lower == "workflow" {
        return "work".to_string();
    }
    if let Some(cat) = category_for(summary) {
        return cat.as_str().to_string();
    }
    let sum_low = summary.to_ascii_lowercase();
    if sum_low.contains("prefer") || sum_low.contains("uses ") || sum_low.contains("switched ") {
        "preferences".to_string()
    } else if sum_low.contains("every ")
        || sum_low.contains("daily")
        || sum_low.contains("weekly")
        || sum_low.contains("after ")
    {
        "habits".to_string()
    } else if sum_low.contains("tool")
        || sum_low.contains("test")
        || sum_low.contains("code")
        || sum_low.contains("cargo")
    {
        "work".to_string()
    } else {
        "about".to_string()
    }
}

fn default_why_saved(category: &str, summary: &str) -> String {
    format!("Durable {category} context synthesized outside SOUL, MEMORY, and USER: {summary}.")
}

fn default_continue_learning(category: &str) -> String {
    match category {
        "preferences" => {
            "Watch future sessions to confirm this preference holds across similar tasks.".into()
        }
        "work" | "how_to_help" => {
            "Verify this workflow pattern improves outcomes in upcoming work.".into()
        }
        "habits" | "games" => {
            "Observe recurring timing or related routines in future conversations.".into()
        }
        _ => "Validate this context as new conversations add supporting evidence.".into(),
    }
}

fn supersede_matching_body(store: &AmrStore, new_id: &str, old_body: &str) -> Result<(), AmrError> {
    if old_body.is_empty() {
        return Ok(());
    }
    let (live, _) = store.recallable();
    if let Some(target) = live.iter().find(|node| {
        node.id != new_id
            && !node_is_edited_or_pinned(node)
            && !node_is_explicit_lock(node)
            && node.body.trim().eq_ignore_ascii_case(old_body)
    }) {
        store.link_once(new_id, &target.id, EdgeRel::Supersedes)?;
    }
    Ok(())
}

fn node_is_explicit_lock(node: &nyx_core::amr::Node) -> bool {
    node.tags
        .iter()
        .any(|t| matches!(t.as_str(), "explicit" | "added"))
}

fn supersede_matching_old_value(
    store: &AmrStore,
    new_id: &str,
    old_value: &str,
) -> Result<(), AmrError> {
    let needle = old_value.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Ok(());
    }
    let (live, _) = store.recallable();
    for node in live.iter().filter(|n| {
        n.id != new_id && !node_is_edited_or_pinned(n) && !node_is_explicit_lock(n)
    }) {
        let body_low = node.body.trim().to_ascii_lowercase();
        let has_word = body_low
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w == needle);
        if has_word || body_low.contains(&needle) {
            store.link_once(new_id, &node.id, EdgeRel::Supersedes)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "reflect_pass_tests.rs"]
mod tests;
