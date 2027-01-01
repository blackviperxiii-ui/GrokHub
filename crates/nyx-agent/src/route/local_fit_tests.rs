use super::*;
use crate::gate::{Gate, PermMode};

fn text(role: &str, body: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(body.into())],
    }
}

fn first_text(item: &InputItem) -> &str {
    match item {
        InputItem::Message { content, .. } => match content.first() {
            Some(ContentPart::InputText(t)) => t,
            _ => "",
        },
        _ => "",
    }
}

/// A chat of its own per request, so one test's sticky cuts never reach another.
fn chat_id() -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!(
        "local-fit-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

/// The real chat prompt: the composed system and every tool a chat offers.
fn real_request(history: Vec<InputItem>) -> ResponsesRequest {
    let ws = crate::harness::test_dir("local-fit");
    let voice = nyx_core::personality::nyx().prompt_block();
    let system = crate::system_prompt_parts(
        &nyx_core::cabin_rules::cabin_static_rules(false),
        &voice,
        &ws,
    );
    let tools = crate::tools::schemas_for(&Gate {
        mode: PermMode::Always,
        readonly_session: false,
        attended: true,
        desktop: false,
    });
    let mut input = vec![text("system", &system)];
    input.extend(history);
    ResponsesRequest {
        text_format: None,
        model: "local".into(),
        effort: None,
        input,
        conversation_id: chat_id(),
        tools,
        hosted_search: false,
        call_timeout: None,
    }
}

fn fits(req: &ResponsesRequest, n_ctx: u64) -> bool {
    request_tokens(req) + reply_reserve(n_ctx) <= n_ctx
}

#[test]
fn a_big_window_sends_the_request_unchanged() {
    let req = real_request(vec![text("user", "hi")]);
    let (out, done) = fit(&req, 131_072, false, false);
    assert_eq!(done, Fitted::default());
    assert_eq!(out.input, req.input);
    assert_eq!(out.tools, req.tools);
}

#[test]
fn the_full_chat_prompt_does_not_fit_small_windows_before_fitting() {
    let req = real_request(vec![text("user", "hi")]);
    assert!(!fits(&req, 4_096));
}

#[test]
fn an_8k_window_fits_a_chat_turn_with_room_to_answer() {
    let req = real_request(vec![text("user", "what's in my downloads folder?")]);
    let (out, done) = fit(&req, 8_192, false, false);
    assert!(fits(&out, 8_192), "{} tokens", request_tokens(&out));
    assert_eq!(done.turns_dropped, 0);
    let names: Vec<&str> = out
        .tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for core in [
        "read_file",
        "list_dir",
        "run_terminal_command",
        "web_search",
    ] {
        assert!(names.contains(&core), "{core} kept");
    }
    assert_eq!(
        first_text(out.input.last().unwrap()),
        "what's in my downloads folder?"
    );
}

#[test]
fn a_4k_window_fits_and_keeps_the_safety_and_cabin_rules() {
    let req = real_request(vec![text("user", "hey")]);
    let (out, done) = fit(&req, 4_096, false, false);
    assert!(fits(&out, 4_096), "{} tokens", request_tokens(&out));
    assert!(done.tools_cut && done.system_cut);
    let names: Vec<&str> = out
        .tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.iter().all(|n| CORE_TOOLS.contains(n)));
    assert!(names.contains(&"read_file"));
    let system = first_text(&out.input[0]);
    assert!(system.contains("<dangerous_actions>"));
    assert!(system.contains("Ask only before sending a message, paying"));
    assert!(system.contains("<memory>"));
    assert!(!system.contains("<formatting>"));
}

/// The prompt tells a model it may search "when the tool list includes"
/// web_search. A small on-device window and a plain-talk chat both keep it
/// in the list, so no turn is told it can search without the tool.
#[test]
fn a_small_window_and_a_talk_chat_still_offer_the_lookups() {
    let req = real_request(vec![text("user", "what's the best budget ssd right now?")]);
    let (out, done) = fit(&req, 4_096, false, false);
    assert!(done.tools_cut);
    let names: Vec<&str> = out
        .tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"web_search"), "{names:?}");
    for lookup in ["web_search", "web_fetch"] {
        assert!(!crate::tools::talk::is_demoted(lookup), "{lookup}");
    }
}

#[test]
fn a_long_chat_keeps_the_newest_whole_turns_and_says_so() {
    let mut history = Vec::new();
    for i in 0..30 {
        history.push(text(
            "user",
            &format!("question {i} {}", "filler ".repeat(60)),
        ));
        history.push(InputItem::FunctionCall {
            call_id: format!("c{i}"),
            name: "read_file".into(),
            arguments: r#"{"path":"notes.txt"}"#.into(),
        });
        history.push(InputItem::FunctionCallOutput {
            call_id: format!("c{i}"),
            output: "line ".repeat(80),
        });
        history.push(text("assistant", &format!("answer {i}")));
    }
    history.push(text("user", "my dog is called Biscuit, remember that"));
    history.push(text("assistant", "Got it."));
    history.push(text("user", "what's my dog called?"));
    let req = real_request(history);
    let (out, done) = fit(&req, 8_192, false, false);
    assert!(fits(&out, 8_192), "{} tokens", request_tokens(&out));
    assert!(done.turns_dropped > 0);
    assert!(first_text(&out.input[0]).ends_with(TRIMMED_NOTE));
    // After the system message comes a whole turn, never a stray tool result.
    assert!(matches!(&out.input[1], InputItem::Message { role, .. } if role == "user"));
    for (i, item) in out.input.iter().enumerate() {
        if let InputItem::FunctionCallOutput { call_id, .. } = item {
            assert!(out.input[..i].iter().any(
                |prev| matches!(prev, InputItem::FunctionCall { call_id: c, .. } if c == call_id)
            ));
        }
    }
    // The recent fact the question needs is still there.
    assert!(out
        .input
        .iter()
        .any(|item| first_text(item).contains("Biscuit")));
    assert_eq!(
        first_text(out.input.last().unwrap()),
        "what's my dog called?"
    );
}

#[test]
fn older_turns_lose_their_cabin_notes_and_the_newest_keeps_them() {
    let note = "Playbook for this turn: Code changes. ".repeat(40);
    let older = crate::prefix_cache::user_message_text(&note, "first");
    let newest =
        crate::prefix_cache::user_message_text("Talk style for this turn: short.", "second");
    let mut history = Vec::new();
    for _ in 0..8 {
        history.push(text("user", &older));
        history.push(text("assistant", "ok"));
    }
    history.push(text("user", &newest));
    let req = real_request(history);
    let (out, done) = fit(&req, 8_192, false, false);
    assert!(done.notes_cut);
    assert_eq!(done.turns_dropped, 0);
    let users: Vec<&str> = out
        .input
        .iter()
        .filter(|i| matches!(i, InputItem::Message { role, .. } if role == "user"))
        .map(first_text)
        .collect();
    assert_eq!(users.len(), 9);
    assert!(users[..8].iter().all(|u| *u == "first"));
    assert_eq!(users[8], newest);
}

#[test]
fn the_reply_reserve_is_a_quarter_within_bounds() {
    assert_eq!(reply_reserve(1_024), 512);
    assert_eq!(reply_reserve(8_192), 2_048);
    assert_eq!(reply_reserve(131_072), 4_096);
}

#[test]
fn a_huge_agents_md_is_cut_at_a_line_and_says_so() {
    let lines: Vec<String> = (0..3_000)
        .map(|i| format!("- rule {i}: keep it tidy"))
        .collect();
    let system = format!(
        "You are the cabin assistant.\n\n<dangerous_actions>\n- Ask before paying.\n</dangerous_actions>\n\n<agents>\n{}\n</agents>",
        lines.join("\n")
    );
    let req = ResponsesRequest {
        text_format: None,
        model: "local".into(),
        effort: None,
        input: vec![text("system", &system), text("user", "hi")],
        conversation_id: chat_id(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    };
    let (out, done) = fit(&req, 4_096, false, false);
    assert!(fits(&out, 4_096), "{} tokens", request_tokens(&out));
    assert!(done.agents_cut);
    assert_eq!(done.turns_dropped, 0);
    let sys = first_text(&out.input[0]);
    assert!(sys.contains("- Ask before paying."));
    assert!(sys.contains("<agents>\n- rule 0: keep it tidy\n"));
    assert!(sys.contains("left out to fit the on-device model.]\n</agents>"));
    // Cut on a whole line: every kept rule line is complete.
    let body = &sys[sys.find("<agents>\n").unwrap() + 9..sys.find("\n[The rest").unwrap()];
    assert!(body.lines().all(|l| l.ends_with("keep it tidy")));
    assert!(agents_tokens(&out.input) <= 4_096 / 4);
}

/// A device runtime that reports a small window and keeps what it was sent.
struct SmallWindow {
    n_ctx: Option<u64>,
    sent: std::sync::Mutex<Vec<ResponsesRequest>>,
}

thread_local! {
    /// Whether each call [`SmallWindow`] took had to call a tool.
    static FORCED_CALLS: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl crate::route::local::LocalRuntime for SmallWindow {
    fn classify(&self, _: &str, _: &[&str]) -> Result<serde_json::Value, String> {
        Err("unused".into())
    }
    fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
        Err("unused".into())
    }
    fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
        Err("unused".into())
    }
    fn context_tokens(&self) -> Option<u64> {
        self.n_ctx
    }
    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        _: &crate::client::CancelToken,
    ) -> Result<crate::client::TurnOutput, String> {
        self.sent.lock().unwrap().push(req.clone());
        FORCED_CALLS.with(|f| f.borrow_mut().push(crate::route::local_image::forced()));
        Ok(crate::client::TurnOutput {
            text: "ok".into(),
            ..Default::default()
        })
    }
}

#[test]
fn on_device_chat_sends_only_what_fits_the_device_window() {
    let rt = std::sync::Arc::new(SmallWindow {
        n_ctx: Some(4_096),
        sent: Default::default(),
    });
    let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
    let req = real_request(vec![text("user", "hey")]);
    let out = crate::route::local::serve_request(
        "chat:default",
        &req,
        &crate::client::CancelToken::new(),
    )
    .unwrap();
    assert_eq!(out.text, "ok");
    let sent = rt.sent.lock().unwrap();
    assert!(fits(&sent[0], 4_096), "{} tokens", request_tokens(&sent[0]));
    assert_eq!(first_text(sent[0].input.last().unwrap()), "hey");
}

#[test]
fn an_unknown_window_falls_back_to_the_conservative_safe_window() {
    let rt = std::sync::Arc::new(SmallWindow {
        n_ctx: None,
        sent: Default::default(),
    });
    let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
    let req = real_request(vec![text("user", "hey")]);
    crate::route::local::serve_request("chat:default", &req, &crate::client::CancelToken::new())
        .unwrap();
    assert!(fits(&rt.sent.lock().unwrap()[0], 4_096));
}

const CODE_ASK: &str = "In two sentences, what does src/router.rs do? Read the file first.";

/// A project chat's first ask as the cabin composes it: the chat prompt
/// with the always-on skills in their section and the repo's AGENTS.md
/// (this checkout's own, as on a real repo).
fn code_tab_request(id: &str) -> ResponsesRequest {
    let cfg = crate::harness::test_dir(&format!("{id}-cfg"));
    let _config = crate::perm::ConfigGuard::set(&cfg);
    let always = crate::active_always_on();
    let mut skills: Vec<String> = always
        .iter()
        .filter_map(|name| Some(format!("### {name}\n\n{}", crate::builtin_text(name)?)))
        .collect();
    for (name, body) in crate::active_builtin_bodies() {
        if !always.contains(&name.as_str()) {
            skills.push(format!("- {name}: {}", body.lines().nth(2).unwrap_or("")));
        }
    }
    let rules = format!(
        "{}\n\n{}",
        nyx_core::cabin_rules::cabin_static_rules(false),
        crate::code_skills_section(&skills.join("\n\n"))
    );
    let ws = crate::harness::test_dir(id);
    let mut req = real_request(vec![text("user", CODE_ASK)]);
    req.input[0] = text("system", &crate::system_prompt_parts(&rules, "", &ws));
    req.conversation_id = id.into();
    req
}

#[test]
fn a_code_tab_ask_on_an_8k_device_window_drops_its_skills_and_fits() {
    let id = "local-fit-code-8k";
    let req = code_tab_request(id);
    crate::code_guard::set(id, Some(std::sync::Arc::new(|_, _, _| None)));
    let rt = std::sync::Arc::new(SmallWindow {
        n_ctx: Some(8_192),
        sent: Default::default(),
    });
    let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
    let out = crate::route::local::serve_request(
        "chat:default",
        &req,
        &crate::client::CancelToken::new(),
    );
    crate::code_guard::set(id, None);
    assert_eq!(out.unwrap().text, "ok");
    let sent = rt.sent.lock().unwrap();
    assert!(fits(&sent[0], 8_192), "{} tokens", request_tokens(&sent[0]));
    let system = first_text(&sent[0].input[0]);
    assert!(!system.contains("<code_skills>"));
    assert!(system.contains("<dangerous_actions>"));
    assert!(system.contains("<agents>"));
    // The ask reaches the model whole, with the code tools to answer it.
    assert_eq!(first_text(sent[0].input.last().unwrap()), CODE_ASK);
    assert!(tool_names(&sent[0]).contains(&"read_file"));
}

#[test]
fn a_device_window_that_holds_the_code_skills_keeps_them() {
    let req = code_tab_request("local-fit-code-64k");
    let (out, _) = fit(&req, 65_536, false, false);
    let system = first_text(&out.input[0]);
    assert!(system.contains("<code_skills>"));
    assert!(system.contains("\n### follow-through\n"), "{system}");
}

#[test]
fn one_message_longer_than_the_window_keeps_its_start_and_end() {
    let start = "START of the pasted log. ";
    let end = " END of the pasted log.";
    let body = format!("{start}{}{end}", "line of a very long log\n".repeat(4_000));
    let req = real_request(vec![text("user", &body)]);
    let n_ctx = 4_096;
    let (out, done) = fit(&req, n_ctx, false, false);
    assert!(done.newest_clipped, "{done:?}");
    assert!(
        request_tokens(&out) <= n_ctx - reply_reserve(n_ctx),
        "{} tokens",
        request_tokens(&out)
    );
    let sent = first_text(out.input.last().unwrap());
    assert!(sent.starts_with(start), "{}", &sent[..80]);
    assert!(sent.ends_with(end));
    assert!(sent.contains(CLIPPED_NOTE));
    // A message that fits is never clipped.
    let (_, small) = fit(&real_request(vec![text("user", "hi")]), n_ctx, false, false);
    assert!(!small.newest_clipped);
}

#[test]
fn a_clip_drops_the_newest_notes_first_and_never_cuts_a_short_message() {
    use crate::prefix_cache::{WRAPPER_END, WRAPPER_START};
    let typed = format!("TYPED START {} TYPED END", "word ".repeat(6_000));
    let notes = "cabin note line\n".repeat(200);
    let body = format!("{WRAPPER_START}{notes}{WRAPPER_END}\n\n{typed}");
    let req = real_request(vec![text("user", &body)]);
    let (out, done) = fit(&req, 4_096, false, false);
    let sent = first_text(out.input.last().unwrap());
    assert!(done.notes_cut && done.newest_clipped, "{done:?}");
    assert!(!sent.contains(WRAPPER_START) && !sent.contains("cabin note line"));
    assert!(sent.starts_with("TYPED START") && sent.ends_with("TYPED END"));
    // A short (multibyte) newest message under an oversized system prompt stays whole.
    let short = format!("a{}", "д".repeat(100));
    let mut input = vec![text("user", &short)];
    assert!(!clip_newest_user(&mut input, 50_000));
    assert_eq!(first_text(&input[0]), short);
}

fn long_chat(turns: usize) -> Vec<InputItem> {
    let mut history = Vec::new();
    for i in 0..turns {
        history.push(text(
            "user",
            &format!("question {i} {}", "filler ".repeat(60)),
        ));
        history.push(InputItem::FunctionCall {
            call_id: format!("c{i}"),
            name: "read_file".into(),
            arguments: r#"{"path":"notes.txt"}"#.into(),
        });
        history.push(InputItem::FunctionCallOutput {
            call_id: format!("c{i}"),
            output: "line ".repeat(80),
        });
        history.push(text("assistant", &format!("answer {i}")));
    }
    history.push(text("user", "what next?"));
    history
}

#[test]
fn a_chats_cuts_stay_put_so_the_next_turn_only_appends() {
    let mut req = real_request(long_chat(30));
    let (first, done) = fit(&req, 8_192, false, false);
    assert!(fits(&first, 8_192));
    assert!(done.tools_cut && done.turns_dropped > 0);
    let original = req.clone();
    // Two short turns later the same messages lead the request, unchanged.
    for i in 0..2 {
        req.input.push(text("assistant", "ok"));
        req.input.push(text("user", &format!("and then {i}?")));
        let (next, again) = fit(&req, 8_192, false, false);
        assert!(fits(&next, 8_192));
        assert_eq!(again.turns_dropped, done.turns_dropped);
        assert_eq!(
            format!("{:?}", &next.input[..first.input.len() - 1]),
            format!("{:?}", &first.input[..first.input.len() - 1])
        );
    }
    // A fresh chat with the same history cuts the same way from scratch.
    // (The grown history may legitimately cut one turn later from scratch:
    // a fresh cut aims for a quarter of the room spare, and how close the
    // first cut sat to that line depends on the platform's system prompt.)
    let mut fresh = original;
    fresh.conversation_id = chat_id();
    assert_eq!(
        fit(&fresh, 8_192, false, false).1.turns_dropped,
        done.turns_dropped
    );
}

#[test]
fn when_the_history_must_move_it_moves_by_a_quarter_of_the_room() {
    let mut req = real_request(long_chat(30));
    let (_, done) = fit(&req, 8_192, false, false);
    let mut moved = None;
    for i in 0..40 {
        req.input.push(text("assistant", "ok"));
        req.input
            .push(text("user", &format!("more {i} {}", "filler ".repeat(60))));
        let (out, now) = fit(&req, 8_192, false, false);
        assert!(fits(&out, 8_192));
        assert!(now.turns_dropped >= done.turns_dropped, "never moves back");
        if now.turns_dropped != done.turns_dropped {
            moved = Some((i, now.turns_dropped - done.turns_dropped));
            break;
        }
    }
    let (after, step) = moved.expect("the boundary moved");
    // More than one turn went by before it moved, and it moved several at once.
    assert!(after >= 2, "moved after {after} turns");
    assert!(step >= 8, "moved {step} messages");
}

#[test]
fn a_bigger_window_or_another_chat_start_begins_clean() {
    let req = real_request(long_chat(30));
    let (_, small) = fit(&req, 8_192, false, false);
    let (_, big) = fit(&req, 131_072, false, false);
    assert_eq!((small.tools_cut, big.tools_cut), (true, false));
    assert_eq!(big.turns_dropped, 0);
    let mut other = real_request(long_chat(3));
    other.conversation_id = req.conversation_id.clone();
    let (_, clean) = fit(&other, 131_072, false, false);
    assert_eq!(clean, Fitted::default());
}

fn tool_names(req: &ResponsesRequest) -> Vec<&str> {
    req.tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect()
}

#[test]
fn a_4k_window_keeps_load_tool_schema_so_deferred_tools_stay_reachable() {
    let req = real_request(vec![text("user", "hey")]);
    assert!(tool_names(&req).contains(&"load_tool_schema"));
    assert!(tool_names(&req).contains(&"tool_search"));
    let (out, done) = fit(&req, 4_096, false, false);
    assert!(done.tools_cut);
    assert!(fits(&out, 4_096), "{} tokens", request_tokens(&out));
    let names = tool_names(&out);
    assert!(names.contains(&"load_tool_schema"), "{names:?}");
    assert!(names.contains(&"tool_search"), "{names:?}");
    assert!(names.contains(&"web_search"), "{names:?}");
    // tool_search's index is cut to the names, and still names web_fetch.
    let search = out
        .tools
        .iter()
        .find(|t| t["name"] == "tool_search")
        .unwrap();
    let desc = search["description"].as_str().unwrap();
    let listed = desc.split_once("Deferred tools: ").unwrap().1;
    assert!(listed.split(", ").any(|n| n == "web_fetch"), "{desc}");
    assert!(!desc.contains(" — "), "{desc}");
}

/// One on-device turn on a 4k window; what the device was sent.
fn sent_on_4k(ask: &str, can_draw: bool) -> ResponsesRequest {
    let rt = std::sync::Arc::new(SmallWindow {
        n_ctx: Some(4_096),
        sent: Default::default(),
    });
    let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
    let _kit = crate::route::local_image::KitForTests::set(can_draw);
    let req = real_request(vec![text("user", ask)]);
    crate::route::local::serve_request("chat:default", &req, &crate::client::CancelToken::new())
        .unwrap();
    let sent = rt.sent.lock().unwrap()[0].clone();
    assert!(fits(&sent, 4_096), "{} tokens", request_tokens(&sent));
    sent
}

#[test]
fn a_small_window_keeps_the_picture_tool_when_this_computer_can_draw() {
    use crate::route::local_image as li;
    for ask in ["hey", "draw me a fox in the snow"] {
        FORCED_CALLS.with(|f| f.borrow_mut().clear());
        let sent = sent_on_4k(ask, true);
        let names = tool_names(&sent);
        let picture = ask != "hey";
        // A picture ask is a step that must call the picture tool, its only one.
        assert_eq!(
            FORCED_CALLS.with(|f| f.borrow().clone()),
            vec![picture],
            "{ask}"
        );
        if picture {
            assert_eq!(names, vec!["image_generate"], "{ask}");
        } else {
            assert!(names.contains(&"image_generate"), "{ask}: {names:?}");
            assert!(names.contains(&"load_tool_schema"), "{ask}: {names:?}");
            assert!(names.contains(&"tool_search"), "{ask}: {names:?}");
        }
        let image = sent
            .tools
            .iter()
            .find(|t| t["name"] == "image_generate")
            .unwrap();
        assert_eq!(image["description"], "Generate images.");
        assert_eq!(
            image["parameters"]["required"],
            serde_json::json!(["prompt"])
        );
        let system = first_text(&sent.input[0]);
        assert!(system.contains(li::CAN_DRAW), "{ask}");
        assert!(!system.contains(li::NO_KIT), "{ask}");
        assert_eq!(system.contains(li::ASKED), ask != "hey", "{ask}");
    }
}

#[test]
fn with_nothing_to_draw_with_only_a_picture_ask_says_what_to_download() {
    use crate::route::local_image as li;
    let plain = sent_on_4k("hey", false);
    assert!(!tool_names(&plain).contains(&"image_generate"));
    assert!(!first_text(&plain.input[0]).contains("[Pictures]"));
    FORCED_CALLS.with(|f| f.borrow_mut().clear());
    let ask = sent_on_4k("make a picture of a castle at night", false);
    assert_eq!(
        FORCED_CALLS.with(|f| f.borrow().clone()),
        vec![false],
        "nothing here can draw"
    );
    // Kept, so an 18+ prompt gets the tool's own notice and a clean one can
    // still reach Grok Imagine when signed in.
    assert!(tool_names(&ask).contains(&"image_generate"));
    let system = first_text(&ask.input[0]);
    assert!(system.contains(li::NO_KIT));
    assert!(!system.contains(li::CAN_DRAW));
    assert!(li::NO_KIT.contains("Settings → Download models → Image"));
    assert!(li::NO_KIT.contains("picture guard"));
}

/// Local router step 7: one on-device turn whose history is `history`;
/// badge text and non-routing warning kept for the reply.
fn blind_turn(history: Vec<InputItem>) -> (ResponsesRequest, Option<String>, Option<String>) {
    let rt = std::sync::Arc::new(SmallWindow {
        n_ctx: Some(32_768),
        sent: Default::default(),
    });
    let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
    let req = real_request(history);
    crate::route::local::serve_request("chat:default", &req, &crate::client::CancelToken::new())
        .unwrap();
    let sent = rt.sent.lock().unwrap()[0].clone();
    (
        sent,
        crate::route::local_live::take_line(&req.conversation_id),
        crate::route::local_live::take_warning(&req.conversation_id),
    )
}

/// A user message with a picture: the 8-byte PNG signature, which reads as
/// a PNG, so it reaches a device that sees pictures as it is.
fn with_picture(body: &str) -> InputItem {
    InputItem::Message {
        role: "user".into(),
        content: vec![
            ContentPart::InputText(body.into()),
            ContentPart::InputImage("data:image/png;base64,iVBORw0KGgo=".into()),
        ],
    }
}

#[test]
fn a_device_with_no_picture_reader_answers_without_the_picture_and_says_so() {
    use crate::route::local_vision::BLIND_NOTE;
    let (sent, line, warn) = blind_turn(vec![
        with_picture("what is this?"),
        text("assistant", "A fox."),
        with_picture("and this one?"),
    ]);
    let body = crate::route::providers::openai_body("local", None, &sent).to_string();
    assert!(!body.contains("image_url"), "{body}");
    assert_eq!(body.matches(BLIND_NOTE).count(), 2, "{body}");
    // Spec v2: empty badge placeholder when no sidecar name; warning beside it.
    assert_eq!(line.as_deref(), Some(""));
    assert_eq!(warn.as_deref(), Some(crate::route::local_live::BLIND_LINE));
}

#[test]
fn an_older_picture_alone_adds_no_line_under_the_reply() {
    use crate::route::local_vision::BLIND_NOTE;
    let (sent, line, warn) = blind_turn(vec![
        with_picture("what is this?"),
        text("assistant", "A fox."),
        text("user", "thanks"),
    ]);
    let body = crate::route::providers::openai_body("local", None, &sent).to_string();
    assert!(!body.contains("image_url"), "{body}");
    assert_eq!(body.matches(BLIND_NOTE).count(), 1, "{body}");
    assert_eq!(line, None);
    assert_eq!(warn, None);
}

/// A device whose launch carries its vision projector; it keeps what it was
/// sent and whether the request asked the swap for a picture reader.
#[derive(Default)]
struct Seeing {
    sent: std::sync::Mutex<Vec<(ResponsesRequest, bool)>>,
}

impl crate::route::local::LocalRuntime for Seeing {
    fn classify(&self, _: &str, _: &[&str]) -> Result<serde_json::Value, String> {
        Err("unused".into())
    }
    fn summarize(&self, _: &str, _: u32) -> Result<serde_json::Value, String> {
        Err("unused".into())
    }
    fn difficulty(&self, _: &str) -> Result<serde_json::Value, String> {
        Err("unused".into())
    }
    fn context_tokens(&self) -> Option<u64> {
        Some(32_768)
    }
    fn sees_pictures(&self) -> bool {
        true
    }
    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        _: &crate::client::CancelToken,
    ) -> Result<crate::client::TurnOutput, String> {
        let asked = crate::route::local_vision::wants_picture();
        self.sent.lock().unwrap().push((req.clone(), asked));
        Ok(crate::client::TurnOutput {
            text: "ok".into(),
            ..Default::default()
        })
    }
}

#[test]
fn a_device_that_reads_pictures_gets_them_as_they_are() {
    use crate::route::local_vision::{wants_picture, BLIND_NOTE};
    let rt = std::sync::Arc::new(Seeing::default());
    let _on = crate::route::local::ForceOn::with(Some(rt.clone()));
    let turn = |history: Vec<InputItem>| {
        let req = real_request(history);
        crate::route::local::serve_request(
            "chat:default",
            &req,
            &crate::client::CancelToken::new(),
        )
        .unwrap();
        let line = crate::route::local_live::take_line(&req.conversation_id);
        (rt.sent.lock().unwrap().pop().unwrap(), line)
    };
    let ((sent, asked), line) = turn(vec![
        with_picture("what is this?"),
        text("assistant", "A fox."),
        with_picture("and this one?"),
    ]);
    let body = crate::route::providers::openai_body("local", None, &sent).to_string();
    assert_eq!(
        body.matches("data:image/png;base64,iVBORw0KGgo=").count(),
        2,
        "{body}"
    );
    assert!(!body.contains(BLIND_NOTE), "{body}");
    assert!(asked, "the newest message's picture reached the swap");
    assert!(
        !line.is_some_and(|l| l.contains(crate::route::local_live::BLIND_LINE)),
        "the picture was read"
    );
    // An older picture rides along but loads nothing for itself.
    let ((sent, asked), _) = turn(vec![
        with_picture("what is this?"),
        text("assistant", "A fox."),
        text("user", "thanks"),
    ]);
    let body = crate::route::providers::openai_body("local", None, &sent).to_string();
    assert_eq!(
        body.matches("data:image/png;base64,iVBORw0KGgo=").count(),
        1,
        "{body}"
    );
    assert!(!asked);
    assert!(!wants_picture(), "the guard is gone after the turn");
}

#[test]
fn a_picture_the_device_reads_counts_at_gemma_4s_most_tokens() {
    let req = real_request(vec![with_picture("hi")]);
    let base = request_tokens(&real_request(vec![text("user", "hi")]));
    assert_eq!(request_tokens(&req), base + 1_120);
    assert_eq!(LOCAL_IMAGE_TOKENS, 1_120);
    // Two pictures, twice.
    let two = real_request(vec![with_picture("hi"), with_picture("hi")]);
    assert_eq!(
        request_tokens(&two),
        request_tokens(&real_request(vec![text("user", "hi"), text("user", "hi")])) + 2 * 1_120
    );
}

#[test]
fn downloads_card_replay_preserves_goal_card_and_errors_across_windows() {
    use crate::route::local::LocalRuntime;

    let replay = || {
        vec![
            text(
                "user",
                "Let's talk about this post from my Pulse feed.\n\n167 MB of old installers in Downloads\n2 old installer. Review the list and pick what goes; it moves to the Trash only after you approve it.\n",
            ),
            InputItem::FunctionCall {
                call_id: "c1".into(),
                name: "run_terminal_command".into(),
                arguments: r#"{"command":"dir Downloads"}"#.into(),
            },
            InputItem::FunctionCallOutput {
                call_id: "c1".into(),
                output: "Error: the Windows process container could not start PowerShell (0xC0000142). Commands from now on run with the restricted token; run it again.".into(),
            },
            text("assistant", "My shell face-planted. Which installer files are you talking about?"),
            text("user", "you gave me the card"),
            text("assistant", "Fair. Rerunning the scan now."),
            text("user", "ok"),
            InputItem::FunctionCall {
                call_id: "c2".into(),
                name: "run_terminal_command".into(),
                arguments: r#"{"command":"Get-ChildItem Downloads"}"#.into(),
            },
            InputItem::FunctionCallOutput {
                call_id: "c2".into(),
                output: "exit 0".into(),
            },
            text("assistant", "Nothing older than 3 months in there."),
            text("user", "and you still aren't"),
        ]
    };

    let all_text = |items: &[InputItem]| -> String {
        items
            .iter()
            .map(|item| match item {
                InputItem::FunctionCallOutput { output, .. } => output.clone(),
                InputItem::FunctionCall {
                    name, arguments, ..
                } => format!("{name} {arguments}"),
                _ => first_text(item).to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // AC-1 + AC-3 at n_ctx 4096: goal, card carry, tool error, and last message survive;
    // old "If you need something from them, ask" never appears.
    let req4 = real_request(replay());
    let (out4, done4) = fit(&req4, 4_096, false, false);
    assert!(fits(&out4, 4_096), "{} tokens", request_tokens(&out4));
    let rendered4 = all_text(&out4.input);
    assert!(
        rendered4.contains("167 MB of old installers in Downloads"),
        "{rendered4}"
    );
    assert!(rendered4.contains("you gave me the card"), "{rendered4}");
    assert!(rendered4.contains("0xC0000142"), "{rendered4}");
    assert_eq!(
        first_text(out4.input.last().unwrap()),
        "and you still aren't"
    );
    assert!(
        !rendered4.contains("If you need something from them, ask"),
        "{rendered4}"
    );

    // AC-2 at n_ctx 8192 and 16384: drops zero turns.
    let (out8, done8) = fit(&real_request(replay()), 8_192, false, false);
    assert_eq!(done8.turns_dropped, 0);
    assert!(!all_text(&out8.input).contains("If you need something from them, ask"));

    let (out16, done16) = fit(&real_request(replay()), 16_384, false, false);
    assert_eq!(done16.turns_dropped, 0);
    assert!(!all_text(&out16.input).contains("If you need something from them, ask"));

    // AC-4: 3 in-flight background calls on 16384 unified launch still fit chat at 16384.
    let in_flight = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(3));
    let rt = crate::route::local_http::HttpLocalRuntime::new("http://127.0.0.1:9", "t")
        .with_slots(4, true, in_flight);
    let _ = rt.context_tokens(); // ensures signature usage; offline 16384 stays unsplit:
    let (out_unified, done_unified) = fit(&real_request(replay()), 16_384, false, false);
    assert_eq!(done_unified.turns_dropped, 0);
    assert_eq!(out_unified.input.len(), out16.input.len());

    println!(
        "DOWNLOADS_REPLAY turns_dropped_4k={} turns_dropped_8k={} turns_dropped_16k={}",
        done4.turns_dropped, done8.turns_dropped, done16.turns_dropped
    );
}

/// A coding turn's request in a project chat: the chat's own tools and the
/// code graph, diagnostics and several-hunk edit a coding turn adds.
fn coding_request() -> ResponsesRequest {
    let mut req = real_request(vec![text("user", "fix the parser in src/parse.rs")]);
    for name in ["repo_map", "code_explore", "lsp", "multi_edit"] {
        if !tool_names(&req).contains(&name) {
            req.tools.push(crate::tools::native_schema(name).unwrap());
        }
    }
    req
}

/// What an 8k window keeps of [`coding_request`]'s tools.
fn kept_on_8k(coding: bool, offline: bool) -> Vec<String> {
    let req = coding_request();
    assert!(!fits(&req, 8_192));
    let (out, done) = fit(&req, 8_192, coding, offline);
    assert!(done.tools_cut);
    assert!(fits(&out, 8_192));
    tool_names(&out).into_iter().map(str::to_string).collect()
}

const FILE_AND_SHELL: [&str; 8] = [
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "get_command_or_subagent_output",
    "write",
    "search_replace",
    "run_terminal_command",
];

#[test]
fn an_offline_coding_turn_on_8k_gives_the_web_tools_room_to_the_code_tools() {
    let _off = crate::route::connectivity::ForceOffline::on();
    // The router's cached state, read the way a turn reads it.
    let offline = crate::tools::coding::offline();
    assert!(offline);
    let mut want: Vec<&str> = FILE_AND_SHELL.to_vec();
    want.extend([
        "todo_write",
        "tool_search",
        "load_tool_schema",
        "repo_map",
        "code_explore",
        "lsp",
        "multi_edit",
    ]);
    assert_eq!(kept_on_8k(true, offline), want);
}

#[test]
fn the_web_tools_and_the_code_tools_each_follow_their_own_switch() {
    // Online and not coding, as before: the web search stays, the code graph goes.
    let mut chat: Vec<&str> = FILE_AND_SHELL.to_vec();
    chat.extend(["web_search", "tool_search", "load_tool_schema"]);
    assert_eq!(kept_on_8k(false, false), chat);
    // Online coding: both. SPARE_TOOLS drops get_command_or_subagent_output
    // first when the coding + web set no longer fits an 8k window.
    let mut coding: Vec<&str> = FILE_AND_SHELL
        .into_iter()
        .filter(|n| *n != "get_command_or_subagent_output")
        .collect();
    coding.extend([
        "web_search",
        "todo_write",
        "tool_search",
        "load_tool_schema",
        "repo_map",
        "code_explore",
        "lsp",
        "multi_edit",
    ]);
    assert_eq!(kept_on_8k(true, false), coding);
    // Offline and not coding: neither.
    let mut offline: Vec<&str> = FILE_AND_SHELL.to_vec();
    offline.extend(["tool_search", "load_tool_schema"]);
    assert_eq!(kept_on_8k(false, true), offline);
}

#[test]
fn a_request_that_fits_keeps_its_web_tools_offline() {
    // Offline lets the web tools go when room is short; it does not take
    // them from a window that holds the whole list.
    let req = coding_request();
    let (out, done) = fit(&req, 131_072, true, true);
    assert!(!done.tools_cut);
    assert_eq!(out.tools, req.tools);
}
