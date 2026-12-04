//! Scan rollups: what a file or browsing-history grant may teach about the
//! user. At most [`ROLLUP_SLOTS`] summary facts per grant, built from known
//! markers only (game installs, site topics). Never a path, file name,
//! document title, host or URL. Each slot has a stable id per grant and is
//! updated in place, so a rescan never adds a row.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use super::schema::{Category, NodeDraft, NodeType, Profile, Sensitivity};
use super::store::AmrStore;
use super::AmrError;

/// Most summary facts one grant writes.
pub const ROLLUP_SLOTS: usize = 3;
/// `source` of a folder grant's rollup. Not hidden on Personal.
pub const FILES_ROLLUP_SOURCE: &str = "scope-summary:files";
/// `source` of a browsing-history grant's rollup. Not hidden on Personal.
pub const HISTORY_ROLLUP_SOURCE: &str = "scope-summary:browser_history";
/// `source` of the game library's playtime rollup. Not hidden on Personal.
pub const LIBRARY_ROLLUP_SOURCE: &str = "scope-summary:library";
/// The scope key the library rollup's slots are named by.
pub const LIBRARY_ROLLUP_KEY: &str = "library";
/// `source` of the How to help lines learned from chat reactions.
pub const REACTIONS_ROLLUP_SOURCE: &str = "scope-summary:reactions";
/// The scope key the reactions rollup's slots are named by.
pub const REACTIONS_ROLLUP_KEY: &str = "reactions";
/// Each reply tone tag ([`crate::chat_meta::tone_features`], plus `fun` and
/// `clarity`) with its line when reactions favor it, then when they don't.
const TONE_LINES: [(&str, &str, &str); 7] = [
    (
        "short",
        "Short, direct replies land well",
        "Very short replies tend to miss",
    ),
    (
        "long",
        "Long, detailed write-ups land well",
        "Long write-ups tend to miss",
    ),
    (
        "code",
        "Code-first answers land well",
        "Code-heavy answers tend to miss",
    ),
    (
        "list",
        "Answers set out as lists land well",
        "List-heavy answers tend to miss",
    ),
    (
        "emoji",
        "Replies with emoji land well",
        "Emoji-heavy replies tend to miss",
    ),
    ("fun", "A bit of humor lands well", "Jokes tend to miss"),
    (
        "clarity",
        "Clear, plain answers land well",
        "Answers need to be clearer and plainer",
    ),
];
/// Minutes played that make a library game one the user plays.
const PLAYED_MINUTES: u64 = 10 * 60;
/// A game not played for this long is left out, as a games fact goes stale.
const PLAYED_WITHIN_DAYS: u64 = 365;
/// Visits to one topic's sites that make it "often".
const OFTEN_VISITS: u64 = 10;
/// Most game titles one files rollup names.
const TITLES_MAX: usize = 6;
const ROLLUP_CONFIDENCE: f32 = 0.9;

/// `scope-<12 hex>` from the scope key and the item.
pub fn scope_node_id(scope_key: &str, item: &str) -> String {
    let digest = Sha256::digest(format!("{scope_key}\n{item}").as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("scope-{hex}")
}

/// Game folders that are their own install root.
const GAME_DIRS: &[&str] = &[
    "World of Warcraft",
    "Diablo IV",
    "Diablo III",
    "Overwatch",
    "StarCraft II",
    "Hearthstone",
    "Call of Duty",
];
/// Folders a launcher keeps next to its games.
const NOT_GAMES: &[&str] = &[
    "Launcher",
    "DirectXRedist",
    "EpicOnlineServices",
    "Steamworks Shared",
    "Galaxy",
];

/// The game a path is inside, from known install markers only:
/// `steamapps/common/<Title>`, `Epic Games/<Title>`, `GOG Games/<Title>`,
/// `GOG Galaxy/Games/<Title>`, or a known game folder. `None` for anything
/// else, documents included.
pub fn game_title(components: &[&str]) -> Option<String> {
    let lower: Vec<String> = components.iter().map(|c| c.to_lowercase()).collect();
    let after = |marker: &[&str]| -> Option<&str> {
        let n = marker.len();
        (0..lower.len().saturating_sub(n)).find_map(|i| {
            (0..n)
                .all(|k| lower[i + k] == marker[k])
                .then(|| components[i + n])
        })
    };
    let title = after(&["steamapps", "common"])
        .or_else(|| after(&["epic games"]))
        .or_else(|| after(&["gog galaxy", "games"]))
        .or_else(|| after(&["gog games"]))
        .or_else(|| {
            components
                .iter()
                .find(|c| GAME_DIRS.iter().any(|g| g.eq_ignore_ascii_case(c)))
                .copied()
        })?;
    let title = title.trim();
    let clean = !title.is_empty()
        && !title.contains(['/', '\\', '.'])
        && !NOT_GAMES.iter().any(|n| n.eq_ignore_ascii_case(title));
    clean.then(|| title.to_string())
}

/// Where a grant's games are: its drive letter (`D:`), else
/// `this computer`. A folder's own name is never used: it can be a person's.
pub fn drive_label(dir: &str) -> String {
    let bytes = dir.trim().as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("{}:", (bytes[0] as char).to_ascii_uppercase())
    } else {
        "this computer".into()
    }
}

/// "Has A and B installed on D:", titles sorted. `None` with no titles.
pub fn files_rollup_line(titles: &BTreeSet<String>, label: &str) -> Option<String> {
    let named: Vec<&str> = titles.iter().take(TITLES_MAX).map(String::as_str).collect();
    let more = titles.len().saturating_sub(TITLES_MAX);
    let list = match (named.as_slice(), more) {
        ([], _) => return None,
        ([one], 0) => (*one).to_string(),
        (names, 0) => {
            let (last, rest) = names.split_last()?;
            format!("{} and {last}", rest.join(", "))
        }
        (names, more) => format!("{} and {more} more", names.join(", ")),
    };
    Some(format!("Has {list} installed on {label}"))
}

/// One summary fact for a rollup slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollupFact {
    pub line: String,
    pub category: Category,
    /// Names the line may leave out (every game title a folder holds, past
    /// the six the line names), kept as the fact's aliases.
    pub aliases: Vec<String>,
}

/// At most [`ROLLUP_SLOTS`] "Plays <title>" facts (games) from the game
/// library: titles with at least 10 hours played and last played within a
/// year of `now_ms`, most played first. The hours stay out of the line, so
/// more play never rewrites it; a game with no last-played time is left out.
pub fn library_rollup(games: &[crate::steam::SteamGame], now_ms: u64) -> Vec<RollupFact> {
    let now_s = now_ms / 1000;
    let mut played: Vec<(&str, u64)> = games
        .iter()
        .filter(|g| {
            g.playtime_min >= PLAYED_MINUTES
                && g.last_played > 0
                && now_s.saturating_sub(g.last_played) <= PLAYED_WITHIN_DAYS * 86_400
        })
        .map(|g| (g.name.trim(), g.playtime_min))
        .filter(|(name, _)| !name.is_empty())
        .collect();
    played.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut out: Vec<RollupFact> = Vec::new();
    for (name, _) in played {
        let line = format!("Plays {name}");
        if out.len() < ROLLUP_SLOTS && out.iter().all(|f| f.line != line) {
            out.push(RollupFact {
                line,
                category: Category::Games,
                aliases: Vec::new(),
            });
        }
    }
    out
}

/// Site topics by a host label. Only the topic ever reaches a fact.
const TOPICS: &[(&str, &[&str])] = &[
    (
        "PC hardware news",
        &[
            "tomshardware",
            "anandtech",
            "techpowerup",
            "guru3d",
            "overclock3d",
            "kitguru",
            "videocardz",
            "wccftech",
            "notebookcheck",
            "servethehome",
        ],
    ),
    (
        "PC gaming news",
        &[
            "pcgamer",
            "rockpapershotgun",
            "pcgamesn",
            "ign",
            "gamespot",
            "kotaku",
            "polygon",
            "eurogamer",
            "gamesradar",
        ],
    ),
    (
        "tech news",
        &["theverge", "arstechnica", "engadget", "techcrunch", "wired"],
    ),
    (
        "programming sites",
        &["stackoverflow", "github", "gitlab", "stackexchange"],
    ),
];

/// At most [`ROLLUP_SLOTS`] facts from one browser's hosts and visit
/// counts: up to two "Often reads <topic>" lines (habits), then "Uses
/// <browser>". No host, URL or title is ever in a line.
pub fn history_rollup(browser: &str, hosts: &[(String, u64)]) -> Vec<RollupFact> {
    if hosts.iter().all(|(_, visits)| *visits == 0) {
        return Vec::new();
    }
    let mut by_topic: BTreeMap<&str, u64> = BTreeMap::new();
    for (host, visits) in hosts {
        let labels: Vec<String> = host.split('.').map(str::to_ascii_lowercase).collect();
        if let Some((topic, _)) = TOPICS
            .iter()
            .find(|(_, keys)| labels.iter().any(|l| keys.contains(&l.as_str())))
        {
            *by_topic.entry(topic).or_default() += visits;
        }
    }
    let mut topics: Vec<(&str, u64)> = by_topic
        .into_iter()
        .filter(|(_, visits)| *visits >= OFTEN_VISITS)
        .collect();
    topics.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut out: Vec<RollupFact> = topics
        .into_iter()
        .take(ROLLUP_SLOTS - 1)
        .map(|(topic, _)| RollupFact {
            line: format!("Often reads {topic}"),
            category: Category::Habits,
            aliases: Vec::new(),
        })
        .collect();
    out.push(RollupFact {
        line: format!("Uses {browser}"),
        category: Category::About,
        aliases: Vec::new(),
    });
    out
}

/// At most [`ROLLUP_SLOTS`] How to help lines from the learn engine's
/// `tone:*` beliefs (chat reactions and quoted replies): the surest beliefs
/// at or above the suggest bar ([`crate::learn::ladder::SUGGEST_AT`]), in
/// [`TONE_LINES`] order so a slot only moves when a tag joins or leaves.
/// Only fixed lines are written, never a word of an answer.
pub fn reactions_rollup<'a>(
    beliefs: impl IntoIterator<Item = (&'a crate::learn::Subject, &'a crate::learn::Belief)>,
    now_ms: u64,
) -> Vec<RollupFact> {
    let mut sure: Vec<(f32, usize, &str)> = beliefs
        .into_iter()
        .filter_map(|(key, belief)| {
            let tag = key.as_str().strip_prefix("tone:")?;
            let at = TONE_LINES.iter().position(|(t, ..)| *t == tag)?;
            let confidence = belief.confidence(now_ms);
            if confidence < crate::learn::ladder::SUGGEST_AT {
                return None;
            }
            let (_, liked, missed) = TONE_LINES[at];
            Some((
                confidence,
                at,
                if belief.leans_yes()? { liked } else { missed },
            ))
        })
        .collect();
    sure.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    sure.truncate(ROLLUP_SLOTS);
    sure.sort_by_key(|(_, at, _)| *at);
    sure.into_iter()
        .map(|(_, _, line)| RollupFact {
            line: line.to_string(),
            category: Category::HowToHelp,
            aliases: Vec::new(),
        })
        .collect()
}

/// What [`write_rollups`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RollupWrite {
    /// Slots written new or with a changed line.
    pub written: usize,
    /// Slots whose line was seen again (`evidence` went up).
    pub seen: usize,
}

/// Put `facts` in the grant's rollup slots: a new slot is written, the same
/// line seen again gains evidence, a changed line is replaced in place, and
/// a slot with no fact left is deleted. A slot the user forgot stays
/// forgotten. Sealed at rest like every scope fact.
pub fn write_rollups(
    store: &AmrStore,
    scope_key: &str,
    source: &str,
    facts: &[RollupFact],
    consent_ref: &str,
    now_ms: u64,
) -> Result<RollupWrite, AmrError> {
    let stamp = crate::oauth::unix_ms_to_rfc3339(now_ms);
    let mut done = RollupWrite::default();
    for slot in 0..ROLLUP_SLOTS {
        let id = scope_node_id(scope_key, &format!("rollup-{}", slot + 1));
        let fact = facts.get(slot);
        if store.is_forgotten(&id) {
            continue;
        }
        let Some(fact) = fact else {
            if store.has_node(&id) {
                store.purge(&id)?;
            }
            continue;
        };
        if store.has_node(&id) {
            let mut node = store
                .live_node(&id)
                .ok_or_else(|| AmrError::Paused("private memory is locked".into()))?;
            if node.body.trim() == fact.line {
                store.touch(&id, now_ms)?;
                done.seen += 1;
                continue;
            }
            node.body = format!("{}\n", fact.line);
            node.updated = stamp.clone();
            node.profile.category = Some(fact.category);
            node.profile.aliases = fact.aliases.clone();
            super::lexicon::fill(&mut node.profile, &node.body, &[]);
            node.add_evidence(1);
            node.profile.last_seen = stamp.clone();
            store.rewrite(&node)?;
            done.written += 1;
            continue;
        }
        let draft = NodeDraft {
            id,
            node_type: NodeType::Fact,
            created: stamp.clone(),
            updated: stamp.clone(),
            source: source.to_string(),
            confidence: ROLLUP_CONFIDENCE,
            tags: vec!["summary".into()],
            body: format!("{}\n", fact.line),
            sensitivity: Sensitivity::Personal,
            consent_ref: consent_ref.to_string(),
        };
        let profile = Profile {
            category: Some(fact.category),
            aliases: fact.aliases.clone(),
            ..Profile::default()
        };
        store.remember_profile(&draft, &profile)?;
        done.written += 1;
    }
    Ok(done)
}
