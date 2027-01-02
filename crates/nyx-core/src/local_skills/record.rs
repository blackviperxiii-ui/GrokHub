//! One capability record per local model: what it can do in each domain,
//! how it is run, and how fast it is on this machine.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::local_facts::routing::{
    self, Domain, EditStyle, ExecutionProfile, Level, ModelFacts, RoutingFacts, Skill, SkillSource,
    Thresholds, ToolSyntax,
};
use crate::local_facts::{EngineIssue, ToolStanding};
use crate::local_setup::{self, LocalModel};

/// Where a record's facts come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A row of the local catalog.
    Catalog,
    /// An id outside the catalog that the routing facts describe.
    Listed,
    /// A GGUF the user added, read from its header.
    Added,
}

/// Speeds measured on this machine. Each is positive and finite when set.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measured {
    pub decode_tok_s: Option<f64>,
    pub prefill_tok_s: Option<f64>,
    pub load_ms: Option<u64>,
}

/// A usable speed: finite and above zero.
pub fn valid_speed(v: Option<f64>) -> Option<f64> {
    v.filter(|n| n.is_finite() && *n > 0.0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityRecord {
    pub id: String,
    pub name: String,
    pub origin: Origin,
    /// The GGUF architecture, when known.
    pub arch: Option<String>,
    pub skills: BTreeMap<Domain, Skill>,
    pub tool_reliability: Skill,
    pub tool_standing: ToolStanding,
    pub engine_issues: Vec<EngineIssue>,
    /// It can read pictures here.
    pub vision: bool,
    /// The context it was trained for.
    pub max_context: u64,
    /// The context it gets on this machine; 0 when it can't fit.
    pub usable_context: u64,
    /// Family, thinking control, sampling and the rest of how it is run.
    pub execution: ExecutionProfile,
    pub measured: Measured,
    /// The catalog's estimate of decode speed on this kind of machine.
    pub expected_tok_s: Option<f64>,
}

impl CapabilityRecord {
    pub fn skill(&self, domain: Domain) -> u8 {
        self.skills.get(&domain).map_or(0, |s| s.score)
    }

    pub fn family(&self) -> &str {
        &self.execution.family
    }

    /// Whether tool calls are safe to rely on.
    pub fn calls_tools(&self, t: &Thresholds) -> bool {
        self.tool_standing != ToolStanding::Held
            && self.tool_reliability.score >= t.tool_reliability
    }

    /// Whether it meets what a turn of `level` in `domain` needs.
    pub fn qualifies(
        &self,
        domain: Domain,
        level: Level,
        needs_tools: bool,
        t: &Thresholds,
    ) -> bool {
        self.skill(domain) >= t.required(level) && (!needs_tools || self.calls_tools(t))
    }

    /// Measured decode speed, else the estimate.
    pub fn speed(&self) -> Option<f64> {
        valid_speed(self.measured.decode_tok_s).or(valid_speed(self.expected_tok_s))
    }
}

/// `records` strongest first in `domain`. Among those tied with the
/// strongest left, the faster goes first; equal speeds keep id order.
pub fn ranked<'a>(
    records: &'a [CapabilityRecord],
    domain: Domain,
    t: &Thresholds,
) -> Vec<&'a CapabilityRecord> {
    let mut left: Vec<&CapabilityRecord> = records.iter().collect();
    left.sort_by(|a, b| {
        b.skill(domain)
            .cmp(&a.skill(domain))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut out = Vec::with_capacity(left.len());
    while let Some(top) = left.first().map(|r| r.skill(domain)) {
        let mut best = 0;
        for (i, r) in left.iter().enumerate().skip(1) {
            if !t.tied(top, r.skill(domain)) {
                break;
            }
            if faster(r, left[best]) {
                best = i;
            }
        }
        out.push(left.remove(best));
    }
    out
}

/// `a` is faster than `b`: by measurement when both have one, else by
/// estimate. A measured speed is never weighed against an estimate.
fn faster(a: &CapabilityRecord, b: &CapabilityRecord) -> bool {
    let pair = match (
        valid_speed(a.measured.decode_tok_s),
        valid_speed(b.measured.decode_tok_s),
    ) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => valid_speed(a.expected_tok_s).zip(valid_speed(b.expected_tok_s)),
    };
    pair.is_some_and(|(x, y)| x.total_cmp(&y) == Ordering::Greater)
}

/// The kind of memory a model runs in, for the catalog's speed estimate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Memory {
    #[default]
    Gpu,
    Unified,
    Cpu,
}

fn expected(m: &LocalModel, memory: Memory) -> Option<f64> {
    let order = match memory {
        Memory::Gpu => [m.tok_s.gpu, m.tok_s.unified, m.tok_s.cpu],
        Memory::Unified => [m.tok_s.unified, m.tok_s.gpu, m.tok_s.cpu],
        Memory::Cpu => [m.tok_s.cpu, 0, 0],
    };
    order.into_iter().find(|&v| v > 0).map(f64::from)
}

/// The profile of a model no family is known for.
pub fn generic_profile(family: &str) -> ExecutionProfile {
    ExecutionProfile {
        family: family.to_string(),
        output_tokens: 8_192,
        edit_format: EditStyle::SearchReplace,
        ..ExecutionProfile::default()
    }
}

fn execution_of(facts: &RoutingFacts, row: Option<&ModelFacts>) -> Option<ExecutionProfile> {
    let row = row?;
    let mut profile = facts.profile(row.profile.as_deref()?)?.clone();
    if !row.supported_tools.is_empty() {
        profile.supported_tools = row.supported_tools.clone();
    }
    Some(profile)
}

/// The record of catalog row `m`. A row the routing facts don't cover (one
/// a newer catalog added) is estimated from its catalog scores.
pub fn for_catalog(m: &LocalModel, build: Option<u32>, memory: Memory) -> CapabilityRecord {
    let facts = routing::current();
    let row = facts.model(m.id);
    let old = super::resolved(m);
    let guess = |d: Domain| match d {
        Domain::Chat => old.chat,
        Domain::Writing => old.write,
        Domain::Agentic => old.code.min(old.reason),
        Domain::Code => old.code,
        Domain::Reasoning => old.reason,
        Domain::LongContext => old.long,
    };
    let skills = Domain::ALL
        .into_iter()
        .map(|d| {
            let s = row
                .and_then(|r| r.skills.get(&d).copied())
                .unwrap_or(Skill::estimated(guess(d)));
            (d, s)
        })
        .collect();
    let catalog = local_setup::facts(m.id);
    let execution = execution_of(facts, row).unwrap_or_else(|| {
        let mut p = generic_profile(m.vocab.unwrap_or("generic"));
        if m.tools() {
            p.tool_syntax = ToolSyntax::JsonTags;
            p.supported_tools = vec!["function_calling".into()];
        }
        p
    });
    let tools = row
        .and_then(|r| r.tool_reliability)
        .or(m.tool_reliability)
        .unwrap_or(if m.tools() { 75 } else { 40 });
    let usable = u64::from(m.ctx_default);
    CapabilityRecord {
        id: m.id.to_string(),
        name: m.name.to_string(),
        origin: Origin::Catalog,
        arch: row.and_then(|r| r.arch.clone()),
        skills,
        tool_reliability: Skill::estimated(tools),
        tool_standing: catalog.map_or(ToolStanding::NotDefault, |f| f.tool_standing(build)),
        engine_issues: catalog.map(|f| f.engine_issues.clone()).unwrap_or_default(),
        vision: m.projector.is_some(),
        max_context: m.profile.ctx_max.map_or(usable, u64::from).max(usable),
        usable_context: usable,
        execution,
        measured: Measured::default(),
        expected_tok_s: expected(m, memory),
    }
}

/// The record of an id outside the catalog that the routing facts score.
pub fn for_listed(id: &str, build: Option<u32>) -> Option<CapabilityRecord> {
    let facts = routing::current();
    let row = facts.model(id).filter(|r| !r.skills.is_empty())?;
    let mut execution =
        execution_of(facts, Some(row)).unwrap_or_else(|| generic_profile("generic"));
    if !row.supported_tools.is_empty() {
        execution.supported_tools = row.supported_tools.clone();
    }
    Some(CapabilityRecord {
        id: id.to_string(),
        name: id.to_string(),
        origin: Origin::Listed,
        arch: row.arch.clone(),
        skills: row.skills.clone(),
        tool_reliability: Skill {
            score: row.tool_reliability.unwrap_or(0),
            source: SkillSource::Estimated,
        },
        tool_standing: row.standing(build).unwrap_or(ToolStanding::NotDefault),
        engine_issues: row.engine_issues.clone(),
        vision: false,
        max_context: 0,
        usable_context: 0,
        execution,
        measured: Measured::default(),
        expected_tok_s: None,
    })
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
