//! `data/local_routing_capabilities.json`: what the router knows about a
//! model beyond the catalog. Per-domain skills, how each family is run, tool
//! standing for ids outside the catalog and per GGUF architecture, and
//! fallback facts for cloud models. Ids match exactly (or by a listed alias).

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{EngineIssue, Facts, ToolStanding};

const BUNDLED: &str = include_str!("../../data/local_routing_capabilities.json");
const SCHEMA: u32 = 1;

/// What a turn asks of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Chat,
    Writing,
    /// Tools on the computer, the web or connectors.
    Agentic,
    Code,
    Reasoning,
    LongContext,
}

impl Domain {
    pub const ALL: [Domain; 6] = [
        Domain::Chat,
        Domain::Writing,
        Domain::Agentic,
        Domain::Code,
        Domain::Reasoning,
        Domain::LongContext,
    ];
}

/// How hard a turn is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Light,
    Standard,
    Heavy,
    Extreme,
}

/// Where a score comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    Measured,
    Published,
    Estimated,
}

/// One score, 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub score: u8,
    pub source: SkillSource,
}

impl Skill {
    pub const fn estimated(score: u8) -> Self {
        Skill {
            score,
            source: SkillSource::Estimated,
        }
    }
}

/// The skill each level needs, and the rules around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Thresholds {
    pub light: u8,
    pub standard: u8,
    pub heavy: u8,
    pub extreme: u8,
    /// The tool reliability a turn with tools needs.
    pub tool_reliability: u8,
    /// Scores this close are a tie, which the faster model wins.
    pub tie_points: u8,
    /// Extreme work skips local models when the best one misses `extreme`
    /// by more than this. The default draws the line at `standard`.
    pub beyond_gap: u8,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            light: 40,
            standard: 60,
            heavy: 75,
            extreme: 85,
            tool_reliability: 75,
            tie_points: 3,
            beyond_gap: 25,
        }
    }
}

impl Thresholds {
    pub const fn required(&self, level: Level) -> u8 {
        match level {
            Level::Light => self.light,
            Level::Standard => self.standard,
            Level::Heavy => self.heavy,
            Level::Extreme => self.extreme,
        }
    }

    pub fn tied(&self, a: u8, b: u8) -> bool {
        a.abs_diff(b) <= self.tie_points
    }
}

/// Sampling values a model card recommends. Unset ones stay the engine's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sampling {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub repeat_penalty: Option<f32>,
    pub presence_penalty: Option<f32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SamplingSet {
    pub thinking: Option<Sampling>,
    /// Thinking on code and agentic turns, where the card sets it apart.
    pub thinking_code: Option<Sampling>,
    pub non_thinking: Option<Sampling>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkMode {
    /// Never thinks.
    #[default]
    None,
    /// Always thinks, with no control.
    Always,
    /// A template flag turns thinking on and off.
    Switch,
    /// Thinks at one of several `reasoning_effort` levels and can't stop.
    Levels,
}

/// The template flag that keeps earlier reasoning in the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeepThinking {
    pub kwarg: String,
    pub value: bool,
}

/// How a request controls a model's thinking.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThinkingControl {
    pub mode: ThinkMode,
    /// The `chat_template_kwargs` flag of [`ThinkMode::Switch`].
    pub switch: Option<String>,
    /// Whether the template thinks when the flag is left out.
    pub default_on: bool,
    /// `reasoning_effort` levels, lowest first.
    pub levels: Vec<String>,
    pub default_level: Option<String>,
    pub keep_thinking: Option<KeepThinking>,
}

impl ThinkingControl {
    pub fn thinks(&self) -> bool {
        self.mode != ThinkMode::None
    }

    pub fn can_turn_off(&self) -> bool {
        matches!(self.mode, ThinkMode::None | ThinkMode::Switch)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSyntax {
    /// `<tool_call>{"name": …, "arguments": …}</tool_call>`
    JsonTags,
    /// `<tool_call><function=NAME><parameter=KEY>…`
    XmlTags,
    Gemma,
    Muse,
    Mistral,
    Harmony,
    /// A bare JSON object.
    Json,
    /// The template renders no tools.
    #[default]
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemPrompt {
    /// The template takes a system message as written.
    #[default]
    Native,
    /// A system message replaces the prompt that turns thinking on.
    ReplacesThinkingPrompt,
    /// The model expects the vendor's own prompt ahead of ours.
    AppendToVendor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quirk {
    /// String arguments span lines unescaped.
    MultilineArguments,
    /// The template wants tool arguments as an object.
    ArgumentsAsObject,
    /// A tool result needs its tool's name.
    ToolResultNeedsName,
    /// A system message anywhere but first is an error.
    SystemFirstOnly,
    AlternatingRoles,
    DeveloperRole,
    /// A user message after tool results counts as a new question and drops
    /// the reasoning before it.
    TrailingUserIsNewQuery,
    /// The switch and a level sent together can be refused.
    EffortConflictsWithSwitch,
    /// The model's turn stays open after tool calls.
    OpenTurnAfterCalls,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditStyle {
    Hashline,
    #[default]
    SearchReplace,
    ApplyPatch,
    Write,
}

/// How one family of models is run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutionProfile {
    pub family: String,
    /// The model card the values come from.
    pub source: String,
    pub thinking: ThinkingControl,
    pub sampling: SamplingSet,
    /// The reply length the card recommends, thinking included.
    pub output_tokens: u32,
    pub tool_syntax: ToolSyntax,
    pub supported_tools: Vec<String>,
    pub system_prompt: SystemPrompt,
    pub quirks: Vec<Quirk>,
    pub edit_format: EditStyle,
}

/// Facts for one exact local id.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelFacts {
    pub aliases: Vec<String>,
    /// A key of [`RoutingFacts::profile`].
    pub profile: Option<String>,
    /// The GGUF `general.architecture`.
    pub arch: Option<String>,
    pub skills: BTreeMap<Domain, Skill>,
    pub tool_reliability: Option<u8>,
    /// Where published scores come from, when not the profile's card.
    pub benchmarks: Option<String>,
    pub tool_standing: Option<ToolStanding>,
    pub engine_issues: Vec<EngineIssue>,
    pub supported_tools: Vec<String>,
}

fn standing_of(
    fixed: Option<ToolStanding>,
    issues: &[EngineIssue],
    build: Option<u32>,
) -> Option<ToolStanding> {
    if fixed.is_none() && issues.is_empty() {
        return None;
    }
    let bugs = Facts {
        engine_issues: issues.to_vec(),
        ..Facts::default()
    }
    .tool_standing(build);
    Some(fixed.map_or(bugs, |f| f.min(bugs)))
}

impl ModelFacts {
    /// The standing recorded for llama.cpp `build`, when any is.
    pub fn standing(&self, build: Option<u32>) -> Option<ToolStanding> {
        standing_of(self.tool_standing, &self.engine_issues, build)
    }
}

/// A family inside a shared architecture, found by a word in the name the
/// GGUF header carries.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArchMatch {
    pub name: String,
    pub profile: String,
    pub skill_bonus: Option<i8>,
    pub tool_standing: Option<ToolStanding>,
}

/// What is known of every model built on one GGUF architecture.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArchFacts {
    pub profile: Option<String>,
    /// Points a model of this generation sits above the size estimate.
    pub skill_bonus: i8,
    pub tool_standing: Option<ToolStanding>,
    pub engine_issues: Vec<EngineIssue>,
    #[serde(rename = "match")]
    pub matches: Vec<ArchMatch>,
}

impl ArchFacts {
    fn family(&self, header_name: &str) -> Option<&ArchMatch> {
        let low = header_name.to_ascii_lowercase();
        self.matches
            .iter()
            .find(|m| !m.name.is_empty() && low.contains(&m.name))
    }

    pub fn profile_for(&self, header_name: &str) -> Option<&str> {
        self.family(header_name)
            .map(|m| m.profile.as_str())
            .or(self.profile.as_deref())
    }

    pub fn bonus_for(&self, header_name: &str) -> i8 {
        self.family(header_name)
            .and_then(|m| m.skill_bonus)
            .unwrap_or(self.skill_bonus)
    }

    pub fn standing(&self, header_name: &str, build: Option<u32>) -> Option<ToolStanding> {
        let fixed = self
            .family(header_name)
            .and_then(|m| m.tool_standing)
            .or(self.tool_standing);
        standing_of(fixed, &self.engine_issues, build)
    }
}

/// Lane scores for a cloud model whose profile has no `lane`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudSeed {
    pub reasoning: Option<u8>,
    pub code: Option<u8>,
    pub long_context: Option<u8>,
    pub tools: Option<u8>,
    pub speed: Option<u8>,
    pub cost_efficiency_floor: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CloudFacts {
    pub aliases: Vec<String>,
    /// Ids that extend this one with `-<suffix>` share the entry.
    pub covers_variants: bool,
    pub seed: Option<CloudSeed>,
    pub multi_agent: bool,
    /// The words a user has to say to ask for this multi-agent model.
    pub named_by: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Doc {
    schema: u32,
    thresholds: Thresholds,
    profiles: BTreeMap<String, ExecutionProfile>,
    models: BTreeMap<String, ModelFacts>,
    legacy: BTreeMap<String, ModelFacts>,
    architectures: BTreeMap<String, ArchFacts>,
    multi_agent_roles: Vec<String>,
    cloud: BTreeMap<String, CloudFacts>,
}

/// The parsed file with its lookup tables.
#[derive(Debug, Default)]
pub struct RoutingFacts {
    doc: Doc,
    local_index: HashMap<String, (bool, String)>,
    cloud_index: HashMap<String, String>,
}

impl RoutingFacts {
    pub fn parse(text: &str) -> Result<Self, String> {
        let doc: Doc = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if doc.schema != SCHEMA {
            return Err(format!("schema {} (this build reads {SCHEMA})", doc.schema));
        }
        let known = |key: &str| {
            if doc.profiles.contains_key(key) {
                Ok(())
            } else {
                Err(format!("unknown profile {key}"))
            }
        };
        let mut local_index = HashMap::new();
        for (legacy, rows) in [(false, &doc.models), (true, &doc.legacy)] {
            for (id, row) in rows {
                if let Some(p) = &row.profile {
                    known(p)?;
                }
                if row.skills.values().any(|s| s.score > 100)
                    || row.tool_reliability.is_some_and(|t| t > 100)
                {
                    return Err(format!("{id}: a score is over 100"));
                }
                for name in std::iter::once(id).chain(&row.aliases) {
                    if local_index
                        .insert(name.to_ascii_lowercase(), (legacy, id.clone()))
                        .is_some()
                    {
                        return Err(format!("{name} is listed twice"));
                    }
                }
            }
        }
        for arch in doc.architectures.values() {
            for p in arch
                .profile
                .iter()
                .chain(arch.matches.iter().map(|m| &m.profile))
            {
                known(p)?;
            }
        }
        let mut cloud_index = HashMap::new();
        for (id, row) in &doc.cloud {
            for name in std::iter::once(id).chain(&row.aliases) {
                if cloud_index
                    .insert(name.to_ascii_lowercase(), id.clone())
                    .is_some()
                {
                    return Err(format!("{name} is listed twice"));
                }
            }
        }
        Ok(RoutingFacts {
            doc,
            local_index,
            cloud_index,
        })
    }

    /// [`Self::parse`], with no facts when the text is missing or broken.
    pub fn parse_or_empty(text: Option<&str>) -> Self {
        text.and_then(|t| Self::parse(t).ok()).unwrap_or_default()
    }

    pub fn thresholds(&self) -> Thresholds {
        self.doc.thresholds
    }

    /// The entry for an exact local id or alias.
    pub fn model(&self, id: &str) -> Option<&ModelFacts> {
        let (legacy, key) = self.local_index.get(&id.trim().to_ascii_lowercase())?;
        let rows = if *legacy {
            &self.doc.legacy
        } else {
            &self.doc.models
        };
        rows.get(key)
    }

    /// Every catalog id the file describes.
    pub fn catalog_ids(&self) -> impl Iterator<Item = &str> {
        self.doc.models.keys().map(String::as_str)
    }

    pub fn profile(&self, key: &str) -> Option<&ExecutionProfile> {
        self.doc.profiles.get(key)
    }

    pub fn profiles(&self) -> impl Iterator<Item = (&str, &ExecutionProfile)> {
        self.doc.profiles.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn arch(&self, arch: &str) -> Option<&ArchFacts> {
        self.doc.architectures.get(arch)
    }

    /// The entry for a cloud id, without its provider prefix.
    pub fn cloud(&self, id: &str) -> Option<&CloudFacts> {
        let id = id.trim();
        let tail = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
        if let Some(key) = self.cloud_index.get(&tail).or_else(|| {
            self.cloud_index
                .get(&crate::model_registry::model_id_stem(&tail))
        }) {
            return self.doc.cloud.get(key);
        }
        let mut head = tail.as_str();
        while let Some((shorter, _)) = head.rsplit_once('-') {
            head = shorter;
            if let Some(row) = self
                .cloud_index
                .get(head)
                .and_then(|key| self.doc.cloud.get(key))
                .filter(|row| row.covers_variants)
            {
                return Some(row);
            }
        }
        None
    }

    /// Whether one of a cloud profile's roles marks a multi-agent model.
    pub fn multi_agent_role(&self, roles: &[String]) -> bool {
        if self.doc.schema == 0 {
            // Without the file, a multi-agent profile keeps its limits.
            return roles
                .iter()
                .any(|r| matches!(r.as_str(), "deep_research" | "multi_agent"));
        }
        roles.iter().any(|r| self.doc.multi_agent_roles.contains(r))
    }
}

fn bundled() -> &'static RoutingFacts {
    static FACTS: OnceLock<RoutingFacts> = OnceLock::new();
    FACTS.get_or_init(|| RoutingFacts::parse_or_empty(Some(BUNDLED)))
}

/// The facts in effect.
pub fn current() -> &'static RoutingFacts {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(facts) = OVERRIDE.with(std::cell::Cell::get) {
        return facts;
    }
    bundled()
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static OVERRIDE: std::cell::Cell<Option<&'static RoutingFacts>> =
        const { std::cell::Cell::new(None) };
}

/// Puts other facts in effect on this thread until dropped.
#[cfg(any(test, feature = "test-support"))]
pub struct Override(Option<&'static RoutingFacts>);

#[cfg(any(test, feature = "test-support"))]
impl Override {
    pub fn set(text: Option<&str>) -> Self {
        let facts: &'static RoutingFacts = Box::leak(Box::new(RoutingFacts::parse_or_empty(text)));
        Override(OVERRIDE.with(|o| o.replace(Some(facts))))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for Override {
    fn drop(&mut self) {
        OVERRIDE.with(|o| o.set(self.0));
    }
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
