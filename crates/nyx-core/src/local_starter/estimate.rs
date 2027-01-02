//! A capability record for a GGUF the user added, worked out from what its
//! header says: architecture, size, context and chat template.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use crate::gguf;
use crate::local_facts::routing::{
    self, Domain, EditStyle, ExecutionProfile, Quirk, Sampling, Skill, ThinkMode, ThinkingControl,
    ToolSyntax,
};
use crate::local_facts::ToolStanding;
use crate::local_skills::record::{generic_profile, CapabilityRecord, Measured, Origin};

const MAX_KEYS: u64 = 100_000;
const MAX_TENSORS: u64 = 1_000_000;
const MAX_STRING: u64 = 4 * 1024 * 1024;
/// The most header bytes read from one file.
const MAX_HEADER: u64 = 256 * 1024 * 1024;
/// The highest score an estimate alone reaches.
const ESTIMATE_CAP: f64 = 82.0;

/// What a GGUF header says about the model in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Header {
    pub arch: String,
    /// `general.name`, `general.basename` and the base model's name.
    pub names: Vec<String>,
    pub size_label: Option<String>,
    pub context: u64,
    pub experts: u64,
    pub experts_used: u64,
    /// Parameters counted from the tensor table.
    pub params: u64,
    pub expert_params: u64,
    pub template: String,
    pub sampling: Sampling,
    pub vision: bool,
    pub bytes: u64,
}

impl Header {
    /// Every name the header gives, joined.
    pub fn header_name(&self) -> String {
        self.names.join(" ")
    }

    /// Billions of parameters: the stated size, else the counted tensors,
    /// else a guess from the file size.
    pub fn params_b(&self, file_name: &str) -> f64 {
        let stated = self
            .size_label
            .as_deref()
            .filter(|l| !l.to_ascii_lowercase().contains('x'))
            .and_then(size_of);
        let named = || {
            self.names
                .iter()
                .map(String::as_str)
                .chain([file_name])
                .find_map(crate::local_model_news::params_b)
        };
        // A tiny tensor table says nothing about a real model.
        let counted = (self.params >= 100_000_000).then_some(self.params as f64 / 1e9);
        stated
            .or_else(named)
            .or(counted)
            .unwrap_or_else(|| (self.bytes as f64 / 6.0e8).max(0.1))
    }

    /// Billions of parameters used per token.
    fn active_b(&self, total: f64, file_name: &str) -> f64 {
        let stated = self
            .size_label
            .iter()
            .chain(&self.names)
            .map(String::as_str)
            .chain([file_name])
            .find_map(active_of);
        if let Some(a) = stated {
            return a.min(total);
        }
        if self.experts > 1 && self.experts_used > 0 {
            let share = self.experts_used as f64 / self.experts as f64;
            let routed = if self.params > 0 && self.expert_params > 0 {
                self.expert_params as f64 / self.params as f64
            } else {
                0.9
            };
            return total * ((1.0 - routed) + routed * share.min(1.0));
        }
        total
    }
}

/// `27B`, `500M` or `1T` in billions.
fn size_of(label: &str) -> Option<f64> {
    let first = label.split(['-', ' ', '_']).next()?.to_ascii_lowercase();
    let (num, scale) = match first.chars().last()? {
        'b' => (&first[..first.len() - 1], 1.0),
        'm' => (&first[..first.len() - 1], 0.001),
        't' => (&first[..first.len() - 1], 1000.0),
        _ => return None,
    };
    num.parse::<f64>()
        .ok()
        .map(|n| n * scale)
        .filter(|n| n.is_finite() && *n > 0.0 && *n < 5_000.0)
}

/// The `A3B` part of `30B-A3B`.
fn active_of(name: &str) -> Option<f64> {
    name.split(['-', ' ', '_'])
        .filter_map(|p| p.strip_prefix(['a', 'A']))
        .filter(|p| p.ends_with(['b', 'B']))
        .find_map(size_of)
}

struct Reader<R>(R);

type Res<T> = Result<T, String>;

impl<R: Read> Reader<R> {
    fn take<const N: usize>(&mut self) -> Res<[u8; N]> {
        let mut b = [0u8; N];
        self.0.read_exact(&mut b).map_err(|e| e.to_string())?;
        Ok(b)
    }
    fn u32(&mut self) -> Res<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Res<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn skip(&mut self, n: u64) -> Res<()> {
        let done = std::io::copy(&mut (&mut self.0).take(n), &mut std::io::sink())
            .map_err(|e| e.to_string())?;
        if done == n {
            Ok(())
        } else {
            Err("the header ends early".into())
        }
    }
    fn text(&mut self) -> Res<String> {
        let n = self.u64()?;
        if n > MAX_STRING {
            return Err("a header string is too long".into());
        }
        let mut b = Vec::new();
        (&mut self.0)
            .take(n)
            .read_to_end(&mut b)
            .map_err(|e| e.to_string())?;
        if b.len() as u64 != n {
            return Err("the header ends early".into());
        }
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    /// A number of type `t`; other values are skipped.
    fn number(&mut self, t: u32) -> Res<Option<f64>> {
        Ok(Some(match t {
            0 | 1 | 7 => f64::from(self.take::<1>()?[0]),
            2 | 3 => f64::from(u16::from_le_bytes(self.take()?)),
            4 => f64::from(self.u32()?),
            5 => f64::from(i32::from_le_bytes(self.take()?)),
            6 => f64::from(f32::from_le_bytes(self.take()?)),
            10 => self.u64()? as f64,
            11 => i64::from_le_bytes(self.take()?) as f64,
            12 => f64::from_le_bytes(self.take()?),
            8 => {
                let n = self.u64()?;
                self.skip(n)?;
                return Ok(None);
            }
            9 => {
                let inner = self.u32()?;
                let n = self.u64()?;
                let width = match inner {
                    0 | 1 | 7 => 1,
                    2 | 3 => 2,
                    4..=6 => 4,
                    10..=12 => 8,
                    8 => {
                        for _ in 0..n {
                            let len = self.u64()?;
                            self.skip(len)?;
                        }
                        return Ok(None);
                    }
                    _ => return Err("unsupported header array".into()),
                };
                self.skip(n.checked_mul(width).ok_or("a header array is too long")?)?;
                return Ok(None);
            }
            _ => return Err(format!("unknown header value type {t}")),
        }))
    }
}

fn wanted(key: &str) -> bool {
    matches!(
        key,
        "general.architecture"
            | "general.name"
            | "general.basename"
            | "general.base_model.0.name"
            | "general.size_label"
    ) || key.starts_with("tokenizer.chat_template")
}

/// Read the header of one GGUF v2 or v3 stream.
pub fn parse_header(r: impl Read) -> Res<Header> {
    let mut r = Reader(r.take(MAX_HEADER));
    if &r.take::<4>()? != b"GGUF" {
        return Err("not a GGUF file".into());
    }
    if !matches!(r.u32()?, 2 | 3) {
        return Err("unsupported GGUF version".into());
    }
    let tensors = r.u64()?;
    let keys = r.u64()?;
    if tensors > MAX_TENSORS || keys > MAX_KEYS {
        return Err("the header is too large".into());
    }
    let mut h = Header::default();
    let mut numbers = BTreeMap::new();
    for _ in 0..keys {
        let key = r.text()?;
        let t = r.u32()?;
        if t == 8 && wanted(&key) {
            let v = r.text()?;
            match key.as_str() {
                "general.architecture" => h.arch = v,
                "general.size_label" => h.size_label = Some(v),
                k if k.starts_with("tokenizer.") => {
                    h.template.push_str(&v);
                    h.template.push('\n');
                }
                _ => h.names.push(v),
            }
            continue;
        }
        if let Some(n) = r.number(t)?.filter(|n| n.is_finite()) {
            numbers.insert(key, n);
        }
    }
    let int = |suffix: &str| {
        numbers
            .get(&format!("{}.{suffix}", h.arch))
            .map_or(0, |n| n.max(0.0) as u64)
    };
    h.context = int("context_length");
    h.experts = int("expert_count");
    h.experts_used = int("expert_used_count");
    h.vision = numbers
        .iter()
        .any(|(k, v)| k.ends_with(".vision.block_count") && *v > 0.0);
    let sample = |k: &str| numbers.get(&format!("general.sampling.{k}")).copied();
    let float = |k: &str| sample(k).map(|v| ((v * 1000.0).round() / 1000.0) as f32);
    h.sampling = Sampling {
        temperature: float("temp"),
        top_p: float("top_p"),
        top_k: sample("top_k").filter(|v| *v > 0.0).map(|v| v as u32),
        min_p: float("min_p"),
        repeat_penalty: float("penalty_repeat"),
        presence_penalty: None,
    };
    for _ in 0..tensors {
        let name = r.text()?;
        let dims = r.u32()?;
        if dims > 8 {
            return Err("a tensor has too many dimensions".into());
        }
        let mut n = 1u64;
        for _ in 0..dims {
            n = n.saturating_mul(r.u64()?);
        }
        r.skip(12)?;
        h.params = h.params.saturating_add(n);
        if name.contains("_exps") {
            h.expert_params = h.expert_params.saturating_add(n);
        }
    }
    Ok(h)
}

/// [`parse_header`] of the model at `path`, with every shard counted.
pub fn read_header(path: &Path) -> Res<Header> {
    let open = |p: &Path| -> Res<Header> {
        let f = File::open(p).map_err(|e| e.to_string())?;
        parse_header(BufReader::new(f))
    };
    let mut h = open(path)?;
    for shard in gguf::existing_shards(path) {
        if shard != path
            && let Ok(more) = open(&shard)
        {
            h.params = h.params.saturating_add(more.params);
            h.expert_params = h.expert_params.saturating_add(more.expert_params);
        }
    }
    h.bytes = gguf::model_bytes(path);
    Ok(h)
}

/// The words of a template's `{% … %}` and `{{ … }}` code, without quoted
/// text or member names.
fn template_code(template: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        let close = match rest.chars().next() {
            Some('%') => "%}",
            Some('{') => "}}",
            _ => continue,
        };
        let Some(end) = rest.find(close) else { break };
        let mut word = String::new();
        let mut quote = None;
        let mut member = false;
        for c in rest[1..end].chars().chain([' ']) {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c.is_ascii_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                if !word.is_empty() && !member {
                    words.push(std::mem::take(&mut word));
                }
                word.clear();
                member = c == '.';
                if c == '\'' || c == '"' {
                    quote = Some(c);
                }
            }
        }
        rest = &rest[end + 2..];
    }
    words
}

fn template_switch(template: &str) -> Option<&'static str> {
    let words = template_code(template);
    let at = |i: usize| words.get(i).map_or("", String::as_str);
    if words.iter().any(|w| w == "enable_thinking") {
        return Some("enable_thinking");
    }
    (0..words.len())
        .any(|i| {
            at(i) == "thinking"
                && (i
                    .checked_sub(1)
                    .is_some_and(|p| matches!(at(p), "if" | "elif" | "not" | "and" | "or"))
                    || at(i + 1) == "is")
        })
        .then_some("thinking")
}

/// The thinking control a chat template offers.
pub fn template_thinking(template: &str) -> ThinkingControl {
    let has = |s: &str| template.contains(s);
    let levels: Vec<String> = if has("reasoning_effort") {
        ["low", "medium", "high", "xhigh"]
            .into_iter()
            .filter(|l| has(&format!("'{l}'")) || has(&format!("\"{l}\"")))
            .map(String::from)
            .collect()
    } else {
        Vec::new()
    };
    if let Some(flag) = template_switch(template) {
        let off = [
            format!("{flag} is true"),
            format!("{flag} | default(false)"),
            format!("{flag} | default(False)"),
            format!("{flag} = false"),
            format!("{flag} = False"),
            format!("{flag} is defined else False"),
            format!("{flag} is defined else false"),
        ]
        .iter()
        .any(|p| has(p))
            || (has(&format!("{flag} is defined and {flag}")) && !has(&format!("{flag} is false")));
        return ThinkingControl {
            mode: ThinkMode::Switch,
            switch: Some(flag.into()),
            default_on: !off,
            levels,
            ..ThinkingControl::default()
        };
    }
    if !levels.is_empty() {
        return ThinkingControl {
            mode: ThinkMode::Levels,
            default_on: true,
            levels,
            ..ThinkingControl::default()
        };
    }
    let thinks = has("<think>") || has("</think>") || has("[THINK]");
    ThinkingControl {
        mode: if thinks {
            ThinkMode::Always
        } else {
            ThinkMode::None
        },
        default_on: thinks,
        ..ThinkingControl::default()
    }
}

/// The tool-call syntax a chat template writes.
pub fn template_syntax(template: &str) -> ToolSyntax {
    let has = |s: &str| template.contains(s);
    if !has("tools") {
        ToolSyntax::None
    } else if has("<atem:invoke") {
        ToolSyntax::Muse
    } else if has("<|tool_call>") {
        ToolSyntax::Gemma
    } else if has("[TOOL_CALLS]") {
        ToolSyntax::Mistral
    } else if has("<|channel|>") {
        ToolSyntax::Harmony
    } else if has("<function=") {
        ToolSyntax::XmlTags
    } else if has("<tool_call>") {
        ToolSyntax::JsonTags
    } else {
        ToolSyntax::Json
    }
}

/// How the model in `h` is run: its family's profile, corrected by what its
/// own template and header say.
fn execution(h: &Header) -> ExecutionProfile {
    let facts = routing::current();
    let known = facts
        .arch(&h.arch)
        .and_then(|a| a.profile_for(&h.header_name()))
        .and_then(|p| facts.profile(p))
        .cloned();
    let is_known = known.is_some();
    let mut p = known.unwrap_or_else(|| {
        generic_profile(if h.arch.is_empty() {
            "generic"
        } else {
            &h.arch
        })
    });
    if !h.template.trim().is_empty() {
        let thinking = template_thinking(&h.template);
        if thinking.mode != p.thinking.mode || thinking.switch != p.thinking.switch {
            p.thinking = thinking;
            if !is_known && p.thinking.thinks() {
                p.output_tokens = 16_384;
            }
        }
        let syntax = template_syntax(&h.template);
        if syntax != p.tool_syntax && !(is_known && syntax == ToolSyntax::Json) {
            p.tool_syntax = syntax;
            p.supported_tools = if syntax == ToolSyntax::None {
                Vec::new()
            } else {
                vec!["function_calling".into()]
            };
        }
        if syntax == ToolSyntax::XmlTags && !p.quirks.contains(&Quirk::MultilineArguments) {
            p.quirks.push(Quirk::MultilineArguments);
        }
    }
    let own = (h.sampling != Sampling::default()).then_some(h.sampling);
    let fallback = own.or(p.sampling.thinking).or(p.sampling.non_thinking);
    let fallback = fallback.or(Some(Sampling {
        temperature: Some(0.7),
        top_p: Some(0.95),
        ..Sampling::default()
    }));
    if p.thinking.thinks() {
        p.sampling.thinking = p.sampling.thinking.or(fallback);
    } else {
        p.sampling.thinking = None;
        p.sampling.thinking_code = None;
    }
    if p.thinking.can_turn_off() {
        p.sampling.non_thinking = p.sampling.non_thinking.or(fallback);
    } else {
        p.sampling.non_thinking = None;
    }
    p
}

fn score(v: f64) -> Skill {
    Skill::estimated(v.round().clamp(5.0, ESTIMATE_CAP) as u8)
}

/// The tool standing the model's architecture is known for.
pub fn standing(h: &Header, build: Option<u32>) -> Option<ToolStanding> {
    routing::current()
        .arch(&h.arch)?
        .standing(&h.header_name(), build)
}

/// An estimated record for the model in `h`, saved as `file_name`.
pub fn estimate(id: &str, file_name: &str, h: &Header, build: Option<u32>) -> CapabilityRecord {
    let facts = routing::current();
    let arch = facts.arch(&h.arch);
    let mut execution = execution(h);
    let total = h.params_b(file_name);
    // A mixture of experts sits between its active and total size.
    let effective = total.powf(0.7) * h.active_b(total, file_name).powf(0.3);
    let bonus = arch.map_or(0.0, |a| f64::from(a.bonus_for(&h.header_name())));
    let base = 34.0 + 7.0 * effective.max(0.1).log2() + bonus;

    let name: String = format!("{} {file_name}", h.header_name())
        .to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let coder = ["coder", "devstral", "codestral", "codellama", "codegemma"]
        .iter()
        .any(|w| name.contains(w));
    let thinks = execution.thinking.thinks();
    let tools = execution.tool_syntax != ToolSyntax::None;
    let pick = |yes: bool, a: f64, b: f64| if yes { a } else { b };
    let context = match h.context {
        c if c >= 262_144 => 6.0,
        c if c >= 131_072 => 2.0,
        c if c >= 65_536 => -2.0,
        c if c >= 32_768 => -6.0,
        _ => -14.0,
    };
    let skills: BTreeMap<Domain, Skill> = [
        (Domain::Chat, base + pick(coder, -8.0, 2.0)),
        (Domain::Writing, base + pick(coder, -12.0, 0.0)),
        (Domain::Agentic, base + pick(tools, -2.0, -20.0)),
        (Domain::Code, base + pick(coder, 10.0, -4.0)),
        (Domain::Reasoning, base + pick(thinks, 4.0, -6.0)),
        (Domain::LongContext, base + context),
    ]
    .into_iter()
    .map(|(d, v)| (d, score(v)))
    .collect();
    if skills[&Domain::Code].score >= 75 && execution.quirks.contains(&Quirk::MultilineArguments) {
        execution.edit_format = EditStyle::Hashline;
    }
    let reliability = if tools {
        (66.0 + 3.0 * effective.max(0.1).log2() + bonus / 2.0).clamp(50.0, 88.0)
    } else {
        40.0
    };
    CapabilityRecord {
        id: id.to_string(),
        name: h.names.first().cloned().unwrap_or_else(|| file_name.into()),
        origin: Origin::Added,
        arch: (!h.arch.is_empty()).then(|| h.arch.clone()),
        skills,
        tool_reliability: Skill::estimated(reliability.round() as u8),
        tool_standing: standing(h, build).unwrap_or(ToolStanding::NotDefault),
        engine_issues: arch.map(|a| a.engine_issues.clone()).unwrap_or_default(),
        vision: h.vision,
        max_context: h.context,
        usable_context: h.context,
        execution,
        measured: Measured::default(),
        expected_tok_s: None,
    }
}

#[cfg(test)]
#[path = "estimate_tests.rs"]
mod tests;
