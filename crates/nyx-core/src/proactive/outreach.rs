//! Proactive conversation starters: whether Nyx may start a chat now, and which one.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{unit, Candidate, CandidateClass, CandidateSource, DAY_MS, HOUR_MS};
use crate::local_profile::PowerInfo;

pub const FILE_NAME: &str = "proactive-conversations.json";
pub const MAX_TOASTS_PER_DAY: u32 = 2;
pub const QUNS_ACCEPTS_NOTIFICATIONS: i32 = 5;
const ACTIVE_SECS: u64 = 60;
const AWAY_SECS: u64 = 15 * 60;
const KEEP_MS: u64 = 14 * DAY_MS;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dial {
    Off,
    DigestOnly,
    #[default]
    Balanced,
    Proactive,
}

impl Dial {
    /// Minimum value, conversations per day, and the gap between conversations.
    fn limits(self) -> Option<(f64, u32, u64)> {
        match self {
            Self::Off => None,
            Self::DigestOnly => Some((0.40, 1, 0)),
            Self::Balanced => Some((0.40, 2, 4 * HOUR_MS)),
            Self::Proactive => Some((0.30, 3, 2 * HOUR_MS)),
        }
    }

    pub fn allows_toasts(self) -> bool {
        matches!(self, Self::Balanced | Self::Proactive)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Presence {
    pub busy: bool,
    pub idle_secs: Option<u64>,
    pub on_battery: bool,
    pub low_power: bool,
}

impl Presence {
    pub fn from_power(mut self, power: Option<&PowerInfo>) -> Self {
        if let Some(p) = power {
            self.on_battery = p.battery && !p.on_ac;
            self.low_power =
                self.on_battery && (p.power_saver || p.percent.is_some_and(|n| n <= 20));
        }
        self
    }
}

/// Windows accepts proactive outreach only in `QUNS_ACCEPTS_NOTIFICATIONS`.
/// A signal that cannot be read holds outreach.
pub fn windows_presence(
    notification: Option<i32>,
    idle_secs: Option<u64>,
    power: Option<&PowerInfo>,
    gaming: bool,
) -> Presence {
    Presence {
        busy: gaming
            || notification != Some(QUNS_ACCEPTS_NOTIFICATIONS)
            || idle_secs.is_none()
            || power.is_none(),
        idle_secs,
        ..Presence::default()
    }
    .from_power(power)
}

#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub now_ms: u64,
    /// Local calendar day.
    pub day: &'a str,
    pub quiet: bool,
    /// A chat is running, the app is halted, or another scheduler owns the work.
    pub blocked: bool,
    pub presence: Presence,
    pub away_hour: bool,
    pub toasts_sent: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Off,
    Quiet,
    Busy,
    Away,
    LowPower,
    Backoff,
    DailyCap,
    Spacing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outreach {
    pub conversation_id: String,
    pub title: String,
    pub text: String,
    pub provenance: String,
    pub created_ms: u64,
    /// Whether this outreach used one of the day's toast slots.
    pub notify: bool,
    /// False while the chat is being written, so a crash is not read as a dismissal.
    #[serde(default = "delivered_default")]
    pub delivered: bool,
}

fn delivered_default() -> bool {
    true
}

impl Outreach {
    pub fn message(&self) -> String {
        format!("{}\n\n{}", self.text, self.provenance)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    key: String,
    at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub dial: Dial,
    day: String,
    sent_today: u32,
    last_sent_ms: u64,
    pub dismissals: u32,
    pub backoff_until: u64,
    seen: Vec<Seen>,
    pub pending: Vec<Outreach>,
}

/// Collapse text to one line and cap its length.
pub fn line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max {
        return joined;
    }
    let mut cut: String = joined.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn key(topic: &str) -> String {
    let normalized = topic
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    hex::encode(&digest[..12])
}

fn provenance(c: &Candidate) -> String {
    let source = match c.source {
        CandidateSource::Pulse => "an update on Pulse",
        CandidateSource::Workboard => "your workboard",
        CandidateSource::AutomationHealth => "your automations",
        CandidateSource::Calendar => "your calendar",
        CandidateSource::Mail => "your mail",
        CandidateSource::SystemState => "your computer's status",
        CandidateSource::Spans => "a recent task",
        CandidateSource::UserModel => "your saved preferences",
        CandidateSource::Objectives => "your goals",
        CandidateSource::Anticipation => "an earlier conversation",
    };
    let why = line(&c.why, 180);
    if why.is_empty() {
        format!("Why I'm reaching out: {source}.")
    } else {
        format!("Why I'm reaching out: {source}. {why}")
    }
}

fn opener(c: &Candidate) -> String {
    if let Some(ask) = c.ask.as_deref().filter(|s| !s.trim().is_empty()) {
        return line(ask, 300);
    }
    let action = line(&c.action, 240);
    let action = action.trim_end_matches(['.', '?']);
    format!("Should we {action}?")
}

fn safe(c: &Candidate) -> bool {
    c.class == CandidateClass::Soft
        && !c.topic.trim().is_empty()
        && !c.action.trim().is_empty()
        && [
            Some(c.action.as_str()),
            Some(c.topic.as_str()),
            Some(c.why.as_str()),
            c.ask.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(|s| crate::redact::redact_secrets(s) == s)
}

impl State {
    fn today(&self, day: &str) -> u32 {
        if self.day == day {
            self.sent_today
        } else {
            0
        }
    }

    /// Hard gates, checked before any candidate is read.
    pub fn hold(&self, cx: &Context<'_>) -> Option<Hold> {
        let Some((_, per_day, gap)) = self.dial.limits() else {
            return Some(Hold::Off);
        };
        if cx.quiet {
            return Some(Hold::Quiet);
        }
        if cx.blocked || cx.presence.busy {
            return Some(Hold::Busy);
        }
        if cx.presence.idle_secs.is_some_and(|s| s >= AWAY_SECS) {
            return Some(Hold::Away);
        }
        if cx.presence.low_power {
            return Some(Hold::LowPower);
        }
        if cx.now_ms < self.backoff_until {
            return Some(Hold::Backoff);
        }
        if self.today(cx.day) >= per_day
            || (self.dial == Dial::Balanced && cx.toasts_sent >= MAX_TOASTS_PER_DAY)
        {
            return Some(Hold::DailyCap);
        }
        if self.last_sent_ms != 0 && cx.now_ms.saturating_sub(self.last_sent_ms) < gap {
            return Some(Hold::Spacing);
        }
        None
    }

    /// Choose and record one outreach. The caller persists this state before delivering it.
    pub fn start(&mut self, candidates: Vec<Candidate>, cx: &Context<'_>) -> Option<Outreach> {
        if self.hold(cx).is_some() {
            return None;
        }
        let (threshold, _, _) = self.dial.limits()?;
        let mut interruption = 0.0;
        if cx.presence.idle_secs.is_some_and(|s| s < ACTIVE_SECS) {
            interruption += 0.30;
        }
        if cx.presence.on_battery {
            interruption += 0.10;
        }
        if cx.away_hour {
            interruption += 0.15;
        }
        let required = threshold + interruption;
        let mut ranked: Vec<(f64, Candidate)> = candidates
            .into_iter()
            .filter(safe)
            .filter(|c| {
                let k = key(&c.topic);
                !self
                    .seen
                    .iter()
                    .any(|s| s.key == k && cx.now_ms.saturating_sub(s.at) < KEEP_MS)
            })
            .map(|c| (unit(c.value) * unit(c.confidence), c))
            .filter(|(value, _)| *value > 0.0 && *value >= required)
            .collect();
        ranked.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then(a.1.topic.cmp(&b.1.topic))
                .then(a.1.action.cmp(&b.1.action))
        });
        let mut chosen: Vec<Candidate> = Vec::new();
        let digest = self.dial == Dial::DigestOnly;
        for (_, c) in ranked {
            if chosen.iter().any(|k| {
                key(&k.topic) == key(&c.topic) || crate::ideas::same_topic(&k.topic, &c.topic)
            }) {
                continue;
            }
            chosen.push(c);
            if chosen.len() >= if digest { 3 } else { 1 } {
                break;
            }
        }
        let first = chosen.first()?;
        let (title, text, provenance) = if digest {
            (
                "Daily check-in".to_string(),
                chosen
                    .iter()
                    .map(|c| format!("- {}", opener(c)))
                    .collect::<Vec<_>>()
                    .join("\n"),
                format!(
                    "Why I'm reaching out: your daily digest of {}.",
                    if chosen.len() == 1 {
                        line(&first.topic, 120)
                    } else {
                        format!("{} open topics", chosen.len())
                    }
                ),
            )
        } else {
            (line(&first.topic, 80), opener(first), provenance(first))
        };
        let notify = self.dial.allows_toasts() && cx.toasts_sent < MAX_TOASTS_PER_DAY;
        let id = format!("shell-proactive-{}-{}", cx.now_ms, key(&first.topic));
        let out = Outreach {
            conversation_id: id,
            title,
            text,
            provenance,
            created_ms: cx.now_ms,
            notify,
            delivered: false,
        };
        self.seen
            .retain(|s| cx.now_ms.saturating_sub(s.at) < KEEP_MS);
        for c in &chosen {
            self.seen.push(Seen {
                key: key(&c.topic),
                at: cx.now_ms,
            });
        }
        self.sent_today = self.today(cx.day) + 1;
        self.day = cx.day.to_string();
        self.last_sent_ms = cx.now_ms;
        self.pending
            .retain(|p| cx.now_ms.saturating_sub(p.created_ms) < DAY_MS);
        self.pending.push(out.clone());
        Some(out)
    }

    /// The user dismissed this outreach. Each dismissal in a row doubles the wait,
    /// from 2 hours up to 7 days.
    pub fn dismiss(&mut self, conversation_id: &str, now_ms: u64) -> bool {
        if !self.take(conversation_id) {
            return false;
        }
        self.dismissals = self.dismissals.saturating_add(1);
        let factor = 1u64 << self.dismissals.saturating_sub(1).min(10);
        self.backoff_until = now_ms.saturating_add((2 * HOUR_MS * factor).min(7 * DAY_MS));
        true
    }

    /// The user opened or answered this outreach.
    pub fn engage(&mut self, conversation_id: &str) -> bool {
        if !self.take(conversation_id) {
            return false;
        }
        self.dismissals = 0;
        self.backoff_until = 0;
        true
    }

    pub fn take(&mut self, conversation_id: &str) -> bool {
        let before = self.pending.len();
        self.pending
            .retain(|p| p.conversation_id != conversation_id);
        before != self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn cx(now_ms: u64) -> Context<'static> {
        Context {
            now_ms,
            day: "2027-01-15",
            quiet: false,
            blocked: false,
            presence: Presence {
                idle_secs: Some(120),
                ..Presence::default()
            },
            away_hour: false,
            toasts_sent: 0,
        }
    }

    fn cand(topic: &str, value: f64) -> Candidate {
        Candidate::soft(
            CandidateSource::Workboard,
            &format!("finish {topic}"),
            topic,
            value,
            1.0,
            "It is blocked on your board.",
        )
    }

    #[test]
    fn windows_only_accepts_notifications_in_the_accepting_state() {
        let power = PowerInfo::default();
        for state in [0, 1, 2, 3, 4, 6, 7, 99] {
            assert!(
                windows_presence(Some(state), Some(120), Some(&power), false).busy,
                "{state}"
            );
        }
        assert!(!windows_presence(Some(5), Some(120), Some(&power), false).busy);
        assert!(windows_presence(None, Some(120), Some(&power), false).busy);
        assert!(windows_presence(Some(5), None, Some(&power), false).busy);
        assert!(windows_presence(Some(5), Some(120), None, false).busy);
        assert!(windows_presence(Some(5), Some(120), Some(&power), true).busy);
    }

    #[test]
    fn presence_quiet_hours_and_power_hold_every_dial() {
        for dial in [Dial::DigestOnly, Dial::Balanced, Dial::Proactive] {
            let mut s = State {
                dial,
                ..State::default()
            };
            let mut cases = Vec::new();
            let mut c = cx(NOW);
            c.quiet = true;
            cases.push((c, Hold::Quiet));
            let mut c = cx(NOW);
            c.presence = windows_presence(Some(2), Some(120), Some(&PowerInfo::default()), false);
            cases.push((c, Hold::Busy));
            let mut c = cx(NOW);
            c.blocked = true;
            cases.push((c, Hold::Busy));
            let mut c = cx(NOW);
            c.presence.idle_secs = Some(900);
            cases.push((c, Hold::Away));
            let mut c = cx(NOW);
            c.presence = c.presence.from_power(Some(&PowerInfo {
                battery: true,
                on_ac: false,
                percent: Some(15),
                power_saver: false,
            }));
            cases.push((c, Hold::LowPower));
            for (c, hold) in cases {
                assert_eq!(s.hold(&c), Some(hold));
                assert_eq!(s.start(vec![cand("domain renewal", 1.0)], &c), None);
            }
            assert_eq!(s.pending, Vec::new());
            assert!(s
                .start(vec![cand("domain renewal", 1.0)], &cx(NOW))
                .is_some());
        }
    }

    #[test]
    fn dials_change_thresholds_and_digest_is_silent() {
        let mut off = State {
            dial: Dial::Off,
            ..State::default()
        };
        assert_eq!(off.start(vec![cand("domain renewal", 1.0)], &cx(NOW)), None);

        let mut balanced = State::default();
        assert_eq!(balanced.dial, Dial::Balanced);
        assert_eq!(
            balanced.start(vec![cand("domain renewal", 0.35)], &cx(NOW)),
            None
        );
        let mut proactive = State {
            dial: Dial::Proactive,
            ..State::default()
        };
        let sent = proactive
            .start(vec![cand("domain renewal", 0.35)], &cx(NOW))
            .unwrap();
        assert!(sent.notify);

        let mut digest = State {
            dial: Dial::DigestOnly,
            ..State::default()
        };
        let sent = digest
            .start(
                vec![cand("domain renewal", 0.8), cand("garden plans", 0.7)],
                &cx(NOW),
            )
            .unwrap();
        assert!(!sent.notify);
        assert_eq!(
            sent.text,
            "- Should we finish domain renewal?\n- Should we finish garden plans?"
        );
        assert_eq!(
            sent.provenance,
            "Why I'm reaching out: your daily digest of 2 open topics."
        );
        assert_eq!(
            digest.start(vec![cand("music lessons", 0.9)], &cx(NOW + 5 * HOUR_MS)),
            None
        );
    }

    #[test]
    fn active_input_battery_and_away_hours_raise_the_threshold() {
        let topic = || vec![cand("domain renewal", 0.45)];
        let mut active = cx(NOW);
        active.presence.idle_secs = Some(5);
        let mut battery = cx(NOW);
        battery.presence = battery.presence.from_power(Some(&PowerInfo {
            battery: true,
            on_ac: false,
            percent: Some(70),
            power_saver: false,
        }));
        let mut away = cx(NOW);
        away.away_hour = true;
        for c in [active, battery, away] {
            assert_eq!(State::default().start(topic(), &c), None);
        }
        assert!(State::default().start(topic(), &cx(NOW)).is_some());
    }

    #[test]
    fn daily_cap_survives_reload_and_resets_next_day() {
        let mut s = State {
            dial: Dial::Proactive,
            ..State::default()
        };
        let first = s
            .start(vec![cand("domain renewal", 0.8)], &cx(NOW))
            .unwrap();
        assert!(first.notify);
        assert_eq!(
            s.start(vec![cand("garden plans", 0.8)], &cx(NOW + HOUR_MS)),
            None
        );
        let mut c = cx(NOW + 2 * HOUR_MS);
        c.toasts_sent = 1;
        assert!(s.start(vec![cand("garden plans", 0.8)], &c).unwrap().notify);
        let mut s: State = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        let mut c = cx(NOW + 4 * HOUR_MS);
        c.toasts_sent = 2;
        let third = s.start(vec![cand("music lessons", 0.8)], &c).unwrap();
        assert!(!third.notify);
        c.now_ms = NOW + 6 * HOUR_MS;
        assert_eq!(s.hold(&c), Some(Hold::DailyCap));

        let mut next = cx(NOW + DAY_MS);
        next.day = "2027-01-16";
        assert_eq!(s.start(vec![cand("domain renewal", 0.8)], &next), None);
        assert!(
            s.start(vec![cand("train tickets", 0.8)], &next)
                .unwrap()
                .notify
        );

        let mut balanced = State::default();
        let mut capped = cx(NOW);
        capped.toasts_sent = 2;
        assert_eq!(
            balanced.start(vec![cand("domain renewal", 0.8)], &capped),
            None
        );
    }

    #[test]
    fn dismissals_back_off_exponentially_until_engagement() {
        let mut s = State::default();
        let mut now = NOW;
        for (i, hours) in [2u64, 4, 8].into_iter().enumerate() {
            let day = format!("day-{i}");
            let mut c = cx(now);
            c.day = &day;
            let topic = ["domain renewal", "garden plans", "music lessons"][i];
            let sent = s.start(vec![cand(topic, 0.8)], &c).unwrap();
            assert!(s.dismiss(&sent.conversation_id, now));
            assert!(!s.dismiss(&sent.conversation_id, now));
            assert_eq!(s.backoff_until, now + hours * HOUR_MS);
            let mut before = cx(now + hours * HOUR_MS - 1);
            before.day = &day;
            assert_eq!(s.hold(&before), Some(Hold::Backoff));
            now += 24 * HOUR_MS;
        }
        let sent = s.start(vec![cand("train tickets", 0.8)], &cx(now)).unwrap();
        assert!(s.engage(&sent.conversation_id));
        assert_eq!((s.dismissals, s.backoff_until), (0, 0));
    }

    #[test]
    fn provenance_is_one_line_and_secrets_and_hard_actions_are_skipped() {
        let mut secret = cand("secret topic", 1.0);
        secret.why = "key sk-abcdefghijklmnopqrstuv".into();
        let mut hard = cand("send payment", 1.0);
        hard.class = CandidateClass::Hard;
        let mut good = cand("domain renewal", 0.8);
        good.why = "It is blocked\non your board.".into();
        let sent = State::default()
            .start(vec![secret, hard, good], &cx(NOW))
            .unwrap();
        assert_eq!(
            sent.message(),
            "Should we finish domain renewal?\n\nWhy I'm reaching out: your workboard. It is blocked on your board."
        );
    }
}
