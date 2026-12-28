//! The router's money surfaces on the shell: the upgrade nudge in the
//! Notifications menu, and Settings → Account's SuperGrok line (that xAI's plan
//! gate turned the sign-in away) and Your plan lines.
//!
//! The shell has no path to credits, top-ups or plans: Your plan names
//! grok.com and opens nothing.

use std::path::Path;
use std::sync::Mutex;

use nyx_agent::plan_room;
use nyx_agent::route::budget::{self, BudgetNotes, NudgeFacts, NudgeGate};
use nyx_core::model_registry::store::load_registry;
use serde::Serialize;

/// Settings → Account when xAI's plan gate refused the sign-in.
pub const ACCOUNT_PLAN_HINT: &str = "Signed in, but xAI says your Grok plan can't take chats from apps right now: it doesn't include app use, or its pool is used up. Check your plan on x.ai, or add an API key.";

/// One notice in the Notifications menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Card {
    /// The upgrade nudge, with its words.
    Nudge(String),
}

/// A card as the page shows it. Click only: nothing answers it on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardView {
    /// `nudge`.
    pub key: &'static str,
    pub title: String,
    pub primary: &'static str,
    pub secondary: &'static str,
}

#[derive(Debug, Default)]
struct Cards {
    card: Option<Card>,
    facts: NudgeFacts,
}

static CARDS: Mutex<Cards> = Mutex::new(Cards {
    card: None,
    facts: NudgeFacts {
        would_upgrade: 0,
        fails: 0,
        last_of: 0,
        last_failed: 0,
    },
});

fn cards() -> std::sync::MutexGuard<'static, Cards> {
    CARDS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn view(card: &Card) -> CardView {
    match card {
        Card::Nudge(text) => CardView {
            key: "nudge",
            title: text.clone(),
            primary: "Details",
            secondary: "Not now",
        },
    }
}

/// The card up now, if one is due. App-side weekly budget ask cards are never emitted.
pub fn current() -> Option<CardView> {
    let c = cards();
    c.card.as_ref().map(view)
}

/// Settings → Account → Your plan: what the last tally found, or nothing when
/// your plan covered it all.
pub fn plan_usage() -> Option<String> {
    let c = cards();
    (c.facts.would_upgrade > 0 || c.facts.fails > 0).then(|| budget::nudge_details(&c.facts))
}

/// A tally landed: the upgrade nudge when its rule allows.
pub fn landed(config_dir: &Path, facts: NudgeFacts, gate: NudgeGate, tier: Option<&str>, now: u64) {
    let mut c = cards();
    c.facts = facts.clone();
    if c.card.is_some() {
        return;
    }
    let mut notes = BudgetNotes::load(config_dir);
    if budget::nudge_due(&facts, &notes, gate, now) {
        notes.nudge_shown_ms = now;
        notes.save(config_dir);
        c.card = Some(Card::Nudge(budget::nudge_text(&facts, tier)));
    }
}

/// A click on the notice: Details (`primary`) or Not now, which mutes the nudge
/// for 30 days. Either way it is gone.
pub fn answer(config_dir: &Path, key: &str, primary: bool, now: u64) -> Result<(), String> {
    let mut c = cards();
    if c.card.as_ref().is_none_or(|card| view(card).key != key) {
        return Err("That notice is gone.".into());
    }
    c.card = None;
    if !primary {
        let mut notes = BudgetNotes::load(config_dir);
        notes.nudge_muted_until_ms = now + budget::NUDGE_EVERY_MS;
        notes.save(config_dir);
    }
    Ok(())
}

/// One tally: checks the nudge's facts for the upgrade card.
pub fn tally(config_dir: &Path, gate: NudgeGate, now: u64) {
    let reg = load_registry(config_dir);
    let records = budget::read_records(config_dir);
    let facts = budget::nudge_facts(&records, now);
    landed(
        config_dir,
        facts,
        gate,
        reg.entitlement.tier.as_deref(),
        now,
    );
}

/// Settings → Account's line under a live sign-in: only the plan gate's refusal
/// within the last hour (never a SuperGrok room meter).
pub fn plan_note(
    refused_ms: Option<u64>,
    _room: Option<&plan_room::PlanRoom>,
    now_ms: u64,
) -> Option<String> {
    if refused_ms.is_some_and(|t| now_ms.saturating_sub(t) <= plan_room::FRESH_MS) {
        return Some(ACCOUNT_PLAN_HINT.into());
    }
    None
}

/// [`plan_note`] from what this run's signed-in replies said.
pub fn plan_note_now() -> Option<String> {
    plan_note(
        plan_room::refused_since(),
        plan_room::latest().as_ref(),
        nyx_core::now_ms(),
    )
}

/// Billing team / blocked state summary shown in Settings → Account from fields xAI
/// actually returned (never guesses a team name).
pub fn billing_note_for(
    quota: &nyx_core::model_registry::quota::XaiQuota,
    has_oauth: bool,
    has_api_key: bool,
) -> Option<String> {
    let team = quota
        .team_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            quota
                .team_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    if has_oauth && quota.team_blocked == Some(true) {
        return Some(match team {
            Some(t) => format!("API team: {t} (spending limit $0, blocked)"),
            None => "API team: blocked (spending limit $0)".to_string(),
        });
    }
    if has_api_key {
        return team.map(|t| format!("API key · team {t}"));
    }
    if has_oauth {
        return team.map(|t| format!("API team: {t}"));
    }
    None
}

/// Load `quota.json` from `config_dir` and format [`billing_note_for`].
pub fn billing_note(config_dir: &Path, has_oauth: bool, has_api_key: bool) -> Option<String> {
    let q = nyx_core::model_registry::store::load_quota(config_dir).xai;
    billing_note_for(&q, has_oauth, has_api_key)
}

#[cfg(test)]
#[path = "spend_cards_tests.rs"]
mod tests;
