//! The labeled asks, scripted sessions and machines the replay runs.

use nyx_core::local_facts::routing::{self, Level as Core};
use serde::{Deserialize, Serialize};

const ASKS: &str = include_str!("../../../tests/fixtures/route_replay/asks.txt");
const SESSIONS: &str = include_str!("../../../tests/fixtures/route_replay/sessions.txt");
const MACHINES: &str = include_str!("../../../tests/fixtures/route_replay/machines.json");
pub(super) const SUCCESS: &str =
    include_str!("../../../tests/fixtures/route_replay/task_success.json");

const DEFAULT_GAP_SECS: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Domain {
    Chat,
    Writing,
    Agentic,
    Code,
    Reasoning,
    LongContext,
}

pub(super) const DOMAINS: [(&str, Domain); 6] = [
    ("chat", Domain::Chat),
    ("writing", Domain::Writing),
    ("agentic", Domain::Agentic),
    ("code", Domain::Code),
    ("reasoning", Domain::Reasoning),
    ("long_context", Domain::LongContext),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Level {
    Light,
    Standard,
    Heavy,
    Extreme,
}

pub(super) const LEVELS: [(&str, Level); 4] = [
    ("light", Level::Light),
    ("standard", Level::Standard),
    ("heavy", Level::Heavy),
    ("extreme", Level::Extreme),
];

impl Level {
    /// The skill a model needs for this level.
    pub(super) fn required(self) -> u8 {
        let level = [Core::Light, Core::Standard, Core::Heavy, Core::Extreme][self as usize];
        routing::current().thresholds().required(level)
    }

    /// Tokens a typical reply at this level takes.
    pub(super) fn reply_tokens(self) -> u64 {
        match self {
            Level::Light => 150,
            Level::Standard => 400,
            Level::Heavy => 1_200,
            Level::Extreme => 2_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Relation {
    New,
    Continuation,
    Ack,
    Correction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Fault {
    #[default]
    None,
    /// The first local call fails.
    Once,
    /// Every local call in the turn fails.
    All,
    /// Tool errors strike out the first local model.
    Strike,
    /// The local reply fails verification.
    Verify,
    /// The engine is down and won't start.
    Dead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Scripted {
    pub(super) text: String,
    pub(super) domain: Domain,
    pub(super) level: Level,
    pub(super) relation: Relation,
    pub(super) gap_secs: u64,
    pub(super) steps: u32,
    pub(super) tools: bool,
    pub(super) images: u32,
    pub(super) history: u64,
    pub(super) doc: u64,
    pub(super) fault: Fault,
    pub(super) game: bool,
    pub(super) busy: bool,
    pub(super) cpu: u8,
    pub(super) low_mem: bool,
    pub(super) online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Session {
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) project: bool,
    pub(super) turns: Vec<Scripted>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Gpu {
    None,
    Igpu,
    Discrete,
    Unified,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Machine {
    pub(super) name: String,
    pub(super) tier: u8,
    pub(super) os: String,
    pub(super) gpu: Gpu,
    pub(super) vram_mb: u64,
    pub(super) ram_mb: u64,
    pub(super) cores: u32,
    pub(super) ctx: u32,
    pub(super) prefill_tok_s: u64,
    pub(super) decode_tok_s: u64,
    pub(super) load_ms_per_gb: u64,
    pub(super) models: Vec<String>,
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

fn find<T: Copy>(table: &[(&str, T)], word: &str) -> Option<T> {
    table.iter().find(|(w, _)| *w == word).map(|(_, v)| *v)
}

fn parse(line: &str, prev: Option<&Scripted>) -> Scripted {
    let bad = || -> ! { panic!("bad fixture line: {line}") };
    let (head, text) = line.split_once(" | ").unwrap_or_else(|| bad());
    let mut words = head.split_whitespace();
    let first = words.next().unwrap_or_else(|| bad());
    let (domain, level, relation) = match find(&DOMAINS, first) {
        Some(d) => {
            let level = words.next().and_then(|w| find(&LEVELS, w));
            (d, level.unwrap_or_else(|| bad()), Relation::New)
        }
        None => {
            let relation = match first {
                "cont" => Relation::Continuation,
                "ack" => Relation::Ack,
                "fix" => Relation::Correction,
                _ => bad(),
            };
            let p = prev.unwrap_or_else(|| bad());
            (p.domain, p.level, relation)
        }
    };
    let mut t = Scripted {
        text: text.to_string(),
        domain,
        level,
        relation,
        gap_secs: DEFAULT_GAP_SECS,
        steps: 0,
        tools: false,
        images: 0,
        history: 0,
        doc: 0,
        fault: Fault::None,
        game: false,
        busy: false,
        cpu: 10,
        low_mem: false,
        online: false,
    };
    for word in words {
        let (key, value) = word.split_once('=').unwrap_or((word, ""));
        let num = || value.parse::<u64>().unwrap_or_else(|_| bad());
        match (key, value) {
            ("gap", _) => t.gap_secs = num(),
            ("steps", _) => t.steps = num() as u32,
            ("tools", "") => t.tools = true,
            ("img", _) => t.images = num() as u32,
            ("ctx", _) => t.history = num(),
            ("doc", _) => t.doc = num(),
            ("cpu", _) => t.cpu = num() as u8,
            ("fail", "once") => t.fault = Fault::Once,
            ("fail", "all") => t.fault = Fault::All,
            ("strike", "") => t.fault = Fault::Strike,
            ("verify", "") => t.fault = Fault::Verify,
            ("dead", "") => t.fault = Fault::Dead,
            ("game", "") => t.game = true,
            ("busy", "") => t.busy = true,
            ("lowmem", "") => t.low_mem = true,
            ("online", "") => t.online = true,
            _ => bad(),
        }
    }
    t.tools |= t.steps > 0;
    t
}

pub(super) fn asks() -> Vec<Scripted> {
    lines(ASKS).map(|l| parse(l, None)).collect()
}

pub(super) fn sessions() -> Vec<Session> {
    let mut all: Vec<Session> = Vec::new();
    for line in lines(SESSIONS) {
        if let Some(head) = line.strip_prefix("== ") {
            let words: Vec<&str> = head.split_whitespace().collect();
            let (name, kind, project) = match words[..] {
                [name, kind] => (name, kind, false),
                [name, kind, "project"] => (name, kind, true),
                _ => panic!("bad session head: {line}"),
            };
            assert!(["healthy", "errors", "pressure"].contains(&kind), "{line}");
            all.push(Session {
                name: name.into(),
                kind: kind.into(),
                project,
                turns: Vec::new(),
            });
        } else {
            let s = all.last_mut().expect("a session head first");
            let t = parse(line, s.turns.last());
            s.turns.push(t);
        }
    }
    all
}

pub(super) fn machines() -> Vec<Machine> {
    serde_json::from_str(MACHINES).expect("machines.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_replay_fixtures_cover_the_suite() {
        let asks = asks();
        assert!(asks.len() >= 150, "{} asks", asks.len());
        for (name, d) in DOMAINS {
            assert!(asks.iter().any(|a| a.domain == d), "{name}");
        }
        for (name, l) in LEVELS {
            assert!(asks.iter().any(|a| a.level == l), "{name}");
        }
        let sessions = sessions();
        assert_eq!(sessions.len(), 12);
        for s in &sessions {
            assert!(s.turns.len() >= 30, "{}", s.name);
            if s.kind == "healthy" {
                assert!(s.turns.iter().all(|t| t.doc <= 20_000), "{}", s.name);
            }
        }
        let names: Vec<String> = machines().into_iter().map(|m| m.name).collect();
        assert_eq!(
            names,
            ["tier0", "tier1", "tier2", "tier3", "cpu_only", "unified", "no_local"]
        );
    }

    #[test]
    fn route_replay_follow_ups_inherit_the_task() {
        let first = parse("code heavy gap=90 steps=3 | fix the parser", None);
        assert_eq!(first.domain, Domain::Code);
        assert_eq!(first.level.required(), 75);
        assert_eq!((first.gap_secs, first.steps, first.tools), (90, 3, true));
        let next = parse("fix fail=once | still broken", Some(&first));
        assert_eq!(next.relation, Relation::Correction);
        assert_eq!((next.domain, next.level), (Domain::Code, Level::Heavy));
        assert_eq!((next.gap_secs, next.fault), (20, Fault::Once));
        assert_eq!(next.text, "still broken");
    }

    #[test]
    #[should_panic(expected = "bad fixture line")]
    fn route_replay_rejects_unknown_flags() {
        parse("chat light gapp=3 | hi", None);
    }
}
