//! Compaction sized for an on-device window. The summary comes from the
//! small side model when one is loaded, else the chat's own model, else a
//! plain digest, so the chat never leaves this computer to shrink.
//!
//! One long turn (a coding ask that reads, greps and runs tests many times)
//! has no older turn to summarize, so its older tool outputs are folded in
//! place instead ([`fold_turn`]): no model call, and no item added or removed.

use super::*;
use crate::local_harness::pool;
use crate::local_harness::window::{self, Window};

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

/// Characters kept of what a folded call was run on, and of its digest line.
const FOLD_TARGET_CHARS: usize = 120;
const FOLD_DIGEST_CHARS: usize = 160;

/// What a folded call was run on: its file, command, pattern or address.
fn fold_target(arguments: &str) -> String {
    let args: Value = serde_json::from_str(arguments).unwrap_or_default();
    [
        "file_path",
        "path",
        "target_file",
        "command",
        "pattern",
        "query",
        "url",
    ]
    .iter()
    .find_map(|key| args.get(*key).and_then(Value::as_str))
    .map(|v| ledger::one_line(v, FOLD_TARGET_CHARS))
    .filter(|v| !v.is_empty())
    .map_or_else(String::new, |v| format!(" `{}`", v.replace('`', "'")))
}

/// The one line kept of a result: a command's last (where a build or a test
/// run says how it went), any other tool's first.
fn fold_digest(tool: &str, shown: &str, heads: &[&str]) -> Option<String> {
    let mut lines = shown
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("<<<") && !heads.contains(l));
    let line = if matches!(
        tool,
        "run_terminal_command" | "get_command_or_subagent_output"
    ) {
        lines.next_back()
    } else {
        lines.next()
    }?;
    Some(ledger::one_line(line, FOLD_DIGEST_CHARS))
}

/// What a fold leaves of one result: the lines the tool itself wrote on how
/// it ended (`exit 0`), the tool and what it ran on, and one line of the
/// result, fenced when the result held outside text.
fn folded_output(tool: &str, arguments: &str, output: &str) -> String {
    let heads = own_head(tool, output);
    let shown = crate::tools::fence::display_text(output);
    let mut out = String::new();
    for head in &heads {
        out.push_str(head);
        out.push('\n');
    }
    out.push_str(&format!(
        "{}{tool}{} gave {} lines, dropped to save room. Run it again if you need them.]",
        window::FOLDED_OPEN,
        fold_target(arguments),
        shown.lines().count(),
    ));
    if let Some(digest) = fold_digest(tool, &shown, &heads) {
        out.push('\n');
        out.push_str(&keep_fenced(output, tool, digest));
    }
    out
}

/// Files this turn's calls changed, oldest first, with what the run loop
/// recorded as written.
fn turn_files(turn: &[InputItem], modified_paths: &[String]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    let called = turn.iter().filter_map(|item| match item {
        InputItem::FunctionCall {
            name, arguments, ..
        } => Some(crate::tools::file_ops::changed_paths_in(name, arguments)),
        _ => None,
    });
    for path in called.flatten().chain(modified_paths.iter().cloned()) {
        let path = ledger::one_line(&path, FOLD_TARGET_CHARS);
        if !path.is_empty() {
            files.retain(|f| f != &path);
            files.push(path);
        }
    }
    let extra = files.len().saturating_sub(ledger::LEDGER_FILES);
    files.drain(..extra);
    files
}

/// Fold the newest turn's older tool outputs in place: each body becomes
/// [`folded_output`], and the last one folded also lists the files the turn
/// changed. The ask, every call with its arguments (the newest `todo_write`
/// checklist among them), the newest outputs and the order of the items all
/// stay, and nothing before the first output folded is rewritten, so the
/// device re-reads its prompt from that output on and no further back.
/// Returns how many outputs it folded.
pub(crate) fn fold_turn(history: &mut [InputItem], modified_paths: &[String]) -> usize {
    let at = window::foldable(history);
    let (Some(first), Some(last)) = (at.first().copied(), at.last().copied()) else {
        return 0;
    };
    let calls: std::collections::HashMap<String, (String, String)> = history
        .iter()
        .filter_map(|item| match item {
            InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } => Some((call_id.clone(), (name.clone(), arguments.clone()))),
            _ => None,
        })
        .collect();
    let ask = history[..first]
        .iter()
        .rposition(window::is_ask)
        .unwrap_or(0);
    let files = turn_files(&history[ask..], modified_paths);
    for i in &at {
        let InputItem::FunctionCallOutput { call_id, output } = &mut history[*i] else {
            continue;
        };
        let (tool, arguments) = calls
            .get(call_id.as_str())
            .map_or(("tool", ""), |(n, a)| (n.as_str(), a.as_str()));
        let mut body = folded_output(tool, arguments, output);
        if *i == last && !files.is_empty() {
            body.push_str(&format!("\nFiles changed so far: {}", files.join(", ")));
        }
        *output = body;
    }
    at.len()
}

/// Shrink `history` for `window`: fold this turn's older tool outputs
/// ([`fold_turn`]), and when that leaves it over the line, summarize the
/// turns before the newest ask. A fold already made stays when the summary
/// then fails or is cancelled.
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
    let folded = fold_turn(history, modified_paths) > 0;
    let done = || Compacted {
        usage: Usage::default(),
        server: None,
    };
    if folded && window.used(history) < window.limit() {
        return Ok(done());
    }
    match summarize_older(history, window, conversation_id, modified_paths, cancel) {
        Err(CompactError::Failed(_)) if folded => Ok(done()),
        other => other,
    }
}

/// Fold `history`'s older turns for `window`.
fn summarize_older(
    history: &mut Vec<InputItem>,
    window: Window,
    conversation_id: &str,
    modified_paths: &[String],
    cancel: &CancelToken,
) -> Result<Compacted, CompactError> {
    let mut snapshot = history.clone();
    crate::prefix_cache::drop_older_notes(&mut snapshot);
    let (head, rest) = split_leading_system(&snapshot);
    let Some(ask_at) = rest.iter().rposition(crate::local_harness::window::is_ask) else {
        return Err(CompactError::Failed("nothing to compact".into()));
    };
    if rest[..ask_at]
        .iter()
        .all(|i| is_compaction_message(i) || is_app_note(i))
    {
        // One turn alone: there is no older turn to summarize.
        return Err(CompactError::Failed("nothing to compact".into()));
    }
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

    fn call(id: &str, name: &str, arguments: &str) -> InputItem {
        InputItem::FunctionCall {
            call_id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    fn output(id: &str, output: String) -> InputItem {
        InputItem::FunctionCallOutput {
            call_id: id.into(),
            output,
        }
    }

    /// 60 lines of code, about 2.4k bytes.
    fn source(k: usize) -> String {
        (0..60)
            .map(|n| format!("fn item_{k}_{n}() {{ let value = {n}; }}\n"))
            .collect()
    }

    /// A test run that failed: its exit line, 60 lines, and how it ended.
    fn test_run() -> String {
        let noise: String = (0..60)
            .map(|n| format!("test parser::case_{n} ... ok, as it should be\n"))
            .collect();
        format!("exit 101\n{noise}test result: FAILED. 59 passed; 1 failed")
    }

    /// One coding turn: 1 ask, then 12 calls. Reads and test runs by turns,
    /// except a `write` at the third call and the checklist at the fifth.
    fn coding_turn() -> Vec<InputItem> {
        let mut h = vec![
            msg("system", "Be brief."),
            msg("user", "fix the parser and keep the tests green"),
        ];
        for k in 0..12 {
            let id = format!("c{k}");
            match k {
                2 => {
                    h.push(call(
                        &id,
                        "write",
                        r#"{"file_path":"src/new.rs","contents":"pub fn new() {}"}"#,
                    ));
                    h.push(output(&id, "wrote src/new.rs".into()));
                }
                4 => {
                    h.push(call(
                        &id,
                        "todo_write",
                        r#"{"todos":[{"id":"1","content":"fix the parser","status":"in_progress"}]}"#,
                    ));
                    h.push(output(
                        &id,
                        format!("1 todo\n{}", "- fix the parser\n".repeat(40)),
                    ));
                }
                _ if k % 2 == 0 => {
                    h.push(call(
                        &id,
                        "read_file",
                        &format!(r#"{{"target_file":"src/a{k}.rs"}}"#),
                    ));
                    h.push(output(&id, source(k)));
                }
                _ => {
                    h.push(call(
                        &id,
                        "run_terminal_command",
                        r#"{"command":"cargo test -p parser"}"#,
                    ));
                    h.push(output(&id, test_run()));
                }
            }
        }
        h
    }

    fn output_text(item: &InputItem) -> &str {
        match item {
            InputItem::FunctionCallOutput { output, .. } => output,
            other => panic!("not a tool result: {other:?}"),
        }
    }

    #[test]
    fn one_long_turn_folds_its_older_tool_outputs_on_device() {
        // A device that would answer a summary call: the fold must not ask it.
        let rt = Arc::new(Device {
            seen: Mutex::default(),
            reply: Ok("unused".into()),
        });
        let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
        let w = Window::new(Tier::T0, 8_192, 500);
        let before = coding_turn();
        let mut h = before.clone();
        assert!(w.used(&h) >= w.limit(), "{}", w.used(&h));
        assert!(w.due(&h));

        let done = compact(
            &mut h,
            w,
            "fold-one-turn",
            &["src/lib.rs".into()],
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(done.usage, Usage::default());
        assert!(rt.seen.lock().unwrap().is_empty());

        // No item added, removed or moved; the ask and every call as they were.
        assert_eq!(h.len(), before.len());
        assert_eq!(
            message_text(&h[1]),
            "fix the parser and keep the tests green"
        );
        for at in (2..h.len()).step_by(2) {
            assert_eq!(h[at], before[at], "call at {at}");
        }
        // A folded read: the tool, its file, how long it was, its first line.
        assert_eq!(
            output_text(&h[3]),
            "[Folded: read_file `src/a0.rs` gave 60 lines, dropped to save room. \
             Run it again if you need them.]\n\
             fn item_0_0() { let value = 0; }"
        );
        // A folded command: how it ended first, then its last line.
        assert_eq!(
            output_text(&h[5]),
            "exit 101\n\
             [Folded: run_terminal_command `cargo test -p parser` gave 62 lines, dropped to save room. \
             Run it again if you need them.]\n\
             test result: FAILED. 59 passed; 1 failed"
        );
        // The short `write` result and the checklist stay whole.
        assert_eq!(output_text(&h[7]), "wrote src/new.rs");
        assert_eq!(h[11], before[11]);
        // The last result folded lists the files the turn changed: the one
        // its `write` call made and the one the run loop recorded.
        assert!(
            output_text(&h[19]).ends_with("\nFiles changed so far: src/new.rs, src/lib.rs"),
            "{}",
            output_text(&h[19])
        );
        // The newest three results are whole.
        for at in [21, 23, 25] {
            assert_eq!(h[at], before[at], "result at {at}");
        }
        assert!(w.used(&h) < w.limit(), "{}", w.used(&h));
        assert!(!w.due(&h));
        // Nothing is left to fold.
        assert_eq!(fold_turn(&mut h, &[]), 0);
    }

    #[test]
    fn a_second_fold_leaves_what_the_first_folded_as_it_was() {
        let mut h = coding_turn();
        assert_eq!(fold_turn(&mut h, &[]), 7);
        let first = h.clone();
        for k in 12..18 {
            let id = format!("c{k}");
            h.push(call(
                &id,
                "read_file",
                &format!(r#"{{"target_file":"src/b{k}.rs"}}"#),
            ));
            h.push(output(&id, source(k)));
        }
        // The three results the first fold kept whole and three of the new.
        assert_eq!(fold_turn(&mut h, &[]), 6);
        // The device's cached prompt holds up to the first result this fold
        // took (item 21): everything before it is byte for byte the same.
        assert_eq!(h[..21], first[..21]);
        assert_eq!(
            output_text(&h[21]),
            "exit 101\n\
             [Folded: run_terminal_command `cargo test -p parser` gave 62 lines, dropped to save room. \
             Run it again if you need them.]\n\
             test result: FAILED. 59 passed; 1 failed"
        );
        assert_eq!(output_text(&h[37]), source(17));
    }

    #[test]
    fn a_folded_result_of_outside_text_stays_fenced() {
        let dir = crate::harness::test_dir("fold-fenced");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let page = crate::tools::fence::fence("web_fetch", &"A line from a web page.\n".repeat(40));
        let folded = folded_output("web_fetch", r#"{"url":"https://example.com/a"}"#, &page);
        let mut lines = folded.lines();
        assert_eq!(
            lines.next(),
            Some(
                "[Folded: web_fetch `https://example.com/a` gave 40 lines, dropped to save room. \
                 Run it again if you need them.]"
            )
        );
        assert!(
            lines.next().unwrap().starts_with("<<<UNTRUSTED source="),
            "{folded}"
        );
        assert_eq!(lines.next(), Some("A line from a web page."));
        assert!(crate::tools::fence::holds_outside(&folded));
    }

    #[test]
    fn a_turn_with_nothing_older_and_nothing_to_fold_fails_without_a_model_call() {
        let rt = Arc::new(Device {
            seen: Mutex::default(),
            reply: Ok("unused".into()),
        });
        let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
        let w = Window::new(Tier::T0, 8_192, 500);
        let mut h = vec![msg("system", "s"), msg("user", "hello")];
        let before = h.clone();
        let failed = compact(&mut h, w, "fold-nothing", &[], &CancelToken::new());
        assert!(matches!(failed, Err(CompactError::Failed(why)) if why == "nothing to compact"));
        assert_eq!(h, before);
        assert!(rt.seen.lock().unwrap().is_empty());
    }

    /// A device that reads one file a step, `reads` times, then answers.
    struct Reader {
        reads: usize,
        seen: Mutex<Vec<ResponsesRequest>>,
    }

    impl crate::route::local::LocalRuntime for Reader {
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
            let mut seen = self.seen.lock().unwrap();
            let step = seen.len();
            seen.push(req.clone());
            if step >= self.reads {
                return Ok(crate::client::TurnOutput {
                    text: "done".into(),
                    ..Default::default()
                });
            }
            Ok(crate::client::TurnOutput {
                calls: vec![crate::client::FunctionCall {
                    call_id: format!("r{step}"),
                    name: "read_file".into(),
                    arguments: format!(r#"{{"target_file":"f{step}.txt"}}"#),
                }],
                ..Default::default()
            })
        }
    }

    #[test]
    fn a_long_on_device_turn_folds_quietly_between_steps() {
        struct Never;
        impl HaltCheck for Never {
            fn halted(&self) -> bool {
                false
            }
        }
        // Every step of the turn runs on this device, in its 8k window.
        let rt = Arc::new(Reader {
            reads: 9,
            seen: Mutex::default(),
        });
        let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
        let _tier = crate::local_harness::ForceTier::set(Tier::T0);
        let id = "fold-loop";
        let dir = crate::harness::test_dir(id);
        for k in 0..9 {
            let body: String = (0..90)
                .map(|n| format!("file {k} line {n:02} holds some text to read\n"))
                .collect();
            std::fs::write(dir.join(format!("f{k}.txt")), body).unwrap();
        }
        let model = crate::route::local::live_tier();
        let input = LoopIn {
            client: &NoCloud,
            workspace: &dir,
            model,
            effort: Some("low"),
            system: "",
            conversation_id: id,
            max_turns: 12,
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
        let mut h = vec![msg("system", "Be brief.")];
        let mut compactions = 0;
        crate::run_loop(&input, &mut h, "read every file", None, &mut |e| {
            if matches!(e, crate::run::LoopEvent::Compact { .. }) {
                compactions += 1;
            }
        });
        // No compaction ran or was announced, and nothing was summarized.
        assert_eq!(compactions, 0);
        assert_eq!(extract_prior_summary(&h), None);

        let outputs = |items: &[InputItem]| -> Vec<String> {
            items
                .iter()
                .filter_map(|i| match i {
                    InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
                    _ => None,
                })
                .collect()
        };
        let folded = |k: usize, first: &str| {
            format!(
                "[Folded: read_file `f{k}.txt` gave 90 lines, dropped to save room. \
                 Run it again if you need them.]\n{first}"
            )
        };
        let whole = |o: &str| o.len() == 4_041 && o.ends_with("line 89 holds some text to read\n");
        // The turn ends with its five oldest reads folded and the rest whole.
        let end = outputs(&h);
        assert_eq!(end.len(), 9);
        assert_eq!(
            end[0],
            folded(0, "1:se|file 0 line 00 holds some text to read")
        );
        assert_eq!(
            end[4],
            folded(4, "1:hk|file 4 line 00 holds some text to read")
        );
        assert!(end[..5].iter().all(|o| o.len() == 140), "{end:?}");
        assert!(end[5..].iter().all(|o| whole(o)), "{end:?}");

        let seen = rt.seen.lock().unwrap();
        assert_eq!(seen.len(), 10);
        // Five reads are too few to fold, so the sixth step still got all
        // five whole. The seventh got the oldest three folded.
        assert!(outputs(&seen[5].input).iter().all(|o| whole(o)));
        let seventh = outputs(&seen[6].input);
        assert_eq!(seventh.len(), 6);
        assert_eq!(
            seventh[2],
            folded(2, "1:pr|file 2 line 00 holds some text to read")
        );
        assert!(seventh[3..].iter().all(|o| whole(o)), "{seventh:?}");
        // Between folds the device's cached prompt holds: the eighth step's
        // input is the seventh's with one more call and result on the end.
        assert_eq!(seen[7].input[..seen[6].input.len()], seen[6].input[..]);
        assert_eq!(seen[7].input.len(), seen[6].input.len() + 2);
        // No step asked the device for more than its window holds. Unfolded,
        // the last step alone would carry about 9_500 tokens into 8_192.
        let w = win::current(id, 256_000).unwrap();
        assert_eq!(w.tokens, 8_192);
        for (step, req) in seen.iter().enumerate() {
            assert!(
                w.used(&req.input) < w.tokens,
                "step {step}: {}",
                w.used(&req.input)
            );
        }
        // Each fold is one named trim, never an unexplained cache break.
        let key = crate::prefix_guard::run_key(id, 0, None);
        crate::prefix_guard::assert_no_unexpected_break(&key);
        let reasons: Vec<_> = crate::prefix_guard::breaks(&key)
            .into_iter()
            .map(|b| b.reason)
            .collect();
        assert_eq!(
            reasons,
            vec![
                crate::prefix_guard::Reason::Trim,
                crate::prefix_guard::Reason::Trim
            ]
        );
    }
}
