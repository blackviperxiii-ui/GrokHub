//! The one collection gate for facts about the user. A folder grant, a
//! browsing-history grant and machine state are for doing tasks, never for
//! profiling: their raw lines (paths, file names, hosts, URLs, disk use)
//! never become a user-model node. Only the user's own explicit "remember
//! this" may keep a path.

use std::sync::LazyLock;

use regex::Regex;

use super::schema::NodeDraft;

/// Why [`profile_admit`] refused a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// From a file, browsing-history or machine-state grant.
    ExcludedSource,
    /// Reads like a per-site visit line.
    VisitLine,
    /// Holds a raw URL.
    Url,
    /// Holds a raw path.
    Path,
    /// Holds a file name, or a size next to a modified date.
    FileArtifact,
    /// Holds a long hex hash.
    Hash,
    /// A machine-state line, not a fact about the user.
    MachineState,
    /// Casual chitchat, banter, flirting, or greeting filler.
    Chitchat,
    /// One-off imperative task, QA check, or tool instruction.
    ImperativeCommand,
    /// Ephemeral question rather than a durable insight.
    Question,
    /// Empty or blank content.
    Empty,
    /// Holds a Tier A secret, credential, card, national ID, or bank detail.
    TierASecret,
}

impl Reject {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExcludedSource => "read under a file, history or system grant",
            Self::VisitLine => "a per-site visit line",
            Self::Url => "a URL",
            Self::Path => "a file path",
            Self::FileArtifact => "a file name",
            Self::Hash => "a hash",
            Self::MachineState => "machine state",
            Self::Chitchat => "casual chitchat or greeting",
            Self::ImperativeCommand => "a one-off command or task instruction",
            Self::Question => "an ephemeral question",
            Self::Empty => "blank content",
            Self::TierASecret => "a secret, credential, card, national ID, or bank detail",
        }
    }
}

impl std::fmt::Display for Reject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The user said to remember it: `source: user`, or a line tagged `explicit`.
pub fn is_explicit(source: &str, tags: &[String]) -> bool {
    source == "user" || tags.iter().any(|t| t == "explicit")
}

/// True when `body` passes both artifact checks (URLs, paths, hashes, machine
/// state) and durable-fact checks (no chitchat, commands, or questions).
pub fn is_clean_fact_body(body: &str) -> bool {
    body_admit(body).is_ok() && durable_noise_admit(body).is_ok()
}

/// The gate every user-model write passes ([`super::AmrStore::remember`]
/// calls it). An explicit line from the user keeps a path or URL; nothing
/// keeps an excluded source.
pub fn profile_admit(draft: &NodeDraft) -> Result<(), Reject> {
    admit(&draft.source, &draft.tags, &draft.body)
}

fn is_structured_internal_source(source: &str) -> bool {
    source == "alias"
        || source == "context"
        || source == "chips"
        || source.starts_with("scope")
        || source.starts_with("pulse:")
        || source.starts_with("span:")
}

pub(super) fn admit(source: &str, tags: &[String], body: &str) -> Result<(), Reject> {
    if super::is_raw_grant_source(source) {
        return Err(Reject::ExcludedSource);
    }
    if is_explicit(source, tags) {
        return Ok(());
    }
    body_admit(body)?;
    if !is_structured_internal_source(source) {
        durable_noise_admit(body)?;
    }
    Ok(())
}

pub(super) fn durable_noise_admit(body: &str) -> Result<(), Reject> {
    use crate::learning::{classify_non_durable, NonDurableReason};
    match classify_non_durable(body) {
        None => Ok(()),
        Some(NonDurableReason::Empty) => Err(Reject::Empty),
        Some(NonDurableReason::Chitchat) => Err(Reject::Chitchat),
        Some(NonDurableReason::Question) => Err(Reject::Question),
        Some(NonDurableReason::Redirect | NonDurableReason::ImperativeCommand) => {
            Err(Reject::ImperativeCommand)
        }
    }
}

static VISIT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\bvisited \S+ (once|\d+ times?) in \S").ok());
static URL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)\bhttps?://").ok());
static MACHINE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^system on \d{4}-\d{2}-\d{2}:").ok());
static DRIVE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[A-Za-z]:[\\/]").ok());
static ROOTED: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(^|\s)(~|/home|/Users|/mnt|/media)/").ok());
static FILE_EXT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\.(ff|idx|pak|dll|exe|bin|dat|log|tmp|cache|sqlite|db|pdf|docx?|xlsx?|pptx?|jpe?g|png|mp4|zip)\b",
    )
    .ok()
});
static SIZE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\d+(\.\d+)? (B|KB|MB|GB)\b").ok());
static HASH: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[0-9a-f]{32,}").ok());

/// A pattern that failed to build counts as a hit: the gate fails closed.
fn hit(re: &LazyLock<Option<Regex>>, body: &str) -> bool {
    re.as_ref().is_none_or(|re| re.is_match(body))
}

fn body_admit(body: &str) -> Result<(), Reject> {
    let body = body.trim();
    if hit(&VISIT, body) {
        return Err(Reject::VisitLine);
    }
    if hit(&URL, body) {
        return Err(Reject::Url);
    }
    if hit(&MACHINE, body) {
        return Err(Reject::MachineState);
    }
    if hit(&DRIVE, body) || hit(&ROOTED, body) || has_deep_token(body) {
        return Err(Reject::Path);
    }
    if hit(&FILE_EXT, body) || (hit(&SIZE, body) && body.contains("modified")) {
        return Err(Reject::FileArtifact);
    }
    if hit(&HASH, body) {
        return Err(Reject::Hash);
    }
    Ok(())
}

/// One token with two or more `/` or `\` separators (`a/b/c`).
fn has_deep_token(body: &str) -> bool {
    body.split_whitespace()
        .any(|token| token.chars().filter(|c| matches!(c, '/' | '\\')).count() >= 2)
}
