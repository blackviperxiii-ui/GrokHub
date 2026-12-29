//! Whether a request holds something its writer would not want kept: a key or
//! password, a contact, card or ID number, or their own health or money.
//! Read on this computer from the text itself, never by asking a model. The
//! free cloud lane sends such a request only to models nobody trains on.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

use crate::client::{ContentPart, InputItem};

/// Answers kept, so a tool loop reads only what the last step added.
const KEPT: usize = 8_192;
static READ: Mutex<Option<HashMap<u64, bool>>> = Mutex::new(None);

/// Whether anything in `input` is private.
pub(super) fn found(input: &[InputItem]) -> bool {
    input.iter().any(|item| match item {
        InputItem::Message { role, content } => content.iter().any(|part| match part {
            ContentPart::InputText(text) => private(text, role == "user"),
            ContentPart::InputImage(_) => false,
        }),
        InputItem::FunctionCall { arguments, .. } => private(arguments, false),
        InputItem::FunctionCallOutput { output, .. } => private(output, false),
        InputItem::ServerCompaction { digest, .. } => private(digest, false),
        // Goes back only to the model that wrote it.
        InputItem::Reasoning { .. } => false,
    })
}

fn private(text: &str, theirs: bool) -> bool {
    let mut hasher = DefaultHasher::new();
    (text, theirs).hash(&mut hasher);
    let key = hasher.finish();
    let kept =
        |all: &mut Option<HashMap<u64, bool>>| all.get_or_insert_default().get(&key).copied();
    if let Some(known) = kept(&mut READ.lock().unwrap_or_else(|e| e.into_inner())) {
        return known;
    }
    let is = nyx_core::redact::holds_secret(text)
        || nyx_core::redact_pii(text).1 > 0
        || (theirs && about_themselves(super::ask::own_words(text)));
    let mut all = READ.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_default();
    if all.len() >= KEPT {
        all.clear();
    }
    all.insert(key, is);
    is
}

/// "my insulin dose", "I was diagnosed with", not "what is insulin".
fn about_themselves(text: &str) -> bool {
    const THEIRS: &[&str] = &["my", "i", "me", "our", "we", "im"];
    const WHAT: &[&str] = &[
        "diagnosed",
        "diagnosis",
        "symptoms",
        "medication",
        "medications",
        "prescription",
        "dose",
        "dosage",
        "surgery",
        "chemo",
        "insulin",
        "antidepressants",
        "therapist",
        "therapy",
        "pregnant",
        "hiv",
        "cancer",
        "salary",
        "mortgage",
        "bankruptcy",
        "debt",
        "debts",
        "savings",
        "pension",
        "passport",
        "ssn",
        "password",
        "passwords",
    ];
    let text = text.to_lowercase().replace(['\'', '’'], "");
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    super::ask::near(&words, THEIRS, WHAT, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(role: &str, text: &str) -> InputItem {
        InputItem::Message {
            role: role.into(),
            content: vec![ContentPart::InputText(text.into())],
        }
    }

    #[test]
    fn keys_contacts_and_a_persons_own_health_and_money_are_private() {
        for text in [
            "why does this fail: XAI_API_KEY=sk-abcdefghijklmnopqrstuv",
            "write to user@example.com for me",
            "call 555-867-5309 back",
            "I was diagnosed with diabetes, what can I eat?",
            "is my insulin dose too high?",
            "how do I pay off my mortgage early",
        ] {
            assert!(found(&[said("user", text)]), "{text}");
        }
        for text in [
            "what is a monad?",
            "what is insulin?",
            "how does a mortgage work?",
            "rename helper to parse_line in src/main.rs",
            "bump serde from 1.0.210 to 1.0.219",
        ] {
            assert!(!found(&[said("user", text)]), "{text}");
        }
    }

    #[test]
    fn the_apps_own_prompt_is_not_private() {
        let dir = std::env::temp_dir();
        let prompt = crate::prompt::system_prompt("", &dir);
        assert!(prompt.len() > 1_000);
        assert!(!found(&[said("system", &prompt)]));
    }

    #[test]
    fn a_whole_request_is_read_not_only_the_newest_ask() {
        let ask = said("user", "and what does that mean?");
        assert!(!found(std::slice::from_ref(&ask)));
        let earlier = said("user", "my doctor said the diagnosis is lupus");
        assert!(found(&[earlier, ask.clone()]));
        let read = InputItem::FunctionCallOutput {
            call_id: "c1".into(),
            output: "TOKEN=sk-abcdefghijklmnopqrstuv".into(),
        };
        assert!(found(&[ask, read]));
    }
}
