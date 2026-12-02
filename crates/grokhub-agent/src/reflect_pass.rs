//! Reflect: read every saved chat, write each fact the user stated about
//! themselves, and let a later line correct an earlier one. Writes go
//! through `note_chat`, so the collection gate, scratch and writes-off rules
//! hold, a correction supersedes the line it fixes (forgetting the new line
//! undoes it), and a rerun writes nothing twice.

use grokhub_core::amr::{note_chat, AmrError, AmrStore, ChatLine, Noted};
use grokhub_core::reflect::fact_candidates_from;

use crate::scratch::is_scratch;
use crate::session::{transcript_pairs, SessionInfo};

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
}

impl ReflectPass {
    pub fn status(&self) -> String {
        if self.chats == 0 {
            return "Reflect: no saved chats to read yet".into();
        }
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
            format!("Reflect: checked {chats}, nothing new")
        } else {
            format!("Reflect: checked {chats}, {}", done.join(", "))
        }
    }

    /// `+ line` for each addition, then `- line` for each replaced line.
    pub fn diff(&self) -> String {
        let added = self.added.iter().map(|line| format!("+ {line}"));
        let gone = self.corrected.iter().map(|line| format!("- {line}"));
        added.chain(gone).collect::<Vec<_>>().join("\n")
    }
}

/// Reflect over `sessions`, given newest first as History lists them. They
/// are read oldest first so a later chat's line wins. Scratch chats are
/// skipped.
pub fn reflect_sessions(
    store: &AmrStore,
    sessions: &[SessionInfo],
    now_ms: u64,
) -> Result<ReflectPass, AmrError> {
    let (before, _) = store.recallable();
    let mut pass = ReflectPass::default();
    let mut new_ids = Vec::new();
    for info in sessions.iter().rev().filter(|info| !is_scratch(&info.id)) {
        pass.chats += 1;
        let pairs = transcript_pairs(info);
        let user_turns = pairs.iter().filter(|(role, _)| role == "user");
        for (turn, (role, text)) in (1u32..).zip(user_turns) {
            let Some(fact) = fact_candidates_from([(role.as_str(), text.as_str())]).pop() else {
                continue;
            };
            let line = ChatLine {
                thread: &info.id,
                turn,
                text: &fact,
            };
            match note_chat(store, &line, now_ms) {
                Ok(Noted::New(id)) => new_ids.push(id),
                Ok(_) => {}
                Err(AmrError::Scratch) => return Err(AmrError::Scratch),
                // One line that won't write (a locked keyring) leaves the rest.
                Err(_) => {}
            }
            pass.facts.push(fact);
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

#[cfg(test)]
#[path = "reflect_pass_tests.rs"]
mod tests;
