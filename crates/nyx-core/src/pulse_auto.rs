//! Pulse runs itself. The "What should your feed cover?" box is the one place a
//! person steers the feed, and this module keeps both the box and the sources
//! behind it up to date without asking anyone.
//!
//! Nothing here calls a model or shows a card. [`reconcile`] is pure: it takes
//! what Pulse has learned (interests, dismissals, source feedback, the setup
//! answers, the box as it stands) and changes two things.
//!
//! * **Sources.** With no setup answers it follows the whole generic starter
//!   list ([`crate::pulse_starter`]); with answers it follows the areas they
//!   name plus one lead source for variety. Later it adds an area when an
//!   interest grows toward it and drops sources the person keeps skipping or
//!   asks for less of. Only sources it added itself are ever dropped.
//! * **Box.** It adds short "Show more of" and "Show less of" lines for strong
//!   and skipped interests. It only removes lines it wrote, and a line the
//!   person deleted or reworded is never written back.
//!
//! What it did lives in `pulse-auto.json` next to the other Pulse files.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::interests::{names_topic, InterestProfile};
use crate::pulse::{DEFAULT_FEED_INSTRUCTIONS, FEED_INSTRUCTIONS_CAP};
use crate::pulse_sources::{source_name, SourceKind, SourceSettings};
use crate::pulse_starter::{self, Pack, PACKS};

pub const FILE_NAME: &str = "pulse-auto.json";
/// "Show more of" lines Pulse writes at most.
pub const MORE_MAX: usize = 8;
/// "Show less of" lines Pulse writes at most.
pub const LESS_MAX: usize = 8;
/// An interest this strong (0-100) brings in its area's sources.
pub const ADD_MIN_WEIGHT: u8 = 45;
/// Sources added in one pass after the first.
pub const ADD_PER_RUN: usize = 12;
/// A source whose feedback is this low or lower is dropped.
pub const BIAS_DROP: i32 = -3;
/// An area whose sources add up to this low or lower is dropped whole.
pub const AREA_BIAS_DROP: i32 = -4;
const DROPPED_MAX: usize = 600;
const SUPPRESSED_MAX: usize = 60;
/// How much a line the person wrote in the box counts as an interest.
const BOX_WEIGHT: u8 = 80;
const DEFAULT_MORE_LINE: &str = "Updates on the projects, tools, and topics from my recent chats.";
const DEFAULT_LESS_LINE: &str = "Anything I dismissed or marked Not this.";

/// A source Pulse added on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Managed {
    pub kind: SourceKind,
    pub entry: String,
    /// The starter area it came from; none for a place learned from a post.
    #[serde(default)]
    pub pack: Option<String>,
}

/// What Pulse has done by itself, so it can undo its own work and never undo anyone else's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoState {
    /// The first pass (starter sources) ran.
    #[serde(default)]
    pub seeded: bool,
    /// Sources Pulse added. Everything else in the lists is the person's.
    #[serde(default)]
    pub managed: Vec<Managed>,
    /// Sources Pulse dropped or the person removed, as `kind:entry`. Never added back.
    #[serde(default)]
    pub dropped: Vec<String>,
    /// "Show more of" lines Pulse wrote.
    #[serde(default)]
    pub auto_more: Vec<String>,
    /// "Show less of" lines Pulse wrote.
    #[serde(default)]
    pub auto_less: Vec<String>,
    /// Lowercase lines the person took out of the box. Never written back.
    #[serde(default)]
    pub suppressed: Vec<String>,
    /// Rotates the under-sampled starter pack `grow` samples below score 45.
    #[serde(default)]
    pub explore_turn: u64,
}

pub fn load(config_dir: &Path) -> AutoState {
    std::fs::read_to_string(config_dir.join(FILE_NAME))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save(config_dir: &Path, state: &AutoState) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&config_dir.join(FILE_NAME), &raw)
}

fn tag(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::HackerNews => "hn",
        SourceKind::Reddit => "reddit",
        SourceKind::WebSearch => "web",
        SourceKind::GithubReleases => "github",
        SourceKind::YouTube => "youtube",
        SourceKind::Rss => "rss",
    }
}

fn key(kind: SourceKind, entry: &str) -> String {
    format!("{}:{}", tag(kind), entry.to_lowercase())
}

/// Stable `kind:entry` key used in [`AutoState::dropped`].
pub fn source_key(kind: SourceKind, entry: &str) -> String {
    key(kind, entry)
}

impl AutoState {
    fn is_dropped(&self, kind: SourceKind, entry: &str) -> bool {
        let k = key(kind, entry);
        self.dropped.contains(&k)
    }

    fn drop_entry(&mut self, kind: SourceKind, entry: &str) {
        let k = key(kind, entry);
        if !self.dropped.contains(&k) {
            self.dropped.push(k);
        }
        if self.dropped.len() > DROPPED_MAX {
            let extra = self.dropped.len() - DROPPED_MAX;
            self.dropped.drain(..extra);
        }
    }

    fn suppress(&mut self, line: &str) {
        let line = line.trim().to_lowercase();
        if !line.is_empty() && !self.suppressed.contains(&line) {
            self.suppressed.push(line);
        }
        if self.suppressed.len() > SUPPRESSED_MAX {
            let extra = self.suppressed.len() - SUPPRESSED_MAX;
            self.suppressed.drain(..extra);
        }
    }

    /// A place Pulse learned from a post and followed. It can be dropped again
    /// like any source Pulse added.
    pub fn note_learned(&mut self, kind: SourceKind, entry: &str) {
        let here = self
            .managed
            .iter()
            .any(|m| m.kind == kind && m.entry.eq_ignore_ascii_case(entry));
        if !here {
            self.managed.push(Managed {
                kind,
                entry: entry.to_string(),
                pack: None,
            });
        }
    }
}

/// What Pulse has learned, for one pass.
pub struct Inputs<'a> {
    /// The setup answers (`USER.md` and `MEMORY.md`), or empty.
    pub setup_text: &'a str,
    /// Interests worth steering by, strongest first, with their weight.
    pub topics: &'a [(String, u8)],
    /// Interests that are muted or dismissed below where they started.
    pub skipped: &'a [String],
    /// The box as it stands; empty means the default.
    pub box_text: &'a str,
    /// Feedback per source name: Not interested lowers it, More like this raises it.
    pub source_bias: &'a BTreeMap<String, i32>,
}

/// What a pass changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub sources_added: usize,
    pub sources_dropped: usize,
    /// The box's new text, when it changed.
    pub prompt: Option<String>,
}

impl Change {
    pub fn sources_changed(&self) -> bool {
        self.sources_added > 0 || self.sources_dropped > 0
    }
}

/// The interests Pulse steers by and the ones it steers away from.
pub fn learned_topics(profile: &InterestProfile) -> (Vec<(String, u8)>, Vec<String>) {
    let skipped: Vec<String> = profile
        .topics
        .iter()
        .filter(|t| t.muted || (!t.pinned && t.weight < t.source.start_weight()))
        .map(|t| t.topic.clone())
        .collect();
    let weight_of = |topic: &str| {
        profile
            .topics
            .iter()
            .find(|t| t.topic.eq_ignore_ascii_case(topic))
            .map_or(0, |t| t.weight)
    };
    let topics = profile
        .search_topics()
        .into_iter()
        .filter(|t| !skipped.iter().any(|s| s.eq_ignore_ascii_case(t)))
        .map(|t| {
            let w = weight_of(&t);
            (t, w)
        })
        .collect();
    (topics, skipped)
}

/// One pass. Changes `settings` and `state` in place; the caller saves them.
pub fn reconcile(settings: &mut SourceSettings, state: &mut AutoState, inputs: &Inputs) -> Change {
    let mut change = Change::default();
    let view = parse_box(inputs.box_text);

    let mut wanted: Vec<(String, u8)> = inputs.topics.to_vec();
    wanted.extend(view.more.iter().cloned().map(|l| (l, BOX_WEIGHT)));
    let mut unwanted: Vec<String> = inputs.skipped.to_vec();
    unwanted.extend(view.less.iter().cloned());

    let blocked = |pack: &Pack| unwanted.iter().any(|t| pack.named_in(t));
    let score = |pack: &Pack| {
        wanted
            .iter()
            .filter(|(t, _)| pack.named_in(t))
            .map(|(_, w)| *w)
            .max()
            .unwrap_or(0)
    };

    forget_removed(settings, state);
    drop_unwanted(settings, state, inputs, &blocked, &mut change);

    if !state.seeded {
        state.seeded = true;
        seed(
            settings,
            state,
            inputs.setup_text,
            &score,
            &blocked,
            &mut change,
        );
    } else {
        grow(settings, state, &score, &blocked, &mut change);
    }

    let more: Vec<String> = inputs.topics.iter().map(|(t, _)| t.clone()).collect();
    change.prompt = sync_box(inputs.box_text, state, &more, inputs.skipped);
    change
}

/// A managed source the person removed by hand is theirs to have removed: note
/// it so Pulse never brings it back.
fn forget_removed(settings: &mut SourceSettings, state: &mut AutoState) {
    let gone: Vec<Managed> = state
        .managed
        .iter()
        .filter(|m| {
            settings
                .list_mut(m.kind)
                .is_some_and(|l| !l.iter().any(|e| e.eq_ignore_ascii_case(&m.entry)))
        })
        .cloned()
        .collect();
    for m in gone {
        state.drop_entry(m.kind, &m.entry);
        state.managed.retain(|k| *k != m);
    }
}

fn remove_managed(
    settings: &mut SourceSettings,
    state: &mut AutoState,
    m: &Managed,
    change: &mut Change,
) {
    if let Some(list) = settings.list_mut(m.kind) {
        let before = list.len();
        list.retain(|e| !e.eq_ignore_ascii_case(&m.entry));
        if list.len() < before {
            change.sources_dropped += 1;
        }
    }
    state.drop_entry(m.kind, &m.entry);
    state.managed.retain(|k| k != m);
}

/// Drop what the person asked for less of, and what they keep skipping.
fn drop_unwanted(
    settings: &mut SourceSettings,
    state: &mut AutoState,
    inputs: &Inputs,
    blocked: &dyn Fn(&Pack) -> bool,
    change: &mut Change,
) {
    let bias_of = |m: &Managed| -> i32 {
        if m.kind == SourceKind::YouTube {
            return 0;
        }
        inputs
            .source_bias
            .get(&source_name(m.kind, &m.entry))
            .copied()
            .unwrap_or(0)
    };
    let mut doomed: Vec<Managed> = Vec::new();
    for m in &state.managed {
        let pack = m.pack.as_deref().and_then(pulse_starter::pack);
        if pack.is_some_and(blocked) || bias_of(m) <= BIAS_DROP {
            doomed.push(m.clone());
        }
    }
    for pack in PACKS {
        let mut names: Vec<String> = Vec::new();
        let mut total = 0;
        for m in state
            .managed
            .iter()
            .filter(|m| m.pack.as_deref() == Some(pack.id))
        {
            let name = source_name(m.kind, &m.entry);
            if !names.contains(&name) {
                total += bias_of(m);
                names.push(name);
            }
        }
        if total <= AREA_BIAS_DROP {
            doomed.extend(
                state
                    .managed
                    .iter()
                    .filter(|m| m.pack.as_deref() == Some(pack.id))
                    .cloned(),
            );
        }
    }
    for m in doomed {
        if state.managed.contains(&m) {
            remove_managed(settings, state, &m, change);
        }
    }
}

/// Add one source Pulse chose, unless it was dropped, is already followed, or
/// its kind is switched off.
fn add_managed(
    settings: &mut SourceSettings,
    state: &mut AutoState,
    kind: SourceKind,
    entry: &str,
    pack: &Pack,
    change: &mut Change,
) -> bool {
    if state.is_dropped(kind, entry) || !settings.on(kind) {
        return false;
    }
    match settings.add(kind, entry) {
        Ok(added) => {
            state.managed.push(Managed {
                kind,
                entry: added,
                pack: Some(pack.id.to_string()),
            });
            change.sources_added += 1;
            true
        }
        Err(_) => false,
    }
}

/// Every starter source, one area after another within each rank, so any
/// stretch of the list mixes areas.
fn interleaved() -> Vec<(&'static Pack, SourceKind, &'static str)> {
    let deepest = PACKS.iter().map(|p| p.sources.len()).max().unwrap_or(0);
    let mut out = Vec::new();
    for rank in 0..deepest {
        for pack in PACKS {
            if let Some((kind, entry)) = pack.sources.get(rank) {
                out.push((pack, *kind, *entry));
            }
        }
    }
    out
}

/// The first pass: follow the areas the setup answers name in full and one
/// lead source of every other area. With nothing to go on, follow them all.
fn seed(
    settings: &mut SourceSettings,
    state: &mut AutoState,
    setup_text: &str,
    score: &dyn Fn(&Pack) -> u8,
    blocked: &dyn Fn(&Pack) -> bool,
    change: &mut Change,
) {
    let named = |p: &Pack| !blocked(p) && (p.named_in(setup_text) || score(p) > 0);
    let any_named = PACKS.iter().any(named);
    for (pack, kind, entry) in interleaved() {
        if blocked(pack) {
            continue;
        }
        let lead = pack.lead() == Some((kind, entry));
        if !any_named || named(pack) || lead {
            add_managed(settings, state, kind, entry, pack, change);
        }
    }
}

/// Later passes: an interest that grew toward an area brings in the rest of it.
fn grow(
    settings: &mut SourceSettings,
    state: &mut AutoState,
    score: &dyn Fn(&Pack) -> u8,
    blocked: &dyn Fn(&Pack) -> bool,
    change: &mut Change,
) {
    let mut left = ADD_PER_RUN;
    for (pack, kind, entry) in interleaved() {
        if left == 0 {
            break;
        }
        if blocked(pack) || score(pack) < ADD_MIN_WEIGHT {
            continue;
        }
        if add_managed(settings, state, kind, entry, pack, change) {
            left -= 1;
        }
    }
    grow_under_sampled(settings, state, score, blocked, change, &mut left);
}

/// A small rotating budget for starter packs that have not grown to 45 yet.
fn grow_under_sampled(
    settings: &mut SourceSettings,
    state: &mut AutoState,
    score: &dyn Fn(&Pack) -> u8,
    blocked: &dyn Fn(&Pack) -> bool,
    change: &mut Change,
    left: &mut usize,
) {
    const EXPLORE_ADD: usize = 2;
    let mut budget = EXPLORE_ADD.min(*left);
    if budget == 0 {
        return;
    }
    let packs: Vec<&Pack> = PACKS
        .iter()
        .filter(|p| !blocked(p) && score(p) < ADD_MIN_WEIGHT)
        .filter(|p| {
            !p.sources.iter().any(|(kind, entry)| match kind {
                SourceKind::Reddit => settings
                    .subreddits
                    .iter()
                    .any(|have| have.eq_ignore_ascii_case(entry)),
                SourceKind::GithubReleases => settings
                    .repos
                    .iter()
                    .any(|have| have.eq_ignore_ascii_case(entry)),
                SourceKind::YouTube => settings
                    .channels
                    .iter()
                    .any(|have| have.eq_ignore_ascii_case(entry)),
                SourceKind::Rss => settings
                    .feeds
                    .iter()
                    .any(|have| have.eq_ignore_ascii_case(entry)),
                SourceKind::HackerNews | SourceKind::WebSearch => false,
            })
        })
        .collect();
    if packs.is_empty() {
        return;
    }
    let start = (state.explore_turn as usize) % packs.len();
    state.explore_turn = state.explore_turn.saturating_add(1);
    for i in 0..packs.len() {
        if budget == 0 {
            break;
        }
        let pack = packs[(start + i) % packs.len()];
        for (kind, entry) in pack.sources {
            if budget == 0 {
                break;
            }
            if add_managed(settings, state, *kind, entry, pack, change) {
                budget -= 1;
                *left = left.saturating_sub(1);
                break;
            }
        }
    }
}

// the box

#[derive(Default)]
struct BoxView {
    more: Vec<String>,
    less: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    More,
    Less,
}

impl Which {
    fn header(self) -> &'static str {
        match self {
            Self::More => "Show more of",
            Self::Less => "Show less of",
        }
    }
}

fn bullet_text(line: &str) -> Option<&str> {
    let t = line.trim();
    let rest = t
        .strip_prefix('-')
        .or_else(|| t.strip_prefix('*'))
        .or_else(|| t.strip_prefix('•'))?;
    let rest = rest.trim();
    (!rest.is_empty()).then_some(rest)
}

fn is_header(line: &str, which: Which) -> bool {
    line.trim()
        .to_lowercase()
        .starts_with(&which.header().to_lowercase())
}

/// Where a section's bullets sit: the header line and the line after its last bullet.
fn section(lines: &[String], which: Which) -> Option<(usize, usize)> {
    let header = lines.iter().position(|l| is_header(l, which))?;
    let mut end = header + 1;
    while end < lines.len() && bullet_text(&lines[end]).is_some() {
        end += 1;
    }
    Some((header, end))
}

fn bullets(lines: &[String], which: Which) -> Vec<String> {
    section(lines, which).map_or_else(Vec::new, |(h, e)| {
        lines[h + 1..e]
            .iter()
            .filter_map(|l| bullet_text(l).map(str::to_string))
            .collect()
    })
}

/// The lines the person has in the box, bar the two the default text starts with.
fn parse_box(text: &str) -> BoxView {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let keep = |v: Vec<String>, stock: &str| -> Vec<String> {
        v.into_iter()
            .filter(|l| !l.eq_ignore_ascii_case(stock))
            .collect()
    };
    BoxView {
        more: keep(bullets(&lines, Which::More), DEFAULT_MORE_LINE),
        less: keep(bullets(&lines, Which::Less), DEFAULT_LESS_LINE),
    }
}

fn find_bullet(lines: &[String], which: Which, text: &str) -> Option<usize> {
    let (h, e) = section(lines, which)?;
    (h + 1..e).find(|&i| bullet_text(&lines[i]).is_some_and(|b| b.eq_ignore_ascii_case(text)))
}

fn add_bullet(lines: &mut Vec<String>, which: Which, text: &str) {
    match section(lines, which) {
        Some((_, end)) => lines.insert(end, format!("- {text}")),
        None => {
            while lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(format!("{}:", which.header()));
            lines.push(format!("- {text}"));
        }
    }
}

fn joined(lines: &[String]) -> String {
    lines.join("\n").trim().to_string()
}

/// Keep the box's "Show more of" / "Show less of" lines in step with what Pulse
/// has learned. Only lines Pulse wrote are ever removed. Returns the new text
/// when it changed.
fn sync_box(text: &str, state: &mut AutoState, more: &[String], less: &[String]) -> Option<String> {
    let current = text.trim();
    let base = if current.is_empty() {
        DEFAULT_FEED_INSTRUCTIONS.trim()
    } else {
        current
    };
    let mut lines: Vec<String> = base.lines().map(str::to_string).collect();

    // Lines are kept while their interest is among the stronger half again as many
    // as are written, so a topic at the edge doesn't come and go.
    let keep_more = &more[..more.len().min(MORE_MAX * 2)];
    for which in [Which::More, Which::Less] {
        let (tracked, keep) = match which {
            Which::More => (std::mem::take(&mut state.auto_more), keep_more),
            Which::Less => (std::mem::take(&mut state.auto_less), less),
        };
        let mut kept = Vec::new();
        for line in tracked {
            match find_bullet(&lines, which, &line) {
                None => state.suppress(&line),
                Some(i) => {
                    if keep.iter().any(|t| t.eq_ignore_ascii_case(&line)) {
                        kept.push(line);
                    } else {
                        lines.remove(i);
                    }
                }
            }
        }
        match which {
            Which::More => state.auto_more = kept,
            Which::Less => state.auto_less = kept,
        }
    }

    for (which, wanted, max) in [(Which::More, more, MORE_MAX), (Which::Less, less, LESS_MAX)] {
        for topic in wanted {
            let tracked = match which {
                Which::More => &state.auto_more,
                Which::Less => &state.auto_less,
            };
            if tracked.len() >= max {
                break;
            }
            let lower = topic.trim().to_lowercase();
            let seen = [Which::More, Which::Less]
                .iter()
                .flat_map(|w| bullets(&lines, *w))
                .any(|b| b.eq_ignore_ascii_case(topic) || names_topic(&b, topic));
            if seen || state.suppressed.contains(&lower) {
                continue;
            }
            let mut next = lines.clone();
            add_bullet(&mut next, which, topic);
            if joined(&next).chars().count() > FEED_INSTRUCTIONS_CAP {
                continue;
            }
            lines = next;
            match which {
                Which::More => state.auto_more.push(topic.clone()),
                Which::Less => state.auto_less.push(topic.clone()),
            }
        }
    }

    let out = joined(&lines);
    (out != base).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interests::{Interest, InterestSource};

    fn run(
        settings: &mut SourceSettings,
        state: &mut AutoState,
        setup: &str,
        topics: &[(&str, u8)],
        skipped: &[&str],
        box_text: &str,
        bias: &[(&str, i32)],
    ) -> Change {
        let topics: Vec<(String, u8)> = topics.iter().map(|(t, w)| (t.to_string(), *w)).collect();
        let skipped: Vec<String> = skipped.iter().map(|s| s.to_string()).collect();
        let bias: BTreeMap<String, i32> = bias.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        reconcile(
            settings,
            state,
            &Inputs {
                setup_text: setup,
                topics: &topics,
                skipped: &skipped,
                box_text,
                source_bias: &bias,
            },
        )
    }

    fn fresh() -> (SourceSettings, AutoState) {
        (SourceSettings::default(), AutoState::default())
    }

    #[test]
    fn a_fresh_install_with_no_setup_follows_the_whole_generic_list() {
        let (mut s, mut st) = fresh();
        let change = run(&mut s, &mut st, "", &[], &[], "", &[]);
        let listed = pulse_starter::all_sources().len();
        assert_eq!(change.sources_added, listed);
        assert_eq!(
            s.feeds.len() + s.subreddits.len() + s.repos.len() + s.channels.len(),
            listed
        );
        assert!(s.feeds.len() >= 150, "{} feeds", s.feeds.len());
        assert!(st.seeded);
        assert_eq!(st.managed.len(), listed);
        assert_eq!(change.prompt, None);
    }

    #[test]
    fn the_first_feeds_a_fresh_install_reads_come_from_many_areas() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        let areas: std::collections::BTreeSet<&str> = s
            .feeds
            .iter()
            .take(crate::pulse_sources::LIST_PER_RUN)
            .filter_map(|f| pulse_starter::pack_of(SourceKind::Rss, f).map(|p| p.id))
            .collect();
        assert_eq!(areas.len(), 16, "{areas:?}");
    }

    #[test]
    fn setup_answers_pick_their_areas_in_full_and_one_lead_for_the_rest() {
        let (mut s, mut st) = fresh();
        let setup = "Interests: PC gaming and woodworking\nGoals: learn Rust";
        run(&mut s, &mut st, setup, &[], &[], "", &[]);
        let count = |id: &str| {
            st.managed
                .iter()
                .filter(|m| m.pack.as_deref() == Some(id))
                .count()
        };
        assert_eq!(
            count("gaming"),
            pulse_starter::pack("gaming").unwrap().sources.len()
        );
        assert_eq!(
            count("howto"),
            pulse_starter::pack("howto").unwrap().sources.len()
        );
        assert_eq!(
            count("programming"),
            pulse_starter::pack("programming").unwrap().sources.len()
        );
        assert_eq!(count("sports"), 1);
        assert_eq!(count("world"), 1);
        assert!(s
            .feeds
            .contains(&"https://www.pcgamer.com/rss/".to_string()));
    }

    #[test]
    fn an_area_the_person_asked_for_less_of_is_never_followed() {
        let (mut s, mut st) = fresh();
        let box_text = "Keep it short.\n\nShow less of:\n- Sports";
        run(&mut s, &mut st, "", &[], &[], box_text, &[]);
        assert!(st
            .managed
            .iter()
            .all(|m| m.pack.as_deref() != Some("sports")));
        assert!(!s.subreddits.iter().any(|r| r == "nba"));
        assert!(s.subreddits.iter().any(|r| r == "worldnews"));
    }

    #[test]
    fn a_muted_interest_drops_the_sources_pulse_added_for_it() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        assert!(s.subreddits.iter().any(|r| r == "nba"));
        let change = run(&mut s, &mut st, "", &[], &["Sports"], "", &[]);
        assert_eq!(
            change.sources_dropped,
            pulse_starter::pack("sports").unwrap().sources.len()
        );
        assert!(!s.subreddits.iter().any(|r| r == "nba"));
        assert!(!s
            .feeds
            .contains(&"https://www.espn.com/espn/rss/news".to_string()));
        assert!(st.is_dropped(SourceKind::Reddit, "nba"));
    }

    #[test]
    fn muting_an_area_label_blocks_pulse_from_readding_that_pack() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        assert!(s.subreddits.iter().any(|r| r == "rust"));
        run(&mut s, &mut st, "", &[], &["Programming"], "", &[]);
        assert!(!s.subreddits.iter().any(|r| r == "rust"));
        assert!(!s
            .feeds
            .contains(&"https://blog.rust-lang.org/feed.xml".to_string()));
        run(&mut s, &mut st, "", &[], &["Programming"], "", &[]);
        assert!(
            !s.subreddits.iter().any(|r| r == "rust"),
            "a later pass does not put the muted pack back"
        );
        assert!(!s
            .feeds
            .contains(&"https://blog.rust-lang.org/feed.xml".to_string()));
    }

    #[test]
    fn sources_the_person_added_are_never_dropped() {
        let (mut s, mut st) = fresh();
        s.feeds.push("https://example.com/my-feed.xml".into());
        s.subreddits.push("nba".into());
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        run(
            &mut s,
            &mut st,
            "",
            &[],
            &["Sports"],
            "",
            &[("example.com", -4)],
        );
        assert!(s
            .feeds
            .contains(&"https://example.com/my-feed.xml".to_string()));
        assert!(s.subreddits.contains(&"nba".to_string()));
        assert!(!st.managed.iter().any(|m| m.entry == "nba"));
    }

    #[test]
    fn a_source_that_keeps_getting_not_this_is_dropped_and_stays_dropped() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        let url = "https://www.pcgamer.com/rss/";
        assert!(s.feeds.contains(&url.to_string()));
        let change = run(&mut s, &mut st, "", &[], &[], "", &[("pcgamer.com", -3)]);
        assert_eq!(change.sources_dropped, 1);
        assert!(!s.feeds.contains(&url.to_string()));
        let again = run(&mut s, &mut st, "", &[("PC gaming", 90)], &[], "", &[]);
        assert!(!s.feeds.contains(&url.to_string()));
        assert!(again.sources_added == 0, "{}", again.sources_added);
    }

    #[test]
    fn two_small_skips_do_not_drop_a_source() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        let change = run(&mut s, &mut st, "", &[], &[], "", &[("pcgamer.com", -2)]);
        assert_eq!(change.sources_dropped, 0);
        assert!(s
            .feeds
            .contains(&"https://www.pcgamer.com/rss/".to_string()));
    }

    #[test]
    fn an_area_that_keeps_getting_skipped_is_dropped_whole() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        let bias = [("espn.com", -2), ("r/nba", -2), ("bbc.co.uk", 0)];
        let change = run(&mut s, &mut st, "", &[], &[], "", &bias);
        assert_eq!(
            change.sources_dropped,
            pulse_starter::pack("sports").unwrap().sources.len()
        );
        assert!(!s.subreddits.iter().any(|r| r == "nba"));
        assert!(s.subreddits.iter().any(|r| r == "worldnews"));
    }

    #[test]
    fn a_source_the_person_removed_by_hand_is_not_added_back() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        s.feeds.retain(|f| f != "https://www.pcgamer.com/rss/");
        let change = run(&mut s, &mut st, "", &[("PC gaming", 90)], &[], "", &[]);
        assert_eq!(change.sources_added, 0);
        assert!(!s
            .feeds
            .contains(&"https://www.pcgamer.com/rss/".to_string()));
        assert!(st.is_dropped(SourceKind::Rss, "https://www.pcgamer.com/rss/"));
        assert!(!st
            .managed
            .iter()
            .any(|m| m.entry == "https://www.pcgamer.com/rss/"));
    }

    #[test]
    fn a_growing_interest_adds_the_rest_of_its_area() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "Interests: cooking", &[], &[], "", &[]);
        let space = pulse_starter::pack("space").unwrap();
        let has = |s: &SourceSettings, url: &str| s.feeds.iter().any(|f| f == url);
        assert!(has(&s, space.sources[0].1));
        assert!(!has(&s, "https://www.space.com/feeds/all"));
        let weak = run(&mut s, &mut st, "", &[("NASA", 30)], &[], "", &[]);
        assert_eq!(weak.sources_added, 0);
        let strong = run(&mut s, &mut st, "", &[("NASA", 60)], &[], "", &[]);
        assert_eq!(strong.sources_added, space.sources.len() - 1);
        assert!(has(&s, "https://www.space.com/feeds/all"));
    }

    #[test]
    fn a_pass_adds_at_most_twelve_sources_after_the_first() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "Interests: cooking", &[], &[], "", &[]);
        let change = run(
            &mut s,
            &mut st,
            "",
            &[("PC gaming", 90), ("Rust", 90)],
            &[],
            "",
            &[],
        );
        assert_eq!(change.sources_added, ADD_PER_RUN);
    }

    #[test]
    fn a_source_kind_that_is_switched_off_is_left_alone() {
        let (mut s, mut st) = fresh();
        s.reddit = false;
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        assert!(s.subreddits.is_empty());
        assert!(!s.feeds.is_empty());
    }

    #[test]
    fn a_followed_place_can_be_dropped_like_any_other_source_pulse_added() {
        let (mut s, mut st) = fresh();
        run(&mut s, &mut st, "", &[], &[], "", &[]);
        s.subreddits.push("rustgamedev".into());
        st.note_learned(SourceKind::Reddit, "rustgamedev");
        st.note_learned(SourceKind::Reddit, "RustGameDev");
        assert_eq!(
            st.managed
                .iter()
                .filter(|m| m.entry.eq_ignore_ascii_case("rustgamedev"))
                .count(),
            1
        );
        let change = run(&mut s, &mut st, "", &[], &[], "", &[("r/rustgamedev", -3)]);
        assert_eq!(change.sources_dropped, 1);
        assert!(!s.subreddits.iter().any(|r| r == "rustgamedev"));
    }

    #[test]
    fn strong_interests_become_show_more_lines_in_an_empty_box() {
        let (mut s, mut st) = fresh();
        let change = run(
            &mut s,
            &mut st,
            "",
            &[("Rust", 90), ("Linux gaming", 70)],
            &["Celebrity gossip"],
            "",
            &[],
        );
        let expected = format!(
            "{}\n- Rust\n- Linux gaming\n\nShow less of:\n- Anything I dismissed or marked Not this.\n- Celebrity gossip",
            DEFAULT_FEED_INSTRUCTIONS
                .trim()
                .split("\n\nShow less of:")
                .next()
                .unwrap()
        );
        assert_eq!(change.prompt.as_deref(), Some(expected.as_str()));
        assert_eq!(st.auto_more, vec!["Rust", "Linux gaming"]);
        assert_eq!(st.auto_less, vec!["Celebrity gossip"]);
    }

    #[test]
    fn nothing_learned_leaves_an_empty_box_empty() {
        let (mut s, mut st) = fresh();
        let change = run(&mut s, &mut st, "", &[], &[], "", &[]);
        assert_eq!(change.prompt, None);
    }

    #[test]
    fn the_box_the_person_wrote_keeps_their_words() {
        let (mut s, mut st) = fresh();
        let mine = "Only things about trains.\n\nShow more of:\n- Night trains\n\nShow less of:\n- Politics";
        let change = run(&mut s, &mut st, "", &[("Rust", 90)], &[], mine, &[]);
        assert_eq!(
            change.prompt.as_deref(),
            Some("Only things about trains.\n\nShow more of:\n- Night trains\n- Rust\n\nShow less of:\n- Politics")
        );
    }

    #[test]
    fn a_line_pulse_wrote_and_the_person_deleted_never_comes_back() {
        let (mut s, mut st) = fresh();
        let first = run(&mut s, &mut st, "", &[("Rust", 90)], &[], "", &[]);
        let written = first.prompt.unwrap();
        let edited = written.replace("- Rust\n", "");
        assert!(!edited.contains("Rust"));
        let next = run(&mut s, &mut st, "", &[("Rust", 90)], &[], &edited, &[]);
        assert_eq!(next.prompt, None);
        assert_eq!(st.suppressed, vec!["rust"]);
        assert!(st.auto_more.is_empty());
    }

    #[test]
    fn a_line_the_person_reworded_is_left_as_they_wrote_it() {
        let (mut s, mut st) = fresh();
        let first = run(&mut s, &mut st, "", &[("Rust", 90)], &[], "", &[]);
        let edited = first
            .prompt
            .unwrap()
            .replace("- Rust", "- Rust and embedded");
        let next = run(&mut s, &mut st, "", &[("Rust", 90)], &[], &edited, &[]);
        assert_eq!(next.prompt, None);
        assert!(edited.contains("- Rust and embedded"));
    }

    #[test]
    fn a_line_pulse_wrote_is_removed_when_the_interest_fades() {
        let (mut s, mut st) = fresh();
        let first = run(
            &mut s,
            &mut st,
            "",
            &[("Rust", 90), ("Chess", 80)],
            &[],
            "",
            &[],
        );
        let written = first.prompt.unwrap();
        let later = run(&mut s, &mut st, "", &[("Rust", 90)], &[], &written, &[]);
        let expected = written.replace("- Chess\n", "");
        assert_eq!(later.prompt.as_deref(), Some(expected.as_str()));
        assert_eq!(st.auto_more, vec!["Rust"]);
    }

    #[test]
    fn a_topic_the_person_already_named_is_not_written_twice() {
        let (mut s, mut st) = fresh();
        let mine = "Show more of:\n- Rust releases and tooling";
        let change = run(&mut s, &mut st, "", &[("Rust", 90)], &[], mine, &[]);
        assert_eq!(change.prompt, None);
        assert!(st.auto_more.is_empty());
    }

    #[test]
    fn a_topic_the_person_asked_for_less_of_is_not_added_to_show_more() {
        let (mut s, mut st) = fresh();
        let mine = "Show less of:\n- Crypto";
        let change = run(&mut s, &mut st, "", &[("Crypto", 90)], &[], mine, &[]);
        assert_eq!(change.prompt, None);
    }

    #[test]
    fn the_box_never_grows_past_its_cap() {
        let (mut s, mut st) = fresh();
        let filler = "x".repeat(FEED_INSTRUCTIONS_CAP - 30);
        let mine = format!("{filler}\n\nShow more of:\n- a");
        let change = run(
            &mut s,
            &mut st,
            "",
            &[("A very long interest name here", 90)],
            &[],
            &mine,
            &[],
        );
        assert_eq!(change.prompt, None);
        assert!(st.auto_more.is_empty());
    }

    #[test]
    fn at_most_eight_lines_of_each_kind_are_written() {
        let (mut s, mut st) = fresh();
        let names: Vec<String> = (0..12).map(|i| format!("Topic{i}")).collect();
        let topics: Vec<(&str, u8)> = names.iter().map(|n| (n.as_str(), 80)).collect();
        let change = run(&mut s, &mut st, "", &topics, &[], "", &[]);
        let text = change.prompt.unwrap();
        assert_eq!(text.matches("- Topic").count(), MORE_MAX);
        assert_eq!(st.auto_more.len(), MORE_MAX);
    }

    #[test]
    fn running_twice_with_nothing_new_changes_nothing() {
        let (mut s, mut st) = fresh();
        let first = run(&mut s, &mut st, "", &[("Rust", 90)], &["Gossip"], "", &[]);
        let text = first.prompt.unwrap();
        let before = (s.clone(), st.clone());
        let again = run(
            &mut s,
            &mut st,
            "",
            &[("Rust", 90)],
            &["Gossip"],
            &text,
            &[],
        );
        assert_eq!(again, Change::default());
        assert_eq!((s, st), before);
    }

    #[test]
    fn learned_topics_split_interests_from_skipped_ones() {
        let mut profile = InterestProfile::default();
        let mk = |topic: &str, weight: u8, source, muted| Interest {
            topic: topic.into(),
            weight,
            source,
            pinned: false,
            muted,
            last_seen_ms: 0,
        };
        profile.topics = vec![
            mk("Rust", 80, InterestSource::Explicit, false),
            mk("Celebrity gossip", 30, InterestSource::Memory, false),
            mk("Cricket", 70, InterestSource::Explicit, true),
            mk("Linux gaming", 70, InterestSource::Explicit, false),
        ];
        let (topics, skipped) = learned_topics(&profile);
        assert_eq!(
            topics,
            vec![("Rust".to_string(), 80), ("Linux gaming".to_string(), 70)]
        );
        assert_eq!(skipped, vec!["Celebrity gossip", "Cricket"]);
    }

    #[test]
    fn state_round_trips_through_its_file() {
        let dir = std::env::temp_dir().join(format!("grokhub-auto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), AutoState::default());
        let mut st = AutoState {
            seeded: true,
            ..AutoState::default()
        };
        st.auto_more.push("Rust".into());
        st.note_learned(SourceKind::Reddit, "rust");
        save(&dir, &st).unwrap();
        assert_eq!(load(&dir), st);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
