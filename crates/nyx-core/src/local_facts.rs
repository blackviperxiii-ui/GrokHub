//! What the catalog records about a model besides how to run it: its licence
//! on both sides (upstream and the GGUF repo), its benchmark scores with the
//! precision they were measured at, the engine bugs that touch its tool
//! calls, and the memory it takes over the Coding lineup slot at.
//!
//! These sit beside [`LocalModel`](crate::local_setup::LocalModel), keyed by
//! row id: nothing here changes how a row downloads or launches.

use serde::Deserialize;

use crate::local_setup::Budgets;

pub mod routing;

/// A row's licence, as its two publishers state it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LicenseRecord {
    /// The licence on the original model's card, which is the one that binds.
    pub upstream: String,
    /// The licence tag on the GGUF repo the file downloads from.
    pub gguf_tag: String,
    /// What to know about the two, e.g. that they disagree.
    #[serde(default)]
    pub note: Option<String>,
}

impl LicenseRecord {
    /// The GGUF repo states another licence than the model's own card.
    pub fn conflicts(&self) -> bool {
        !self.upstream.eq_ignore_ascii_case(&self.gguf_tag)
    }
}

/// Who published a score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportedBy {
    /// The benchmark's own leaderboard.
    OfficialLeaderboard,
    /// The model's or the quant's publisher.
    Vendor,
}

/// A published score, or none.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    /// Nobody published one at this precision.
    Unknown,
    Published {
        value: f64,
        source: String,
        by: ReportedBy,
    },
}

/// One benchmark at one precision. A score never stands for another
/// precision: a quant nobody measured is [`Reading::Unknown`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "ScoreRow")]
pub struct Score {
    pub benchmark: String,
    /// `Q4_K_M`, `FP8`, …; `Unknown` when the source doesn't state it.
    pub precision: String,
    pub reading: Reading,
    /// The one to quote when the same benchmark has several.
    pub primary: bool,
    /// The build it was measured on, when it isn't this row's file.
    pub build: Option<String>,
}

#[derive(Deserialize)]
struct ScoreRow {
    benchmark: String,
    precision: String,
    #[serde(default)]
    value: Option<f64>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    reported_by: Option<ReportedBy>,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    build: Option<String>,
}

impl TryFrom<ScoreRow> for Score {
    type Error = String;

    fn try_from(r: ScoreRow) -> Result<Self, String> {
        let reading = match (r.value, r.source, r.reported_by) {
            (None, None, None) => Reading::Unknown,
            (Some(value), Some(source), Some(by)) => Reading::Published { value, source, by },
            _ => {
                return Err(format!(
                    "{} at {}: a score needs value, source and reported_by, or none of them",
                    r.benchmark, r.precision
                ))
            }
        };
        Ok(Score {
            benchmark: r.benchmark,
            precision: r.precision,
            reading,
            primary: r.primary,
            build: r.build,
        })
    }
}

/// How far an engine bug keeps a model from calling tools in code turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IssueEffect {
    /// Tool calls come back broken: no coding tool turn goes to it.
    HoldToolTurns,
    /// Tool calls sometimes drop or loop: never the default for code.
    NotCodingDefault,
}

/// An llama.cpp bug that touches a model's tool calls.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EngineIssue {
    /// `ggml-org/llama.cpp#34529`.
    pub issue: String,
    pub effect: IssueEffect,
    pub what: String,
    /// The first llama.cpp build with the fix; unset while it is open.
    #[serde(default)]
    pub fixed_in: Option<u32>,
}

impl EngineIssue {
    /// `build` still has the bug. An unknown build counts as having it.
    fn affects(&self, build: Option<u32>) -> bool {
        match (self.fixed_in, build) {
            (Some(fixed), Some(have)) => have < fixed,
            _ => true,
        }
    }
}

/// How well a model's tool calls work on an engine build, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStanding {
    /// Kept off coding tool turns.
    Held,
    /// Usable, but another model is preferred for code.
    NotDefault,
    Clear,
}

/// Everything recorded about one row.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Facts {
    #[serde(default)]
    pub license_record: Option<LicenseRecord>,
    #[serde(default)]
    pub scores: Vec<Score>,
    #[serde(default)]
    pub engine_issues: Vec<EngineIssue>,
    /// The memory from which the row fills the Coding lineup slot, per kind
    /// of memory. A missing kind never offers it there.
    #[serde(default)]
    pub coding_from: Option<Budgets>,
    /// A general model that fills the Coding slot only where no coding model
    /// fits: other files of its family aren't coding models.
    #[serde(default)]
    pub general_model: bool,
}

impl Facts {
    /// How the model's tool calls stand on llama.cpp `build`.
    pub fn tool_standing(&self, build: Option<u32>) -> ToolStanding {
        self.engine_issues
            .iter()
            .filter(|i| i.affects(build))
            .map(|i| match i.effect {
                IssueEffect::HoldToolTurns => ToolStanding::Held,
                IssueEffect::NotCodingDefault => ToolStanding::NotDefault,
            })
            .min()
            .unwrap_or(ToolStanding::Clear)
    }

    /// The score to quote for `benchmark`.
    pub fn primary_score(&self, benchmark: &str) -> Option<&Score> {
        self.scores
            .iter()
            .find(|s| s.primary && s.benchmark == benchmark)
    }
}

#[cfg(test)]
#[path = "local_facts_tests.rs"]
mod tests;
