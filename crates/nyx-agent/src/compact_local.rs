//! Compaction sized for an on-device window. The summary comes from the
//! small side model when one is loaded, else the chat's own model, else a
//! plain digest, so the chat never leaves this computer to shrink.

use super::*;
use crate::local_harness::{pool, window::Window};

fn user(text: String) -> InputItem {
    InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(text)],
    }
}

/// The newest `max` characters of `text`, from a line start.
fn newest(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    let at = text.char_indices().nth(count - max).map_or(0, |(i, _)| i);
    let tail = &text[at..];
    tail.split_once('\n').map_or(tail, |(_, rest)| rest)
}

/// At most `words` words of `text`.
fn bounded(text: &str, words: u32) -> String {
    let lines: Vec<String> = {
        let mut left = words as usize;
        let mut out = Vec::new();
        for line in text.trim().lines() {
            if left == 0 {
                break;
            }
            let n = line.split_whitespace().count();
            if n <= left {
                left -= n;
                out.push(line.to_string());
            } else {
                out.push(
                    line.split_whitespace()
                        .take(left)
                        .collect::<Vec<_>>()
                        .join(" "),
                );
                left = 0;
            }
        }
        out
    };
    neutralize_compaction_control_tokens(&lines.join("\n"))
        .replace("</conversation_summary>", "<\u{200b}/conversation_summary>")
}

pub(super) fn prompt(folded: &[InputItem], window: Window, room: u64) -> String {
    let prior = extract_prior_summary(folded).unwrap_or_default();
    let fresh: Vec<InputItem> = folded
        .iter()
        .filter(|i| !is_compaction_message(i) && !is_app_note(i))
        .cloned()
        .collect();
    let digest = fallback_digest(&fresh);
    let chars = (room.saturating_mul(2)) as usize;
    let prior = newest(&prior, chars / 3);
    let digest = newest(&digest, chars.saturating_sub(prior.chars().count()));
    let mut out = format!(
        "Summarize this earlier conversation for an assistant that will carry it on. \
         Keep the person's goals, decisions, names, file paths, results and open work. \
         Use at most {} words of plain sentences. Reply with the summary only.\n\n",
        window.summary_words()
    );
    if !prior.is_empty() {
        out.push_str(&format!("Summary so far:\n{prior}\n\n"));
    }
    out.push_str("Conversation:\n");
    out.push_str(digest);
    out
}

fn summarize(
    folded: &[InputItem],
    window: Window,
    conversation_id: &str,
    cancel: &CancelToken,
) -> Option<(String, Usage)> {
    let words = window.summary_words();
    if let Some(side) = pool::side() {
        let ask = prompt(folded, window, u64::from(pool::SIDE_CTX) / 2);
        if let Ok(v) = side.summarize(&ask, words)
            && let Some(s) = v["summary"].as_str().filter(|s| usable(s))
        {
            return Some((s.to_string(), Usage::default()));
        }
    }
    if cancel.is_cancelled() {
        return None;
    }
    let rt = crate::route::local::warm_runtime()?;
    let req = ResponsesRequest {
        text_format: None,
        model: crate::route::local::live_tier().into(),
        effort: Some("none".into()),
        input: vec![user(prompt(folded, window, window.tokens / 2))],
        conversation_id: conversation_id.to_string(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    };
    let turn = rt.chat_tools(&req, cancel).ok()?;
    usable(&turn.text).then_some((turn.text, turn.usage))
}

fn usable(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let mut guard = nyx_core::adult_guard::ReplyGuard::default();
    guard.push(text);
    guard.finish();
    !guard.replaced()
}

/// Fold `history`'s older turns for `window`.
pub(super) fn compact(
    history: &mut Vec<InputItem>,
    window: Window,
    conversation_id: &str,
    modified_paths: &[String],
    cancel: &CancelToken,
) -> Result<Compacted, CompactError> {
    if cancel.is_cancelled() {
        return Err(CompactError::Cancelled);
    }
    let mut snapshot = history.clone();
    crate::prefix_cache::drop_older_notes(&mut snapshot);
    let (head, rest) = split_leading_system(&snapshot);
    let Some(ask_at) = rest.iter().rposition(crate::local_harness::window::is_ask) else {
        return Err(CompactError::Failed("nothing to compact".into()));
    };
    let mut readable = rest[..ask_at].to_vec();
    crate::route::adult::scrub(&mut readable);
    let (summary, usage) = match summarize(&readable, window, conversation_id, cancel) {
        Some(found) => found,
        None => {
            let fresh: Vec<InputItem> = readable
                .iter()
                .filter(|i| !is_app_note(i))
                .cloned()
                .collect();
            (fallback_digest(&fresh), Usage::default())
        }
    };
    if cancel.is_cancelled() {
        return Err(CompactError::Cancelled);
    }
    let summary = bounded(&format_compact_summary(&summary), window.summary_words());
    if summary.trim().is_empty() {
        return Err(CompactError::Failed(
            "compaction returned an empty summary".into(),
        ));
    }
    let mut out = head.to_vec();
    out.push(user(wrap_summary(&summary)));
    if let Some(ledger) = ledger::ledger_message(conversation_id, &snapshot, modified_paths) {
        out.push(ledger);
    }
    out.push(standing_rules_message(&rest[..ask_at]));
    out.push(rest[ask_at].clone());
    let after = &rest[ask_at + 1..];
    // A note the app added after the ask still steers this turn.
    out.extend(after.iter().filter(|i| is_app_note(i)).cloned());
    let spent = estimate_input_tokens(&rest[ask_at..=ask_at]);
    let tools: Vec<InputItem> = after.iter().filter(|i| !is_app_note(i)).cloned().collect();
    out.extend(take_tool_suffix(
        &tools,
        window.tail_budget().saturating_sub(spent).max(128),
    ));
    crate::image_budget::apply_image_budget(&mut out);
    if estimate_input_tokens(&out) >= estimate_input_tokens(history) {
        return Err(CompactError::Failed("compaction freed no room".into()));
    }
    *history = out;
    Ok(Compacted {
        usage,
        server: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_harness::window::{self as win, OnDevice};
    use crate::local_harness::Tier;
    use crate::run::{HaltCheck, LoopIn, SteerQueue};
    use std::sync::{Arc, Mutex};

    struct Device {
        seen: Mutex<Vec<ResponsesRequest>>,
        reply: Result<String, String>,
    }

    impl crate::route::local::LocalRuntime for Device {
        fn classify(&self, _: &str, _: &[&str]) -> Result<Value, String> {
            Err("unused".into())
        }
        fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
            Err("unused".into())
        }
        fn difficulty(&self, _: &str) -> Result<Value, String> {
            Err("unused".into())
        }
        fn context_tokens(&self) -> Option<u64> {
            Some(8_192)
        }
        fn chat_tools(
            &self,
            req: &ResponsesRequest,
            _: &CancelToken,
        ) -> Result<crate::client::TurnOutput, String> {
            self.seen.lock().unwrap().push(req.clone());
            self.reply.clone().map(|text| crate::client::TurnOutput {
                text,
                ..Default::default()
            })
        }
    }

    struct NoCloud;
    impl ModelClient for NoCloud {
        fn stream(
            &self,
            _: &ResponsesRequest,
            _: &CancelToken,
            _: &mut dyn FnMut(crate::client::StreamEvent),
        ) -> Result<crate::client::TurnOutput, ClientError> {
            Ok(crate::client::TurnOutput {
                text: "done".into(),
                ..Default::default()
            })
        }
    }

    fn msg(role: &str, text: &str) -> InputItem {
        InputItem::Message {
            role: role.into(),
            content: vec![ContentPart::InputText(text.into())],
        }
    }

    fn chat(turns: usize) -> Vec<InputItem> {
        let mut h = vec![msg("system", "Be brief.")];
        for i in 0..turns {
            h.push(msg(
                "user",
                &format!("question {i} {}", "lumber ".repeat(100)),
            ));
            h.push(msg(
                "assistant",
                &format!("answer {i} {}", "plank ".repeat(100)),
            ));
        }
        h.push(msg("user", "what next?"));
        h
    }

    #[test]
    fn compaction_comes_due_before_the_tier_window_fills() {
        let w = Window::new(Tier::T0, 16_384, 1_000);
        assert_eq!(w.tokens, 8_192);
        // 70% of 8_192.
        assert_eq!(w.limit(), 5_734);
        assert_eq!(Window::new(Tier::T3, 131_072, 0).limit(), 104_857);
        assert!(!w.due(&chat(4)));
        assert!(w.due(&chat(20)));
        // A long fixed prompt over one short turn has nothing older to fold.
        let heavy = Window::new(Tier::T0, 8_192, 6_000);
        assert!(!heavy.due(&[msg("system", "s"), msg("user", "hello")]));
        // Growth after a compaction that could not free room re-arms it.
        let held = Window {
            floor: 100_000,
            ..w
        };
        assert!(!held.due(&chat(20)));
    }

    #[test]
    fn an_on_device_chat_compacts_on_device() {
        let rt = Arc::new(Device {
            seen: Mutex::default(),
            reply: Ok("The user is planning lumber.".into()),
        });
        let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
        let w = Window::new(Tier::T0, 8_192, 500);
        let _here = OnDevice::set(w);
        let mut h = chat(20);
        compact_transcript(
            &NoCloud,
            &CancelToken::new(),
            "grok-4.7",
            None,
            "compact-local-1",
            &mut h,
            &[],
            &[],
        )
        .unwrap();
        let seen = rt.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].tools.is_empty());
        let asked = message_text(&seen[0].input[0]);
        assert!(asked.contains("answer 19"), "{asked}");
        assert!(!asked.contains("what next?"));
        assert!(asked.contains("at most 128 words"));
        assert!(message_text(&h[1]).contains("The user is planning lumber."));
        assert_eq!(message_text(h.last().unwrap()), "what next?");
        assert!(!w.due(&h));
    }

    #[test]
    fn a_failed_local_summary_falls_back_to_a_digest() {
        let rt = Arc::new(Device {
            seen: Mutex::default(),
            reply: Err("down".into()),
        });
        let _on = crate::route::local::ForceOn::with(Some(rt));
        let w = Window::new(Tier::T0, 8_192, 500);
        let mut h = chat(20);
        compact(&mut h, w, "compact-local-2", &[], &CancelToken::new()).unwrap();
        let summary = message_text(&h[1]);
        assert!(summary.contains("User: question"), "{summary}");
        assert!(w.used(&h) < w.limit());
    }

    #[test]
    fn the_agent_loop_compacts_before_a_step_on_device() {
        struct Never;
        impl HaltCheck for Never {
            fn halted(&self) -> bool {
                false
            }
        }
        let rt = Arc::new(Device {
            seen: Mutex::default(),
            reply: Ok("Lumber planning.".into()),
        });
        let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
        let _tier = crate::local_harness::ForceTier::set(Tier::T0);
        let id = "compact-local-loop";
        let mut h = chat(20);
        let req = ResponsesRequest {
            text_format: None,
            model: crate::route::local::live_tier().into(),
            effort: None,
            input: h[..3].to_vec(),
            conversation_id: id.into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
        };
        crate::route::local::serve_request("chat:default", &req, &CancelToken::new()).unwrap();
        crate::route::local_live::note_step_here(id, true, false);
        assert_eq!(win::due(id, 0, &h), None);
        assert_eq!(win::due(id, 256_000, &h).map(|w| w.tokens), Some(8_192));

        let dir = crate::harness::test_dir(id);
        let input = LoopIn {
            client: &NoCloud,
            workspace: &dir,
            model: "grok-4.7",
            effort: Some("low"),
            system: "",
            conversation_id: id,
            max_turns: 2,
            usage_base: Usage::default(),
            cancel: &CancelToken::new(),
            steer: &SteerQueue::new(),
            halt: &Never,
            gate: crate::gate::Gate::phase_readonly(),
            desktop: None,
            permits: &crate::gate::ClosedPermits,
            perms: None,
            context_length: 256_000,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: Default::default(),
};
        h.pop();
        let mut compactions = 0;
        crate::run_loop(&input, &mut h, "what next?", None, &mut |e| {
            if matches!(e, crate::run::LoopEvent::Compact { started: true, .. }) {
                compactions += 1;
            }
        });
        assert_eq!(compactions, 1);
        assert!(extract_prior_summary(&h).is_some());
    }
}
