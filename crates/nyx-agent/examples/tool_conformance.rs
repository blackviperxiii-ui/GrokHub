//! Check that a running local model makes the tool calls agent work needs:
//! several arguments, parallel calls, a multiline argument, a follow-up step
//! and a plain answer. Every request goes through the same path a chat turn
//! takes. Exits with 1 when a required check fails.
//!
//! ```text
//! cargo run -p nyx-agent --example tool_conformance -- <url> [model id] [token]
//! ```
//!
//! `<url>` is a loopback `llama-server`, such as `http://127.0.0.1:8080`.

use nyx_agent::route::local::LocalRuntime;
use nyx_agent::route::local_http::HttpLocalRuntime;
use nyx_agent::{CancelToken, ContentPart, InputItem, ResponsesRequest, TurnOutput};
use serde_json::{json, Value};

const SYSTEM: &str = "You are a careful assistant with access to tools. When the user asks for something a tool does, call that tool with exactly the values given. When no tool fits, answer in one short sentence.";
const CODE: &str = "apples = 3\npears = 5\nplums = 8";

fn tool(name: &str, description: &str, properties: Value) -> Value {
    let required: Vec<&String> = properties
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
        .collect();
    json!({"type": "function", "name": name, "description": description,
        "parameters": {"type": "object", "properties": properties, "required": required}})
}

fn tools() -> Vec<Value> {
    vec![
        tool(
            "read_file",
            "Read the contents of one file.",
            json!({"path": {"type": "string", "description": "The file to read."}}),
        ),
        tool(
            "write_file",
            "Write text into a file, starting at a line.",
            json!({
                "path": {"type": "string", "description": "The file to write."},
                "content": {"type": "string", "description": "The exact text to write."},
                "line": {"type": "integer", "description": "The line number to start at."}
            }),
        ),
    ]
}

fn said(role: &str, text: &str) -> InputItem {
    InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn request(conversation: &str, history: &[InputItem]) -> ResponsesRequest {
    // A chat keeps one turn context for all the tool steps of a turn.
    let system = format!(
        "{SYSTEM}\n\n<turn-context>\nCurrent time: 10:00\n\nProject: my-app\n</turn-context>"
    );
    let mut input = vec![said("system", &system)];
    input.extend_from_slice(history);
    ResponsesRequest {
        model: "local:small".into(),
        effort: Some("none".into()),
        input,
        conversation_id: conversation.into(),
        tools: tools(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    }
}

fn calls(out: &TurnOutput) -> Vec<(&str, Value)> {
    out.calls
        .iter()
        .map(|c| {
            let args = serde_json::from_str(&c.arguments).unwrap_or(Value::Null);
            (c.name.as_str(), args)
        })
        .collect()
}

fn text<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("").trim()
}

fn wrote(out: &TurnOutput, path: &str, line: i64, content: &str) -> bool {
    calls(out).iter().any(|(name, args)| {
        *name == "write_file"
            && text(args, "path") == path
            && args["line"] == line
            && text(args, "content") == content
    })
}

fn read(out: &TurnOutput, path: &str) -> bool {
    calls(out)
        .iter()
        .any(|(name, args)| *name == "read_file" && text(args, "path") == path)
}

fn step(history: &mut Vec<InputItem>, model: &str, id: &str, path: &str, result: &str) {
    let thought =
        json!([{"type": "reasoning.text", "text": format!("I need to read {path} next.")}]);
    history.extend(InputItem::provider_reasoning(&thought, model));
    history.push(InputItem::FunctionCall {
        call_id: id.into(),
        name: "read_file".into(),
        arguments: json!({"path": path}).to_string(),
    });
    history.push(InputItem::FunctionCallOutput {
        call_id: id.into(),
        output: result.into(),
    });
}

struct Run {
    rt: HttpLocalRuntime,
    failed: usize,
}

impl Run {
    fn ask(&self, req: &ResponsesRequest) -> Result<TurnOutput, String> {
        self.rt.chat_tools(req, &CancelToken::new())
    }

    fn check(&mut self, name: &str, required: bool, out: &Result<TurnOutput, String>, ok: bool) {
        let verdict = match (ok, required) {
            (true, _) => "PASS",
            (false, true) => {
                self.failed += 1;
                "FAIL"
            }
            (false, false) => "NOTE",
        };
        println!("{verdict} {name}");
        if !ok {
            match out {
                Ok(o) => println!("     calls={:?} text={:?}", calls(o), o.text),
                Err(e) => println!("     error={e}"),
            }
        }
    }

    fn one(&mut self, name: &str, required: bool, ask: &str, ok: impl Fn(&TurnOutput) -> bool) {
        let out = self.ask(&request(name, &[said("user", ask)]));
        let passed = out.as_ref().is_ok_and(ok);
        self.check(name, required, &out, passed);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(url) = args.next() else {
        eprintln!("usage: tool_conformance <url> [model id] [token]");
        std::process::exit(2);
    };
    let model = args.next().unwrap_or_else(|| "local".into());
    let token = args.next().unwrap_or_default();
    let rt = HttpLocalRuntime::new(url, token).with_model(model.clone());
    rt.context_tokens();
    let mut run = Run { rt, failed: 0 };

    run.one(
        "multi-argument",
        true,
        "Use the write_file tool to write the text 'hello world' into notes.txt at line 3.",
        |o| wrote(o, "notes.txt", 3, "hello world"),
    );
    run.one(
        "multiline",
        true,
        &format!("Use the write_file tool to write exactly the following three lines of text into fruit.ini at line 7:\n{CODE}"),
        |o| wrote(o, "fruit.ini", 7, CODE),
    );
    run.one(
        "parallel",
        false,
        "Read a.txt and b.txt. Make both read_file calls together in this one reply.",
        |o| read(o, "a.txt") && read(o, "b.txt"),
    );
    run.one(
        "plain answer",
        true,
        "What is 2 + 2? Answer directly without using a tool.",
        |o| o.calls.is_empty() && (o.text.contains('4') || o.text.to_lowercase().contains("four")),
    );

    // A chain of steps: each file names the next one.
    let mut history = vec![said(
        "user",
        "Use the read_file tool to read start.txt. Each file tells you which file to read next. Keep reading files with read_file until one gives you the secret word, then tell me that word.",
    )];
    let chain = ["start.txt", "one.txt", "two.txt", "three.txt"];
    let filler = "The garden behind the house has rows of beans and a low stone wall. In spring the soil is turned and watered before planting. Neighbours share seeds, tools and advice over the fence each weekend. By late summer the baskets are full and the paths are swept clean again.";
    let (mut cached, mut total) = (0, 0);
    for (i, path) in chain.iter().enumerate() {
        let out = run.ask(&request("chain", &history));
        let next = chain.get(i + 1);
        if i > 0 {
            let passed = out.as_ref().is_ok_and(|o| read(o, path));
            run.check(&format!("follow-up {i}"), i == 1, &out, passed);
            if let Ok(o) = &out {
                cached += o.usage.cached_tokens;
                total += o.usage.input_tokens;
            }
        }
        let result = match next {
            Some(next) => format!("{filler}\nNow use read_file to read {next}"),
            None => format!(
                "{filler}\nThe secret word is lantern. Stop reading files and tell the user this word."
            ),
        };
        step(&mut history, &model, &format!("call0000{i}"), path, &result);
    }
    let out = run.ask(&request("chain", &history));
    if let Ok(o) = &out {
        cached += o.usage.cached_tokens;
        total += o.usage.input_tokens;
    }
    let passed = out
        .as_ref()
        .is_ok_and(|o| o.calls.is_empty() && o.text.to_lowercase().contains("lantern"));
    run.check("answer after tools", true, &out, passed);
    let rate = if total == 0 {
        0.0
    } else {
        100.0 * cached as f64 / total as f64
    };
    println!("prompt cache across tool steps: {cached}/{total} tokens ({rate:.1}%)");
    if run.failed > 0 {
        println!("{} required checks failed", run.failed);
        std::process::exit(1);
    }
    println!("all required checks passed");
}
