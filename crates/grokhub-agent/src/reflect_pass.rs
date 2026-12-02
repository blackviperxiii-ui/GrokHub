//! Reflect: read every saved chat, write each fact the user stated about
//! themselves, and let a later line correct an earlier one. A model reads the
//! chats when one is reachable (online, else Local AI) in one bounded call;
//! the rules read whatever it did not. Writes go through `note_chat`, so the
//! collection gate, scratch and writes-off rules hold, a correction supersedes
//! the line it fixes (forgetting the new line undoes it), and a rerun writes
//! nothing twice.

use std::time::Duration;

use grokhub_core::amr::{note_chat, AmrError, AmrStore, ChatLine, EdgeRel, Node, Noted};
use grokhub_core::reflect::fact_candidates_from;

use crate::client::{CancelToken, ContentPart, InputItem, ModelClient, ResponsesRequest};
use crate::scratch::is_scratch;
use crate::session::{transcript_pairs, SessionInfo};

/// Characters of chat text one model call may carry. Chats past it are read
/// by the rules.
const CHAT_BUDGET: usize = 24_000;
/// Learned lines shown to the model so it can say which one a fact replaces.
const KNOWN_LINES: usize = 40;
/// The router class Reflect's call goes out on: the memory pass's own row.
const CLASS: &str = "background:dream";

/// What one Reflect pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReflectPass {
    /// Chats read; scratch chats are not counted.
    pub chats: usize,
    /// New lines that are live after the pass.
    pub added: Vec<String>,
    /// Lines that were live before the pass and a new line now replaces.
    pub corrected: Vec<String>,
    /// Every fact line read, oldest chat first, written or not.
    pub facts: Vec<String>,
    /// The model that read the chats, or `None` when the rules did.
    pub by: Option<String>,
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
        if done.is_empty() {
            format!("{head}: checked {chats}, nothing new")
        } else {
            format!("{head}: checked {chats}, {}", done.join(", "))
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

/// One chat as Reflect reads it: its user turns that may hold a fact,
/// numbered as the user said them.
struct Chat<'a> {
    info: &'a SessionInfo,
    turns: Vec<(u32, String)>,
}

/// Reflect over `sessions`, given newest first as History lists them. They
/// are read oldest first so a later chat's line wins. Scratch chats are
/// skipped. With `model`, it reads the chats that fit one call and the rules
/// read the rest; a failed or unusable reply leaves every chat to the rules.
pub fn reflect_sessions(
    store: &AmrStore,
    sessions: &[SessionInfo],
    now_ms: u64,
    model: Option<ReflectModel<'_>>,
) -> Result<ReflectPass, AmrError> {
    let (before, _) = store.recallable();
    let chats: Vec<Chat<'_>> = sessions
        .iter()
        .rev()
        .filter(|info| !is_scratch(&info.id))
        .map(|info| Chat {
            info,
            turns: fact_turns(info),
        })
        .collect();
    let mut pass = ReflectPass {
        chats: chats.len(),
        ..ReflectPass::default()
    };
    let mut new_ids = Vec::new();
    let read = model.and_then(|model| ask_model(model, &chats, &before).map(|r| (model.label, r)));
    let rules_from = match read {
        Some((label, (seen, facts))) => {
            pass.by = Some(label.to_string());
            for fact in &facts {
                apply_model_fact(store, &chats[..seen], fact, now_ms, &mut pass, &mut new_ids)?;
            }
            seen
        }
        None => 0,
    };
    for chat in &chats[rules_from..] {
        for (turn, text) in &chat.turns {
            note(store, chat.info, *turn, text, now_ms, &mut new_ids)?;
            pass.facts.push(text.clone());
        }
    }
    let (after, _) = store.recallable();
    let superseded = store.superseded_ids();
    pass.added = after
        .iter()
        .filter(|node| new_ids.contains(&node.id))
        .map(|node| node.body.trim().to_string())
        .collect();
    pass.corrected = before
        .iter()
        .filter(|node| superseded.contains(&node.id) && !after.iter().any(|a| a.id == node.id))
        .map(|node| node.body.trim().to_string())
        .collect();
    Ok(pass)
}

/// User turns that pass the collection gate: plain text, no slash or shell
/// line, no link, path or secret. Only these reach a model.
fn fact_turns(info: &SessionInfo) -> Vec<(u32, String)> {
    let pairs = transcript_pairs(info);
    let user_turns = pairs.iter().filter(|(role, _)| role == "user");
    (1u32..)
        .zip(user_turns)
        .filter_map(|(turn, (role, text))| {
            fact_candidates_from([(role.as_str(), text.as_str())])
                .pop()
                .map(|fact| (turn, fact))
        })
        .collect()
}

fn note(
    store: &AmrStore,
    info: &SessionInfo,
    turn: u32,
    text: &str,
    now_ms: u64,
    new_ids: &mut Vec<String>,
) -> Result<Option<String>, AmrError> {
    let line = ChatLine {
        thread: &info.id,
        turn,
        text,
    };
    match note_chat(store, &line, now_ms) {
        Ok(Noted::New(id)) => {
            new_ids.push(id.clone());
            Ok(Some(id))
        }
        Ok(_) => Ok(None),
        Err(AmrError::Scratch) => Err(AmrError::Scratch),
        // One line that won't write (a locked keyring) leaves the rest.
        Err(_) => Ok(None),
    }
}

#[derive(serde::Deserialize, Default)]
struct ModelReply {
    #[serde(default)]
    facts: Vec<ModelFact>,
}

#[derive(serde::Deserialize)]
struct ModelFact {
    chat: usize,
    turn: u32,
    text: String,
    #[serde(default)]
    replaces: Option<String>,
}

/// One call over the chats that fit [`CHAT_BUDGET`]: how many it read, and the
/// facts it found. `None` when the call fails or the reply is not usable.
fn ask_model(
    model: ReflectModel<'_>,
    chats: &[Chat<'_>],
    known: &[Node],
) -> Option<(usize, Vec<ModelFact>)> {
    let mut body = String::new();
    let mut seen = 0;
    for (n, chat) in chats.iter().enumerate() {
        let mut part = format!("Chat {}:\n", n + 1);
        for (turn, text) in &chat.turns {
            part.push_str(&format!("  turn {turn}: {text}\n"));
        }
        if !body.is_empty() && body.len() + part.len() > CHAT_BUDGET {
            break;
        }
        body.push_str(&part);
        seen = n + 1;
    }
    if seen == 0 {
        return None;
    }
    let mut lines = String::new();
    for node in known.iter().take(KNOWN_LINES) {
        lines.push_str(&format!("- {}\n", node.body.trim()));
    }
    let req = ResponsesRequest {
        text_format: None,
        model: model.model.to_string(),
        effort: Some("low".into()),
        input: vec![
            InputItem::Message {
                role: "system".into(),
                content: vec![ContentPart::InputText(SYSTEM.into())],
            },
            InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText(format!(
                    "Learned lines:\n{lines}\nWhat the user said, oldest chat first:\n{body}"
                ))],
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
    Some((seen, reply.facts))
}

const SYSTEM: &str = "You read a user's chats and pick out lasting facts the user \
stated about themselves: preferences, tools, routines, people, plans. Skip questions, \
requests and passing remarks. Reply with one JSON object and no other text: \
{\"facts\":[{\"chat\":1,\"turn\":2,\"text\":\"...\",\"replaces\":\"...\"}]}. \
chat and turn say where the user said it. text is one short line in the user's own \
words. replaces is a learned line, copied exactly, that this fact makes wrong; leave it \
out otherwise. Do not invent facts. Reply {\"facts\":[]} when there are none.";

/// Write one fact the model found, if it came from a turn the model was shown,
/// holds that turn's words and passes the same gate a chat line does.
fn apply_model_fact(
    store: &AmrStore,
    seen: &[Chat<'_>],
    fact: &ModelFact,
    now_ms: u64,
    pass: &mut ReflectPass,
    new_ids: &mut Vec<String>,
) -> Result<(), AmrError> {
    let Some(chat) = fact.chat.checked_sub(1).and_then(|at| seen.get(at)) else {
        return Ok(());
    };
    let Some((_, said)) = chat.turns.iter().find(|(turn, _)| *turn == fact.turn) else {
        return Ok(());
    };
    let Some(text) = fact_candidates_from([("user", fact.text.as_str())]).pop() else {
        return Ok(());
    };
    if !grounded(&text, said) {
        return Ok(());
    }
    pass.facts.push(text.clone());
    let Some(id) = note(store, chat.info, fact.turn, &text, now_ms, new_ids)? else {
        return Ok(());
    };
    let Some(old) = fact.replaces.as_deref().map(str::trim) else {
        return Ok(());
    };
    let (live, _) = store.recallable();
    if let Some(target) = live
        .iter()
        .find(|node| node.id != id && node.body.trim().eq_ignore_ascii_case(old))
    {
        store.link_once(&id, &target.id, EdgeRel::Supersedes)?;
    }
    Ok(())
}

/// Most of the fact's words are in the turn it cites, so the model reworded
/// what the user said and did not make it up.
fn grounded(fact: &str, said: &str) -> bool {
    let said = words(said);
    let fact = words(fact);
    let held = fact.iter().filter(|word| said.contains(word)).count();
    !fact.is_empty() && held * 2 >= fact.len()
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 2)
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
#[path = "reflect_pass_tests.rs"]
mod tests;
