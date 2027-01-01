//! Casual Main-chat engagement: prompt + history from a real hangout transcript.

use super::*;
use crate::client::{ContentPart, InputItem, ResponsesRequest};
use crate::prefix_cache::{push_stable_system, push_user_turn, visible_user_text, TurnVolatile};
use nyx_core::talk::TalkStyle;

/// Exact Main-chat hangout transcript (user lines only).
const TRANSCRIPT: &[&str] = &[
    "yeah this is main chat were we chill and discuss and cuss",
    "i mean you can use tools when it matters but were just chillin so no need right now",
    "lol so whats new with you",
    "im good just hanging out in discord and chatting with Justin",
    "im just chillin, what do you have planned for tonight, also happy new year",
];

const REPLIES: &[&str] = &[
    "Got it—chill and no tools, just us. Hit me with whatever's on your mind...",
    "Got it—no tools, no sweat. Let's keep it loose and just chat. What's on your mind?",
    "Not much new on my end, just hanging out here processing data and waiting for whatever interesting thing you want to throw at me next. You alright?",
    "Just hanging around, keeping things quiet over here. Nothing exciting... You good?",
];

fn assistant(text: &str) -> InputItem {
    InputItem::Message {
        role: "assistant".into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn hangout_system(timestamp: &str) -> String {
    let voice = nyx_core::personality::nyx().prompt_block();
    let notes = TalkStyle::Natural.prompt_block(false);
    let prompt = system_prompt_from_chat(
        &voice,
        &ChatTail {
            notes,
            ..ChatTail::default()
        },
        std::path::Path::new("."),
    );
    if prompt.contains("Current time:") {
        return prompt;
    }
    let suffix = DynamicTail {
        timestamp: timestamp.into(),
        ..DynamicTail::default()
    }
    .render();
    format!(
        "{}\n\n{DYNAMIC_BOUNDARY}\n{suffix}\n</turn-context>",
        prompt.trim_end()
    )
}

fn hangout_request(n_ctx: u64) -> ResponsesRequest {
    let dir = crate::harness::test_dir("casual-engage-history");
    let system = hangout_system("Wednesday, December 31, 2026 11:42 PM");
    let mut history = Vec::new();
    push_stable_system(&mut history, &system);
    for (i, user) in TRANSCRIPT.iter().enumerate() {
        let cue = crate::voice_session::step(
            "casual-engage",
            crate::voice_session::TurnView {
                text: user,
                intent: "chat",
                care: "casual",
                mood: "calm",
                background: false,
                hour: Some(23),
                carried: None,
            },
        );
        let volatile = TurnVolatile::assemble(
            &dir,
            user,
            i == 0,
            Some(TalkStyle::Natural),
            false,
            None,
            &[],
            None,
            false,
        )
        .with_voice(Some(cue))
        .superseding(&history);
        push_user_turn(&mut history, &volatile, user, &[]);
        if i < REPLIES.len() {
            history.push(assistant(REPLIES[i]));
        }
    }
    let req = ResponsesRequest {
        model: "gemma-4-e2b-it-abliterated-q4_k".into(),
        effort: None,
        input: history,
        conversation_id: "casual-engage".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    crate::route::local_fit::fit(&req, n_ctx, false, false).0
}

#[test]
fn hangout_transcript_keeps_recent_turns_and_engagement_instructions() {
    let req = hangout_request(8_192);
    let blob: String = req
        .input
        .iter()
        .filter_map(|item| match item {
            InputItem::Message { content, .. } => Some(
                content
                    .iter()
                    .filter_map(|p| match p {
                        ContentPart::InputText(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    let latest = *TRANSCRIPT.last().unwrap();
    assert!(
        blob.contains(latest),
        "latest user turn must reach the model"
    );
    for earlier in &TRANSCRIPT[..TRANSCRIPT.len() - 1] {
        let visible = req.input.iter().any(|item| match item {
            InputItem::Message { role, content } if role == "user" => content.iter().any(|p| {
                matches!(p, ContentPart::InputText(t) if visible_user_text(t).contains(earlier))
            }),
            _ => false,
        });
        assert!(
            visible,
            "recent hangout turn must stay on the wire: {earlier:?}"
        );
    }

    let core = nyx_core::conversation::CORE.to_lowercase();
    assert!(
        core.contains("answer")
            && core.contains("greeting")
            && core.contains("holiday")
            && core.contains("got it"),
        "persona core must require answering questions and acknowledging greetings/holidays"
    );
    assert!(
        blob.contains(nyx_core::conversation::CORE)
            || blob.to_lowercase().contains("engage the latest message"),
        "engagement instructions must be in the system prompt"
    );
    assert!(
        blob.contains("Current time:") || blob.contains("December 31, 2026"),
        "local date/time must reach the model for holiday context"
    );
    let natural = TalkStyle::Natural.prompt_block(false).to_lowercase();
    assert!(
        natural.contains("answer")
            && (natural.contains("greeting") || natural.contains("holiday")),
        "natural hangout style must steer engagement: {natural}"
    );
}

#[test]
fn got_it_openers_are_stock_and_the_cue_steers_engagement() {
    assert!(
        nyx_core::conversation::tells(
            "Got it—chill and no tools, just us. Hit me with whatever's on your mind...",
            true
        )
        .contains(&nyx_core::conversation::Tell::StockOpener),
        "Got it— must trip StockOpener"
    );
    let turn = nyx_core::conversation::Turn {
        text: "im just chillin, what do you have planned for tonight, also happy new year",
        intent: "chat",
        care: "casual",
        mood: "calm",
        code: false,
    };
    let cue = nyx_core::conversation::cue(&turn, &[]).expect("cue");
    let low = cue.to_lowercase();
    assert!(
        low.contains("answer") || low.contains("engage") || low.contains("greeting"),
        "per-turn cue must push engagement: {cue}"
    );
}
