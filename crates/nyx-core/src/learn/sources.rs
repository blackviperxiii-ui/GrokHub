//! What the app's existing logs mean as signals.
//!
//! The chip log, the card log and the run log keep their own files and
//! readers. Their writers also hand each event here, so every learner can
//! see it. These functions are pure: they build the signals and the caller
//! passes them to [`super::hub::note_all`].
//!
//! Every subject is built from an id the app made: a chip's hashed key, a
//! card kind, a model id, a skill name, a surface name. Nothing the user
//! typed can reach one, and an id that isn't a valid [`Subject`] is skipped.

use super::signal::{Kind, Signal, Subject};
use crate::card_signals::{CardEvent, CardSignal};
use crate::card_taste::Reaction;
use crate::outcome::OutcomeResult;
use crate::run_metrics::RunMetrics;

fn push(out: &mut Vec<Signal>, at_ms: u64, kind: Kind, area: &str, id: &str) {
    if let Some(subject) = Subject::new(area, id) {
        out.push(Signal::new(at_ms, kind, subject));
    }
}

/// A chat reaction or a quoted reply on an answer, as tone signals for the
/// answer's shape tags ([`crate::chat_meta::tone_features`]): praise likes
/// each tag (`tone:terse`), a thumbs-down dislikes it, a laugh likes
/// `tone:fun` and a puzzled face corrects `tone:clarity`. A strong signal
/// (`strength`, its rating's size times its source's weight, 2 or more)
/// counts twice. The tags are ids the app made, so no word of the answer
/// reaches the engine. Tone beliefs never switch the personality preset.
pub fn reaction(
    tags: &[&str],
    sentiment: crate::chat_meta::Sentiment,
    strength: f64,
    at_ms: u64,
) -> Vec<Signal> {
    use crate::chat_meta::Sentiment;
    let (kind, ids): (Kind, &[&str]) = match sentiment {
        Sentiment::Positive => (Kind::Liked, tags),
        Sentiment::Negative => (Kind::Disliked, tags),
        Sentiment::Fun => (Kind::Liked, &["fun"]),
        Sentiment::Unclear => (Kind::Corrected, &["clarity"]),
        Sentiment::Neutral => return Vec::new(),
    };
    let times = if strength >= 2.0 { 2 } else { 1 };
    let mut out = Vec::new();
    for id in ids {
        for _ in 0..times {
            push(&mut out, at_ms, kind, "tone", id);
        }
    }
    out
}

/// A Pulse card reaction, one signal per card trait (`trait:topic/3f9c…`).
/// The trait's words are hashed: a writer's tag can carry words from the
/// web, so only its kind stays readable. Dismiss is never recorded.
pub fn taste<'a>(
    traits: impl IntoIterator<Item = &'a String>,
    reaction: Reaction,
    at_ms: u64,
) -> Vec<Signal> {
    let kind = match reaction {
        Reaction::Like => Kind::Liked,
        Reaction::Dislike => Kind::Disliked,
        Reaction::Engage => Kind::Used,
        Reaction::Dwell => Kind::Used,
        Reaction::Snooze => Kind::Picked,
        Reaction::Delete => Kind::Declined,
    };
    let (_, weight) = reaction.lean();
    let mut out = Vec::new();
    for key in traits {
        if let Some(subject) = trait_id(key).and_then(|id| Subject::new("trait", &id)) {
            let mut signal = Signal::new(at_ms, kind, subject);
            signal.value = weight as f32;
            out.push(signal);
        }
    }
    out
}

/// `kind/<16 hex>` for a `kind:value` trait; the kind only when it is a
/// short ASCII word.
pub fn trait_id(key: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let (kind, _) = key.split_once(':')?;
    if kind.is_empty() || kind.len() > 16 || !kind.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let digest = Sha256::digest(key.as_bytes());
    Some(format!("{kind}/{}", &hex::encode(digest)[..TRAIT_HEX]))
}

/// Hex digits kept from a trait's hash: enough to tell traits apart.
const TRAIT_HEX: usize = 16;

/// A chip row went up on `surface`. `keys` are the chips' log keys
/// ([`crate::chip_log_key`]).
pub fn chips_shown<'a>(
    surface: &str,
    keys: impl IntoIterator<Item = &'a str>,
    at_ms: u64,
) -> Vec<Signal> {
    let mut out = Vec::new();
    push(&mut out, at_ms, Kind::Shown, "chips", surface);
    for key in keys {
        push(&mut out, at_ms, Kind::Shown, "chip", key);
    }
    out
}

/// A row was replaced before anyone touched it: each chip, and chips on
/// that surface, were passed over once.
pub fn chips_passed_over<'a>(
    surface: &str,
    keys: impl IntoIterator<Item = &'a str>,
    at_ms: u64,
) -> Vec<Signal> {
    let mut out = Vec::new();
    push(&mut out, at_ms, Kind::Ignored, "chips", surface);
    for key in keys {
        push(&mut out, at_ms, Kind::Ignored, "chip", key);
    }
    out
}

/// The person tapped a chip (`picked`) or hid it. A tap also counts for
/// chips on that surface; a hide says nothing about the surface.
pub fn chip_outcome(surface: &str, key: &str, picked: bool, at_ms: u64) -> Vec<Signal> {
    let mut out = Vec::new();
    if picked {
        push(&mut out, at_ms, Kind::Picked, "chips", surface);
        push(&mut out, at_ms, Kind::Picked, "chip", key);
    } else {
        push(&mut out, at_ms, Kind::Hidden, "chip", key);
    }
    out
}

/// A chip-to-chip transition recorded under hashed ids (`chip-tx:<from>/<to>`),
/// never raw chip text.
pub fn chip_transition(from_key: &str, to_key: &str, at_ms: u64) -> Vec<Signal> {
    use sha2::{Digest, Sha256};
    let hash12 = |s: &str| hex::encode(Sha256::digest(s.as_bytes()))[..12].to_string();
    let id = format!("{}/{}", hash12(from_key), hash12(to_key));
    let mut out = Vec::new();
    push(&mut out, at_ms, Kind::Used, "chip-tx", &id);
    out
}

/// The plan replies every plan card offered. "More on step N" is left out:
/// it showed only when the plan had steps. No card offers them now; a pick
/// saved before still reads, so the Learned view can show and forget it.
pub const PLAN_REPLIES: [&str; 5] = ["go", "more", "change", "go-but", "not-now"];

/// The subject for a reply chip's key (`plan:go` is `reply:plan/go`). `None`
/// for a question's option, whose key is the agent's own words.
pub fn reply_subject(key: &str) -> Option<Subject> {
    let id = key.strip_prefix("plan:")?;
    Subject::new("reply", &format!("plan/{id}"))
}

/// The person answered a waiting plan with the reply chip `key`: one pick
/// for it, and one pass for each other reply that is always on the row.
pub fn reply_picked(key: &str, at_ms: u64) -> Vec<Signal> {
    let mut out = Vec::new();
    let Some(picked) = reply_subject(key) else {
        return out;
    };
    for other in PLAN_REPLIES {
        match reply_subject(&format!("plan:{other}")) {
            Some(subject) if subject != picked => {
                out.push(Signal::new(at_ms, Kind::Ignored, subject));
            }
            _ => {}
        }
    }
    out.push(Signal::new(at_ms, Kind::Picked, picked));
    out
}

fn card_kind(event: CardEvent) -> Kind {
    match event {
        CardEvent::Opened | CardEvent::FollowUp => Kind::Used,
        CardEvent::More => Kind::Liked,
        CardEvent::Less => Kind::Disliked,
        CardEvent::Hidden => Kind::Hidden,
        CardEvent::Dismissed => Kind::Dismissed,
        CardEvent::Rejected => Kind::Declined,
        CardEvent::Ran => Kind::Accepted,
        CardEvent::Completed => Kind::Succeeded,
        // Taking back a hide is the user's own setting, not a vote.
        CardEvent::Unhidden => Kind::SetByUser,
    }
}

/// One line of the card log: what the person did with a Pulse or Home card,
/// counted for its kind (`card:suggestion`) and for its group
/// (`card-group:run:nightly`).
pub fn card(signal: &CardSignal) -> Vec<Signal> {
    let kind = match signal.event {
        // Closing a card after reading it is not saying no to it.
        CardEvent::Dismissed if signal.after_open == Some(true) => return Vec::new(),
        event => card_kind(event),
    };
    let mut out = Vec::new();
    push(&mut out, signal.ts, kind, "card", &signal.kind);
    push(&mut out, signal.ts, kind, "card-group", &signal.group);
    out
}

/// One line of the run log: how a finished run went, for its model and, when
/// it ran a skill, for the skill. A later line for the same run (a
/// correction, an undo) counts against both.
pub fn run(m: &RunMetrics) -> Vec<Signal> {
    let late = m.undos > 0 || m.corrections > 0;
    let vote = if m.undos > 0 {
        Some(Kind::Undone)
    } else if m.corrections > 0 {
        Some(Kind::Corrected)
    } else {
        match m.result {
            OutcomeResult::Success => Some(Kind::Succeeded),
            OutcomeResult::Failure => Some(Kind::Failed),
            OutcomeResult::Pending => None,
        }
    };
    let skill = m.class.strip_prefix("skill:").unwrap_or_default();
    let mut out = Vec::new();
    if let Some(kind) = vote {
        push(&mut out, m.at, kind, "model", &m.model);
        push(&mut out, m.at, kind, "skill", skill);
    }
    // The numbers are the run's own: a late line would count them twice.
    if !late {
        let mut measure = |what: &str, value: f32| {
            if let Some(subject) = Subject::new("model", &format!("{}/{what}", m.model)) {
                out.push(Signal::measured(m.at, subject, value));
            }
        };
        if !m.model.is_empty() {
            measure("run-ms", m.wall_ms as f32);
            measure("run-usd", m.cost_usd as f32);
        }
    }
    out
}

/// The habit votes for one line of the run log: a skill run that finished
/// well, counted for the part of the day `hour` is in and for the setting
/// (`gaming` or not) it ran in. A late line (a
/// correction, an undo) is the same run again and counts nothing.
pub fn run_habit(m: &RunMetrics, hour: u32, gaming: bool) -> Vec<Signal> {
    let skill = m.class.strip_prefix("skill:").unwrap_or_default();
    if skill.is_empty() || m.result != OutcomeResult::Success || m.undos > 0 || m.corrections > 0 {
        return Vec::new();
    }
    super::habit::skill_run(&crate::skill::skill_dir_name(skill), hour, gaming, m.at)
}

/// Get to know you was saved: `onboard:done`, the tone the person picked
/// (`tone:direct`) and one hashed trait per interest (`trait:interest/3f9c…`).
/// Their name and words stay in the files; only ids reach the engine.
pub fn onboard_saved<'a>(
    tone: &str,
    interests: impl IntoIterator<Item = &'a str>,
    at_ms: u64,
) -> Vec<Signal> {
    let mut out = Vec::new();
    push(&mut out, at_ms, Kind::Accepted, "onboard", "done");
    if matches!(tone, "friendly" | "direct" | "playful") {
        push(&mut out, at_ms, Kind::SetByUser, "tone", tone);
    }
    for interest in interests {
        let interest = interest.trim().to_lowercase();
        if interest.is_empty() {
            continue;
        }
        if let Some(id) = trait_id(&format!("interest:{interest}")) {
            push(&mut out, at_ms, Kind::Liked, "trait", &id);
        }
    }
    out
}

/// Get to know you was skipped: `onboard:skipped`, nothing else.
pub fn onboard_skipped(at_ms: u64) -> Vec<Signal> {
    let mut out = Vec::new();
    push(&mut out, at_ms, Kind::Declined, "onboard", "skipped");
    out
}

/// An interest the person added (`Liked`) or removed (`Disliked`), as
/// `trait:interest/<hash>` so Pulse ranking can share the same store.
pub fn interest_topic(topic: &str, liked: bool, at_ms: u64) -> Vec<Signal> {
    let topic = topic.trim().to_lowercase();
    if topic.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(id) = trait_id(&format!("interest:{topic}")) {
        push(
            &mut out,
            at_ms,
            if liked { Kind::Liked } else { Kind::Disliked },
            "trait",
            &id,
        );
    }
    out
}

/// Contextual habits and active `continue_learning` loops from AMR nodes as
/// hashed-id signals (`context:<cat>/<hash>`, `loop:<cat>/<hash>`). Raw chat
/// noise and stale/excluded nodes are skipped.
pub fn context_nodes(nodes: &[crate::amr::Node], at_ms: u64) -> Vec<Signal> {
    super::habit::context_habit_signals(nodes, at_ms)
}

/// An automation the person turned on (`Picked`) or off (`Declined`), as
/// `trait:auto/<hash>` from the automation's app id (never its title).
pub fn automation_toggle(id: &str, enabled: bool, at_ms: u64) -> Vec<Signal> {
    let id = id.trim();
    if id.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(tid) = trait_id(&format!("auto:{id}")) {
        push(
            &mut out,
            at_ms,
            if enabled {
                Kind::Picked
            } else {
                Kind::Declined
            },
            "trait",
            &tid,
        );
    }
    out
}
