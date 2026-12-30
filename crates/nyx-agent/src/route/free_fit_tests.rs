use nyx_core::model_registry::free_roster::FreeModel;
use serde_json::{json, Value};

use super::*;

const GLM: &str = "z-ai/glm-5.3:free";
const FLINT: &str = "recursive/flint-v1.1:free";
const GEMMA_31: &str = "google/gemma-4-31b-it:free";
const GEMMA_26: &str = "google/gemma-4-26b-a4b-it:free";
const ROUTER: &str = "openrouter/free";
const CHAT: &str = "chat:default";
const CODE: &str = "code:multi-file";

fn model(id: &str, context: u64, max_output: Option<u64>, must_reason: bool) -> FreeModel {
    FreeModel {
        id: id.into(),
        context: Some(context),
        max_output,
        must_reason,
        ..FreeModel::default()
    }
}

/// The free models as OpenRouter lists them.
fn listed() -> FreeRoster {
    FreeRoster {
        fetched_ms: 1,
        models: vec![
            model(GLM, 1_048_576, None, true),
            model(FLINT, 262_144, None, true),
            model(GEMMA_31, 262_144, None, false),
            model(GEMMA_26, 262_144, Some(32_768), false),
            model(ROUTER, 200_000, None, false),
        ],
    }
}

fn wires(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

fn says(role: &str, text: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn call(id: &str, tool: &str, args: Value) -> InputItem {
    InputItem::FunctionCall {
        call_id: id.into(),
        name: tool.into(),
        arguments: args.to_string(),
    }
}

fn result(id: &str, output: &str) -> InputItem {
    InputItem::FunctionCallOutput {
        call_id: id.into(),
        output: output.into(),
    }
}

fn request(input: Vec<InputItem>) -> ResponsesRequest {
    ResponsesRequest {
        text_format: None,
        model: "m".into(),
        effort: None,
        input,
        conversation_id: String::new(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    }
}

fn text_of(item: &InputItem) -> &str {
    match item {
        InputItem::Message { content, .. } => match &content[0] {
            ContentPart::InputText(t) => t,
            ContentPart::InputImage(_) => "",
        },
        InputItem::FunctionCallOutput { output, .. } => output,
        _ => "",
    }
}

/// `n` tokens of words, none like the next.
fn long(n: usize, seed: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while out.len() < n * 4 {
        out.push_str(&format!("{seed} line {i} has words of its own\n"));
        i += 1;
    }
    out
}

#[test]
fn the_smallest_model_of_the_chain_sets_the_room() {
    let all = [GLM, FLINT, GEMMA_31, GEMMA_26, ROUTER];
    // 4,096 of answer and 8,192 of thinking come off, then a tenth.
    let chain = room(&listed(), &wires(&all), CHAT);
    assert_eq!((chain.prompt, chain.output), (168_939, 12_288));
    let three = room(&listed(), &wires(&[GLM, FLINT, GEMMA_31]), CHAT);
    assert_eq!((three.prompt, three.output), (224_865, 12_288));
    let glm = room(&listed(), &wires(&[GLM]), CHAT);
    assert_eq!((glm.prompt, glm.output), (932_652, 12_288));
}

#[test]
fn answers_are_4096_tokens_in_chat_and_8192_in_code_within_the_models_limit() {
    let gemma = wires(&[GEMMA_31, GEMMA_26]);
    assert_eq!(room(&listed(), &gemma, CHAT).output, 4_096);
    assert_eq!(room(&listed(), &gemma, CODE).output, 8_192);
    let mut small = listed();
    small.models[3].max_output = Some(3_000);
    assert_eq!(room(&small, &gemma, CODE).output, 3_000);
    // A model that says nothing about its limit doesn't lower it.
    assert_eq!(room(&small, &wires(&[GEMMA_31]), CODE).output, 8_192);
}

#[test]
fn a_chat_that_fits_goes_as_it_is() {
    let mut req = request(vec![says("system", "rules"), says("user", "hi")]);
    let before = req.input.clone();
    let mut order = wires(&[GLM, ROUTER]);
    fit(&listed(), &mut order, &mut req, CHAT).unwrap();
    assert_eq!(req.input, before);
    assert_eq!(order, [GLM, ROUTER]);
}

/// A long chat: many reads, then the turn being worked on.
fn working_chat(outputs: usize, tokens_each: usize) -> Vec<InputItem> {
    let mut input = vec![says("system", "the rules"), says("user", "look around")];
    for i in 0..outputs {
        let id = format!("c{i}");
        input.push(call(
            &id,
            "read_file",
            json!({"target_file": format!("f{i}")}),
        ));
        input.push(result(&id, &long(tokens_each, &format!("file{i}"))));
    }
    input.push(says("assistant", "I looked."));
    input.push(says("user", "now fix the bug"));
    input
}

#[test]
fn the_same_result_twice_is_sent_once() {
    let same = long(20_000, "same");
    let mut input = vec![says("system", "the rules"), says("user", "look")];
    for i in 0..5 {
        let id = format!("c{i}");
        input.push(call(
            &id,
            "run_terminal_command",
            json!({"command": format!("cat {i}")}),
        ));
        input.push(result(&id, &same));
    }
    let mut req = request(input);
    fit(&listed(), &mut wires(&[GLM, ROUTER]), &mut req, CHAT).unwrap();
    assert_eq!(
        text_of(&req.input[3]),
        "[Same result as the later call c4. Use that one.]"
    );
    assert_eq!(text_of(&req.input[11]), same);
}

#[test]
fn old_long_outputs_keep_their_ends_and_new_ones_stay_whole() {
    let before = working_chat(10, 8_000);
    let mut req = request(before.clone());
    fit(&listed(), &mut wires(&[GLM, ROUTER]), &mut req, CHAT).unwrap();
    let oldest = text_of(&req.input[3]);
    assert!(oldest.contains("file0 line 0 has words"), "{oldest}");
    assert!(oldest.contains("bytes left out here to keep this short. Run read_file again"));
    assert!(oldest.len() < 6_000, "{}", oldest.len());
    // The newest six are untouched, and so is every call and message.
    for i in 4..10 {
        assert_eq!(req.input[3 + 2 * i], before[3 + 2 * i], "output {i}");
    }
    assert_eq!(req.input.len(), before.len());
    assert_eq!(req.input.last(), before.last());
    assert_eq!(req.input[0], before[0]);
}

#[test]
fn outputs_still_too_many_become_extracts() {
    let mut req = request(working_chat(80, 1_500));
    let whole = request_tokens(&req);
    fit(&listed(), &mut wires(&[GLM, ROUTER]), &mut req, CHAT).unwrap();
    let now = request_tokens(&req);
    assert!(whole > 110_000 && now < 64_000, "{whole} -> {now}");
    assert!(text_of(&req.input[3]).len() < 1_600);
    assert_eq!(text_of(req.input.last().unwrap()), "now fix the bug");
}

#[test]
fn the_oldest_turns_fold_into_a_recap_and_the_newest_three_stay() {
    let mut input = vec![says("system", "the rules")];
    for i in 0..30 {
        input.push(says("user", &format!("ask {i} {}", long(2_000, "ask"))));
        input.push(says("assistant", &long(2_000, &format!("answer{i}"))));
    }
    input.push(says("user", "and now?"));
    let before = input.clone();
    let mut req = request(input);
    fit(&listed(), &mut wires(&[GLM, ROUTER]), &mut req, CHAT).unwrap();
    assert!(request_tokens(&req) <= WORKING_TOKENS);
    assert!(req.input.len() < before.len());
    assert!(text_of(&req.input[0]).starts_with("the rules"));
    let tail = 5;
    assert_eq!(
        req.input[req.input.len() - tail..],
        before[before.len() - tail..]
    );
}

#[test]
fn a_call_never_loses_its_result() {
    let mut input = vec![says("system", "the rules")];
    for t in 0..12 {
        input.push(says("user", &format!("turn {t}")));
        for i in 0..4 {
            let id = format!("c{t}-{i}");
            input.push(call(&id, "grep", json!({"pattern": id})));
            input.push(result(&id, &long(3_000, &id)));
        }
        input.push(says("assistant", &long(4_000, "said")));
    }
    let mut req = request(input);
    fit(&listed(), &mut wires(&[GLM, ROUTER]), &mut req, CODE).unwrap();
    let mut open = HashSet::new();
    for item in &req.input {
        match item {
            InputItem::FunctionCall { call_id, .. } => {
                open.insert(call_id.clone());
            }
            InputItem::FunctionCallOutput { call_id, .. } => {
                assert!(open.remove(call_id), "{call_id} has no call");
            }
            _ => {}
        }
    }
    assert!(open.is_empty(), "{open:?} have no result");
}

#[test]
fn a_message_too_long_for_some_models_goes_only_to_those_it_fits() {
    let mut req = request(vec![says("user", &long(210_000, "book"))]);
    let mut order = wires(&[GLM, FLINT, ROUTER]);
    let room = fit(&listed(), &mut order, &mut req, CHAT).unwrap();
    assert_eq!(order, [GLM, FLINT]);
    assert_eq!(room.prompt, 224_865);
    assert_eq!(text_of(&req.input[0]).len(), long(210_000, "book").len());
}

#[test]
fn what_no_model_can_hold_is_named() {
    let too_long = |text: &str| {
        let mut req = request(vec![says("user", text)]);
        fit(&listed(), &mut wires(&[FLINT, ROUTER]), &mut req, CHAT)
            .unwrap_err()
            .to_string()
    };
    let typed = long(300_000, "typed");
    assert_eq!(
        too_long(&typed),
        "This message is too large for the free models, so nothing was sent. Make it shorter, or pick another model."
    );
    let files = format!(
        "sum up\n\n--- Attached context ---\n### file:small.txt\nhi\n### file:report.csv\n{typed}"
    );
    assert_eq!(
        too_long(&files),
        "“report.csv” is too large for the free models, so nothing was sent. Attach a smaller part of it, or pick another model."
    );
}

#[test]
fn a_short_answer_is_read_with_the_message_before_it() {
    let input = [
        says("user", "install ripgrep on my pc?"),
        says("assistant", "Shall I?"),
        says("user", "yes please"),
    ];
    assert_eq!(asked(&input), "install ripgrep on my pc?\nyes please");
}

#[test]
fn trimming_first_can_spare_a_summary() {
    let chat = working_chat(40, 4_000);
    let whole = crate::compact::estimate_input_tokens(&chat);
    let left = tokens_after_trim(&chat, "no-such-chat");
    assert!(whole > 150_000 && left < 40_000, "{whole} -> {left}");
}
