//! The local model families: how each one writes its turns, its tool calls and
//! its tool results. A new family is one [`FAMILIES`] row, plus a
//! [`CallSyntax`] when it writes calls in a way no row has yet.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Family {
    /// gpt-oss.
    Harmony,
    /// Muse Glimmer.
    Muse,
    Gemma4,
    /// Gemma 3 and older, and FunctionGemma.
    Gemma,
    /// ChatML with JSON calls: Qwen3, Qwen2.5, Hermes 3.
    Qwen,
    /// ChatML with XML calls: Qwen3-Coder, Qwen3.5 and later.
    QwenXml,
    /// Qwen4: XML calls and a tool role of its own.
    Qwen4,
    Nemotron,
    Nanbeige,
    /// Hermes 4, whose template reads thinking only inside the content.
    Hermes,
    /// Hermes 4.3: Hermes calls in Llama turns.
    HermesSeed,
    /// Mistral, Ministral, Devstral.
    Mistral,
    Llama,
}

/// How a family writes a tool call in its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallSyntax {
    /// `<|channel|>commentary to=functions.NAME<|message|>{…}<|call|>`
    Harmony,
    /// `<|start|>assistant to=NAME<|message|><atem:invoke name="NAME">…`
    Muse,
    /// `<|tool_call>call:NAME{key:<|"|>value<|"|>}<tool_call|>`
    Gemma,
    /// `[TOOL_CALLS]NAME[ARGS]{…}`
    Mistral,
    /// `<tool_call>{…}</tool_call>` and `<function=NAME><parameter=KEY>…`
    Tags,
    /// The whole reply is `{"name": …, "parameters": …}`.
    Json,
    /// One family's marker around another's call, or a call that lost its
    /// opener. Only tried when the family's own syntax found nothing.
    Mixed,
}

/// Every syntax, for a model whose family is not known.
const ALL_SYNTAXES: &[CallSyntax] = &[
    CallSyntax::Harmony,
    CallSyntax::Muse,
    CallSyntax::Gemma,
    CallSyntax::Mistral,
    CallSyntax::Tags,
    CallSyntax::Json,
];

/// Every syntax and the mixed ones, tried when a family's own found no call.
const OTHER_SYNTAXES: &[CallSyntax] = &[
    CallSyntax::Mixed,
    CallSyntax::Harmony,
    CallSyntax::Muse,
    CallSyntax::Gemma,
    CallSyntax::Mistral,
    CallSyntax::Tags,
    CallSyntax::Json,
];

/// ChatML turns with XML calls.
const XML_TURNS: &str = concat!(
    "{% if message.role == \"tool\" %}<|im_start|>user\n<tool_response>\n{{ message.content }}\n</tool_response><|im_end|>\n",
    "{% else %}<|im_start|>{{ message.role }}\n",
    "{% if message.thinking %}<think>\n{{ message.thinking }}\n</think>\n\n{% endif %}{{ message.content }}",
    "{% for call in message.calls %}\n<tool_call>\n<function={{ call.name }}>\n{{ call.arguments | params }}</function>\n</tool_call>{% endfor %}",
    "<|im_end|>\n{% endif %}",
);

const JSON_TURNS: &str = concat!(
    "{% if message.role == \"tool\" %}<|im_start|>user\n<tool_response>\n{{ message.content }}\n</tool_response><|im_end|>\n",
    "{% else %}<|im_start|>{{ message.role }}\n{{ message.content }}",
    "{% for call in message.calls %}\n<tool_call>\n{\"name\": {{ call.name | tojson }}, \"arguments\": {{ call.arguments | tojson }}}\n</tool_call>{% endfor %}",
    "<|im_end|>\n{% endif %}",
);

struct FamilySpec {
    family: Family,
    /// Any of these in the chat template names the family.
    marks: &'static [&'static str],
    /// Any of these in the model name does, when the template is not known.
    names: &'static [&'static str],
    /// One message of the fallback prompt.
    template: &'static str,
    /// What the fallback prompt ends with.
    generation: &'static str,
    stop: &'static str,
    calls: &'static [CallSyntax],
}

/// Read top to bottom: the first row that fits wins.
static FAMILIES: &[FamilySpec] = &[
    FamilySpec {
        family: Family::Harmony,
        marks: &["<|channel|>"],
        names: &["gpt-oss", "gpt_oss", "harmony"],
        template: concat!(
            "{% if message.role == \"system\" %}<|start|>system<|message|># Valid channels: analysis, commentary, final. Channel must be included for every message.<|end|>",
            "<|start|>developer<|message|># Instructions\n\n{{ message.content }}<|end|>",
            "{% elif message.role == \"tool\" %}<|start|>functions.{{ message.name }} to=assistant<|channel|>commentary<|message|>{{ message.content }}<|end|>",
            "{% elif message.role == \"user\" %}<|start|>user<|message|>{{ message.content }}<|end|>",
            "{% elif message.calls %}{% if message.thinking %}<|start|>assistant<|channel|>analysis<|message|>{{ message.thinking }}<|end|>{% endif %}",
            "{% if message.content %}<|start|>assistant<|channel|>commentary<|message|>{{ message.content }}<|end|>{% endif %}",
            "{% for call in message.calls %}<|start|>assistant to=functions.{{ call.name }}<|channel|>commentary json<|message|>{{ call.arguments | tojson }}<|call|>{% endfor %}",
            "{% else %}<|start|>assistant<|channel|>final<|message|>{{ message.content }}<|end|>{% endif %}",
        ),
        // The channel is opened here because a JSON grammar, which holds from
        // the first token, would not let the model open it.
        generation: "<|start|>assistant<|channel|>final<|message|>",
        stop: "<|return|>",
        calls: &[CallSyntax::Harmony],
    },
    FamilySpec {
        family: Family::Muse,
        marks: &["<atem:function_calls>"],
        names: &["muse"],
        template: concat!(
            "{% if message.role == \"tool\" %}<|start|>tool {{ message.name }}<|message|><tool_output name=\"{{ message.name | xml }}\">\n{{ message.content }}\n</tool_output><|eot|>",
            "{% elif message.role != \"assistant\" %}<|start|>{{ message.role }}<|message|>{{ message.content }}<|eot|>",
            "{% elif message.calls %}{% if message.content %}<|start|>assistant to=commentary<|message|>{{ message.content }}<|eom|>{% endif %}",
            "{% for call in message.calls %}<|start|>assistant to={{ call.name }}<|message|><atem:function_calls>\n<atem:invoke name=\"{{ call.name | xml }}\">\n{{ call.arguments | atem }}</atem:invoke>\n</atem:function_calls><|eom|>{% endfor %}",
            "{% else %}<|start|>assistant to=user<|message|>{{ message.content }}<|eot|>{% endif %}",
        ),
        generation: "<|start|>assistant to=user<|message|>",
        stop: "<|eot|>",
        calls: &[CallSyntax::Muse],
    },
    FamilySpec {
        family: Family::Gemma4,
        marks: &["<|turn>"],
        names: &["gemma4", "gemma-4"],
        // A turn with calls stays open: the results follow inside it.
        template: concat!(
            "{% if message.role == \"tool\" %}<|tool_response>response:{{ message.name }}{value:<|\"|>{{ message.content }}<|\"|>}<tool_response|>",
            "{% elif message.role != \"assistant\" %}<|turn>{{ message.role }}\n{{ message.content }}<turn|>\n",
            "{% else %}<|turn>model\n{{ message.content }}",
            "{% for call in message.calls %}<|tool_call>call:{{ call.name }}{{ call.arguments | gemma }}<tool_call|>{% endfor %}",
            "{% if not message.calls %}<turn|>\n{% endif %}{% endif %}",
        ),
        generation: "<|turn>model\n",
        stop: "<turn|>",
        calls: &[CallSyntax::Gemma, CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Gemma,
        marks: &["<start_of_turn>"],
        names: &["gemma"],
        template: concat!(
            "{% if message.role == \"assistant\" %}<start_of_turn>model\n{{ message.content }}",
            "{% for call in message.calls %}\n<tool_call>\n{\"name\": {{ call.name | tojson }}, \"arguments\": {{ call.arguments | tojson }}}\n</tool_call>{% endfor %}",
            "<end_of_turn>\n",
            "{% elif message.role == \"tool\" %}<start_of_turn>user\n<tool_response>\n{{ message.content }}\n</tool_response><end_of_turn>\n",
            "{% else %}<start_of_turn>user\n{{ message.content }}<end_of_turn>\n{% endif %}",
        ),
        generation: "<start_of_turn>model\n",
        stop: "<end_of_turn>",
        calls: &[CallSyntax::Gemma, CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Qwen4,
        marks: &["<|im_start|>tool\\n"],
        names: &["qwen4", "qwen-4"],
        template: concat!(
            "{% if message.role == \"tool\" %}<|im_start|>tool\n{{ message.content }}\n<|im_end|>\n",
            "{% else %}<|im_start|>{{ message.role }}\n",
            "{% if message.thinking %}<think>{{ message.thinking }}</think>{% endif %}{{ message.content }}",
            "{% for call in message.calls %}<tool_call>\n<function={{ call.name }}>\n{{ call.arguments | params }}</function>\n</tool_call>{% endfor %}",
            "<|im_end|>\n{% endif %}",
        ),
        generation: "<|im_start|>assistant\n",
        stop: "<|im_end|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Nemotron,
        marks: &["truncate_history_thinking"],
        names: &["nemotron"],
        template: XML_TURNS,
        generation: "<|im_start|>assistant\n",
        stop: "<|im_end|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Nanbeige,
        marks: &["tool_call_format"],
        names: &["nanbeige"],
        template: XML_TURNS,
        generation: "<|im_start|>assistant\n",
        stop: "<|im_end|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::HermesSeed,
        // Found through the Hermes row, whose marks it shares.
        marks: &[],
        names: &["hermes-4.3", "hermes4.3", "hermes_4.3"],
        template: concat!(
            "{% if message.role == \"tool\" %}<|start_header_id|>user<|end_header_id|>\n\n<tool_response>\n{{ message.content }}\n</tool_response><|eot_id|>",
            "{% else %}<|start_header_id|>{{ message.role }}<|end_header_id|>\n\n{{ message.content }}",
            "{% for call in message.calls %}\n<tool_call>\n{\"name\": {{ call.name | tojson }}, \"arguments\": {{ call.arguments | tojson }}}\n</tool_call>{% endfor %}",
            "<|eot_id|>{% endif %}",
        ),
        generation: "<|start_header_id|>assistant<|end_header_id|>\n\n",
        stop: "<|eot_id|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Hermes,
        marks: &["keep_cots"],
        names: &["hermes-4", "hermes4", "hermes_4"],
        template: JSON_TURNS,
        generation: "<|im_start|>assistant\n",
        stop: "<|im_end|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::QwenXml,
        marks: &["<function="],
        names: &[
            "qwen3-coder",
            "qwen3coder",
            "qwen3.5",
            "qwen3.6",
            "qwen3.8",
            "qwen35",
        ],
        template: XML_TURNS,
        generation: "<|im_start|>assistant\n",
        stop: "<|im_end|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Qwen,
        marks: &["<|im_start|>"],
        names: &["qwen", "qwq", "hermes"],
        template: JSON_TURNS,
        generation: "<|im_start|>assistant\n",
        stop: "<|im_end|>",
        calls: &[CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Mistral,
        marks: &["[TOOL_CALLS]", "[SYSTEM_PROMPT]", "[AVAILABLE_TOOLS]"],
        names: &["mistral", "ministral", "devstral", "magistral"],
        template: concat!(
            "{% if message.role == \"system\" %}[SYSTEM_PROMPT]{{ message.content }}[/SYSTEM_PROMPT]",
            "{% elif message.role == \"user\" %}[INST]{{ message.content }}[/INST]",
            "{% elif message.role == \"tool\" %}[TOOL_RESULTS]{{ message.content }}[/TOOL_RESULTS]",
            "{% else %}{{ message.content }}{% for call in message.calls %}[TOOL_CALLS]{{ call.name }}[ARGS]{{ call.arguments | tojson }}{% endfor %}</s>{% endif %}",
        ),
        generation: "",
        stop: "</s>",
        calls: &[CallSyntax::Mistral, CallSyntax::Tags],
    },
    FamilySpec {
        family: Family::Llama,
        marks: &["<|start_header_id|>"],
        names: &["llama"],
        template: concat!(
            "{% if message.role == \"tool\" %}<|start_header_id|>ipython<|end_header_id|>\n\n{{ message.content }}<|eot_id|>",
            "{% else %}<|start_header_id|>{{ message.role }}<|end_header_id|>\n\n{{ message.content }}",
            "{% for call in message.calls %}\n{\"name\": {{ call.name | tojson }}, \"parameters\": {{ call.arguments | tojson }}}{% endfor %}",
            "<|eot_id|>{% endif %}",
        ),
        generation: "<|start_header_id|>assistant<|end_header_id|>\n\n",
        stop: "<|eot_id|>",
        calls: &[CallSyntax::Json, CallSyntax::Tags],
    },
];

impl Family {
    /// The family the chat template shows, else the one the model name does.
    pub(crate) fn known(template: &str, model: &str) -> Option<Self> {
        let model = model.to_ascii_lowercase();
        let row = FAMILIES
            .iter()
            .find(|row| row.marks.iter().any(|mark| template.contains(mark)))
            .or_else(|| {
                FAMILIES
                    .iter()
                    .find(|row| row.names.iter().any(|name| model.contains(name)))
            });
        match row.map(|row| row.family) {
            Some(Family::Hermes) if template.contains("<|start_header_id|>") => {
                Some(Family::HermesSeed)
            }
            found => found,
        }
    }

    /// The row for this family. Every variant has one, which the tests check.
    fn spec(self) -> &'static FamilySpec {
        FAMILIES
            .iter()
            .find(|row| row.family == self)
            .unwrap_or(&FAMILIES[0])
    }

    pub(super) fn template(self) -> &'static str {
        self.spec().template
    }

    pub(super) fn generation(self) -> &'static str {
        self.spec().generation
    }

    pub(super) fn stop(self) -> &'static str {
        self.spec().stop
    }

    /// The call syntaxes to look for in a reply. With no known family, all.
    pub(crate) fn call_syntaxes(family: Option<Self>) -> &'static [CallSyntax] {
        family.map_or(ALL_SYNTAXES, |family| family.spec().calls)
    }

    /// The call syntaxes to try when [`Self::call_syntaxes`] found no call.
    pub(crate) fn other_syntaxes() -> &'static [CallSyntax] {
        OTHER_SYNTAXES
    }

    /// The template reads earlier thinking only as `<think>` in the content.
    pub(super) fn inline_thinking(self) -> bool {
        matches!(self, Family::Hermes | Family::HermesSeed)
    }
}

/// `arguments` as Qwen3-Coder writes them: one `<parameter=KEY>` block each.
pub(super) fn xml_parameters(value: &Value) -> String {
    let mut out = String::new();
    for (key, value) in value.as_object().into_iter().flatten() {
        let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string);
        out.push_str(&format!("<parameter={key}>\n{text}\n</parameter>\n"));
    }
    out
}

/// `arguments` as Gemma writes them: keys bare and sorted, text between
/// `<|"|>` marks.
pub(super) fn gemma_arguments(value: &Value) -> String {
    match value {
        Value::String(text) => format!("<|\"|>{text}<|\"|>"),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(gemma_arguments).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(key, _)| key.to_lowercase());
            let fields: Vec<String> = fields
                .into_iter()
                .map(|(key, value)| format!("{key}:{}", gemma_arguments(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        other => other.to_string(),
    }
}

/// `arguments` as Muse writes them: one `<atem:parameter>` line each.
pub(super) fn atem_parameters(value: &Value) -> String {
    let mut out = String::new();
    for (key, value) in value.as_object().into_iter().flatten() {
        let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string);
        out.push_str(&format!(
            "<atem:parameter name=\"{}\">{text}</atem:parameter>\n",
            xml_attribute(key)
        ));
    }
    out
}

pub(super) fn xml_attribute(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_has_its_own_row() {
        for family in [
            Family::Harmony,
            Family::Muse,
            Family::Gemma4,
            Family::Gemma,
            Family::Qwen,
            Family::QwenXml,
            Family::Qwen4,
            Family::Nemotron,
            Family::Nanbeige,
            Family::Hermes,
            Family::HermesSeed,
            Family::Mistral,
            Family::Llama,
        ] {
            assert_eq!(family.spec().family, family);
        }
        assert_eq!(FAMILIES.len(), 13);
    }

    #[test]
    fn a_template_or_a_name_finds_the_family() {
        for (template, model, family) in [
            ("{{ '<|channel|>' }}", "local", Some(Family::Harmony)),
            ("", "gpt-oss-20b", Some(Family::Harmony)),
            ("<|im_start|>", "gemma-4", Some(Family::Qwen)),
            ("", "Qwen5-9B", Some(Family::Qwen)),
            ("", "Hermes-3-Llama-3.1-8B", Some(Family::Qwen)),
            ("", "gemma-4-e4b", Some(Family::Gemma4)),
            ("", "functiongemma-270m", Some(Family::Gemma)),
            ("[SYSTEM_PROMPT]", "local", Some(Family::Mistral)),
            ("<|start_header_id|>", "local", Some(Family::Llama)),
            ("<|im_start|><function=", "local", Some(Family::QwenXml)),
            (
                "<|im_start|>tool\\n<function=",
                "local",
                Some(Family::Qwen4),
            ),
            (
                "<|im_start|>truncate_history_thinking<function=",
                "local",
                Some(Family::Nemotron),
            ),
            (
                "<|im_start|>tool_call_format<function=",
                "local",
                Some(Family::Nanbeige),
            ),
            ("<|im_start|>keep_cots", "local", Some(Family::Hermes)),
            (
                "<|start_header_id|>keep_cots",
                "local",
                Some(Family::HermesSeed),
            ),
            ("", "Nanbeige4.3-33B", Some(Family::Nanbeige)),
            ("{{ messages }}", "local", None),
        ] {
            assert_eq!(Family::known(template, model), family, "{template} {model}");
        }
    }

    /// A catalog model that lands on no row would be read by guesswork.
    #[test]
    fn every_catalog_chat_model_has_a_family() {
        let chat: Vec<_> = nyx_core::local_setup::local_models()
            .iter()
            .filter(|m| m.is_chat())
            .collect();
        assert!(chat.len() >= 10, "{}", chat.len());
        for model in chat {
            let family = Family::known("", model.id);
            let expected = match model.id {
                id if id.starts_with("qwen4") => Family::Qwen4,
                id if id.starts_with("qwen3-coder") || id.starts_with("qwen3.") => Family::QwenXml,
                id if id.starts_with("qwen") => Family::Qwen,
                id if id.starts_with("nvidia-nemotron") => Family::Nemotron,
                id if id.starts_with("nanbeige") => Family::Nanbeige,
                id if id.starts_with("hermes-4.3") => Family::HermesSeed,
                id if id.contains("hermes4") => Family::Hermes,
                id if id.starts_with("gemma-4") => Family::Gemma4,
                id if id.starts_with("muse") => Family::Muse,
                id if id.contains("stral") => Family::Mistral,
                id => panic!("no family is expected for {id}: add a row"),
            };
            assert_eq!(family, Some(expected), "{}", model.id);
        }
    }
}
